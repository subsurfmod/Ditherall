// SPDX-License-Identifier: GPL-3.0-or-later
//! Directional fragmentation, generalized region transforms, and stateless macroblock damage
//! (`G-005`, §§5, 6.1, `GLT-011`, `GLT-012`, `GLT-013`, `GLT-015`, `GLT-017`, `GLT-019`).

use std::collections::HashMap;

use rayon::prelude::*;

use super::{
    build_region_map, hash32, luma709, mix_hash, parse_edge, parse_filter, parse_hex_srgb_linear,
    sample_palette_linear, sample_rgba_f32, scale_ref_px, signed_f32, unit_f32, EdgePolicy,
    GlitchFrame, GlitchModuleInstance, RegionInfo, RegionLayoutKind, RegionLayoutParams,
    RegionMap, SampleFilter, INVALID_REGION_ID,
};
use crate::dsp::{dct2_basis, dct2_block_forward, dct2_block_inverse};
use crate::signal::ScalarField;

// ============================================================================
// Shared Helpers
// ============================================================================

#[inline]
fn to_out_px(module: &GlitchModuleInstance, v: f32, out_h: u32, ref_h: u32) -> f32 {
    match module.str_param("size_units", "reference_px") {
        "absolute_px" | "px" | "output_px" => v,
        "normalized" | "uv" => v * out_h.max(1) as f32,
        _ => scale_ref_px(v, out_h, ref_h),
    }
}

#[inline]
fn lerp_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

#[inline]
fn is_rectangular_layout(kind: RegionLayoutKind) -> bool {
    matches!(
        kind,
        RegionLayoutKind::Horizontal
            | RegionLayoutKind::Vertical
            | RegionLayoutKind::CrossGrid
            | RegionLayoutKind::RectGrid
            | RegionLayoutKind::Hierarchical
            | RegionLayoutKind::AdaptiveQuadtree
    )
}

/// Deterministic weighted index selection using integer thresholds (§3.4).
/// Returns `None` if all weights are `<= 0`.
fn select_weighted_index(weights: &[f32], h_seed: u32) -> Option<usize> {
    let mut sum_f = 0.0f64;
    for &w in weights {
        if w.is_finite() && w > 0.0 {
            sum_f += w as f64;
        }
    }
    if sum_f <= 1e-9 {
        return None;
    }
    const SCALE: f64 = 1_000_000.0;
    let mut ints = [0u32; 16];
    let n = weights.len().min(ints.len());
    let mut total_u = 0u64;
    for i in 0..n {
        let w = if weights[i].is_finite() && weights[i] > 0.0 {
            weights[i] as f64
        } else {
            0.0
        };
        let q = ((w / sum_f) * SCALE).round().max(0.0) as u32;
        ints[i] = q;
        total_u += q as u64;
    }
    if total_u == 0 {
        for i in 0..n {
            if weights[i].is_finite() && weights[i] > 0.0 {
                return Some(i);
            }
        }
        return None;
    }
    let pick = (hash32(h_seed) as u64) % total_u;
    let mut acc = 0u64;
    for i in 0..n {
        acc += ints[i] as u64;
        if pick < acc && ints[i] > 0 {
            return Some(i);
        }
    }
    for i in (0..n).rev() {
        if ints[i] > 0 {
            return Some(i);
        }
    }
    None
}

/// Decode module palette into linear RGB swatches with a safe fallback.
fn decode_palette_linear(module: &GlitchModuleInstance) -> Vec<[f32; 3]> {
    if module.palette_srgb.is_empty() {
        vec![
            [0.018, 0.723, 0.831], // cyan
            [0.750, 0.045, 0.680], // magenta
            [0.880, 0.420, 0.040], // amber
        ]
    } else {
        module
            .palette_srgb
            .iter()
            .map(|h| parse_hex_srgb_linear(h))
            .collect()
    }
}

/// Procedural gap/erase fill color for a pixel under explicit `fill_mode`.
#[inline]
fn eval_gap_fill(
    fill_mode: &str,
    src_px: [f32; 4],
    x: u32,
    y: u32,
    seed: u32,
    epoch: u32,
    palette: &[[f32; 3]],
) -> [f32; 4] {
    match fill_mode {
        "black" => [0.0, 0.0, 0.0, 1.0],
        "transparent" => [0.0, 0.0, 0.0, 0.0],
        "constant" | "color" => {
            let c = palette.first().copied().unwrap_or([0.05, 0.08, 0.14]);
            [c[0].max(0.0), c[1].max(0.0), c[2].max(0.0), 1.0]
        }
        "generated" | "generated_field" | "field" => {
            let row_h = unit_f32(mix_hash(&[seed, epoch, y / 2, 0x4649_4C4C]));
            let px_h = unit_f32(mix_hash(&[seed, epoch, x / 2, y / 2, 0x4745_4E46]));
            let t = (row_h * 0.6 + px_h * 0.4).clamp(0.0, 1.0);
            let c = sample_palette_linear(palette, t);
            let gain = 0.25 + 0.55 * row_h;
            [c[0] * gain, c[1] * gain, c[2] * gain, 1.0]
        }
        _ => src_px, // "source"
    }
}

/// Invert premultiplied linear RGBA in `[0, 1]` domain while preserving alpha and HDR policy.
#[inline]
fn invert_premul_linear(px: [f32; 4], strength: f32) -> [f32; 4] {
    let a = px[3].clamp(0.0, 1.0);
    if a <= 1e-5 || strength <= 0.0 {
        return px;
    }
    let inv_a = 1.0 / a;
    let s = strength.clamp(0.0, 1.0);
    let mut out = [0.0f32; 4];
    for ch in 0..3 {
        let v = (px[ch] * inv_a).max(0.0);
        let inv_v = if v <= 1.0 { 1.0 - v } else { 0.0 };
        out[ch] = (v + (inv_v - v) * s) * a;
    }
    out[3] = a;
    out
}

/// Deterministic channel permutation swap in premultiplied linear RGBA.
#[inline]
fn swap_channels_premul(px: [f32; 4], perm_idx: u32, strength: f32) -> [f32; 4] {
    let perms: [[usize; 3]; 5] = [
        [1, 2, 0],
        [2, 0, 1],
        [0, 2, 1],
        [2, 1, 0],
        [1, 0, 2],
    ];
    let p = perms[(perm_idx as usize) % perms.len()];
    let s = strength.clamp(0.0, 1.0);
    [
        px[0] + (px[p[0]] - px[0]) * s,
        px[1] + (px[p[1]] - px[1]) * s,
        px[2] + (px[p[2]] - px[2]) * s,
        px[3],
    ]
}

/// Tint premultiplied linear RGBA without contaminating zero-alpha pixels.
#[inline]
fn tint_premul_linear(px: [f32; 4], tint_rgb: [f32; 3], strength: f32) -> [f32; 4] {
    let a = px[3].clamp(0.0, 1.0);
    if a <= 1e-5 || strength <= 0.0 {
        return px;
    }
    let inv_a = 1.0 / a;
    let sr = (px[0] * inv_a).max(0.0);
    let sg = (px[1] * inv_a).max(0.0);
    let sb = (px[2] * inv_a).max(0.0);
    let lum = luma709([sr, sg, sb]);
    let s = (strength * 0.75).clamp(0.0, 1.0);
    let tr = lum * tint_rgb[0] * 1.45 + tint_rgb[0] * 0.12;
    let tg = lum * tint_rgb[1] * 1.45 + tint_rgb[1] * 0.12;
    let tb = lum * tint_rgb[2] * 1.45 + tint_rgb[2] * 0.12;
    [
        (sr + (tr - sr) * s) * a,
        (sg + (tg - sg) * s) * a,
        (sb + (tb - sb) * s) * a,
        a,
    ]
}

// ============================================================================
// 1. Directional Fragmentation (`apply_fragment`, §5)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FragOp {
    None,
    Invert,
    Tint,
    Swap,
    Pixelate,
    Erase,
}

/// Exact 2x2 forward & inverse affine matrix for `R(angle) * Shear(kx, ky) * Scale(sx, sy)`.
#[derive(Clone, Copy, Debug)]
struct FragTransform {
    /// Forward 2x2 row-major `[m00, m01, m10, m11]`
    fwd: [f32; 4],
    /// Inverse 2x2 row-major `[i00, i01, i10, i11]`
    inv: [f32; 4],
    pivot: [f32; 2],
    delta: [f32; 2],
    is_identity: bool,
}

impl FragTransform {
    fn build(
        pivot: [f32; 2],
        delta: [f32; 2],
        angle_deg: f32,
        scale_x: f32,
        scale_y: f32,
        shear_x: f32,
        shear_y: f32,
        flip_x: bool,
        flip_y: bool,
    ) -> Self {
        let sx = scale_x.clamp(0.125, 8.0) * if flip_x { -1.0 } else { 1.0 };
        let sy = scale_y.clamp(0.125, 8.0) * if flip_y { -1.0 } else { 1.0 };
        let kx = shear_x.clamp(-4.0, 4.0);
        let ky = shear_y.clamp(-4.0, 4.0);
        let rad = angle_deg.to_radians();
        let (sin_a, cos_a) = rad.sin_cos();

        // Shear(kx, ky) * Scale(sx, sy) = [ sx, kx*sy ; ky*sx, sy ]
        // M = R(rad) * Shear * Scale
        let m00 = cos_a * sx - sin_a * (ky * sx);
        let m01 = cos_a * (kx * sy) - sin_a * sy;
        let m10 = sin_a * sx + cos_a * (ky * sx);
        let m11 = sin_a * (kx * sy) + cos_a * sy;

        let det = m00 * m11 - m01 * m10;
        let (fwd, inv) = if !det.is_finite() || det.abs() < 1e-4 {
            // Reject singular matrix -> safe identity fallback (§5.3)
            ([1.0, 0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0])
        } else {
            let inv_det = 1.0 / det;
            (
                [m00, m01, m10, m11],
                [
                    m11 * inv_det,
                    -m01 * inv_det,
                    -m10 * inv_det,
                    m00 * inv_det,
                ],
            )
        };

        let is_identity = delta[0].abs() < 1e-6
            && delta[1].abs() < 1e-6
            && (fwd[0] - 1.0).abs() < 1e-6
            && fwd[1].abs() < 1e-6
            && fwd[2].abs() < 1e-6
            && (fwd[3] - 1.0).abs() < 1e-6;

        Self {
            fwd,
            inv,
            pivot,
            delta,
            is_identity,
        }
    }

    #[inline]
    fn forward_point(&self, q: [f32; 2]) -> [f32; 2] {
        let rx = q[0] - self.pivot[0];
        let ry = q[1] - self.pivot[1];
        [
            self.pivot[0] + self.fwd[0] * rx + self.fwd[1] * ry + self.delta[0],
            self.pivot[1] + self.fwd[2] * rx + self.fwd[3] * ry + self.delta[1],
        ]
    }

    /// `q = pivot + inverse(R * Shear * Scale) * (p - pivot - delta)` (§5.3)
    #[inline]
    fn inverse_point(&self, p: [f32; 2]) -> [f32; 2] {
        let rx = p[0] - self.pivot[0] - self.delta[0];
        let ry = p[1] - self.pivot[1] - self.delta[1];
        [
            self.pivot[0] + self.inv[0] * rx + self.inv[1] * ry,
            self.pivot[1] + self.inv[2] * rx + self.inv[3] * ry,
        ]
    }
}

#[derive(Clone, Debug)]
struct RegionBounds {
    min_x: u32,
    max_x: u32,
    min_y: u32,
    max_y: u32,
    pivot: [f32; 2],
    has_pixels: bool,
}

fn compute_region_bounds(region_map: &RegionMap, rect_layout: bool) -> Vec<RegionBounds> {
    let w = region_map.width;
    let h = region_map.height;
    let n_reg = region_map.regions.len();
    if rect_layout {
        return region_map
            .regions
            .iter()
            .map(|r| {
                if r.w == 0 || r.h == 0 || r.area_px == 0 {
                    RegionBounds {
                        min_x: 0,
                        max_x: 0,
                        min_y: 0,
                        max_y: 0,
                        pivot: [0.0, 0.0],
                        has_pixels: false,
                    }
                } else {
                    let max_x = (r.x0 + r.w - 1).min(w.saturating_sub(1));
                    let max_y = (r.y0 + r.h - 1).min(h.saturating_sub(1));
                    RegionBounds {
                        min_x: r.x0,
                        max_x,
                        min_y: r.y0,
                        max_y,
                        pivot: [
                            r.x0 as f32 + (r.w as f32 - 1.0) * 0.5,
                            r.y0 as f32 + (r.h as f32 - 1.0) * 0.5,
                        ],
                        has_pixels: true,
                    }
                }
            })
            .collect();
    }

    let mut bounds: Vec<RegionBounds> = (0..n_reg)
        .map(|_| RegionBounds {
            min_x: u32::MAX,
            max_x: 0,
            min_y: u32::MAX,
            max_y: 0,
            pivot: [0.0, 0.0],
            has_pixels: false,
        })
        .collect();
    let mut sum_x = vec![0.0f64; n_reg];
    let mut sum_y = vec![0.0f64; n_reg];
    let mut count = vec![0u64; n_reg];

    for y in 0..h {
        let row = (y * w) as usize;
        for x in 0..w {
            let rid = region_map.ids[row + x as usize];
            if rid != INVALID_REGION_ID && (rid as usize) < n_reg {
                let idx = rid as usize;
                let b = &mut bounds[idx];
                if x < b.min_x {
                    b.min_x = x;
                }
                if x > b.max_x {
                    b.max_x = x;
                }
                if y < b.min_y {
                    b.min_y = y;
                }
                if y > b.max_y {
                    b.max_y = y;
                }
                b.has_pixels = true;
                sum_x[idx] += x as f64;
                sum_y[idx] += y as f64;
                count[idx] += 1;
            }
        }
    }

    for i in 0..n_reg {
        if count[i] > 0 {
            bounds[i].pivot = [
                (sum_x[i] / count[i] as f64) as f32,
                (sum_y[i] / count[i] as f64) as f32,
            ];
        } else {
            bounds[i].min_x = 0;
            bounds[i].min_y = 0;
        }
    }
    bounds
}

#[derive(Clone, Debug)]
struct RegionFragSpec {
    rid: u32,
    tf: FragTransform,
    op: FragOp,
    tint_rgb: [f32; 3],
    swap_perm: u32,
    is_dup: bool,
    dup_offset: [f32; 2],
    priority: u32,
}

#[inline]
fn apply_frag_op_color(
    px: [f32; 4],
    op: FragOp,
    sev: f32,
    tint_rgb: [f32; 3],
    swap_perm: u32,
    fill_mode: &str,
    x: u32,
    y: u32,
    mod_seed: u32,
    epoch: u32,
    palette: &[[f32; 3]],
) -> [f32; 4] {
    match op {
        FragOp::None | FragOp::Pixelate => px,
        FragOp::Invert => invert_premul_linear(px, sev),
        FragOp::Tint => tint_premul_linear(px, tint_rgb, sev),
        FragOp::Swap => swap_channels_premul(px, swap_perm, sev),
        FragOp::Erase => {
            let erase_mode = if fill_mode == "source" {
                "black"
            } else {
                fill_mode
            };
            let target = eval_gap_fill(erase_mode, px, x, y, mod_seed, epoch, palette);
            lerp_rgba(px, target, sev)
        }
    }
}

/// Apply Directional Fragmentation & Generalized Region Transforms (`G-005`, §5).
pub fn apply_fragment(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    ref_h: u32,
    ext_mask: Option<&ScalarField>,
) {
    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let coverage = module.param("coverage", 0.20).clamp(0.0, 1.0);
    let sev = module.param("severity", 0.35).clamp(0.0, 1.0);
    if amount <= 0.0 || coverage <= 0.0 || sev <= 0.0 {
        return;
    }

    let layout_kind = RegionLayoutKind::from_str(module.str_param("layout", "horizontal"));
    let rect_layout = is_rectangular_layout(layout_kind);
    let min_t = module.param("min_thickness", 3.0).round().clamp(1.0, 512.0) as u32;
    let max_t = module
        .param("max_thickness", 22.0)
        .round()
        .clamp(min_t as f32, 512.0) as u32;

    let layout_params = RegionLayoutParams {
        kind: layout_kind,
        count: module.param("count", 20.0).round().clamp(1.0, 512.0) as u32,
        min_thickness: min_t,
        max_thickness: max_t,
        block_w: module.param("block_w", 32.0).round().clamp(1.0, 512.0) as u32,
        block_h: module.param("block_h", 16.0).round().clamp(1.0, 512.0) as u32,
        angle_deg: module.param("angle_deg", 0.0).clamp(-180.0, 180.0),
        center_x: module.param("center_x", 0.5).clamp(0.0, 1.0),
        center_y: module.param("center_y", 0.5).clamp(0.0, 1.0),
        coverage,
        clustering: module.param("clustering", 0.35).clamp(0.0, 1.0),
        exact_area_budget: module.param("exact_area_budget", 0.0) >= 0.5,
        seed: mod_seed,
        epoch,
        ref_height: ref_h.max(1),
    };

    let luma_opt = if matches!(
        layout_kind,
        RegionLayoutKind::AdaptiveQuadtree | RegionLayoutKind::LumaEdge
    ) {
        Some(frame.compute_luma_plane())
    } else {
        None
    };

    let region_map = build_region_map(w, h, &layout_params, luma_opt.as_deref(), ext_mask);
    if region_map.regions.is_empty() {
        return;
    }

    let dx_px = to_out_px(module, module.param("dx", 24.0).clamp(-2048.0, 2048.0), h, ref_h);
    let dy_px = to_out_px(module, module.param("dy", 2.0).clamp(-2048.0, 2048.0), h, ref_h);
    let variation = module.param("variation", 0.70).clamp(0.0, 1.0);
    let rot_deg = module.param("rotation_deg", 0.0).clamp(-180.0, 180.0);
    let scale_x_base = module.param("scale_x", 1.0).clamp(0.125, 8.0);
    let scale_y_base = module.param("scale_y", 1.0).clamp(0.125, 8.0);
    let shear_x_base = module.param("shear_x", 0.0).clamp(-4.0, 4.0);
    let shear_y_base = module.param("shear_y", 0.0).clamp(-4.0, 4.0);
    let flip_prob = module.param("flip_prob", 0.0).clamp(0.0, 1.0);
    let dup_prob = module.param("dup_prob", 0.0).clamp(0.0, 1.0);
    let feather_px = to_out_px(module, module.param("feather", 0.0).clamp(0.0, 64.0), h, ref_h);

    let op_weights = [
        module.param("op_invert_w", 0.0).max(0.0),
        module.param("op_tint_w", 0.0).max(0.0),
        module.param("op_swap_w", 0.0).max(0.0),
        module.param("op_pixelate_w", 0.0).max(0.0),
        module.param("op_erase_w", 0.0).max(0.0),
    ];
    let any_op_enabled = op_weights.iter().any(|&v| v > 1e-6);

    let transform_mode = module.str_param("transform_mode", "sample_displacement");
    let fill_mode = module.str_param("fill_mode", "source");
    let filter = parse_filter(module.str_param("sampling", "nearest"));
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));
    let palette = decode_palette_linear(module);

    // Exact identity short-circuit when every transform and op is neutral
    let all_transforms_neutral = dx_px.abs() < 1e-6
        && dy_px.abs() < 1e-6
        && rot_deg.abs() < 1e-6
        && (scale_x_base - 1.0).abs() < 1e-6
        && (scale_y_base - 1.0).abs() < 1e-6
        && shear_x_base.abs() < 1e-6
        && shear_y_base.abs() < 1e-6
        && flip_prob <= 0.0
        && dup_prob <= 0.0;
    if all_transforms_neutral && !any_op_enabled && (transform_mode != "move_fragment" || fill_mode == "source") {
        return;
    }

    let bounds = compute_region_bounds(&region_map, rect_layout);
    let sev_var = 0.40 + 0.60 * sev;
    let pix_cell = to_out_px(module, 2.0 + sev * 14.0, h, ref_h).max(2.0);

    // Build per-region deterministic transform & op metadata using independent hash purposes (§5.3)
    let mut specs: Vec<Option<RegionFragSpec>> = vec![None; region_map.regions.len()];
    for r in &region_map.regions {
        if !r.selected || r.area_px == 0 {
            continue;
        }
        let rid = r.id;
        let b = &bounds[rid as usize];
        if !b.has_pixels {
            continue;
        }

        // Purpose 1: displacement magnitude/sign
        let var_dx = (1.0 - variation) + variation * signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x4458_0001])) * sev_var;
        let var_dy = (1.0 - variation) + variation * signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x4459_0002])) * sev_var;
        let r_dx = dx_px * var_dx;
        let r_dy = dy_px * var_dy;

        // Purpose 2: rotation, scale, shear, flip
        let var_rot = (1.0 - variation) + variation * signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x524F_5403])) * sev_var;
        let r_rot = rot_deg * var_rot;

        let var_sx = (1.0 - variation)
            + variation * (0.5 + 0.5 * signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x5343_5804]))) * sev_var;
        let var_sy = (1.0 - variation)
            + variation * (0.5 + 0.5 * signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x5343_5905]))) * sev_var;
        let r_sx = (1.0 + (scale_x_base - 1.0) * var_sx).clamp(0.125, 8.0);
        let r_sy = (1.0 + (scale_y_base - 1.0) * var_sy).clamp(0.125, 8.0);

        let var_kx = (1.0 - variation) + variation * signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x5348_5806])) * sev_var;
        let var_ky = (1.0 - variation) + variation * signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x5348_5907])) * sev_var;
        let r_kx = shear_x_base * var_kx;
        let r_ky = shear_y_base * var_ky;

        let flip_u = unit_f32(mix_hash(&[mod_seed, epoch, rid, 0x464C_4950]));
        let (flip_x, flip_y) = if flip_prob > 0.0 && flip_u < flip_prob {
            let axis_bits = hash32(mix_hash(&[mod_seed, epoch, rid, 0x464C_4158])) & 3;
            match axis_bits {
                0 | 1 => (true, false),
                2 => (false, true),
                _ => (true, true),
            }
        } else {
            (false, false)
        };

        // Purpose 3: duplication
        let is_dup = dup_prob > 0.0
            && unit_f32(mix_hash(&[mod_seed, epoch, rid, 0x4455_5008])) < dup_prob;
        let dup_base_x = if dx_px.abs() > 1.0 {
            dx_px.abs()
        } else {
            to_out_px(module, 20.0, h, ref_h).max(4.0)
        };
        let dup_base_y = if dy_px.abs() > 1.0 {
            dy_px.abs()
        } else {
            to_out_px(module, 6.0, h, ref_h).max(1.0)
        };
        let dup_offset = [
            signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x4455_5058])) * dup_base_x,
            signed_f32(mix_hash(&[mod_seed, epoch, rid, 0x4455_5059])) * dup_base_y,
        ];

        // Purpose 4: damage operation
        let op = if any_op_enabled {
            match select_weighted_index(&op_weights, mix_hash(&[mod_seed, epoch, rid, 0x4F50_5345])) {
                Some(0) => FragOp::Invert,
                Some(1) => FragOp::Tint,
                Some(2) => FragOp::Swap,
                Some(3) => FragOp::Pixelate,
                Some(4) => FragOp::Erase,
                _ => FragOp::None,
            }
        } else {
            FragOp::None
        };

        let tint_t = unit_f32(mix_hash(&[mod_seed, epoch, rid, 0x5449_4E54]));
        let tint_rgb = sample_palette_linear(&palette, tint_t);
        let swap_perm = hash32(mix_hash(&[mod_seed, epoch, rid, 0x5357_4150]));
        let priority = hash32(mix_hash(&[mod_seed, epoch, rid, 0x5A4F_5244]));

        let tf = FragTransform::build(
            b.pivot,
            [r_dx, r_dy],
            r_rot,
            r_sx,
            r_sy,
            r_kx,
            r_ky,
            flip_x,
            flip_y,
        );

        specs[rid as usize] = Some(RegionFragSpec {
            rid,
            tf,
            op,
            tint_rgb,
            swap_perm,
            is_dup,
            dup_offset,
            priority,
        });
    }

    // Sanitize premultiplied source pixels in parallel so zero-alpha sentinel RGB never leaks through
    // unmodified regions, feathered blends, or bilinear gathers (`GLT-027`).
    let src: Vec<[f32; 4]> = frame
        .rgba
        .par_iter()
        .map(|&p| {
            let a = if p[3].is_finite() { p[3].clamp(0.0, 1.0) } else { 0.0 };
            if a <= 1e-5 {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                [
                    if p[0].is_finite() { p[0] } else { 0.0 },
                    if p[1].is_finite() { p[1] } else { 0.0 },
                    if p[2].is_finite() { p[2] } else { 0.0 },
                    a,
                ]
            }
        })
        .collect();

    if transform_mode == "move_fragment" {
        // ---- Move Fragment mode (ordered compositing, explicit gap fill, zero write races, `GLT-013`) ----
        let mut out = src.clone();

        // Pass 1: apply gap fill to lifted selected source regions in parallel
        if fill_mode != "source" {
            let wu = w as usize;
            out.par_chunks_exact_mut(wu)
                .zip(frame.damage_mask.par_chunks_exact_mut(wu))
                .enumerate()
                .for_each(|(y_u, (out_row, dmg_row))| {
                    let y = y_u as u32;
                    let row = y_u * wu;
                    for x in 0..w {
                        let xu = x as usize;
                        let idx = row + xu;
                        let rid = region_map.ids[idx];
                        if rid == INVALID_REGION_ID || specs[rid as usize].is_none() {
                            continue;
                        }
                        let fw = region_map.feather_weight(x, y, feather_px);
                        let w_eff = (amount * fw).clamp(0.0, 1.0);
                        if w_eff <= 0.0 {
                            continue;
                        }
                        let gap = eval_gap_fill(fill_mode, src[idx], x, y, mod_seed, epoch, &palette);
                        out_row[xu] = lerp_rgba(src[idx], gap, w_eff);
                        dmg_row[xu] = dmg_row[xu].max(w_eff);
                    }
                });
        }

        // Pass 2: assemble deterministic z-ordered draw list (including duplicate copies)
        struct DrawItem<'a> {
            spec: &'a RegionFragSpec,
            bounds: &'a RegionBounds,
            tf: FragTransform,
            priority: u32,
            copy_idx: u32,
        }
        let mut draw_list: Vec<DrawItem<'_>> = Vec::new();
        for spec_opt in &specs {
            let Some(spec) = spec_opt.as_ref() else {
                continue;
            };
            let b = &bounds[spec.rid as usize];
            draw_list.push(DrawItem {
                spec,
                bounds: b,
                tf: spec.tf,
                priority: spec.priority,
                copy_idx: 0,
            });
            if spec.is_dup {
                let mut dup_tf = spec.tf;
                dup_tf.delta = [
                    spec.tf.delta[0] + spec.dup_offset[0],
                    spec.tf.delta[1] + spec.dup_offset[1],
                ];
                dup_tf.is_identity = false;
                let prio2 = hash32(mix_hash(&[mod_seed, epoch, spec.rid, 1, 0x5A4F_5244]));
                draw_list.push(DrawItem {
                    spec,
                    bounds: b,
                    tf: dup_tf,
                    priority: prio2,
                    copy_idx: 1,
                });
            }
        }
        draw_list.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.spec.rid.cmp(&b.spec.rid))
                .then_with(|| a.copy_idx.cmp(&b.copy_idx))
        });

        // Pass 3: deterministic painter's-order inverse-gather into destination rects
        let wf = w as f32;
        let hf = h as f32;
        for item in &draw_list {
            let b = item.bounds;
            let corners = [
                [b.min_x as f32 - 0.5, b.min_y as f32 - 0.5],
                [b.max_x as f32 + 0.5, b.min_y as f32 - 0.5],
                [b.min_x as f32 - 0.5, b.max_y as f32 + 0.5],
                [b.max_x as f32 + 0.5, b.max_y as f32 + 0.5],
            ];
            let mut min_dx = f32::INFINITY;
            let mut max_dx = f32::NEG_INFINITY;
            let mut min_dy = f32::INFINITY;
            let mut max_dy = f32::NEG_INFINITY;
            for c in corners {
                let fc = item.tf.forward_point(c);
                min_dx = min_dx.min(fc[0]);
                max_dx = max_dx.max(fc[0]);
                min_dy = min_dy.min(fc[1]);
                max_dy = max_dy.max(fc[1]);
            }
            if max_dx < 0.0 || min_dx >= wf || max_dy < 0.0 || min_dy >= hf {
                continue;
            }
            let x0 = (min_dx.floor() as i32).clamp(0, w as i32 - 1) as u32;
            let x1 = (max_dx.ceil() as i32).clamp(0, w as i32 - 1) as u32;
            let y0 = (min_dy.floor() as i32).clamp(0, h as i32 - 1) as u32;
            let y1 = (max_dy.ceil() as i32).clamp(0, h as i32 - 1) as u32;

            let sx0_f = b.min_x as f32 - 0.5;
            let sx1_f = b.max_x as f32 + 0.5;
            let sy0_f = b.min_y as f32 - 0.5;
            let sy1_f = b.max_y as f32 + 0.5;

            for y in y0..=y1 {
                let row = (y * w) as usize;
                let py = y as f32;
                for x in x0..=x1 {
                    let px = x as f32;
                    let q = item.tf.inverse_point([px, py]);
                    let fw = if rect_layout {
                        if q[0] < sx0_f || q[0] > sx1_f || q[1] < sy0_f || q[1] > sy1_f {
                            continue;
                        }
                        if feather_px <= 0.001 {
                            1.0
                        } else {
                            let d = (q[0] - sx0_f)
                                .min(sx1_f - q[0])
                                .min(q[1] - sy0_f)
                                .min(sy1_f - q[1]);
                            let t = (d / feather_px).clamp(0.0, 1.0);
                            t * t * (3.0 - 2.0 * t)
                        }
                    } else {
                        let qx = (q[0] + 0.5).floor() as i32;
                        let qy = (q[1] + 0.5).floor() as i32;
                        if qx < 0 || qx >= w as i32 || qy < 0 || qy >= h as i32 {
                            continue;
                        }
                        let qidx = (qy as u32 * w + qx as u32) as usize;
                        if region_map.ids[qidx] != item.spec.rid {
                            continue;
                        }
                        region_map.feather_weight(qx as u32, qy as u32, feather_px)
                    };

                    let w_eff = (amount * fw).clamp(0.0, 1.0);
                    if w_eff <= 0.0 {
                        continue;
                    }

                    let q_sample = if item.spec.op == FragOp::Pixelate {
                        let ox = b.min_x as f32;
                        let oy = b.min_y as f32;
                        [
                            ox + ((q[0] - ox) / pix_cell).floor() * pix_cell + pix_cell * 0.5,
                            oy + ((q[1] - oy) / pix_cell).floor() * pix_cell + pix_cell * 0.5,
                        ]
                    } else {
                        q
                    };

                    let mut sampled = sample_rgba_f32(&src, w, h, q_sample[0], q_sample[1], filter, edge);
                    sampled = apply_frag_op_color(
                        sampled,
                        item.spec.op,
                        sev,
                        item.spec.tint_rgb,
                        item.spec.swap_perm,
                        fill_mode,
                        x,
                        y,
                        mod_seed,
                        epoch,
                        &palette,
                    );

                    let idx = row + x as usize;
                    out[idx] = lerp_rgba(out[idx], sampled, w_eff);
                    frame.region_ids[idx] = item.spec.rid;
                    frame.damage_mask[idx] = frame.damage_mask[idx].max(w_eff).clamp(0.0, 1.0);
                    frame.displacement[idx] = [px - q[0], py - q[1]];
                }
            }
        }

        frame.rgba = out;
    } else {
        // ---- Sample Displacement mode (default, §5.3, `GLT-011`, `GLT-012`) ----
        let mut out = vec![[0.0f32; 4]; src.len()];
        let wu = w as usize;
        let ids_slice = &region_map.ids;

        out.par_chunks_exact_mut(wu)
            .zip(frame.region_ids.par_chunks_exact_mut(wu))
            .zip(frame.damage_mask.par_chunks_exact_mut(wu))
            .zip(frame.displacement.par_chunks_exact_mut(wu))
            .enumerate()
            .for_each(|(y_u, (((out_row, rid_row), dmg_row), disp_row))| {
                let y = y_u as u32;
                let row = y_u * wu;
                let py = y as f32;
                out_row.copy_from_slice(&src[row..row + wu]);
                for x in 0..w {
                    let xi = x as usize;
                    let idx = row + xi;
                    let rid = ids_slice[idx];
                    if rid == INVALID_REGION_ID {
                        continue;
                    }
                    let Some(spec) = specs[rid as usize].as_ref() else {
                        continue;
                    };
                    if spec.tf.is_identity && spec.op == FragOp::None && !spec.is_dup {
                        continue;
                    }

                    let fw = region_map.feather_weight(x, y, feather_px);
                    let w_eff = (amount * fw).clamp(0.0, 1.0);
                    if w_eff <= 0.0 {
                        continue;
                    }

                    let px = x as f32;
                    let mut q = spec.tf.inverse_point([px, py]);
                    if spec.is_dup {
                        q[0] -= spec.dup_offset[0];
                        q[1] -= spec.dup_offset[1];
                    }

                    let q_sample = if spec.op == FragOp::Pixelate {
                        let b = &bounds[rid as usize];
                        let ox = b.min_x as f32;
                        let oy = b.min_y as f32;
                        [
                            ox + ((q[0] - ox) / pix_cell).floor() * pix_cell + pix_cell * 0.5,
                            oy + ((q[1] - oy) / pix_cell).floor() * pix_cell + pix_cell * 0.5,
                        ]
                    } else {
                        q
                    };

                    let mut sampled = sample_rgba_f32(&src, w, h, q_sample[0], q_sample[1], filter, edge);
                    sampled = apply_frag_op_color(
                        sampled,
                        spec.op,
                        sev,
                        spec.tint_rgb,
                        spec.swap_perm,
                        fill_mode,
                        x,
                        y,
                        mod_seed,
                        epoch,
                        &palette,
                    );

                    out_row[xi] = lerp_rgba(src[idx], sampled, w_eff);
                    rid_row[xi] = rid;
                    dmg_row[xi] = dmg_row[xi].max(w_eff).clamp(0.0, 1.0);
                    disp_row[xi] = [px - q[0], py - q[1]];
                }
            });

        frame.rgba = out;
    }
}

// ============================================================================
// 2. Stateless Macroblock Damage (`apply_block_damage`, §6.1, `GLT-015`, `GLT-017`)
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockOp {
    Displace,
    Duplicate,
    Dropout,
    Chroma,
    Freeze,
    Invert,
    Quantize,
    Noise,
    Scale,
    Dct,
    Conceal,
}

impl BlockOp {
    fn from_index(idx: usize) -> Self {
        match idx {
            0 => Self::Displace,
            1 => Self::Duplicate,
            2 => Self::Dropout,
            3 => Self::Chroma,
            4 => Self::Freeze,
            5 => Self::Invert,
            6 => Self::Quantize,
            7 => Self::Noise,
            8 => Self::Scale,
            9 => Self::Dct,
            _ => Self::Conceal,
        }
    }
}

/// Deterministic lookup in frame history with explicit hold-boundary policy (§6.1, §11.1).
fn lookup_history_frame<'a>(
    history: &'a HashMap<i64, Vec<[f32; 4]>>,
    target_f: i64,
    expected_len: usize,
) -> Option<&'a Vec<[f32; 4]>> {
    if history.is_empty() {
        return None;
    }
    if let Some(buf) = history.get(&target_f) {
        if buf.len() >= expected_len {
            return Some(buf);
        }
    }
    // Hold-boundary policy: pick closest available frame <= target_f; else earliest frame > target_f
    let mut best_le: Option<i64> = None;
    let mut best_gt: Option<i64> = None;
    for (&k, v) in history {
        if v.len() < expected_len {
            continue;
        }
        if k <= target_f {
            best_le = Some(match best_le {
                Some(cur) => cur.max(k),
                None => k,
            });
        } else {
            best_gt = Some(match best_gt {
                Some(cur) => cur.min(k),
                None => k,
            });
        }
    }
    let chosen = best_le.or(best_gt)?;
    history.get(&chosen)
}

/// Find nearest unselected (healthy) region to `(cx, cy)` with deterministic ID tie-break (`GLT-017`).
fn find_nearest_healthy_region<'a>(
    regions: &'a [RegionInfo],
    healthy_indices: &[usize],
    cx: f32,
    cy: f32,
) -> Option<&'a RegionInfo> {
    let mut best: Option<(&RegionInfo, f32)> = None;
    for &idx in healthy_indices {
        let r = &regions[idx];
        let rx = r.x0 as f32 + r.w as f32 * 0.5;
        let ry = r.y0 as f32 + r.h as f32 * 0.5;
        let d2 = (rx - cx) * (rx - cx) + (ry - cy) * (ry - cy);
        match best {
            None => best = Some((r, d2)),
            Some((br, bd2)) => {
                if d2 < bd2 - 1e-4 || ((d2 - bd2).abs() <= 1e-4 && r.id < br.id) {
                    best = Some((r, d2));
                }
            }
        }
    }
    best.map(|(r, _)| r)
}

/// Mutable view over a horizontal band of rows `[band_y0 .. band_y0 + band_h)` inside `GlitchFrame`
/// so disjoint block rows in `apply_block_damage` can execute safely in parallel via Rayon!
struct BlockBandMut<'a> {
    w: u32,
    h: u32,
    band_y0: u32,
    out: &'a mut [[f32; 4]],
    region_ids: &'a mut [u32],
    damage_mask: &'a mut [f32],
    displacement: &'a mut [[f32; 2]],
    block_state: &'a mut [u8],
}

impl<'a> BlockBandMut<'a> {
    #[inline]
    fn local_idx(&self, x: u32, y: u32) -> usize {
        ((y - self.band_y0) as usize) * (self.w as usize) + (x as usize)
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_single_block(
    bx0: u32,
    by0: u32,
    bw: u32,
    bh: u32,
    block_id: u32,
    block_seed: u32,
    op: BlockOp,
    src: &[[f32; 4]],
    band: &mut BlockBandMut<'_>,
    region_map: &RegionMap,
    healthy_indices: &[usize],
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
    hit_freeze_no_hist: &mut bool,
    shift_px: f32,
    sev: f32,
    amount: f32,
    feather_px: f32,
    quant_levels: f32,
    filter: SampleFilter,
    edge: EdgePolicy,
    dropout_fill: &str,
    conceal_mode: &str,
    palette: &[[f32; 3]],
    dct_basis_4: &[f64],
    dct_basis_8: &[f64],
) {
    let w = band.w;
    let h = band.h;
    let n_px = (w as usize) * (h as usize);
    if bw == 0 || bh == 0 || bx0 >= w || by0 >= h {
        return;
    }
    let bx1 = (bx0 + bw).min(w);
    let by1 = (by0 + bh).min(h);
    let rw = bx1 - bx0;
    let rh = by1 - by0;
    if rw == 0 || rh == 0 {
        return;
    }

    let feather_at = |x: u32, y: u32| -> f32 {
        if feather_px <= 0.001 {
            1.0
        } else {
            let dx = (x - bx0).min(bx1 - 1 - x) as f32 + 0.5;
            let dy = (y - by0).min(by1 - 1 - y) as f32 + 0.5;
            let t = (dx.min(dy) / feather_px).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }
    };

    match op {
        BlockOp::Displace => {
            let mut dx = signed_f32(mix_hash(&[block_seed, 1])) * shift_px * (0.25 + 0.75 * sev);
            let mut dy = signed_f32(mix_hash(&[block_seed, 2])) * shift_px * 0.35 * (0.25 + 0.75 * sev);
            if filter == SampleFilter::Nearest {
                dx = dx.round();
                dy = dy.round();
            }
            for y in by0..by1 {
                let row = (y * w) as usize;
                for x in bx0..bx1 {
                    let idx = row + x as usize;
                    let lidx = band.local_idx(x, y);
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    let s = sample_rgba_f32(src, w, h, x as f32 - dx, y as f32 - dy, filter, edge);
                    band.out[lidx] = lerp_rgba(src[idx], s, w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.displacement[lidx] = [dx, dy];
                    band.block_state[lidx] = 1;
                }
            }
        }
        BlockOp::Duplicate => {
            // Select a deterministic donor block and preserve exact local within-block coordinates (`GLT-015`)
            let n_reg = region_map.regions.len();
            let mut donor_x0 = bx0;
            let mut donor_y0 = by0;
            let mut donor_w = rw;
            let mut donor_h = rh;
            if n_reg > 1 {
                // Bias donor selection near current block using shift_px
                let ox = (signed_f32(mix_hash(&[block_seed, 11])) * shift_px * 2.0).round() as i32;
                let oy = (signed_f32(mix_hash(&[block_seed, 12])) * shift_px * 1.5).round() as i32;
                let tx = (bx0 as i32 + ox).clamp(0, w as i32 - 1) as u32;
                let ty = (by0 as i32 + oy).clamp(0, h as i32 - 1) as u32;
                let cand_rid = region_map.ids[(ty * w + tx) as usize];
                let picked = if cand_rid != INVALID_REGION_ID
                    && cand_rid != block_id
                    && (cand_rid as usize) < n_reg
                    && region_map.regions[cand_rid as usize].w > 0
                    && region_map.regions[cand_rid as usize].h > 0
                {
                    &region_map.regions[cand_rid as usize]
                } else {
                    let mut ri = (hash32(mix_hash(&[block_seed, 13])) as usize) % n_reg;
                    if region_map.regions[ri].id == block_id {
                        ri = (ri + 1) % n_reg;
                    }
                    &region_map.regions[ri]
                };
                if picked.w > 0 && picked.h > 0 {
                    donor_x0 = picked.x0;
                    donor_y0 = picked.y0;
                    donor_w = picked.w;
                    donor_h = picked.h;
                }
            } else {
                // Single-block image fallback: shifted local wrap
                let ox = (signed_f32(mix_hash(&[block_seed, 14])) * shift_px).round() as i32;
                donor_x0 = (bx0 as i32 + ox).rem_euclid(w as i32) as u32;
            }

            let disp_x = bx0 as f32 - donor_x0 as f32;
            let disp_y = by0 as f32 - donor_y0 as f32;
            for y in by0..by1 {
                let ly = y - by0;
                let sy = (donor_y0 + ly.min(donor_h.saturating_sub(1))).min(h - 1);
                let row = (y * w) as usize;
                let srow = (sy * w) as usize;
                for x in bx0..bx1 {
                    let lx = x - bx0;
                    let sx = (donor_x0 + lx.min(donor_w.saturating_sub(1))).min(w - 1);
                    let idx = row + x as usize;
                    let lidx = band.local_idx(x, y);
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    band.out[lidx] = lerp_rgba(src[idx], src[srow + sx as usize], w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.displacement[lidx] = [disp_x, disp_y];
                    band.block_state[lidx] = 1;
                }
            }
        }
        BlockOp::Dropout => {
            if dropout_fill == "conceal" {
                execute_single_block(
                    bx0,
                    by0,
                    bw,
                    bh,
                    block_id,
                    block_seed,
                    BlockOp::Conceal,
                    src,
                    band,
                    region_map,
                    healthy_indices,
                    mod_seed,
                    epoch,
                    clock_f,
                    history,
                    hit_freeze_no_hist,
                    shift_px,
                    sev,
                    amount,
                    feather_px,
                    quant_levels,
                    filter,
                    edge,
                    "black",
                    conceal_mode,
                    palette,
                    dct_basis_4,
                    dct_basis_8,
                );
                return;
            }
            for y in by0..by1 {
                let row = (y * w) as usize;
                for x in bx0..bx1 {
                    let idx = row + x as usize;
                    let lidx = band.local_idx(x, y);
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    let fill = eval_gap_fill(dropout_fill, src[idx], x, y, mod_seed, epoch, palette);
                    band.out[lidx] = lerp_rgba(src[idx], fill, w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.block_state[lidx] = 1;
                }
            }
        }
        BlockOp::Chroma => {
            // Shift & coarse-quantize chroma while preserving source luma and alpha (§6.1)
            let cdx = (signed_f32(mix_hash(&[block_seed, 21])) * shift_px * 0.55 * (0.3 + 0.7 * sev)).round();
            let cdy = (signed_f32(mix_hash(&[block_seed, 22])) * shift_px * 0.20 * (0.3 + 0.7 * sev)).round();
            let c_gain = 1.0 + signed_f32(mix_hash(&[block_seed, 23])) * 0.65 * sev;
            let q_step = (0.03 + 0.22 * sev).max(1e-4);
            let k_cr = 0.2126f32 / 0.7152f32;
            let k_cb = 0.0722f32 / 0.7152f32;

            for y in by0..by1 {
                let row = (y * w) as usize;
                for x in bx0..bx1 {
                    let idx = row + x as usize;
                    let orig = src[idx];
                    let a = orig[3].clamp(0.0, 1.0);
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    if a <= 1e-5 {
                        continue;
                    }
                    let inv_a = 1.0 / a;
                    let y_orig = luma709([orig[0] * inv_a, orig[1] * inv_a, orig[2] * inv_a]);

                    let shifted = sample_rgba_f32(src, w, h, x as f32 + cdx, y as f32 + cdy, filter, edge);
                    let sa = shifted[3].clamp(0.0, 1.0);
                    let (sr, sg, sb) = if sa > 1e-5 {
                        (shifted[0] / sa, shifted[1] / sa, shifted[2] / sa)
                    } else {
                        (0.0, 0.0, 0.0)
                    };
                    let y_sh = luma709([sr, sg, sb]);
                    let mut cr = (sr - y_sh) * c_gain;
                    let mut cb = (sb - y_sh) * c_gain;
                    cr = (cr / q_step).round() * q_step;
                    cb = (cb / q_step).round() * q_step;

                    let nr = (y_orig + cr).max(0.0) * a;
                    let nb = (y_orig + cb).max(0.0) * a;
                    let ng = (y_orig - k_cr * cr - k_cb * cb).max(0.0) * a;
                    let lidx = band.local_idx(x, y);
                    band.out[lidx] = lerp_rgba(orig, [nr, ng, nb, a], w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.displacement[lidx] = [cdx, cdy];
                    band.block_state[lidx] = 1;
                }
            }
        }
        BlockOp::Freeze => {
            let delay = 1 + (hash32(mix_hash(&[block_seed, 31])) % 6) as i64;
            let target_f = clock_f - delay;
            let hist_buf = history.and_then(|hm| lookup_history_frame(hm, target_f, n_px));
            if hist_buf.is_none() {
                *hit_freeze_no_hist = true;
            }
            for y in by0..by1 {
                let row = (y * w) as usize;
                for x in bx0..bx1 {
                    let idx = row + x as usize;
                    let lidx = band.local_idx(x, y);
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    let frozen = hist_buf.map(|b| b[idx]).unwrap_or(src[idx]);
                    band.out[lidx] = lerp_rgba(src[idx], frozen, w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.block_state[lidx] = if hist_buf.is_some() { 1 } else { 2 };
                }
            }
        }
        BlockOp::Invert => {
            for y in by0..by1 {
                let row = (y * w) as usize;
                for x in bx0..bx1 {
                    let idx = row + x as usize;
                    let lidx = band.local_idx(x, y);
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    let inv_c = invert_premul_linear(src[idx], sev);
                    band.out[lidx] = lerp_rgba(src[idx], inv_c, w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.block_state[lidx] = 1;
                }
            }
        }
        BlockOp::Quantize => {
            let steps = (quant_levels - 1.0).max(1.0);
            for y in by0..by1 {
                let row = (y * w) as usize;
                for x in bx0..bx1 {
                    let idx = row + x as usize;
                    let orig = src[idx];
                    let a = orig[3].clamp(0.0, 1.0);
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    if a <= 1e-5 {
                        continue;
                    }
                    let inv_a = 1.0 / a;
                    let mut qrgb = [0.0f32; 3];
                    for ch in 0..3 {
                        let v = (orig[ch] * inv_a).max(0.0);
                        let base = v.min(1.0);
                        let excess = (v - 1.0).max(0.0);
                        let enc = base.powf(1.0 / 2.2);
                        let q = (enc * steps).round() / steps;
                        let dec = q.powf(2.2) + excess;
                        qrgb[ch] = (v + (dec - v) * sev) * a;
                    }
                    let lidx = band.local_idx(x, y);
                    band.out[lidx] = lerp_rgba(orig, [qrgb[0], qrgb[1], qrgb[2], a], w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.block_state[lidx] = 1;
                }
            }
        }
        BlockOp::Noise => {
            let blk_bias = signed_f32(mix_hash(&[block_seed, 41])) * 0.20 * sev;
            let amp = 0.35 * sev;
            let tint = sample_palette_linear(palette, unit_f32(mix_hash(&[block_seed, 42])));
            for y in by0..by1 {
                let ly = y - by0;
                let row_n = signed_f32(mix_hash(&[block_seed, ly, 43]));
                let row = (y * w) as usize;
                for x in bx0..bx1 {
                    let lx = x - bx0;
                    let idx = row + x as usize;
                    let orig = src[idx];
                    let a = orig[3].clamp(0.0, 1.0);
                    if a <= 1e-5 {
                        continue;
                    }
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    let cell_n = signed_f32(mix_hash(&[block_seed, lx / 2, ly, 44]));
                    let n_val = blk_bias + (row_n * 0.55 + cell_n * 0.45) * amp;
                    let nr = (orig[0] + n_val * (0.5 + 0.5 * tint[0]) * a).max(0.0);
                    let ng = (orig[1] + n_val * (0.5 + 0.5 * tint[1]) * a).max(0.0);
                    let nb = (orig[2] + n_val * (0.5 + 0.5 * tint[2]) * a).max(0.0);
                    let lidx = band.local_idx(x, y);
                    band.out[lidx] = lerp_rgba(orig, [nr, ng, nb, a], w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.block_state[lidx] = 1;
                }
            }
        }
        BlockOp::Scale => {
            let zoom_out = (hash32(mix_hash(&[block_seed, 51])) & 1) == 0;
            let scale_f = if zoom_out {
                (0.35 + 0.45 * (1.0 - sev)).clamp(0.25, 0.90)
            } else {
                (1.25 + 1.75 * sev).clamp(1.15, 4.0)
            };
            let cx = bx0 as f32 + (rw as f32 - 1.0) * 0.5;
            let cy = by0 as f32 + (rh as f32 - 1.0) * 0.5;
            for y in by0..by1 {
                let row = (y * w) as usize;
                let qy = cy + (y as f32 - cy) / scale_f;
                for x in bx0..bx1 {
                    let idx = row + x as usize;
                    let lidx = band.local_idx(x, y);
                    let qx = cx + (x as f32 - cx) / scale_f;
                    let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                    let s = sample_rgba_f32(src, w, h, qx, qy, filter, edge);
                    band.out[lidx] = lerp_rgba(src[idx], s, w_eff);
                    band.region_ids[lidx] = block_id;
                    band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                    band.displacement[lidx] = [x as f32 - qx, y as f32 - qy];
                    band.block_state[lidx] = 1;
                }
            }
        }
        BlockOp::Dct => {
            let n = if rw.min(rh) <= 4 { 4usize } else { 8usize };
            let basis = if n == 4 { dct_basis_4 } else { dct_basis_8 };

            let q_step = (0.04 + 0.36 * sev) as f64;
            let drop_prob = (0.15 + 0.65 * sev).clamp(0.0, 0.95);
            let keep_diag = ((n as f32 * 2.0) * (1.0 - 0.65 * sev)).round().max(1.0) as usize;
            let sign_flip_prob = if sev > 0.55 { (sev - 0.55) * 0.45 } else { 0.0 };

            let mut patch = [0.0f64; 64];
            let mut ty = 0u32;
            while ty < rh {
                let mut tx = 0u32;
                while tx < rw {
                    let tile_seed = mix_hash(&[block_seed, tx, ty, 0x4443_5432]);
                    let mut recon_rgb = [[0.0f32; 3]; 64];

                    for ch in 0..3 {
                        for py in 0..n {
                            let sy = (by0 + ty + py as u32).min(by1 - 1);
                            let srow = (sy * w) as usize;
                            for px in 0..n {
                                let sx = (bx0 + tx + px as u32).min(bx1 - 1);
                                let p = src[srow + sx as usize];
                                let a = p[3].clamp(0.0, 1.0);
                                let v = if a > 1e-5 { p[ch] / a } else { 0.0 };
                                patch[py * n + px] = v as f64;
                            }
                        }

                        let mut coeffs = dct2_block_forward(&patch[..n * n], basis, n);
                        for v in 0..n {
                            for u in 0..n {
                                if u == 0 && v == 0 {
                                    if sev > 0.75 {
                                        let dc_q = q_step * 0.25;
                                        coeffs[0] = (coeffs[0] / dc_q).round() * dc_q;
                                    }
                                    continue;
                                }
                                let ci = v * n + u;
                                let h_bin = unit_f32(mix_hash(&[tile_seed, ch as u32, u as u32, v as u32, 61]));
                                if u + v > keep_diag || h_bin < drop_prob {
                                    coeffs[ci] = 0.0;
                                } else {
                                    let mut c = (coeffs[ci] / q_step).round() * q_step;
                                    if sign_flip_prob > 0.0
                                        && unit_f32(mix_hash(&[tile_seed, ch as u32, ci as u32, 62]))
                                            < sign_flip_prob
                                    {
                                        c = -c;
                                    }
                                    coeffs[ci] = c;
                                }
                            }
                        }

                        let inv = dct2_block_inverse(&coeffs, basis, n);
                        for i in 0..(n * n) {
                            recon_rgb[i][ch] = inv[i].max(0.0) as f32;
                        }
                    }

                    for py in 0..n {
                        let y = by0 + ty + py as u32;
                        if y >= by1 {
                            break;
                        }
                        let row = (y * w) as usize;
                        for px in 0..n {
                            let x = bx0 + tx + px as u32;
                            if x >= bx1 {
                                break;
                            }
                            let idx = row + x as usize;
                            let lidx = band.local_idx(x, y);
                            let orig = src[idx];
                            let a = orig[3].clamp(0.0, 1.0);
                            let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                            let rc = recon_rgb[py * n + px];
                            let res = [rc[0] * a, rc[1] * a, rc[2] * a, a];
                            band.out[lidx] = lerp_rgba(orig, res, w_eff);
                            band.region_ids[lidx] = block_id;
                            band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                            band.block_state[lidx] = 1;
                        }
                    }

                    tx += n as u32;
                }
                ty += n as u32;
            }
        }
        BlockOp::Conceal => {
            let prev_hist = if conceal_mode == "previous_valid" || healthy_indices.is_empty() {
                history.and_then(|hm| lookup_history_frame(hm, clock_f - 1, n_px))
            } else {
                None
            };

            if conceal_mode == "previous_valid" {
                if let Some(hbuf) = prev_hist {
                    for y in by0..by1 {
                        let row = (y * w) as usize;
                        for x in bx0..bx1 {
                            let idx = row + x as usize;
                            let lidx = band.local_idx(x, y);
                            let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                            band.out[lidx] = lerp_rgba(src[idx], hbuf[idx], w_eff);
                            band.region_ids[lidx] = block_id;
                            band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                            band.block_state[lidx] = 2;
                        }
                    }
                    return;
                }
            }

            if conceal_mode == "none" || conceal_mode == "fill" {
                for y in by0..by1 {
                    let row = (y * w) as usize;
                    for x in bx0..bx1 {
                        let idx = row + x as usize;
                        let lidx = band.local_idx(x, y);
                        let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                        let fill = eval_gap_fill(dropout_fill, src[idx], x, y, mod_seed, epoch, palette);
                        band.out[lidx] = lerp_rgba(src[idx], fill, w_eff);
                        band.region_ids[lidx] = block_id;
                        band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                        band.block_state[lidx] = 2;
                    }
                }
                return;
            }

            if conceal_mode == "directional" {
                let left_valid = bx0 > 0 && !region_map.is_selected_px(bx0 - 1, by0);
                let right_valid = bx1 < w && !region_map.is_selected_px(bx1, by0);
                let top_valid = by0 > 0 && !region_map.is_selected_px(bx0, by0 - 1);
                let bot_valid = by1 < h && !region_map.is_selected_px(bx0, by1);
                if left_valid || right_valid || top_valid || bot_valid {
                    for y in by0..by1 {
                        let row = (y * w) as usize;
                        let fy = (y - by0) as f32 / (rh.max(2) - 1) as f32;
                        for x in bx0..bx1 {
                            let fx = (x - bx0) as f32 / (rw.max(2) - 1) as f32;
                            let mut acc = [0.0f32; 4];
                            let mut wsum = 0.0f32;
                            if left_valid {
                                let wt = 1.0 - fx + 0.05;
                                let p = src[(y * w + (bx0 - 1)) as usize];
                                for c in 0..4 {
                                    acc[c] += p[c] * wt;
                                }
                                wsum += wt;
                            }
                            if right_valid {
                                let wt = fx + 0.05;
                                let p = src[(y * w + bx1) as usize];
                                for c in 0..4 {
                                    acc[c] += p[c] * wt;
                                }
                                wsum += wt;
                            }
                            if top_valid {
                                let wt = 1.0 - fy + 0.05;
                                let p = src[((by0 - 1) * w + x) as usize];
                                for c in 0..4 {
                                    acc[c] += p[c] * wt;
                                }
                                wsum += wt;
                            }
                            if bot_valid {
                                let wt = fy + 0.05;
                                let p = src[(by1 * w + x) as usize];
                                for c in 0..4 {
                                    acc[c] += p[c] * wt;
                                }
                                wsum += wt;
                            }
                            let c_px = if wsum > 1e-5 {
                                [acc[0] / wsum, acc[1] / wsum, acc[2] / wsum, acc[3] / wsum]
                            } else {
                                src[row + x as usize]
                            };
                            let idx = row + x as usize;
                            let lidx = band.local_idx(x, y);
                            let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                            band.out[lidx] = lerp_rgba(src[idx], c_px, w_eff);
                            band.region_ids[lidx] = block_id;
                            band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                            band.block_state[lidx] = 2;
                        }
                    }
                    return;
                }
            }

            let cx = bx0 as f32 + rw as f32 * 0.5;
            let cy = by0 as f32 + rh as f32 * 0.5;
            if let Some(nb) = find_nearest_healthy_region(&region_map.regions, healthy_indices, cx, cy) {
                for y in by0..by1 {
                    let ly = y - by0;
                    let sy = (nb.y0 + ly.min(nb.h.saturating_sub(1))).min(h - 1);
                    let row = (y * w) as usize;
                    let srow = (sy * w) as usize;
                    for x in bx0..bx1 {
                        let lx = x - bx0;
                        let sx = (nb.x0 + lx.min(nb.w.saturating_sub(1))).min(w - 1);
                        let idx = row + x as usize;
                        let lidx = band.local_idx(x, y);
                        let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                        band.out[lidx] = lerp_rgba(src[idx], src[srow + sx as usize], w_eff);
                        band.region_ids[lidx] = block_id;
                        band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                        band.block_state[lidx] = 2;
                    }
                }
            } else if let Some(hbuf) = prev_hist {
                for y in by0..by1 {
                    let row = (y * w) as usize;
                    for x in bx0..bx1 {
                        let idx = row + x as usize;
                        let lidx = band.local_idx(x, y);
                        let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                        band.out[lidx] = lerp_rgba(src[idx], hbuf[idx], w_eff);
                        band.region_ids[lidx] = block_id;
                        band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                        band.block_state[lidx] = 2;
                    }
                }
            } else {
                for y in by0..by1 {
                    let row = (y * w) as usize;
                    for x in bx0..bx1 {
                        let idx = row + x as usize;
                        let lidx = band.local_idx(x, y);
                        let w_eff = (amount * feather_at(x, y)).clamp(0.0, 1.0);
                        let fill = eval_gap_fill(dropout_fill, src[idx], x, y, mod_seed, epoch, palette);
                        band.out[lidx] = lerp_rgba(src[idx], fill, w_eff);
                        band.region_ids[lidx] = block_id;
                        band.damage_mask[lidx] = band.damage_mask[lidx].max(w_eff);
                        band.block_state[lidx] = 2;
                    }
                }
            }
        }
    }
}

/// Apply Stateless Macroblock Damage with optional nested subblocks (`G-005`, §6.1).
pub fn apply_block_damage(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    ref_h: u32,
    clock_f: i64,
    history: Option<&HashMap<i64, Vec<[f32; 4]>>>,
    warnings: &mut Vec<String>,
) {
    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let coverage = module.param("coverage", 0.18).clamp(0.0, 1.0);
    let sev = module.param("severity", 0.50).clamp(0.0, 1.0);
    if amount <= 0.0 || coverage <= 0.0 || sev <= 0.0 {
        return;
    }

    let weights = [
        module.param("w_displace", 0.35).max(0.0),
        module.param("w_duplicate", 0.25).max(0.0),
        module.param("w_dropout", 0.20).max(0.0),
        module.param("w_chroma", 0.20).max(0.0),
        module.param("w_freeze", 0.0).max(0.0),
        module.param("w_invert", 0.0).max(0.0),
        module.param("w_quantize", 0.0).max(0.0),
        module.param("w_noise", 0.0).max(0.0),
        module.param("w_scale", 0.0).max(0.0),
        module.param("w_dct", 0.0).max(0.0),
        module.param("w_conceal", 0.0).max(0.0),
    ];
    if !weights.iter().any(|&v| v > 1e-6) {
        return;
    }

    let layout_kind = RegionLayoutKind::from_str(module.str_param("layout", "rect_grid"));
    let bw_ref = module.param("block_w", 32.0).round().clamp(1.0, 512.0) as u32;
    let bh_ref = module.param("block_h", 16.0).round().clamp(1.0, 512.0) as u32;

    let layout_params = RegionLayoutParams {
        kind: layout_kind,
        count: module.param("count", 24.0).round().clamp(1.0, 512.0) as u32,
        min_thickness: bw_ref.min(bh_ref).max(2),
        max_thickness: bw_ref.max(bh_ref).max(2),
        block_w: bw_ref,
        block_h: bh_ref,
        angle_deg: 0.0,
        center_x: 0.5,
        center_y: 0.5,
        coverage,
        clustering: module.param("clustering", 0.55).clamp(0.0, 1.0),
        exact_area_budget: module.param("exact_area_budget", 0.0) >= 0.5,
        seed: mod_seed,
        epoch,
        ref_height: ref_h.max(1),
    };

    let luma_opt = if matches!(
        layout_kind,
        RegionLayoutKind::AdaptiveQuadtree | RegionLayoutKind::LumaEdge
    ) {
        Some(frame.compute_luma_plane())
    } else {
        None
    };

    let region_map = build_region_map(w, h, &layout_params, luma_opt.as_deref(), None);
    if region_map.regions.is_empty() {
        return;
    }

    let shift_px = to_out_px(module, module.param("shift_px", 32.0).clamp(0.0, 2048.0), h, ref_h);
    let feather_px = to_out_px(module, module.param("feather", 0.0).clamp(0.0, 64.0), h, ref_h);
    let quant_levels = module.param("quant_levels", 6.0).clamp(2.0, 64.0);
    let subblock_ref = module.param("subblock_size", 0.0).clamp(0.0, 256.0);
    let sub_px = if subblock_ref >= 2.0 {
        to_out_px(module, subblock_ref, h, ref_h).round().clamp(2.0, 256.0) as u32
    } else {
        0
    };

    let filter = parse_filter(module.str_param("sampling", "nearest"));
    let edge = parse_edge(module.str_param("edge_mode", "clamp"));
    let dropout_fill = module.str_param("dropout_fill", "black");
    let conceal_mode = module.str_param("conceal_mode", "nearest_neighbor");
    let palette = decode_palette_linear(module);

    let healthy_indices: Vec<usize> = region_map
        .regions
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.selected && r.area_px > 0 && r.w > 0 && r.h > 0)
        .map(|(i, _)| i)
        .collect();

    // Sanitize premultiplied source pixels in parallel (`GLT-027`) and update `frame.rgba` directly
    // (eliminates a redundant 33 MB `out` clone!)
    let src: Vec<[f32; 4]> = frame
        .rgba
        .par_iter()
        .map(|&p| {
            let a = if p[3].is_finite() { p[3].clamp(0.0, 1.0) } else { 0.0 };
            if a <= 1e-5 {
                [0.0, 0.0, 0.0, 0.0]
            } else {
                [
                    if p[0].is_finite() { p[0] } else { 0.0 },
                    if p[1].is_finite() { p[1] } else { 0.0 },
                    if p[2].is_finite() { p[2] } else { 0.0 },
                    a,
                ]
            }
        })
        .collect();
    frame.rgba.copy_from_slice(&src);

    let dct_basis_4 = dct2_basis(4);
    let dct_basis_8 = dct2_basis(8);

    let process_region = |r: &RegionInfo, band: &mut BlockBandMut<'_>, hit_freeze_no_hist: &mut bool| {
        let block_seed = mix_hash(&[mod_seed, epoch, r.id, 0x424C_4B44]);
        let split_into_subblocks = sub_px >= 2
            && (r.w > sub_px || r.h > sub_px)
            && unit_f32(mix_hash(&[block_seed, 0x5355_4242])) < 0.50;

        if split_into_subblocks {
            let mut sy = 0u32;
            let mut sub_idx = 0u32;
            while sy < r.h {
                let sh = sub_px.min(r.h - sy);
                let mut sx = 0u32;
                while sx < r.w {
                    let sw = sub_px.min(r.w - sx);
                    let sub_seed = mix_hash(&[block_seed, sx, sy, 0x5342_4C4B]);
                    if unit_f32(mix_hash(&[sub_seed, 7])) < 0.78 {
                        if let Some(op_idx) =
                            select_weighted_index(&weights, mix_hash(&[sub_seed, 0x4F50_5342]))
                        {
                            let op = BlockOp::from_index(op_idx);
                            let sub_rid = r.id.wrapping_mul(257).wrapping_add(sub_idx + 1);
                            execute_single_block(
                                r.x0 + sx,
                                r.y0 + sy,
                                sw,
                                sh,
                                sub_rid,
                                sub_seed,
                                op,
                                &src,
                                band,
                                &region_map,
                                &healthy_indices,
                                mod_seed,
                                epoch,
                                clock_f,
                                history,
                                hit_freeze_no_hist,
                                shift_px,
                                sev,
                                amount,
                                feather_px,
                                quant_levels,
                                filter,
                                edge,
                                dropout_fill,
                                conceal_mode,
                                &palette,
                                &dct_basis_4,
                                &dct_basis_8,
                            );
                        }
                    }
                    sx += sw;
                    sub_idx = sub_idx.wrapping_add(1);
                }
                sy += sh;
            }
        } else if let Some(op_idx) =
            select_weighted_index(&weights, mix_hash(&[block_seed, 0x4F50_4D42]))
        {
            let op = BlockOp::from_index(op_idx);
            execute_single_block(
                r.x0,
                r.y0,
                r.w,
                r.h,
                r.id,
                block_seed,
                op,
                &src,
                band,
                &region_map,
                &healthy_indices,
                mod_seed,
                epoch,
                clock_f,
                history,
                hit_freeze_no_hist,
                shift_px,
                sev,
                amount,
                feather_px,
                quant_levels,
                filter,
                edge,
                dropout_fill,
                conceal_mode,
                &palette,
                &dct_basis_4,
                &dct_basis_8,
            );
        }
    };

    let any_freeze_no_hist = if matches!(
        layout_kind,
        RegionLayoutKind::RectGrid | RegionLayoutKind::CrossGrid | RegionLayoutKind::Horizontal
    ) {
        // Group selected regions into strictly disjoint horizontal row-bands for safe parallel execution
        let mut row_groups: Vec<(u32, u32, Vec<&RegionInfo>)> = Vec::new();
        for r in &region_map.regions {
            if !r.selected || r.area_px == 0 || r.w == 0 || r.h == 0 {
                continue;
            }
            let y0 = r.y0.min(h);
            let y1 = (r.y0 + r.h).min(h);
            if y1 <= y0 {
                continue;
            }
            if let Some(last) = row_groups.last_mut() {
                if last.0 == y0 && last.1 == y1 {
                    last.2.push(r);
                    continue;
                }
            }
            row_groups.push((y0, y1, vec![r]));
        }

        let wu = w as usize;
        let mut bands: Vec<(Vec<&RegionInfo>, BlockBandMut<'_>)> =
            Vec::with_capacity(row_groups.len());
        let mut rest_out = frame.rgba.as_mut_slice();
        let mut rest_rid = frame.region_ids.as_mut_slice();
        let mut rest_dmg = frame.damage_mask.as_mut_slice();
        let mut rest_disp = frame.displacement.as_mut_slice();
        let mut rest_bst = frame.block_state.as_mut_slice();
        let mut cur_y = 0u32;

        for (y0, y1, regs) in row_groups {
            let skip = ((y0 - cur_y) as usize) * wu;
            let take = ((y1 - y0) as usize) * wu;
            let (_, o1) = rest_out.split_at_mut(skip);
            let (s_out, o2) = o1.split_at_mut(take);
            rest_out = o2;
            let (_, r1) = rest_rid.split_at_mut(skip);
            let (s_rid, r2) = r1.split_at_mut(take);
            rest_rid = r2;
            let (_, d1) = rest_dmg.split_at_mut(skip);
            let (s_dmg, d2) = d1.split_at_mut(take);
            rest_dmg = d2;
            let (_, p1) = rest_disp.split_at_mut(skip);
            let (s_disp, p2) = p1.split_at_mut(take);
            rest_disp = p2;
            let (_, b1) = rest_bst.split_at_mut(skip);
            let (s_bst, b2) = b1.split_at_mut(take);
            rest_bst = b2;
            cur_y = y1;
            bands.push((
                regs,
                BlockBandMut {
                    w,
                    h,
                    band_y0: y0,
                    out: s_out,
                    region_ids: s_rid,
                    damage_mask: s_dmg,
                    displacement: s_disp,
                    block_state: s_bst,
                },
            ));
        }

        bands
            .into_par_iter()
            .map(|(regs, mut band)| {
                let mut hit = false;
                for r in regs {
                    process_region(r, &mut band, &mut hit);
                }
                hit
            })
            .reduce(|| false, |a, b| a || b)
    } else {
        let mut hit = false;
        let mut full_band = BlockBandMut {
            w,
            h,
            band_y0: 0,
            out: frame.rgba.as_mut_slice(),
            region_ids: frame.region_ids.as_mut_slice(),
            damage_mask: frame.damage_mask.as_mut_slice(),
            displacement: frame.displacement.as_mut_slice(),
            block_state: frame.block_state.as_mut_slice(),
        };
        for r in &region_map.regions {
            if !r.selected || r.area_px == 0 || r.w == 0 || r.h == 0 {
                continue;
            }
            process_region(r, &mut full_band, &mut hit);
        }
        hit
    };

    if any_freeze_no_hist {
        warnings.push(format!(
            "BlockDamage module '{}' selected freeze op without available history; applying hold-boundary policy",
            module.id
        ));
    }
}
