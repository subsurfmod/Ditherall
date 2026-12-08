use crate::config::ColorSpace;
use std::sync::OnceLock;

/// Precomputed 256-entry sRGB u8 -> Linear f32 lookup table.
static SRGB_TO_LIN_LUT: OnceLock<[f32; 256]> = OnceLock::new();
/// Precomputed 1025-entry sRGB f32 [0..1] -> Linear f32 lookup table (interpolated, < 2e-6 error).
static SRGB_F32_TO_LIN_LUT: OnceLock<[f32; 1025]> = OnceLock::new();
/// Precomputed 4097-entry Linear f32 [0..1] -> sRGB u8 lookup table (exact to 0/255 u8 error).
static LIN_TO_SRGB_U8_LUT: OnceLock<[u8; 4097]> = OnceLock::new();
/// Precomputed 4097-entry Linear f32 [0..1] -> sRGB f32 lookup table (interpolated, < 2e-6 error).
static LIN_TO_SRGB_F32_LUT: OnceLock<[f32; 4097]> = OnceLock::new();

#[inline]
fn exact_srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn exact_linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
pub fn srgb_u8_to_linear(v: u8) -> f32 {
    let lut = SRGB_TO_LIN_LUT.get_or_init(|| {
        let mut t = [0.0f32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            *slot = exact_srgb_to_linear(i as f32 / 255.0);
        }
        t
    });
    lut[v as usize]
}

#[inline]
pub fn linear_to_srgb_u8(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        return (c * (12.92 * 255.0) + 0.5) as u8;
    }
    let lut = LIN_TO_SRGB_U8_LUT.get_or_init(|| {
        let mut t = [0u8; 4097];
        for (i, slot) in t.iter_mut().enumerate() {
            let s = exact_linear_to_srgb(i as f32 / 4096.0);
            *slot = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
        t
    });
    lut[(c * 4096.0 + 0.5) as usize]
}

#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        return c * (1.0 / 12.92);
    }
    let lut = SRGB_F32_TO_LIN_LUT.get_or_init(|| {
        let mut t = [0.0f32; 1025];
        for (i, slot) in t.iter_mut().enumerate() {
            *slot = exact_srgb_to_linear(i as f32 / 1024.0);
        }
        t
    });
    let scaled = c * 1024.0;
    let idx = scaled as usize;
    let frac = scaled - idx as f32;
    let a = lut[idx.min(1024)];
    let b = lut[(idx + 1).min(1024)];
    a + (b - a) * frac
}

#[inline]
pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        return c * 12.92;
    }
    let lut = LIN_TO_SRGB_F32_LUT.get_or_init(|| {
        let mut t = [0.0f32; 4097];
        for (i, slot) in t.iter_mut().enumerate() {
            *slot = exact_linear_to_srgb(i as f32 / 4096.0);
        }
        t
    });
    let scaled = c * 4096.0;
    let idx = scaled as usize;
    let frac = scaled - idx as f32;
    let a = lut[idx.min(4096)];
    let b = lut[(idx + 1).min(4096)];
    a + (b - a) * frac
}

/// Fast sRGB [0..1] -> OkLab (Björn Ottosson)
#[inline]
pub fn srgb_to_oklab(r: f32, g: f32, b: f32) -> [f32; 3] {
    let lr = srgb_to_linear(r);
    let lg = srgb_to_linear(g);
    let lb = srgb_to_linear(b);

    let l = 0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb;
    let m = 0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb;
    let s = 0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb;

    let l_ = l.max(0.0).cbrt();
    let m_ = m.max(0.0).cbrt();
    let s_ = s.max(0.0).cbrt();

    [
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    ]
}

/// OkLab -> sRGB [0..1]
#[inline]
pub fn oklab_to_srgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.2914855480 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let lr = 4.0767416621 * l3 - 3.3077115913 * m3 + 0.2309699292 * s3;
    let lg = -1.2684380046 * l3 + 2.6097574011 * m3 - 0.3413193965 * s3;
    let lb = -0.0041960863 * l3 - 0.7034186147 * m3 + 1.7076147010 * s3;

    [linear_to_srgb(lr), linear_to_srgb(lg), linear_to_srgb(lb)]
}

/// sRGB [0..1] -> CIELAB (D65, scaled nicely for Euclidean distance)
#[inline]
pub fn srgb_to_cielab(r: f32, g: f32, b: f32) -> [f32; 3] {
    let lr = srgb_to_linear(r);
    let lg = srgb_to_linear(g);
    let lb = srgb_to_linear(b);

    // sRGB -> XYZ D65 normalized to white point (0.95047, 1.0, 1.08883)
    let x = (0.4124564 * lr + 0.3575761 * lg + 0.1804375 * lb) / 0.95047;
    let y = 0.2126729 * lr + 0.7151522 * lg + 0.0721750 * lb;
    let z = (0.0193339 * lr + 0.1191920 * lg + 0.9503041 * lb) / 1.08883;

    #[inline]
    fn f(t: f32) -> f32 {
        const EPS: f32 = 216.0 / 24389.0;
        const KAPPA: f32 = 24389.0 / 27.0;
        if t > EPS {
            t.cbrt()
        } else {
            (KAPPA * t + 16.0) / 116.0
        }
    }

    let fx = f(x.max(0.0));
    let fy = f(y.max(0.0));
    let fz = f(z.max(0.0));

    let l = 1.16 * fy - 0.16; // ~[0..1]
    let a = 5.0 * (fx - fy);  // ~[-1..1]
    let bb = 2.0 * (fy - fz); // ~[-1..1]
    [l, a, bb]
}

/// Convert sRGB [0..1] to the active distance-matching color space coordinates.
#[inline]
pub fn to_work_space(rgb: [f32; 3], space: ColorSpace) -> [f32; 3] {
    use crate::color_systems::{srgb_to_metric_3d, ColorSystemId};
    match space {
        ColorSpace::OkLab => srgb_to_oklab(rgb[0], rgb[1], rgb[2]),
        ColorSpace::CieLab => srgb_to_cielab(rgb[0], rgb[1], rgb[2]),
        ColorSpace::CieLuv => srgb_to_metric_3d(rgb, ColorSystemId::CieLuv),
        ColorSpace::Ncs => srgb_to_metric_3d(rgb, ColorSystemId::Ncs),
        ColorSpace::Munsell => srgb_to_metric_3d(rgb, ColorSystemId::Munsell),
        ColorSpace::Ostwald => srgb_to_metric_3d(rgb, ColorSystemId::Ostwald),
        ColorSpace::Pccs => srgb_to_metric_3d(rgb, ColorSystemId::Pccs),
        ColorSpace::Din6164 => srgb_to_metric_3d(rgb, ColorSystemId::Din6164),
        ColorSpace::OsaUcs => srgb_to_metric_3d(rgb, ColorSystemId::OsaUcs),
        ColorSpace::JzAzBz => srgb_to_metric_3d(rgb, ColorSystemId::JzAzBz),
        ColorSpace::Cam16Ucs => srgb_to_metric_3d(rgb, ColorSystemId::Cam16Ucs),
        ColorSpace::Hsluv => srgb_to_metric_3d(rgb, ColorSystemId::Hsluv),
        ColorSpace::IctCp => srgb_to_metric_3d(rgb, ColorSystemId::IctCp),
        ColorSpace::Ryb => srgb_to_metric_3d(rgb, ColorSystemId::Ryb),
        ColorSpace::YCbCr => srgb_to_metric_3d(rgb, ColorSystemId::YCbCr),
        ColorSpace::LinearRgb => [
            srgb_to_linear(rgb[0]),
            srgb_to_linear(rgb[1]),
            srgb_to_linear(rgb[2]),
        ],
        ColorSpace::Srgb | ColorSpace::Redmean => rgb,
    }
}

/// Squared perceptual distance between two colors in `space`.
#[inline]
pub fn distance_sq(a: [f32; 3], b: [f32; 3], space: ColorSpace) -> f32 {
    let dr = a[0] - b[0];
    let dg = a[1] - b[1];
    let db = a[2] - b[2];
    match space {
        ColorSpace::Redmean => {
            let rmean = 0.5 * (a[0] + b[0]);
            (2.0 + rmean) * dr * dr + 4.0 * dg * dg + (3.0 - rmean) * db * db
        }
        _ => dr * dr + dg * dg + db * db,
    }
}

#[inline]
pub fn luma_rec709(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[inline]
pub fn rgb_to_hsl(r: f32, g: f32, b: f32) -> [f32; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = 0.5 * (max + min);
    let d = max - min;
    if d < 1e-6 {
        return [0.0, 0.0, l];
    }
    let s = if l > 0.5 {
        d / (2.0 - max - min).max(1e-6)
    } else {
        d / (max + min).max(1e-6)
    };
    let mut h = if (max - r).abs() < 1e-6 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h /= 6.0;
    [h, s, l]
}

#[inline]
pub fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    if s < 1e-6 {
        return [l, l, l];
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    #[inline]
    fn hue2rgb(p: f32, q: f32, mut t: f32) -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            return p + (q - p) * 6.0 * t;
        }
        if t < 0.5 {
            return q;
        }
        if t < 2.0 / 3.0 {
            return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
        }
        p
    }
    [
        hue2rgb(p, q, h + 1.0 / 3.0),
        hue2rgb(p, q, h),
        hue2rgb(p, q, h - 1.0 / 3.0),
    ]
}
