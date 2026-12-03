use crate::color::{hsl_to_rgb, luma_rec709, rgb_to_hsl};
use crate::config::{AdjustSettings, GrayscaleMode};
use rayon::prelude::*;

/// True when no geometric, pixel-scale, tonal, blur, sharpen, or edge adjustments are active.
pub fn is_adjust_identity(cfg: &AdjustSettings) -> bool {
    !cfg.flip_h
        && !cfg.flip_v
        && (cfg.rotate_90 & 3) == 0
        && cfg.pixel_scale.clamp(1, 16) == 1
        && cfg.exposure.abs() <= 1e-4
        && cfg.brightness.abs() <= 1e-4
        && cfg.contrast.abs() <= 1e-4
        && (cfg.gamma - 1.0).abs() <= 1e-4
        && cfg.highlights.abs() <= 1e-4
        && cfg.shadows.abs() <= 1e-4
        && cfg.saturation.abs() <= 1e-4
        && cfg.hue_shift.abs() <= 1e-4
        && cfg.temperature.abs() <= 1e-4
        && cfg.tint.abs() <= 1e-4
        && cfg.grayscale == GrayscaleMode::None
        && !cfg.invert
        && cfg.blur < 0.5
        && cfg.sharpen <= 0.01
        && cfg.sobel_edge_mix <= 0.01
}

/// Same as `preprocess_image` without retaining a second copy of the transformed original
/// (saves one full-frame RGBA allocation per NLE effect layer).
pub fn preprocess_image_only(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    cfg: &AdjustSettings,
) -> (Vec<u8>, u32, u32) {
    if is_adjust_identity(cfg) {
        return (src_rgba.to_vec(), src_w, src_h);
    }
    let (geo, gw, gh) = apply_geometry(src_rgba, src_w, src_h, cfg.flip_h, cfg.flip_v, cfg.rotate_90);
    let scale = cfg.pixel_scale.clamp(1, 16);
    let (mut buf, w, h) = if scale > 1 {
        downsample_box(&geo, gw, gh, scale)
    } else {
        (geo, gw, gh)
    };
    apply_tone_and_filters(&mut buf, w, h, cfg);
    (buf, w, h)
}

/// Apply geometric transforms (flip/rotate), downscale, tonal/color adjustments,
/// blur/sharpen, and Sobel edge overlay prior to dithering.
/// Returns `(processed_rgba, new_w, new_h, transformed_original_rgba, orig_w, orig_h)`.
pub fn preprocess_image(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    cfg: &AdjustSettings,
) -> (Vec<u8>, u32, u32, Vec<u8>, u32, u32) {
    // 1. Geometric transform (flip / 90-degree rotation)
    let (geo, gw, gh) = apply_geometry(src_rgba, src_w, src_h, cfg.flip_h, cfg.flip_v, cfg.rotate_90);

    // 2. Downscale by pixel_scale if > 1 (using crisp box-average downsampling)
    let scale = cfg.pixel_scale.clamp(1, 16);
    let (mut buf, w, h) = if scale > 1 {
        downsample_box(&geo, gw, gh, scale)
    } else {
        (geo.clone(), gw, gh)
    };

    apply_tone_and_filters(&mut buf, w, h, cfg);

    (buf, w, h, geo, gw, gh)
}

fn apply_tone_and_filters(buf: &mut Vec<u8>, w: u32, h: u32, cfg: &AdjustSettings) {
    // 3. Per-pixel tonal & color adjustments (parallelized)
    let needs_tone = cfg.exposure.abs() > 1e-4
        || cfg.brightness.abs() > 1e-4
        || cfg.contrast.abs() > 1e-4
        || (cfg.gamma - 1.0).abs() > 1e-4
        || cfg.highlights.abs() > 1e-4
        || cfg.shadows.abs() > 1e-4
        || cfg.saturation.abs() > 1e-4
        || cfg.hue_shift.abs() > 1e-4
        || cfg.temperature.abs() > 1e-4
        || cfg.tint.abs() > 1e-4
        || cfg.grayscale != GrayscaleMode::None
        || cfg.invert;

    if needs_tone {
        let exp_mul = 2.0f32.powf(cfg.exposure);
        let contrast_mul = (1.0 + cfg.contrast).max(0.05);
        let inv_gamma = 1.0 / cfg.gamma.clamp(0.15, 4.0);
        let hue_delta = cfg.hue_shift / 360.0;

        buf.par_chunks_exact_mut(4).for_each(|px| {
            let mut r = px[0] as f32 / 255.0;
            let mut g = px[1] as f32 / 255.0;
            let mut b = px[2] as f32 / 255.0;

            // Exposure
            r *= exp_mul;
            g *= exp_mul;
            b *= exp_mul;

            // Temperature & tint
            if cfg.temperature.abs() > 1e-4 || cfg.tint.abs() > 1e-4 {
                r += cfg.temperature * 0.14 + cfg.tint * 0.05;
                g -= cfg.tint * 0.09;
                b -= cfg.temperature * 0.14 - cfg.tint * 0.05;
            }

            // Brightness & Contrast
            r = (r - 0.5) * contrast_mul + 0.5 + cfg.brightness;
            g = (g - 0.5) * contrast_mul + 0.5 + cfg.brightness;
            b = (b - 0.5) * contrast_mul + 0.5 + cfg.brightness;

            r = r.clamp(0.0, 1.0);
            g = g.clamp(0.0, 1.0);
            b = b.clamp(0.0, 1.0);

            // Highlights & Shadows
            if cfg.highlights.abs() > 1e-4 || cfg.shadows.abs() > 1e-4 {
                let l = luma_rec709(r, g, b);
                let sh_w = (1.0 - l).powf(2.0);
                let hi_w = l.powf(2.0);
                let delta = cfg.shadows * 0.35 * sh_w + cfg.highlights * 0.35 * hi_w;
                r = (r + delta).clamp(0.0, 1.0);
                g = (g + delta).clamp(0.0, 1.0);
                b = (b + delta).clamp(0.0, 1.0);
            }

            // Gamma
            if (inv_gamma - 1.0).abs() > 1e-4 {
                r = r.powf(inv_gamma);
                g = g.powf(inv_gamma);
                b = b.powf(inv_gamma);
            }

            // Hue & Saturation
            if cfg.saturation.abs() > 1e-4 || cfg.hue_shift.abs() > 1e-4 {
                let mut hsl = rgb_to_hsl(r, g, b);
                hsl[0] = (hsl[0] + hue_delta).rem_euclid(1.0);
                hsl[1] = (hsl[1] * (1.0 + cfg.saturation)).clamp(0.0, 1.0);
                let rgb = hsl_to_rgb(hsl[0], hsl[1], hsl[2]);
                r = rgb[0];
                g = rgb[1];
                b = rgb[2];
            }

            // Grayscale modes
            match cfg.grayscale {
                GrayscaleMode::None => {}
                GrayscaleMode::Rec709 => {
                    let l = luma_rec709(r, g, b);
                    r = l; g = l; b = l;
                }
                GrayscaleMode::Desaturate => {
                    let l = 0.5 * (r.max(g).max(b) + r.min(g).min(b));
                    r = l; g = l; b = l;
                }
                GrayscaleMode::RedChannel => { g = r; b = r; }
                GrayscaleMode::GreenChannel => { r = g; b = g; }
                GrayscaleMode::BlueChannel => { r = b; g = b; }
            }

            // Invert
            if cfg.invert {
                r = 1.0 - r;
                g = 1.0 - g;
                b = 1.0 - b;
            }

            px[0] = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
            px[1] = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
            px[2] = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
        });
    }

    // 4. Optional Box Blur (separable 2-pass)
    if cfg.blur >= 0.5 {
        let radius = cfg.blur.round().clamp(1.0, 12.0) as i32;
        *buf = separable_box_blur(buf, w, h, radius);
    }

    // 5. Optional Unsharp Mask Sharpen
    if cfg.sharpen > 0.01 {
        let blurred = separable_box_blur(buf, w, h, 1);
        let amt = cfg.sharpen;
        buf.par_chunks_exact_mut(4)
            .zip(blurred.par_chunks_exact(4))
            .for_each(|(p, b)| {
                for ch in 0..3 {
                    let v = p[ch] as f32 + amt * (p[ch] as f32 - b[ch] as f32);
                    p[ch] = v.round().clamp(0.0, 255.0) as u8;
                }
            });
    }

    // 6. Optional Sobel Edge Contour Overlay (great for engraving / woodcut / manga dithering!)
    if cfg.sobel_edge_mix > 0.01 {
        *buf = apply_sobel_ink_overlay(buf, w, h, cfg.sobel_edge_mix.clamp(0.0, 1.0));
    }
}

fn apply_geometry(
    src: &[u8],
    w: u32,
    h: u32,
    flip_h: bool,
    flip_v: bool,
    rot90: u8,
) -> (Vec<u8>, u32, u32) {
    let r = rot90 & 3;
    if !flip_h && !flip_v && r == 0 {
        return (src.to_vec(), w, h);
    }
    let (dw, dh) = if r == 1 || r == 3 { (h, w) } else { (w, h) };
    let mut dst = vec![0u8; (dw as usize) * (dh as usize) * 4];

    for sy in 0..h {
        let fy = if flip_v { h - 1 - sy } else { sy };
        for sx in 0..w {
            let fx = if flip_h { w - 1 - sx } else { sx };
            let (dx, dy) = match r {
                1 => (h - 1 - fy, fx),
                2 => (w - 1 - fx, h - 1 - fy),
                3 => (fy, w - 1 - fx),
                _ => (fx, fy),
            };
            let si = ((sy * w + sx) * 4) as usize;
            let di = ((dy * dw + dx) * 4) as usize;
            dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    (dst, dw, dh)
}

pub fn downsample_box(src: &[u8], w: u32, h: u32, scale: u32) -> (Vec<u8>, u32, u32) {
    let nw = (w / scale).max(1);
    let nh = (h / scale).max(1);
    let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];

    dst.par_chunks_exact_mut((nw as usize) * 4)
        .enumerate()
        .for_each(|(ny, row)| {
            let sy0 = (ny as u32) * scale;
            let sy1 = (sy0 + scale).min(h);
            for nx in 0..nw as usize {
                let sx0 = (nx as u32) * scale;
                let sx1 = (sx0 + scale).min(w);
                let mut sum = [0u32; 4];
                let mut cnt = 0u32;
                for sy in sy0..sy1 {
                    for sx in sx0..sx1 {
                        let o = ((sy * w + sx) * 4) as usize;
                        sum[0] += src[o] as u32;
                        sum[1] += src[o + 1] as u32;
                        sum[2] += src[o + 2] as u32;
                        sum[3] += src[o + 3] as u32;
                        cnt += 1;
                    }
                }
                let c = cnt.max(1);
                let o = nx * 4;
                row[o] = (sum[0] / c) as u8;
                row[o + 1] = (sum[1] / c) as u8;
                row[o + 2] = (sum[2] / c) as u8;
                row[o + 3] = (sum[3] / c) as u8;
            }
        });
    (dst, nw, nh)
}

/// Crisp nearest-neighbor upscale back to target resolution (preserves sharp dither pixels).
pub fn upscale_nearest(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut dst = vec![0u8; (dw as usize) * (dh as usize) * 4];
    let row_bytes = (dw as usize) * 4;
    dst.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(dy, dst_row)| {
            let sy = ((dy as u64 * sh as u64) / dh.max(1) as u64).min(sh.saturating_sub(1) as u64) as usize;
            let src_row_off = sy * (sw as usize) * 4;
            for dx in 0..dw as usize {
                let sx = ((dx as u64 * sw as u64) / dw.max(1) as u64).min(sw.saturating_sub(1) as u64) as usize;
                let so = src_row_off + sx * 4;
                let doff = dx * 4;
                dst_row[doff..doff + 4].copy_from_slice(&src[so..so + 4]);
            }
        });
    dst
}

pub fn separable_box_blur(src: &[u8], w: u32, h: u32, radius: i32) -> Vec<u8> {
    let wi = w as i32;
    let hi = h as i32;
    let r = radius.max(1);
    let mut tmp = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;

    // Horizontal pass
    tmp.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, out_row)| {
            let row = &src[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..wi {
                let mut sum = [0u32; 4];
                let mut cnt = 0u32;
                let x0 = (x - r).max(0);
                let x1 = (x + r).min(wi - 1);
                for sx in x0..=x1 {
                    let o = (sx as usize) * 4;
                    sum[0] += row[o] as u32;
                    sum[1] += row[o + 1] as u32;
                    sum[2] += row[o + 2] as u32;
                    sum[3] += row[o + 3] as u32;
                    cnt += 1;
                }
                let o = (x as usize) * 4;
                out_row[o] = (sum[0] / cnt) as u8;
                out_row[o + 1] = (sum[1] / cnt) as u8;
                out_row[o + 2] = (sum[2] / cnt) as u8;
                out_row[o + 3] = (sum[3] / cnt) as u8;
            }
        });

    // Vertical pass
    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, out_row)| {
            let yi = y as i32;
            let y0 = (yi - r).max(0);
            let y1 = (yi + r).min(hi - 1);
            let cnt = (y1 - y0 + 1) as u32;
            for x in 0..w as usize {
                let mut sum = [0u32; 4];
                for sy in y0..=y1 {
                    let o = (sy as usize) * row_bytes + x * 4;
                    sum[0] += tmp[o] as u32;
                    sum[1] += tmp[o + 1] as u32;
                    sum[2] += tmp[o + 2] as u32;
                    sum[3] += tmp[o + 3] as u32;
                }
                let o = x * 4;
                out_row[o] = (sum[0] / cnt) as u8;
                out_row[o + 1] = (sum[1] / cnt) as u8;
                out_row[o + 2] = (sum[2] / cnt) as u8;
                out_row[o + 3] = (sum[3] / cnt) as u8;
            }
        });

    out
}

fn apply_sobel_ink_overlay(src: &[u8], w: u32, h: u32, mix: f32) -> Vec<u8> {
    let wi = w as i32;
    let hi = h as i32;
    let row_bytes = (w as usize) * 4;
    let mut luma = vec![0.0f32; (w as usize) * (h as usize)];
    for (i, px) in src.chunks_exact(4).enumerate() {
        luma[i] = luma_rec709(px[0] as f32 / 255.0, px[1] as f32 / 255.0, px[2] as f32 / 255.0);
    }

    let mut out = src.to_vec();
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, row)| {
            let yi = y as i32;
            let sample = |x: i32, y: i32| -> f32 {
                let cx = x.clamp(0, wi - 1) as usize;
                let cy = y.clamp(0, hi - 1) as usize;
                luma[cy * w as usize + cx]
            };
            for x in 0..wi {
                let tl = sample(x - 1, yi - 1);
                let tc = sample(x, yi - 1);
                let tr = sample(x + 1, yi - 1);
                let ml = sample(x - 1, yi);
                let mr = sample(x + 1, yi);
                let bl = sample(x - 1, yi + 1);
                let bc = sample(x, yi + 1);
                let br = sample(x + 1, yi + 1);

                let gx = -tl - 2.0 * ml - bl + tr + 2.0 * mr + br;
                let gy = -tl - 2.0 * tc - tr + bl + 2.0 * bc + br;
                let mag = (gx * gx + gy * gy).sqrt().clamp(0.0, 1.0);
                let darken = 1.0 - mag * mix;
                let o = (x as usize) * 4;
                row[o] = ((row[o] as f32 * darken).round().clamp(0.0, 255.0)) as u8;
                row[o + 1] = ((row[o + 1] as f32 * darken).round().clamp(0.0, 255.0)) as u8;
                row[o + 2] = ((row[o + 2] as f32 * darken).round().clamp(0.0, 255.0)) as u8;
            }
        });
    out
}
