// SPDX-License-Identifier: GPL-3.0-or-later
//! Dedicated Cyberpunk-inspired **Blackwall Gateway** (`EffectKind::Blackwall`) VFX engine.
//!
//! Custom 4-pass mathematical pipeline (identical on WGSL GPU compute & Rayon CPU):
//! 1. **Pass 1 (`BlackwallMask`, half-res)**: Multi-scale RGB vertical-weighted structural edge
//!    gradient + 8-tap wide foreground contrast ring + target-mode gating (`auto_subject`,
//!    `edges`, `darks`, `highlights`, `zone`, `full_frame`) with HUD/subtitle margin guard.
//! 2. **Pass 2 & 3 (`BlurH` / `BlurV`, half-res)**: Separable linear-space Gaussian dilation
//!    producing smooth filled silhouette interior (`body_soft`), dilated contour halo (`aura`),
//!    and smooth local background luminance (`bg_luma`) for pixel-tight silhouette locking.
//! 3. **Pass 4 (`BlackwallComposite`, full-res)**:
//!    - **Kiroshi 17-Tap Spectral Radial Prism**: Silky-smooth energy-conserving rainbow
//!      dispersion with curved barrel/edge lens warp & left/right horizontal scanline micro-tears.
//!    - **Subject Neural Breach**: Pixel-tight obsidian-indigo charring, 2-scale crimson/void
//!      digital barcode corruption blocks, and falling vertical crimson data-rain ticks on people.
//!    - **Rising Firewall Spires**: Multi-tap upward-propagated razor-sharp vertical crimson
//!      needles shooting off heads/shoulders + sparse hairline horizontal cross-cuts.
//!    - **Rim-Locked Molten Plasma & Streaked Sparks**: Domain-warped 3-octave upward fBm fire
//!      hugging outer silhouette rims (preserving interior subject detail & corruption blocks),
//!      velocity-streaked ember sparks, and optional straight multi-shaft Gateway Strike Beam.
//!    - **Perimeter Breach Field**: Airy top/bottom micro-dashed crimson interference scanlines,
//!      glitched/segmented electric neon-magenta & white-core surge streaks, and optional
//!      Songbird-style vertical micro-eroded side pillars.

use std::collections::HashMap;
use rayon::prelude::*;

use crate::render_core::{parse_seed_u64, RenderContext};

/// Target mode enum matching WGSL `u0.z & 7u`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlackwallTargetMode {
    AutoSubject = 0,
    Edges = 1,
    Darks = 2,
    Highlights = 3,
    Zone = 4,
    FullFrame = 5,
}

impl BlackwallTargetMode {
    pub fn from_str(s: &str) -> Self {
        match s {
            "edges" => Self::Edges,
            "darks" => Self::Darks,
            "highlights" => Self::Highlights,
            "zone" => Self::Zone,
            "full_frame" => Self::FullFrame,
            _ => Self::AutoSubject,
        }
    }
}

/// Complete resolved parameter set for one frame of `EffectKind::Blackwall`.
#[derive(Debug, Clone, Copy)]
pub struct BlackwallParams {
    pub intensity: f32,
    pub prism_dispersion: f32,
    pub prism_curl: f32,
    pub side_tear: f32,
    pub border_breach: f32,
    pub border_depth: f32,
    pub magenta_surge: f32,
    pub side_pillars: f32,
    pub subject_corrupt: f32,
    pub subject_char: f32,
    pub firewall_spires: f32,
    pub plasma_fire: f32,
    pub beam_strike: f32,
    pub block_scale: f32,
    pub target_mode: BlackwallTargetMode,
    pub subject_x: f32,
    pub subject_y: f32,
    pub subject_radius: f32,
    pub edge_sensitivity: f32,
    pub hold_frames: u32,
    pub seed: u32,
    pub lock_seed: bool,
    pub frame_idx: u32,
    pub step_idx: u32,
    pub time_sec: f32,
}

impl BlackwallParams {
    pub fn from_layer(
        nums: &HashMap<String, f32>,
        strs: &HashMap<String, String>,
        ctx: &RenderContext,
    ) -> Self {
        let g = |k: &str, d: f32| nums.get(k).copied().filter(|v| v.is_finite()).unwrap_or(d);
        let target_str = strs.get("target_mode").map(|s| s.as_str()).unwrap_or("auto_subject");

        let hold_frames = (g("hold_frames", 2.0).round() as i32).clamp(1, 30) as u32;
        let lock_seed = g("lock_seed", 0.0) >= 0.5;
        let seed_u64 = strs
            .get("seed")
            .map(|s| parse_seed_u64(s, 2077))
            .unwrap_or_else(|| g("seed", 2077.0).max(0.0) as u64);
        let seed = (seed_u64 & 0x00ff_ffff) as u32;
        let step_idx = if lock_seed { 0 } else { ctx.frame_idx / hold_frames };
        let time_sec = if lock_seed {
            0.0
        } else {
            ctx.frame_idx as f32 / ctx.fps.max(1.0) as f32
        };

        Self {
            intensity: g("intensity", 0.88).clamp(0.0, 1.5),
            prism_dispersion: g("prism_dispersion", 0.85).clamp(0.0, 1.5),
            prism_curl: g("prism_curl", 0.55).clamp(0.0, 1.5),
            side_tear: g("side_tear", 0.55).clamp(0.0, 1.0),
            border_breach: g("border_breach", 0.78).clamp(0.0, 1.5),
            border_depth: g("border_depth", 0.30).clamp(0.08, 0.85),
            magenta_surge: g("magenta_surge", 0.72).clamp(0.0, 1.5),
            side_pillars: g("side_pillars", 0.0).clamp(0.0, 1.0),
            subject_corrupt: g("subject_corrupt", 0.88).clamp(0.0, 1.5),
            subject_char: g("subject_char", 0.62).clamp(0.0, 1.0),
            firewall_spires: g("firewall_spires", 0.85).clamp(0.0, 1.5),
            plasma_fire: g("plasma_fire", 0.65).clamp(0.0, 1.5),
            beam_strike: g("beam_strike", 0.0).clamp(0.0, 1.5),
            block_scale: g("block_scale", 1.0).clamp(0.35, 3.0),
            target_mode: BlackwallTargetMode::from_str(target_str),
            subject_x: g("subject_x", 0.50).clamp(0.0, 1.0),
            subject_y: g("subject_y", 0.54).clamp(0.0, 1.0),
            subject_radius: g("subject_radius", 0.38).clamp(0.08, 1.2),
            edge_sensitivity: g("edge_sensitivity", 0.58).clamp(0.0, 1.0),
            hold_frames,
            seed,
            lock_seed,
            frame_idx: ctx.frame_idx,
            step_idx,
            time_sec,
        }
    }
}

// =============================================================================
// Shared Deterministic Math Helpers (Bit-identical to WGSL below)
// =============================================================================

#[inline]
fn bw_hash_u(mut x: u32) -> u32 {
    x = (x ^ 61u32) ^ (x >> 16);
    x = x.wrapping_add(x << 3);
    x ^= x >> 4;
    x = x.wrapping_mul(0x27d4_eb2d);
    x ^= x >> 15;
    x
}

#[inline]
fn bw_hash1(a: u32, b: u32, c: u32) -> f32 {
    let m = b.wrapping_mul(374_761_393).wrapping_add(c.wrapping_mul(668_265_263));
    let h = bw_hash_u(a ^ bw_hash_u(m));
    (h & 0x00ff_ffff) as f32 * (1.0 / 16_777_216.0)
}

#[inline]
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn bw_vnoise(px: f32, py: f32, seed: u32) -> f32 {
    let ix = px.floor() as i32;
    let iy = py.floor() as i32;
    let fx = px - ix as f32;
    let fy = py - iy as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let x0 = (ix as u32).wrapping_add(0x4000_0000);
    let y0 = (iy as u32).wrapping_add(0x4000_0000);
    let x1 = x0.wrapping_add(1);
    let y1 = y0.wrapping_add(1);
    let a = bw_hash1(x0, y0, seed);
    let b = bw_hash1(x1, y0, seed);
    let c = bw_hash1(x0, y1, seed);
    let d = bw_hash1(x1, y1, seed);
    let ab = a + (b - a) * ux;
    let cd = c + (d - c) * ux;
    ab + (cd - ab) * uy
}

#[inline]
fn bw_fbm(px: f32, py: f32, seed: u32) -> f32 {
    let mut sum = 0.0f32;
    let mut amp = 0.54f32;
    let mut fx = px;
    let mut fy = py;
    for oct in 0..3u32 {
        sum += bw_vnoise(fx, fy, seed.wrapping_add(oct.wrapping_mul(97))) * amp;
        fx = fx * 2.03 + 11.7;
        fy = fy * 2.01 + 7.3;
        amp *= 0.5;
    }
    sum / 0.945
}

#[inline]
fn srgb_to_lin(c: f32) -> f32 {
    let x = c.clamp(0.0, 1.0);
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn lin_to_srgb(c: f32) -> f32 {
    let x = c.max(0.0);
    if x <= 0.003_130_8 {
        (12.92 * x).clamp(0.0, 1.0)
    } else {
        (1.055 * x.powf(1.0 / 2.4) - 0.055).clamp(0.0, 1.0)
    }
}

#[inline]
fn luma709(r: f32, g: f32, b: f32) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[inline]
fn fetch_rgb(buf: &[u8], w: usize, h: usize, x: i32, y: i32) -> [f32; 3] {
    let cx = x.clamp(0, w as i32 - 1) as usize;
    let cy = y.clamp(0, h as i32 - 1) as usize;
    let i = (cy * w + cx) * 4;
    [
        buf[i] as f32 * (1.0 / 255.0),
        buf[i + 1] as f32 * (1.0 / 255.0),
        buf[i + 2] as f32 * (1.0 / 255.0),
    ]
}

#[inline]
fn sample_bilinear_rgb(buf: &[u8], w: usize, h: usize, fx: f32, fy: f32) -> [f32; 3] {
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = (fx - x0 as f32).clamp(0.0, 1.0);
    let ty = (fy - y0 as f32).clamp(0.0, 1.0);
    let c00 = fetch_rgb(buf, w, h, x0, y0);
    let c10 = fetch_rgb(buf, w, h, x0 + 1, y0);
    let c01 = fetch_rgb(buf, w, h, x0, y0 + 1);
    let c11 = fetch_rgb(buf, w, h, x0 + 1, y0 + 1);
    let mut out = [0.0f32; 3];
    for c in 0..3 {
        let top = c00[c] + (c10[c] - c00[c]) * tx;
        let bot = c01[c] + (c11[c] - c01[c]) * tx;
        out[c] = top + (bot - top) * ty;
    }
    out
}

#[inline]
fn vec3_dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dr = a[0] - b[0];
    let dg = a[1] - b[1];
    let db = a[2] - b[2];
    (dr * dr + dg * dg + db * db).sqrt()
}

/// Smooth 17-tap analytic Gaussian spectral bell weights (`t in [0, 1]`).
/// Normalized over the loop by accumulated channel sums so white stays exactly neutral!
#[inline]
fn spectral_bell(t: f32) -> [f32; 3] {
    let dr = (t - 0.14) / 0.19;
    let dg = (t - 0.50) / 0.19;
    let db = (t - 0.86) / 0.19;
    [(-dr * dr).exp(), (-dg * dg).exp(), (-db * db).exp()]
}

#[inline]
fn blackwall_fire_ramp(h: f32) -> [f32; 3] {
    let t = h.clamp(0.0, 1.0);
    if t < 0.30 {
        let k = t / 0.30;
        [0.24 + 0.64 * k, 0.01 + 0.02 * k, 0.04 + 0.06 * k]
    } else if t < 0.66 {
        let k = (t - 0.30) / 0.36;
        [0.88 + 0.12 * k, 0.03 + 0.32 * k, 0.10 - 0.07 * k]
    } else if t < 0.90 {
        let k = (t - 0.66) / 0.24;
        [1.0, 0.35 + 0.46 * k, 0.03 + 0.30 * k]
    } else {
        let k = (t - 0.90) / 0.10;
        [1.0, 0.81 + 0.16 * k, 0.33 + 0.58 * k]
    }
}

#[inline]
fn hdr_shoulder(v: f32) -> f32 {
    if v <= 0.86 {
        v.max(0.0)
    } else {
        let ex = v - 0.86;
        (0.86 + 0.14 * (ex / (ex + 0.30))).clamp(0.0, 1.0)
    }
}

/// Separable linear-space Gaussian blur matching `cs_blur_h` + `cs_blur_v` in `gpu.rs`.
fn blur_mask_rgba(src: &[u8], w: usize, h: usize, sigma: f32) -> Vec<u8> {
    if sigma < 0.2 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let rad = (sigma * 2.5).ceil().min(28.0) as i32;
    let inv2s2 = 1.0 / (2.0 * sigma * sigma).max(0.01);
    let weights: Vec<f32> = (-rad..=rad)
        .map(|d| (-(d * d) as f32 * inv2s2).exp())
        .collect();
    let wsum: f32 = weights.iter().sum::<f32>().max(1e-6);

    let mut tmp = vec![0u8; w * h * 4];
    tmp.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        let row_base = y * w * 4;
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            for (wi, d) in (-rad..=rad).enumerate() {
                let sx = (x as i32 + d).clamp(0, w as i32 - 1) as usize;
                let off = row_base + sx * 4;
                let wt = weights[wi];
                acc[0] += srgb_to_lin(src[off] as f32 * (1.0 / 255.0)) * wt;
                acc[1] += srgb_to_lin(src[off + 1] as f32 * (1.0 / 255.0)) * wt;
                acc[2] += srgb_to_lin(src[off + 2] as f32 * (1.0 / 255.0)) * wt;
            }
            let o = x * 4;
            row[o] = (lin_to_srgb(acc[0] / wsum) * 255.0).round() as u8;
            row[o + 1] = (lin_to_srgb(acc[1] / wsum) * 255.0).round() as u8;
            row[o + 2] = (lin_to_srgb(acc[2] / wsum) * 255.0).round() as u8;
            row[o + 3] = 255;
        }
    });

    let mut out = vec![0u8; w * h * 4];
    out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            for (wi, d) in (-rad..=rad).enumerate() {
                let sy = (y as i32 + d).clamp(0, h as i32 - 1) as usize;
                let off = (sy * w + x) * 4;
                let wt = weights[wi];
                acc[0] += srgb_to_lin(tmp[off] as f32 * (1.0 / 255.0)) * wt;
                acc[1] += srgb_to_lin(tmp[off + 1] as f32 * (1.0 / 255.0)) * wt;
                acc[2] += srgb_to_lin(tmp[off + 2] as f32 * (1.0 / 255.0)) * wt;
            }
            let o = x * 4;
            row[o] = (lin_to_srgb(acc[0] / wsum) * 255.0).round() as u8;
            row[o + 1] = (lin_to_srgb(acc[1] / wsum) * 255.0).round() as u8;
            row[o + 2] = (lin_to_srgb(acc[2] / wsum) * 255.0).round() as u8;
            row[o + 3] = 255;
        }
    });
    out
}

/// Apply the standalone **Blackwall Gateway** (`EffectKind::Blackwall`) effect on CPU (`rayon`).
pub fn fx_blackwall_v2(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let p = BlackwallParams::from_layer(nums, strs, ctx);
    if w == 0 || h == 0 || src_rgba.len() != (w as usize) * (h as usize) * 4 || p.intensity <= 1e-4 {
        return src_rgba.to_vec();
    }
    let wu = w as usize;
    let hu = h as usize;
    let wf = w as f32;
    let hf = h as f32;
    let sc = (wf / 1920.0).clamp(0.45, 2.5);

    // -------------------------------------------------------------------------
    // Pass 1: Half-res Subject Silhouette & Edge Feature Mask
    // -------------------------------------------------------------------------
    let mw = (wu / 2).max(1);
    let mh = (hu / 2).max(1);
    let mwf = mw as f32;
    let mhf = mh as f32;
    let d1 = (2.5 * sc).round().max(1.0) as i32;
    let d2 = (7.0 * sc).round().max(2.0) as i32;
    let d3 = (15.0 * sc).round().max(4.0) as i32;
    let r_ring = (44.0 * sc).round().max(12.0) as i32;
    let r_diag = ((r_ring as f32) * 0.7071).round().max(8.0) as i32;

    let mut raw_mask = vec![0u8; mw * mh * 4];
    raw_mask.par_chunks_mut(mw * 4).enumerate().for_each(|(gy, row)| {
        let v = (gy as f32 + 0.5) / mhf;
        let fy = ((gy * 2 + 1).min(hu - 1)) as i32;
        for gx in 0..mw {
            let u = (gx as f32 + 0.5) / mwf;
            let fx = ((gx * 2 + 1).min(wu - 1)) as i32;
            let c0 = fetch_rgb(src_rgba, wu, hu, fx, fy);
            let l0 = luma709(c0[0], c0[1], c0[2]);

            // Multi-scale vertical-weighted RGB gradient (standing figures have strong vertical boundaries)
            let g1 = 1.40 * vec3_dist(fetch_rgb(src_rgba, wu, hu, fx + d1, fy), fetch_rgb(src_rgba, wu, hu, fx - d1, fy))
                + 0.72 * vec3_dist(fetch_rgb(src_rgba, wu, hu, fx, fy + d1), fetch_rgb(src_rgba, wu, hu, fx, fy - d1));
            let g2 = 1.40 * vec3_dist(fetch_rgb(src_rgba, wu, hu, fx + d2, fy), fetch_rgb(src_rgba, wu, hu, fx - d2, fy))
                + 0.72 * vec3_dist(fetch_rgb(src_rgba, wu, hu, fx, fy + d2), fetch_rgb(src_rgba, wu, hu, fx, fy - d2));
            let g3 = 1.25 * vec3_dist(fetch_rgb(src_rgba, wu, hu, fx + d3, fy), fetch_rgb(src_rgba, wu, hu, fx - d3, fy))
                + 0.70 * vec3_dist(fetch_rgb(src_rgba, wu, hu, fx, fy + d3), fetch_rgb(src_rgba, wu, hu, fx, fy - d3));
            let g_edge = 0.40 * g1 + 0.48 * g2 + 0.30 * g3;
            let raw_edge = smoothstep(0.14, 0.58, g_edge);

            // 8-tap wide foreground salience ring
            let ring_offsets = [
                (r_ring, 0), (-r_ring, 0), (0, r_ring), (0, -r_ring),
                (r_diag, r_diag), (-r_diag, r_diag), (r_diag, -r_diag), (-r_diag, -r_diag),
            ];
            let mut ring_avg = [0.0f32; 3];
            for (ox, oy) in ring_offsets {
                let s = fetch_rgb(src_rgba, wu, hu, fx + ox, fy + oy);
                ring_avg[0] += s[0];
                ring_avg[1] += s[1];
                ring_avg[2] += s[2];
            }
            ring_avg[0] *= 0.125;
            ring_avg[1] *= 0.125;
            ring_avg[2] *= 0.125;
            let sal_diff = vec3_dist(c0, ring_avg);
            let dark_contrast = (luma709(ring_avg[0], ring_avg[1], ring_avg[2]) - l0).max(0.0);
            let raw_body = (smoothstep(0.10, 0.40, sal_diff) * 0.78
                + smoothstep(0.05, 0.28, dark_contrast) * 0.48
                + raw_edge * 0.38)
                .clamp(0.0, 1.0);

            // Organic human-proportioned focus envelope
            let wobble = bw_fbm(u * 6.5, v * 6.5, p.seed.wrapping_add(41));
            let rx = (p.subject_radius * 0.58).max(0.05);
            let ry = (p.subject_radius * 0.96).max(0.08);
            let eu = (u - p.subject_x) / rx;
            let ev = (v - p.subject_y) / ry;
            let ed = (eu * eu + ev * ev).sqrt();
            let focus = 1.0 - smoothstep(0.55, 1.15, ed + (wobble - 0.5) * 0.24);

            // Keep top HUD & bottom subtitle strip cleanly excluded in auto_subject mode!
            let safe_v = smoothstep(0.14, 0.24, v) * (1.0 - smoothstep(0.84, 0.90, v));
            let mid_gate = smoothstep(0.24, 0.32, u)
                * (1.0 - smoothstep(0.68, 0.76, u))
                * safe_v;

            let (m_body, m_edge) = match p.target_mode {
                BlackwallTargetMode::AutoSubject => {
                    let gate = (focus * safe_v * 1.15 + mid_gate * p.edge_sensitivity * 0.78).clamp(0.0, 1.0);
                    let mb = (raw_body * gate + focus * safe_v * 0.20 * smoothstep(0.07, 0.34, sal_diff + raw_edge)).clamp(0.0, 1.0);
                    let me = (raw_edge * (focus * safe_v * 1.25 + mid_gate * p.edge_sensitivity * 0.85).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                    (mb, me)
                }
                BlackwallTargetMode::Edges => {
                    let es = 0.35 + p.edge_sensitivity * 1.30;
                    ((raw_body * es).clamp(0.0, 1.0), (raw_edge * es * 1.15).clamp(0.0, 1.0))
                }
                BlackwallTargetMode::Darks => {
                    let dw = 1.0 - smoothstep(0.14, 0.52, l0);
                    ((dw * (0.45 + 0.65 * raw_body)).clamp(0.0, 1.0), (raw_edge * (0.35 + 0.75 * dw)).clamp(0.0, 1.0))
                }
                BlackwallTargetMode::Highlights => {
                    let hw = smoothstep(0.32, 0.78, l0);
                    ((hw * (0.45 + 0.65 * raw_body)).clamp(0.0, 1.0), (raw_edge * (0.35 + 0.75 * hw)).clamp(0.0, 1.0))
                }
                BlackwallTargetMode::Zone => {
                    let ring = smoothstep(0.50, 0.85, ed) * (1.0 - smoothstep(0.85, 1.18, ed));
                    ((focus * (0.72 + 0.35 * raw_body)).clamp(0.0, 1.0), (raw_edge * focus).max(ring * 0.85).clamp(0.0, 1.0))
                }
                BlackwallTargetMode::FullFrame => {
                    ((0.68 + 0.32 * raw_body).clamp(0.0, 1.0), (raw_edge * 0.85 + 0.25).clamp(0.0, 1.0))
                }
            };

            let o = gx * 4;
            row[o] = (m_body * 255.0).round() as u8;
            row[o + 1] = (m_edge * 255.0).round() as u8;
            row[o + 2] = (l0.clamp(0.0, 1.0) * 255.0).round() as u8;
            row[o + 3] = 255;
        }
    });

    // -------------------------------------------------------------------------
    // Pass 2 & 3: Separable Linear Gaussian Dilation (half-res)
    // -------------------------------------------------------------------------
    let blur_sigma = (6.0 * sc).clamp(2.0, 10.0);
    let soft_mask = blur_mask_rgba(&raw_mask, mw, mh, blur_sigma);

    // -------------------------------------------------------------------------
    // Pass 4: Full-Res Blackwall Composite
    // -------------------------------------------------------------------------
    let master = p.intensity;
    let bscale = p.block_scale * sc;
    let step = p.step_idx;
    let seed = p.seed;
    let tsec = p.time_sec;

    let mut out = vec![0u8; wu * hu * 4];
    out.par_chunks_mut(wu * 4).enumerate().for_each(|(y, row)| {
        let yf = y as f32;
        let v = (yf + 0.5) / hf;
        let dy = (v - 0.5) * 2.0;

        // Horizontal scanline tear quantization
        let yq = (yf / (1.6 * sc).max(1.0)).floor() as u32;
        let tear_trig = bw_hash1(yq, step, seed.wrapping_add(17));
        let tear_dir = bw_hash1(yq, step.wrapping_add(3), seed.wrapping_add(29)) * 2.0 - 1.0;

        // Perimeter vertical reach (airy top & bottom interference bands)
        let edge_v = 1.0 - 2.0 * v.min(1.0 - v);
        let b_env = smoothstep(1.0 - (p.border_depth * 1.9).clamp(0.12, 1.0), 1.0, edge_v).powf(2.05);
        let scan_row = (yf / (1.6 * sc).max(1.0)).floor() as u32;
        let scan_row_h = bw_hash1(scan_row, step, seed.wrapping_add(307));

        for x in 0..wu {
            let xf = x as f32;
            let u = (xf + 0.5) / wf;
            let dx = (u - 0.5) * 2.0;
            let off = x * 4;
            let orig_a = src_rgba[y * wu * 4 + off + 3];

            // -----------------------------------------------------------------
            // A. Kiroshi 17-Tap Smooth Spectral Radial Prism + Curved Side Warp + Tears
            // -----------------------------------------------------------------
            let r_edge = (dx * dx + (dy * 0.90) * (dy * 0.90)).sqrt();
            // Stronger ramp across left shutter (u~0.18) and elevated car (u~0.74, v~0.18) while center stays crisp!
            let w_prism = smoothstep(0.24, 0.92, r_edge).powf(1.55);
            let side_w = smoothstep(0.38, 0.96, dx.abs()).powf(1.45);

            let mut tear_px = 0.0f32;
            let mut tear_dust = 0.0f32;
            if p.side_tear > 0.01 && side_w > 0.01 && tear_trig > 0.84 {
                let burst = (tear_trig - 0.84) / 0.16;
                tear_px = tear_dir * 28.0 * sc * side_w * p.side_tear * master * burst;
                if tear_trig > 0.945 {
                    let dh = bw_hash1((xf / (2.5 * sc).max(1.0)).floor() as u32, yq, step.wrapping_add(seed));
                    if dh > 0.40 {
                        tear_dust = (dh - 0.40) * 0.78 * side_w * p.side_tear * master;
                    }
                }
            }

            // Subtle curved optical lens warp on far left & right edges (curved rainbow shutter bars!)
            let barrel_y = p.prism_curl * master * side_w * side_w * (dy * 18.0 * sc - 14.0 * sc * (v * 9.0 + tsec * 1.5).sin() * 0.35);

            let mut col = if p.prism_dispersion * master > 0.005 && w_prism > 0.002 {
                let span_px = 68.0 * sc * p.prism_dispersion * master * w_prism;
                let curl_y = 0.48 * p.prism_curl
                    + 0.28 * p.prism_curl * (v * 11.0 + tsec * 2.5).sin() * side_w;
                let vx = -dx * 0.92;
                let vy = -dy * 0.56 + curl_y;
                let vlen = (vx * vx + vy * vy).sqrt().max(1e-4);
                let dir_x = vx / vlen;
                let dir_y = vy / vlen;

                let mut acc = [0.0f32; 3];
                let mut wsum = [0.0f32; 3];
                for k in 0..17 {
                    let t_lam = k as f32 * (1.0 / 16.0);
                    let wt = spectral_bell(t_lam);
                    let s_off = (0.46 - t_lam) * span_px;
                    let sx = xf + tear_px + dir_x * s_off;
                    let sy = yf + barrel_y * (t_lam - 0.46) * 0.55 + dir_y * s_off;
                    let s = sample_bilinear_rgb(src_rgba, wu, hu, sx, sy);
                    acc[0] += s[0] * wt[0];
                    acc[1] += s[1] * wt[1];
                    acc[2] += s[2] * wt[2];
                    wsum[0] += wt[0];
                    wsum[1] += wt[1];
                    wsum[2] += wt[2];
                }
                let mut pr = [acc[0] / wsum[0], acc[1] / wsum[1], acc[2] / wsum[2]];
                // Subtle chroma brilliance boost in dispersed rainbow regions (matches neon shutter/car spectrum!)
                let lum_p = luma709(pr[0], pr[1], pr[2]);
                let sat_boost = 1.0 + 0.28 * w_prism * p.prism_dispersion.min(1.2);
                pr[0] = (lum_p + (pr[0] - lum_p) * sat_boost).max(0.0);
                pr[1] = (lum_p + (pr[1] - lum_p) * sat_boost).max(0.0);
                pr[2] = (lum_p + (pr[2] - lum_p) * sat_boost).max(0.0);
                pr
            } else if tear_px.abs() > 0.05 {
                sample_bilinear_rgb(src_rgba, wu, hu, xf + tear_px, yf)
            } else {
                fetch_rgb(src_rgba, wu, hu, x as i32, y as i32)
            };

            if tear_dust > 0.001 {
                col[0] += tear_dust * 0.85;
                col[1] += tear_dust * 0.92;
                col[2] += tear_dust;
            }

            // Sample blurred subject mask (mw x mh): R = body_soft, G = aura, B = local bg_luma
            let mx = u * mwf - 0.5;
            let my = v * mhf - 0.5;
            let sm = sample_bilinear_rgb(&soft_mask, mw, mh, mx, my);
            let body_s = sm[0];
            let aura_s = sm[1];
            let bg_luma = sm[2];

            // Crisp local silhouette lock (eliminates floating blocks in empty background air!)
            let orig_rgb = fetch_rgb(src_rgba, wu, hu, x as i32, y as i32);
            let orig_luma = luma709(orig_rgb[0], orig_rgb[1], orig_rgb[2]);
            let e_step = (2.0 * sc).round().max(1.0) as i32;
            let c_l = fetch_rgb(src_rgba, wu, hu, x as i32 - e_step, y as i32);
            let c_r = fetch_rgb(src_rgba, wu, hu, x as i32 + e_step, y as i32);
            let c_u = fetch_rgb(src_rgba, wu, hu, x as i32, y as i32 - e_step);
            let c_d = fetch_rgb(src_rgba, wu, hu, x as i32, y as i32 + e_step);
            let local_edge = smoothstep(0.10, 0.45, vec3_dist(c_l, c_r) + vec3_dist(c_u, c_d));
            let fg_diff = (orig_luma - bg_luma).abs() + local_edge * 0.55;
            let crisp_fg = smoothstep(0.035, 0.17, fg_diff).max(smoothstep(0.46, 0.72, body_s));
            // Tight subject weight confined to actual person silhouette
            let subj_tight = (smoothstep(0.18, 0.58, body_s) * crisp_fg).clamp(0.0, 1.0);

            // -----------------------------------------------------------------
            // B. Subject Neural Char + 2-Scale Crimson/Black Corruption Matrix
            // -----------------------------------------------------------------
            if subj_tight > 0.02 && master > 0.01 {
                // B1. Deep charred obsidian-indigo drain on subject (keeps silhouette crisp & dark like macro_t19_dodger!)
                let char_w = (subj_tight * p.subject_char * master * 0.72).clamp(0.0, 0.85);
                col[0] = col[0] * (1.0 - char_w) + col[0] * 0.24 * char_w;
                col[1] = col[1] * (1.0 - char_w) + col[1] * 0.18 * char_w;
                col[2] = col[2] * (1.0 - char_w) + col[2] * 0.38 * char_w;

                // B2. Scale-1 vertical-biased digital barcode blocks locked strictly to the person's body
                if p.subject_corrupt > 0.01 {
                    let cw = (9.0 * bscale).max(2.0);
                    let ch = (18.0 * bscale).max(3.0);
                    let col_id = (xf / cw).floor() as u32;
                    let col_yoff = bw_hash1(col_id, 19, seed) * ch;
                    let row_id = ((yf + col_yoff) / ch).floor() as u32;
                    let cl = bw_fbm(xf / (44.0 * bscale), yf / (56.0 * bscale), seed.wrapping_add(step.wrapping_mul(7)));
                    let hb = bw_hash1(col_id, row_id, step.wrapping_mul(13).wrapping_add(seed));
                    let prob = (subj_tight * p.subject_corrupt * master * (0.26 + 0.74 * cl) * 0.52).clamp(0.0, 0.78);

                    if hb < prob {
                        let bx = ((xf % cw) + cw) % cw;
                        let by = (((yf + col_yoff) % ch) + ch) % ch;
                        let is_rim = bx < (1.2 * sc) || by < (1.2 * sc);
                        let sub_x = (bx / (2.0 * bscale).max(1.0)).floor() as u32;
                        let sub_y = (yf / (2.0 * bscale).max(1.0)).floor() as u32;
                        let slit = bw_hash1(col_id.wrapping_mul(5).wrapping_add(sub_x), sub_y, step.wrapping_add(seed));
                        let variant = bw_hash1(col_id.wrapping_add(31), row_id.wrapping_add(73), step.wrapping_add(seed));

                        if variant < 0.26 {
                            // Obsidian void cutout with hot crimson rim
                            if is_rim {
                                col = [1.0, 0.04, 0.15];
                            } else {
                                col[0] *= 0.09;
                                col[1] *= 0.03;
                                col[2] *= 0.08;
                            }
                        } else if slit > 0.22 {
                            // Vivid Blackwall crimson/scarlet barcode patch
                            let hot = (slit - 0.22) / 0.78;
                            let br = (0.85 + 0.45 * hot) * p.subject_corrupt.min(1.3);
                            let bg = 0.02 + 0.09 * hot * hot;
                            let bb = 0.08 + 0.20 * hot;
                            let bk = (0.80 * subj_tight + 0.16).clamp(0.0, 0.94);
                            col[0] = (col[0] * (1.0 - bk) + br * bk).max(col[0] + br * 0.40);
                            col[1] = col[1] * (1.0 - bk) + bg * bk;
                            col[2] = col[2] * (1.0 - bk) + bb * bk;
                        }
                    }

                    // B3. Scale-2 fine vertical falling crimson data-rain ticks (onset_04 people!)
                    let tw = (2.8 * bscale).max(1.5);
                    let th = (19.0 * bscale).max(6.0);
                    let tcol = (xf / tw).floor() as u32;
                    let t_drift = tsec * 165.0 * sc + bw_hash1(tcol, 71, seed) * 240.0;
                    let ty_pos = yf - t_drift;
                    let trow = (ty_pos / th).floor() as i32 as u32;
                    let ty_frac = ((ty_pos % th) + th) % th / th;
                    let ht = bw_hash1(tcol, trow, step.wrapping_mul(3).wrapping_add(seed).wrapping_add(53));
                    let rain_prob = (subj_tight * p.subject_corrupt * master * 0.42).clamp(0.0, 0.76);
                    if ht < rain_prob && ty_frac > 0.16 && ty_frac < 0.78 {
                        let tip = smoothstep(0.56, 0.78, ty_frac);
                        let amp = (0.72 + 0.65 * tip) * (0.45 + 0.55 * subj_tight);
                        col[0] += 1.08 * amp;
                        col[1] += (0.03 + 0.16 * tip) * amp;
                        col[2] += (0.12 + 0.08 * tip) * amp;
                    }
                }
            }

            // -----------------------------------------------------------------
            // C. Rising Vertical Crimson Firewall Spires + Horizontal Cross-Cuts
            // -----------------------------------------------------------------
            if p.firewall_spires > 0.01 {
                let taps: [(f32, f32); 6] = [
                    (0.0, 1.00),
                    (26.0, 0.92),
                    (62.0, 0.80),
                    (110.0, 0.64),
                    (170.0, 0.46),
                    (245.0, 0.28),
                ];
                let mut spire_env = 0.0f32;
                for (dy_px, dec) in taps {
                    let sy_m = ((v + dy_px * sc / hf).clamp(0.0, 1.0)) * mhf - 0.5;
                    let val = sample_bilinear_rgb(&soft_mask, mw, mh, mx, sy_m)[0];
                    spire_env = spire_env.max(smoothstep(0.18, 0.62, val) * dec);
                }
                let sy_up = ((v - 30.0 * sc / hf).clamp(0.0, 1.0)) * mhf - 0.5;
                spire_env = spire_env.max(smoothstep(0.18, 0.62, sample_bilinear_rgb(&soft_mask, mw, mh, mx, sy_up)[0]) * 0.58);

                if spire_env > 0.06 {
                    let nx1 = (xf / (2.4 * bscale).max(1.2)).floor() as u32;
                    let nx2 = (xf / (1.2 * bscale).max(1.0)).floor() as u32;
                    let c1 = bw_hash1(nx1, step, seed.wrapping_add(101));
                    let c2 = bw_hash1(nx2, step.wrapping_add(5), seed.wrapping_add(109));
                    let seg = bw_vnoise(xf / (14.0 * bscale), yf / (28.0 * bscale) + tsec * 4.5, seed.wrapping_add(131));
                    let needle1 = smoothstep(0.52, 0.92, spire_env * (0.34 + 0.98 * c1));
                    let needle2 = smoothstep(0.64, 0.95, spire_env * (0.24 + 1.06 * c2)) * 0.68;
                    let interior_fade = 0.44 + 0.56 * (1.0 - subj_tight);
                    let n_amp = (needle1 + needle2) * (0.36 + 0.64 * seg) * interior_fade * p.firewall_spires * master;
                    if n_amp > 0.005 {
                        col[0] += 0.96 * n_amp;
                        col[1] += 0.02 * n_amp;
                        col[2] += 0.13 * n_amp;
                    }
                }

                // Thin razor-sharp horizontal crimson laser cross-cuts across the subject (macro_t07_people!)
                if body_s > 0.16 {
                    let cy_id = (yf / (1.4 * sc).max(1.0)).floor() as u32;
                    let ch_trig = bw_hash1(cy_id, step, seed.wrapping_add(173));
                    if ch_trig > 0.984 {
                        let x_seg = bw_vnoise(xf / (125.0 * sc), cy_id as f32 * 0.37, seed.wrapping_add(181));
                        let a = smoothstep(0.30, 0.72, x_seg) * smoothstep(0.16, 0.45, body_s) * p.firewall_spires * master;
                        col[0] += 1.15 * a;
                        col[1] += 0.06 * a;
                        col[2] += 0.20 * a;
                    }
                }
            }

            // -----------------------------------------------------------------
            // D. Rim-Locked Molten Plasma Fire + Directional Sparks + Straight Beam
            // -----------------------------------------------------------------
            if p.plasma_fire > 0.01 {
                let sy_low = ((v + 20.0 * sc / hf).clamp(0.0, 1.0)) * mhf - 0.5;
                let aura_low = sample_bilinear_rgb(&soft_mask, mw, mh, mx, sy_low)[1];
                // Keep fire licking fiercely around the OUTER SILHOUETTE RIM while preserving interior face/jacket + red blocks!
                let interior_suppress = 1.0 - smoothstep(0.45, 0.78, body_s) * 0.65;
                let rim_base = (aura_s * 2.20 - body_s * 0.56).clamp(0.0, 1.0);
                let rim_up = rim_base.max(aura_low * 1.65 - body_s * 0.44).clamp(0.0, 1.0);
                let rim = ((rim_up + local_edge * body_s * 0.58) * interior_suppress).clamp(0.0, 1.0);

                if rim > 0.05 {
                    let wx = bw_fbm(xf / (52.0 * sc), yf / (52.0 * sc) + tsec * 2.2, seed.wrapping_add(211)) - 0.5;
                    let wy = bw_fbm(xf / (52.0 * sc) + 17.3, yf / (52.0 * sc) + tsec * 2.8, seed.wrapping_add(223)) - 0.5;
                    let nf = bw_fbm(
                        (xf + wx * 38.0 * sc) / (28.0 * sc),
                        (yf + wy * 44.0 * sc) / (32.0 * sc) + tsec * 4.6,
                        seed.wrapping_add(239),
                    );
                    let heat = smoothstep(0.22, 0.80, rim * (0.46 + 1.20 * nf)) * p.plasma_fire * master;
                    if heat > 0.005 {
                        let fc = blackwall_fire_ramp(heat);
                        let gain = (heat * 1.15).min(1.25);
                        col[0] += fc[0] * gain * 0.96;
                        col[1] += fc[1] * gain * 0.86;
                        col[2] += fc[2] * gain * 0.68;
                    }
                }

                // Velocity-streaked ember sparks confined strictly near active silhouettes (zero random corner dots!)
                let spark_zone = smoothstep(0.14, 0.55, aura_s).max(smoothstep(0.22, 0.65, body_s) * 0.65);
                if spark_zone > 0.05 {
                    let sp_cell = (30.0 * sc).max(12.0);
                    let sp_y_adv = yf + tsec * 135.0 * sc;
                    let sx_i = (xf / sp_cell).floor() as i32 as u32;
                    let sy_i = (sp_y_adv / sp_cell).floor() as i32 as u32;
                    let sh = bw_hash1(sx_i, sy_i, step.wrapping_add(seed).wrapping_add(251));
                    if sh > 1.0 - 0.24 * spark_zone * p.plasma_fire.min(1.2) {
                        let px_c = (sx_i as f32 + 0.2 + 0.6 * bw_hash1(sx_i, sy_i, seed.wrapping_add(257))) * sp_cell;
                        let py_c = (sy_i as f32 + 0.2 + 0.6 * bw_hash1(sx_i, sy_i, seed.wrapping_add(263))) * sp_cell;
                        // Elongated upward-outward spark streak
                        let vx_s = (u - p.subject_x) * 1.4;
                        let vy_s = -1.0f32;
                        let sl = (vx_s * vx_s + vy_s * vy_s).sqrt().max(1e-4);
                        let tx_s = vx_s / sl;
                        let ty_s = vy_s / sl;
                        let rx_p = xf - px_c;
                        let ry_p = sp_y_adv - py_c;
                        let along = (rx_p * tx_s + ry_p * ty_s) / (6.8 * sc);
                        let perp = (-rx_p * ty_s + ry_p * tx_s) / (1.35 * sc);
                        let d2 = along * along + perp * perp;
                        if d2 < 2.4 {
                            let sg = (-d2 * 1.6).exp() * spark_zone * p.plasma_fire * master * 1.25;
                            col[0] += sg * 1.15;
                            col[1] += sg * 0.44;
                            col[2] += sg * 0.10;
                        }
                    }
                }
            }

            // Laser-straight multi-shaft Gateway Strike Beam (macro_peak02_beam!)
            if p.beam_strike > 0.01 {
                let micro_j = (bw_vnoise(0.5, yf / (90.0 * sc) + tsec * 12.0, seed.wrapping_add(277)) - 0.5) * 0.0018;
                let bx = (u - (p.subject_x + micro_j)).abs();
                let bs = p.beam_strike * master;
                let core = (-(bx / 0.0075).powi(2)).exp() * bs * 1.75;
                let side_shafts = (-( (bx - 0.014).abs() / 0.0028 ).powi(2)).exp() * bs * 0.95;
                let strand_h = bw_hash1((xf / (2.2 * sc).max(1.0)).floor() as u32, step, seed.wrapping_add(283));
                let strands = (-bx / 0.028).exp() * smoothstep(0.30, 0.92, strand_h) * bs * 1.15;
                let halo = (-bx / 0.14).exp() * bs * 0.65;
                col[0] += core + side_shafts * 1.2 + strands * 1.10 + halo * 1.05;
                col[1] += core * 0.92 + side_shafts * 0.65 + strands * 0.12 + halo * 0.06;
                col[2] += core * 0.96 + side_shafts * 0.78 + strands * 0.28 + halo * 0.22;
            }

            // -----------------------------------------------------------------
            // E. Perimeter Breach Field (Airy Crimson Micro-Dashes + Segmented Magenta Surges)
            // -----------------------------------------------------------------
            if p.border_breach > 0.01 && b_env > 0.005 {
                let vig = b_env * p.border_breach * master * 0.16;
                col[0] += 0.44 * vig;
                col[1] += 0.01 * vig;
                col[2] += 0.06 * vig;

                // Airy, sparse micro-dashed crimson interference scanlines (never a solid red brick!)
                if scan_row_h < b_env * 0.58 {
                    let seg_c = bw_hash1((xf / (110.0 * sc).max(8.0)).floor() as u32, scan_row, step.wrapping_add(seed));
                    let seg_m = bw_hash1((xf / (26.0 * sc).max(3.0)).floor() as u32, scan_row.wrapping_mul(3), step.wrapping_add(seed).wrapping_add(5));
                    let seg_f = bw_hash1((xf / (2.4 * sc).max(1.0)).floor() as u32, scan_row.wrapping_mul(7), step.wrapping_add(seed).wrapping_add(11));
                    let gate = smoothstep(0.40, 0.80, seg_c * 0.52 + seg_m * 0.48);
                    if gate > 0.08 && seg_f > 0.28 {
                        let a = gate * (0.45 + 0.55 * seg_f) * (0.35 + 0.65 * b_env) * p.border_breach * master;
                        let pink_mix = smoothstep(0.78, 0.98, seg_m);
                        col[0] += (0.98 + 0.14 * pink_mix) * a;
                        col[1] += (0.02 + 0.12 * pink_mix) * a;
                        col[2] += (0.14 + 0.48 * pink_mix) * a;
                    }
                }
            }

            // Broken/segmented electric Neon-Magenta & White-Core horizontal surge streaks (macro_onset04_top!)
            if p.magenta_surge > 0.01 && edge_v > 0.66 {
                let mut mag_glow = 0.0f32;
                let mut mag_core = 0.0f32;
                for si in 0..4u32 {
                    let is_bot = si >= 2;
                    let s_on = bw_hash1(si, step, seed.wrapping_add(353));
                    if s_on > 0.62 {
                        continue;
                    }
                    let band_off = 0.018 + 0.095 * bw_hash1(si.wrapping_add(11), step, seed.wrapping_add(359));
                    let sy_u = if is_bot { 1.0 - band_off } else { band_off };
                    // Glitchy 1-2px Y-step jumps along horizontal chunks so streaks look authentically glitched, not ruler-straight!
                    let x_chunk = (xf / (160.0 * sc).max(16.0)).floor() as u32;
                    let y_step = (bw_hash1(x_chunk, si.wrapping_add(step.wrapping_mul(5)), seed.wrapping_add(389)) - 0.5) * 4.5 * sc;
                    let dy_px = (yf - (sy_u * hf + y_step)).abs();
                    let sig = (1.0 + 1.25 * bw_hash1(si.wrapping_add(23), step, seed.wrapping_add(367))) * sc;
                    if dy_px < sig * 4.5 {
                        let sx_c = 0.18 + 0.64 * bw_hash1(si.wrapping_add(37), step, seed.wrapping_add(373));
                        let slen = 0.18 + 0.36 * bw_hash1(si.wrapping_add(47), step, seed.wrapping_add(379));
                        let hx = (u - sx_c).abs() / slen;
                        if hx < 1.0 {
                            let gh = smoothstep(1.0, 0.14, hx);
                            let seg_drop = smoothstep(0.24, 0.64, bw_vnoise(xf / (58.0 * sc), si as f32 * 5.3, step.wrapping_add(seed)));
                            let gv_wide = (-(dy_px / (sig * 2.0)).powi(2)).exp();
                            let gv_core = (-(dy_px / (sig * 0.68)).powi(2)).exp();
                            mag_glow += gv_wide * gh * seg_drop;
                            mag_core += gv_core * gh * seg_drop;
                        }
                    }
                }
                if mag_glow > 0.003 {
                    let ms = p.magenta_surge * master;
                    col[0] += (mag_glow * 0.92 + mag_core * 1.15) * ms;
                    col[1] += (mag_glow * 0.08 + mag_core * 0.84) * ms;
                    col[2] += (mag_glow * 0.84 + mag_core * 1.14) * ms;
                }
            }

            // Optional Songbird-style micro-eroded vertical side pillars (0.0 default)
            if p.side_pillars > 0.01 {
                let sp_env = smoothstep(0.56, 0.99, dx.abs()).powf(1.65);
                if sp_env > 0.01 {
                    let px_col = (xf / (2.2 * bscale).max(1.0)).floor() as u32;
                    let ph = bw_hash1(px_col, step, seed.wrapping_add(401));
                    let py_cell = (yf / (2.6 * bscale).max(1.0)).floor() as u32;
                    let p_erode = bw_hash1(px_col.wrapping_mul(3), py_cell, step.wrapping_add(seed).wrapping_add(409));
                    if ph < sp_env * 0.68 && p_erode > 0.34 {
                        let pa = sp_env * (0.45 + 0.55 * p_erode) * p.side_pillars * master;
                        col[0] += 0.96 * pa;
                        col[1] += 0.02 * pa;
                        col[2] += 0.18 * pa;
                    }
                }
            }

            row[off] = (hdr_shoulder(col[0]) * 255.0).round() as u8;
            row[off + 1] = (hdr_shoulder(col[1]) * 255.0).round() as u8;
            row[off + 2] = (hdr_shoulder(col[2]) * 255.0).round() as u8;
            row[off + 3] = orig_a;
        }
    });
    out
}

// =============================================================================
// Dedicated WGSL Compute Shaders (appended to `gpu.rs` shader module)
// =============================================================================

pub const BLACKWALL_WGSL: &str = r#"
// ============================================================================
// Dedicated Blackwall Gateway VFX Shaders (Pass 1: Mask, Pass 4: Composite)
// ============================================================================

fn bw_hash_u(n_in: u32) -> u32 {
    var x = n_in;
    x = (x ^ 61u) ^ (x >> 16u);
    x = x + (x << 3u);
    x = x ^ (x >> 4u);
    x = x * 0x27d4eb2du;
    x = x ^ (x >> 15u);
    return x;
}

fn bw_hash1(a: u32, b: u32, c: u32) -> f32 {
    let h = bw_hash_u(a ^ bw_hash_u(b * 374761393u + c * 668265263u));
    return f32(h & 0x00ffffffu) * (1.0 / 16777216.0);
}

fn bw_vnoise(px: f32, py: f32, seed: u32) -> f32 {
    let ix = i32(floor(px));
    let iy = i32(floor(py));
    let fx = px - f32(ix);
    let fy = py - f32(iy);
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let x0 = bitcast<u32>(ix) + 0x40000000u;
    let y0 = bitcast<u32>(iy) + 0x40000000u;
    let x1 = x0 + 1u;
    let y1 = y0 + 1u;
    let a = bw_hash1(x0, y0, seed);
    let b = bw_hash1(x1, y0, seed);
    let c = bw_hash1(x0, y1, seed);
    let d = bw_hash1(x1, y1, seed);
    return mix(mix(a, b, ux), mix(c, d, ux), uy);
}

fn bw_fbm(px_in: f32, py_in: f32, seed: u32) -> f32 {
    var sum = 0.0;
    var amp = 0.54;
    var fx = px_in;
    var fy = py_in;
    for (var oct = 0u; oct < 3u; oct = oct + 1u) {
        sum = sum + bw_vnoise(fx, fy, seed + oct * 97u) * amp;
        fx = fx * 2.03 + 11.7;
        fy = fy * 2.01 + 7.3;
        amp = amp * 0.5;
    }
    return sum / 0.945;
}

fn bw_fetch_src(w: i32, h: i32, x: i32, y: i32) -> vec3<f32> {
    let cx = clamp(x, 0, w - 1);
    let cy = clamp(y, 0, h - 1);
    return unpack_rgba(src_buf[u32(cy * w + cx)]).xyz;
}

fn bw_sample_src_bi(w: i32, h: i32, fx: f32, fy: f32) -> vec3<f32> {
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let tx = clamp(fx - f32(x0), 0.0, 1.0);
    let ty = clamp(fy - f32(y0), 0.0, 1.0);
    let c00 = bw_fetch_src(w, h, x0, y0);
    let c10 = bw_fetch_src(w, h, x0 + 1, y0);
    let c01 = bw_fetch_src(w, h, x0, y0 + 1);
    let c11 = bw_fetch_src(w, h, x0 + 1, y0 + 1);
    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

fn bw_sample_aux_bi(mw: i32, mh: i32, fx: f32, fy: f32) -> vec3<f32> {
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let tx = clamp(fx - f32(x0), 0.0, 1.0);
    let ty = clamp(fy - f32(y0), 0.0, 1.0);
    let cx0 = clamp(x0, 0, mw - 1);
    let cx1 = clamp(x0 + 1, 0, mw - 1);
    let cy0 = clamp(y0, 0, mh - 1);
    let cy1 = clamp(y0 + 1, 0, mh - 1);
    let c00 = unpack_rgba(aux_buf[u32(cy0 * mw + cx0)]).xyz;
    let c10 = unpack_rgba(aux_buf[u32(cy0 * mw + cx1)]).xyz;
    let c01 = unpack_rgba(aux_buf[u32(cy1 * mw + cx0)]).xyz;
    let c11 = unpack_rgba(aux_buf[u32(cy1 * mw + cx1)]).xyz;
    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

fn bw_spectral_bell(t: f32) -> vec3<f32> {
    let dr = (t - 0.14) / 0.19;
    let dg = (t - 0.50) / 0.19;
    let db = (t - 0.86) / 0.19;
    return vec3<f32>(exp(-dr * dr), exp(-dg * dg), exp(-db * db));
}

fn bw_fire_ramp(h: f32) -> vec3<f32> {
    let t = clamp(h, 0.0, 1.0);
    if (t < 0.30) {
        let k = t / 0.30;
        return vec3<f32>(0.24 + 0.64 * k, 0.01 + 0.02 * k, 0.04 + 0.06 * k);
    }
    if (t < 0.66) {
        let k = (t - 0.30) / 0.36;
        return vec3<f32>(0.88 + 0.12 * k, 0.03 + 0.32 * k, 0.10 - 0.07 * k);
    }
    if (t < 0.90) {
        let k = (t - 0.66) / 0.24;
        return vec3<f32>(1.0, 0.35 + 0.46 * k, 0.03 + 0.30 * k);
    }
    let k = (t - 0.90) / 0.10;
    return vec3<f32>(1.0, 0.81 + 0.16 * k, 0.33 + 0.58 * k);
}

fn bw_hdr_shoulder(v: f32) -> f32 {
    if (v <= 0.86) { return max(v, 0.0); }
    let ex = v - 0.86;
    return clamp(0.86 + 0.14 * (ex / (ex + 0.30)), 0.0, 1.0);
}

// Pass 1: Half-res subject silhouette & edge extractor
@compute @workgroup_size(16, 16)
fn cs_blackwall_mask(@builtin(global_invocation_id) gid: vec3<u32>) {
    let mw = i32(u.u0.x);
    let mh = i32(u.u0.y);
    if (i32(gid.x) >= mw || i32(gid.y) >= mh) { return; }

    let w = i32(u.u1.x);
    let h = i32(u.u1.y);
    let seed = u.u1.z;
    let mode = u.u0.z;
    let subj_x = u.f0.x;
    let subj_y = u.f0.y;
    let subj_r = u.f0.z;
    let edge_sens = u.f0.w;

    let sc = clamp(f32(w) / 1920.0, 0.45, 2.5);
    let u_n = (f32(gid.x) + 0.5) / f32(mw);
    let v_n = (f32(gid.y) + 0.5) / f32(mh);
    let fx = min(i32(gid.x) * 2 + 1, w - 1);
    let fy = min(i32(gid.y) * 2 + 1, h - 1);

    let c0 = bw_fetch_src(w, h, fx, fy);
    let l0 = luma709(c0);

    let d1 = max(i32(round(2.5 * sc)), 1);
    let d2 = max(i32(round(7.0 * sc)), 2);
    let d3 = max(i32(round(15.0 * sc)), 4);
    let r_ring = max(i32(round(44.0 * sc)), 12);
    let r_diag = max(i32(round(f32(r_ring) * 0.7071)), 8);

    let g1 = 1.40 * length(bw_fetch_src(w, h, fx + d1, fy) - bw_fetch_src(w, h, fx - d1, fy))
           + 0.72 * length(bw_fetch_src(w, h, fx, fy + d1) - bw_fetch_src(w, h, fx, fy - d1));
    let g2 = 1.40 * length(bw_fetch_src(w, h, fx + d2, fy) - bw_fetch_src(w, h, fx - d2, fy))
           + 0.72 * length(bw_fetch_src(w, h, fx, fy + d2) - bw_fetch_src(w, h, fx, fy - d2));
    let g3 = 1.25 * length(bw_fetch_src(w, h, fx + d3, fy) - bw_fetch_src(w, h, fx - d3, fy))
           + 0.70 * length(bw_fetch_src(w, h, fx, fy + d3) - bw_fetch_src(w, h, fx, fy - d3));
    let raw_edge = smoothstep(0.14, 0.58, 0.40 * g1 + 0.48 * g2 + 0.30 * g3);

    let ring_avg = (
        bw_fetch_src(w, h, fx + r_ring, fy) + bw_fetch_src(w, h, fx - r_ring, fy) +
        bw_fetch_src(w, h, fx, fy + r_ring) + bw_fetch_src(w, h, fx, fy - r_ring) +
        bw_fetch_src(w, h, fx + r_diag, fy + r_diag) + bw_fetch_src(w, h, fx - r_diag, fy + r_diag) +
        bw_fetch_src(w, h, fx + r_diag, fy - r_diag) + bw_fetch_src(w, h, fx - r_diag, fy - r_diag)
    ) * 0.125;
    let sal_diff = length(c0 - ring_avg);
    let dark_contrast = max(luma709(ring_avg) - l0, 0.0);
    let raw_body = clamp(
        smoothstep(0.10, 0.40, sal_diff) * 0.78 +
        smoothstep(0.05, 0.28, dark_contrast) * 0.48 +
        raw_edge * 0.38,
        0.0, 1.0
    );

    let wobble = bw_fbm(u_n * 6.5, v_n * 6.5, seed + 41u);
    let rx = max(subj_r * 0.58, 0.05);
    let ry = max(subj_r * 0.96, 0.08);
    let eu = (u_n - subj_x) / rx;
    let ev = (v_n - subj_y) / ry;
    let ed = sqrt(eu * eu + ev * ev);
    let focus = 1.0 - smoothstep(0.55, 1.15, ed + (wobble - 0.5) * 0.24);

    let safe_v = smoothstep(0.14, 0.24, v_n) * (1.0 - smoothstep(0.84, 0.90, v_n));
    let mid_gate = smoothstep(0.24, 0.32, u_n)
                 * (1.0 - smoothstep(0.68, 0.76, u_n))
                 * safe_v;

    var m_body = 0.0;
    var m_edge = 0.0;
    switch (mode) {
        case 1u: {
            let es = 0.35 + edge_sens * 1.30;
            m_body = clamp(raw_body * es, 0.0, 1.0);
            m_edge = clamp(raw_edge * es * 1.15, 0.0, 1.0);
        }
        case 2u: {
            let dw = 1.0 - smoothstep(0.14, 0.52, l0);
            m_body = clamp(dw * (0.45 + 0.65 * raw_body), 0.0, 1.0);
            m_edge = clamp(raw_edge * (0.35 + 0.75 * dw), 0.0, 1.0);
        }
        case 3u: {
            let hw = smoothstep(0.32, 0.78, l0);
            m_body = clamp(hw * (0.45 + 0.65 * raw_body), 0.0, 1.0);
            m_edge = clamp(raw_edge * (0.35 + 0.75 * hw), 0.0, 1.0);
        }
        case 4u: {
            let ring = smoothstep(0.50, 0.85, ed) * (1.0 - smoothstep(0.85, 1.18, ed));
            m_body = clamp(focus * (0.72 + 0.35 * raw_body), 0.0, 1.0);
            m_edge = clamp(max(raw_edge * focus, ring * 0.85), 0.0, 1.0);
        }
        case 5u: {
            m_body = clamp(0.68 + 0.32 * raw_body, 0.0, 1.0);
            m_edge = clamp(raw_edge * 0.85 + 0.25, 0.0, 1.0);
        }
        default: {
            let gate = clamp(focus * safe_v * 1.15 + mid_gate * edge_sens * 0.78, 0.0, 1.0);
            m_body = clamp(raw_body * gate + focus * safe_v * 0.20 * smoothstep(0.07, 0.34, sal_diff + raw_edge), 0.0, 1.0);
            m_edge = clamp(raw_edge * clamp(focus * safe_v * 1.25 + mid_gate * edge_sens * 0.85, 0.0, 1.0), 0.0, 1.0);
        }
    }
    dst_buf[gid.y * u.u0.x + gid.x] = pack_rgba(vec4<f32>(m_body, m_edge, l0, 1.0));
}

// Pass 4: Full-res Blackwall Gateway composite
@compute @workgroup_size(16, 16)
fn cs_blackwall_composite(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w = i32(u.u0.x);
    let h = i32(u.u0.y);
    if (i32(gid.x) >= w || i32(gid.y) >= h) { return; }

    let idx = gid.y * u.u0.x + gid.x;
    let orig = unpack_rgba(src_buf[idx]);
    let master = u.f0.y;
    if (master <= 1e-4) {
        dst_buf[idx] = src_buf[idx];
        return;
    }

    let step = u.u0.z;
    let blend_mode = u.u0.w;
    let mw = i32(u.u1.x);
    let mh = i32(u.u1.y);
    let seed = u.u1.z;

    let opacity = u.f0.x;
    let prism_disp = u.f0.z;
    let prism_curl = u.f0.w;
    let side_tear = u.f1.x;
    let border_breach = u.f1.y;
    let border_depth = u.f1.z;
    let magenta_surge = u.f1.w;
    let side_pillars = u.f2.x;
    let subj_corrupt = u.f2.y;
    let subj_char = u.f2.z;
    let spires = u.f2.w;
    let plasma_fire = u.f3.x;
    let beam_strike = u.f3.y;
    let block_scale = u.f3.z;
    let tsec = u.f3.w;
    let subj_x = u.f4.x;
    let subj_y = u.f4.y;

    let wf = f32(w);
    let hf = f32(h);
    let xf = f32(gid.x);
    let yf = f32(gid.y);
    let u_n = (xf + 0.5) / wf;
    let v_n = (yf + 0.5) / hf;
    let dx = (u_n - 0.5) * 2.0;
    let dy = (v_n - 0.5) * 2.0;
    let sc = clamp(wf / 1920.0, 0.45, 2.5);
    let bscale = block_scale * sc;

    // A. Kiroshi 17-Tap Smooth Spectral Radial Prism + Curved Side Warp + Tears
    let r_edge = sqrt(dx * dx + (dy * 0.90) * (dy * 0.90));
    let w_prism = pow(smoothstep(0.24, 0.92, r_edge), 1.55);
    let side_w = pow(smoothstep(0.38, 0.96, abs(dx)), 1.45);

    let yq = u32(floor(yf / max(1.6 * sc, 1.0)));
    let tear_trig = bw_hash1(yq, step, seed + 17u);
    let tear_dir = bw_hash1(yq, step + 3u, seed + 29u) * 2.0 - 1.0;

    var tear_px = 0.0;
    var tear_dust = 0.0;
    if (side_tear > 0.01 && side_w > 0.01 && tear_trig > 0.84) {
        let burst = (tear_trig - 0.84) / 0.16;
        tear_px = tear_dir * 28.0 * sc * side_w * side_tear * master * burst;
        if (tear_trig > 0.945) {
            let dh = bw_hash1(u32(floor(xf / max(2.5 * sc, 1.0))), yq, step + seed);
            if (dh > 0.40) {
                tear_dust = (dh - 0.40) * 0.78 * side_w * side_tear * master;
            }
        }
    }

    let barrel_y = prism_curl * master * side_w * side_w * (dy * 18.0 * sc - 14.0 * sc * sin(v_n * 9.0 + tsec * 1.5) * 0.35);

    var col: vec3<f32>;
    if (prism_disp * master > 0.005 && w_prism > 0.002) {
        let span_px = 68.0 * sc * prism_disp * master * w_prism;
        let curl_y = 0.48 * prism_curl + 0.28 * prism_curl * sin(v_n * 11.0 + tsec * 2.5) * side_w;
        let vdir = vec2<f32>(-dx * 0.92, -dy * 0.56 + curl_y);
        let dir = vdir / max(length(vdir), 1e-4);
        var acc = vec3<f32>(0.0);
        var wsum = vec3<f32>(0.0);
        for (var k = 0; k < 17; k = k + 1) {
            let t_lam = f32(k) * (1.0 / 16.0);
            let wt = bw_spectral_bell(t_lam);
            let s_off = (0.46 - t_lam) * span_px;
            let s = bw_sample_src_bi(
                w, h,
                xf + tear_px + dir.x * s_off,
                yf + barrel_y * (t_lam - 0.46) * 0.55 + dir.y * s_off
            );
            acc = acc + s * wt;
            wsum = wsum + wt;
        }
        var pr = acc / max(wsum, vec3<f32>(1e-5));
        let lum_p = luma709(pr);
        let sat_boost = 1.0 + 0.28 * w_prism * min(prism_disp, 1.2);
        col = max(vec3<f32>(lum_p) + (pr - vec3<f32>(lum_p)) * sat_boost, vec3<f32>(0.0));
    } else if (abs(tear_px) > 0.05) {
        col = bw_sample_src_bi(w, h, xf + tear_px, yf);
    } else {
        col = orig.xyz;
    }
    if (tear_dust > 0.001) {
        col = col + vec3<f32>(tear_dust * 0.85, tear_dust * 0.92, tear_dust);
    }

    // Blurred subject mask lookup + pixel-tight foreground silhouette lock
    let mwf = f32(mw);
    let mhf = f32(mh);
    let mx = u_n * mwf - 0.5;
    let my = v_n * mhf - 0.5;
    let sm = bw_sample_aux_bi(mw, mh, mx, my);
    let body_s = sm.x;
    let aura_s = sm.y;
    let bg_luma = sm.z;

    let e_step = max(i32(round(2.0 * sc)), 1);
    let ix = i32(gid.x);
    let iy = i32(gid.y);
    let local_edge = smoothstep(
        0.10, 0.45,
        length(bw_fetch_src(w, h, ix - e_step, iy) - bw_fetch_src(w, h, ix + e_step, iy)) +
        length(bw_fetch_src(w, h, ix, iy - e_step) - bw_fetch_src(w, h, ix, iy + e_step))
    );
    let orig_luma = luma709(orig.xyz);
    let fg_diff = abs(orig_luma - bg_luma) + local_edge * 0.55;
    let crisp_fg = max(smoothstep(0.035, 0.17, fg_diff), smoothstep(0.46, 0.72, body_s));
    let subj_tight = clamp(smoothstep(0.18, 0.58, body_s) * crisp_fg, 0.0, 1.0);

    // B. Subject Neural Char + 2-Scale Crimson/Black Corruption Matrix
    if (subj_tight > 0.02) {
        let char_w = clamp(subj_tight * subj_char * master * 0.72, 0.0, 0.85);
        col = mix(col, col * vec3<f32>(0.24, 0.18, 0.38), char_w);

        if (subj_corrupt > 0.01) {
            let cw = max(9.0 * bscale, 2.0);
            let ch = max(18.0 * bscale, 3.0);
            let col_id = u32(floor(xf / cw));
            let col_yoff = bw_hash1(col_id, 19u, seed) * ch;
            let row_id = u32(floor((yf + col_yoff) / ch));
            let cl = bw_fbm(xf / (44.0 * bscale), yf / (56.0 * bscale), seed + step * 7u);
            let hb = bw_hash1(col_id, row_id, step * 13u + seed);
            let prob = clamp(subj_tight * subj_corrupt * master * (0.26 + 0.74 * cl) * 0.52, 0.0, 0.78);

            if (hb < prob) {
                let bx = xf - floor(xf / cw) * cw;
                let by = (yf + col_yoff) - floor((yf + col_yoff) / ch) * ch;
                let is_rim = bx < (1.2 * sc) || by < (1.2 * sc);
                let sub_x = u32(floor(bx / max(2.0 * bscale, 1.0)));
                let sub_y = u32(floor(yf / max(2.0 * bscale, 1.0)));
                let slit = bw_hash1(col_id * 5u + sub_x, sub_y, step + seed);
                let variant = bw_hash1(col_id + 31u, row_id + 73u, step + seed);

                if (variant < 0.26) {
                    if (is_rim) {
                        col = vec3<f32>(1.0, 0.04, 0.15);
                    } else {
                        col = col * vec3<f32>(0.09, 0.03, 0.08);
                    }
                } else if (slit > 0.22) {
                    let hot = (slit - 0.22) / 0.78;
                    let br = (0.85 + 0.45 * hot) * min(subj_corrupt, 1.3);
                    let bg = 0.02 + 0.09 * hot * hot;
                    let bb = 0.08 + 0.20 * hot;
                    let bk = clamp(0.80 * subj_tight + 0.16, 0.0, 0.94);
                    col.x = max(mix(col.x, br, bk), col.x + br * 0.40);
                    col.y = mix(col.y, bg, bk);
                    col.z = mix(col.z, bb, bk);
                }
            }

            // Fine falling vertical crimson data-rain ticks
            let tw = max(2.8 * bscale, 1.5);
            let th = max(19.0 * bscale, 6.0);
            let tcol = u32(floor(xf / tw));
            let t_drift = tsec * 165.0 * sc + bw_hash1(tcol, 71u, seed) * 240.0;
            let ty_pos = yf - t_drift;
            let trow = bitcast<u32>(i32(floor(ty_pos / th)));
            let ty_frac = (ty_pos - floor(ty_pos / th) * th) / th;
            let ht = bw_hash1(tcol, trow, step * 3u + seed + 53u);
            let rain_prob = clamp(subj_tight * subj_corrupt * master * 0.42, 0.0, 0.76);
            if (ht < rain_prob && ty_frac > 0.16 && ty_frac < 0.78) {
                let tip = smoothstep(0.56, 0.78, ty_frac);
                let amp = (0.72 + 0.65 * tip) * (0.45 + 0.55 * subj_tight);
                col = col + vec3<f32>(1.08, 0.03 + 0.16 * tip, 0.12 + 0.08 * tip) * amp;
            }
        }
    }

    // C. Rising Vertical Crimson Firewall Spires + Horizontal Cross-Cuts
    if (spires > 0.01) {
        var spire_env = smoothstep(0.18, 0.62, body_s);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_sample_aux_bi(mw, mh, mx, clamp(v_n + 26.0 * sc / hf, 0.0, 1.0) * mhf - 0.5).x) * 0.92);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_sample_aux_bi(mw, mh, mx, clamp(v_n + 62.0 * sc / hf, 0.0, 1.0) * mhf - 0.5).x) * 0.80);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_sample_aux_bi(mw, mh, mx, clamp(v_n + 110.0 * sc / hf, 0.0, 1.0) * mhf - 0.5).x) * 0.64);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_sample_aux_bi(mw, mh, mx, clamp(v_n + 170.0 * sc / hf, 0.0, 1.0) * mhf - 0.5).x) * 0.46);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_sample_aux_bi(mw, mh, mx, clamp(v_n + 245.0 * sc / hf, 0.0, 1.0) * mhf - 0.5).x) * 0.28);
        spire_env = max(spire_env, smoothstep(0.18, 0.62, bw_sample_aux_bi(mw, mh, mx, clamp(v_n - 30.0 * sc / hf, 0.0, 1.0) * mhf - 0.5).x) * 0.58);

        if (spire_env > 0.06) {
            let nx1 = u32(floor(xf / max(2.4 * bscale, 1.2)));
            let nx2 = u32(floor(xf / max(1.2 * bscale, 1.0)));
            let c1 = bw_hash1(nx1, step, seed + 101u);
            let c2 = bw_hash1(nx2, step + 5u, seed + 109u);
            let seg = bw_vnoise(xf / (14.0 * bscale), yf / (28.0 * bscale) + tsec * 4.5, seed + 131u);
            let needle1 = smoothstep(0.52, 0.92, spire_env * (0.34 + 0.98 * c1));
            let needle2 = smoothstep(0.64, 0.95, spire_env * (0.24 + 1.06 * c2)) * 0.68;
            let interior_fade = 0.44 + 0.56 * (1.0 - subj_tight);
            let n_amp = (needle1 + needle2) * (0.36 + 0.64 * seg) * interior_fade * spires * master;
            col = col + vec3<f32>(0.96, 0.02, 0.13) * n_amp;
        }
        if (body_s > 0.16) {
            let cy_id = u32(floor(yf / max(1.4 * sc, 1.0)));
            let ch_trig = bw_hash1(cy_id, step, seed + 173u);
            if (ch_trig > 0.984) {
                let x_seg = bw_vnoise(xf / (125.0 * sc), f32(cy_id) * 0.37, seed + 181u);
                let a = smoothstep(0.30, 0.72, x_seg) * smoothstep(0.16, 0.45, body_s) * spires * master;
                col = col + vec3<f32>(1.15, 0.06, 0.20) * a;
            }
        }
    }

    // D. Rim-Locked Molten Plasma Fire + Velocity-Streaked Sparks + Straight Beam
    if (plasma_fire > 0.01) {
        let aura_low = bw_sample_aux_bi(mw, mh, mx, clamp(v_n + 20.0 * sc / hf, 0.0, 1.0) * mhf - 0.5).y;
        let interior_suppress = 1.0 - smoothstep(0.45, 0.78, body_s) * 0.65;
        let rim_base = clamp(aura_s * 2.20 - body_s * 0.56, 0.0, 1.0);
        let rim_up = clamp(max(rim_base, aura_low * 1.65 - body_s * 0.44), 0.0, 1.0);
        let rim = clamp((rim_up + local_edge * body_s * 0.58) * interior_suppress, 0.0, 1.0);
        if (rim > 0.05) {
            let wx = bw_fbm(xf / (52.0 * sc), yf / (52.0 * sc) + tsec * 2.2, seed + 211u) - 0.5;
            let wy = bw_fbm(xf / (52.0 * sc) + 17.3, yf / (52.0 * sc) + tsec * 2.8, seed + 223u) - 0.5;
            let nf = bw_fbm(
                (xf + wx * 38.0 * sc) / (28.0 * sc),
                (yf + wy * 44.0 * sc) / (32.0 * sc) + tsec * 4.6,
                seed + 239u
            );
            let heat = smoothstep(0.22, 0.80, rim * (0.46 + 1.20 * nf)) * plasma_fire * master;
            if (heat > 0.005) {
                let fc = bw_fire_ramp(heat);
                let gain = min(heat * 1.15, 1.25);
                col = col + fc * vec3<f32>(0.96, 0.86, 0.68) * gain;
            }
        }

        let spark_zone = max(smoothstep(0.14, 0.55, aura_s), smoothstep(0.22, 0.65, body_s) * 0.65);
        if (spark_zone > 0.05) {
            let sp_cell = max(30.0 * sc, 12.0);
            let sp_y_adv = yf + tsec * 135.0 * sc;
            let sx_i = bitcast<u32>(i32(floor(xf / sp_cell)));
            let sy_i = bitcast<u32>(i32(floor(sp_y_adv / sp_cell)));
            let sh = bw_hash1(sx_i, sy_i, step + seed + 251u);
            if (sh > 1.0 - 0.24 * spark_zone * min(plasma_fire, 1.2)) {
                let px_c = (f32(i32(sx_i)) + 0.2 + 0.6 * bw_hash1(sx_i, sy_i, seed + 257u)) * sp_cell;
                let py_c = (f32(i32(sy_i)) + 0.2 + 0.6 * bw_hash1(sx_i, sy_i, seed + 263u)) * sp_cell;
                let svec = vec2<f32>((u_n - subj_x) * 1.4, -1.0);
                let sdir = svec / max(length(svec), 1e-4);
                let rp = vec2<f32>(xf - px_c, sp_y_adv - py_c);
                let along = dot(rp, sdir) / (6.8 * sc);
                let perp = (-rp.x * sdir.y + rp.y * sdir.x) / (1.35 * sc);
                let d2 = along * along + perp * perp;
                if (d2 < 2.4) {
                    let sg = exp(-d2 * 1.6) * spark_zone * plasma_fire * master * 1.25;
                    col = col + vec3<f32>(sg * 1.15, sg * 0.44, sg * 0.10);
                }
            }
        }
    }

    if (beam_strike > 0.01) {
        let micro_j = (bw_vnoise(0.5, yf / (90.0 * sc) + tsec * 12.0, seed + 277u) - 0.5) * 0.0018;
        let bx = abs(u_n - (subj_x + micro_j));
        let bs = beam_strike * master;
        let core = exp(-(bx / 0.0075) * (bx / 0.0075)) * bs * 1.75;
        let side_shafts = exp(-(abs(bx - 0.014) / 0.0028) * (abs(bx - 0.014) / 0.0028)) * bs * 0.95;
        let strand_h = bw_hash1(u32(floor(xf / max(2.2 * sc, 1.0))), step, seed + 283u);
        let strands = exp(-bx / 0.028) * smoothstep(0.30, 0.92, strand_h) * bs * 1.15;
        let halo = exp(-bx / 0.14) * bs * 0.65;
        col = col + vec3<f32>(
            core + side_shafts * 1.2 + strands * 1.10 + halo * 1.05,
            core * 0.92 + side_shafts * 0.65 + strands * 0.12 + halo * 0.06,
            core * 0.96 + side_shafts * 0.78 + strands * 0.28 + halo * 0.22
        );
    }

    // E. Perimeter Breach Field (Airy Crimson Micro-Dashes + Segmented Magenta Surges)
    let edge_v = 1.0 - 2.0 * min(v_n, 1.0 - v_n);
    let b_env = pow(smoothstep(1.0 - clamp(border_depth * 1.9, 0.12, 1.0), 1.0, edge_v), 2.05);
    if (border_breach > 0.01 && b_env > 0.005) {
        let vig = b_env * border_breach * master * 0.16;
        col = col + vec3<f32>(0.44, 0.01, 0.06) * vig;

        let scan_row = u32(floor(yf / max(1.6 * sc, 1.0)));
        let scan_row_h = bw_hash1(scan_row, step, seed + 307u);
        if (scan_row_h < b_env * 0.58) {
            let seg_c = bw_hash1(u32(floor(xf / max(110.0 * sc, 8.0))), scan_row, step + seed);
            let seg_m = bw_hash1(u32(floor(xf / max(26.0 * sc, 3.0))), scan_row * 3u, step + seed + 5u);
            let seg_f = bw_hash1(u32(floor(xf / max(2.4 * sc, 1.0))), scan_row * 7u, step + seed + 11u);
            let gate = smoothstep(0.40, 0.80, seg_c * 0.52 + seg_m * 0.48);
            if (gate > 0.08 && seg_f > 0.28) {
                let a = gate * (0.45 + 0.55 * seg_f) * (0.35 + 0.65 * b_env) * border_breach * master;
                let pm = smoothstep(0.78, 0.98, seg_m);
                col = col + vec3<f32>(0.98 + 0.14 * pm, 0.02 + 0.12 * pm, 0.14 + 0.48 * pm) * a;
            }
        }
    }

    if (magenta_surge > 0.01 && edge_v > 0.66) {
        var mag_glow = 0.0;
        var mag_core = 0.0;
        for (var si = 0u; si < 4u; si = si + 1u) {
            let s_on = bw_hash1(si, step, seed + 353u);
            if (s_on > 0.62) { continue; }
            let band_off = 0.018 + 0.095 * bw_hash1(si + 11u, step, seed + 359u);
            let sy_u = select(band_off, 1.0 - band_off, si >= 2u);
            let x_chunk = u32(floor(xf / max(160.0 * sc, 16.0)));
            let y_step = (bw_hash1(x_chunk, si + step * 5u, seed + 389u) - 0.5) * 4.5 * sc;
            let dy_px = abs(yf - (sy_u * hf + y_step));
            let sig = (1.0 + 1.25 * bw_hash1(si + 23u, step, seed + 367u)) * sc;
            if (dy_px < sig * 4.5) {
                let sx_c = 0.18 + 0.64 * bw_hash1(si + 37u, step, seed + 373u);
                let slen = 0.18 + 0.36 * bw_hash1(si + 47u, step, seed + 379u);
                let hx = abs(u_n - sx_c) / slen;
                if (hx < 1.0) {
                    let gh = smoothstep(1.0, 0.14, hx);
                    let seg_drop = smoothstep(0.24, 0.64, bw_vnoise(xf / (58.0 * sc), f32(si) * 5.3, step + seed));
                    let gv_wide = exp(-(dy_px / (sig * 2.0)) * (dy_px / (sig * 2.0)));
                    let gv_core = exp(-(dy_px / (sig * 0.68)) * (dy_px / (sig * 0.68)));
                    mag_glow = mag_glow + gv_wide * gh * seg_drop;
                    mag_core = mag_core + gv_core * gh * seg_drop;
                }
            }
        }
        if (mag_glow > 0.003) {
            let ms = magenta_surge * master;
            col = col + vec3<f32>(
                (mag_glow * 0.92 + mag_core * 1.15) * ms,
                (mag_glow * 0.08 + mag_core * 0.84) * ms,
                (mag_glow * 0.84 + mag_core * 1.14) * ms
            );
        }
    }

    if (side_pillars > 0.01) {
        let sp_env = pow(smoothstep(0.56, 0.99, abs(dx)), 1.65);
        if (sp_env > 0.01) {
            let px_col = u32(floor(xf / max(2.2 * bscale, 1.0)));
            let ph = bw_hash1(px_col, step, seed + 401u);
            let py_cell = u32(floor(yf / max(2.6 * bscale, 1.0)));
            let p_erode = bw_hash1(px_col * 3u, py_cell, step + seed + 409u);
            if (ph < sp_env * 0.68 && p_erode > 0.34) {
                let pa = sp_env * (0.45 + 0.55 * p_erode) * side_pillars * master;
                col = col + vec3<f32>(0.96, 0.02, 0.18) * pa;
            }
        }
    }

    let out_c = vec4<f32>(
        bw_hdr_shoulder(col.x),
        bw_hdr_shoulder(col.y),
        bw_hdr_shoulder(col.z),
        orig.w
    );
    dst_buf[idx] = pack_rgba(apply_layer_blend(orig, out_c, opacity, blend_mode));
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn make_scene(w: u32, h: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let u = x as f32 / w as f32;
                let v = y as f32 / h as f32;
                let is_person = (u - 0.5).abs() < 0.12 && v > 0.28 && v < 0.84;
                let is_stripe = u < 0.18 && ((y / 8) % 2 == 0);
                if is_person {
                    buf[i] = 42;
                    buf[i + 1] = 46;
                    buf[i + 2] = 64;
                } else if is_stripe {
                    buf[i] = 225;
                    buf[i + 1] = 230;
                    buf[i + 2] = 240;
                } else {
                    buf[i] = 115;
                    buf[i + 1] = 104;
                    buf[i + 2] = 92;
                }
                buf[i + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn blackwall_zero_intensity_is_exact_identity() {
        let w = 128;
        let h = 96;
        let src = make_scene(w, h);
        let mut nums = HashMap::new();
        nums.insert("intensity".into(), 0.0);
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        let out = fx_blackwall_v2(&src, w, h, &nums, &HashMap::new(), &ctx);
        assert_eq!(out, src, "intensity=0 must return exact source buffer");
    }

    #[test]
    fn blackwall_modifies_subject_sides_and_advances_temporally() {
        let w = 160;
        let h = 120;
        let src = make_scene(w, h);
        let nums = HashMap::new();
        let strs = HashMap::new();
        let out0 = fx_blackwall_v2(&src, w, h, &nums, &strs, &RenderContext::for_frame(0, 30.0, w, h));
        let out2 = fx_blackwall_v2(&src, w, h, &nums, &strs, &RenderContext::for_frame(2, 30.0, w, h));
        assert_ne!(out0, src, "Default Blackwall must visibly transform image");
        assert_ne!(out0, out2, "hold_frames=2 must advance corruption pattern at frame 2");

        let mut locked = HashMap::new();
        locked.insert("lock_seed".into(), 1.0);
        let l0 = fx_blackwall_v2(&src, w, h, &locked, &strs, &RenderContext::for_frame(0, 30.0, w, h));
        let l5 = fx_blackwall_v2(&src, w, h, &locked, &strs, &RenderContext::for_frame(5, 30.0, w, h));
        assert_eq!(l0, l5, "lock_seed=true must freeze pattern identically");

        let mut beam = HashMap::new();
        beam.insert("beam_strike".into(), 1.0);
        let ob = fx_blackwall_v2(&src, w, h, &beam, &strs, &RenderContext::for_frame(0, 30.0, w, h));
        let mid_i = ((h / 2) * w + (w / 2)) as usize * 4;
        assert!(ob[mid_i] > out0[mid_i] || ob[mid_i] >= 245, "beam_strike must illuminate center column");
    }
}
