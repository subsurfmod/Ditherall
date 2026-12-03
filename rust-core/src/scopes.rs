use serde::{Deserialize, Serialize};

/// Scope kind selectable in Image and Video workspaces (Doc 1 §8.1, Doc 3 §§5.4, 7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeKind {
    Histogram,
    LumaWaveform,
    RgbParade,
    Vectorscope,
}

/// Render a crisp diagnostic scope into an RGBA8 buffer (`scope_w × scope_h`)
/// from any rendered RGBA8 frame (`src`, `src_w × src_h`).
pub fn render_scope_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    scope_w: u32,
    scope_h: u32,
    kind: ScopeKind,
) -> Vec<u8> {
    let sw = scope_w.max(64) as usize;
    let sh = scope_h.max(48) as usize;
    let mut out = vec![0u8; sw * sh * 4];
    // Dark studio scope background with subtle 25% / 50% / 75% graticule lines
    for y in 0..sh {
        let is_grid_y = y == sh / 4 || y == sh / 2 || y == (sh * 3) / 4;
        for x in 0..sw {
            let idx = (y * sw + x) * 4;
            let bg = if is_grid_y && (x % 4 < 2) { 28u8 } else { 10u8 };
            out[idx] = bg;
            out[idx + 1] = bg;
            out[idx + 2] = bg.saturating_add(4);
            out[idx + 3] = 255;
        }
    }
    if src_w == 0 || src_h == 0 || src.len() < (src_w as usize * src_h as usize * 4) {
        return out;
    }

    let w = src_w as usize;
    let h = src_h as usize;

    match kind {
        ScopeKind::Histogram => {
            let mut r_bins = vec![0u32; sw];
            let mut g_bins = vec![0u32; sw];
            let mut b_bins = vec![0u32; sw];
            let mut l_bins = vec![0u32; sw];
            let step_x = (w / 256).max(1);
            let step_y = (h / 256).max(1);
            for y in (0..h).step_by(step_y) {
                for x in (0..w).step_by(step_x) {
                    let i = (y * w + x) * 4;
                    if src[i + 3] == 0 {
                        continue;
                    }
                    let r = src[i] as usize;
                    let g = src[i + 1] as usize;
                    let b = src[i + 2] as usize;
                    let l = ((0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32).round() as usize).min(255);
                    r_bins[(r * (sw - 1)) / 255] += 1;
                    g_bins[(g * (sw - 1)) / 255] += 1;
                    b_bins[(b * (sw - 1)) / 255] += 1;
                    l_bins[(l * (sw - 1)) / 255] += 1;
                }
            }
            let max_v = r_bins
                .iter()
                .chain(g_bins.iter())
                .chain(b_bins.iter())
                .copied()
                .max()
                .unwrap_or(1)
                .max(1) as f32;
            let log_max = (1.0 + max_v).ln();
            for x in 0..sw {
                let rh = (((1.0 + r_bins[x] as f32).ln() / log_max) * (sh - 2) as f32) as usize;
                let gh = (((1.0 + g_bins[x] as f32).ln() / log_max) * (sh - 2) as f32) as usize;
                let bh = (((1.0 + b_bins[x] as f32).ln() / log_max) * (sh - 2) as f32) as usize;
                let lh = (((1.0 + l_bins[x] as f32).ln() / log_max) * (sh - 2) as f32) as usize;
                for y in 0..sh {
                    let dist_bot = sh - 1 - y;
                    let idx = (y * sw + x) * 4;
                    if dist_bot <= rh {
                        out[idx] = out[idx].saturating_add(165);
                    }
                    if dist_bot <= gh {
                        out[idx + 1] = out[idx + 1].saturating_add(155);
                    }
                    if dist_bot <= bh {
                        out[idx + 2] = out[idx + 2].saturating_add(185);
                    }
                    if dist_bot == lh {
                        out[idx] = 235;
                        out[idx + 1] = 235;
                        out[idx + 2] = 230;
                    }
                }
            }
        }
        ScopeKind::LumaWaveform => {
            let mut acc = vec![0u32; sw * sh];
            let step_x = (w / sw).max(1);
            let step_y = (h / 180).max(1);
            for y in (0..h).step_by(step_y) {
                for x in (0..w).step_by(step_x) {
                    let i = (y * w + x) * 4;
                    if src[i + 3] == 0 {
                        continue;
                    }
                    let luma = (0.2126 * src[i] as f32 + 0.7152 * src[i + 1] as f32 + 0.0722 * src[i + 2] as f32) / 255.0;
                    let sx = (x * (sw - 1)) / w.max(1);
                    let sy = ((1.0 - luma.clamp(0.0, 1.0)) * (sh - 1) as f32).round() as usize;
                    acc[sy * sw + sx] += 1;
                }
            }
            let max_c = acc.iter().copied().max().unwrap_or(1).max(1) as f32;
            for p in 0..sw * sh {
                let c = acc[p];
                if c > 0 {
                    let v = ((c as f32).sqrt() / max_c.sqrt()).clamp(0.0, 1.0);
                    let idx = p * 4;
                    out[idx] = (out[idx] as f32 + 120.0 * v).min(255.0) as u8;
                    out[idx + 1] = (out[idx + 1] as f32 + 245.0 * v).min(255.0) as u8;
                    out[idx + 2] = (out[idx + 2] as f32 + 185.0 * v).min(255.0) as u8;
                }
            }
        }
        ScopeKind::RgbParade => {
            let third = (sw / 3).max(1);
            let mut acc = vec![0u32; sw * sh];
            let step_x = (w / third).max(1);
            let step_y = (h / 160).max(1);
            for y in (0..h).step_by(step_y) {
                for x in (0..w).step_by(step_x) {
                    let i = (y * w + x) * 4;
                    if src[i + 3] == 0 {
                        continue;
                    }
                    let bx = (x * (third - 1)) / w.max(1);
                    for c in 0..3 {
                        let val = src[i + c] as f32 / 255.0;
                        let sx = (c * third + bx).min(sw - 1);
                        let sy = ((1.0 - val) * (sh - 1) as f32).round() as usize;
                        acc[sy * sw + sx] += 1;
                    }
                }
            }
            let max_c = acc.iter().copied().max().unwrap_or(1).max(1) as f32;
            for y in 0..sh {
                for x in 0..sw {
                    let c = acc[y * sw + x];
                    if c > 0 {
                        let v = ((c as f32).sqrt() / max_c.sqrt()).clamp(0.0, 1.0);
                        let idx = (y * sw + x) * 4;
                        let ch = (x / third).min(2);
                        let boost = (240.0 * v) as u8;
                        let tint = (55.0 * v) as u8;
                        out[idx] = out[idx].saturating_add(if ch == 0 { boost } else { tint });
                        out[idx + 1] = out[idx + 1].saturating_add(if ch == 1 { boost } else { tint });
                        out[idx + 2] = out[idx + 2].saturating_add(if ch == 2 { boost } else { tint });
                    }
                }
            }
        }
        ScopeKind::Vectorscope => {
            let cx = sw as f32 * 0.5;
            let cy = sh as f32 * 0.5;
            let rad = (sw.min(sh) as f32) * 0.44;
            // Draw unit circle graticule
            for deg in 0..360 {
                let a = (deg as f32).to_radians();
                let gx = (cx + a.cos() * rad).round() as isize;
                let gy = (cy + a.sin() * rad).round() as isize;
                if gx >= 0 && gx < sw as isize && gy >= 0 && gy < sh as isize {
                    let idx = (gy as usize * sw + gx as usize) * 4;
                    out[idx] = 44;
                    out[idx + 1] = 44;
                    out[idx + 2] = 52;
                }
            }
            let step_x = (w / 200).max(1);
            let step_y = (h / 200).max(1);
            for y in (0..h).step_by(step_y) {
                for x in (0..w).step_by(step_x) {
                    let i = (y * w + x) * 4;
                    if src[i + 3] == 0 {
                        continue;
                    }
                    let r = src[i] as f32 / 255.0;
                    let g = src[i + 1] as f32 / 255.0;
                    let b = src[i + 2] as f32 / 255.0;
                    let cb = -0.1146 * r - 0.3854 * g + 0.5 * b;
                    let cr = 0.5 * r - 0.4542 * g - 0.0458 * b;
                    let sx = (cx + cb * 2.0 * rad).round() as isize;
                    let sy = (cy - cr * 2.0 * rad).round() as isize;
                    if sx >= 0 && sx < sw as isize && sy >= 0 && sy < sh as isize {
                        let idx = (sy as usize * sw + sx as usize) * 4;
                        out[idx] = out[idx].saturating_add((src[i] / 5).max(8));
                        out[idx + 1] = out[idx + 1].saturating_add((src[i + 1] / 5).max(8));
                        out[idx + 2] = out[idx + 2].saturating_add((src[i + 2] / 5).max(8));
                    }
                }
            }
        }
    }

    out
}
