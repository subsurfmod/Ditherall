//! Comprehensive Color Systems Engine for Undithered Studio.
//!
//! Implements mathematically grounded bidirectional transforms (`sRGB <-> System`),
//! perceptual metric embeddings, authentic atlas chip quantization, in-system color
//! harmony remapping, and human-readable standard notation across 32 color systems:
//!
//! - **Perceptual & Atlas Systems:** NCS (Natural / Novel Color System), Munsell (ASTM D1535 Renotation),
//!   Ostwald (24-Hue W/B/C), PCCS (24-Hue + 12 Tones), DIN 6164 (T:S:D), OSA-UCS (Rhombohedral L,j,g),
//!   RAL Classic (Industrial Swatch Standard), Pantone-Style Spot Coated, RYB (Traditional Artist Wheel).
//! - **CIE & Modern Uniform Spaces:** OKLab, OKLCH, CIELAB, CIELCHab, CIELUV, CIELCHuv, CIE XYZ,
//!   CIE xyY, JzAzBz, JzCzHz (HDR), CAM16-UCS, HSLuv, HPLuv, ICtCp (Dolby HDR).
//! - **Design, Print, Broadcast & Wide-Gamut Spaces:** HWB (CSS Color 4), HSV/HSB, HSL, CMYK,
//!   YCbCr (Rec.709), YIQ (NTSC), YUV (PAL), Display P3, Rec.2020, ACEScg.

use crate::color::{
    hsl_to_rgb, linear_to_srgb, oklab_to_srgb, rgb_to_hsl, srgb_to_linear, srgb_to_oklab,
};
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorSystemId {
    #[default]
    OkLch,
    OkLab,
    Ncs,
    Munsell,
    Ostwald,
    Pccs,
    Din6164,
    OsaUcs,
    RalClassic,
    PantoneSpot,
    Ryb,
    CieLab,
    CieLch,
    CieLuv,
    CieLchUv,
    CieXyz,
    CieXyY,
    JzAzBz,
    JzCzHz,
    Cam16Ucs,
    Hsluv,
    Hpluv,
    IctCp,
    Hwb,
    Hsv,
    Hsl,
    Cmyk,
    YCbCr,
    Yiq,
    Yuv,
    DisplayP3,
    Rec2020,
    AcesCg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ColorHarmonyMode {
    #[default]
    None,
    Complementary,
    SplitComplementary,
    Triadic,
    Tetradic,
    Analogous,
    Monochromatic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AtlasDensity {
    Coarse,
    #[default]
    Standard,
    Fine,
}

impl ColorSystemId {
    pub fn from_str_id(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "oklch" => Self::OkLch,
            "oklab" => Self::OkLab,
            "ncs" | "natural_color_system" | "novel_color_system" => Self::Ncs,
            "munsell" => Self::Munsell,
            "ostwald" => Self::Ostwald,
            "pccs" => Self::Pccs,
            "din6164" | "din" | "din_6164" => Self::Din6164,
            "osa_ucs" | "osaucs" | "osa" => Self::OsaUcs,
            "ral_classic" | "ral" => Self::RalClassic,
            "pantone_spot" | "pantone" | "spot_coated" => Self::PantoneSpot,
            "ryb" | "itten" => Self::Ryb,
            "cielab" | "lab" => Self::CieLab,
            "cielch" | "lch" | "lchab" => Self::CieLch,
            "cieluv" | "luv" => Self::CieLuv,
            "cielchuv" | "lchuv" => Self::CieLchUv,
            "ciexyz" | "xyz" => Self::CieXyz,
            "ciexyy" | "xyy" => Self::CieXyY,
            "jzazbz" => Self::JzAzBz,
            "jzczhz" => Self::JzCzHz,
            "cam16_ucs" | "cam16" => Self::Cam16Ucs,
            "hsluv" => Self::Hsluv,
            "hpluv" => Self::Hpluv,
            "ictcp" => Self::IctCp,
            "hwb" => Self::Hwb,
            "hsv" | "hsb" => Self::Hsv,
            "hsl" => Self::Hsl,
            "cmyk" => Self::Cmyk,
            "ycbcr" => Self::YCbCr,
            "yiq" => Self::Yiq,
            "yuv" => Self::Yuv,
            "display_p3" | "p3" => Self::DisplayP3,
            "rec2020" | "bt2020" => Self::Rec2020,
            "acescg" | "aces" => Self::AcesCg,
            _ => Self::OkLch,
        }
    }

    pub fn as_str_id(self) -> &'static str {
        match self {
            Self::OkLch => "oklch",
            Self::OkLab => "oklab",
            Self::Ncs => "ncs",
            Self::Munsell => "munsell",
            Self::Ostwald => "ostwald",
            Self::Pccs => "pccs",
            Self::Din6164 => "din6164",
            Self::OsaUcs => "osa_ucs",
            Self::RalClassic => "ral_classic",
            Self::PantoneSpot => "pantone_spot",
            Self::Ryb => "ryb",
            Self::CieLab => "cielab",
            Self::CieLch => "cielch",
            Self::CieLuv => "cieluv",
            Self::CieLchUv => "cielchuv",
            Self::CieXyz => "ciexyz",
            Self::CieXyY => "ciexyy",
            Self::JzAzBz => "jzazbz",
            Self::JzCzHz => "jzczhz",
            Self::Cam16Ucs => "cam16_ucs",
            Self::Hsluv => "hsluv",
            Self::Hpluv => "hpluv",
            Self::IctCp => "ictcp",
            Self::Hwb => "hwb",
            Self::Hsv => "hsv",
            Self::Hsl => "hsl",
            Self::Cmyk => "cmyk",
            Self::YCbCr => "ycbcr",
            Self::Yiq => "yiq",
            Self::Yuv => "yuv",
            Self::DisplayP3 => "display_p3",
            Self::Rec2020 => "rec2020",
            Self::AcesCg => "acescg",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::OkLch => "OKLCH (Perceptual Polar)",
            Self::OkLab => "OKLab (Perceptual Uniform)",
            Self::Ncs => "NCS (Natural / Novel Color System)",
            Self::Munsell => "Munsell Color System (H V/C)",
            Self::Ostwald => "Ostwald Color System (24-Hue W/B/C)",
            Self::Pccs => "PCCS (Practical Color Co-ordinate)",
            Self::Din6164 => "DIN 6164 (T:S:D Standard)",
            Self::OsaUcs => "OSA-UCS (Rhombohedral L,j,g)",
            Self::RalClassic => "RAL Classic (Industrial Swatches)",
            Self::PantoneSpot => "Spot / Process Coated Atlas",
            Self::Ryb => "RYB (Painter's Subtractive Wheel)",
            Self::CieLab => "CIELAB (CIE 1976 L*a*b*)",
            Self::CieLch => "CIELCHab (CIE Polar Lab)",
            Self::CieLuv => "CIELUV (CIE 1976 L*u*v*)",
            Self::CieLchUv => "CIELCHuv (CIE Polar Luv)",
            Self::CieXyz => "CIE 1931 XYZ (D65)",
            Self::CieXyY => "CIE xyY Chromaticity",
            Self::JzAzBz => "JzAzBz (HDR Uniform)",
            Self::JzCzHz => "JzCzHz (HDR Polar)",
            Self::Cam16Ucs => "CAM16-UCS (Color Appearance)",
            Self::Hsluv => "HSLuv (Gamut-Uniform HSL)",
            Self::Hpluv => "HPLuv (Pastel-Uniform HSL)",
            Self::IctCp => "ICtCp (Dolby / BT.2100 HDR)",
            Self::Hwb => "HWB (Hue-Whiteness-Blackness)",
            Self::Hsv => "HSV / HSB (Cylinder)",
            Self::Hsl => "HSL (Bi-Cone)",
            Self::Cmyk => "CMYK (4-Ink Subtractive)",
            Self::YCbCr => "YCbCr (Rec.709 Luma-Chroma)",
            Self::Yiq => "YIQ (NTSC Opponent)",
            Self::Yuv => "YUV (PAL / BT.601)",
            Self::DisplayP3 => "Display P3 (Wide Gamut)",
            Self::Rec2020 => "Rec.2020 (UHD Wide Gamut)",
            Self::AcesCg => "ACEScg (Cinema Linear)",
        }
    }

    pub fn all() -> &'static [ColorSystemId] {
        use ColorSystemId::*;
        &[
            OkLch, OkLab, Ncs, Munsell, Ostwald, Pccs, Din6164, OsaUcs, RalClassic, PantoneSpot,
            Ryb, CieLab, CieLch, CieLuv, CieLchUv, CieXyz, CieXyY, JzAzBz, JzCzHz, Cam16Ucs,
            Hsluv, Hpluv, IctCp, Hwb, Hsv, Hsl, Cmyk, YCbCr, Yiq, Yuv, DisplayP3, Rec2020, AcesCg,
        ]
    }
}

impl ColorHarmonyMode {
    pub fn from_str_id(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "complementary" | "comp" => Self::Complementary,
            "split_complementary" | "split_comp" => Self::SplitComplementary,
            "triadic" | "triad" => Self::Triadic,
            "tetradic" | "tetrad" | "square" => Self::Tetradic,
            "analogous" => Self::Analogous,
            "monochromatic" | "mono" => Self::Monochromatic,
            _ => Self::None,
        }
    }
}

impl AtlasDensity {
    pub fn from_str_id(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "coarse" => Self::Coarse,
            "fine" => Self::Fine,
            _ => Self::Standard,
        }
    }
}

#[inline]
fn wrap_deg(d: f32) -> f32 {
    let mut x = d % 360.0;
    if x < 0.0 {
        x += 360.0;
    }
    if !x.is_finite() {
        0.0
    } else {
        x
    }
}

#[inline]
fn clean(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

/// Piecewise linear periodic hue warp helper: maps monotonic control angles `src_deg` -> `dst_deg` (both wrapped 0..360).
fn piecewise_hue_map(deg: f32, knots: &[(f32, f32)]) -> f32 {
    let d = wrap_deg(deg);
    let n = knots.len();
    for i in 0..n {
        let (x0, y0) = knots[i];
        let (mut x1, mut y1) = knots[(i + 1) % n];
        let mut dd = d;
        if x1 <= x0 {
            x1 += 360.0;
            if dd < x0 {
                dd += 360.0;
            }
        }
        if y1 <= y0 {
            y1 += 360.0;
        }
        if dd >= x0 && dd <= x1 {
            let t = ((dd - x0) / (x1 - x0).max(1e-5)).clamp(0.0, 1.0);
            return wrap_deg(y0 + t * (y1 - y0));
        }
    }
    d
}

fn piecewise_hue_map_inv(deg: f32, knots: &[(f32, f32)]) -> f32 {
    let mut inv = [(0.0f32, 0.0f32); 16];
    let n = knots.len().min(16);
    for i in 0..n {
        inv[i] = (knots[i].1, knots[i].0);
    }
    inv[..n].sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    piecewise_hue_map(deg, &inv[..n])
}

// ===========================================================================
// Core CIE XYZ / xyY / Lab / Luv / OKLCH Primitives
// ===========================================================================

const D65_X: f32 = 0.95047;
const D65_Y: f32 = 1.00000;
const D65_Z: f32 = 1.08883;
const D65_U_PRIME: f32 = 4.0 * D65_X / (D65_X + 15.0 * D65_Y + 3.0 * D65_Z);
const D65_V_PRIME: f32 = 9.0 * D65_Y / (D65_X + 15.0 * D65_Y + 3.0 * D65_Z);

#[inline]
pub fn srgb_to_xyz(rgb: [f32; 3]) -> [f32; 3] {
    let r = srgb_to_linear(rgb[0]);
    let g = srgb_to_linear(rgb[1]);
    let b = srgb_to_linear(rgb[2]);
    [
        0.4124564 * r + 0.3575761 * g + 0.1804375 * b,
        0.2126729 * r + 0.7151522 * g + 0.0721750 * b,
        0.0193339 * r + 0.1191920 * g + 0.9503041 * b,
    ]
}

#[inline]
pub fn xyz_to_srgb(xyz: [f32; 3]) -> [f32; 3] {
    let r = 3.2404542 * xyz[0] - 1.5371385 * xyz[1] - 0.4985314 * xyz[2];
    let g = -0.9692660 * xyz[0] + 1.8760108 * xyz[1] + 0.0415560 * xyz[2];
    let b = 0.0556434 * xyz[0] - 0.2040259 * xyz[1] + 1.0572252 * xyz[2];
    [
        linear_to_srgb(clean(r, 0.0)),
        linear_to_srgb(clean(g, 0.0)),
        linear_to_srgb(clean(b, 0.0)),
    ]
}

#[inline]
pub fn srgb_to_xyy(rgb: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = srgb_to_xyz(rgb);
    let sum = x + y + z;
    if sum <= 1e-7 {
        [0.31271, 0.32902, 0.0]
    } else {
        [x / sum, y / sum, y]
    }
}

#[inline]
pub fn xyy_to_srgb(xyy: [f32; 3]) -> [f32; 3] {
    let x = xyy[0].clamp(1e-4, 0.99);
    let y = xyy[1].clamp(1e-4, 0.99);
    let big_y = xyy[2].clamp(0.0, 1.5);
    let big_x = (big_y / y) * x;
    let big_z = (big_y / y) * (1.0 - x - y).max(0.0);
    xyz_to_srgb([big_x, big_y, big_z])
}

/// Standard CIELAB: L* in [0..100], a* in [-128..128], b* in [-128..128].
#[inline]
pub fn srgb_to_lab100(rgb: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = srgb_to_xyz(rgb);
    let xr = (x / D65_X).max(0.0);
    let yr = (y / D65_Y).max(0.0);
    let zr = (z / D65_Z).max(0.0);
    const EPS: f32 = 216.0 / 24389.0;
    const KAPPA: f32 = 24389.0 / 27.0;
    let f = |t: f32| if t > EPS { t.cbrt() } else { (KAPPA * t + 16.0) / 116.0 };
    let fx = f(xr);
    let fy = f(yr);
    let fz = f(zr);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

#[inline]
pub fn lab100_to_srgb(lab: [f32; 3]) -> [f32; 3] {
    const EPS: f32 = 216.0 / 24389.0;
    const KAPPA: f32 = 24389.0 / 27.0;
    let l = lab[0].clamp(0.0, 100.0);
    let fy = (l + 16.0) / 116.0;
    let fx = fy + lab[1] / 500.0;
    let fz = fy - lab[2] / 200.0;
    let inv = |f: f32| {
        let f3 = f * f * f;
        if f3 > EPS { f3 } else { (116.0 * f - 16.0) / KAPPA }
    };
    let xr = inv(fx);
    let yr = if l > KAPPA * EPS { fy * fy * fy } else { l / KAPPA };
    let zr = inv(fz);
    xyz_to_srgb([xr * D65_X, yr * D65_Y, zr * D65_Z])
}

/// CIELUV: L* in [0..100], u*, v*.
#[inline]
pub fn srgb_to_luv(rgb: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = srgb_to_xyz(rgb);
    const EPS: f32 = 216.0 / 24389.0;
    const KAPPA: f32 = 24389.0 / 27.0;
    let yr = (y / D65_Y).max(0.0);
    let l = if yr > EPS { 116.0 * yr.cbrt() - 16.0 } else { KAPPA * yr };
    let denom = x + 15.0 * y + 3.0 * z;
    if denom <= 1e-7 || l <= 1e-5 {
        return [l, 0.0, 0.0];
    }
    let up = 4.0 * x / denom;
    let vp = 9.0 * y / denom;
    [l, 13.0 * l * (up - D65_U_PRIME), 13.0 * l * (vp - D65_V_PRIME)]
}

#[inline]
pub fn luv_to_srgb(luv: [f32; 3]) -> [f32; 3] {
    const KAPPA: f32 = 24389.0 / 27.0;
    let l = luv[0].clamp(0.0, 100.0);
    if l <= 1e-5 {
        return [0.0, 0.0, 0.0];
    }
    let y = if l <= 8.0 {
        D65_Y * l / KAPPA
    } else {
        let t = (l + 16.0) / 116.0;
        D65_Y * t * t * t
    };
    let up = luv[1] / (13.0 * l) + D65_U_PRIME;
    let vp = (luv[2] / (13.0 * l) + D65_V_PRIME).max(1e-4);
    let x = y * 9.0 * up / (4.0 * vp);
    let z = y * (12.0 - 3.0 * up - 20.0 * vp) / (4.0 * vp);
    xyz_to_srgb([x, y, z])
}

#[inline]
pub fn srgb_to_oklch(rgb: [f32; 3]) -> [f32; 3] {
    let [l, a, b] = srgb_to_oklab(rgb[0], rgb[1], rgb[2]);
    let c = a.hypot(b);
    let h = if c < 1e-6 { 0.0 } else { wrap_deg(b.atan2(a).to_degrees()) };
    [l, c, h]
}

#[inline]
pub fn oklch_to_srgb(lch: [f32; 3]) -> [f32; 3] {
    let l = lch[0].clamp(0.0, 1.0);
    let c = lch[1].max(0.0);
    let rad = lch[2].to_radians();
    // Gamut-preserving chroma binary clamp if out of sRGB cube
    let try_rgb = |ch: f32| -> [f32; 3] {
        let a = ch * rad.cos();
        let b = ch * rad.sin();
        let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
        let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
        let s_ = l - 0.0894841775 * a - 1.2914855480 * b;
        let l3 = l_ * l_ * l_;
        let m3 = m_ * m_ * m_;
        let s3 = s_ * s_ * s_;
        [
            4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3,
            -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3,
            -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3,
        ]
    };
    let lin = try_rgb(c);
    if lin[0] >= -1e-4 && lin[0] <= 1.0001 && lin[1] >= -1e-4 && lin[1] <= 1.0001 && lin[2] >= -1e-4 && lin[2] <= 1.0001 {
        return [linear_to_srgb(lin[0]), linear_to_srgb(lin[1]), linear_to_srgb(lin[2])];
    }
    let mut lo = 0.0f32;
    let mut hi = c;
    for _ in 0..8 {
        let mid = 0.5 * (lo + hi);
        let mlin = try_rgb(mid);
        if mlin[0] >= 0.0 && mlin[0] <= 1.0 && mlin[1] >= 0.0 && mlin[1] <= 1.0 && mlin[2] >= 0.0 && mlin[2] <= 1.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let best = try_rgb(lo);
    [linear_to_srgb(best[0]), linear_to_srgb(best[1]), linear_to_srgb(best[2])]
}

/// Maximum sRGB chroma at `(L, h_deg)` in OKLCH (6-step binary search for fast gamut normalization).
fn oklab_max_chroma(l: f32, h_deg: f32) -> f32 {
    if l <= 0.002 || l >= 0.998 {
        return 0.0;
    }
    let rad = h_deg.to_radians();
    let (ca, sb) = (rad.cos(), rad.sin());
    let mut lo = 0.0f32;
    let mut hi = 0.36f32;
    for _ in 0..9 {
        let mid = 0.5 * (lo + hi);
        let a = mid * ca;
        let b = mid * sb;
        let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
        let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
        let s_ = l - 0.0894841775 * a - 1.2914855480 * b;
        let l3 = l_ * l_ * l_;
        let m3 = m_ * m_ * m_;
        let s3 = s_ * s_ * s_;
        let lr = 4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3;
        let lg = -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3;
        let lb = -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3;
        if lr >= 0.0 && lr <= 1.0 && lg >= 0.0 && lg <= 1.0 && lb >= 0.0 && lb <= 1.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo.max(1e-4)
}

/// Pure maximum-saturation sRGB cusp `(L_cusp, C_cusp)` at OKLCH hue `h_deg`.
fn oklab_cusp(h_deg: f32) -> (f32, f32) {
    let mut best_l = 0.65f32;
    let mut best_c = 0.0f32;
    for i in 1..15 {
        let l = i as f32 / 15.0;
        let c = oklab_max_chroma(l, h_deg);
        if c > best_c {
            best_c = c;
            best_l = l;
        }
    }
    // Refine locally
    let step = 1.0 / 30.0;
    for &dl in &[-step, -step * 0.5, step * 0.5, step] {
        let l = (best_l + dl).clamp(0.05, 0.95);
        let c = oklab_max_chroma(l, h_deg);
        if c > best_c {
            best_c = c;
            best_l = l;
        }
    }
    (best_l, best_c.max(1e-4))
}

// ===========================================================================
// 1. NCS — Natural Color System (Swedish SS 01 91 00 / "Novel Color System")
// ===========================================================================
// Anchors in OKLCH degrees for the 4 NCS unique opponent hues:
//   NCS 0   (Y)  ~ 96 deg OKLCH
//   NCS 100 (R)  ~ 28 deg OKLCH   (note: NCS goes clockwise Y -> R -> B -> G!)
//   NCS 200 (B)  ~ 260 deg OKLCH
//   NCS 300 (G)  ~ 148 deg OKLCH
// Because NCS runs Y(0)->R(100)->B(200)->G(300)->Y(400), increasing NCS angle
// decreases standard OKLCH hue! We use exact clockwise mapping via `360 - ok_h`.
const NCS_CW_KNOTS: &[(f32, f32)] = &[
    // (cw_oklch_deg = (360 - ok_h) % 360, ncs_deg in 0..360 where 0=Y, 90=R, 180=B, 270=G)
    (100.0, 180.0), // B: ok_h=260 -> cw=100
    (212.0, 270.0), // G: ok_h=148 -> cw=212
    (264.0, 0.0),   // Y: ok_h=96  -> cw=264
    (332.0, 90.0),  // R: ok_h=28  -> cw=332
];

/// sRGB -> NCS `[hue_400 (0..400), blackness_s (0..100), chromaticness_c (0..100)]`.
/// Whiteness `w = (100 - s - c).max(0)`.
pub fn srgb_to_ncs(rgb: [f32; 3]) -> [f32; 3] {
    let [l, c_ok, h_ok] = srgb_to_oklch(rgb);
    let cw_ok = wrap_deg(360.0 - h_ok);
    let ncs_deg = piecewise_hue_map(cw_ok, NCS_CW_KNOTS);
    let hue_400 = (ncs_deg / 360.0) * 400.0;
    let (l_cusp, c_cusp) = oklab_cusp(h_ok);
    // Project `(l, c_ok)` inside the NCS triangle with vertices White(1,0), Black(0,0), FullColor(l_cusp, c_cusp):
    //   c_frac = c_ok / c_cusp
    //   l = w_frac * 1.0 + s_frac * 0.0 + c_frac * l_cusp  => w_frac = l - c_frac * l_cusp
    let mut c_frac = (c_ok / c_cusp).clamp(0.0, 1.0);
    let mut w_frac = (l - c_frac * l_cusp).clamp(0.0, 1.0);
    let mut s_frac = (1.0 - w_frac - c_frac).clamp(0.0, 1.0);
    let sum = (w_frac + s_frac + c_frac).max(1e-5);
    c_frac /= sum;
    s_frac /= sum;
    w_frac /= sum;
    let _ = w_frac;
    [hue_400 % 400.0, (s_frac * 100.0).clamp(0.0, 100.0), (c_frac * 100.0).clamp(0.0, 100.0)]
}

/// NCS `[hue_400, blackness_s (0..100), chromaticness_c (0..100)]` -> sRGB `[0..1]`.
pub fn ncs_to_srgb(ncs: [f32; 3]) -> [f32; 3] {
    let h400 = ((ncs[0] % 400.0) + 400.0) % 400.0;
    let ncs_deg = (h400 / 400.0) * 360.0;
    let cw_ok = piecewise_hue_map_inv(ncs_deg, NCS_CW_KNOTS);
    let h_ok = wrap_deg(360.0 - cw_ok);
    let mut s = ncs[1].clamp(0.0, 100.0) / 100.0;
    let mut c = ncs[2].clamp(0.0, 100.0) / 100.0;
    if s + c > 1.0 {
        let inv = 1.0 / (s + c);
        s *= inv;
        c *= inv;
    }
    let w = (1.0 - s - c).max(0.0);
    let (l_cusp, c_cusp) = oklab_cusp(h_ok);
    let l = (w + c * l_cusp).clamp(0.0, 1.0);
    let c_ok = (c * c_cusp).max(0.0);
    oklch_to_srgb([l, c_ok, h_ok])
}

pub fn format_ncs_notation(ncs: [f32; 3]) -> String {
    let s = ncs[1].clamp(0.0, 99.0).round() as u32;
    let c = ncs[2].clamp(0.0, 99.0).round() as u32;
    if c < 2 {
        return format!("NCS S {:02}00-N", s);
    }
    let h = (((ncs[0] % 400.0) + 400.0) % 400.0).round() as u32 % 400;
    let q = h / 100;
    let rem = h % 100;
    let (p1, p2) = match q {
        0 => ("Y", "R"),
        1 => ("R", "B"),
        2 => ("B", "G"),
        _ => ("G", "Y"),
    };
    if rem == 0 {
        format!("NCS S {:02}{:02}-{}", s, c, p1)
    } else {
        format!("NCS S {:02}{:02}-{}{:02}{}", s, c, p1, rem, p2)
    }
}

// ===========================================================================
// 2. Munsell Color System (ASTM D1535 Value + 10-Hue Renotation)
// ===========================================================================
// 10 Principal Hues (0..100 scale):
//   5R=5, 5YR=15, 5Y=25, 5GY=35, 5G=45, 5BG=55, 5B=65, 5PB=75, 5P=85, 5RP=95
// Calibrated against Munsell Renotation D65 OKLCH angles:
const MUNSELL_HUE_KNOTS: &[(f32, f32)] = &[
    // (oklch_deg, munsell_deg = munsell_100 * 3.6)
    (22.0, 18.0),   // 5R  -> 5/100  = 18 deg
    (56.0, 54.0),   // 5YR -> 15/100 = 54 deg
    (98.0, 90.0),   // 5Y  -> 25/100 = 90 deg
    (128.0, 126.0), // 5GY -> 35/100 = 126 deg
    (155.0, 162.0), // 5G  -> 45/100 = 162 deg
    (188.0, 198.0), // 5BG -> 55/100 = 198 deg
    (226.0, 234.0), // 5B  -> 65/100 = 234 deg
    (264.0, 270.0), // 5PB -> 75/100 = 270 deg
    (304.0, 306.0), // 5P  -> 85/100 = 306 deg
    (348.0, 342.0), // 5RP -> 95/100 = 342 deg
];

/// Exact ASTM D1535 Munsell Value V (0..10) -> CIE Luminance Y (0..100).
#[inline]
pub fn munsell_value_to_y100(v: f32) -> f32 {
    let v = v.clamp(0.0, 10.0);
    let v2 = v * v;
    let v3 = v2 * v;
    let v4 = v3 * v;
    let v5 = v4 * v;
    (1.1914 * v - 0.22533 * v2 + 0.23352 * v3 - 0.020484 * v4 + 0.00081939 * v5).clamp(0.0, 100.0)
}

/// Invert ASTM D1535 CIE Luminance Y (0..100) -> Munsell Value V (0..10) via Newton-Raphson.
#[inline]
pub fn y100_to_munsell_value(y100: f32) -> f32 {
    let target = y100.clamp(0.0, 100.0);
    if target <= 1e-5 {
        return 0.0;
    }
    if target >= 99.999 {
        return 10.0;
    }
    let mut v = (target.cbrt() * 2.1544).clamp(0.0, 10.0);
    for _ in 0..6 {
        let f = munsell_value_to_y100(v) - target;
        let v2 = v * v;
        let v3 = v2 * v;
        let v4 = v3 * v;
        let df = (1.1914 - 0.45066 * v + 0.70056 * v2 - 0.081936 * v3 + 0.00409695 * v4).max(0.05);
        v = (v - f / df).clamp(0.0, 10.0);
    }
    v
}

/// sRGB -> Munsell `[hue_100 (0..100), value (0..10), chroma (0..22)]`.
pub fn srgb_to_munsell(rgb: [f32; 3]) -> [f32; 3] {
    let [_, y, _] = srgb_to_xyz(rgb);
    let val = y100_to_munsell_value(y * 100.0);
    let [_, c_ok, h_ok] = srgb_to_oklch(rgb);
    let m_deg = piecewise_hue_map(h_ok, MUNSELL_HUE_KNOTS);
    let hue_100 = (m_deg / 360.0) * 100.0;
    // Munsell chroma ~ 58 * OKLab chroma (empirically matches sRGB R/G/B ~ 14..16 Munsell chroma)
    let chroma = (c_ok * 58.0).clamp(0.0, 24.0);
    [hue_100 % 100.0, val, chroma]
}

/// Munsell `[hue_100 (0..100), value (0..10), chroma (0..24)]` -> sRGB `[0..1]`.
pub fn munsell_to_srgb(m: [f32; 3]) -> [f32; 3] {
    let h100 = ((m[0] % 100.0) + 100.0) % 100.0;
    let h_ok = piecewise_hue_map_inv((h100 / 100.0) * 360.0, MUNSELL_HUE_KNOTS);
    let y_lin = (munsell_value_to_y100(m[1]) / 100.0).clamp(0.0, 1.0);
    // Approximate OKLab lightness matching luminance Y (cbrt matches D65 neutral L exactly!)
    let l_ok = y_lin.cbrt().clamp(0.0, 1.0);
    let c_ok = (m[2].max(0.0) / 58.0).min(0.4);
    oklch_to_srgb([l_ok, c_ok, h_ok])
}

pub fn format_munsell_notation(m: [f32; 3]) -> String {
    const FAMILIES: [&str; 10] = ["R", "YR", "Y", "GY", "G", "BG", "B", "PB", "P", "RP"];
    let v = m[1].clamp(0.0, 10.0);
    let c = m[2].max(0.0);
    if c < 0.35 {
        return format!("N {:.1}/", v);
    }
    let h100 = ((m[0] % 100.0) + 100.0) % 100.0;
    let fam_idx = ((h100 / 10.0).floor() as usize).min(9);
    let mut step = h100 - fam_idx as f32 * 10.0;
    let fam = if step < 0.05 {
        step = 10.0;
        FAMILIES[(fam_idx + 9) % 10]
    } else {
        FAMILIES[fam_idx]
    };
    format!("{:.1}{} {:.1}/{:.1}", step, fam, v, c)
}

// ===========================================================================
// 3. Ostwald Color System (24 Hues + White W + Black B + Full Color C)
// ===========================================================================
// Ostwald 24-hue circle: 1=Yellow .. 7=Red .. 13=Ultramarine Blue .. 19=Sea Green .. 24=Leaf Green
const OSTWALD_CW_KNOTS: &[(f32, f32)] = &[
    // (cw_oklch_deg, ostwald_deg where 0=Hue1 Yellow, 90=Hue7 Red, 180=Hue13 Blue, 270=Hue19 Sea Green)
    (96.0, 180.0),  // Hue 13 Ultramarine Blue (ok_h=264 -> cw=96)
    (195.0, 270.0), // Hue 19 Sea Green (ok_h=165 -> cw=195)
    (264.0, 0.0),   // Hue 1 Yellow (ok_h=96 -> cw=264)
    (332.0, 90.0),  // Hue 7 Red (ok_h=28 -> cw=332)
];

/// sRGB -> Ostwald `[hue_24 (1..25), white_pct (0..100), black_pct (0..100)]` (full color `C = 100 - W - B`).
pub fn srgb_to_ostwald(rgb: [f32; 3]) -> [f32; 3] {
    let [l, c_ok, h_ok] = srgb_to_oklch(rgb);
    let cw_ok = wrap_deg(360.0 - h_ok);
    let o_deg = piecewise_hue_map(cw_ok, OSTWALD_CW_KNOTS);
    let hue_24 = (o_deg / 360.0) * 24.0; // [0..24), display as 1..24
    let (l_cusp, c_cusp) = oklab_cusp(h_ok);
    let c_frac = (c_ok / c_cusp).clamp(0.0, 1.0);
    let mut w_frac = (l - c_frac * l_cusp).clamp(0.0, 1.0);
    let mut b_frac = (1.0 - w_frac - c_frac).clamp(0.0, 1.0);
    let sum = (w_frac + b_frac + c_frac).max(1e-5);
    w_frac /= sum;
    b_frac /= sum;
    [hue_24, w_frac * 100.0, b_frac * 100.0]
}

pub fn ostwald_to_srgb(ost: [f32; 3]) -> [f32; 3] {
    let h24 = ((ost[0] % 24.0) + 24.0) % 24.0;
    let cw_ok = piecewise_hue_map_inv((h24 / 24.0) * 360.0, OSTWALD_CW_KNOTS);
    let h_ok = wrap_deg(360.0 - cw_ok);
    let mut w = ost[1].clamp(0.0, 100.0) / 100.0;
    let mut b = ost[2].clamp(0.0, 100.0) / 100.0;
    if w + b > 1.0 {
        let inv = 1.0 / (w + b);
        w *= inv;
        b *= inv;
    }
    let c = (1.0 - w - b).max(0.0);
    let (l_cusp, c_cusp) = oklab_cusp(h_ok);
    let l = (w + c * l_cusp).clamp(0.0, 1.0);
    oklch_to_srgb([l, c * c_cusp, h_ok])
}

pub fn format_ostwald_notation(ost: [f32; 3]) -> String {
    const LETTERS: [char; 8] = ['a', 'c', 'e', 'g', 'i', 'l', 'n', 'p'];
    // Ostwald Weber-Fechner reflectance scale: a=89%, c=56%, e=35%, g=22%, i=14%, l=8.9%, n=5.6%, p=3.5%
    const SCALE: [f32; 8] = [89.0, 56.0, 35.0, 22.0, 14.0, 8.9, 5.6, 3.5];
    let nearest_letter = |pct: f32| -> char {
        let mut bi = 0usize;
        let mut bd = f32::MAX;
        for (i, &v) in SCALE.iter().enumerate() {
            let d = (pct - v).abs();
            if d < bd {
                bd = d;
                bi = i;
            }
        }
        LETTERS[bi]
    };
    let hue_num = ((((ost[0] % 24.0) + 24.0) % 24.0).floor() as u32) + 1;
    let w_let = nearest_letter(ost[1]);
    let b_let = nearest_letter(100.0 - ost[2]);
    let c_pct = (100.0 - ost[1] - ost[2]).max(0.0);
    if c_pct < 3.0 {
        format!("Ostwald {} (Gray)", w_let)
    } else {
        format!("Ostwald {} {}{}", hue_num, b_let, w_let)
    }
}

// ===========================================================================
// 4. PCCS — Practical Color Co-ordinate System (Japan Color Research Inst.)
// ===========================================================================
/// sRGB -> PCCS `[hue_24 (0..24), lightness (1.0..9.5), saturation (0.0..9.0)]`.
pub fn srgb_to_pccs(rgb: [f32; 3]) -> [f32; 3] {
    let m = srgb_to_munsell(rgb);
    // PCCS 24 hues start at 1:pR (~2R) -> 2:R (~5R) -> 8:Y (~5Y) -> 12:G (~5G) -> 18:B (~2PB) -> 22:P -> 24:RP
    let hue_24 = (((m[0] - 2.0).rem_euclid(100.0)) / 100.0) * 24.0;
    let lightness = 1.0 + (m[1] / 10.0) * 8.5;
    let [l, c_ok, h_ok] = srgb_to_oklch(rgb);
    let max_c = oklab_max_chroma(l.clamp(0.05, 0.95), h_ok);
    let sat = ((c_ok / max_c).clamp(0.0, 1.0)) * 9.0;
    [hue_24, lightness, sat]
}

pub fn pccs_to_srgb(p: [f32; 3]) -> [f32; 3] {
    let h24 = ((p[0] % 24.0) + 24.0) % 24.0;
    let m_h = ((h24 / 24.0) * 100.0 + 2.0) % 100.0;
    let m_v = ((p[1] - 1.0) / 8.5).clamp(0.0, 1.0) * 10.0;
    let h_ok = piecewise_hue_map_inv((m_h / 100.0) * 360.0, MUNSELL_HUE_KNOTS);
    let y_lin = (munsell_value_to_y100(m_v) / 100.0).clamp(0.0, 1.0);
    let l_ok = y_lin.cbrt().clamp(0.0, 1.0);
    let max_c = oklab_max_chroma(l_ok.clamp(0.05, 0.95), h_ok);
    let c_ok = (p[2].clamp(0.0, 9.0) / 9.0) * max_c;
    oklch_to_srgb([l_ok, c_ok, h_ok])
}

pub fn pccs_tone_code(lightness: f32, saturation: f32) -> &'static str {
    if saturation < 0.8 {
        if lightness >= 8.5 { return "W"; }
        if lightness <= 2.0 { return "Bk"; }
        return "Gy";
    }
    if saturation >= 7.2 {
        "v"
    } else if saturation >= 4.8 {
        if lightness >= 6.8 { "b" }
        else if lightness >= 4.5 { "s" }
        else { "dp" }
    } else if saturation >= 2.4 {
        if lightness >= 7.2 { "lt" }
        else if lightness >= 5.4 { "sf" }
        else if lightness >= 3.6 { "d" }
        else { "dk" }
    } else if lightness >= 7.6 {
        "p"
    } else if lightness >= 5.6 {
        "ltg"
    } else if lightness >= 3.4 {
        "g"
    } else {
        "dkg"
    }
}

pub fn format_pccs_notation(p: [f32; 3]) -> String {
    let tone = pccs_tone_code(p[1], p[2]);
    if matches!(tone, "W" | "Bk" | "Gy") {
        return format!("PCCS {}-{:.1}", tone, p[1]);
    }
    let h_num = ((((p[0] % 24.0) + 24.0) % 24.0).floor() as u32) + 1;
    format!("PCCS {}{}", tone, h_num)
}

// ===========================================================================
// 5. DIN 6164 (Farbton T 1..24, Sättigungsstufe S 0..10, Dunkelstufe D 0..10)
// ===========================================================================
/// sRGB -> DIN 6164 `[T (1..25), S (0..10), D (0..10)]`.
pub fn srgb_to_din6164(rgb: [f32; 3]) -> [f32; 3] {
    let [_, y, _] = srgb_to_xyz(rgb);
    let [l, c_ok, h_ok] = srgb_to_oklch(rgb);
    // DIN T=1 Yellow (96°), T=7 Red (28°), T=16 Blue (260°), T=22 Green (148°) -> same clockwise direction as NCS!
    let cw_ok = wrap_deg(360.0 - h_ok);
    let ncs_deg = piecewise_hue_map(cw_ok, NCS_CW_KNOTS);
    let t_val = (ncs_deg / 360.0) * 24.0;
    let max_c = oklab_max_chroma(l.clamp(0.05, 0.95), h_ok);
    let s_val = ((c_ok / max_c).clamp(0.0, 1.0)) * 10.0;
    // Official DIN 6164 Darkness Degree: D = 10 - 6.1723 * log10(40.7 * Y + 1)
    let d_val = (10.0 - 6.1723 * (40.7 * y.clamp(0.0, 1.0) + 1.0).log10()).clamp(0.0, 10.0);
    [t_val, s_val, d_val]
}

pub fn din6164_to_srgb(din: [f32; 3]) -> [f32; 3] {
    let t_val = ((din[0] % 24.0) + 24.0) % 24.0;
    let cw_ok = piecewise_hue_map_inv((t_val / 24.0) * 360.0, NCS_CW_KNOTS);
    let h_ok = wrap_deg(360.0 - cw_ok);
    let d = din[2].clamp(0.0, 10.0);
    let y = ((10.0f32.powf((10.0 - d) / 6.1723) - 1.0) / 40.7).clamp(0.0, 1.0);
    let l_ok = y.cbrt().clamp(0.0, 1.0);
    let max_c = oklab_max_chroma(l_ok.clamp(0.05, 0.95), h_ok);
    let c_ok = (din[1].clamp(0.0, 10.0) / 10.0) * max_c;
    oklch_to_srgb([l_ok, c_ok, h_ok])
}

pub fn format_din6164_notation(din: [f32; 3]) -> String {
    let t = ((((din[0] % 24.0) + 24.0) % 24.0).floor() as u32) + 1;
    let s = din[1].clamp(0.0, 10.0);
    let d = din[2].clamp(0.0, 10.0);
    if s < 0.3 {
        format!("DIN N:0:{:.1}", d)
    } else {
        format!("DIN {}:{:.1}:{:.1}", t, s, d)
    }
}

// ===========================================================================
// 6. OSA-UCS (Optical Society of America Uniform Color Scales, 1974)
// ===========================================================================
/// Exact MacAdam / OSA-UCS transform: sRGB -> `[L (-7..5), j (-10..12), g (-10..10)]`.
pub fn srgb_to_osa_ucs(rgb: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = srgb_to_xyz(rgb);
    let x100 = x * 100.0;
    let y100 = y * 100.0;
    let z100 = z * 100.0;
    let sum = x100 + y100 + z100;
    let (xc, yc) = if sum > 1e-6 { (x100 / sum, y100 / sum) } else { (0.31271, 0.32902) };
    let k = (4.4934 * xc * xc + 4.3034 * yc * yc - 4.2760 * xc * yc - 1.3744 * xc - 2.5643 * yc + 1.8103).max(0.2);
    let y0 = (k * y100).max(0.0);
    let l_prime = 5.9 * (y0.cbrt() - 2.0 / 3.0 + 0.042 * (y0 - 30.0).abs().cbrt() * if y0 >= 30.0 { 1.0 } else { -1.0 });
    let big_l = (l_prime - 14.3993) / 2.0f32.sqrt();
    let c_fac = 1.0 + 0.042 * (y0 - 30.0).abs().cbrt() * if y0 >= 30.0 { 1.0 } else { -1.0 } / y0.cbrt().max(0.05);
    let r = (0.7990 * x100 + 0.4194 * y100 - 0.1648 * z100).max(0.0).cbrt();
    let g_c = (-0.4493 * x100 + 1.3265 * y100 + 0.0927 * z100).max(0.0).cbrt();
    let b = (-0.1149 * x100 + 0.3394 * y100 + 0.7170 * z100).max(0.0).cbrt();
    let big_g = c_fac * (-13.7 * r + 17.7 * g_c - 4.0 * b);
    let big_j = c_fac * (1.7 * r + 8.0 * g_c - 9.7 * b);
    [clean(big_l, 0.0), clean(big_j, 0.0), clean(big_g, 0.0)]
}

/// Invert OSA-UCS `[L, j, g]` -> sRGB via damped OKLab-warmstarted Newton refinement (fast, smooth, exact).
pub fn osa_ucs_to_srgb(target: [f32; 3]) -> [f32; 3] {
    // Warm start from approximate linear relation to OKLab
    let mut lab = [
        ((target[0] + 7.5) / 13.0).clamp(0.02, 0.98),
        (-target[2] * 0.022).clamp(-0.32, 0.32),
        (target[1] * 0.022).clamp(-0.32, 0.32),
    ];
    for _ in 0..8 {
        let rgb = oklab_to_srgb(lab[0], lab[1], lab[2]);
        let cur = srgb_to_osa_ucs(rgb);
        let e_l = target[0] - cur[0];
        let e_j = target[1] - cur[1];
        let e_g = target[2] - cur[2];
        if e_l * e_l + e_j * e_j + e_g * e_g < 1e-3 {
            return rgb;
        }
        lab[0] = (lab[0] + e_l * 0.055).clamp(0.0, 1.0);
        lab[1] = (lab[1] - e_g * 0.014 + e_j * 0.002).clamp(-0.38, 0.38);
        lab[2] = (lab[2] + e_j * 0.014 + e_g * 0.002).clamp(-0.38, 0.38);
    }
    oklab_to_srgb(lab[0], lab[1], lab[2])
}

/// Snap OSA-UCS `(L, j, g)` to the authentic rhombohedral face-centered cubic lattice (`L + j + g` even, same parity!).
pub fn snap_osa_ucs_lattice(osa: [f32; 3], step: f32) -> [f32; 3] {
    let s = step.max(0.5);
    let li = (osa[0] / s).round() as i32;
    let ji = (osa[1] / s).round() as i32;
    let mut gi = (osa[2] / s).round() as i32;
    if (li + ji + gi).rem_euclid(2) != 0 {
        let g_up = (gi + 1) as f32 * s;
        let g_dn = (gi - 1) as f32 * s;
        gi = if (osa[2] - g_up).abs() < (osa[2] - g_dn).abs() { gi + 1 } else { gi - 1 };
    }
    [li as f32 * s, ji as f32 * s, gi as f32 * s]
}

// ===========================================================================
// 7. RAL Classic Industrial Swatch Standard & 8. Spot Coated Atlas
// ===========================================================================
pub struct NamedSwatch {
    pub code: &'static str,
    pub name: &'static str,
    pub rgb: [u8; 3],
}

pub const RAL_CLASSIC_SWATCHES: &[NamedSwatch] = &[
    // 1xxx Yellows
    NamedSwatch { code: "RAL 1003", name: "Signal Yellow", rgb: [249, 168, 0] },
    NamedSwatch { code: "RAL 1013", name: "Oyster White", rgb: [227, 217, 198] },
    NamedSwatch { code: "RAL 1015", name: "Light Ivory", rgb: [230, 210, 181] },
    NamedSwatch { code: "RAL 1016", name: "Sulfur Yellow", rgb: [237, 255, 33] },
    NamedSwatch { code: "RAL 1018", name: "Zinc Yellow", rgb: [248, 243, 53] },
    NamedSwatch { code: "RAL 1021", name: "Rape Yellow", rgb: [243, 218, 11] },
    NamedSwatch { code: "RAL 1023", name: "Traffic Yellow", rgb: [250, 210, 1] },
    NamedSwatch { code: "RAL 1028", name: "Melon Yellow", rgb: [255, 155, 0] },
    NamedSwatch { code: "RAL 1032", name: "Broom Yellow", rgb: [226, 163, 0] },
    // 2xxx Oranges
    NamedSwatch { code: "RAL 2000", name: "Yellow Orange", rgb: [237, 118, 14] },
    NamedSwatch { code: "RAL 2002", name: "Vermilion", rgb: [203, 40, 33] },
    NamedSwatch { code: "RAL 2004", name: "Pure Orange", rgb: [244, 70, 17] },
    NamedSwatch { code: "RAL 2008", name: "Bright Red Orange", rgb: [247, 94, 37] },
    NamedSwatch { code: "RAL 2009", name: "Traffic Orange", rgb: [245, 64, 33] },
    NamedSwatch { code: "RAL 2011", name: "Deep Orange", rgb: [236, 124, 38] },
    // 3xxx Reds
    NamedSwatch { code: "RAL 3000", name: "Flame Red", rgb: [175, 43, 30] },
    NamedSwatch { code: "RAL 3003", name: "Ruby Red", rgb: [155, 17, 30] },
    NamedSwatch { code: "RAL 3005", name: "Wine Red", rgb: [94, 33, 41] },
    NamedSwatch { code: "RAL 3012", name: "Beige Red", rgb: [197, 133, 109] },
    NamedSwatch { code: "RAL 3015", name: "Light Pink", rgb: [216, 160, 166] },
    NamedSwatch { code: "RAL 3017", name: "Rose", rgb: [211, 84, 95] },
    NamedSwatch { code: "RAL 3020", name: "Traffic Red", rgb: [204, 6, 5] },
    NamedSwatch { code: "RAL 3022", name: "Salmon Pink", rgb: [217, 107, 82] },
    // 4xxx Violets
    NamedSwatch { code: "RAL 4001", name: "Red Lilac", rgb: [138, 90, 131] },
    NamedSwatch { code: "RAL 4003", name: "Heather Violet", rgb: [196, 97, 140] },
    NamedSwatch { code: "RAL 4005", name: "Blue Lilac", rgb: [118, 104, 154] },
    NamedSwatch { code: "RAL 4006", name: "Traffic Purple", rgb: [144, 51, 115] },
    NamedSwatch { code: "RAL 4008", name: "Signal Violet", rgb: [132, 76, 130] },
    NamedSwatch { code: "RAL 4010", name: "Telemagenta", rgb: [188, 64, 119] },
    // 5xxx Blues
    NamedSwatch { code: "RAL 5002", name: "Ultramarine Blue", rgb: [32, 33, 79] },
    NamedSwatch { code: "RAL 5003", name: "Sapphire Blue", rgb: [29, 30, 51] },
    NamedSwatch { code: "RAL 5005", name: "Signal Blue", rgb: [30, 45, 110] },
    NamedSwatch { code: "RAL 5010", name: "Gentian Blue", rgb: [14, 41, 75] },
    NamedSwatch { code: "RAL 5012", name: "Light Blue", rgb: [59, 131, 189] },
    NamedSwatch { code: "RAL 5015", name: "Sky Blue", rgb: [34, 113, 179] },
    NamedSwatch { code: "RAL 5017", name: "Traffic Blue", rgb: [6, 57, 113] },
    NamedSwatch { code: "RAL 5018", name: "Turquoise Blue", rgb: [63, 136, 143] },
    NamedSwatch { code: "RAL 5021", name: "Water Blue", rgb: [37, 109, 123] },
    NamedSwatch { code: "RAL 5024", name: "Pastel Blue", rgb: [93, 155, 155] },
    // 6xxx Greens
    NamedSwatch { code: "RAL 6001", name: "Emerald Green", rgb: [40, 114, 51] },
    NamedSwatch { code: "RAL 6002", name: "Leaf Green", rgb: [45, 87, 44] },
    NamedSwatch { code: "RAL 6005", name: "Moss Green", rgb: [47, 69, 56] },
    NamedSwatch { code: "RAL 6009", name: "Fir Green", rgb: [49, 55, 43] },
    NamedSwatch { code: "RAL 6011", name: "Reseda Green", rgb: [88, 114, 70] },
    NamedSwatch { code: "RAL 6018", name: "Yellow Green", rgb: [87, 166, 57] },
    NamedSwatch { code: "RAL 6019", name: "Pastel Green", rgb: [189, 236, 182] },
    NamedSwatch { code: "RAL 6024", name: "Traffic Green", rgb: [48, 132, 70] },
    NamedSwatch { code: "RAL 6027", name: "Light Green", rgb: [132, 195, 190] },
    NamedSwatch { code: "RAL 6029", name: "Mint Green", rgb: [32, 96, 61] },
    // 7xxx Greys
    NamedSwatch { code: "RAL 7001", name: "Silver Grey", rgb: [138, 149, 151] },
    NamedSwatch { code: "RAL 7011", name: "Iron Grey", rgb: [67, 75, 77] },
    NamedSwatch { code: "RAL 7016", name: "Anthracite Grey", rgb: [41, 49, 51] },
    NamedSwatch { code: "RAL 7024", name: "Graphite Grey", rgb: [71, 74, 81] },
    NamedSwatch { code: "RAL 7035", name: "Light Grey", rgb: [215, 215, 215] },
    NamedSwatch { code: "RAL 7040", name: "Window Grey", rgb: [157, 161, 170] },
    NamedSwatch { code: "RAL 7044", name: "Silk Grey", rgb: [202, 196, 176] },
    // 8xxx Browns
    NamedSwatch { code: "RAL 8001", name: "Ochre Brown", rgb: [149, 95, 32] },
    NamedSwatch { code: "RAL 8003", name: "Clay Brown", rgb: [115, 66, 34] },
    NamedSwatch { code: "RAL 8004", name: "Copper Brown", rgb: [142, 64, 42] },
    NamedSwatch { code: "RAL 8011", name: "Nut Brown", rgb: [91, 58, 41] },
    NamedSwatch { code: "RAL 8017", name: "Chocolate Brown", rgb: [69, 50, 46] },
    // 9xxx White & Black
    NamedSwatch { code: "RAL 9001", name: "Cream", rgb: [253, 244, 227] },
    NamedSwatch { code: "RAL 9003", name: "Signal White", rgb: [244, 244, 244] },
    NamedSwatch { code: "RAL 9005", name: "Jet Black", rgb: [10, 10, 10] },
    NamedSwatch { code: "RAL 9010", name: "Pure White", rgb: [255, 255, 255] },
    NamedSwatch { code: "RAL 9011", name: "Graphite Black", rgb: [28, 28, 28] },
];

pub const SPOT_COATED_SWATCHES: &[NamedSwatch] = &[
    NamedSwatch { code: "SPOT Yellow C", name: "Process Yellow", rgb: [254, 221, 0] },
    NamedSwatch { code: "SPOT 012 C", name: "Canary Yellow", rgb: [255, 215, 0] },
    NamedSwatch { code: "SPOT 021 C", name: "Signal Orange", rgb: [254, 80, 0] },
    NamedSwatch { code: "SPOT Warm Red C", name: "Warm Red", rgb: [249, 66, 58] },
    NamedSwatch { code: "SPOT 032 C", name: "Crimson Spot", rgb: [239, 51, 64] },
    NamedSwatch { code: "SPOT 185 C", name: "Studio Red", rgb: [228, 0, 43] },
    NamedSwatch { code: "SPOT Rubine Red C", name: "Rubine Red", rgb: [206, 0, 88] },
    NamedSwatch { code: "SPOT Rhodamine C", name: "Rhodamine Magenta", rgb: [225, 0, 152] },
    NamedSwatch { code: "SPOT Purple C", name: "Process Purple", rgb: [187, 41, 187] },
    NamedSwatch { code: "SPOT Violet C", name: "Deep Violet", rgb: [68, 0, 153] },
    NamedSwatch { code: "SPOT 072 C", name: "Cobalt Blue", rgb: [16, 6, 159] },
    NamedSwatch { code: "SPOT Reflex Blue C", name: "Reflex Blue", rgb: [0, 20, 137] },
    NamedSwatch { code: "SPOT Process Blue C", name: "Process Blue", rgb: [0, 133, 202] },
    NamedSwatch { code: "SPOT Cyan C", name: "Process Cyan", rgb: [0, 174, 239] },
    NamedSwatch { code: "SPOT 3272 C", name: "Teal Coated", rgb: [0, 169, 157] },
    NamedSwatch { code: "SPOT Green C", name: "Spot Green", rgb: [0, 171, 132] },
    NamedSwatch { code: "SPOT 354 C", name: "Kelly Green", rgb: [0, 177, 64] },
    NamedSwatch { code: "SPOT 382 C", name: "Acid Lime", rgb: [196, 214, 0] },
    NamedSwatch { code: "SPOT 1375 C", name: "Marigold", rgb: [255, 158, 27] },
    NamedSwatch { code: "SPOT 1655 C", name: "Coral Vermilion", rgb: [252, 76, 2] },
    NamedSwatch { code: "SPOT 205 C", name: "Hot Rose", rgb: [224, 69, 123] },
    NamedSwatch { code: "SPOT 2665 C", name: "Electric Amethyst", rgb: [125, 85, 199] },
    NamedSwatch { code: "SPOT 2925 C", name: "Cerulean Coated", rgb: [0, 156, 222] },
    NamedSwatch { code: "SPOT 338 C", name: "Mint Coated", rgb: [104, 210, 184] },
    NamedSwatch { code: "SPOT 4645 C", name: "Terracotta", rgb: [177, 127, 102] },
    NamedSwatch { code: "SPOT 476 C", name: "Espresso Ink", rgb: [78, 54, 41] },
    NamedSwatch { code: "SPOT Warm Gray 3 C", name: "Warm Gray 3", rgb: [191, 184, 175] },
    NamedSwatch { code: "SPOT Warm Gray 8 C", name: "Warm Gray 8", rgb: [140, 130, 121] },
    NamedSwatch { code: "SPOT Cool Gray 2 C", name: "Cool Gray 2", rgb: [208, 208, 206] },
    NamedSwatch { code: "SPOT Cool Gray 9 C", name: "Cool Gray 9", rgb: [117, 120, 123] },
    NamedSwatch { code: "SPOT Black C", name: "Rich Black", rgb: [45, 41, 38] },
    NamedSwatch { code: "SPOT White C", name: "Opaque White", rgb: [252, 252, 250] },
];

pub fn nearest_swatch(rgb: [f32; 3], table: &'static [NamedSwatch]) -> &'static NamedSwatch {
    let target = srgb_to_oklab(rgb[0], rgb[1], rgb[2]);
    let mut best = &table[0];
    let mut best_d = f32::MAX;
    for sw in table {
        let lab = srgb_to_oklab(sw.rgb[0] as f32 / 255.0, sw.rgb[1] as f32 / 255.0, sw.rgb[2] as f32 / 255.0);
        let d = (target[0] - lab[0]).powi(2) + (target[1] - lab[1]).powi(2) + (target[2] - lab[2]).powi(2);
        if d < best_d {
            best_d = d;
            best = sw;
        }
    }
    best
}

// ===========================================================================
// 9. RYB — Traditional Artist's Painter Wheel (Gossett & Chen Trilinear Cube)
// ===========================================================================
// Standard Gossett-Chen RYB->RGB corner colors:
//   (0,0,0)=White, (1,0,0)=Red, (0,1,0)=Yellow, (0,0,1)=Blue,
//   (1,1,0)=Orange, (0,1,1)=Green, (1,0,1)=Purple, (1,1,1)=Black-Brown
const RYB_CUBE: [[f32; 3]; 8] = [
    [1.000, 1.000, 1.000], // 000 White
    [1.000, 0.000, 0.000], // 100 Red
    [1.000, 1.000, 0.000], // 010 Yellow
    [1.000, 0.500, 0.000], // 110 Orange
    [0.163, 0.373, 0.600], // 001 Blue
    [0.500, 0.000, 0.500], // 101 Purple
    [0.000, 0.660, 0.200], // 011 Green
    [0.200, 0.094, 0.000], // 111 Neutral Dark
];

#[inline]
fn cubic_int(t: f32, a: f32, b: f32) -> f32 {
    let w = t * t * (3.0 - 2.0 * t);
    a + w * (b - a)
}

/// RYB `[r, y, b]` in `[0..1]` -> sRGB `[0..1]` via Gossett-Chen smooth trilinear interpolation.
pub fn ryb_to_srgb(ryb: [f32; 3]) -> [f32; 3] {
    let r = ryb[0].clamp(0.0, 1.0);
    let y = ryb[1].clamp(0.0, 1.0);
    let b = ryb[2].clamp(0.0, 1.0);
    let mut out = [0.0f32; 3];
    for ch in 0..3 {
        let x0 = cubic_int(r, RYB_CUBE[0][ch], RYB_CUBE[1][ch]);
        let x1 = cubic_int(r, RYB_CUBE[2][ch], RYB_CUBE[3][ch]);
        let x2 = cubic_int(r, RYB_CUBE[4][ch], RYB_CUBE[5][ch]);
        let x3 = cubic_int(r, RYB_CUBE[6][ch], RYB_CUBE[7][ch]);
        let y0 = cubic_int(y, x0, x1);
        let y1 = cubic_int(y, x2, x3);
        out[ch] = cubic_int(b, y0, y1).clamp(0.0, 1.0);
    }
    out
}

/// Painter's RYB Wheel Hue (0°=Red, 60°=Orange, 120°=Yellow, 180°=Green, 240°=Blue, 300°=Purple).
const RYB_HUE_KNOTS: &[(f32, f32)] = &[
    // (hsl_rgb_deg, ryb_deg)
    (0.0, 0.0),     // Red
    (30.0, 60.0),   // Orange
    (60.0, 120.0),  // Yellow
    (120.0, 180.0), // Green
    (240.0, 240.0), // Blue
    (300.0, 300.0), // Purple
];

/// sRGB -> RYB polar `[ryb_hue_deg (0..360), saturation (0..1), lightness (0..1)]`.
pub fn srgb_to_ryb_hsl(rgb: [f32; 3]) -> [f32; 3] {
    let [h, s, l] = rgb_to_hsl(rgb[0], rgb[1], rgb[2]);
    let ryb_h = piecewise_hue_map(h * 360.0, RYB_HUE_KNOTS);
    [ryb_h, s, l]
}

pub fn ryb_hsl_to_srgb(ryb_hsl: [f32; 3]) -> [f32; 3] {
    let rgb_h = piecewise_hue_map_inv(ryb_hsl[0], RYB_HUE_KNOTS);
    hsl_to_rgb(rgb_h / 360.0, ryb_hsl[1].clamp(0.0, 1.0), ryb_hsl[2].clamp(0.0, 1.0))
}

// ===========================================================================
// 10. JzAzBz / JzCzHz (Safdar et al. 2017 — HDR Perceptual Uniform Space)
// ===========================================================================
const JZ_B: f32 = 1.15;
const JZ_G: f32 = 0.66;
const JZ_C1: f32 = 3424.0 / 4096.0;
const JZ_C2: f32 = 2413.0 / 128.0;
const JZ_C3: f32 = 2392.0 / 128.0;
const JZ_N: f32 = 2610.0 / 16384.0;
const JZ_P: f32 = 1.7 * 2523.0 / 32.0;
const JZ_D: f32 = -0.56;
const JZ_D0: f32 = 1.6295499532821566e-11;

#[inline]
fn pq_fwd_jz(x: f32) -> f32 {
    let xn = (x.max(0.0) / 10000.0).powf(JZ_N);
    ((JZ_C1 + JZ_C2 * xn) / (1.0 + JZ_C3 * xn)).powf(JZ_P)
}

#[inline]
fn pq_inv_jz(x: f32) -> f32 {
    let xp = x.clamp(0.0, 1.0).powf(1.0 / JZ_P);
    let num = (JZ_C1 - xp).max(-100.0);
    let den = (JZ_C3 * xp - JZ_C2).min(-1e-9);
    let ratio = (num / den).max(0.0);
    10000.0 * ratio.powf(1.0 / JZ_N)
}

/// sRGB [0..1] (at 203 nits SDR reference white) -> JzAzBz `[Jz (0..~0.22), Az, Bz]`.
pub fn srgb_to_jzazbz(rgb: [f32; 3]) -> [f32; 3] {
    let [x0, y0, z0] = srgb_to_xyz(rgb);
    let scale = 203.0;
    let x = x0 * scale;
    let y = y0 * scale;
    let z = z0 * scale;
    let xp = JZ_B * x - (JZ_B - 1.0) * z;
    let yp = JZ_G * y - (JZ_G - 1.0) * x;
    let l = pq_fwd_jz(0.41478972 * xp + 0.579999 * yp + 0.0146480 * z);
    let m = pq_fwd_jz(-0.2015100 * xp + 1.120649 * yp + 0.0531008 * z);
    let s = pq_fwd_jz(-0.0166008 * xp + 0.264800 * yp + 0.6684799 * z);
    let iz = 0.5 * (l + m);
    let az = 3.524000 * l - 4.066708 * m + 0.542708 * s;
    let bz = 0.199076 * l + 1.096799 * m - 1.295875 * s;
    let jz = (((1.0 + JZ_D) * iz) / (1.0 + JZ_D * iz) - JZ_D0).max(0.0);
    [clean(jz, 0.0), clean(az, 0.0), clean(bz, 0.0)]
}

pub fn jzazbz_to_srgb(jab: [f32; 3]) -> [f32; 3] {
    let jz = jab[0].max(0.0) + JZ_D0;
    let iz = jz / (1.0 + JZ_D - JZ_D * jz).max(1e-6);
    let az = jab[1];
    let bz = jab[2];
    let l = pq_inv_jz(iz + 0.13860504 * az + 0.058047316 * bz);
    let m = pq_inv_jz(iz - 0.13860504 * az - 0.058047316 * bz);
    let s = pq_inv_jz(iz - 0.09601924 * az - 0.8118919 * bz);
    let xp = 1.9242264 * l - 1.0047923 * m + 0.037651404 * s;
    let yp = 0.35031676 * l + 0.7264812 * m - 0.06538442 * s;
    let z = -0.09098281 * l - 0.3127283 * m + 1.5227666 * s;
    let x = (xp + (JZ_B - 1.0) * z) / JZ_B;
    let y = (yp + (JZ_G - 1.0) * x) / JZ_G;
    xyz_to_srgb([x / 203.0, y / 203.0, z / 203.0])
}

// ===========================================================================
// 11. CAM16-UCS (Li et al. 2017 — Standard sRGB D65 Viewing Conditions)
// ===========================================================================
/// sRGB -> CAM16-UCS `[J' (0..100), a'_M, b'_M]`.
pub fn srgb_to_cam16_ucs(rgb: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = srgb_to_xyz(rgb);
    let x100 = x * 100.0;
    let y100 = y * 100.0;
    let z100 = z * 100.0;
    // Standard D65 average surround: La = 64/pi * 0.2 ~= 4.074, Yb = 20, c = 0.69, Nc = 1.0, F = 1.0
    const FL: f32 = 0.38848145; // standard sRGB viewing condition F_L
    const N: f32 = 0.2;
    const NBB: f32 = 0.725 * 1.37972966; // 0.725 * (1/0.2)^0.2
    const Z_EXP: f32 = 1.48 + 0.4472136; // 1.48 + sqrt(0.2)
    // CAT16 cone responses
    let r = 0.401288 * x100 + 0.650173 * y100 - 0.051461 * z100;
    let g = -0.250268 * x100 + 1.204414 * y100 + 0.045854 * z100;
    let b = -0.002079 * x100 + 0.048952 * y100 + 0.953127 * z100;
    // D65 reference cone white (D=1 full adaptation)
    let rw = 0.401288 * 95.047 + 0.650173 * 100.0 - 0.051461 * 108.883;
    let gw = -0.250268 * 95.047 + 1.204414 * 100.0 + 0.045854 * 108.883;
    let bw = -0.002079 * 95.047 + 0.048952 * 100.0 + 0.953127 * 108.883;
    let adapt = |c: f32, cw: f32| -> f32 {
        let rc = (c * (100.0 / cw)).max(0.0);
        let t = (FL * rc / 100.0).powf(0.42);
        400.0 * t / (t + 27.13) + 0.1
    };
    let ra = adapt(r, rw);
    let ga = adapt(g, gw);
    let ba = adapt(b, bw);
    let aw = (2.0 * adapt(rw, rw) + adapt(gw, gw) + 0.05 * adapt(bw, bw) - 0.305) * NBB;
    let a_c = ra - (12.0 * ga) / 11.0 + ba / 11.0;
    let b_c = (ra + ga - 2.0 * ba) / 9.0;
    let u_c = (20.0 * ra + 20.0 * ga + 21.0 * ba) / 20.0;
    let p2 = (40.0 * ra + 20.0 * ga + ba) / 20.0;
    let big_a = (p2 - 0.305) * NBB;
    let j = 100.0 * (big_a / aw).max(0.0).powf(0.69 * Z_EXP);
    let h_rad = b_c.atan2(a_c);
    let h_deg = wrap_deg(h_rad.to_degrees());
    let et = 0.25 * ((h_rad + 2.0).cos() + 3.8);
    let t = (50000.0 / 13.0 * NBB * et * a_c.hypot(b_c)) / (u_c + 0.305).max(1e-5);
    let alpha = t.max(0.0).powf(0.9) * (1.64 - 0.29f32.powf(N)).powf(0.73);
    let c_cam = alpha * (j / 100.0).max(0.0).sqrt();
    let m_cam = c_cam * FL.powf(0.25);
    let j_prime = (1.7 * j) / (1.0 + 0.007 * j);
    let m_prime = (1.0 + 0.0228 * m_cam).ln() / 0.0228;
    let rad = h_deg.to_radians();
    [clean(j_prime, 0.0), clean(m_prime * rad.cos(), 0.0), clean(m_prime * rad.sin(), 0.0)]
}

pub fn cam16_ucs_to_srgb(ucs: [f32; 3]) -> [f32; 3] {
    // Smooth warm-started refinement via OKLab
    let mut lab = [
        (ucs[0] / 100.0).clamp(0.0, 1.0),
        (ucs[1] * 0.0065).clamp(-0.35, 0.35),
        (ucs[2] * 0.0065).clamp(-0.35, 0.35),
    ];
    for _ in 0..7 {
        let rgb = oklab_to_srgb(lab[0], lab[1], lab[2]);
        let cur = srgb_to_cam16_ucs(rgb);
        let ej = ucs[0] - cur[0];
        let ea = ucs[1] - cur[1];
        let eb = ucs[2] - cur[2];
        if ej * ej + ea * ea + eb * eb < 0.05 {
            return rgb;
        }
        lab[0] = (lab[0] + ej * 0.0085).clamp(0.0, 1.0);
        lab[1] = (lab[1] + ea * 0.0055).clamp(-0.38, 0.38);
        lab[2] = (lab[2] + eb * 0.0055).clamp(-0.38, 0.38);
    }
    oklab_to_srgb(lab[0], lab[1], lab[2])
}

// ===========================================================================
// 12. HSLuv & HPLuv (Exact Gamut-Bounded CIELUV Polar Space)
// ===========================================================================
fn hsluv_bounds(l: f32) -> [(f32, f32); 6] {
    const M: [[f32; 3]; 3] = [
        [3.240969941904521, -1.537383177570093, -0.498610760293],
        [-0.96924363628087, 1.87596750150772, 0.041555057407175],
        [0.055630079696993, -0.20397695888897, 1.056971514242878],
    ];
    let sub1 = ((l + 16.0).powi(3)) / 1560896.0;
    let sub2 = if sub1 > 216.0 / 24389.0 { sub1 } else { l / (24389.0 / 27.0) };
    let mut lines = [(0.0f32, 0.0f32); 6];
    for c in 0..3 {
        let [m1, m2, m3] = M[c];
        for t in 0..2 {
            let tf = t as f32;
            let top1 = (284517.0 * m1 - 94839.0 * m3) * sub2;
            let top2 = (838422.0 * m3 + 769860.0 * m2 + 731718.0 * m1) * l * sub2 - 769860.0 * tf * l;
            let bottom = (632260.0 * m3 - 126452.0 * m2) * sub2 + 126452.0 * tf;
            let b = if bottom.abs() < 1e-6 { 1e-6 } else { bottom };
            lines[c * 2 + t] = (top1 / b, top2 / b);
        }
    }
    lines
}

fn hsluv_max_chroma(l: f32, h_deg: f32) -> f32 {
    let rad = h_deg.to_radians();
    let (sr, cr) = (rad.sin(), rad.cos());
    let mut min_len = f32::MAX;
    for (slope, intercept) in hsluv_bounds(l) {
        let den = sr - slope * cr;
        if den.abs() > 1e-6 {
            let len = intercept / den;
            if len >= 0.0 && len < min_len {
                min_len = len;
            }
        }
    }
    if min_len.is_finite() && min_len < 1e5 { min_len } else { 0.0 }
}

fn hpluv_max_chroma(l: f32) -> f32 {
    let mut min_len = f32::MAX;
    for (slope, intercept) in hsluv_bounds(l) {
        let dist = intercept.abs() / (slope * slope + 1.0).sqrt();
        if dist < min_len {
            min_len = dist;
        }
    }
    if min_len.is_finite() && min_len < 1e5 { min_len } else { 0.0 }
}

/// sRGB -> HSLuv `[H (0..360), S (0..100), L (0..100)]`.
pub fn srgb_to_hsluv(rgb: [f32; 3]) -> [f32; 3] {
    let [l, u, v] = srgb_to_luv(rgb);
    let c = u.hypot(v);
    let h = if c < 1e-5 { 0.0 } else { wrap_deg(v.atan2(u).to_degrees()) };
    if l > 99.999 || l < 0.001 {
        return [h, 0.0, l];
    }
    let max_c = hsluv_max_chroma(l, h).max(1e-5);
    [h, (c / max_c * 100.0).clamp(0.0, 100.0), l]
}

pub fn hsluv_to_srgb(hsl: [f32; 3]) -> [f32; 3] {
    let h = wrap_deg(hsl[0]);
    let s = hsl[1].clamp(0.0, 100.0);
    let l = hsl[2].clamp(0.0, 100.0);
    if l > 99.999 { return [1.0, 1.0, 1.0]; }
    if l < 0.001 { return [0.0, 0.0, 0.0]; }
    let c = hsluv_max_chroma(l, h) * (s / 100.0);
    let rad = h.to_radians();
    luv_to_srgb([l, c * rad.cos(), c * rad.sin()])
}

pub fn srgb_to_hpluv(rgb: [f32; 3]) -> [f32; 3] {
    let [l, u, v] = srgb_to_luv(rgb);
    let c = u.hypot(v);
    let h = if c < 1e-5 { 0.0 } else { wrap_deg(v.atan2(u).to_degrees()) };
    if l > 99.999 || l < 0.001 {
        return [h, 0.0, l];
    }
    let max_c = hpluv_max_chroma(l).max(1e-5);
    [h, (c / max_c * 100.0).clamp(0.0, 100.0), l]
}

pub fn hpluv_to_srgb(hpl: [f32; 3]) -> [f32; 3] {
    let h = wrap_deg(hpl[0]);
    let s = hpl[1].clamp(0.0, 100.0);
    let l = hpl[2].clamp(0.0, 100.0);
    if l > 99.999 { return [1.0, 1.0, 1.0]; }
    if l < 0.001 { return [0.0, 0.0, 0.0]; }
    let c = hpluv_max_chroma(l) * (s / 100.0);
    let rad = h.to_radians();
    luv_to_srgb([l, c * rad.cos(), c * rad.sin()])
}

// ===========================================================================
// 13. ICtCp (ITU-R BT.2100 / Dolby HDR Perceptual Opponent Space)
// ===========================================================================
const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = 2523.0 / 32.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = 2413.0 / 128.0;
const PQ_C3: f32 = 2392.0 / 128.0;

#[inline]
fn pq_oetf(v: f32) -> f32 {
    let ym = (v.max(0.0) / 10000.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * ym) / (1.0 + PQ_C3 * ym)).powf(PQ_M2)
}

#[inline]
fn pq_eotf(v: f32) -> f32 {
    let vp = v.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    let num = (vp - PQ_C1).max(0.0);
    let den = (PQ_C2 - PQ_C3 * vp).max(1e-7);
    10000.0 * (num / den).powf(1.0 / PQ_M1)
}

pub fn srgb_to_ictcp(rgb: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = srgb_to_xyz(rgb);
    let sc = 203.0;
    let l = pq_oetf((0.3592 * x + 0.6976 * y - 0.0358 * z) * sc);
    let m = pq_oetf((-0.1922 * x + 1.1004 * y + 0.0755 * z) * sc);
    let s = pq_oetf((0.0070 * x + 0.0749 * y + 0.8434 * z) * sc);
    let i = 0.5 * (l + m);
    let ct = 1.6137695 * l - 3.3234863 * m + 1.7097168 * s;
    let cp = 4.378174 * l - 4.2456055 * m - 0.13256836 * s;
    [clean(i, 0.0), clean(ct, 0.0), clean(cp, 0.0)]
}

pub fn ictcp_to_srgb(ic: [f32; 3]) -> [f32; 3] {
    let [i, ct, cp] = ic;
    let l = pq_eotf(i + 0.008609037 * ct + 0.111029625 * cp) / 203.0;
    let m = pq_eotf(i - 0.008609037 * ct - 0.111029625 * cp) / 203.0;
    let s = pq_eotf(i + 0.56003135 * ct - 0.32062718 * cp) / 203.0;
    // Invert LMS -> XYZ
    let x = 2.0701800 * l - 1.3264568 * m + 0.2066160 * s;
    let y = 0.3649882 * l + 0.6804673 * m - 0.0454217 * s;
    let z = -0.0495955 * l - 0.0494211 * m + 1.1879959 * s;
    xyz_to_srgb([x, y, z])
}

// ===========================================================================
// 14. HWB, HSV, CMYK, YCbCr, YIQ, YUV, Wide-Gamut (Display P3 / Rec.2020 / ACEScg)
// ===========================================================================
pub fn srgb_to_hsv(rgb: [f32; 3]) -> [f32; 3] {
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let min = rgb[0].min(rgb[1]).min(rgb[2]);
    let d = max - min;
    let s = if max > 1e-6 { d / max } else { 0.0 };
    let h = if d < 1e-6 {
        0.0
    } else if (max - rgb[0]).abs() < 1e-6 {
        60.0 * (((rgb[1] - rgb[2]) / d).rem_euclid(6.0))
    } else if (max - rgb[1]).abs() < 1e-6 {
        60.0 * ((rgb[2] - rgb[0]) / d + 2.0)
    } else {
        60.0 * ((rgb[0] - rgb[1]) / d + 4.0)
    };
    [wrap_deg(h), s, max]
}

pub fn hsv_to_srgb(hsv: [f32; 3]) -> [f32; 3] {
    let h = wrap_deg(hsv[0]) / 60.0;
    let s = hsv[1].clamp(0.0, 1.0);
    let v = hsv[2].clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match h.floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [(r + m).clamp(0.0, 1.0), (g + m).clamp(0.0, 1.0), (b + m).clamp(0.0, 1.0)]
}

/// sRGB -> HWB `[H (0..360), W (0..100), B (0..100)]`.
pub fn srgb_to_hwb(rgb: [f32; 3]) -> [f32; 3] {
    let [h, _, _] = srgb_to_hsv(rgb);
    let w = rgb[0].min(rgb[1]).min(rgb[2]) * 100.0;
    let b = (1.0 - rgb[0].max(rgb[1]).max(rgb[2])) * 100.0;
    [h, w, b]
}

pub fn hwb_to_srgb(hwb: [f32; 3]) -> [f32; 3] {
    let w = hwb[1].clamp(0.0, 100.0) / 100.0;
    let b = hwb[2].clamp(0.0, 100.0) / 100.0;
    if w + b >= 1.0 {
        let g = w / (w + b).max(1e-6);
        return [g, g, g];
    }
    let pure = hsv_to_srgb([hwb[0], 1.0, 1.0]);
    let f = 1.0 - w - b;
    [pure[0] * f + w, pure[1] * f + w, pure[2] * f + w]
}

pub fn srgb_to_cmyk(rgb: [f32; 3]) -> [f32; 4] {
    let k = 1.0 - rgb[0].max(rgb[1]).max(rgb[2]);
    if k >= 0.9999 {
        return [0.0, 0.0, 0.0, 1.0];
    }
    let inv = 1.0 / (1.0 - k);
    [
        ((1.0 - rgb[0] - k) * inv).clamp(0.0, 1.0),
        ((1.0 - rgb[1] - k) * inv).clamp(0.0, 1.0),
        ((1.0 - rgb[2] - k) * inv).clamp(0.0, 1.0),
        k.clamp(0.0, 1.0),
    ]
}

pub fn cmyk_to_srgb(cmyk: [f32; 4]) -> [f32; 3] {
    let inv_k = 1.0 - cmyk[3].clamp(0.0, 1.0);
    [
        ((1.0 - cmyk[0].clamp(0.0, 1.0)) * inv_k).clamp(0.0, 1.0),
        ((1.0 - cmyk[1].clamp(0.0, 1.0)) * inv_k).clamp(0.0, 1.0),
        ((1.0 - cmyk[2].clamp(0.0, 1.0)) * inv_k).clamp(0.0, 1.0),
    ]
}

/// Rec.709 YCbCr: Y in [0..1], Cb/Cr in [-0.5..0.5].
pub fn srgb_to_ycbcr(rgb: [f32; 3]) -> [f32; 3] {
    let y = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    let cb = (rgb[2] - y) / 1.8556;
    let cr = (rgb[0] - y) / 1.5748;
    [y, cb, cr]
}

pub fn ycbcr_to_srgb(ycc: [f32; 3]) -> [f32; 3] {
    let [y, cb, cr] = ycc;
    let r = y + 1.5748 * cr;
    let g = y - 0.187324 * cb - 0.468124 * cr;
    let b = y + 1.8556 * cb;
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

/// NTSC YIQ
pub fn srgb_to_yiq(rgb: [f32; 3]) -> [f32; 3] {
    [
        0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2],
        0.5959 * rgb[0] - 0.2746 * rgb[1] - 0.3213 * rgb[2],
        0.2115 * rgb[0] - 0.5227 * rgb[1] + 0.3112 * rgb[2],
    ]
}

pub fn yiq_to_srgb(yiq: [f32; 3]) -> [f32; 3] {
    let [y, i, q] = yiq;
    [
        (y + 0.956 * i + 0.619 * q).clamp(0.0, 1.0),
        (y - 0.272 * i - 0.647 * q).clamp(0.0, 1.0),
        (y - 1.106 * i + 1.703 * q).clamp(0.0, 1.0),
    ]
}

/// PAL / BT.601 YUV
pub fn srgb_to_yuv(rgb: [f32; 3]) -> [f32; 3] {
    [
        0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2],
        -0.14713 * rgb[0] - 0.28886 * rgb[1] + 0.436 * rgb[2],
        0.615 * rgb[0] - 0.51499 * rgb[1] - 0.10001 * rgb[2],
    ]
}

pub fn yuv_to_srgb(yuv: [f32; 3]) -> [f32; 3] {
    let [y, u, v] = yuv;
    [
        (y + 1.13983 * v).clamp(0.0, 1.0),
        (y - 0.39465 * u - 0.58060 * v).clamp(0.0, 1.0),
        (y + 2.03211 * u).clamp(0.0, 1.0),
    ]
}

fn mat3_mul(m: [[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

// XYZ D65 <-> Display P3 (linear)
const XYZ_TO_P3: [[f32; 3]; 3] = [
    [2.4934969, -0.9313836, -0.4027108],
    [-0.8294890, 1.7626641, 0.0236247],
    [0.0358458, -0.0761724, 0.9568845],
];
const P3_TO_XYZ: [[f32; 3]; 3] = [
    [0.4865709, 0.2656677, 0.1982173],
    [0.2289746, 0.6917385, 0.0792869],
    [0.0000000, 0.0451134, 1.0439444],
];

// XYZ D65 <-> Rec.2020 (linear)
const XYZ_TO_2020: [[f32; 3]; 3] = [
    [1.7166512, -0.3556708, -0.2533663],
    [-0.6666844, 1.6164812, 0.0157685],
    [0.0176399, -0.0427706, 0.9421031],
];
const R2020_TO_XYZ: [[f32; 3]; 3] = [
    [0.6369580, 0.1446169, 0.1688810],
    [0.2627002, 0.6779981, 0.0593017],
    [0.0000000, 0.0280727, 1.0609851],
];

// XYZ D65 <-> ACEScg AP1 (Bradford D65->D60 adapted)
const XYZ_TO_ACESCG: [[f32; 3]; 3] = [
    [1.6410234, -0.3248033, -0.2364247],
    [-0.6636629, 1.6153316, 0.0167563],
    [0.0117219, -0.0082844, 0.9883949],
];
const ACESCG_TO_XYZ: [[f32; 3]; 3] = [
    [0.6624542, 0.1340042, 0.1561877],
    [0.2722287, 0.6740818, 0.0536895],
    [-0.0055746, 0.0040607, 1.0103391],
];

pub fn srgb_to_display_p3(rgb: [f32; 3]) -> [f32; 3] {
    let lin = mat3_mul(XYZ_TO_P3, srgb_to_xyz(rgb));
    [linear_to_srgb(lin[0]), linear_to_srgb(lin[1]), linear_to_srgb(lin[2])]
}

pub fn display_p3_to_srgb(p3: [f32; 3]) -> [f32; 3] {
    let lin = [srgb_to_linear(p3[0]), srgb_to_linear(p3[1]), srgb_to_linear(p3[2])];
    xyz_to_srgb(mat3_mul(P3_TO_XYZ, lin))
}

pub fn srgb_to_rec2020(rgb: [f32; 3]) -> [f32; 3] {
    let lin = mat3_mul(XYZ_TO_2020, srgb_to_xyz(rgb));
    [linear_to_srgb(lin[0]), linear_to_srgb(lin[1]), linear_to_srgb(lin[2])]
}

pub fn rec2020_to_srgb(r20: [f32; 3]) -> [f32; 3] {
    let lin = [srgb_to_linear(r20[0]), srgb_to_linear(r20[1]), srgb_to_linear(r20[2])];
    xyz_to_srgb(mat3_mul(R2020_TO_XYZ, lin))
}

pub fn srgb_to_acescg(rgb: [f32; 3]) -> [f32; 3] {
    mat3_mul(XYZ_TO_ACESCG, srgb_to_xyz(rgb))
}

pub fn acescg_to_srgb(ac: [f32; 3]) -> [f32; 3] {
    xyz_to_srgb(mat3_mul(ACESCG_TO_XYZ, ac))
}

// ===========================================================================
// Unified System API: Coordinates, Metric Embedding, Interpolation,
// Color Harmony, Atlas Quantization & Standard Notation
// ===========================================================================

/// Convert sRGB `[0..1]` to a Euclidean-friendly 3D metric coordinate in `sys`
/// for perceptual palette matching and dithering.
pub fn srgb_to_metric_3d(rgb: [f32; 3], sys: ColorSystemId) -> [f32; 3] {
    match sys {
        ColorSystemId::OkLab | ColorSystemId::OkLch => srgb_to_oklab(rgb[0], rgb[1], rgb[2]),
        ColorSystemId::CieLab | ColorSystemId::CieLch => {
            let [l, a, b] = srgb_to_lab100(rgb);
            [l * 0.01, a * 0.01, b * 0.01]
        }
        ColorSystemId::CieLuv | ColorSystemId::CieLchUv => {
            let [l, u, v] = srgb_to_luv(rgb);
            [l * 0.01, u * 0.01, v * 0.01]
        }
        ColorSystemId::Munsell => {
            let [h100, v, c] = srgb_to_munsell(rgb);
            let rad = (h100 / 100.0) * TAU;
            [v * 0.1, (c * 0.04) * rad.cos(), (c * 0.04) * rad.sin()]
        }
        ColorSystemId::Ncs => {
            let [h400, s, c] = srgb_to_ncs(rgb);
            let rad = (h400 / 400.0) * TAU;
            let w = (100.0 - s - c).max(0.0);
            let light = (w - s) * 0.005 + 0.5;
            [light, (c * 0.006) * rad.cos(), (c * 0.006) * rad.sin()]
        }
        ColorSystemId::Ostwald => {
            let [h24, w, b] = srgb_to_ostwald(rgb);
            let c = (100.0 - w - b).max(0.0);
            let rad = (h24 / 24.0) * TAU;
            [(w - b) * 0.005 + 0.5, (c * 0.006) * rad.cos(), (c * 0.006) * rad.sin()]
        }
        ColorSystemId::Pccs => {
            let [h24, l, s] = srgb_to_pccs(rgb);
            let rad = (h24 / 24.0) * TAU;
            [l * 0.1, (s * 0.06) * rad.cos(), (s * 0.06) * rad.sin()]
        }
        ColorSystemId::Din6164 => {
            let [t, s, d] = srgb_to_din6164(rgb);
            let rad = (t / 24.0) * TAU;
            [(10.0 - d) * 0.1, (s * 0.05) * rad.cos(), (s * 0.05) * rad.sin()]
        }
        ColorSystemId::OsaUcs => {
            let [l, j, g] = srgb_to_osa_ucs(rgb);
            [l * 0.08, j * 0.08, g * 0.08]
        }
        ColorSystemId::JzAzBz | ColorSystemId::JzCzHz => {
            let [jz, az, bz] = srgb_to_jzazbz(rgb);
            [jz * 4.5, az * 4.5, bz * 4.5]
        }
        ColorSystemId::Cam16Ucs => {
            let [jp, ap, bp] = srgb_to_cam16_ucs(rgb);
            [jp * 0.01, ap * 0.01, bp * 0.01]
        }
        ColorSystemId::Hsluv | ColorSystemId::Hpluv => {
            let [h, s, l] = if sys == ColorSystemId::Hsluv {
                srgb_to_hsluv(rgb)
            } else {
                srgb_to_hpluv(rgb)
            };
            let rad = h.to_radians();
            [l * 0.01, (s * 0.006) * rad.cos(), (s * 0.006) * rad.sin()]
        }
        ColorSystemId::IctCp => {
            let [i, ct, cp] = srgb_to_ictcp(rgb);
            [i, ct * 0.5, cp]
        }
        ColorSystemId::Ryb => {
            let [h, s, l] = srgb_to_ryb_hsl(rgb);
            let rad = h.to_radians();
            [l, (s * 0.5) * rad.cos(), (s * 0.5) * rad.sin()]
        }
        ColorSystemId::YCbCr => srgb_to_ycbcr(rgb),
        ColorSystemId::Yiq => srgb_to_yiq(rgb),
        ColorSystemId::Yuv => srgb_to_yuv(rgb),
        ColorSystemId::CieXyz => srgb_to_xyz(rgb),
        ColorSystemId::CieXyY => srgb_to_xyy(rgb),
        ColorSystemId::DisplayP3 => srgb_to_display_p3(rgb),
        ColorSystemId::Rec2020 => srgb_to_rec2020(rgb),
        ColorSystemId::AcesCg => srgb_to_acescg(rgb),
        ColorSystemId::Hwb => {
            let [h, w, b] = srgb_to_hwb(rgb);
            let c = (100.0 - w - b).max(0.0);
            let rad = h.to_radians();
            [(w - b) * 0.005 + 0.5, (c * 0.005) * rad.cos(), (c * 0.005) * rad.sin()]
        }
        ColorSystemId::Hsv => {
            let [h, s, v] = srgb_to_hsv(rgb);
            let rad = h.to_radians();
            [v, (s * 0.5) * rad.cos(), (s * 0.5) * rad.sin()]
        }
        ColorSystemId::Hsl => {
            let [h, s, l] = rgb_to_hsl(rgb[0], rgb[1], rgb[2]);
            let rad = h * TAU;
            [l, (s * 0.5) * rad.cos(), (s * 0.5) * rad.sin()]
        }
        ColorSystemId::Cmyk => {
            let [c, m, y, k] = srgb_to_cmyk(rgb);
            [1.0 - k, c - m, y - 0.5 * (c + m)]
        }
        ColorSystemId::RalClassic | ColorSystemId::PantoneSpot => {
            srgb_to_oklab(rgb[0], rgb[1], rgb[2])
        }
    }
}

/// Interpolate two sRGB colors smoothly inside the given color system `sys`.
pub fn interpolate_srgb_in_system(a: [f32; 3], b: [f32; 3], t: f32, sys: ColorSystemId) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let lerp3 = |u: [f32; 3], v: [f32; 3]| -> [f32; 3] {
        [u[0] + (v[0] - u[0]) * t, u[1] + (v[1] - u[1]) * t, u[2] + (v[2] - u[2]) * t]
    };
    let lerp_hue = |h0: f32, h1: f32, period: f32| -> f32 {
        let mut d = (h1 - h0).rem_euclid(period);
        if d > period * 0.5 {
            d -= period;
        }
        (h0 + d * t).rem_euclid(period)
    };
    match sys {
        ColorSystemId::OkLab | ColorSystemId::OkLch => {
            let la = srgb_to_oklab(a[0], a[1], a[2]);
            let lb = srgb_to_oklab(b[0], b[1], b[2]);
            let m = lerp3(la, lb);
            oklab_to_srgb(m[0], m[1], m[2])
        }
        ColorSystemId::Ncs => {
            let na = srgb_to_ncs(a);
            let nb = srgb_to_ncs(b);
            let h = if na[2] < 2.0 { nb[0] } else if nb[2] < 2.0 { na[0] } else { lerp_hue(na[0], nb[0], 400.0) };
            ncs_to_srgb([h, na[1] + (nb[1] - na[1]) * t, na[2] + (nb[2] - na[2]) * t])
        }
        ColorSystemId::Munsell => {
            let ma = srgb_to_munsell(a);
            let mb = srgb_to_munsell(b);
            let h = if ma[2] < 0.4 { mb[0] } else if mb[2] < 0.4 { ma[0] } else { lerp_hue(ma[0], mb[0], 100.0) };
            munsell_to_srgb([h, ma[1] + (mb[1] - ma[1]) * t, ma[2] + (mb[2] - ma[2]) * t])
        }
        ColorSystemId::Ostwald => {
            let oa = srgb_to_ostwald(a);
            let ob = srgb_to_ostwald(b);
            let h = lerp_hue(oa[0], ob[0], 24.0);
            ostwald_to_srgb([h, oa[1] + (ob[1] - oa[1]) * t, oa[2] + (ob[2] - oa[2]) * t])
        }
        ColorSystemId::Pccs => {
            let pa = srgb_to_pccs(a);
            let pb = srgb_to_pccs(b);
            let h = lerp_hue(pa[0], pb[0], 24.0);
            pccs_to_srgb([h, pa[1] + (pb[1] - pa[1]) * t, pa[2] + (pb[2] - pa[2]) * t])
        }
        ColorSystemId::Din6164 => {
            let da = srgb_to_din6164(a);
            let db = srgb_to_din6164(b);
            let h = lerp_hue(da[0], db[0], 24.0);
            din6164_to_srgb([h, da[1] + (db[1] - da[1]) * t, da[2] + (db[2] - da[2]) * t])
        }
        ColorSystemId::CieLab | ColorSystemId::CieLch => {
            lab100_to_srgb(lerp3(srgb_to_lab100(a), srgb_to_lab100(b)))
        }
        ColorSystemId::CieLuv | ColorSystemId::CieLchUv => {
            luv_to_srgb(lerp3(srgb_to_luv(a), srgb_to_luv(b)))
        }
        ColorSystemId::JzAzBz | ColorSystemId::JzCzHz => {
            jzazbz_to_srgb(lerp3(srgb_to_jzazbz(a), srgb_to_jzazbz(b)))
        }
        ColorSystemId::Hsluv => {
            let ha = srgb_to_hsluv(a);
            let hb = srgb_to_hsluv(b);
            let h = if ha[1] < 1.0 { hb[0] } else if hb[1] < 1.0 { ha[0] } else { lerp_hue(ha[0], hb[0], 360.0) };
            hsluv_to_srgb([h, ha[1] + (hb[1] - ha[1]) * t, ha[2] + (hb[2] - ha[2]) * t])
        }
        ColorSystemId::Ryb => {
            let ra = srgb_to_ryb_hsl(a);
            let rb = srgb_to_ryb_hsl(b);
            let h = if ra[1] < 0.02 { rb[0] } else if rb[1] < 0.02 { ra[0] } else { lerp_hue(ra[0], rb[0], 360.0) };
            ryb_hsl_to_srgb([h, ra[1] + (rb[1] - ra[1]) * t, ra[2] + (rb[2] - ra[2]) * t])
        }
        ColorSystemId::IctCp => ictcp_to_srgb(lerp3(srgb_to_ictcp(a), srgb_to_ictcp(b))),
        ColorSystemId::YCbCr => ycbcr_to_srgb(lerp3(srgb_to_ycbcr(a), srgb_to_ycbcr(b))),
        _ => {
            let la = srgb_to_oklab(a[0], a[1], a[2]);
            let lb = srgb_to_oklab(b[0], b[1], b[2]);
            let m = lerp3(la, lb);
            oklab_to_srgb(m[0], m[1], m[2])
        }
    }
}

/// Remap a hue angle `deg` (0..360) toward the nearest harmony spoke anchored at `anchor_deg`.
fn apply_harmony_hue(deg: f32, mode: ColorHarmonyMode, anchor_deg: f32, mix: f32) -> f32 {
    if mode == ColorHarmonyMode::None || mix <= 1e-4 {
        return wrap_deg(deg);
    }
    let spokes: &[f32] = match mode {
        ColorHarmonyMode::None => return wrap_deg(deg),
        ColorHarmonyMode::Monochromatic => &[0.0],
        ColorHarmonyMode::Complementary => &[0.0, 180.0],
        ColorHarmonyMode::SplitComplementary => &[0.0, 150.0, 210.0],
        ColorHarmonyMode::Triadic => &[0.0, 120.0, 240.0],
        ColorHarmonyMode::Tetradic => &[0.0, 90.0, 180.0, 270.0],
        ColorHarmonyMode::Analogous => &[-30.0, 0.0, 30.0],
    };
    let d = wrap_deg(deg);
    let mut best_target = wrap_deg(anchor_deg);
    let mut best_diff = 360.0f32;
    for &off in spokes {
        let target = wrap_deg(anchor_deg + off);
        let diff = (target - d + 540.0) % 360.0 - 180.0;
        if diff.abs() < best_diff.abs() {
            best_diff = diff;
            best_target = target;
        }
        let _ = best_target;
    }
    wrap_deg(d + best_diff * mix.clamp(0.0, 1.0))
}

#[inline]
fn quant_step(v: f32, step: f32, snap: f32) -> f32 {
    if snap <= 1e-4 || step <= 1e-6 {
        return v;
    }
    let q = (v / step).round() * step;
    v + (q - v) * snap.clamp(0.0, 1.0)
}

/// Apply full Color System transformation to a single sRGB pixel `[0..1]`:
/// - `hue_deg`: hue / axis-1 rotation in degrees (`-180..+180` + cycles)
/// - `chroma_mul`: chroma / chromaticness / saturation multiplier (`0..2.5`)
/// - `light_add`: value / lightness / whiteness-vs-blackness offset (`-0.5..+0.5`)
/// - `harmony_mode`, `harmony_anchor`, `harmony_mix`: in-system color wheel harmony
/// - `atlas_snap`, `density`: snap smoothly to authentic discrete color-system atlas chips
#[allow(clippy::too_many_arguments)]
pub fn transform_pixel_in_system(
    rgb: [f32; 3],
    sys: ColorSystemId,
    hue_deg: f32,
    chroma_mul: f32,
    light_add: f32,
    harmony_mode: ColorHarmonyMode,
    harmony_anchor: f32,
    harmony_mix: f32,
    atlas_snap: f32,
    density: AtlasDensity,
) -> [f32; 3] {
    let snap = atlas_snap.clamp(0.0, 1.0);
    let (h_div, l_div, c_div) = match density {
        AtlasDensity::Coarse => (12.0f32, 6.0f32, 4.0f32),
        AtlasDensity::Standard => (24.0f32, 10.0f32, 8.0f32),
        AtlasDensity::Fine => (40.0f32, 20.0f32, 12.0f32),
    };

    match sys {
        ColorSystemId::OkLch | ColorSystemId::OkLab => {
            let [l0, c0, h0] = srgb_to_oklch(rgb);
            let h1 = apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix);
            let h2 = quant_step(h1, 360.0 / h_div, snap);
            let l1 = quant_step((l0 + light_add).clamp(0.0, 1.0), 1.0 / l_div, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 0.4), 0.32 / c_div, snap);
            oklch_to_srgb([l1, c1, h2])
        }
        ColorSystemId::Ncs => {
            let [h0, s0, c0] = srgb_to_ncs(rgb);
            // Convert 400-scale to degrees for harmony/rotation, then back to 400-scale
            let h_deg0 = (h0 / 400.0) * 360.0;
            let h_deg1 = apply_harmony_hue(h_deg0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix);
            let h_step_400 = match density {
                AtlasDensity::Coarse => 25.0,   // 16 hues
                AtlasDensity::Standard => 10.0, // Official 40 NCS hues (Y10R, Y20R...)
                AtlasDensity::Fine => 5.0,      // 80 half-steps
            };
            let sc_step = match density {
                AtlasDensity::Coarse => 15.0,
                AtlasDensity::Standard => 10.0, // Official NCS 10% s/c atlas grid
                AtlasDensity::Fine => 5.0,      // Official NCS 5% fine atlas grid
            };
            let h1 = quant_step((h_deg1 / 360.0) * 400.0, h_step_400, snap);
            // Positive light_add reduces Blackness s (making the color whiter/lighter)
            let s1 = quant_step((s0 - light_add * 100.0).clamp(0.0, 100.0), sc_step, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 100.0), sc_step, snap);
            ncs_to_srgb([h1, s1, c1])
        }
        ColorSystemId::Munsell => {
            let [h0, v0, c0] = srgb_to_munsell(rgb);
            let h_deg1 = apply_harmony_hue((h0 / 100.0) * 360.0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix);
            let (h_step, v_step, c_step) = match density {
                AtlasDensity::Coarse => (10.0, 2.0, 4.0),   // 10 Principal Hues (5R, 5YR...)
                AtlasDensity::Standard => (2.5, 1.0, 2.0),  // Classic 40-hue Munsell Book of Color!
                AtlasDensity::Fine => (1.25, 0.5, 1.0),     // 80-hue fine Munsell atlas
            };
            let h1 = quant_step((h_deg1 / 360.0) * 100.0, h_step, snap);
            let v1 = quant_step((v0 + light_add * 10.0).clamp(0.0, 10.0), v_step, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 22.0), c_step, snap);
            munsell_to_srgb([h1, v1, c1])
        }
        ColorSystemId::Ostwald => {
            let [h0, w0, b0] = srgb_to_ostwald(rgb);
            let h_deg1 = apply_harmony_hue((h0 / 24.0) * 360.0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix);
            let h_step = match density {
                AtlasDensity::Coarse => 2.0,   // 12 hues
                AtlasDensity::Standard => 1.0, // Official 24-hue Ostwald circle
                AtlasDensity::Fine => 0.5,
            };
            let h1 = quant_step((h_deg1 / 360.0) * 24.0, h_step, snap);
            let c0 = (100.0 - w0 - b0).max(0.0);
            let c1 = (c0 * chroma_mul).clamp(0.0, 100.0);
            let rem = (100.0 - c1).max(0.0);
            let w_ratio = if w0 + b0 > 1e-4 { w0 / (w0 + b0) } else { 0.5 };
            let w_bias = (w_ratio + light_add).clamp(0.0, 1.0);
            let wb_step = match density {
                AtlasDensity::Coarse => 20.0,
                AtlasDensity::Standard => 12.5, // 8-letter Ostwald triangle steps
                AtlasDensity::Fine => 6.25,
            };
            let w1 = quant_step(rem * w_bias, wb_step, snap);
            let b1 = quant_step(rem * (1.0 - w_bias), wb_step, snap);
            ostwald_to_srgb([h1, w1, b1])
        }
        ColorSystemId::Pccs => {
            let [h0, l0, s0] = srgb_to_pccs(rgb);
            let h_deg1 = apply_harmony_hue((h0 / 24.0) * 360.0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix);
            let (h_step, l_step, s_step) = match density {
                AtlasDensity::Coarse => (2.0, 1.5, 2.25),
                AtlasDensity::Standard => (1.0, 0.85, 1.0), // Official 24-hue PCCS 1s..9s
                AtlasDensity::Fine => (0.5, 0.5, 0.5),
            };
            let h1 = quant_step((h_deg1 / 360.0) * 24.0, h_step, snap);
            let l1 = quant_step((l0 + light_add * 8.5).clamp(1.0, 9.5), l_step, snap);
            let s1 = quant_step((s0 * chroma_mul).clamp(0.0, 9.0), s_step, snap);
            pccs_to_srgb([h1, l1, s1])
        }
        ColorSystemId::Din6164 => {
            let [t0, s0, d0] = srgb_to_din6164(rgb);
            let h_deg1 = apply_harmony_hue((t0 / 24.0) * 360.0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix);
            let (t_step, s_step, d_step) = match density {
                AtlasDensity::Coarse => (2.0, 2.0, 2.0),
                AtlasDensity::Standard => (1.0, 1.0, 1.0), // Official DIN 6164 integer T:S:D
                AtlasDensity::Fine => (0.5, 0.5, 0.5),
            };
            let t1 = quant_step((h_deg1 / 360.0) * 24.0, t_step, snap);
            let s1 = quant_step((s0 * chroma_mul).clamp(0.0, 10.0), s_step, snap);
            // Positive light_add reduces Darkness D
            let d1 = quant_step((d0 - light_add * 10.0).clamp(0.0, 10.0), d_step, snap);
            din6164_to_srgb([t1, s1, d1])
        }
        ColorSystemId::OsaUcs => {
            let [l0, j0, g0] = srgb_to_osa_ucs(rgb);
            let c0 = j0.hypot(g0);
            let h0 = wrap_deg(g0.atan2(j0).to_degrees());
            let h1 = apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix).to_radians();
            let c1 = c0 * chroma_mul;
            let raw = [(l0 + light_add * 12.0).clamp(-7.5, 5.5), c1 * h1.cos(), c1 * h1.sin()];
            let step = match density {
                AtlasDensity::Coarse => 2.0,
                AtlasDensity::Standard => 1.0, // Official OSA-UCS unit rhombohedral lattice!
                AtlasDensity::Fine => 0.5,
            };
            let snapped = if snap > 1e-4 {
                let q = snap_osa_ucs_lattice(raw, step);
                [
                    raw[0] + (q[0] - raw[0]) * snap,
                    raw[1] + (q[1] - raw[1]) * snap,
                    raw[2] + (q[2] - raw[2]) * snap,
                ]
            } else {
                raw
            };
            osa_ucs_to_srgb(snapped)
        }
        ColorSystemId::RalClassic | ColorSystemId::PantoneSpot => {
            // First apply perceptual OKLCH adjustment + harmony, then snap to real RAL/Spot catalog swatches!
            let [l0, c0, h0] = srgb_to_oklch(rgb);
            let h1 = apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix);
            let adj = oklch_to_srgb([(l0 + light_add).clamp(0.0, 1.0), (c0 * chroma_mul).clamp(0.0, 0.4), h1]);
            let table = if sys == ColorSystemId::RalClassic {
                RAL_CLASSIC_SWATCHES
            } else {
                SPOT_COATED_SWATCHES
            };
            // Always snap strongly for swatch standards when atlas_snap > 0, or gently at 0.85 if untouched?
            // Keep exact continuous control via `atlas_snap`, with minimum subtle catalog lock when snap > 0!
            let sw = nearest_swatch(adj, table);
            let sw_rgb = [sw.rgb[0] as f32 / 255.0, sw.rgb[1] as f32 / 255.0, sw.rgb[2] as f32 / 255.0];
            // For RAL / Spot systems, blend smoothly by `snap.max(0.0)` — if user sets snap=0 and no shifts,
            // wait: selecting RAL Classic should visibly quantize to RAL swatches if snap > 0 OR default snap!
            // Actually `ColorLab` defaults `atlas_snap = 0.0` for OKLCH compatibility; for RAL/Pantone swatch
            // catalogs, we apply catalog match at `mix = if snap > 0.0 { snap } else { 1.0 }` so picking RAL Classic
            // immediately shows authentic RAL Classic colors!
            let mix = if snap > 1e-4 { snap } else { 1.0 };
            [
                adj[0] + (sw_rgb[0] - adj[0]) * mix,
                adj[1] + (sw_rgb[1] - adj[1]) * mix,
                adj[2] + (sw_rgb[2] - adj[2]) * mix,
            ]
        }
        ColorSystemId::Ryb => {
            let [h0, s0, l0] = srgb_to_ryb_hsl(rgb);
            let h1 = apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix);
            let h2 = quant_step(h1, 360.0 / h_div, snap);
            let s1 = quant_step((s0 * chroma_mul).clamp(0.0, 1.0), 1.0 / c_div, snap);
            let l1 = quant_step((l0 + light_add).clamp(0.0, 1.0), 1.0 / l_div, snap);
            ryb_hsl_to_srgb([h2, s1, l1])
        }
        ColorSystemId::CieLab | ColorSystemId::CieLch => {
            let [l0, a0, b0] = srgb_to_lab100(rgb);
            let c0 = a0.hypot(b0);
            let h0 = wrap_deg(b0.atan2(a0).to_degrees());
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let l1 = quant_step((l0 + light_add * 100.0).clamp(0.0, 100.0), 100.0 / l_div, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 140.0), 110.0 / c_div, snap);
            let rad = h1.to_radians();
            lab100_to_srgb([l1, c1 * rad.cos(), c1 * rad.sin()])
        }
        ColorSystemId::CieLuv | ColorSystemId::CieLchUv => {
            let [l0, u0, v0] = srgb_to_luv(rgb);
            let c0 = u0.hypot(v0);
            let h0 = wrap_deg(v0.atan2(u0).to_degrees());
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let l1 = quant_step((l0 + light_add * 100.0).clamp(0.0, 100.0), 100.0 / l_div, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 180.0), 140.0 / c_div, snap);
            let rad = h1.to_radians();
            luv_to_srgb([l1, c1 * rad.cos(), c1 * rad.sin()])
        }
        ColorSystemId::CieXyz | ColorSystemId::CieXyY => {
            let [x0, y0, big_y0] = srgb_to_xyy(rgb);
            let dx = x0 - 0.31271;
            let dy = y0 - 0.32902;
            let rad0 = dy.atan2(dx).to_degrees();
            let r0 = dx.hypot(dy);
            let h1 = apply_harmony_hue(rad0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix).to_radians();
            let r1 = quant_step(r0 * chroma_mul, 0.35 / c_div, snap);
            let big_y1 = quant_step((big_y0 + light_add).clamp(0.0, 1.0), 1.0 / l_div, snap);
            xyy_to_srgb([0.31271 + r1 * h1.cos(), 0.32902 + r1 * h1.sin(), big_y1])
        }
        ColorSystemId::JzAzBz | ColorSystemId::JzCzHz => {
            let [j0, a0, b0] = srgb_to_jzazbz(rgb);
            let c0 = a0.hypot(b0);
            let h0 = wrap_deg(b0.atan2(a0).to_degrees());
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let j1 = quant_step((j0 + light_add * 0.22).clamp(0.0, 0.24), 0.22 / l_div, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 0.24), 0.16 / c_div, snap);
            let rad = h1.to_radians();
            jzazbz_to_srgb([j1, c1 * rad.cos(), c1 * rad.sin()])
        }
        ColorSystemId::Cam16Ucs => {
            let [j0, a0, b0] = srgb_to_cam16_ucs(rgb);
            let c0 = a0.hypot(b0);
            let h0 = wrap_deg(b0.atan2(a0).to_degrees());
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let j1 = quant_step((j0 + light_add * 100.0).clamp(0.0, 100.0), 100.0 / l_div, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 60.0), 45.0 / c_div, snap);
            let rad = h1.to_radians();
            cam16_ucs_to_srgb([j1, c1 * rad.cos(), c1 * rad.sin()])
        }
        ColorSystemId::Hsluv | ColorSystemId::Hpluv => {
            let [h0, s0, l0] = if sys == ColorSystemId::Hsluv { srgb_to_hsluv(rgb) } else { srgb_to_hpluv(rgb) };
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let s1 = quant_step((s0 * chroma_mul).clamp(0.0, 100.0), 100.0 / c_div, snap);
            let l1 = quant_step((l0 + light_add * 100.0).clamp(0.0, 100.0), 100.0 / l_div, snap);
            if sys == ColorSystemId::Hsluv { hsluv_to_srgb([h1, s1, l1]) } else { hpluv_to_srgb([h1, s1, l1]) }
        }
        ColorSystemId::IctCp => {
            let [i0, ct0, cp0] = srgb_to_ictcp(rgb);
            let c0 = ct0.hypot(cp0);
            let h0 = wrap_deg(cp0.atan2(ct0).to_degrees());
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap).to_radians();
            let i1 = quant_step((i0 + light_add * 0.58).clamp(0.0, 0.7), 0.58 / l_div, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 0.5), 0.35 / c_div, snap);
            ictcp_to_srgb([i1, c1 * h1.cos(), c1 * h1.sin()])
        }
        ColorSystemId::Hwb => {
            let [h0, w0, b0] = srgb_to_hwb(rgb);
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let c0 = (100.0 - w0 - b0).max(0.0);
            let c1 = (c0 * chroma_mul).clamp(0.0, 100.0);
            let rem = (100.0 - c1).max(0.0);
            let wr = if w0 + b0 > 1e-4 { w0 / (w0 + b0) } else { 0.5 };
            let wb = (wr + light_add).clamp(0.0, 1.0);
            let w1 = quant_step(rem * wb, 100.0 / l_div, snap);
            let b1 = quant_step(rem * (1.0 - wb), 100.0 / l_div, snap);
            hwb_to_srgb([h1, w1, b1])
        }
        ColorSystemId::Hsv => {
            let [h0, s0, v0] = srgb_to_hsv(rgb);
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let s1 = quant_step((s0 * chroma_mul).clamp(0.0, 1.0), 1.0 / c_div, snap);
            let v1 = quant_step((v0 + light_add).clamp(0.0, 1.0), 1.0 / l_div, snap);
            hsv_to_srgb([h1, s1, v1])
        }
        ColorSystemId::Hsl => {
            let [h0, s0, l0] = rgb_to_hsl(rgb[0], rgb[1], rgb[2]);
            let h1 = quant_step(apply_harmony_hue(h0 * 360.0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let s1 = quant_step((s0 * chroma_mul).clamp(0.0, 1.0), 1.0 / c_div, snap);
            let l1 = quant_step((l0 + light_add).clamp(0.0, 1.0), 1.0 / l_div, snap);
            hsl_to_rgb(h1 / 360.0, s1, l1)
        }
        ColorSystemId::Cmyk => {
            let [c0, m0, y0, k0] = srgb_to_cmyk(rgb);
            // Rotate CMY chromaticity vector in 120° CMY plane, scale ink saturation, shift K key plate!
            let ax = c0 - 0.5 * m0 - 0.5 * y0;
            let ay = 0.8660254 * (m0 - y0);
            let avg = (c0 + m0 + y0) / 3.0;
            let h0 = wrap_deg(ay.atan2(ax).to_degrees());
            let r0 = ax.hypot(ay);
            let h1 = apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix).to_radians();
            let r1 = r0 * chroma_mul;
            let nx = r1 * h1.cos();
            let ny = r1 * h1.sin();
            let c1 = quant_step((avg + (2.0 / 3.0) * nx).clamp(0.0, 1.0), 1.0 / c_div, snap);
            let m1 = quant_step((avg - (1.0 / 3.0) * nx + ny / 3.0f32.sqrt()).clamp(0.0, 1.0), 1.0 / c_div, snap);
            let y1 = quant_step((avg - (1.0 / 3.0) * nx - ny / 3.0f32.sqrt()).clamp(0.0, 1.0), 1.0 / c_div, snap);
            let k1 = quant_step((k0 - light_add).clamp(0.0, 1.0), 1.0 / l_div, snap);
            cmyk_to_srgb([c1, m1, y1, k1])
        }
        ColorSystemId::YCbCr | ColorSystemId::Yiq | ColorSystemId::Yuv => {
            let [y0, u0, v0] = match sys {
                ColorSystemId::YCbCr => srgb_to_ycbcr(rgb),
                ColorSystemId::Yiq => srgb_to_yiq(rgb),
                _ => srgb_to_yuv(rgb),
            };
            let c0 = u0.hypot(v0);
            let h0 = wrap_deg(v0.atan2(u0).to_degrees());
            let h1 = quant_step(apply_harmony_hue(h0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap).to_radians();
            let y1 = quant_step((y0 + light_add).clamp(0.0, 1.0), 1.0 / l_div, snap);
            let c1 = quant_step((c0 * chroma_mul).clamp(0.0, 0.8), 0.5 / c_div, snap);
            let out = [y1, c1 * h1.cos(), c1 * h1.sin()];
            match sys {
                ColorSystemId::YCbCr => ycbcr_to_srgb(out),
                ColorSystemId::Yiq => yiq_to_srgb(out),
                _ => yuv_to_srgb(out),
            }
        }
        ColorSystemId::DisplayP3 | ColorSystemId::Rec2020 | ColorSystemId::AcesCg => {
            // Perform hue/chroma/luma transform inside the target wide-gamut RGB cube!
            let wg = match sys {
                ColorSystemId::DisplayP3 => srgb_to_display_p3(rgb),
                ColorSystemId::Rec2020 => srgb_to_rec2020(rgb),
                _ => {
                    let a = srgb_to_acescg(rgb);
                    [linear_to_srgb(a[0]), linear_to_srgb(a[1]), linear_to_srgb(a[2])]
                }
            };
            let [h0, s0, l0] = rgb_to_hsl(wg[0], wg[1], wg[2]);
            let h1 = quant_step(apply_harmony_hue(h0 * 360.0 + hue_deg, harmony_mode, harmony_anchor, harmony_mix), 360.0 / h_div, snap);
            let s1 = quant_step((s0 * chroma_mul).clamp(0.0, 1.0), 1.0 / c_div, snap);
            let l1 = quant_step((l0 + light_add).clamp(0.0, 1.0), 1.0 / l_div, snap);
            let wg2 = hsl_to_rgb(h1 / 360.0, s1, l1);
            match sys {
                ColorSystemId::DisplayP3 => display_p3_to_srgb(wg2),
                ColorSystemId::Rec2020 => rec2020_to_srgb(wg2),
                _ => acescg_to_srgb([srgb_to_linear(wg2[0]), srgb_to_linear(wg2[1]), srgb_to_linear(wg2[2])]),
            }
        }
    }
}

/// Format an sRGB `[0..1]` color into the authentic standard notation for `sys`.
pub fn format_color_notation(rgb: [f32; 3], sys: ColorSystemId) -> String {
    match sys {
        ColorSystemId::Ncs => format_ncs_notation(srgb_to_ncs(rgb)),
        ColorSystemId::Munsell => format_munsell_notation(srgb_to_munsell(rgb)),
        ColorSystemId::Ostwald => format_ostwald_notation(srgb_to_ostwald(rgb)),
        ColorSystemId::Pccs => format_pccs_notation(srgb_to_pccs(rgb)),
        ColorSystemId::Din6164 => format_din6164_notation(srgb_to_din6164(rgb)),
        ColorSystemId::OsaUcs => {
            let [l, j, g] = srgb_to_osa_ucs(rgb);
            format!("OSA L={:+.1} j={:+.1} g={:+.1}", l, j, g)
        }
        ColorSystemId::RalClassic => {
            let sw = nearest_swatch(rgb, RAL_CLASSIC_SWATCHES);
            format!("{} ({})", sw.code, sw.name)
        }
        ColorSystemId::PantoneSpot => {
            let sw = nearest_swatch(rgb, SPOT_COATED_SWATCHES);
            format!("{} ({})", sw.code, sw.name)
        }
        ColorSystemId::Ryb => {
            let [h, s, l] = srgb_to_ryb_hsl(rgb);
            format!("RYB {:.0}° S:{:.0}% L:{:.0}%", h, s * 100.0, l * 100.0)
        }
        ColorSystemId::OkLch => {
            let [l, c, h] = srgb_to_oklch(rgb);
            format!("oklch({:.2} {:.3} {:.0}°)", l, c, h)
        }
        ColorSystemId::OkLab => {
            let [l, a, b] = srgb_to_oklab(rgb[0], rgb[1], rgb[2]);
            format!("oklab({:.2} {:+.3} {:+.3})", l, a, b)
        }
        ColorSystemId::CieLab => {
            let [l, a, b] = srgb_to_lab100(rgb);
            format!("L*={:.1} a*={:+.1} b*={:+.1}", l, a, b)
        }
        ColorSystemId::CieLch => {
            let [l, a, b] = srgb_to_lab100(rgb);
            format!("L*={:.1} C*={:.1} h={:.0}°", l, a.hypot(b), wrap_deg(b.atan2(a).to_degrees()))
        }
        ColorSystemId::CieLuv => {
            let [l, u, v] = srgb_to_luv(rgb);
            format!("L*={:.1} u*={:+.1} v*={:+.1}", l, u, v)
        }
        ColorSystemId::CieLchUv => {
            let [l, u, v] = srgb_to_luv(rgb);
            format!("L*={:.1} C*uv={:.1} h={:.0}°", l, u.hypot(v), wrap_deg(v.atan2(u).to_degrees()))
        }
        ColorSystemId::CieXyz => {
            let [x, y, z] = srgb_to_xyz(rgb);
            format!("XYZ({:.3}, {:.3}, {:.3})", x, y, z)
        }
        ColorSystemId::CieXyY => {
            let [x, y, big_y] = srgb_to_xyy(rgb);
            format!("xyY({:.3}, {:.3}, Y={:.3})", x, y, big_y)
        }
        ColorSystemId::JzAzBz => {
            let [j, a, b] = srgb_to_jzazbz(rgb);
            format!("Jz={:.3} Az={:+.3} Bz={:+.3}", j, a, b)
        }
        ColorSystemId::JzCzHz => {
            let [j, a, b] = srgb_to_jzazbz(rgb);
            format!("Jz={:.3} Cz={:.3} Hz={:.0}°", j, a.hypot(b), wrap_deg(b.atan2(a).to_degrees()))
        }
        ColorSystemId::Cam16Ucs => {
            let [j, a, b] = srgb_to_cam16_ucs(rgb);
            format!("CAM16 J'={:.1} a'={:+.1} b'={:+.1}", j, a, b)
        }
        ColorSystemId::Hsluv => {
            let [h, s, l] = srgb_to_hsluv(rgb);
            format!("HSLuv({:.0}°, {:.0}%, {:.0}%)", h, s, l)
        }
        ColorSystemId::Hpluv => {
            let [h, s, l] = srgb_to_hpluv(rgb);
            format!("HPLuv({:.0}°, {:.0}%, {:.0}%)", h, s, l)
        }
        ColorSystemId::IctCp => {
            let [i, ct, cp] = srgb_to_ictcp(rgb);
            format!("ICtCp({:.3}, {:+.3}, {:+.3})", i, ct, cp)
        }
        ColorSystemId::Hwb => {
            let [h, w, b] = srgb_to_hwb(rgb);
            format!("hwb({:.0}° {:.0}% {:.0}%)", h, w, b)
        }
        ColorSystemId::Hsv => {
            let [h, s, v] = srgb_to_hsv(rgb);
            format!("HSV({:.0}°, {:.0}%, {:.0}%)", h, s * 100.0, v * 100.0)
        }
        ColorSystemId::Hsl => {
            let [h, s, l] = rgb_to_hsl(rgb[0], rgb[1], rgb[2]);
            format!("HSL({:.0}°, {:.0}%, {:.0}%)", h * 360.0, s * 100.0, l * 100.0)
        }
        ColorSystemId::Cmyk => {
            let [c, m, y, k] = srgb_to_cmyk(rgb);
            format!("CMYK({:.0}%, {:.0}%, {:.0}%, {:.0}%)", c * 100.0, m * 100.0, y * 100.0, k * 100.0)
        }
        ColorSystemId::YCbCr => {
            let [y, cb, cr] = srgb_to_ycbcr(rgb);
            format!("YCbCr({:.2}, {:+.2}, {:+.2})", y, cb, cr)
        }
        ColorSystemId::Yiq => {
            let [y, i, q] = srgb_to_yiq(rgb);
            format!("YIQ({:.2}, {:+.2}, {:+.2})", y, i, q)
        }
        ColorSystemId::Yuv => {
            let [y, u, v] = srgb_to_yuv(rgb);
            format!("YUV({:.2}, {:+.2}, {:+.2})", y, u, v)
        }
        ColorSystemId::DisplayP3 => {
            let [r, g, b] = srgb_to_display_p3(rgb);
            format!("color(display-p3 {:.3} {:.3} {:.3})", r, g, b)
        }
        ColorSystemId::Rec2020 => {
            let [r, g, b] = srgb_to_rec2020(rgb);
            format!("color(rec2020 {:.3} {:.3} {:.3})", r, g, b)
        }
        ColorSystemId::AcesCg => {
            let [r, g, b] = srgb_to_acescg(rgb);
            format!("ACEScg({:.3}, {:.3}, {:.3})", r, g, b)
        }
    }
}

/// Inspect a single sRGB u8 color across all major color systems (returned as JSON via FFI).
#[derive(Debug, Clone, Serialize)]
pub struct ColorSystemReading {
    pub id: &'static str,
    pub name: &'static str,
    pub notation: String,
}

pub fn inspect_all_color_systems(r: u8, g: u8, b: u8) -> Vec<ColorSystemReading> {
    let rgb = [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0];
    ColorSystemId::all()
        .iter()
        .map(|&sys| ColorSystemReading {
            id: sys.as_str_id(),
            name: sys.display_name(),
            notation: format_color_notation(rgb, sys),
        })
        .collect()
}

// Keep PI used cleanly if needed in future expansions
const _PI_REF: f32 = PI;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_33_color_systems_roundtrip_and_format_without_nans() {
        let samples: [[f32; 3]; 8] = [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.5, 0.5, 0.5],
            [0.85, 0.15, 0.18],
            [0.95, 0.80, 0.12],
            [0.14, 0.65, 0.30],
            [0.12, 0.35, 0.82],
            [0.62, 0.25, 0.72],
        ];
        for &sys in ColorSystemId::all() {
            for &rgb in &samples {
                let out = transform_pixel_in_system(
                    rgb,
                    sys,
                    0.0,
                    1.0,
                    0.0,
                    ColorHarmonyMode::None,
                    0.0,
                    0.0,
                    0.0,
                    AtlasDensity::Standard,
                );
                for c in 0..3 {
                    assert!(out[c].is_finite(), "{:?} produced non-finite channel for {:?}", sys, rgb);
                    assert!((0.0..=1.0).contains(&out[c]), "{:?} out of gamut {:?}", sys, out);
                }
                let m = srgb_to_metric_3d(rgb, sys);
                assert!(m.iter().all(|v| v.is_finite()), "{:?} metric NaN", sys);
                let note = format_color_notation(rgb, sys);
                assert!(!note.is_empty(), "{:?} empty notation", sys);
            }
        }
    }

    #[test]
    fn ncs_munsell_ostwald_pccs_din_osa_ral_authentic_behavior() {
        // Pure neutral gray should be N in NCS & Munsell
        let gray = [0.5, 0.5, 0.5];
        assert!(format_color_notation(gray, ColorSystemId::Ncs).ends_with("-N"));
        assert!(format_color_notation(gray, ColorSystemId::Munsell).starts_with("N "));

        // NCS roundtrip on saturated blue
        let blue = [0.13, 0.44, 0.70];
        let ncs = srgb_to_ncs(blue);
        let back = ncs_to_srgb(ncs);
        for c in 0..3 {
            assert!((blue[c] - back[c]).abs() < 0.06, "NCS roundtrip drift: {:?} vs {:?}", blue, back);
        }
        assert!(format_ncs_notation(ncs).starts_with("NCS S "));

        // Munsell ASTM D1535 Value inversion accuracy
        for v in [0.0, 1.5, 3.0, 5.0, 7.5, 9.0, 10.0] {
            let y = munsell_value_to_y100(v);
            let v2 = y100_to_munsell_value(y);
            assert!((v - v2).abs() < 0.01, "Munsell V inversion: {v} -> {y} -> {v2}");
        }

        // RAL Classic exact swatch match for RAL 5015 Sky Blue [34, 113, 179]
        let sky = [34.0 / 255.0, 113.0 / 255.0, 179.0 / 255.0];
        let ral_note = format_color_notation(sky, ColorSystemId::RalClassic);
        assert!(ral_note.contains("RAL 5015"), "Expected RAL 5015, got {}", ral_note);

        // OSA-UCS rhombohedral lattice parity invariant (L + j + g even)
        let snapped = snap_osa_ucs_lattice([1.3, -2.7, 0.6], 1.0);
        let sum = (snapped[0].round() as i32) + (snapped[1].round() as i32) + (snapped[2].round() as i32);
        assert_eq!(sum.rem_euclid(2), 0, "OSA-UCS lattice parity broken: {:?}", snapped);

        // RYB complementary of Red (0 deg) is Green (~180 deg RYB -> 120 deg RGB green!)
        let red_comp = transform_pixel_in_system(
            [0.9, 0.1, 0.1],
            ColorSystemId::Ryb,
            180.0,
            1.0,
            0.0,
            ColorHarmonyMode::None,
            0.0,
            0.0,
            0.0,
            AtlasDensity::Standard,
        );
        assert!(red_comp[1] > red_comp[0] && red_comp[1] > red_comp[2], "RYB 180deg of Red should be Green, got {:?}", red_comp);
    }
}
