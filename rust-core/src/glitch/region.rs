// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared deterministic region layout, selection, clustering, area-budgeting,
//! and 80-byte GPU region metadata (`G-004`, §3.5, §5.1, §5.2).

use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::{euclid_mod, hash32, mix_hash, unit_f32};
use crate::signal::ScalarField;

/// Reserved invalid region ID sentinel (pixel belongs to no active/selected region).
pub const INVALID_REGION_ID: u32 = u32::MAX;

/// 80-byte 16-byte-aligned GPU region descriptor (§3.5).
/// Exact size and offsets asserted via compile-time & unit tests.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct RegionGpu {
    /// `[origin_x, origin_y, width, height]`
    pub rect: [u32; 4],
    /// Inverse 2x2 transform `[a00, a01, a10, a11]` (row-major)
    pub transform0: [f32; 4],
    /// `[pivot_x, pivot_y, dx, dy]`
    pub transform1: [f32; 4],
    /// `[flags, mode, stable_region_id, history_index]`
    pub meta: [u32; 4],
    /// `[amount, feather, gain, reserved]`
    pub params: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<RegionGpu>() == 80);
const _: () = assert!(std::mem::align_of::<RegionGpu>() == 16);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionLayoutKind {
    Horizontal,
    Vertical,
    CrossGrid,
    RectGrid,
    Hierarchical,
    Diagonal,
    Radial,
    Voronoi,
    AdaptiveQuadtree,
    LumaEdge,
    ExternalId,
}

impl RegionLayoutKind {
    pub fn from_str(s: &str) -> Self {
        match s {
            "vertical" => Self::Vertical,
            "cross_grid" | "cross" => Self::CrossGrid,
            "rect_grid" | "blocks" | "rectangular" | "horizontal_blocks" => Self::RectGrid,
            "hierarchical" | "quadtree" => Self::Hierarchical,
            "diagonal" => Self::Diagonal,
            "radial" => Self::Radial,
            "voronoi" => Self::Voronoi,
            "adaptive_quadtree" | "adaptive" => Self::AdaptiveQuadtree,
            "luma_edge" | "luma" | "edge" | "motion" => Self::LumaEdge,
            "external_id" | "external" | "painted_mask" => Self::ExternalId,
            _ => Self::Horizontal,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RegionLayoutParams {
    pub kind: RegionLayoutKind,
    pub count: u32,
    pub min_thickness: u32,
    pub max_thickness: u32,
    pub block_w: u32,
    pub block_h: u32,
    pub angle_deg: f32,
    pub center_x: f32,
    pub center_y: f32,
    pub coverage: f32,
    pub clustering: f32,
    pub exact_area_budget: bool,
    pub seed: u32,
    pub epoch: u32,
    pub ref_height: u32,
}

impl Default for RegionLayoutParams {
    fn default() -> Self {
        Self {
            kind: RegionLayoutKind::Horizontal,
            count: 20,
            min_thickness: 3,
            max_thickness: 22,
            block_w: 32,
            block_h: 16,
            angle_deg: 0.0,
            center_x: 0.5,
            center_y: 0.5,
            coverage: 0.25,
            clustering: 0.35,
            exact_area_budget: false,
            seed: 4287,
            epoch: 0,
            ref_height: 1080,
        }
    }
}

/// Metadata for one deterministic region inside a `RegionMap`.
#[derive(Clone, Debug)]
pub struct RegionInfo {
    pub id: u32,
    pub x0: u32,
    pub y0: u32,
    pub w: u32,
    pub h: u32,
    pub area_px: u32,
    pub selected: bool,
    pub score: f32,
    pub edge_dist_norm: f32,
}

/// Complete region layout + selection map evaluated at `(width, height)`.
#[derive(Clone, Debug)]
pub struct RegionMap {
    pub width: u32,
    pub height: u32,
    /// Per-pixel region index into `regions` (or `INVALID_REGION_ID`).
    pub ids: Vec<u32>,
    /// Per-pixel distance to nearest region boundary in output pixels (for crisp/feathered edges).
    pub edge_dist: Vec<f32>,
    /// Region table indexed by `id`.
    pub regions: Vec<RegionInfo>,
    /// Actual fraction of pixels covered by selected regions.
    pub measured_coverage: f32,
}

impl RegionMap {
    pub fn is_selected_px(&self, x: u32, y: u32) -> bool {
        let idx = (y * self.width + x) as usize;
        let rid = self.ids[idx];
        rid != INVALID_REGION_ID
            && self
                .regions
                .get(rid as usize)
                .map(|r| r.selected)
                .unwrap_or(false)
    }

    pub fn region_at(&self, x: u32, y: u32) -> Option<&RegionInfo> {
        let idx = (y * self.width + x) as usize;
        let rid = self.ids[idx];
        if rid == INVALID_REGION_ID {
            None
        } else {
            self.regions.get(rid as usize)
        }
    }

    /// Smoothstep edge feather weight in `[0, 1]` using boundary distance (`0 px` feather = crisp 1.0).
    #[inline]
    pub fn feather_weight(&self, x: u32, y: u32, feather_px: f32) -> f32 {
        if feather_px <= 0.001 {
            return 1.0;
        }
        let d = self.edge_dist[(y * self.width + x) as usize];
        let t = (d / feather_px).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// Scale a reference-pixel distance (authored at `ref_height = 1080`) into output pixels (§2.3).
#[inline]
pub fn scale_ref_px(ref_px: f32, out_h: u32, ref_h: u32) -> f32 {
    let scale = out_h.max(1) as f32 / ref_h.max(1) as f32;
    ref_px * scale
}

/// Deterministic positive-length integer partition of `[0, extent)` into `n` contiguous spans (`GLT-009`).
/// Guarantees: sum of lengths == `extent`, every length >= 1, no gaps, no overlaps, works for odd & tiny sizes (`GLT-007`).
pub fn partition_axis(
    extent: u32,
    requested_count: u32,
    min_len: u32,
    max_len: u32,
    seed: u32,
) -> Vec<(u32, u32)> {
    if extent == 0 {
        return Vec::new();
    }
    let n = requested_count.clamp(1, extent);
    let mut lo = min_len.clamp(1, extent);
    let mut hi = max_len.clamp(lo, extent);
    // Ensure feasibility: n * lo <= extent <= n * hi
    if lo * n > extent {
        lo = (extent / n).max(1);
    }
    if hi * n < extent {
        hi = extent.div_ceil(n).max(lo);
    }

    let mut spans = Vec::with_capacity(n as usize);
    let mut pos = 0u32;
    for i in 0..n {
        let rem_slots = n - 1 - i;
        let rem_len = extent - pos;
        if rem_slots == 0 {
            spans.push((pos, rem_len.max(1)));
            break;
        }
        let min_here = lo.max(rem_len.saturating_sub(rem_slots * hi));
        let max_here = hi.min(rem_len.saturating_sub(rem_slots * lo)).max(min_here);
        let span = (max_here - min_here) + 1;
        let h = hash32(mix_hash(&[seed, i, 0x5041_5254]));
        let len = min_here + (h % span);
        spans.push((pos, len));
        pos += len;
    }
    spans
}

/// Build a complete `RegionMap` in reference-consistent coordinates (`GLT-007..010`, `GLT-013`, `GLT-014`).
/// Region IDs are derived from normalized/reference layout coordinates so preview resizing preserves region identity!
pub fn build_region_map(
    w: u32,
    h: u32,
    params: &RegionLayoutParams,
    luma_guide: Option<&[f32]>,
    external_mask: Option<&ScalarField>,
) -> RegionMap {
    let n_px = (w as usize) * (h as usize);
    if w == 0 || h == 0 {
        return RegionMap {
            width: w,
            height: h,
            ids: Vec::new(),
            edge_dist: Vec::new(),
            regions: Vec::new(),
            measured_coverage: 0.0,
        };
    }

    let layout_seed = mix_hash(&[params.seed, params.epoch, 0x4C41_5954]);
    let ref_h = params.ref_height.max(1);
    let ref_w = ((w as f64 / h.max(1) as f64) * ref_h as f64).round().max(1.0) as u32;
    let mut ids = vec![INVALID_REGION_ID; n_px];
    let mut edge_dist = vec![0.0f32; n_px];
    let mut regions: Vec<RegionInfo> = Vec::new();
    let wu = w as usize;

    match params.kind {
        RegionLayoutKind::Horizontal => {
            // Partition in reference space so preview resize preserves exact band count & IDs (`GLT-009`, §2.3)
            let ref_spans = partition_axis(
                ref_h,
                params.count.clamp(1, 512),
                params.min_thickness.max(1),
                params.max_thickness.max(params.min_thickness.max(1)),
                layout_seed,
            );
            let mut y_rid = vec![INVALID_REGION_ID; h as usize];
            let mut y_ed = vec![1e6f32; h as usize];
            let mut prev_y1 = 0u32;
            for (idx, &(ry0, rlen)) in ref_spans.iter().enumerate() {
                let y0 = prev_y1;
                let y1 = if idx + 1 == ref_spans.len() {
                    h
                } else {
                    (((ry0 + rlen) as f64 / ref_h as f64) * h as f64)
                        .round()
                        .clamp(y0 as f64, h as f64) as u32
                };
                prev_y1 = y1;
                let rid = regions.len() as u32;
                let rh = y1.saturating_sub(y0);
                regions.push(RegionInfo {
                    id: rid,
                    x0: 0,
                    y0,
                    w,
                    h: rh,
                    area_px: w * rh,
                    selected: false,
                    score: 0.0,
                    edge_dist_norm: 0.0,
                });
                for y in y0..y1 {
                    y_rid[y as usize] = rid;
                    y_ed[y as usize] = (y - y0).min(y1 - 1 - y) as f32 + 0.5;
                }
            }
            ids.par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .enumerate()
                .for_each(|(y, (id_row, ed_row))| {
                    id_row.fill(y_rid[y]);
                    ed_row.fill(y_ed[y]);
                });
        }
        RegionLayoutKind::Vertical => {
            let ref_spans = partition_axis(
                ref_w,
                params.count.clamp(1, 512),
                params.min_thickness.max(1),
                params.max_thickness.max(params.min_thickness.max(1)),
                mix_hash(&[layout_seed, 1]),
            );
            let mut prev_x1 = 0u32;
            let wu = w as usize;
            let mut row_ids_tpl = vec![INVALID_REGION_ID; wu];
            let mut row_ed_tpl = vec![0.0f32; wu];
            for (idx, &(rx0, rlen)) in ref_spans.iter().enumerate() {
                let x0 = prev_x1;
                let x1 = if idx + 1 == ref_spans.len() {
                    w
                } else {
                    (((rx0 + rlen) as f64 / ref_w as f64) * w as f64)
                        .round()
                        .clamp(x0 as f64, w as f64) as u32
                };
                prev_x1 = x1;
                let rid = regions.len() as u32;
                let rw = x1.saturating_sub(x0);
                regions.push(RegionInfo {
                    id: rid,
                    x0,
                    y0: 0,
                    w: rw,
                    h,
                    area_px: rw * h,
                    selected: false,
                    score: 0.0,
                    edge_dist_norm: 0.0,
                });
                for x in x0..x1 {
                    let d = (x - x0).min(x1 - 1 - x) as f32 + 0.5;
                    row_ids_tpl[x as usize] = rid;
                    row_ed_tpl[x as usize] = d;
                }
            }
            ids.par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .for_each(|(id_row, ed_row)| {
                    id_row.copy_from_slice(&row_ids_tpl);
                    ed_row.copy_from_slice(&row_ed_tpl);
                });
        }
        RegionLayoutKind::CrossGrid => {
            let cnt = params.count.clamp(2, 64);
            let yspans = partition_axis(ref_h, cnt, params.min_thickness.max(1), params.max_thickness.max(1), layout_seed);
            let xspans = partition_axis(ref_w, cnt, params.min_thickness.max(1), params.max_thickness.max(1), mix_hash(&[layout_seed, 7]));
            let cols = xspans.len() as u32;
            let mut x_bounds = Vec::with_capacity(xspans.len());
            let mut x_col = vec![0u32; wu];
            let mut x_dx = vec![0.5f32; wu];
            let mut px = 0u32;
            for (xi, &(rx0, clen)) in xspans.iter().enumerate() {
                let x0 = px;
                let x1 = if xi + 1 == xspans.len() { w } else { (((rx0 + clen) as f64 / ref_w as f64) * w as f64).round().clamp(x0 as f64, w as f64) as u32 };
                px = x1;
                x_bounds.push((x0, x1));
                for x in x0..x1 {
                    x_col[x as usize] = xi as u32;
                    x_dx[x as usize] = (x - x0).min(x1 - 1 - x) as f32 + 0.5;
                }
            }
            let mut y_row = vec![0u32; h as usize];
            let mut y_dy = vec![0.5f32; h as usize];
            let mut py = 0u32;
            for (yi, &(ry0, rlen)) in yspans.iter().enumerate() {
                let y0 = py;
                let y1 = if yi + 1 == yspans.len() { h } else { (((ry0 + rlen) as f64 / ref_h as f64) * h as f64).round().clamp(y0 as f64, h as f64) as u32 };
                py = y1;
                let rh = y1.saturating_sub(y0);
                for y in y0..y1 {
                    y_row[y as usize] = yi as u32;
                    y_dy[y as usize] = (y - y0).min(y1 - 1 - y) as f32 + 0.5;
                }
                for &(x0, x1) in &x_bounds {
                    let rid = regions.len() as u32;
                    let rw = x1.saturating_sub(x0);
                    regions.push(RegionInfo {
                        id: rid, x0, y0, w: rw, h: rh, area_px: rw * rh, selected: false, score: 0.0, edge_dist_norm: 0.0,
                    });
                }
            }
            ids.par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .enumerate()
                .for_each(|(y, (id_row, ed_row))| {
                    let base = y_row[y] * cols;
                    let dy = y_dy[y];
                    for x in 0..wu {
                        id_row[x] = base + x_col[x];
                        ed_row[x] = x_dx[x].min(dy);
                    }
                });
        }
        RegionLayoutKind::RectGrid => {
            let bw_ref = params.block_w.max(1);
            let bh_ref = params.block_h.max(1);
            let cols = ref_w.div_ceil(bw_ref).clamp(1, 256);
            let rows = ref_h.div_ceil(bh_ref).clamp(1, 256);
            let mut x_bounds = Vec::with_capacity(cols as usize);
            let mut x_col = vec![0u32; wu];
            let mut x_dx = vec![0.5f32; wu];
            for gx in 0..cols {
                let x0 = ((gx as f64 / cols as f64) * w as f64).floor() as u32;
                let x1 = if gx + 1 == cols { w } else { (((gx + 1) as f64 / cols as f64) * w as f64).floor() as u32 };
                x_bounds.push((x0, x1));
                for x in x0..x1 {
                    x_col[x as usize] = gx;
                    x_dx[x as usize] = (x - x0).min(x1 - 1 - x) as f32 + 0.5;
                }
            }
            let mut y_row = vec![0u32; h as usize];
            let mut y_dy = vec![0.5f32; h as usize];
            regions.reserve((rows * cols) as usize);
            for gy in 0..rows {
                let y0 = ((gy as f64 / rows as f64) * h as f64).floor() as u32;
                let y1 = if gy + 1 == rows { h } else { (((gy + 1) as f64 / rows as f64) * h as f64).floor() as u32 };
                let rh = y1.saturating_sub(y0);
                for y in y0..y1 {
                    y_row[y as usize] = gy;
                    y_dy[y as usize] = (y - y0).min(y1 - 1 - y) as f32 + 0.5;
                }
                for &(x0, x1) in &x_bounds {
                    let rid = regions.len() as u32;
                    let rw = x1.saturating_sub(x0);
                    regions.push(RegionInfo {
                        id: rid, x0, y0, w: rw, h: rh, area_px: rw * rh, selected: false, score: 0.0, edge_dist_norm: 0.0,
                    });
                }
            }
            ids.par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .enumerate()
                .for_each(|(y, (id_row, ed_row))| {
                    let base = y_row[y] * cols;
                    let dy = y_dy[y];
                    for x in 0..wu {
                        id_row[x] = base + x_col[x];
                        ed_row[x] = x_dx[x].min(dy);
                    }
                });
        }
        RegionLayoutKind::Hierarchical | RegionLayoutKind::AdaptiveQuadtree => {
            let adaptive = params.kind == RegionLayoutKind::AdaptiveQuadtree;
            let min_leaf = scale_ref_px(params.min_thickness.max(4) as f32, h, ref_h).round().max(2.0) as u32;
            let mut stack = vec![(0u32, 0u32, w, h, 0u32)];
            let max_depth = 5u32;
            let mut leaves = Vec::new();
            while let Some((x0, y0, rw, rh, depth)) = stack.pop() {
                let can_split = depth < max_depth && rw >= min_leaf * 2 && rh >= min_leaf * 2 && leaves.len() + stack.len() < 2048;
                let should_split = if !can_split {
                    false
                } else if adaptive {
                    if let Some(luma) = luma_guide {
                        // Compute local luma variance to adaptively subdivide detailed areas
                        let mut sum = 0.0f32;
                        let mut sum2 = 0.0f32;
                        let mut cnt = 0.0f32;
                        let step_x = (rw / 8).max(1);
                        let step_y = (rh / 8).max(1);
                        let mut yy = y0;
                        while yy < y0 + rh {
                            let mut xx = x0;
                            while xx < x0 + rw {
                                let v = luma[(yy * w + xx) as usize];
                                sum += v;
                                sum2 += v * v;
                                cnt += 1.0;
                                xx += step_x;
                            }
                            yy += step_y;
                        }
                        let mean = sum / cnt.max(1.0);
                        let var = (sum2 / cnt.max(1.0) - mean * mean).max(0.0);
                        var > 0.008 || depth < 2
                    } else {
                        depth < 3
                    }
                } else {
                    let hval = unit_f32(mix_hash(&[layout_seed, x0, y0, depth]));
                    depth < 2 || hval < 0.52
                };
                if should_split {
                    let hw = rw / 2;
                    let hh = rh / 2;
                    stack.push((x0, y0, hw, hh, depth + 1));
                    stack.push((x0 + hw, y0, rw - hw, hh, depth + 1));
                    stack.push((x0, y0 + hh, hw, rh - hh, depth + 1));
                    stack.push((x0 + hw, y0 + hh, rw - hw, rh - hh, depth + 1));
                } else {
                    leaves.push((x0, y0, rw, rh));
                }
            }
            let mut row_buckets: Vec<Vec<u32>> = vec![Vec::new(); h as usize];
            for &(x0, y0, rw, rh) in &leaves {
                let rid = regions.len() as u32;
                regions.push(RegionInfo {
                    id: rid, x0, y0, w: rw, h: rh, area_px: rw * rh, selected: false, score: 0.0, edge_dist_norm: 0.0,
                });
                let y1 = (y0 + rh).min(h);
                for y in y0..y1 {
                    row_buckets[y as usize].push(rid);
                }
            }
            ids.par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .enumerate()
                .for_each(|(y_u, (id_row, ed_row))| {
                    let y = y_u as u32;
                    for &rid in &row_buckets[y_u] {
                        let r = &regions[rid as usize];
                        let y1 = r.y0 + r.h;
                        let x1 = r.x0 + r.w;
                        let dy = (y - r.y0).min(y1 - 1 - y) as f32 + 0.5;
                        for x in r.x0..x1 {
                            let dx = (x - r.x0).min(x1 - 1 - x) as f32 + 0.5;
                            id_row[x as usize] = rid;
                            ed_row[x as usize] = dx.min(dy);
                        }
                    }
                });
        }
        RegionLayoutKind::Diagonal => {
            let theta = params.angle_deg.to_radians();
            let dir_x = theta.cos();
            let dir_y = theta.sin();
            let cx = params.center_x * w as f32;
            let cy = params.center_y * h as f32;
            let pitch = scale_ref_px(params.max_thickness.max(4) as f32, h, ref_h).max(2.0);
            let inv_pitch = 1.0 / pitch;
            let n_bins = params.count.clamp(2, 256) as i64;
            let n_bins_u = n_bins as usize;
            for i in 0..n_bins as u32 {
                regions.push(RegionInfo {
                    id: i, x0: 0, y0: 0, w, h, area_px: 0, selected: false, score: 0.0, edge_dist_norm: 0.0,
                });
            }
            let areas = ids
                .par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .enumerate()
                .fold(
                    || vec![0u32; n_bins_u],
                    |mut local_areas, (y_u, (id_row, ed_row))| {
                        let py = y_u as f32 + 0.5 - cy;
                        let py_term = py * dir_y;
                        for x in 0..wu {
                            let px = x as f32 + 0.5 - cx;
                            let s = (px * dir_x + py_term) * inv_pitch;
                            let sf = s.floor();
                            let bi = sf as i64;
                            let frac = s - sf;
                            let rid = euclid_mod(bi, n_bins) as u32;
                            id_row[x] = rid;
                            ed_row[x] = frac.min(1.0 - frac) * pitch;
                            local_areas[rid as usize] += 1;
                        }
                        local_areas
                    },
                )
                .reduce(
                    || vec![0u32; n_bins_u],
                    |mut a, b| {
                        for (da, sb) in a.iter_mut().zip(b.iter()) {
                            *da += *sb;
                        }
                        a
                    },
                );
            for (r, &a) in regions.iter_mut().zip(areas.iter()) {
                r.area_px = a;
            }
        }
        RegionLayoutKind::Radial => {
            let cx = params.center_x * w as f32;
            let cy = params.center_y * h as f32;
            let sectors = params.count.clamp(3, 128);
            let rings = (params.block_h.max(1) / 8).clamp(1, 16);
            let max_r = ((w as f32).hypot(h as f32) * 0.55).max(1.0);
            let inv_max_r = 1.0 / max_r;
            let ring_w = max_r / rings as f32;
            let sec_arc = std::f32::consts::TAU / sectors as f32;
            let inv_tau = 1.0 / std::f32::consts::TAU;
            let total_r = (sectors * rings) as usize;
            for i in 0..total_r as u32 {
                regions.push(RegionInfo {
                    id: i, x0: 0, y0: 0, w, h, area_px: 0, selected: false, score: 0.0, edge_dist_norm: 0.0,
                });
            }
            let twist = params.angle_deg.to_radians();
            let areas = ids
                .par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .enumerate()
                .fold(
                    || vec![0u32; total_r],
                    |mut local_areas, (y_u, (id_row, ed_row))| {
                        let py = y_u as f32 + 0.5 - cy;
                        for x in 0..wu {
                            let px = x as f32 + 0.5 - cx;
                            let r = px.hypot(py);
                            let ang = if r < 1e-4 {
                                0.0
                            } else {
                                (py.atan2(px) + twist).rem_euclid(std::f32::consts::TAU)
                            };
                            let sf = (ang * inv_tau) * sectors as f32;
                            let sfl = sf.floor();
                            let si = (sfl as u32).min(sectors - 1);
                            let rf = (r * inv_max_r).clamp(0.0, 0.9999) * rings as f32;
                            let rfl = rf.floor();
                            let ri = (rfl as u32).min(rings - 1);
                            let rid = ri * sectors + si;
                            id_row[x] = rid;
                            let arc_d = (sf - sfl).min(1.0 - (sf - sfl)) * (r * sec_arc).max(1.0);
                            let rad_d = (rf - rfl).min(1.0 - (rf - rfl)) * ring_w;
                            ed_row[x] = arc_d.min(rad_d);
                            local_areas[rid as usize] += 1;
                        }
                        local_areas
                    },
                )
                .reduce(
                    || vec![0u32; total_r],
                    |mut a, b| {
                        for (da, sb) in a.iter_mut().zip(b.iter()) {
                            *da += *sb;
                        }
                        a
                    },
                );
            for (r, &a) in regions.iter_mut().zip(areas.iter()) {
                r.area_px = a;
            }
        }
        RegionLayoutKind::Voronoi => {
            let cell_n = params.count.clamp(4, 128);
            let cell_nu = cell_n as usize;
            let mut pts = Vec::with_capacity(cell_nu);
            for i in 0..cell_n {
                let fx = unit_f32(mix_hash(&[layout_seed, i, 11])) * w as f32;
                let fy = unit_f32(mix_hash(&[layout_seed, i, 23])) * h as f32;
                pts.push((fx, fy));
                regions.push(RegionInfo {
                    id: i, x0: 0, y0: 0, w, h, area_px: 0, selected: false, score: 0.0, edge_dist_norm: 0.0,
                });
            }
            let areas = ids
                .par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .enumerate()
                .fold(
                    || vec![0u32; cell_nu],
                    |mut local_areas, (y_u, (id_row, ed_row))| {
                        let py = y_u as f32 + 0.5;
                        for x in 0..wu {
                            let px = x as f32 + 0.5;
                            let mut best_i = 0u32;
                            let mut best_d = f32::INFINITY;
                            let mut second_d = f32::INFINITY;
                            for (i, &(fx, fy)) in pts.iter().enumerate() {
                                let dx = px - fx;
                                let dy = py - fy;
                                let d = dx * dx + dy * dy;
                                if d < best_d {
                                    second_d = best_d;
                                    best_d = d;
                                    best_i = i as u32;
                                } else if d < second_d {
                                    second_d = d;
                                }
                            }
                            id_row[x] = best_i;
                            ed_row[x] = ((second_d.sqrt() - best_d.sqrt()) * 0.5).max(0.5);
                            local_areas[best_i as usize] += 1;
                        }
                        local_areas
                    },
                )
                .reduce(
                    || vec![0u32; cell_nu],
                    |mut a, b| {
                        for (da, sb) in a.iter_mut().zip(b.iter()) {
                            *da += *sb;
                        }
                        a
                    },
                );
            for (r, &a) in regions.iter_mut().zip(areas.iter()) {
                r.area_px = a;
            }
        }
        RegionLayoutKind::LumaEdge | RegionLayoutKind::ExternalId => {
            // Quantize guide field or external mask into stable bins
            let bins = params.count.clamp(2, 64);
            let bins_u = bins as usize;
            for i in 0..bins {
                regions.push(RegionInfo {
                    id: i, x0: 0, y0: 0, w, h, area_px: 0, selected: false, score: 0.0, edge_dist_norm: 0.0,
                });
            }
            let areas = ids
                .par_chunks_exact_mut(wu)
                .zip(edge_dist.par_chunks_exact_mut(wu))
                .enumerate()
                .fold(
                    || vec![0u32; bins_u],
                    |mut local_areas, (y_u, (id_row, ed_row))| {
                        let y = y_u as u32;
                        let row = y_u * wu;
                        let fallback_v = y as f32 / h.max(1) as f32;
                        for x in 0..wu {
                            let v = if let Some(ext) = external_mask {
                                ext.sample_aligned(x as u32, y, w, h, crate::signal::FieldAddress::Clamp)
                            } else if let Some(luma) = luma_guide {
                                luma[row + x]
                            } else {
                                fallback_v
                            };
                            let rid = ((v.clamp(0.0, 0.9999)) * bins as f32).floor() as u32;
                            id_row[x] = rid;
                            ed_row[x] = 1.0;
                            local_areas[rid as usize] += 1;
                        }
                        local_areas
                    },
                )
                .reduce(
                    || vec![0u32; bins_u],
                    |mut a, b| {
                        for (da, sb) in a.iter_mut().zip(b.iter()) {
                            *da += *sb;
                        }
                        a
                    },
                );
            for (r, &a) in regions.iter_mut().zip(areas.iter()) {
                r.area_px = a;
            }
        }
    }

    // Score & select regions with clustering and optional exact area-budget mode (§5.2, `GLT-014`)
    let cov = params.coverage.clamp(0.0, 1.0);
    let clus = params.clustering.clamp(0.0, 1.0);
    let sel_seed = mix_hash(&[params.seed, params.epoch, 0x5345_4C45]);

    // Low-frequency cluster centers in normalized coordinates
    let n_clusters = 3u32;
    let mut c_centers = [(0.5f32, 0.5f32); 3];
    for ci in 0..n_clusters as usize {
        c_centers[ci] = (
            unit_f32(mix_hash(&[sel_seed, ci as u32, 301])),
            unit_f32(mix_hash(&[sel_seed, ci as u32, 307])),
        );
    }

    for r in &mut regions {
        let indep = unit_f32(mix_hash(&[sel_seed, r.id, 0x5253_4352]));
        let rcx = (r.x0 as f32 + r.w as f32 * 0.5) / w.max(1) as f32;
        let rcy = (r.y0 as f32 + r.h as f32 * 0.5) / h.max(1) as f32;
        let mut min_cd = 1.0f32;
        for &(cx, cy) in &c_centers {
            let d = (rcx - cx).hypot(rcy - cy);
            if d < min_cd {
                min_cd = d;
            }
        }
        let cluster_score = (min_cd * 1.45).clamp(0.0, 1.0);
        // External mask biases score downward (higher chance of selection where mask is high)
        let mask_bias = if let Some(ext) = external_mask {
            let mx = (r.x0 + r.w / 2).min(w - 1);
            let my = (r.y0 + r.h / 2).min(h - 1);
            1.0 - ext.sample_aligned(mx, my, w, h, crate::signal::FieldAddress::Clamp).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let mut s = indep * (1.0 - clus) + cluster_score * clus;
        if external_mask.is_some() {
            s = s * 0.5 + mask_bias * 0.5;
        }
        r.score = s.clamp(0.0, 0.999999);
    }

    let mut selected_area = 0u64;
    if cov <= 0.0 {
        // Exact zero coverage -> zero regions selected
    } else if cov >= 1.0 {
        for r in &mut regions {
            r.selected = true;
            selected_area += r.area_px as u64;
        }
    } else if params.exact_area_budget {
        let mut order: Vec<usize> = (0..regions.len()).collect();
        order.sort_by(|&a, &b| {
            regions[a]
                .score
                .total_cmp(&regions[b].score)
                .then_with(|| regions[a].id.cmp(&regions[b].id))
        });
        let target_px = (cov * n_px as f32).round() as u64;
        for idx in order {
            if selected_area >= target_px {
                break;
            }
            regions[idx].selected = true;
            selected_area += regions[idx].area_px as u64;
        }
    } else {
        // Calibrated threshold using rank/quantile when clustered so expected coverage tracks `cov` cleanly (`GLT-014`)
        let mut sorted_scores: Vec<f32> = regions.iter().map(|r| r.score).collect();
        sorted_scores.sort_by(|a, b| a.total_cmp(b));
        let q_idx = ((cov * sorted_scores.len() as f32).round() as usize)
            .min(sorted_scores.len().saturating_sub(1));
        let thresh = if clus > 0.05 && !sorted_scores.is_empty() {
            sorted_scores[q_idx]
        } else {
            cov
        };
        for r in &mut regions {
            if r.score < thresh || (r.score == thresh && cov >= 0.99) {
                r.selected = true;
                selected_area += r.area_px as u64;
            }
        }
    }

    let measured_coverage = selected_area as f32 / n_px.max(1) as f32;
    RegionMap {
        width: w,
        height: h,
        ids,
        edge_dist,
        regions,
        measured_coverage,
    }
}
