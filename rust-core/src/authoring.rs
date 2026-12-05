// SPDX-License-Identifier: GPL-3.0-or-later
//! Authoring Assets & Non-Destructive Brush Masking
//! - `DSP-07`: `ThresholdMatrixAsset` (Threshold Pattern Lab reusable resources)
//! - `SYN-022`: `GlyphTileBank` (glyph & tile authoring + tonal mosaic renderer)
//! - `DSP-08`: `CausalDiffusionAsset` (custom causal error-diffusion reusable assets)
//! - `SYN-026`: `BrushStroke`, `NonDestructiveBrushLayer`, and `apply_regional_blend`
//!   (non-destructive mask sources, regional routing, Dither/Effect/Density/Direction/Erase brushes)

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::dsp::apply_custom_causal_diffusion;
use crate::krita::CustomThresholdPattern;
use crate::palette::CompiledPalette;
use crate::signal::{finite_guard, ScalarField};

/// Maximum allowed threshold matrix dimension (64x64).
pub const MAX_THRESHOLD_MATRIX_DIM: u32 = 64;

/// Maximum allowed glyph tile dimension (64x64).
pub const MAX_GLYPH_TILE_DIM: u32 = 64;

// ============================================================================
// 1. Threshold Pattern Lab Reusable Resources (DSP-07)
// ============================================================================

/// Reusable ordered-dither threshold matrix asset normalized into `[0..1]` (`DSP-07`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThresholdMatrixAsset {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub values: Vec<f32>,
}

impl ThresholdMatrixAsset {
    /// Parse a threshold matrix from CSV text and rank-normalize all entries cleanly into `[0..1]`.
    ///
    /// Supports:
    /// - Semicolon- or newline-delimited rows for arbitrary `W x H` matrices (`1..=64` each).
    /// - Flat comma- or whitespace-separated values for square `N x N` matrices (`1..=64`).
    ///
    /// Rejects empty input, ragged rows, non-finite values, non-square flat lists, or dimensions `> 64`.
    pub fn from_csv(
        id: impl Into<String>,
        name: impl Into<String>,
        csv: &str,
    ) -> Result<Self, String> {
        let trimmed = csv.trim();
        if trimmed.is_empty() {
            return Err("Threshold matrix CSV is empty".into());
        }

        let (width, height, raw) = if trimmed.contains(';') || trimmed.contains('\n') {
            let mut rows: Vec<Vec<f32>> = Vec::new();
            for row_str in trimmed.split([';', '\n']) {
                let row_trim = row_str.trim();
                if row_trim.is_empty() {
                    continue;
                }
                let mut row_vals = Vec::new();
                for tok in row_trim.split(|c: char| c == ',' || c.is_whitespace()) {
                    if tok.is_empty() {
                        continue;
                    }
                    let v = tok
                        .parse::<f32>()
                        .map_err(|_| format!("Invalid numeric entry '{tok}' in threshold CSV"))?;
                    if !v.is_finite() {
                        return Err(format!("Non-finite value '{tok}' in threshold CSV"));
                    }
                    row_vals.push(v);
                }
                if !row_vals.is_empty() {
                    rows.push(row_vals);
                }
            }
            if rows.is_empty() {
                return Err("Threshold matrix CSV contains no numeric rows".into());
            }
            let w = rows[0].len();
            let h = rows.len();
            if w == 0 || w > MAX_THRESHOLD_MATRIX_DIM as usize || h > MAX_THRESHOLD_MATRIX_DIM as usize {
                return Err(format!(
                    "Threshold matrix dimensions {w}x{h} exceed allowed 1..={MAX_THRESHOLD_MATRIX_DIM} range"
                ));
            }
            let mut flat = Vec::with_capacity(w * h);
            for (r_idx, row) in rows.iter().enumerate() {
                if row.len() != w {
                    return Err(format!(
                        "Ragged threshold matrix row {r_idx}: expected {w} columns, got {}",
                        row.len()
                    ));
                }
                flat.extend_from_slice(row);
            }
            (w as u32, h as u32, flat)
        } else {
            let mut flat = Vec::new();
            for tok in trimmed.split(|c: char| c == ',' || c.is_whitespace()) {
                if tok.is_empty() {
                    continue;
                }
                let v = tok
                    .parse::<f32>()
                    .map_err(|_| format!("Invalid numeric entry '{tok}' in threshold CSV"))?;
                if !v.is_finite() {
                    return Err(format!("Non-finite value '{tok}' in threshold CSV"));
                }
                flat.push(v);
            }
            if flat.is_empty() {
                return Err("Threshold matrix CSV contains no numeric entries".into());
            }
            let side = (flat.len() as f64).sqrt().round() as usize;
            if side == 0 || side * side != flat.len() {
                return Err(format!(
                    "Flat threshold matrix CSV has {} entries (expected a square N*N count or ';' row delimiters)",
                    flat.len()
                ));
            }
            if side > MAX_THRESHOLD_MATRIX_DIM as usize {
                return Err(format!(
                    "Threshold matrix dimension {side}x{side} exceeds maximum {MAX_THRESHOLD_MATRIX_DIM}x{MAX_THRESHOLD_MATRIX_DIM}"
                ));
            }
            (side as u32, side as u32, flat)
        };

        let values = rank_normalize_unit(&raw);
        Ok(Self {
            id: id.into(),
            name: name.into(),
            width,
            height,
            values,
        })
    }

    /// Convert directly into Krita's `CustomThresholdPattern` so the matrix works immediately in `Dither`.
    pub fn to_custom_threshold_pattern(&self) -> CustomThresholdPattern {
        let w = self.width.max(1);
        let h = self.height.max(1);
        let n = (w as usize).saturating_mul(h as usize);
        let mut lightness = Vec::with_capacity(n);
        for i in 0..n {
            let v = self.values.get(i).copied().unwrap_or(0.5);
            lightness.push(finite_guard(v, 0.5).clamp(0.0, 1.0));
        }
        CustomThresholdPattern {
            width: w,
            height: h,
            lightness,
            alpha: vec![1.0; n],
            auto_use_alpha: false,
        }
    }

    /// Sample tiled threshold value at integer pixel coordinate `(x, y)` with Euclidean wrap.
    #[inline]
    pub fn sample(&self, x: i32, y: i32) -> f32 {
        if self.width == 0 || self.height == 0 || self.values.is_empty() {
            return 0.5;
        }
        let tx = x.rem_euclid(self.width as i32) as usize;
        let ty = y.rem_euclid(self.height as i32) as usize;
        let idx = ty * self.width as usize + tx;
        finite_guard(self.values.get(idx).copied().unwrap_or(0.5), 0.5).clamp(0.0, 1.0)
    }

    /// Built-in starter preset: classic dispersed 4x4 Bayer threshold matrix.
    pub fn bayer_like_4x4() -> Self {
        const RANKS: [u8; 16] = [
            0, 8, 2, 10,
            12, 4, 14, 6,
            3, 11, 1, 9,
            15, 7, 13, 5,
        ];
        let values = RANKS.iter().map(|&r| (r as f32 + 0.5) / 16.0).collect();
        Self {
            id: "bayer_like_4x4".into(),
            name: "Bayer-Like 4x4".into(),
            width: 4,
            height: 4,
            values,
        }
    }

    /// Built-in starter preset: clustered 8x8 spiral halftone dot screen.
    pub fn spiral_dot_8x8() -> Self {
        let mut coords: Vec<(usize, i32, f64)> = Vec::with_capacity(64);
        for y in 0..8i32 {
            for x in 0..8i32 {
                let dx2 = 2 * x - 7;
                let dy2 = 2 * y - 7;
                let r2 = dx2 * dx2 + dy2 * dy2;
                let ang = (dy2 as f64).atan2(dx2 as f64);
                coords.push(((y as usize) * 8 + (x as usize), r2, ang));
            }
        }
        coords.sort_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| a.2.total_cmp(&b.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        let mut values = vec![0.0f32; 64];
        for (rank, &(idx, _, _)) in coords.iter().enumerate() {
            values[idx] = (rank as f32 + 0.5) / 64.0;
        }
        Self {
            id: "spiral_dot_8x8".into(),
            name: "Spiral Dot 8x8".into(),
            width: 8,
            height: 8,
            values,
        }
    }

    /// Built-in starter preset: 4x4 horizontal line screen growing symmetrically from center rows.
    pub fn horizontal_line_4x4() -> Self {
        const RANKS: [u8; 16] = [
            8, 9, 10, 11,
            0, 1, 2, 3,
            4, 5, 6, 7,
            12, 13, 14, 15,
        ];
        let values = RANKS.iter().map(|&r| (r as f32 + 0.5) / 16.0).collect();
        Self {
            id: "horizontal_line_4x4".into(),
            name: "Horizontal Line 4x4".into(),
            width: 4,
            height: 4,
            values,
        }
    }

    /// Convenience list of all built-in starter presets.
    pub fn starter_presets() -> Vec<Self> {
        vec![
            Self::bayer_like_4x4(),
            Self::spiral_dot_8x8(),
            Self::horizontal_line_4x4(),
        ]
    }
}

/// Tie-aware rank normalization mapping arbitrary finite values cleanly into `(0, 1)`.
fn rank_normalize_unit(raw: &[f32]) -> Vec<f32> {
    let n = raw.len();
    if n == 0 {
        return Vec::new();
    }
    let mut indexed: Vec<(usize, f32)> = raw.iter().copied().enumerate().collect();
    indexed.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let mut out = vec![0.5f32; n];
    let inv_n = 1.0 / n as f32;
    let mut i = 0usize;
    while i < n {
        let mut j = i + 1;
        while j < n && indexed[j].1 == indexed[i].1 {
            j += 1;
        }
        let avg_rank = 0.5 * (i + j - 1) as f32;
        let norm = ((avg_rank + 0.5) * inv_n).clamp(0.0, 1.0);
        for item in &indexed[i..j] {
            out[item.0] = norm;
        }
        i = j;
    }
    out
}

// ============================================================================
// 2. Glyph & Tile Authoring Bank (SYN-022)
// ============================================================================

/// Tonal glyph/tile bank sorted dark-to-light (`SYN-022`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlyphTileBank {
    pub id: String,
    pub name: String,
    pub tile_w: u32,
    pub tile_h: u32,
    /// Sorted dark-to-light bitmaps of length `tile_w * tile_h`, each pixel in `0..=255`.
    pub glyphs: Vec<Vec<u8>>,
}

impl GlyphTileBank {
    /// Construct a `GlyphTileBank` from ASCII art ramp patterns.
    ///
    /// Pixel characters: `'#'` = 255, `'+'` = 128, `'.'` = 0.
    /// Formatting whitespace (`' '`, `'\t'`, `'\r'`, `'\n'`) is ignored.
    /// Resulting glyphs are stably sorted dark-to-light by total ink coverage.
    pub fn from_ascii_ramps(
        id: impl Into<String>,
        name: impl Into<String>,
        tile_w: u32,
        tile_h: u32,
        patterns: &[&str],
    ) -> Result<Self, String> {
        if tile_w == 0
            || tile_h == 0
            || tile_w > MAX_GLYPH_TILE_DIM
            || tile_h > MAX_GLYPH_TILE_DIM
        {
            return Err(format!(
                "Invalid glyph tile dimensions {tile_w}x{tile_h}: expected 1..={MAX_GLYPH_TILE_DIM}"
            ));
        }
        if patterns.is_empty() {
            return Err("GlyphTileBank requires at least one ASCII pattern".into());
        }

        let expected = (tile_w as usize).saturating_mul(tile_h as usize);
        let mut glyphs: Vec<Vec<u8>> = Vec::with_capacity(patterns.len());

        for (p_idx, pat) in patterns.iter().enumerate() {
            let mut bmp = Vec::with_capacity(expected);
            for ch in pat.chars() {
                match ch {
                    '#' => bmp.push(255u8),
                    '+' => bmp.push(128u8),
                    '.' => bmp.push(0u8),
                    ' ' | '\t' | '\r' | '\n' => {}
                    other => {
                        return Err(format!(
                            "Invalid glyph character '{other}' in pattern #{p_idx} (allowed: '#', '+', '.')"
                        ));
                    }
                }
            }
            if bmp.len() != expected {
                return Err(format!(
                    "Glyph pattern #{p_idx} has {} pixels; expected {expected} ({tile_w}x{tile_h})",
                    bmp.len()
                ));
            }
            glyphs.push(bmp);
        }

        // Stable sort dark-to-light by total ink sum.
        glyphs.sort_by_key(|g| g.iter().map(|&v| v as u32).sum::<u32>());

        Ok(Self {
            id: id.into(),
            name: name.into(),
            tile_w,
            tile_h,
            glyphs,
        })
    }

    /// Built-in starter 4x4 tonal block/dot glyph ramp (5 levels dark-to-light).
    pub fn block_ramp_4x4() -> Self {
        Self::from_ascii_ramps(
            "block_ramp_4x4",
            "Block Ramp 4x4",
            4,
            4,
            &[
                "....\n....\n....\n....",
                "....\n.++.\n.++.\n....",
                "....\n.##.\n.##.\n....",
                ".++.\n####\n####\n.++.",
                "####\n####\n####\n####",
            ],
        )
        .expect("built-in 4x4 glyph ramp is valid")
    }

    /// Deterministic tonal glyph/tile mosaic renderer.
    ///
    /// Computes each cell's average Rec.709 luminance (`0.2126*R + 0.7152*G + 0.0722*B`),
    /// maps it to the corresponding dark-to-light glyph tile, blends `bg -> fg` by each
    /// glyph pixel value (`0..=255`), and preserves source alpha.
    pub fn render_glyph_mosaic(
        &self,
        src_rgba: &[u8],
        w: u32,
        h: u32,
        fg: [u8; 3],
        bg: [u8; 3],
    ) -> Vec<u8> {
        let wi = w as usize;
        let hi = h as usize;
        let n = wi.saturating_mul(hi);
        if n == 0 {
            return Vec::new();
        }
        if src_rgba.len() < n * 4
            || self.glyphs.is_empty()
            || self.tile_w == 0
            || self.tile_h == 0
        {
            let mut fallback = vec![0u8; n * 4];
            let copy_len = src_rgba.len().min(fallback.len());
            fallback[..copy_len].copy_from_slice(&src_rgba[..copy_len]);
            return fallback;
        }

        let tw = self.tile_w as usize;
        let th = self.tile_h as usize;
        let num_glyphs = self.glyphs.len();
        let max_g = (num_glyphs - 1) as f32;
        let mut out = vec![0u8; n * 4];

        let cols = wi.div_ceil(tw);
        let rows = hi.div_ceil(th);

        // Precompute selected glyph index per cell in parallel, then stamp deterministically.
        let cell_indices: Vec<usize> = (0..(rows * cols))
            .into_par_iter()
            .map(|cell_i| {
                let cy = cell_i / cols;
                let cx = cell_i % cols;
                let y0 = cy * th;
                let x0 = cx * tw;
                let y1 = (y0 + th).min(hi);
                let x1 = (x0 + tw).min(wi);

                let mut luma_sum = 0.0f64;
                let mut count = 0u32;
                for y in y0..y1 {
                    let row_off = y * wi;
                    for x in x0..x1 {
                        let p = (row_off + x) * 4;
                        let r = src_rgba[p] as f64 * (1.0 / 255.0);
                        let g = src_rgba[p + 1] as f64 * (1.0 / 255.0);
                        let b = src_rgba[p + 2] as f64 * (1.0 / 255.0);
                        luma_sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                        count += 1;
                    }
                }
                let avg_luma = if count > 0 {
                    (luma_sum / count as f64) as f32
                } else {
                    0.0
                };
                ((finite_guard(avg_luma, 0.0).clamp(0.0, 1.0) * max_g).round() as usize)
                    .min(num_glyphs - 1)
            })
            .collect();

        out.par_chunks_exact_mut(wi * 4)
            .enumerate()
            .for_each(|(y, dst_row)| {
                let cy = y / th;
                let ly = y % th;
                let src_row_off = y * wi * 4;
                for x in 0..wi {
                    let cx = x / tw;
                    let lx = x % tw;
                    let g_idx = cell_indices[cy * cols + cx];
                    let glyph = &self.glyphs[g_idx];
                    let gv = glyph.get(ly * tw + lx).copied().unwrap_or(0) as f32 * (1.0 / 255.0);
                    let inv = 1.0 - gv;
                    let p = x * 4;
                    dst_row[p] = (bg[0] as f32 * inv + fg[0] as f32 * gv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    dst_row[p + 1] = (bg[1] as f32 * inv + fg[1] as f32 * gv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    dst_row[p + 2] = (bg[2] as f32 * inv + fg[2] as f32 * gv)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    dst_row[p + 3] = src_rgba[src_row_off + p + 3];
                }
            });

        out
    }
}

// ============================================================================
// 3. Custom Causal Diffusion Kernel Assets (DSP-08)
// ============================================================================

/// Reusable custom causal error-diffusion kernel asset (`DSP-08`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CausalDiffusionAsset {
    pub id: String,
    pub name: String,
    /// Forward causal taps `(dx, dy, weight)` requiring `dy > 0 || (dy == 0 && dx > 0)`.
    pub taps: Vec<(i32, i32, f32)>,
    pub serpentine: bool,
}

impl CausalDiffusionAsset {
    /// Validate that all taps are strictly causal (`dy > 0 || (dy == 0 && dx > 0)`)
    /// with finite, strictly positive weights.
    pub fn validate(&self) -> Result<(), String> {
        if self.taps.is_empty() {
            return Err("Causal diffusion asset must contain at least one tap".into());
        }
        let mut wsum = 0.0f64;
        for &(dx, dy, weight) in &self.taps {
            if !(dy > 0 || (dy == 0 && dx > 0)) {
                return Err(format!(
                    "Non-causal diffusion tap ({dx}, {dy}): requires dy > 0 or (dy == 0 && dx > 0)"
                ));
            }
            if !weight.is_finite() || weight <= 0.0 {
                return Err(format!(
                    "Invalid diffusion tap weight {weight} at ({dx}, {dy}): must be finite and > 0"
                ));
            }
            wsum += weight as f64;
        }
        if !wsum.is_finite() || wsum <= 1e-6 {
            return Err("Causal diffusion kernel weight sum must be finite and positive".into());
        }
        Ok(())
    }

    /// Parse taps from either `"dx:dy:w, ..."` or `"dx,dy,w; ..."` CSV format.
    pub fn parse_taps_csv(csv: &str) -> Result<Vec<(i32, i32, f32)>, String> {
        let trimmed = csv.trim();
        if trimmed.is_empty() {
            return Err("Diffusion taps CSV is empty".into());
        }
        let colon_mode = trimmed.contains(':');
        let entries: Vec<&str> = if colon_mode {
            trimmed.split([',', ';', '\n']).collect()
        } else {
            trimmed.split([';', '\n']).collect()
        };
        let mut taps = Vec::new();
        for entry in entries {
            let item = entry.trim();
            if item.is_empty() {
                continue;
            }
            let parts: Vec<&str> = if colon_mode {
                item.split(':').map(str::trim).collect()
            } else {
                item.split(',').map(str::trim).collect()
            };
            if parts.len() != 3 {
                return Err(format!(
                    "Invalid tap '{item}': expected 'dx:dy:weight' or 'dx,dy,weight' triplet"
                ));
            }
            let dx = parts[0]
                .parse::<i32>()
                .map_err(|_| format!("Invalid tap dx '{}' in '{item}'", parts[0]))?;
            let dy = parts[1]
                .parse::<i32>()
                .map_err(|_| format!("Invalid tap dy '{}' in '{item}'", parts[1]))?;
            let weight = parts[2]
                .parse::<f32>()
                .map_err(|_| format!("Invalid tap weight '{}' in '{item}'", parts[2]))?;
            if !weight.is_finite() {
                return Err(format!("Non-finite tap weight '{}' in '{item}'", parts[2]));
            }
            taps.push((dx, dy, weight));
        }
        if taps.is_empty() {
            return Err("Diffusion taps CSV contains no valid taps".into());
        }
        Ok(taps)
    }

    /// Construct and validate a `CausalDiffusionAsset` directly from a `"dx:dy:w, ..."` CSV string.
    pub fn from_taps_csv(
        id: impl Into<String>,
        name: impl Into<String>,
        csv: &str,
        serpentine: bool,
    ) -> Result<Self, String> {
        let taps = Self::parse_taps_csv(csv)?;
        let asset = Self {
            id: id.into(),
            name: name.into(),
            taps,
            serpentine,
        };
        asset.validate()?;
        Ok(asset)
    }

    /// Validate and execute this custom causal diffusion kernel on an RGBA8 image.
    pub fn apply(
        &self,
        src_rgba: &[u8],
        w: u32,
        h: u32,
        palette: &CompiledPalette,
    ) -> Result<Vec<u8>, String> {
        self.validate()?;
        apply_custom_causal_diffusion(src_rgba, w, h, palette, &self.taps, self.serpentine)
    }

    /// Built-in starter preset: Floyd-Steinberg causal kernel (`1:0:7, -1:1:3, 0:1:5, 1:1:1`).
    pub fn floyd_steinberg() -> Self {
        Self {
            id: "floyd_steinberg".into(),
            name: "Floyd-Steinberg".into(),
            taps: vec![(1, 0, 7.0), (-1, 1, 3.0), (0, 1, 5.0), (1, 1, 1.0)],
            serpentine: true,
        }
    }

    /// Built-in starter preset: Atkinson 6-tap causal kernel.
    pub fn atkinson() -> Self {
        Self {
            id: "atkinson".into(),
            name: "Atkinson".into(),
            taps: vec![
                (1, 0, 1.0),
                (2, 0, 1.0),
                (-1, 1, 1.0),
                (0, 1, 1.0),
                (1, 1, 1.0),
                (0, 2, 1.0),
            ],
            serpentine: false,
        }
    }
}

// ============================================================================
// 4. Non-Destructive Brush Masks & Regional Routing (SYN-026)
// ============================================================================

/// Semantic brush mode for non-destructive regional routing and vector fields (`SYN-026`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BrushMode {
    #[default]
    DitherMask,
    EffectMask,
    Density,
    Direction,
    Erase,
}

/// Resolution-independent stroke control point in normalized `[0..1]` canvas coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BrushPoint {
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
}

/// Single vector brush stroke stored non-destructively for resolution-independent replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrushStroke {
    pub id: u64,
    pub mode: BrushMode,
    pub radius_px: f32,
    pub hardness: f32,
    pub opacity: f32,
    pub value: f32,
    pub points: Vec<BrushPoint>,
}

/// Non-destructive stroke history layer with undo/redo and deterministic rasterization (`SYN-026`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NonDestructiveBrushLayer {
    pub strokes: Vec<BrushStroke>,
    pub undone: Vec<BrushStroke>,
}

/// Smooth anti-aliased radial brush falloff with C1 continuity.
#[inline]
fn brush_falloff(dist: f32, radius: f32, hardness: f32) -> f32 {
    let r = radius.max(0.5);
    let outer = r + 0.5;
    if dist >= outer {
        return 0.0;
    }
    let inner = (r * hardness).min(r - 0.5).max(0.0);
    if dist <= inner {
        return 1.0;
    }
    let u = ((outer - dist) / (outer - inner).max(1e-5)).clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// Compute tight clamped integer pixel bounding box `[x0..x1, y0..y1]` for a set of stroke points.
fn stroke_pixel_bounds(
    points: &[BrushPoint],
    w: u32,
    h: u32,
    max_radius: f32,
) -> Option<(usize, usize, usize, usize)> {
    if points.is_empty() || w == 0 || h == 0 {
        return None;
    }
    let wf = w as f32;
    let hf = h as f32;
    let pad = max_radius.max(0.5) + 1.5;

    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for pt in points {
        let px = finite_guard(pt.x, 0.0) * wf;
        let py = finite_guard(pt.y, 0.0) * hf;
        min_x = min_x.min(px);
        max_x = max_x.max(px);
        min_y = min_y.min(py);
        max_y = max_y.max(py);
    }

    let x0_f = (min_x - pad).floor();
    let x1_f = (max_x + pad).ceil();
    let y0_f = (min_y - pad).floor();
    let y1_f = (max_y + pad).ceil();

    if x1_f <= 0.0 || x0_f >= wf || y1_f <= 0.0 || y0_f >= hf {
        return None;
    }
    let x0 = x0_f.max(0.0) as usize;
    let x1 = (x1_f.min(wf) as usize).min(w as usize);
    let y0 = y0_f.max(0.0) as usize;
    let y1 = (y1_f.min(hf) as usize).min(h as usize);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    Some((x0, x1, y0, y1))
}

/// Rasterize one stroke's anti-aliased capsule coverage into a local bounding-box slice `[0..1]`.
/// Uses per-stroke peak coverage so adjacent segments never double-stamp at stroke joints.
fn rasterize_stroke_capsule_coverage(
    stroke: &BrushStroke,
    w: u32,
    h: u32,
) -> Option<(usize, usize, usize, usize, Vec<f32>)> {
    if stroke.points.is_empty() || w == 0 || h == 0 {
        return None;
    }
    let base_radius = finite_guard(stroke.radius_px, 8.0).max(0.5);
    let hardness = finite_guard(stroke.hardness, 0.5).clamp(0.0, 1.0);
    let (bx0, bx1, by0, by1) = stroke_pixel_bounds(&stroke.points, w, h, base_radius)?;
    let bw = bx1 - bx0;
    let bh = by1 - by0;
    let mut cov = vec![0.0f32; bw * bh];

    let wf = w as f32;
    let hf = h as f32;
    let pad = base_radius + 1.5;

    if stroke.points.len() == 1 {
        let pt = stroke.points[0];
        let ax = finite_guard(pt.x, 0.0) * wf;
        let ay = finite_guard(pt.y, 0.0) * hf;
        let pr = finite_guard(pt.pressure, 1.0).clamp(0.0, 1.0);
        if pr <= 1e-6 {
            return None;
        }
        let r = (base_radius * (0.25 + 0.75 * pr)).max(0.5);
        for y in by0..by1 {
            let py = y as f32 + 0.5;
            let row = (y - by0) * bw;
            for x in bx0..bx1 {
                let px = x as f32 + 0.5;
                let dist = (px - ax).hypot(py - ay);
                let c = brush_falloff(dist, r, hardness) * pr;
                let dst = &mut cov[row + (x - bx0)];
                if c > *dst {
                    *dst = c;
                }
            }
        }
        return Some((bx0, bx1, by0, by1, cov));
    }

    for seg in stroke.points.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let ax = finite_guard(a.x, 0.0) * wf;
        let ay = finite_guard(a.y, 0.0) * hf;
        let bx = finite_guard(b.x, 0.0) * wf;
        let by = finite_guard(b.y, 0.0) * hf;
        let p0 = finite_guard(a.pressure, 1.0).clamp(0.0, 1.0);
        let p1 = finite_guard(b.pressure, 1.0).clamp(0.0, 1.0);
        if p0 <= 1e-6 && p1 <= 1e-6 {
            continue;
        }

        let sx0_f = (ax.min(bx) - pad).floor();
        let sx1_f = (ax.max(bx) + pad).ceil();
        let sy0_f = (ay.min(by) - pad).floor();
        let sy1_f = (ay.max(by) + pad).ceil();
        if sx1_f <= bx0 as f32 || sx0_f >= bx1 as f32 || sy1_f <= by0 as f32 || sy0_f >= by1 as f32 {
            continue;
        }
        let sx0 = (sx0_f.max(bx0 as f32) as usize).clamp(bx0, bx1);
        let sx1 = (sx1_f.min(bx1 as f32) as usize).clamp(bx0, bx1);
        let sy0 = (sy0_f.max(by0 as f32) as usize).clamp(by0, by1);
        let sy1 = (sy1_f.min(by1 as f32) as usize).clamp(by0, by1);

        let dx = bx - ax;
        let dy = by - ay;
        let len_sq = dx * dx + dy * dy;

        for y in sy0..sy1 {
            let py = y as f32 + 0.5;
            let row = (y - by0) * bw;
            for x in sx0..sx1 {
                let px = x as f32 + 0.5;
                let t = if len_sq <= 1e-8 {
                    0.0
                } else {
                    (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
                };
                let cx = ax + t * dx;
                let cy = ay + t * dy;
                let pr = p0 + (p1 - p0) * t;
                let r = (base_radius * (0.25 + 0.75 * pr)).max(0.5);
                let dist = (px - cx).hypot(py - cy);
                let c = brush_falloff(dist, r, hardness) * pr;
                let dst = &mut cov[row + (x - bx0)];
                if c > *dst {
                    *dst = c;
                }
            }
        }
    }

    Some((bx0, bx1, by0, by1, cov))
}

impl NonDestructiveBrushLayer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a new stroke and clear the redo stack.
    pub fn push_stroke(&mut self, stroke: BrushStroke) {
        self.strokes.push(stroke);
        self.undone.clear();
    }

    /// Undo the most recent stroke; returns `true` if a stroke was undone.
    pub fn undo(&mut self) -> bool {
        if let Some(stroke) = self.strokes.pop() {
            self.undone.push(stroke);
            true
        } else {
            false
        }
    }

    /// Redo the most recently undone stroke; returns `true` if a stroke was restored.
    pub fn redo(&mut self) -> bool {
        if let Some(stroke) = self.undone.pop() {
            self.strokes.push(stroke);
            true
        } else {
            false
        }
    }

    /// Remove all active and undone strokes.
    pub fn clear(&mut self) {
        self.strokes.clear();
        self.undone.clear();
    }

    /// Deterministically rasterize strokes into a `[0..1]` anti-aliased `ScalarField` mask.
    ///
    /// - When `filter_mode` is `Some(mode)` (where `mode != BrushMode::Erase`), strokes matching
    ///   `mode` paint onto the mask and subsequent `BrushMode::Erase` strokes smoothly subtract.
    /// - When `filter_mode` is `Some(BrushMode::Erase)`, only `Erase` stroke coverage is rasterized positively.
    /// - When `filter_mode` is `None`, all scalar modes (`DitherMask`, `EffectMask`, `Density`) paint
    ///   and `Erase` smoothly subtracts (`Direction` strokes are reserved for `rasterize_direction_field`).
    pub fn rasterize_mask(&self, w: u32, h: u32, filter_mode: Option<BrushMode>) -> ScalarField {
        let mut field = ScalarField::constant(w, h, 0.0);
        if w == 0 || h == 0 || self.strokes.is_empty() {
            return field;
        }
        let wi = w as usize;

        for stroke in &self.strokes {
            let is_erase_op = match filter_mode {
                Some(BrushMode::Erase) => {
                    if stroke.mode != BrushMode::Erase {
                        continue;
                    }
                    false
                }
                Some(target) => {
                    if stroke.mode == target {
                        false
                    } else if stroke.mode == BrushMode::Erase {
                        true
                    } else {
                        continue;
                    }
                }
                None => match stroke.mode {
                    BrushMode::Direction => continue,
                    BrushMode::Erase => true,
                    BrushMode::DitherMask | BrushMode::EffectMask | BrushMode::Density => false,
                },
            };

            let opacity = finite_guard(stroke.opacity, 1.0).clamp(0.0, 1.0);
            if opacity <= 1e-6 {
                continue;
            }
            let value = finite_guard(stroke.value, 1.0).clamp(0.0, 1.0);

            let Some((bx0, bx1, by0, by1, cov)) = rasterize_stroke_capsule_coverage(stroke, w, h)
            else {
                continue;
            };
            let bw = bx1 - bx0;

            for y in by0..by1 {
                let dst_row = y * wi;
                let src_row = (y - by0) * bw;
                for x in bx0..bx1 {
                    let c = cov[src_row + (x - bx0)];
                    if c <= 1e-6 {
                        continue;
                    }
                    let eff = (c * opacity).clamp(0.0, 1.0);
                    let idx = dst_row + x;
                    let cur = field.data[idx];
                    field.data[idx] = if is_erase_op {
                        let erase_strength = (eff * value).clamp(0.0, 1.0);
                        (cur * (1.0 - erase_strength)).clamp(0.0, 1.0)
                    } else {
                        (cur * (1.0 - eff) + value * eff).clamp(0.0, 1.0)
                    };
                }
            }
        }

        field
    }

    /// Compute normalized tangent direction vectors `[tx, ty]` painted along `BrushMode::Direction` strokes.
    ///
    /// Unpainted pixels return `[0.0, 0.0]`; painted pixels return unit-length `[tx, ty]` tangents.
    /// Subsequent `BrushMode::Erase` strokes smoothly clear previously painted directions.
    pub fn rasterize_direction_field(&self, w: u32, h: u32) -> Vec<[f32; 2]> {
        let wi = w as usize;
        let hi = h as usize;
        let n = wi.saturating_mul(hi);
        let mut field = vec![[0.0f32, 0.0f32]; n];
        if n == 0 || self.strokes.is_empty() {
            return field;
        }

        let wf = w as f32;
        let hf = h as f32;

        for stroke in &self.strokes {
            let opacity = finite_guard(stroke.opacity, 1.0).clamp(0.0, 1.0);
            if opacity <= 1e-6 {
                continue;
            }

            if stroke.mode == BrushMode::Erase {
                let value = finite_guard(stroke.value, 1.0).clamp(0.0, 1.0);
                let Some((bx0, bx1, by0, by1, cov)) =
                    rasterize_stroke_capsule_coverage(stroke, w, h)
                else {
                    continue;
                };
                let bw = bx1 - bx0;
                for y in by0..by1 {
                    let dst_row = y * wi;
                    let src_row = (y - by0) * bw;
                    for x in bx0..bx1 {
                        let c = cov[src_row + (x - bx0)];
                        if c <= 1e-6 {
                            continue;
                        }
                        let keep = (1.0 - (c * opacity * value).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                        let v = &mut field[dst_row + x];
                        v[0] *= keep;
                        v[1] *= keep;
                    }
                }
                continue;
            }

            if stroke.mode != BrushMode::Direction || stroke.points.len() < 2 {
                continue;
            }

            let base_radius = finite_guard(stroke.radius_px, 8.0).max(0.5);
            let hardness = finite_guard(stroke.hardness, 0.5).clamp(0.0, 1.0);
            let Some((bx0, bx1, by0, by1)) =
                stroke_pixel_bounds(&stroke.points, w, h, base_radius)
            else {
                continue;
            };
            let bw = bx1 - bx0;
            let bh = by1 - by0;
            let pad = base_radius + 1.5;

            let mut sum_dir = vec![[0.0f32, 0.0f32]; bw * bh];
            let mut max_cov = vec![0.0f32; bw * bh];

            for seg in stroke.points.windows(2) {
                let a = seg[0];
                let b = seg[1];
                let ax = finite_guard(a.x, 0.0) * wf;
                let ay = finite_guard(a.y, 0.0) * hf;
                let bx = finite_guard(b.x, 0.0) * wf;
                let by = finite_guard(b.y, 0.0) * hf;
                let dx = bx - ax;
                let dy = by - ay;
                let seg_len = dx.hypot(dy);
                if seg_len <= 1e-6 {
                    continue;
                }
                let tx = dx / seg_len;
                let ty = dy / seg_len;

                let p0 = finite_guard(a.pressure, 1.0).clamp(0.0, 1.0);
                let p1 = finite_guard(b.pressure, 1.0).clamp(0.0, 1.0);
                if p0 <= 1e-6 && p1 <= 1e-6 {
                    continue;
                }

                let sx0_f = (ax.min(bx) - pad).floor();
                let sx1_f = (ax.max(bx) + pad).ceil();
                let sy0_f = (ay.min(by) - pad).floor();
                let sy1_f = (ay.max(by) + pad).ceil();
                if sx1_f <= bx0 as f32
                    || sx0_f >= bx1 as f32
                    || sy1_f <= by0 as f32
                    || sy0_f >= by1 as f32
                {
                    continue;
                }
                let sx0 = (sx0_f.max(bx0 as f32) as usize).clamp(bx0, bx1);
                let sx1 = (sx1_f.min(bx1 as f32) as usize).clamp(bx0, bx1);
                let sy0 = (sy0_f.max(by0 as f32) as usize).clamp(by0, by1);
                let sy1 = (sy1_f.min(by1 as f32) as usize).clamp(by0, by1);

                let len_sq = seg_len * seg_len;
                for y in sy0..sy1 {
                    let py = y as f32 + 0.5;
                    let row = (y - by0) * bw;
                    for x in sx0..sx1 {
                        let px = x as f32 + 0.5;
                        let t = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
                        let cx = ax + t * dx;
                        let cy = ay + t * dy;
                        let pr = p0 + (p1 - p0) * t;
                        let r = (base_radius * (0.25 + 0.75 * pr)).max(0.5);
                        let dist = (px - cx).hypot(py - cy);
                        let c = brush_falloff(dist, r, hardness) * pr;
                        if c <= 1e-6 {
                            continue;
                        }
                        let li = row + (x - bx0);
                        sum_dir[li][0] += tx * c;
                        sum_dir[li][1] += ty * c;
                        if c > max_cov[li] {
                            max_cov[li] = c;
                        }
                    }
                }
            }

            for y in by0..by1 {
                let dst_row = y * wi;
                let src_row = (y - by0) * bw;
                for x in bx0..bx1 {
                    let li = src_row + (x - bx0);
                    let c = max_cov[li];
                    if c <= 1e-6 {
                        continue;
                    }
                    let [sx, sy] = sum_dir[li];
                    let smag = sx.hypot(sy);
                    if smag <= 1e-6 {
                        continue;
                    }
                    let stx = sx / smag;
                    let sty = sy / smag;
                    let eff = (c * opacity).clamp(0.0, 1.0);
                    let dst = &mut field[dst_row + x];
                    dst[0] = dst[0] * (1.0 - eff) + stx * eff;
                    dst[1] = dst[1] * (1.0 - eff) + sty * eff;
                }
            }
        }

        // Normalize all non-zero painted direction vectors to exact unit length.
        field.par_iter_mut().for_each(|v| {
            let fx = finite_guard(v[0], 0.0);
            let fy = finite_guard(v[1], 0.0);
            let mag = fx.hypot(fy);
            if mag > 1e-5 {
                v[0] = fx / mag;
                v[1] = fy / mag;
            } else {
                v[0] = 0.0;
                v[1] = 0.0;
            }
        });

        field
    }

    /// Convenience alias for [`apply_regional_blend`].
    pub fn apply_regional_blend(base_rgba: &[u8], fx_rgba: &[u8], mask: &ScalarField) -> Vec<u8> {
        apply_regional_blend(base_rgba, fx_rgba, mask)
    }
}

/// Blend an effect output RGBA8 buffer onto a base RGBA8 buffer using a non-destructive `ScalarField` mask.
///
/// Mask values are clamped to `[0..1]`: `0.0` preserves `base_rgba` bit-identically,
/// `1.0` selects `fx_rgba` bit-identically.
pub fn apply_regional_blend(base_rgba: &[u8], fx_rgba: &[u8], mask: &ScalarField) -> Vec<u8> {
    let n = (mask.width as usize).saturating_mul(mask.height as usize);
    if n == 0 {
        return Vec::new();
    }
    let byte_len = n * 4;
    let mut out = vec![0u8; byte_len];

    if base_rgba.len() >= byte_len && fx_rgba.len() >= byte_len && mask.data.len() >= n {
        out.par_chunks_exact_mut(4)
            .enumerate()
            .for_each(|(i, dst)| {
                let t = finite_guard(mask.data[i], 0.0).clamp(0.0, 1.0);
                let p = i * 4;
                if t <= 0.0 {
                    dst.copy_from_slice(&base_rgba[p..p + 4]);
                } else if t >= 1.0 {
                    dst.copy_from_slice(&fx_rgba[p..p + 4]);
                } else {
                    let inv = 1.0 - t;
                    for c in 0..4 {
                        dst[c] = (base_rgba[p + c] as f32 * inv + fx_rgba[p + c] as f32 * t)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                    }
                }
            });
        return out;
    }

    // Safe fallback when input slices have mismatched lengths.
    for i in 0..n {
        let p = i * 4;
        let has_base = p + 4 <= base_rgba.len();
        let has_fx = p + 4 <= fx_rgba.len();
        let t = finite_guard(mask.data.get(i).copied().unwrap_or(0.0), 0.0).clamp(0.0, 1.0);
        match (has_base, has_fx) {
            (true, true) => {
                let inv = 1.0 - t;
                for c in 0..4 {
                    out[p + c] = (base_rgba[p + c] as f32 * inv + fx_rgba[p + c] as f32 * t)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
            (true, false) => out[p..p + 4].copy_from_slice(&base_rgba[p..p + 4]),
            (false, true) => out[p..p + 4].copy_from_slice(&fx_rgba[p..p + 4]),
            (false, false) => {}
        }
    }

    out
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ColorSpace, PaletteSettings, PaletteSource};

    #[test]
    fn threshold_matrix_csv_rank_norm_and_presets() {
        let m = ThresholdMatrixAsset::from_csv(
            "custom_rect",
            "Custom 3x2",
            "10, 20, 30; 40, 50, 60",
        )
        .expect("valid rectangular CSV");
        assert_eq!((m.width, m.height), (3, 2));
        assert_eq!(m.values.len(), 6);
        for w in m.values.windows(2) {
            assert!(w[0] < w[1], "rank-normalized ascending input must increase strictly");
        }
        for &v in &m.values {
            assert!((0.0..=1.0).contains(&v));
        }

        let pat = m.to_custom_threshold_pattern();
        assert_eq!((pat.width, pat.height), (3, 2));
        assert_eq!(pat.lightness.len(), 6);
        assert!(!pat.auto_use_alpha);

        // Flat square CSV
        let sq = ThresholdMatrixAsset::from_csv("sq", "2x2", "0, 2, 3, 1").expect("square 2x2");
        assert_eq!((sq.width, sq.height), (2, 2));

        // Validation errors
        assert!(ThresholdMatrixAsset::from_csv("e", "e", "").is_err());
        assert!(ThresholdMatrixAsset::from_csv("e", "e", "1, 2, 3").is_err());
        assert!(ThresholdMatrixAsset::from_csv("e", "e", "1, 2; 3").is_err());
        assert!(ThresholdMatrixAsset::from_csv("e", "e", "1, NaN; 3, 4").is_err());

        // Built-in starter presets
        let bayer = ThresholdMatrixAsset::bayer_like_4x4();
        let spiral = ThresholdMatrixAsset::spiral_dot_8x8();
        let hline = ThresholdMatrixAsset::horizontal_line_4x4();
        assert_eq!((bayer.width, bayer.height, bayer.values.len()), (4, 4, 16));
        assert_eq!((spiral.width, spiral.height, spiral.values.len()), (8, 8, 64));
        assert_eq!((hline.width, hline.height, hline.values.len()), (4, 4, 16));
    }

    #[test]
    fn glyph_tile_bank_ascii_parsing_and_mosaic() {
        let bank = GlyphTileBank::from_ascii_ramps(
            "dots2",
            "Dots 2x2",
            2,
            2,
            &["##\n##", "..\n..", ".+\n+."],
        )
        .expect("valid glyph ramp");
        // Sorted dark-to-light: "...." (0) -> ".++." (256) -> "####" (1020)
        assert_eq!(bank.glyphs[0], vec![0, 0, 0, 0]);
        assert_eq!(bank.glyphs[1], vec![0, 128, 128, 0]);
        assert_eq!(bank.glyphs[2], vec![255, 255, 255, 255]);

        // 4x2 image: left 2x2 cell is black, right 2x2 cell is white
        let mut src = vec![0u8; 4 * 2 * 4];
        for y in 0..2 {
            for x in 0..4 {
                let p = (y * 4 + x) * 4;
                let v = if x < 2 { 0 } else { 255 };
                src[p] = v;
                src[p + 1] = v;
                src[p + 2] = v;
                src[p + 3] = 200;
            }
        }
        let fg = [240, 230, 220];
        let bg = [10, 20, 30];
        let out = bank.render_glyph_mosaic(&src, 4, 2, fg, bg);
        assert_eq!(&out[0..4], &[10, 20, 30, 200]);
        assert_eq!(&out[8..12], &[240, 230, 220, 200]);
    }

    #[test]
    fn causal_diffusion_asset_parse_validate_and_apply() {
        let taps = CausalDiffusionAsset::parse_taps_csv("1:0:7, -1:1:3, 0:1:5, 1:1:1")
            .expect("valid FS taps");
        assert_eq!(taps.len(), 4);

        let asset = CausalDiffusionAsset {
            id: "fs".into(),
            name: "Floyd-Steinberg".into(),
            taps,
            serpentine: true,
        };
        assert!(asset.validate().is_ok());

        let bad_causal = CausalDiffusionAsset {
            id: "bad".into(),
            name: "Bad".into(),
            taps: vec![(-1, 0, 1.0)],
            serpentine: false,
        };
        assert!(bad_causal.validate().is_err());

        let bad_weight = CausalDiffusionAsset {
            id: "badw".into(),
            name: "BadW".into(),
            taps: vec![(1, 0, 0.0)],
            serpentine: false,
        };
        assert!(bad_weight.validate().is_err());

        let mut ps = PaletteSettings::default();
        ps.source = PaletteSource::Custom;
        ps.custom_colors = vec![[0, 0, 0], [255, 255, 255]];
        let pal = CompiledPalette::from_settings(&ps, ColorSpace::Srgb);

        let img = vec![128u8, 128, 128, 255].repeat(8 * 8);
        let out = asset.apply(&img, 8, 8, &pal).expect("apply diffusion");
        assert_eq!(out.len(), 8 * 8 * 4);
    }

    #[test]
    fn brush_layer_undo_redo_mask_direction_and_regional_blend() {
        let mut layer = NonDestructiveBrushLayer::new();
        let paint = BrushStroke {
            id: 1,
            mode: BrushMode::EffectMask,
            radius_px: 6.0,
            hardness: 0.8,
            opacity: 1.0,
            value: 1.0,
            points: vec![
                BrushPoint { x: 0.2, y: 0.5, pressure: 1.0 },
                BrushPoint { x: 0.8, y: 0.5, pressure: 1.0 },
            ],
        };
        layer.push_stroke(paint.clone());
        assert_eq!(layer.strokes.len(), 1);
        assert!(layer.undo());
        assert_eq!(layer.strokes.len(), 0);
        assert!(layer.redo());
        assert_eq!(layer.strokes.len(), 1);

        let mask = layer.rasterize_mask(32, 32, Some(BrushMode::EffectMask));
        let center = mask.data[16 * 32 + 16];
        let corner = mask.data[0];
        assert!(center > 0.95, "center of stroke should be fully painted, got {center}");
        assert_eq!(corner, 0.0, "corner outside stroke should remain 0.0");

        // Erase center
        layer.push_stroke(BrushStroke {
            id: 2,
            mode: BrushMode::Erase,
            radius_px: 4.0,
            hardness: 1.0,
            opacity: 1.0,
            value: 1.0,
            points: vec![BrushPoint { x: 0.5, y: 0.5, pressure: 1.0 }],
        });
        let erased = layer.rasterize_mask(32, 32, Some(BrushMode::EffectMask));
        assert!(erased.data[16 * 32 + 16] < 0.05, "erased center should drop near 0");

        // Direction stroke along +X
        layer.push_stroke(BrushStroke {
            id: 3,
            mode: BrushMode::Direction,
            radius_px: 5.0,
            hardness: 0.8,
            opacity: 1.0,
            value: 1.0,
            points: vec![
                BrushPoint { x: 0.2, y: 0.25, pressure: 1.0 },
                BrushPoint { x: 0.8, y: 0.25, pressure: 1.0 },
            ],
        });
        let dir = layer.rasterize_direction_field(32, 32);
        let d_mid = dir[8 * 32 + 16];
        assert!((d_mid[0] - 1.0).abs() < 1e-3 && d_mid[1].abs() < 1e-3);
        assert_eq!(dir[31 * 32 + 31], [0.0, 0.0]);

        // Regional blend identity checks
        let base = vec![10u8, 20, 30, 255].repeat(32 * 32);
        let fx = vec![210u8, 220, 230, 255].repeat(32 * 32);
        let blended = apply_regional_blend(&base, &fx, &mask);
        assert_eq!(&blended[0..4], &[10, 20, 30, 255]);
        let mid_p = (16 * 32 + 16) * 4;
        assert_eq!(&blended[mid_p..mid_p + 4], &[210, 220, 230, 255]);

        layer.clear();
        assert!(layer.strokes.is_empty() && layer.undone.is_empty());
    }
}
