use crate::adjust::separable_box_blur;
use crate::color::luma_rec709;
use crate::config::EffectsSettings;
use crate::krita::krita_noise_2d;
use rayon::prelude::*;

/// Apply post-dither rendering effects (Chromatic Aberration, Phosphor Bloom,
/// CRT Barrel Curvature, Scanlines, LCD Pixel Grid, Vignette, Film Grain, Mix).
pub fn apply_post_effects(
    dithered_rgba: &[u8],
    original_rgba: &[u8],
    w: u32,
    h: u32,
    pixel_scale: u32,
    cfg: &EffectsSettings,
    frame_idx: u32,
) -> Vec<u8> {
    if w == 0 || h == 0 || dithered_rgba.len() < (w as usize) * (h as usize) * 4 {
        return dithered_rgba.to_vec();
    }
    let mut buf = dithered_rgba[..(w as usize) * (h as usize) * 4].to_vec();

    // 1. Chromatic Aberration (horizontal R/B channel shift)
    if cfg.chromatic_aberration > 0.2 {
        let shift = cfg.chromatic_aberration.round() as i32;
        let src = buf.clone();
        let wi = w as i32;
        let row_bytes = (w as usize) * 4;
        buf.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(|(y, dst_row)| {
                let srow = &src[y * row_bytes..(y + 1) * row_bytes];
                for x in 0..wi {
                    let rx = (x - shift).clamp(0, wi - 1) as usize;
                    let bx = (x + shift).clamp(0, wi - 1) as usize;
                    let o = (x as usize) * 4;
                    dst_row[o] = srow[rx * 4];
                    dst_row[o + 1] = srow[o + 1];
                    dst_row[o + 2] = srow[bx * 4 + 2];
                }
            });
    }

    // 2. Phosphor Bloom / Glow (threshold bright pixels -> separable blur -> additive blend)
    if cfg.bloom > 0.01 {
        let thresh = cfg.bloom_threshold.clamp(0.05, 0.98);
        let mut bright = vec![0u8; buf.len()];
        bright
            .par_chunks_exact_mut(4)
            .zip(buf.par_chunks_exact(4))
            .for_each(|(b, s)| {
                let af = s[3] as f32 / 255.0;
                let r = (s[0] as f32 / 255.0) * af;
                let g = (s[1] as f32 / 255.0) * af;
                let bl = (s[2] as f32 / 255.0) * af;
                let l = luma_rec709(r, g, bl);
                if l > thresh {
                    let gain = ((l - thresh) / (1.0 - thresh).max(0.01)).clamp(0.0, 1.0) * af;
                    b[0] = (s[0] as f32 * gain) as u8;
                    b[1] = (s[1] as f32 * gain) as u8;
                    b[2] = (s[2] as f32 * gain) as u8;
                    b[3] = s[3];
                }
            });
        let rad = cfg.bloom_radius.clamp(1, 14) as i32;
        let glow = separable_box_blur(&separable_box_blur(&bright, w, h, rad), w, h, rad);
        let intensity = cfg.bloom;
        buf.par_chunks_exact_mut(4)
            .zip(glow.par_chunks_exact(4))
            .for_each(|(p, g)| {
                for ch in 0..3 {
                    let v = p[ch] as f32 + g[ch] as f32 * intensity;
                    p[ch] = v.round().clamp(0.0, 255.0) as u8;
                }
            });
    }

    // 3. CRT Barrel Curvature (warps coordinates before scanlines/vignette)
    if cfg.crt_curvature > 0.005 {
        let src = buf.clone();
        let k = cfg.crt_curvature.clamp(0.0, 0.6) * 0.45;
        let fw = w.max(1) as f32;
        let fh = h.max(1) as f32;
        let row_bytes = (w as usize) * 4;
        buf.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(|(y, dst_row)| {
                let ny = (y as f32 / fh) * 2.0 - 1.0;
                for x in 0..w as usize {
                    let nx = (x as f32 / fw) * 2.0 - 1.0;
                    let r2 = nx * nx + ny * ny;
                    let scale = 1.0 + k * r2;
                    let u = (nx * scale * 0.5 + 0.5) * fw;
                    let v = (ny * scale * 0.5 + 0.5) * fh;
                    let o = x * 4;
                    if u < 0.0 || u >= fw - 1.0 || v < 0.0 || v >= fh - 1.0 {
                        dst_row[o] = 6;
                        dst_row[o + 1] = 6;
                        dst_row[o + 2] = 10;
                        dst_row[o + 3] = 255;
                    } else {
                        let sx = u as usize;
                        let sy = v as usize;
                        let so = (sy * w as usize + sx) * 4;
                        dst_row[o..o + 4].copy_from_slice(&src[so..so + 4]);
                    }
                }
            });
    }

    // 4. Scanlines, LCD Pixel Grid, Vignette, Film Grain, and Original Mix (single fused parallel pass!)
    let needs_fused = cfg.scanlines > 0.005
        || cfg.pixel_grid > 0.005
        || cfg.vignette > 0.005
        || cfg.film_grain > 0.005
        || (cfg.effect_mix - 1.0).abs() > 0.005;

    if needs_fused {
        let spacing = cfg.scanline_spacing.clamp(2, 10) as usize;
        let grid_cell = pixel_scale.max(2) as usize;
        let fw = w.max(1) as f32;
        let fh = h.max(1) as f32;
        let row_bytes = (w as usize) * 4;
        let grain_seed = 0x517C_C1B7_2722_0A95u64 ^ (frame_idx as u64).wrapping_mul(0x9E37_79B9);
        let has_orig = original_rgba.len() == buf.len();
        let mix = cfg.effect_mix.clamp(0.0, 1.0);

        buf.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(|(y, row)| {
                let ny = (y as f32 / fh) * 2.0 - 1.0;
                let scan_mul = if cfg.scanlines > 0.005 && (y % spacing) == 0 {
                    1.0 - cfg.scanlines * 0.72
                } else {
                    1.0
                };
                let grid_y = cfg.pixel_grid > 0.005 && (y % grid_cell) == 0;

                for x in 0..w as usize {
                    let o = x * 4;
                    let mut r = row[o] as f32 / 255.0;
                    let mut g = row[o + 1] as f32 / 255.0;
                    let mut b = row[o + 2] as f32 / 255.0;

                    let mut mul = scan_mul;
                    if cfg.pixel_grid > 0.005 && (grid_y || (x % grid_cell) == 0) {
                        mul *= 1.0 - cfg.pixel_grid * 0.55;
                    }
                    if cfg.vignette > 0.005 {
                        let nx = (x as f32 / fw) * 2.0 - 1.0;
                        let dist2 = (nx * nx + ny * ny) * 0.55;
                        let v_mul = (1.0 - dist2 * cfg.vignette * 0.9).clamp(0.08, 1.0);
                        mul *= v_mul;
                    }

                    r *= mul;
                    g *= mul;
                    b *= mul;

                    if cfg.film_grain > 0.005 {
                        let gn = (krita_noise_2d(x as i32, y as i32, grain_seed) - 0.5) * cfg.film_grain * 0.6;
                        r += gn;
                        g += gn;
                        b += gn;
                    }

                    if has_orig && mix < 0.999 {
                        let oi = y * row_bytes + o;
                        let or = original_rgba[oi] as f32 / 255.0;
                        let og = original_rgba[oi + 1] as f32 / 255.0;
                        let ob = original_rgba[oi + 2] as f32 / 255.0;
                        r = or * (1.0 - mix) + r * mix;
                        g = og * (1.0 - mix) + g * mix;
                        b = ob * (1.0 - mix) + b * mix;
                    }

                    row[o] = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
                    row[o + 1] = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
                    row[o + 2] = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            });
    }

    buf
}

/// Generate a rich procedural studio test image (shaded 3D spheres, smooth gradients,
/// color ramps, skin-tone band, and crisp geometric targets) so users can test
/// every dithering algorithm immediately on startup.
pub fn generate_test_image(w: u32, h: u32) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let fw = w as f32;
    let fh = h as f32;

    for y in 0..h {
        let v = y as f32 / fh;
        for x in 0..w {
            let u = x as f32 / fw;
            // Sunset/studio gradient backdrop
            let mut r = 0.08 + 0.35 * (1.0 - v).powf(1.4) + 0.18 * u;
            let mut g = 0.10 + 0.22 * (1.0 - v) + 0.12 * (1.0 - u);
            let mut b = 0.22 + 0.45 * v + 0.15 * (1.0 - u);

            // Bottom calibration strips: grayscale + HSV rainbow ramp
            if v > 0.84 {
                if v < 0.92 {
                    r = u; g = u; b = u;
                } else {
                    let rgb = crate::color::hsl_to_rgb(u, 0.92, 0.52);
                    r = rgb[0]; g = rgb[1]; b = rgb[2];
                }
            } else {
                // Hero shaded copper-gold sphere (left-center)
                let aspect = fw / fh;
                let dx1 = (u - 0.36) * aspect;
                let dy1 = v - 0.44;
                let r1 = 0.28;
                let d1 = dx1 * dx1 + dy1 * dy1;
                if d1 < r1 * r1 {
                    let nx = dx1 / r1;
                    let ny = dy1 / r1;
                    let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                    let lx = -0.45f32;
                    let ly = -0.55f32;
                    let lz = 0.70f32;
                    let diff = (nx * lx + ny * ly + nz * lz).max(0.0);
                    let hx = lx;
                    let hy = ly;
                    let hz = lz + 1.0;
                    let hlen = (hx * hx + hy * hy + hz * hz).sqrt();
                    let spec = ((nx * hx + ny * hy + nz * hz) / hlen).max(0.0).powf(36.0);
                    let rim = (1.0 - nz).powf(3.0);
                    r = 0.12 + 0.84 * diff + 0.85 * spec + 0.25 * rim;
                    g = 0.08 + 0.48 * diff + 0.75 * spec + 0.42 * rim;
                    b = 0.16 + 0.30 * diff + 0.65 * spec + 0.65 * rim;
                }

                // Secondary cyan-teal pearl sphere (right)
                let dx2 = (u - 0.70) * aspect;
                let dy2 = v - 0.50;
                let r2 = 0.19;
                let d2 = dx2 * dx2 + dy2 * dy2;
                if d2 < r2 * r2 {
                    let nx = dx2 / r2;
                    let ny = dy2 / r2;
                    let nz = (1.0 - nx * nx - ny * ny).max(0.0).sqrt();
                    let diff = (nx * -0.4 + ny * -0.5 + nz * 0.76).max(0.0);
                    let spec = (nx * -0.25 + ny * -0.35 + nz * 0.90).max(0.0).powf(48.0);
                    r = 0.05 + 0.22 * diff + 0.90 * spec;
                    g = 0.16 + 0.78 * diff + 0.95 * spec;
                    b = 0.24 + 0.74 * diff + 1.00 * spec;
                }

                // Subtle glowing sun disk upper-right
                let dx3 = (u - 0.78) * aspect;
                let dy3 = v - 0.20;
                let d3 = (dx3 * dx3 + dy3 * dy3).sqrt();
                let glow = (-d3 * 5.0).exp();
                r += 0.55 * glow;
                g += 0.36 * glow;
                b += 0.20 * glow;
            }

            let o = ((y * w + x) * 4) as usize;
            out[o] = (r.clamp(0.0, 1.0) * 255.0).round() as u8;
            out[o + 1] = (g.clamp(0.0, 1.0) * 255.0).round() as u8;
            out[o + 2] = (b.clamp(0.0, 1.0) * 255.0).round() as u8;
            out[o + 3] = 255;
        }
    }

    out
}

/// Compute a 64-bin normalized luma/RGB histogram for the UI overlay.
pub fn compute_histogram_64(rgba: &[u8]) -> ([f32; 64], [f32; 64], [f32; 64], [f32; 64]) {
    let mut hr = [0u32; 64];
    let mut hg = [0u32; 64];
    let mut hb = [0u32; 64];
    let mut hl = [0u32; 64];

    let step = ((rgba.len() / 4) / 40_000).max(1);
    let mut i = 0;
    let total = rgba.len() / 4;
    while i < total {
        let o = i * 4;
        let r = rgba[o] as usize;
        let g = rgba[o + 1] as usize;
        let b = rgba[o + 2] as usize;
        let l = (2126 * r + 7152 * g + 722 * b) / 10000;
        hr[r >> 2] += 1;
        hg[g >> 2] += 1;
        hb[b >> 2] += 1;
        hl[l.min(255) >> 2] += 1;
        i += step;
    }

    let max_v = hr.iter().chain(hg.iter()).chain(hb.iter()).chain(hl.iter()).copied().max().unwrap_or(1).max(1) as f32;
    let mut fr = [0.0f32; 64];
    let mut fg = [0.0f32; 64];
    let mut fb = [0.0f32; 64];
    let mut fl = [0.0f32; 64];
    for b in 0..64 {
        fr[b] = hr[b] as f32 / max_v;
        fg[b] = hg[b] as f32 / max_v;
        fb[b] = hb[b] as f32 / max_v;
        fl[b] = hl[b] as f32 / max_v;
    }
    (fr, fg, fb, fl)
}
