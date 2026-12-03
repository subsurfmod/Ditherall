//! Modular Signal, Analog, Generative & Temporal Video/Dither FX Passes
//! All passes are Rayon-parallelized and reusable as both Dither Engine modes
//! and composable/keyframeable Video Timeline FX Layers.

use crate::adjust::separable_box_blur;
use crate::color::luma_rec709;
use crate::krita::krita_noise_2d;
use crate::palette::CompiledPalette;
use rayon::prelude::*;
use std::collections::VecDeque;
use std::f32::consts::PI;

/// Bounded temporal history ring buffer for Slit-Scan & Datamosh optical-flow smear.
/// Auto-caps memory to ~120 MiB so 7 GiB RAM machines stay fast even at 1080p/4K.
#[derive(Default)]
pub struct TemporalHistory {
    pub w: u32,
    pub h: u32,
    pub last_frame_idx: Option<u32>,
    pub ring: VecDeque<Vec<u8>>,
    pub mosh_buf: Option<Vec<u8>>,
}

impl TemporalHistory {
    pub fn clear(&mut self) {
        self.ring.clear();
        self.mosh_buf = None;
        self.last_frame_idx = None;
    }

    pub fn push_frame(&mut self, frame_idx: u32, rgba: &[u8], w: u32, h: u32) {
        if self.w != w || self.h != h {
            self.clear();
            self.w = w;
            self.h = h;
        }
        // Only append when frame advances or changes (avoid flooding ring on same-frame slider tweaks)
        if self.last_frame_idx == Some(frame_idx) && !self.ring.is_empty() {
            return;
        }
        let frame_bytes = rgba.len().max(1);
        let cap = (120 * 1024 * 1024 / frame_bytes).clamp(8, 48);
        while self.ring.len() >= cap {
            self.ring.pop_front();
        }
        self.ring.push_back(rgba.to_vec());
        self.last_frame_idx = Some(frame_idx);
    }
}

#[inline]
fn sample_clamped(src: &[u8], w: i32, h: i32, x: i32, y: i32) -> [u8; 4] {
    let cx = x.clamp(0, w - 1) as usize;
    let cy = y.clamp(0, h - 1) as usize;
    let o = (cy * w as usize + cx) * 4;
    [src[o], src[o + 1], src[o + 2], src[o + 3]]
}

#[inline]
fn palette_dark_light(palette: Option<&CompiledPalette>) -> ([u8; 3], [u8; 3]) {
    if let Some(p) = palette {
        if p.srgb_u8.len() >= 2 {
            let mut dark = p.srgb_u8[0];
            let mut light = p.srgb_u8[0];
            let mut min_l = 1e9f32;
            let mut max_l = -1e9f32;
            for &c in &p.srgb_u8 {
                let l = luma_rec709(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
                if l < min_l { min_l = l; dark = c; }
                if l > max_l { max_l = l; light = c; }
            }
            return (dark, light);
        }
    }
    ([8, 10, 12], [238, 242, 245])
}

/// 1. Modulation Effect (Signal / Wave Distortion)
/// - `warp < 0.05`: sharp oscillating horizontal scanlines `step(threshold, sin(y * freq + L * amp))`
/// - `warp >= 0.05 && warp < 1.05`: UV-warped wave distortion
/// - `warp >= 1.05`: Vertical Contour Modulation (glowing vertical phosphor scanlines bent horizontally
///   by luminance + sinusoidal FM ripple, fading cleanly to dark obsidian in shadows!)
pub fn fx_modulation_wave(
    src: &[u8],
    w: u32,
    h: u32,
    freq: f32,
    amp: f32,
    threshold: f32,
    warp: f32,
    frame_idx: u32,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let wi = w as i32;
    let hi = h as i32;
    let row_bytes = (w as usize) * 4;
    let (dark, light) = palette_dark_light(palette);
    let phase = (frame_idx as f32) * 0.14;

    if warp >= 1.05 {
        // Vertical Contour Modulation (luminous phosphor vertical scanlines warped by brightness)
        let line_freq = (freq * 1.45).clamp(0.18, 2.2); // radians/px -> ~5..14px line spacing
        let disp_amp = (amp * 0.85).clamp(2.0, 28.0);
        let ripple_freq = (freq * 0.35).clamp(0.05, 0.6);
        let cutoff = (threshold * 0.32).clamp(0.03, 0.45);

        out.par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(|(y, dst_row)| {
                let yf = y as f32;
                let srow = &src[y * row_bytes..(y + 1) * row_bytes];
                for x in 0..wi {
                    let o = (x as usize) * 4;
                    let l = luma_rec709(
                        srow[o] as f32 / 255.0,
                        srow[o + 1] as f32 / 255.0,
                        srow[o + 2] as f32 / 255.0,
                    );
                    if l <= cutoff {
                        dst_row[o] = dark[0];
                        dst_row[o + 1] = dark[1];
                        dst_row[o + 2] = dark[2];
                        dst_row[o + 3] = 255;
                        continue;
                    }
                    // Normalized subject brightness with soft stippled falloff near shadow edge
                    let norm_l = ((l - cutoff) / (1.0 - cutoff).max(0.05)).clamp(0.0, 1.0);
                    let fm_ripple = (yf * ripple_freq + l * disp_amp * 0.55 + phase).sin() * (disp_amp * 0.38);
                    let carrier = ((x as f32) * line_freq - norm_l * disp_amp + fm_ripple).sin() * 0.5 + 0.5;
                    // Line thickness & threshold track brightness; shadows break cleanly into fine dots
                    let dither_n = (krita_noise_2d(x / 2, y as i32 / 2, 0x51A1_C0DE) - 0.5) * 0.24 * (1.0 - norm_l);
                    let duty = (0.72 - norm_l * 0.48 + dither_n).clamp(0.16, 0.92);
                    let edge = ((carrier - duty) * 7.5 + 0.5).clamp(0.0, 1.0);
                    let intensity = edge * (0.28 + 0.72 * norm_l.powf(0.75));
                    dst_row[o] = (dark[0] as f32 * (1.0 - intensity) + light[0] as f32 * intensity) as u8;
                    dst_row[o + 1] = (dark[1] as f32 * (1.0 - intensity) + light[1] as f32 * intensity) as u8;
                    dst_row[o + 2] = (dark[2] as f32 * (1.0 - intensity) + light[2] as f32 * intensity) as u8;
                    dst_row[o + 3] = 255;
                }
            });
        return out;
    }

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let yf = y as f32;
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..wi {
                let o = (x as usize) * 4;
                let l = luma_rec709(
                    srow[o] as f32 / 255.0,
                    srow[o + 1] as f32 / 255.0,
                    srow[o + 2] as f32 / 255.0,
                );
                let wave = (yf * freq + l * amp + phase).sin() * 0.5 + 0.5;
                if warp > 0.05 {
                    let dx = ((wave - 0.5) * warp * 36.0).round() as i32;
                    let dy = (((x as f32 * freq * 0.5 + l * amp + phase).cos()) * warp * 12.0).round() as i32;
                    let px = sample_clamped(src, wi, hi, x + dx, y as i32 + dy);
                    dst_row[o..o + 4].copy_from_slice(&px);
                } else {
                    let on = wave >= threshold.clamp(0.05, 0.95);
                    let col = if on { light } else { dark };
                    dst_row[o] = col[0];
                    dst_row[o + 1] = col[1];
                    dst_row[o + 2] = col[2];
                    dst_row[o + 3] = srow[o + 3];
                }
            }
        });
    out
}

/// 2. Rutt/Etra Scanline Displacement (3D Terrain)
/// Renders horizontal scanline strips displaced upward by `luminance * elevation`
/// in back-to-front painter's order with horizon occlusion + optional phosphor glow.
pub fn fx_rutt_etra(
    src: &[u8],
    w: u32,
    h: u32,
    line_spacing: f32,
    elevation: f32,
    thickness: f32,
    glow: f32,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let (dark, light) = palette_dark_light(palette);
    let mut out = vec![0u8; src.len()];
    for px in out.chunks_exact_mut(4) {
        px[0] = dark[0];
        px[1] = dark[1];
        px[2] = dark[2];
        px[3] = 255;
    }

    let step = line_spacing.round().clamp(2.0, 20.0) as usize;
    let elev_px = elevation.clamp(0.0, 2.0) * (hi as f32) * 0.14;
    let half_t = (thickness.clamp(0.5, 4.0) * 0.5).max(0.5);
    let mut horizon = vec![hi as f32; wi];

    // Draw front-to-back (bottom to top) so foreground ridges naturally occlude background scanlines!
    let mut sy_i = (hi as i32) - 1;
    while sy_i >= 0 {
        let sy = sy_i as usize;
        let mut prev_y: Option<f32> = None;
        for x in 0..wi {
            let so = (sy * wi + x) * 4;
            let r = src[so] as f32 / 255.0;
            let g = src[so + 1] as f32 / 255.0;
            let b = src[so + 2] as f32 / 255.0;
            let l = luma_rec709(r, g, b);
            let py = (sy as f32) - l * elev_px;

            // Connect vertically with previous pixel along the scanline for crisp continuous vector slopes
            let y_lo = prev_y.map(|p| p.min(py)).unwrap_or(py) - half_t;
            let y_hi = prev_y.map(|p| p.max(py)).unwrap_or(py) + half_t;
            prev_y = Some(py);

            if l < 0.04 {
                continue;
            }
            // Horizon-line hidden-surface occlusion: skip points behind closer (lower) ridges
            if py > horizon[x] - 0.5 {
                continue;
            }
            horizon[x] = py;

            let yi0 = (y_lo.floor() as i32).clamp(0, hi as i32 - 1) as usize;
            let yi1 = (y_hi.ceil() as i32).clamp(0, hi as i32 - 1) as usize;
            // Tint line with source chroma mixed with palette highlight
            let br = (0.35 + 0.65 * l).clamp(0.0, 1.0);
            let lr = if palette.is_some() {
                light[0] as f32 * br
            } else {
                (r * 0.55 + light[0] as f32 / 255.0 * 0.45) * 255.0 * br
            };
            let lg = if palette.is_some() {
                light[1] as f32 * br
            } else {
                (g * 0.55 + light[1] as f32 / 255.0 * 0.45) * 255.0 * br
            };
            let lb = if palette.is_some() {
                light[2] as f32 * br
            } else {
                (b * 0.55 + light[2] as f32 / 255.0 * 0.45) * 255.0 * br
            };

            for dy in yi0..=yi1 {
                let dist = if (dy as f32) < y_lo + half_t {
                    (y_lo + half_t - dy as f32).max(0.0)
                } else if (dy as f32) > y_hi - half_t {
                    (dy as f32 - (y_hi - half_t)).max(0.0)
                } else {
                    0.0
                };
                let cov = (1.0 - dist / (half_t + 0.6)).clamp(0.0, 1.0);
                let doff = (dy * wi + x) * 4;
                out[doff] = (out[doff] as f32 * (1.0 - cov) + lr * cov).clamp(0.0, 255.0) as u8;
                out[doff + 1] = (out[doff + 1] as f32 * (1.0 - cov) + lg * cov).clamp(0.0, 255.0) as u8;
                out[doff + 2] = (out[doff + 2] as f32 * (1.0 - cov) + lb * cov).clamp(0.0, 255.0) as u8;
            }
        }
        sy_i -= step as i32;
    }

    if glow > 0.03 {
        fx_bloom(&out, w, h, 0.28, glow * 1.15, 4)
    } else {
        out
    }
}

/// 3. Chroma / Luma Delay (VHS Analog Bleed)
/// Splits RGB -> YUV, blurs ONLY U and V horizontally, shifts them right by `shift` px, and recombines.
pub fn fx_chroma_delay(
    src: &[u8],
    w: u32,
    _h: u32,
    shift: f32,
    blur_radius: f32,
    chroma_gain: f32,
) -> Vec<u8> {
    let wi = w as i32;
    let row_bytes = (w as usize) * 4;
    let r = blur_radius.round().clamp(1.0, 24.0) as i32;
    let sh = shift.round().clamp(-32.0, 32.0) as i32;
    let gain = chroma_gain.clamp(0.2, 2.5);
    let mut out = vec![0u8; src.len()];

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            let mut u_row = vec![0.0f32; w as usize];
            let mut v_row = vec![0.0f32; w as usize];
            let mut y_row = vec![0.0f32; w as usize];
            for x in 0..w as usize {
                let o = x * 4;
                let rf = srow[o] as f32 / 255.0;
                let gf = srow[o + 1] as f32 / 255.0;
                let bf = srow[o + 2] as f32 / 255.0;
                let yv = 0.299 * rf + 0.587 * gf + 0.114 * bf;
                y_row[x] = yv;
                u_row[x] = -0.14713 * rf - 0.28886 * gf + 0.436 * bf;
                v_row[x] = 0.615 * rf - 0.51499 * gf - 0.10001 * bf;
            }
            for x in 0..wi {
                // Sample blurred U/V shifted to the right (reading from x - sh)
                let cx = x - sh;
                let x0 = (cx - r).clamp(0, wi - 1);
                let x1 = (cx + r).clamp(0, wi - 1);
                let mut su = 0.0f32;
                let mut sv = 0.0f32;
                let cnt = (x1 - x0 + 1).max(1) as f32;
                for sx in x0..=x1 {
                    su += u_row[sx as usize];
                    sv += v_row[sx as usize];
                }
                let u = (su / cnt) * gain;
                let v = (sv / cnt) * gain;
                let yv = y_row[x as usize];

                let rf = (yv + 1.13983 * v).clamp(0.0, 1.0);
                let gf = (yv - 0.39465 * u - 0.58060 * v).clamp(0.0, 1.0);
                let bf = (yv + 2.03211 * u).clamp(0.0, 1.0);
                let o = (x as usize) * 4;
                dst_row[o] = (rf * 255.0).round() as u8;
                dst_row[o + 1] = (gf * 255.0).round() as u8;
                dst_row[o + 2] = (bf * 255.0).round() as u8;
                dst_row[o + 3] = srow[o + 3];
            }
        });
    out
}

/// 4. FM / AM Radio Waveform
/// Modulates both pulse-width thickness (AM/PWM) and carrier phase (FM) by luminance.
pub fn fx_fm_am_wave(
    src: &[u8],
    w: u32,
    h: u32,
    freq: f32,
    phase_mod: f32,
    pwm_mix: f32,
    vertical: bool,
    frame_idx: u32,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    let (dark, light) = palette_dark_light(palette);
    let t_phase = (frame_idx as f32) * 0.16;

    // Precompute cumulative luminance phase integral along carrier axis for true FM frequency modulation!
    let mut phase_map = vec![0.0f32; (w as usize) * (h as usize)];
    if vertical {
        for y in 0..h as usize {
            let mut acc = 0.0f32;
            for x in 0..w as usize {
                let o = (y * w as usize + x) * 4;
                let l = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
                acc += freq * (0.25 + phase_mod * l);
                phase_map[y * w as usize + x] = acc;
            }
        }
    } else {
        for x in 0..w as usize {
            let mut acc = 0.0f32;
            for y in 0..h as usize {
                let o = (y * w as usize + x) * 4;
                let l = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
                acc += freq * (0.25 + phase_mod * l);
                phase_map[y * w as usize + x] = acc;
            }
        }
    }

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..w as usize {
                let o = x * 4;
                let l = luma_rec709(srow[o] as f32 / 255.0, srow[o + 1] as f32 / 255.0, srow[o + 2] as f32 / 255.0);
                let ph = phase_map[y * w as usize + x] + t_phase;
                let carrier = ph.sin() * 0.5 + 0.5;
                // AM / Pulse-Width threshold driven by brightness
                let duty = 0.5 * (1.0 - pwm_mix) + (1.0 - l) * pwm_mix;
                let cov = ((carrier - duty) * 6.0 + 0.5).clamp(0.0, 1.0);
                dst_row[o] = (dark[0] as f32 * (1.0 - cov) + light[0] as f32 * cov) as u8;
                dst_row[o + 1] = (dark[1] as f32 * (1.0 - cov) + light[1] as f32 * cov) as u8;
                dst_row[o + 2] = (dark[2] as f32 * (1.0 - cov) + light[2] as f32 * cov) as u8;
                dst_row[o + 3] = srow[o + 3];
            }
        });
    out
}

/// 5. Variable-Width Line Engraving (Woodcut / Banknote)
/// `mode == 0`: parallel/angled lines at `angle_deg`; `mode >= 1`: concentric circular rings.
/// Compares `abs(fract(coord * line_count) - 0.5)` against pixel luminance.
pub fn fx_line_engraving(
    src: &[u8],
    w: u32,
    h: u32,
    line_count: f32,
    angle_deg: f32,
    concentric: bool,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    let (dark, light) = palette_dark_light(palette);
    let fw = w.max(1) as f32;
    let fh = h.max(1) as f32;
    let rad = angle_deg.to_radians();
    let ca = rad.cos();
    let sa = rad.sin();
    let lc = line_count.clamp(10.0, 320.0);

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            let uy = y as f32 / fh;
            for x in 0..w as usize {
                let o = x * 4;
                let ux = x as f32 / fw;
                let l = luma_rec709(srow[o] as f32 / 255.0, srow[o + 1] as f32 / 255.0, srow[o + 2] as f32 / 255.0);
                let coord = if concentric {
                    let dx = (ux - 0.5) * (fw / fh);
                    let dy = uy - 0.5;
                    (dx * dx + dy * dy).sqrt()
                } else {
                    ux * sa + uy * ca
                };
                // Banknote engraving: subtle organic wobble + exact `abs(fract(coord * lineCount) - 0.5)` vs luma
                let f = (coord * lc).fract();
                let dist = (f - 0.5).abs() * 2.0; // 0 at line center, 1 at gap
                // Darker luminance -> wider dark ink stroke (dist < 1 - l)
                let ink_width = (1.0 - l).clamp(0.0, 1.0);
                let col = if dist < ink_width { dark } else { light };
                dst_row[o] = col[0];
                dst_row[o + 1] = col[1];
                dst_row[o + 2] = col[2];
                dst_row[o + 3] = srow[o + 3];
            }
        });
    out
}

/// 6. Voronoi / Stippling
/// Adaptive jittered seed grid where cell density tracks darkness; renders pure dots (stipple)
/// or fills each Voronoi cell with the underlying average color (mosaic Voronoi).
pub fn fx_voronoi_stipple(
    src: &[u8],
    w: u32,
    h: u32,
    cell_size: f32,
    stipple_only: bool,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    let cs = cell_size.round().clamp(3.0, 40.0) as i32;
    let gx = ((w as i32 + cs - 1) / cs).max(1) as usize;
    let gy = ((h as i32 + cs - 1) / cs).max(1) as usize;
    let (dark, light) = palette_dark_light(palette);

    // Precompute one jittered seed + average color & luma per grid cell
    let mut seeds = vec![(0.0f32, 0.0f32, [0u8; 3], 0.5f32); gx * gy];
    for cy in 0..gy {
        for cx in 0..gx {
            let rx = krita_noise_2d(cx as i32, cy as i32, 0xA11C_E001);
            let ry = krita_noise_2d(cx as i32, cy as i32, 0xB22D_F002);
            let px = ((cx as i32 * cs) as f32 + (0.15 + rx * 0.70) * cs as f32).min(w.saturating_sub(1) as f32);
            let py = ((cy as i32 * cs) as f32 + (0.15 + ry * 0.70) * cs as f32).min(h.saturating_sub(1) as f32);

            let x0 = (cx as i32 * cs).clamp(0, w as i32 - 1) as usize;
            let y0 = (cy as i32 * cs).clamp(0, h as i32 - 1) as usize;
            let x1 = ((cx as i32 + 1) * cs).min(w as i32) as usize;
            let y1 = ((cy as i32 + 1) * cs).min(h as i32) as usize;
            let mut sum = [0u32; 3];
            let mut cnt = 0u32;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let o = (yy * w as usize + xx) * 4;
                    sum[0] += src[o] as u32;
                    sum[1] += src[o + 1] as u32;
                    sum[2] += src[o + 2] as u32;
                    cnt += 1;
                }
            }
            let c = cnt.max(1);
            let avg = [(sum[0] / c) as u8, (sum[1] / c) as u8, (sum[2] / c) as u8];
            let l = luma_rec709(avg[0] as f32 / 255.0, avg[1] as f32 / 255.0, avg[2] as f32 / 255.0);
            seeds[cy * gx + cx] = (px, py, avg, l);
        }
    }

    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    let cs_f = cs as f32;

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let cy = ((y as i32) / cs).clamp(0, gy as i32 - 1);
            for x in 0..w as usize {
                let cx = ((x as i32) / cs).clamp(0, gx as i32 - 1);
                let mut best_d2 = 1e12f32;
                let mut best_col = [0u8; 3];
                let mut best_l = 0.5f32;

                for ny in (cy - 1).max(0)..=(cy + 1).min(gy as i32 - 1) {
                    for nx in (cx - 1).max(0)..=(cx + 1).min(gx as i32 - 1) {
                        let (sx, sy, scol, sl) = seeds[ny as usize * gx + nx as usize];
                        let dx = x as f32 - sx;
                        let dy = y as f32 - sy;
                        let d2 = dx * dx + dy * dy;
                        if d2 < best_d2 {
                            best_d2 = d2;
                            best_col = scol;
                            best_l = sl;
                        }
                    }
                }

                let o = x * 4;
                if stipple_only {
                    // Dot radius scales with darkness (dense heavy dots in shadows, sparse/none in highlights)
                    let dot_r = ((1.0 - best_l).clamp(0.0, 1.0)).sqrt() * cs_f * 0.56;
                    let col = if best_d2 <= dot_r * dot_r { dark } else { light };
                    dst_row[o] = col[0];
                    dst_row[o + 1] = col[1];
                    dst_row[o + 2] = col[2];
                } else if let Some(pal) = palette {
                    let idx = pal.nearest_index([
                        best_col[0] as f32 / 255.0,
                        best_col[1] as f32 / 255.0,
                        best_col[2] as f32 / 255.0,
                    ]);
                    let q = pal.srgb_u8[idx];
                    dst_row[o] = q[0];
                    dst_row[o + 1] = q[1];
                    dst_row[o + 2] = q[2];
                } else {
                    dst_row[o] = best_col[0];
                    dst_row[o + 1] = best_col[1];
                    dst_row[o + 2] = best_col[2];
                }
                dst_row[o + 3] = 255;
            }
        });
    out
}

/// 7. Pixel Sorting
/// Isolates contiguous spans within `[low_thresh, high_thresh]` luminance along rows or columns
/// and sorts them darkest -> brightest (or reversed).
pub fn fx_pixel_sort(
    src: &[u8],
    w: u32,
    h: u32,
    low_thresh: f32,
    high_thresh: f32,
    vertical: bool,
    reverse: bool,
) -> Vec<u8> {
    let mut out = src.to_vec();
    let wi = w as usize;
    let hi = h as usize;
    let lo = low_thresh.min(high_thresh).clamp(0.0, 0.99);
    let hi_t = low_thresh.max(high_thresh).clamp(0.01, 1.0);
    let px_luma = |p: &[u8; 4]| -> f32 {
        luma_rec709(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0)
    };

    if !vertical {
        let row_bytes = wi * 4;
        out.par_chunks_exact_mut(row_bytes).for_each(|row| {
            let mut x = 0usize;
            let mut span: Vec<([u8; 4], f32)> = Vec::new();
            while x < wi {
                let p = [row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]];
                let l = px_luma(&p);
                if l >= lo && l <= hi_t {
                    let start = x;
                    span.clear();
                    while x < wi {
                        let q = [row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]];
                        let ql = px_luma(&q);
                        if ql < lo || ql > hi_t {
                            break;
                        }
                        span.push((q, ql));
                        x += 1;
                    }
                    if span.len() > 1 {
                        if reverse {
                            span.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
                        } else {
                            span.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
                        }
                        for (i, (q, _)) in span.iter().enumerate() {
                            let o = (start + i) * 4;
                            row[o..o + 4].copy_from_slice(q);
                        }
                    }
                } else {
                    x += 1;
                }
            }
        });
    } else {
        // Vertical column sort (parallel across columns into column slices, then copy back)
        let cols: Vec<Vec<[u8; 4]>> = (0..wi)
            .into_par_iter()
            .map(|x| {
                let mut col = Vec::with_capacity(hi);
                for y in 0..hi {
                    let o = (y * wi + x) * 4;
                    col.push([src[o], src[o + 1], src[o + 2], src[o + 3]]);
                }
                let mut y = 0usize;
                let mut span: Vec<([u8; 4], f32)> = Vec::new();
                while y < hi {
                    let l = px_luma(&col[y]);
                    if l >= lo && l <= hi_t {
                        let start = y;
                        span.clear();
                        while y < hi {
                            let ql = px_luma(&col[y]);
                            if ql < lo || ql > hi_t {
                                break;
                            }
                            span.push((col[y], ql));
                            y += 1;
                        }
                        if span.len() > 1 {
                            if reverse {
                                span.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
                            } else {
                                span.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
                            }
                            for (i, (q, _)) in span.iter().enumerate() {
                                col[start + i] = *q;
                            }
                        }
                    } else {
                        y += 1;
                    }
                }
                col
            })
            .collect();

        for (x, col) in cols.iter().enumerate() {
            for (y, q) in col.iter().enumerate() {
                let o = (y * wi + x) * 4;
                out[o..o + 4].copy_from_slice(q);
            }
        }
    }
    out
}

/// 8. JPEG / DCT 8x8 Block Quantization
/// Real separable 8x8 2D DCT + JPEG quantization matrix + inverse 2D DCT with optional 4:2:0 chroma subsampling.
const JPEG_LUMA_Q: [f32; 64] = [
    16., 11., 10., 16., 24., 40., 51., 61.,
    12., 12., 14., 19., 26., 58., 60., 55.,
    14., 13., 16., 24., 40., 57., 69., 56.,
    14., 17., 22., 29., 51., 87., 80., 62.,
    18., 22., 37., 56., 68., 109., 103., 77.,
    24., 35., 55., 64., 81., 104., 113., 92.,
    49., 64., 78., 87., 103., 121., 120., 101.,
    72., 92., 95., 98., 112., 100., 103., 99.,
];

fn dct8_table() -> [[f32; 8]; 8] {
    let mut t = [[0.0f32; 8]; 8];
    for k in 0..8 {
        let alpha = if k == 0 { (1.0f32 / 8.0).sqrt() } else { (2.0f32 / 8.0).sqrt() };
        for n in 0..8 {
            t[k][n] = alpha * (PI * (2 * n + 1) as f32 * k as f32 / 16.0).cos();
        }
    }
    t
}

fn quantize_block_8x8(block: &mut [f32; 64], cos_t: &[[f32; 8]; 8], q_scale: f32) {
    let mut tmp = [0.0f32; 64];
    let mut freq = [0.0f32; 64];
    // 1D DCT rows
    for r in 0..8 {
        for k in 0..8 {
            let mut s = 0.0f32;
            for n in 0..8 {
                s += block[r * 8 + n] * cos_t[k][n];
            }
            tmp[r * 8 + k] = s;
        }
    }
    // 1D DCT cols + quantize
    for c in 0..8 {
        for k in 0..8 {
            let mut s = 0.0f32;
            for n in 0..8 {
                s += tmp[n * 8 + c] * cos_t[k][n];
            }
            let q = (JPEG_LUMA_Q[k * 8 + c] * q_scale).max(1.0);
            freq[k * 8 + c] = (s / q).round() * q;
        }
    }
    // Inverse 1D DCT cols
    for c in 0..8 {
        for n in 0..8 {
            let mut s = 0.0f32;
            for k in 0..8 {
                s += freq[k * 8 + c] * cos_t[k][n];
            }
            tmp[n * 8 + c] = s;
        }
    }
    // Inverse 1D DCT rows
    for r in 0..8 {
        for n in 0..8 {
            let mut s = 0.0f32;
            for k in 0..8 {
                s += tmp[r * 8 + k] * cos_t[k][n];
            }
            block[r * 8 + n] = s;
        }
    }
}

pub fn fx_jpeg_dct(src: &[u8], w: u32, h: u32, quant: f32, chroma_sub: f32) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let bx_cnt = (wi + 7) / 8;
    let by_cnt = (hi + 7) / 8;
    let cos_t = dct8_table();
    let y_q = quant.clamp(0.15, 12.0);
    let c_q = y_q * (1.5 + chroma_sub.clamp(0.0, 6.0) * 1.6);

    let block_rows: Vec<Vec<u8>> = (0..by_cnt)
        .into_par_iter()
        .map(|by| {
            let rh = ((by + 1) * 8).min(hi) - by * 8;
            let mut strip = vec![0u8; rh * wi * 4];
            for bx in 0..bx_cnt {
                let mut yb = [0.0f32; 64];
                let mut cbb = [0.0f32; 64];
                let mut crb = [0.0f32; 64];
                for ly in 0..8 {
                    let sy = (by * 8 + ly).min(hi - 1);
                    for lx in 0..8 {
                        let sx = (bx * 8 + lx).min(wi - 1);
                        let o = (sy * wi + sx) * 4;
                        let r = src[o] as f32;
                        let g = src[o + 1] as f32;
                        let b = src[o + 2] as f32;
                        yb[ly * 8 + lx] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                        cbb[ly * 8 + lx] = -0.168736 * r - 0.331264 * g + 0.5 * b;
                        crb[ly * 8 + lx] = 0.5 * r - 0.418688 * g - 0.081312 * b;
                    }
                }
                quantize_block_8x8(&mut yb, &cos_t, y_q);
                quantize_block_8x8(&mut cbb, &cos_t, c_q);
                quantize_block_8x8(&mut crb, &cos_t, c_q);

                for ly in 0..rh {
                    for lx in 0..8 {
                        let sx = bx * 8 + lx;
                        if sx >= wi { break; }
                        let yv = yb[ly * 8 + lx] + 128.0;
                        let cb = cbb[ly * 8 + lx];
                        let cr = crb[ly * 8 + lx];
                        let r = (yv + 1.402 * cr).clamp(0.0, 255.0) as u8;
                        let g = (yv - 0.344136 * cb - 0.714136 * cr).clamp(0.0, 255.0) as u8;
                        let b = (yv + 1.772 * cb).clamp(0.0, 255.0) as u8;
                        let so = (ly * wi + sx) * 4;
                        strip[so] = r;
                        strip[so + 1] = g;
                        strip[so + 2] = b;
                        strip[so + 3] = src[((by * 8 + ly) * wi + sx) * 4 + 3];
                    }
                }
            }
            strip
        })
        .collect();

    let mut out = Vec::with_capacity(src.len());
    for strip in block_rows {
        out.extend_from_slice(&strip);
    }
    out
}

/// 9. Bit-Plane Slicing & Bitwise XOR / AND
/// `mode == 0`: slice bit-plane `bit` (0..7); `mode == 1`: bitwise XOR across `(x, y)`; `mode == 2`: bitwise AND mask.
pub fn fx_bitplane_xor(
    src: &[u8],
    w: u32,
    _h: u32,
    bit_plane: u8,
    xor_scale: f32,
    mode: u8,
    frame_idx: u32,
) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    let bit = bit_plane.min(7);
    let mask = 1u8 << bit;
    let sc = xor_scale.clamp(0.25, 8.0);
    let f_off = (frame_idx * 3) as u32;

    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            let ys = ((y as f32 * sc) as u32).wrapping_add(f_off);
            for x in 0..w as usize {
                let o = x * 4;
                let xs = (x as f32 * sc) as u32;
                let pat = ((xs ^ ys) & 0xFF) as u8;
                match mode {
                    0 => {
                        // Pure bit-plane slice (bit 0..7) amplified to 0 or 255 per channel
                        dst_row[o] = if (srow[o] & mask) != 0 { 255 } else { 0 };
                        dst_row[o + 1] = if (srow[o + 1] & mask) != 0 { 255 } else { 0 };
                        dst_row[o + 2] = if (srow[o + 2] & mask) != 0 { 255 } else { 0 };
                    }
                    1 => {
                        // Bitwise XOR with (x ^ y) fractal pattern shifted by bit_plane
                        let p = pat.rotate_left(bit as u32);
                        dst_row[o] = srow[o] ^ p;
                        dst_row[o + 1] = srow[o + 1] ^ p.wrapping_mul(3);
                        dst_row[o + 2] = srow[o + 2] ^ p.wrapping_mul(5);
                    }
                    _ => {
                        // Bitwise AND / Munching squares mask
                        let keep = !((1u8 << bit).saturating_sub(1));
                        let m = (pat | keep) & 0xFF;
                        dst_row[o] = srow[o] & m;
                        dst_row[o + 1] = srow[o + 1] & (m ^ 0x55);
                        dst_row[o + 2] = srow[o + 2] & (m ^ 0xAA);
                    }
                }
                dst_row[o + 3] = srow[o + 3];
            }
        });
    out
}

/// 10. Reaction-Diffusion (Gray-Scott Turing Patterns)
/// Runs multi-pass ping-pong chemical A/B reaction-diffusion seeded & guided by input image luminance & edges.
pub fn fx_reaction_diffusion(
    src: &[u8],
    w: u32,
    h: u32,
    iterations: u32,
    feed: f32,
    kill: f32,
    edge_guide: f32,
    palette: Option<&CompiledPalette>,
) -> Vec<u8> {
    // Run Gray-Scott on a crisp internal grid (max 320px wide) then bilinearly upscale for real-time speed!
    let scale = (w / 320).max(1);
    let gw = (w / scale).max(16) as usize;
    let gh = (h / scale).max(16) as usize;
    let n = gw * gh;

    let mut luma = vec![0.0f32; n];
    for y in 0..gh {
        let sy = ((y as u32 * h) / gh as u32).min(h - 1) as usize;
        for x in 0..gw {
            let sx = ((x as u32 * w) / gw as u32).min(w - 1) as usize;
            let o = (sy * w as usize + sx) * 4;
            luma[y * gw + x] = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
        }
    }

    // Seed B from dark regions + local gradient edges
    let mut a = vec![1.0f32; n];
    let mut b = vec![0.0f32; n];
    let mut a2 = vec![1.0f32; n];
    let mut b2 = vec![0.0f32; n];
    for y in 1..gh - 1 {
        for x in 1..gw - 1 {
            let i = y * gw + x;
            let gx = (luma[i + 1] - luma[i - 1]).abs();
            let gy = (luma[i + gw] - luma[i - gw]).abs();
            let edge = (gx + gy) * 2.2;
            let seed = ((1.0 - luma[i]) * 0.55 + edge * edge_guide).clamp(0.0, 1.0);
            if seed > 0.38 {
                b[i] = seed;
                a[i] = 1.0 - seed * 0.5;
            }
        }
    }

    let iters = iterations.clamp(4, 40);
    let da = 1.0f32;
    let db = 0.5f32;
    for _ in 0..iters {
        a2.par_chunks_exact_mut(gw)
            .zip(b2.par_chunks_exact_mut(gw))
            .enumerate()
            .for_each(|(y, (arow, brow))| {
                let ym = if y == 0 { 0 } else { y - 1 };
                let yp = if y + 1 >= gh { gh - 1 } else { y + 1 };
                for x in 0..gw {
                    let xm = if x == 0 { 0 } else { x - 1 };
                    let xp = if x + 1 >= gw { gw - 1 } else { x + 1 };
                    let i = y * gw + x;
                    let ca = a[i];
                    let cb = b[i];
                    let lap_a = a[ym * gw + x] * 0.2 + a[yp * gw + x] * 0.2 + a[y * gw + xm] * 0.2 + a[y * gw + xp] * 0.2
                        + a[ym * gw + xm] * 0.05 + a[ym * gw + xp] * 0.05 + a[yp * gw + xm] * 0.05 + a[yp * gw + xp] * 0.05
                        - ca;
                    let lap_b = b[ym * gw + x] * 0.2 + b[yp * gw + x] * 0.2 + b[y * gw + xm] * 0.2 + b[y * gw + xp] * 0.2
                        + b[ym * gw + xm] * 0.05 + b[ym * gw + xp] * 0.05 + b[yp * gw + xm] * 0.05 + b[yp * gw + xp] * 0.05
                        - cb;
                    let abb = ca * cb * cb;
                    let f_loc = (feed + (luma[i] - 0.5) * 0.018 * edge_guide).clamp(0.01, 0.09);
                    let k_loc = (kill + (0.5 - luma[i]) * 0.008 * edge_guide).clamp(0.03, 0.075);
                    arow[x] = (ca + (da * lap_a - abb + f_loc * (1.0 - ca))).clamp(0.0, 1.0);
                    brow[x] = (cb + (db * lap_b + abb - (k_loc + f_loc) * cb)).clamp(0.0, 1.0);
                }
            });
        std::mem::swap(&mut a, &mut a2);
        std::mem::swap(&mut b, &mut b2);
    }

    let (dark, light) = palette_dark_light(palette);
    let mut out = vec![0u8; src.len()];
    let row_bytes = (w as usize) * 4;
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let fy = (y as f32 / h.max(1) as f32) * (gh - 1) as f32;
            let y0 = (fy.floor() as usize).min(gh - 1);
            let y1 = (y0 + 1).min(gh - 1);
            let wy = fy - y0 as f32;
            for x in 0..w as usize {
                let fx = (x as f32 / w.max(1) as f32) * (gw - 1) as f32;
                let x0 = (fx.floor() as usize).min(gw - 1);
                let x1 = (x0 + 1).min(gw - 1);
                let wx = fx - x0 as f32;
                let v00 = a[y0 * gw + x0] - b[y0 * gw + x0];
                let v10 = a[y0 * gw + x1] - b[y0 * gw + x1];
                let v01 = a[y1 * gw + x0] - b[y1 * gw + x0];
                let v11 = a[y1 * gw + x1] - b[y1 * gw + x1];
                let v = (v00 * (1.0 - wx) + v10 * wx) * (1.0 - wy) + (v01 * (1.0 - wx) + v11 * wx) * wy;
                let t = ((v - 0.15) * 1.45).clamp(0.0, 1.0);
                let o = x * 4;
                dst_row[o] = (dark[0] as f32 * (1.0 - t) + light[0] as f32 * t) as u8;
                dst_row[o + 1] = (dark[1] as f32 * (1.0 - t) + light[1] as f32 * t) as u8;
                dst_row[o + 2] = (dark[2] as f32 * (1.0 - t) + light[2] as f32 * t) as u8;
                dst_row[o + 3] = 255;
            }
        });
    out
}

/// 11. Datamoshing / Optical Flow Smear
/// Displaces persistent previous-frame pixels along brightness gradients / frame-difference flow vectors.
pub fn fx_datamosh(
    src: &[u8],
    w: u32,
    h: u32,
    smear: f32,
    flow_scale: f32,
    decay: f32,
    history: Option<&mut TemporalHistory>,
) -> Vec<u8> {
    let wi = w as i32;
    let hi = h as i32;
    let row_bytes = (w as usize) * 4;
    let mix = smear.clamp(0.05, 0.98);
    let fsc = flow_scale.clamp(2.0, 48.0);
    let refresh = decay.clamp(0.02, 0.85);

    let prev_ref: &[u8] = match history {
        Some(ref hst) => match hst.mosh_buf {
            Some(ref b) if b.len() == src.len() => b.as_slice(),
            _ => src,
        },
        None => src,
    };

    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let yi = y as i32;
            for x in 0..wi {
                let o = (x as usize) * 4;
                // Compute brightness gradient & temporal difference (fast Horn-Schunck style flow vector)
                let cur_l = luma_rec709(src[o] as f32 / 255.0, src[o + 1] as f32 / 255.0, src[o + 2] as f32 / 255.0);
                let prev_l = luma_rec709(prev_ref[o] as f32 / 255.0, prev_ref[o + 1] as f32 / 255.0, prev_ref[o + 2] as f32 / 255.0);
                let dt = (cur_l - prev_l).clamp(-0.6, 0.6);

                let px_r = sample_clamped(src, wi, hi, x + 2, yi);
                let px_l = sample_clamped(src, wi, hi, x - 2, yi);
                let px_d = sample_clamped(src, wi, hi, x, yi + 2);
                let px_u = sample_clamped(src, wi, hi, x, yi - 2);
                let gx = luma_rec709(px_r[0] as f32 / 255.0, px_r[1] as f32 / 255.0, px_r[2] as f32 / 255.0)
                    - luma_rec709(px_l[0] as f32 / 255.0, px_l[1] as f32 / 255.0, px_l[2] as f32 / 255.0);
                let gy = luma_rec709(px_d[0] as f32 / 255.0, px_d[1] as f32 / 255.0, px_d[2] as f32 / 255.0)
                    - luma_rec709(px_u[0] as f32 / 255.0, px_u[1] as f32 / 255.0, px_u[2] as f32 / 255.0);

                let motion = if dt.abs() > 0.02 { dt } else { 0.35 };
                let dx = (gx * motion * fsc * 4.0).round() as i32;
                let dy = (gy * motion * fsc * 4.0).round() as i32;
                let smeared = sample_clamped(prev_ref, wi, hi, x - dx, yi - dy);

                let keep_old = (mix * (1.0 - refresh * dt.abs())).clamp(0.0, 0.98);
                for ch in 0..3 {
                    dst_row[o + ch] = (smeared[ch] as f32 * keep_old + src[o + ch] as f32 * (1.0 - keep_old)) as u8;
                }
                dst_row[o + 3] = src[o + 3];
            }
        });

    if let Some(hst) = history {
        hst.mosh_buf = Some(out.clone());
    }
    out
}

/// 12. Slit-Scan / Time Displacement
/// Samples past video frames from the 30-48 frame ring buffer using a gradient map:
/// `map_mode == 0`: vertical linear sweep; `1`: sine wave ripples; `2`: radial circle ripples.
pub fn fx_slit_scan(
    src: &[u8],
    w: u32,
    h: u32,
    depth: f32,
    map_mode: u8,
    freq: f32,
    history: Option<&TemporalHistory>,
) -> Vec<u8> {
    let row_bytes = (w as usize) * 4;
    let fh = h.max(1) as f32;
    let fw = w.max(1) as f32;
    let frames_avail = history.map(|h| h.ring.len()).unwrap_or(0);

    // If we have a real temporal ring buffer with >= 2 frames, sample across past frames!
    if let Some(hst) = history {
        if frames_avail >= 2 && hst.w == w && hst.h == h {
            let max_lag = ((depth.clamp(1.0, 48.0) as usize).min(frames_avail - 1)).max(1);
            let mut out = vec![0u8; src.len()];
            out.par_chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(|(y, dst_row)| {
                    let ny = y as f32 / fh;
                    for x in 0..w as usize {
                        let nx = x as f32 / fw;
                        let grad = match map_mode {
                            0 => ny,
                            1 => (ny * freq * 6.28318 + (nx * 3.14159).sin()).sin() * 0.5 + 0.5,
                            _ => {
                                let dx = (nx - 0.5) * (fw / fh);
                                let dy = ny - 0.5;
                                ((dx * dx + dy * dy).sqrt() * freq * 2.0).clamp(0.0, 1.0)
                            }
                        };
                        let lag = ((grad * max_lag as f32).round() as usize).min(frames_avail - 1);
                        let frame_ref = &hst.ring[frames_avail - 1 - lag];
                        let o = x * 4;
                        let fo = y * row_bytes + o;
                        dst_row[o..o + 4].copy_from_slice(&frame_ref[fo..fo + 4]);
                    }
                });
            return out;
        }
    }

    // Single-image fallback: smooth spatial slit-scan wave warp so previewing on stills looks awesome too!
    let wi = w as i32;
    let hi = h as i32;
    let amp = (depth * 1.4).clamp(2.0, 60.0);
    let mut out = vec![0u8; src.len()];
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let ny = y as f32 / fh;
            for x in 0..wi {
                let nx = x as f32 / fw;
                let off = match map_mode {
                    0 => ((ny - 0.5) * amp) as i32,
                    1 => ((ny * freq * 6.28318).sin() * amp) as i32,
                    _ => {
                        let dx = (nx - 0.5) * (fw / fh);
                        let dy = ny - 0.5;
                        (((dx * dx + dy * dy).sqrt() * freq * 6.28318).sin() * amp) as i32
                    }
                };
                let px = sample_clamped(src, wi, hi, x + off, y as i32);
                let o = (x as usize) * 4;
                dst_row[o..o + 4].copy_from_slice(&px);
            }
        });
    out
}

/// 13. Dedicated Bloom Glow (Video & Image Effect Layer)
/// Extracts highlights above `threshold`, applies multi-radius separable glow blur, and screen-adds back.
pub fn fx_bloom(
    src: &[u8],
    w: u32,
    h: u32,
    threshold: f32,
    intensity: f32,
    radius: i32,
) -> Vec<u8> {
    let inten = intensity.clamp(0.0, 3.0);
    if inten <= 0.005 {
        return src.to_vec();
    }
    let thresh = threshold.clamp(0.0, 0.98);
    let mut bright = vec![0u8; src.len()];
    bright
        .par_chunks_exact_mut(4)
        .zip(src.par_chunks_exact(4))
        .for_each(|(b, s)| {
            let l = luma_rec709(s[0] as f32 / 255.0, s[1] as f32 / 255.0, s[2] as f32 / 255.0);
            let k = ((l - thresh) / (1.0 - thresh).max(0.05)).clamp(0.0, 1.0);
            b[0] = (s[0] as f32 * k) as u8;
            b[1] = (s[1] as f32 * k) as u8;
            b[2] = (s[2] as f32 * k) as u8;
            b[3] = 255;
        });

    let r1 = radius.clamp(1, 12);
    let blur1 = separable_box_blur(&bright, w, h, r1);
    let blur2 = separable_box_blur(&blur1, w, h, (r1 * 2).min(12));

    let mut out = src.to_vec();
    out.par_chunks_exact_mut(4)
        .zip(blur1.par_chunks_exact(4))
        .zip(blur2.par_chunks_exact(4))
        .for_each(|((d, b1), b2)| {
            for ch in 0..3 {
                let glow = (b1[ch] as f32 * 0.55 + b2[ch] as f32 * 0.45) * inten;
                d[ch] = (d[ch] as f32 + glow).clamp(0.0, 255.0) as u8;
            }
        });
    out
}
