// SPDX-License-Identifier: GPL-3.0-or-later
//! HUD, Glyph-Aware Corruption, Procedural Diagnostic Graphics & Fragment Reveal
//! (`G-023`, `G-024`, §14, `GLT-039`, `GLT-040`, `GLT-074`).
//!
//! - `scramble_text_clusters`: Grapheme/cluster-aware Unicode text substitution (combining marks,
//!   Hebrew/Arabic RTL diacritics, ZWJ sequences, variation selectors never split; original `&str`
//!   never mutated; `scramble`, `binary`, `hex`, `reveal` modes).
//! - `apply_glyph_damage`: Transient text rendering via `compositor::render_text_rgba` in
//!   `preserve_layout` / `reflow` mode + outline displacement + alpha-respecting glyph-strip
//!   fragmentation and character duplication on raster text/HUD layers.
//! - `apply_diagnostics`: 100% original procedural diagnostic HUD generator covering all 16
//!   §14.3 components plus `hud_bundle`, resolution-scaled via `ref_h`, emitting linear premul
//!   RGBA + HDR `emission_gain` cleanly over transparent or dark scenes.
//! - `apply_fragment_reveal`: Source-alpha-aware deterministic Fragment Reveal / Title Assembly
//!   (Preset D) with exact hidden (`progress <= 0`) and exact pixel-identical settled
//!   (`progress >= 1`, `preserve_final >= 0.5`) endpoints, zero stray black rectangles on
//!   transparent logos, per-region settling displacement/tint/emission, and ghost duplicates.

use crate::compositor::render_text_rgba;
use rayon::prelude::*;

use super::region::{
    build_region_map, scale_ref_px, RegionLayoutKind, RegionLayoutParams, INVALID_REGION_ID,
};
use super::{
    floor_div, hash32, luma709, mix_hash, parse_hex_srgb_linear, sample_palette_linear, signed_f32,
    srgb_u8_to_linear, unit_f32, GlitchFrame, GlitchModuleInstance,
};

// ============================================================================
// 1. Grapheme / Cluster-Aware Unicode Segmentation & Substitution (`GLT-040`)
// ============================================================================

/// Returns `true` if `ch` is a Unicode extending/combining mark, RTL diacritic, variation selector,
/// or emoji modifier that attaches to the preceding base codepoint.
#[inline]
fn is_extending_cluster_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x0300..=0x036F // Combining Diacritical Marks
            | 0x0483..=0x0489 // Cyrillic combining marks
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7 // Hebrew niqqud / cantillation (RTL)
            | 0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED // Arabic harakat / tashkeel (RTL)
            | 0x0730..=0x074A // Syriac points
            | 0x0900..=0x0903
            | 0x093A..=0x094F
            | 0x0951..=0x0957 // Devanagari combining signs
            | 0x1AB0..=0x1AFF // Combining Diacritical Marks Extended
            | 0x1DC0..=0x1DFF // Combining Diacritical Marks Supplement
            | 0x200C // ZWNJ
            | 0x20D0..=0x20FF // Combining Diacritical Marks for Symbols
            | 0xFE00..=0xFE0F // Variation Selectors
            | 0xFE20..=0xFE2F // Combining Half Marks
            | 0x1F3FB..=0x1F3FF // Emoji Fitzpatrick skin-tone modifiers
            | 0xE0100..=0xE01EF // Variation Selectors Supplement
    )
}

/// Segment UTF-8 text into grapheme clusters without splitting combining marks, RTL diacritics,
/// variation selectors, CRLF, or ZWJ sequences (`GLT-040`).
fn segment_grapheme_clusters(text: &str) -> Vec<&str> {
    let mut clusters = Vec::new();
    let mut iter = text.char_indices().peekable();

    while let Some((start_byte, first_ch)) = iter.next() {
        let mut end_byte = start_byte + first_ch.len_utf8();

        // Keep CRLF (`\r\n`) as a single cluster
        if first_ch == '\r' {
            if let Some(&(_, '\n')) = iter.peek() {
                let (nb, nc) = iter.next().unwrap();
                end_byte = nb + nc.len_utf8();
            }
            clusters.push(&text[start_byte..end_byte]);
            continue;
        }

        // Attach following combining marks, variation selectors, and ZWJ-joined sequences
        let mut expect_zwj_next = false;
        while let Some(&(next_byte, next_ch)) = iter.peek() {
            if expect_zwj_next {
                iter.next();
                end_byte = next_byte + next_ch.len_utf8();
                expect_zwj_next = next_ch == '\u{200D}';
            } else if next_ch == '\u{200D}' {
                iter.next();
                end_byte = next_byte + next_ch.len_utf8();
                expect_zwj_next = true;
            } else if is_extending_cluster_char(next_ch) {
                iter.next();
                end_byte = next_byte + next_ch.len_utf8();
            } else {
                break;
            }
        }

        clusters.push(&text[start_byte..end_byte]);
    }

    clusters
}

/// Deterministic grapheme/cluster-aware text substitution (`G-023`, §14.2, `GLT-040`).
///
/// - Never mutates the caller's `&str` — always returns a fresh transient `String`.
/// - Preserves whitespace/newlines and keeps base + combining marks / RTL diacritics / ZWJ
///   sequences atomic so combining marks are never orphaned.
/// - Supports `sub_mode`: `"scramble"`, `"binary"`, `"hex"`, `"reveal"`.
pub fn scramble_text_clusters(
    text: &str,
    alphabet: &str,
    prob: f32,
    sub_mode: &str,
    reveal: f32,
    seed: u32,
) -> String {
    if text.is_empty() {
        return String::new();
    }

    let p = prob.clamp(0.0, 1.0);
    let rev = reveal.clamp(0.0, 1.0);

    // Exact fast path for neutral substitution
    if (sub_mode == "reveal" && rev >= 1.0) || (sub_mode != "reveal" && p <= 0.0) {
        return text.to_string();
    }

    let fallback_alpha = "0123456789ABCDEF#@/%*";
    let alpha_src = if alphabet.is_empty() {
        fallback_alpha
    } else {
        alphabet
    };
    let alpha_clusters: Vec<&str> = segment_grapheme_clusters(alpha_src)
        .into_iter()
        .filter(|c| !c.chars().all(|ch| ch.is_control()))
        .collect();
    let alpha_list: Vec<&str> = if alpha_clusters.is_empty() {
        segment_grapheme_clusters(fallback_alpha)
    } else {
        alpha_clusters
    };

    const HEX_SYMS: [&str; 16] = [
        "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "A", "B", "C", "D", "E", "F",
    ];

    let clusters = segment_grapheme_clusters(text);
    let mut out = String::with_capacity(text.len());

    for (ci, cl) in clusters.iter().enumerate() {
        if cl.chars().all(|ch| ch.is_whitespace() || ch.is_control()) {
            out.push_str(cl);
            continue;
        }

        let r = unit_f32(mix_hash(&[seed, ci as u32, 0x474C_5950]));
        let pick = hash32(mix_hash(&[seed, ci as u32, 0x5355_4253])) as usize;

        match sub_mode {
            "reveal" => {
                if rev <= 0.0 || r >= rev {
                    out.push_str(alpha_list[pick % alpha_list.len()]);
                } else {
                    out.push_str(cl);
                }
            }
            "binary" => {
                if r < p {
                    out.push(if (pick & 1) == 0 { '0' } else { '1' });
                } else {
                    out.push_str(cl);
                }
            }
            "hex" => {
                if r < p {
                    out.push_str(HEX_SYMS[pick & 15]);
                } else {
                    out.push_str(cl);
                }
            }
            // "scramble" (default)
            _ => {
                if r < p {
                    out.push_str(alpha_list[pick % alpha_list.len()]);
                } else {
                    out.push_str(cl);
                }
            }
        }
    }

    out
}

// ============================================================================
// 2. Glyph & HUD Layer Damage (`G-023`, §14.2, `GLT-040`, `GLT-074`)
// ============================================================================

#[inline]
fn over_composite_premul(dst: [f32; 4], src: [f32; 4]) -> [f32; 4] {
    let inv_sa = 1.0 - src[3].clamp(0.0, 1.0);
    [
        src[0] + dst[0] * inv_sa,
        src[1] + dst[1] * inv_sa,
        src[2] + dst[2] * inv_sa,
        (src[3] + dst[3] * inv_sa).clamp(0.0, 1.0),
    ]
}

fn resolve_module_palette(module: &GlitchModuleInstance, fallback: &[[f32; 3]]) -> Vec<[f32; 3]> {
    if !module.palette_srgb.is_empty() {
        module
            .palette_srgb
            .iter()
            .map(|h| parse_hex_srgb_linear(h))
            .collect()
    } else {
        fallback.to_vec()
    }
}

/// Apply glyph-aware text scrambling (via `compositor::render_text_rgba`, never mutating
/// `source_text`) plus alpha-respecting glyph-strip fragmentation, character duplication, and
/// outline displacement on text/HUD layers (`G-023`, §14.2, `GLT-040`, `GLT-074`).
pub fn apply_glyph_damage(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    ref_h: u32,
    source_text: Option<&str>,
) {
    let w = frame.width;
    let h = frame.height;
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    if w == 0 || h == 0 || amount <= 1e-6 {
        return;
    }

    let alphabet = module.str_param("alphabet", "0123456789ABCDEF#@/%*");
    let sub_mode = module.str_param("sub_mode", "scramble");
    let layout_mode = module.str_param("layout_mode", "preserve_layout");
    let param_text = module.str_param("source_text", "");
    let effective_text = source_text
        .filter(|s| !s.is_empty())
        .or_else(|| if param_text.is_empty() { None } else { Some(param_text) });

    let cluster_prob = module.param("cluster_prob", 0.18).clamp(0.0, 1.0);
    let cadence = module.param("cadence_frames", 2.0).round().max(1.0) as i64;
    let dup_prob = module.param("dup_prob", 0.15).clamp(0.0, 1.0);
    let dup_dx = scale_ref_px(module.param("dup_dx", 6.0), h, ref_h);
    let dup_dy = scale_ref_px(module.param("dup_dy", 1.0), h, ref_h);
    let frag_size = scale_ref_px(module.param("frag_size", 8.0), h, ref_h).max(1.0);
    let outline_dx = scale_ref_px(module.param("outline_dx", 0.0), h, ref_h);
    let outline_dy = scale_ref_px(module.param("outline_dy", 0.0), h, ref_h);
    let reveal_progress = module.param("reveal_progress", 1.0).clamp(0.0, 1.0);
    let stagger_frames = module.param("stagger_frames", 0.0).max(0.0);

    let g_epoch = mix_hash(&[epoch, floor_div(clock_f, cadence) as u32, 0x474C_5945]);
    let wi = w as usize;
    let hi = h as usize;

    // 1. Editable source text path: cluster-aware transient render (NEVER mutates original text!)
    if let Some(txt) = effective_text {
        let scrambled = scramble_text_clusters(
            txt,
            alphabet,
            cluster_prob * amount,
            sub_mode,
            reveal_progress,
            mix_hash(&[mod_seed, g_epoch, 0x5458_5453]),
        );

        let text_size = module
            .params
            .get("text_size_px")
            .copied()
            .filter(|v| v.is_finite() && *v > 1.0)
            .map(|v| scale_ref_px(v, h, ref_h).max(7.0))
            .unwrap_or_else(|| scale_ref_px(42.0, h, ref_h).clamp(7.0, (h as f32 * 0.45).max(7.0)));

        // Reflow mode explicitly varies tracking/layout slightly vs strict preserve_layout
        let tracking = if layout_mode == "reflow" {
            signed_f32(mix_hash(&[mod_seed, g_epoch, 0x5246_4C57])) * scale_ref_px(4.0, h, ref_h)
        } else {
            0.0
        };

        let pal = resolve_module_palette(module, &[[0.88, 0.94, 1.0], [0.02, 0.72, 0.85]]);
        let fill_lin = pal[0];
        let out_lin = if pal.len() > 1 { pal[1] } else { [0.02, 0.72, 0.85] };

        let to_u8 = |lin: f32| -> u8 { super::linear_to_srgb_u8(lin) };
        let fill_rgba = [to_u8(fill_lin[0]), to_u8(fill_lin[1]), to_u8(fill_lin[2]), 255];

        // Optional displaced outline pass before main glyph fill
        if outline_dx.abs() > 0.25 || outline_dy.abs() > 0.25 {
            let outline_px = scale_ref_px(2.0, h, ref_h).clamp(1.0, 6.0);
            let out_rgba = [to_u8(out_lin[0]), to_u8(out_lin[1]), to_u8(out_lin[2]), 220];
            let outline_buf = render_text_rgba(
                w,
                h,
                &scrambled,
                text_size,
                [0, 0, 0, 0],
                "center",
                tracking,
                1.25,
                outline_px,
                out_rgba,
                0.0,
                [0, 0, 0, 0],
            );
            let odx = outline_dx.round() as i32;
            let ody = outline_dy.round() as i32;
            for y in 0..hi {
                let sy = y as i32 - ody;
                if sy < 0 || sy >= hi as i32 {
                    continue;
                }
                for x in 0..wi {
                    let sx = x as i32 - odx;
                    if sx < 0 || sx >= wi as i32 {
                        continue;
                    }
                    let si = (sy as usize * wi + sx as usize) * 4;
                    let sa = outline_buf[si + 3] as f32 / 255.0 * amount;
                    if sa <= 1e-4 {
                        continue;
                    }
                    let src_px = [
                        srgb_u8_to_linear(outline_buf[si]) * sa,
                        srgb_u8_to_linear(outline_buf[si + 1]) * sa,
                        srgb_u8_to_linear(outline_buf[si + 2]) * sa,
                        sa,
                    ];
                    let di = y * wi + x;
                    frame.rgba[di] = over_composite_premul(frame.rgba[di], src_px);
                    frame.damage_mask[di] = frame.damage_mask[di].max(sa);
                }
            }
        }

        let text_buf = render_text_rgba(
            w,
            h,
            &scrambled,
            text_size,
            fill_rgba,
            "center",
            tracking,
            1.25,
            0.0,
            [0, 0, 0, 0],
            0.0,
            [0, 0, 0, 0],
        );
        for i in 0..(wi * hi) {
            let o = i * 4;
            let sa = text_buf[o + 3] as f32 / 255.0 * amount;
            if sa <= 1e-4 {
                continue;
            }
            let src_px = [
                srgb_u8_to_linear(text_buf[o]) * sa,
                srgb_u8_to_linear(text_buf[o + 1]) * sa,
                srgb_u8_to_linear(text_buf[o + 2]) * sa,
                sa,
            ];
            frame.rgba[i] = over_composite_premul(frame.rgba[i], src_px);
            frame.damage_mask[i] = frame.damage_mask[i].max(sa);
        }
    }

    // 2. Alpha-respecting glyph-strip fragmentation, character duplication & raster outline shift
    let strip_h = (frag_size.round() as u32).clamp(1, h);
    let cell_w = (strip_h * 2).clamp(4, w.max(4));
    let cell_h = (strip_h * 2).clamp(4, h.max(4));
    let orig = frame.rgba.clone();
    let dup_dx_i = dup_dx.round() as i32;
    let dup_dy_i = dup_dy.round() as i32;
    let odx_i = outline_dx.round() as i32;
    let ody_i = outline_dy.round() as i32;
    let do_raster_outline = effective_text.is_none() && (odx_i != 0 || ody_i != 0);
    let pal = resolve_module_palette(module, &[[0.02, 0.72, 0.85], [0.95, 0.20, 0.30]]);

    for y in 0..hi {
        let strip_idx = (y as u32) / strip_h;
        let stagger_shift = if stagger_frames > 0.5 {
            ((clock_f + (strip_idx as i64)) / cadence) as u32
        } else {
            g_epoch
        };
        let strip_hit = unit_f32(mix_hash(&[mod_seed, stagger_shift, strip_idx, 0x4652_4147]))
            < (cluster_prob * amount);
        let strip_dx = if strip_hit {
            (signed_f32(mix_hash(&[mod_seed, stagger_shift, strip_idx, 0x4644_5831]))
                * dup_dx.abs().max(frag_size))
            .round() as i32
        } else {
            0
        };
        let cy = (y as u32) / cell_h;

        for x in 0..wi {
            let idx = y * wi + x;
            let o = orig[idx];

            // Strip fragmentation (respects alpha cleanly: zero alpha outside bounds stays transparent)
            let mut cur = if strip_hit && strip_dx != 0 {
                let sx = x as i32 - strip_dx;
                if sx >= 0 && sx < wi as i32 {
                    let spx = orig[y * wi + sx as usize];
                    if spx[3] > 1e-4 || o[3] > 1e-4 {
                        frame.damage_mask[idx] = frame.damage_mask[idx].max(amount * spx[3].max(o[3]));
                    }
                    [
                        o[0] + (spx[0] - o[0]) * amount,
                        o[1] + (spx[1] - o[1]) * amount,
                        o[2] + (spx[2] - o[2]) * amount,
                        o[3] + (spx[3] - o[3]) * amount,
                    ]
                } else {
                    o
                }
            } else {
                o
            };

            // Character duplication ghost pass (strictly alpha-respecting!)
            if dup_prob > 1e-5 && (dup_dx_i != 0 || dup_dy_i != 0) {
                let cx = (x as u32) / cell_w;
                if unit_f32(mix_hash(&[mod_seed, g_epoch, cx, cy, 0x4455_5047])) < dup_prob {
                    let sx = x as i32 - dup_dx_i;
                    let sy = y as i32 - dup_dy_i;
                    if sx >= 0 && sx < wi as i32 && sy >= 0 && sy < hi as i32 {
                        let gpx = orig[sy as usize * wi + sx as usize];
                        if gpx[3] > 1e-4 {
                            let ga = gpx[3] * 0.55 * amount;
                            let tint = pal[0];
                            let ghost = [
                                (gpx[0] / gpx[3] * 0.5 + tint[0] * 0.5) * ga,
                                (gpx[1] / gpx[3] * 0.5 + tint[1] * 0.5) * ga,
                                (gpx[2] / gpx[3] * 0.5 + tint[2] * 0.5) * ga,
                                ga,
                            ];
                            cur = over_composite_premul(cur, ghost);
                            frame.damage_mask[idx] = frame.damage_mask[idx].max(ga);
                        }
                    }
                }
            }

            // Raster outline displacement echo (detects alpha edges on imported HUD/logos)
            if do_raster_outline {
                let sx = x as i32 - odx_i;
                let sy = y as i32 - ody_i;
                if sx >= 0 && sx < wi as i32 && sy >= 0 && sy < hi as i32 {
                    let su = sx as usize;
                    let sv = sy as usize;
                    let center_a = orig[sv * wi + su][3];
                    if center_a > 0.15 {
                        let left_a = if su > 0 { orig[sv * wi + su - 1][3] } else { 0.0 };
                        let right_a = if su + 1 < wi { orig[sv * wi + su + 1][3] } else { 0.0 };
                        let up_a = if sv > 0 { orig[(sv - 1) * wi + su][3] } else { 0.0 };
                        let down_a = if sv + 1 < hi { orig[(sv + 1) * wi + su][3] } else { 0.0 };
                        let is_edge = left_a < 0.1 || right_a < 0.1 || up_a < 0.1 || down_a < 0.1;
                        if is_edge && cur[3] < 0.5 {
                            let ea = center_a * 0.85 * amount;
                            let col = pal[0];
                            let edge_px = [col[0] * ea, col[1] * ea, col[2] * ea, ea];
                            cur = over_composite_premul(cur, edge_px);
                            frame.damage_mask[idx] = frame.damage_mask[idx].max(ea);
                        }
                    }
                }
            }

            frame.rgba[idx] = cur;
        }
    }
}

// ============================================================================
// 3. Procedural Diagnostic Graphics (`G-023`, §14.3, 16 Components + Bundle)
// ============================================================================

/// Minimal self-contained 5x7 crisp bitmap glyphs for procedural HUD labels (zero licensed assets).
fn diag_glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '%' => [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        ' ' => [0x00; 7],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

struct DiagCanvas<'a> {
    frame: &'a mut GlitchFrame,
    amount: f32,
    emission_gain: f32,
}

impl<'a> DiagCanvas<'a> {
    #[inline]
    fn plot(&mut self, x: i32, y: i32, rgb: [f32; 3], alpha: f32) {
        let w = self.frame.width as i32;
        let h = self.frame.height as i32;
        if x < 0 || y < 0 || x >= w || y >= h {
            return;
        }
        let a = (alpha * self.amount).clamp(0.0, 1.0);
        if a <= 1e-4 {
            return;
        }
        let idx = (y as usize) * (self.frame.width as usize) + (x as usize);
        let src = [rgb[0] * a, rgb[1] * a, rgb[2] * a, a];
        self.frame.rgba[idx] = over_composite_premul(self.frame.rgba[idx], src);
        let eg = self.emission_gain.max(0.0) * a;
        if eg > 1e-4 {
            self.frame.emission[idx][0] += rgb[0] * eg;
            self.frame.emission[idx][1] += rgb[1] * eg;
            self.frame.emission[idx][2] += rgb[2] * eg;
        }
        self.frame.damage_mask[idx] = self.frame.damage_mask[idx].max(a);
    }

    fn fill_rect(&mut self, x0: i32, y0: i32, rw: i32, rh: i32, rgb: [f32; 3], alpha: f32) {
        if rw <= 0 || rh <= 0 {
            return;
        }
        let cx0 = x0.max(0);
        let cy0 = y0.max(0);
        let cx1 = (x0 + rw).min(self.frame.width as i32);
        let cy1 = (y0 + rh).min(self.frame.height as i32);
        for y in cy0..cy1 {
            for x in cx0..cx1 {
                self.plot(x, y, rgb, alpha);
            }
        }
    }

    fn stroke_rect(
        &mut self,
        x0: i32,
        y0: i32,
        rw: i32,
        rh: i32,
        thick: i32,
        rgb: [f32; 3],
        alpha: f32,
    ) {
        let t = thick.max(1);
        self.fill_rect(x0, y0, rw, t, rgb, alpha);
        self.fill_rect(x0, y0 + rh - t, rw, t, rgb, alpha);
        self.fill_rect(x0, y0 + t, t, (rh - 2 * t).max(0), rgb, alpha);
        self.fill_rect(x0 + rw - t, y0 + t, t, (rh - 2 * t).max(0), rgb, alpha);
    }

    fn draw_line(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        thick: i32,
        rgb: [f32; 3],
        alpha: f32,
    ) {
        let dx = (x1 - x0) as f32;
        let dy = (y1 - y0) as f32;
        let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
        let half = (thick.max(1) - 1) / 2;
        let t = thick.max(1);
        for s in 0..=steps {
            let frac = s as f32 / steps as f32;
            let px = (x0 as f32 + dx * frac).round() as i32;
            let py = (y0 as f32 + dy * frac).round() as i32;
            self.fill_rect(px - half, py - half, t, t, rgb, alpha);
        }
    }

    fn draw_text(
        &mut self,
        x0: i32,
        y0: i32,
        text: &str,
        px_scale: i32,
        rgb: [f32; 3],
        alpha: f32,
    ) {
        let s = px_scale.clamp(1, 16);
        let adv = 6 * s;
        for (ci, ch) in text.chars().enumerate() {
            let gx = x0 + (ci as i32) * adv;
            let bits = diag_glyph_5x7(ch);
            for (r, &row_bits) in bits.iter().enumerate() {
                for c in 0..5 {
                    if (row_bits & (1 << (4 - c))) != 0 {
                        self.fill_rect(gx + c * s, y0 + (r as i32) * s, s, s, rgb, alpha);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_diagnostic_component(
    canvas: &mut DiagCanvas<'_>,
    component: &str,
    cx: i32,
    cy: i32,
    size_px: f32,
    thick: i32,
    spacing: i32,
    progress: f32,
    cols: i32,
    rows: i32,
    label: &str,
    primary: [f32; 3],
    secondary: [f32; 3],
    seed: u32,
    epoch: u32,
    clock_f: i64,
) {
    let half = (size_px * 0.5).max(3.0) as i32;
    let bw = (size_px * 1.4).max(8.0) as i32;
    let bh = (size_px * 0.85).max(6.0) as i32;
    let x0 = cx - bw / 2;
    let y0 = cy - bh / 2;
    let text_scale = ((thick as f32 * 0.9).round() as i32).clamp(1, 6);

    match component {
        "crosshair" => {
            let gap = (half / 4).max(2);
            canvas.draw_line(cx - half, cy, cx - gap, cy, thick, primary, 0.95);
            canvas.draw_line(cx + gap, cy, cx + half, cy, thick, primary, 0.95);
            canvas.draw_line(cx, cy - half, cx, cy - gap, thick, primary, 0.95);
            canvas.draw_line(cx, cy + gap, cx, cy + half, thick, primary, 0.95);
            // Center pip + outer ticks
            canvas.fill_rect(cx - thick / 2, cy - thick / 2, thick, thick, secondary, 1.0);
            let tk = (half / 6).max(2);
            let m = (half * 2) / 3;
            canvas.draw_line(cx - m, cy - tk, cx - m, cy + tk, thick.min(2), secondary, 0.75);
            canvas.draw_line(cx + m, cy - tk, cx + m, cy + tk, thick.min(2), secondary, 0.75);
            canvas.draw_line(cx - tk, cy - m, cx + tk, cy - m, thick.min(2), secondary, 0.75);
            canvas.draw_line(cx - tk, cy + m, cx + tk, cy + m, thick.min(2), secondary, 0.75);
        }
        "segmented_ring" => {
            let r_outer = half as f32;
            let r_inner = (r_outer - (thick as f32 * 2.5).max(3.0)).max(1.0);
            let segs = 12usize;
            let active_segs = ((progress * segs as f32).ceil() as usize).min(segs);
            let rot = (clock_f as f32) * 0.04;
            let ri_lim = r_outer.ceil() as i32 + 1;
            for dy in -ri_lim..=ri_lim {
                for dx in -ri_lim..=ri_lim {
                    let r = (dx as f32).hypot(dy as f32);
                    if r >= r_inner && r <= r_outer {
                        let ang = ((dy as f32).atan2(dx as f32) + rot).rem_euclid(std::f32::consts::TAU);
                        let sf = (ang / std::f32::consts::TAU) * segs as f32;
                        let si = (sf.floor() as usize).min(segs - 1);
                        let local = sf - sf.floor();
                        if local > 0.14 && local < 0.86 {
                            let col = if si < active_segs { secondary } else { primary };
                            let a = if si < active_segs { 0.95 } else { 0.35 };
                            canvas.plot(cx + dx, cy + dy, col, a);
                        }
                    }
                }
            }
        }
        "angular_brackets" => {
            let arm = (bh / 4).max(4);
            let chamf = (arm / 2).max(2);
            // Left bracket
            canvas.draw_line(x0 + arm, y0, x0 + chamf, y0, thick, primary, 0.95);
            canvas.draw_line(x0 + chamf, y0, x0, y0 + chamf, thick, primary, 0.95);
            canvas.draw_line(x0, y0 + chamf, x0, y0 + bh - chamf, thick, primary, 0.95);
            canvas.draw_line(x0, y0 + bh - chamf, x0 + chamf, y0 + bh, thick, primary, 0.95);
            canvas.draw_line(x0 + chamf, y0 + bh, x0 + arm, y0 + bh, thick, primary, 0.95);
            // Right bracket
            let rx = x0 + bw;
            canvas.draw_line(rx - arm, y0, rx - chamf, y0, thick, primary, 0.95);
            canvas.draw_line(rx - chamf, y0, rx, y0 + chamf, thick, primary, 0.95);
            canvas.draw_line(rx, y0 + chamf, rx, y0 + bh - chamf, thick, primary, 0.95);
            canvas.draw_line(rx, y0 + bh - chamf, rx - chamf, y0 + bh, thick, primary, 0.95);
            canvas.draw_line(rx - chamf, y0 + bh, rx - arm, y0 + bh, thick, primary, 0.95);
            // Small center-side accent pips
            canvas.fill_rect(x0 - thick * 2, cy - thick, thick, thick * 2, secondary, 0.85);
            canvas.fill_rect(rx + thick, cy - thick, thick, thick * 2, secondary, 0.85);
        }
        "data_grid" => {
            let gc = cols.clamp(2, 32);
            let gr = rows.clamp(2, 32);
            let gap = (spacing / 4).clamp(1, 6);
            let cw = ((bw - gap * (gc - 1)) / gc).max(2);
            let ch = ((bh - gap * (gr - 1)) / gr).max(2);
            for r in 0..gr {
                for c in 0..gc {
                    let gx = x0 + c * (cw + gap);
                    let gy = y0 + r * (ch + gap);
                    let v = unit_f32(mix_hash(&[seed, epoch, c as u32, r as u32, 0x4447_5244]));
                    if v < progress * 0.65 {
                        let col = if v < 0.15 { secondary } else { primary };
                        canvas.fill_rect(gx, gy, cw, ch, col, 0.72);
                    } else {
                        canvas.stroke_rect(gx, gy, cw, ch, 1, primary, 0.35);
                    }
                }
            }
        }
        "progress_bar_h" => {
            let bar_h = (bh / 4).max(thick * 4).max(6);
            let by = cy - bar_h / 2;
            canvas.stroke_rect(x0, by, bw, bar_h, thick, primary, 0.92);
            let pad = thick + 1;
            let inner_w = (bw - 2 * pad).max(1);
            let fill_w = ((inner_w as f32) * progress.clamp(0.0, 1.0)).round() as i32;
            canvas.fill_rect(x0 + pad, by + pad, fill_w, (bar_h - 2 * pad).max(1), secondary, 0.90);
        }
        "progress_bar_v" => {
            let bar_w = (bw / 6).max(thick * 4).max(6);
            let bx = cx - bar_w / 2;
            canvas.stroke_rect(bx, y0, bar_w, bh, thick, primary, 0.92);
            let pad = thick + 1;
            let inner_h = (bh - 2 * pad).max(1);
            let fill_h = ((inner_h as f32) * progress.clamp(0.0, 1.0)).round() as i32;
            canvas.fill_rect(
                bx + pad,
                y0 + bh - pad - fill_h,
                (bar_w - 2 * pad).max(1),
                fill_h,
                secondary,
                0.90,
            );
        }
        "segmented_meter" => {
            let n_segs = cols.clamp(4, 24);
            let gap = (spacing / 3).clamp(1, 6);
            let seg_w = ((bw - gap * (n_segs - 1)) / n_segs).max(2);
            let bar_h = (bh / 3).max(6);
            let by = cy - bar_h / 2;
            let lit = ((progress * n_segs as f32).round() as i32).clamp(0, n_segs);
            for i in 0..n_segs {
                let sx = x0 + i * (seg_w + gap);
                if i < lit {
                    let col = if i >= (n_segs * 3) / 4 { primary } else { secondary };
                    canvas.fill_rect(sx, by, seg_w, bar_h, col, 0.95);
                } else {
                    canvas.stroke_rect(sx, by, seg_w, bar_h, 1, primary, 0.30);
                }
            }
        }
        "line_graph" => {
            canvas.stroke_rect(x0, y0, bw, bh, thick.min(2), primary, 0.65);
            // Midline guide
            canvas.draw_line(x0 + 2, cy, x0 + bw - 2, cy, 1, primary, 0.25);
            let pts = cols.clamp(6, 32);
            let mut prev_pt: Option<(i32, i32)> = None;
            for i in 0..pts {
                let fx = i as f32 / (pts - 1).max(1) as f32;
                let px = x0 + 2 + (fx * (bw - 4).max(1) as f32).round() as i32;
                let phase = fx * 9.0 + (clock_f as f32) * 0.22;
                let n = signed_f32(mix_hash(&[seed, epoch, i as u32, 0x4C47_5250])) * 0.35;
                let amp = (phase.sin() * 0.55 + n).clamp(-0.92, 0.92);
                let py = cy - (amp * (bh as f32 * 0.42)).round() as i32;
                if let Some((lx, ly)) = prev_pt {
                    canvas.draw_line(lx, ly, px, py, thick, secondary, 0.95);
                }
                prev_pt = Some((px, py));
            }
        }
        "numeric_readout" => {
            let pct = (progress * 100.0).clamp(0.0, 999.9);
            let msg = format!("{} {:05.1}%", label, pct);
            let tw = (msg.chars().count() as i32) * 6 * text_scale;
            let th = 7 * text_scale;
            canvas.fill_rect(cx - tw / 2 - 4, cy - th / 2 - 3, tw + 8, th + 6, [0.02, 0.03, 0.05], 0.55);
            canvas.stroke_rect(cx - tw / 2 - 4, cy - th / 2 - 3, tw + 8, th + 6, 1, primary, 0.80);
            canvas.draw_text(cx - tw / 2, cy - th / 2, &msg, text_scale, secondary, 0.98);
        }
        "binary_stream" => {
            let r_cnt = rows.clamp(2, 12);
            let c_cnt = cols.clamp(4, 24);
            let step_y = (7 * text_scale + (spacing / 3).max(2)).max(8);
            let start_y = cy - (r_cnt * step_y) / 2;
            let line_w = c_cnt * 6 * text_scale;
            let start_x = cx - line_w / 2;
            for r in 0..r_cnt {
                let mut line = String::with_capacity(c_cnt as usize);
                for c in 0..c_cnt {
                    let hval = hash32(mix_hash(&[
                        seed,
                        epoch,
                        (r as i64 + clock_f) as u32,
                        c as u32,
                        0x4249_4E53,
                    ]));
                    line.push(if (hval & 1) == 0 { '0' } else { '1' });
                }
                let col = if r == 0 { secondary } else { primary };
                canvas.draw_text(start_x, start_y + r * step_y, &line, text_scale, col, 0.85);
            }
        }
        "warning_label" => {
            let msg = if label.is_empty() { "SIGNAL FAULT" } else { label };
            let tw = ((msg.chars().count() as i32) * 6 * text_scale).max(bw / 2);
            let th = (7 * text_scale + 10).max(16);
            let bx = cx - tw / 2 - 10;
            let by = cy - th / 2;
            let box_w = tw + 20;
            canvas.fill_rect(bx, by, box_w, th, [primary[0] * 0.2, primary[1] * 0.2, primary[2] * 0.2], 0.72);
            canvas.stroke_rect(bx, by, box_w, th, thick, primary, 0.98);
            // Left/right hazard accent stripes
            canvas.fill_rect(bx + 2, by + 2, 4, th - 4, primary, 0.95);
            canvas.fill_rect(bx + box_w - 6, by + 2, 4, th - 4, primary, 0.95);
            canvas.draw_text(cx - tw / 2, cy - (7 * text_scale) / 2, msg, text_scale, secondary, 0.98);
        }
        "status_list" => {
            let items = ["SYNC", "LINK", "BUS", "LOCK"];
            let step_y = (7 * text_scale + 6).max(10);
            let start_y = cy - (items.len() as i32 * step_y) / 2;
            for (i, item) in items.iter().enumerate() {
                let iy = start_y + (i as i32) * step_y;
                let ok = unit_f32(mix_hash(&[seed, epoch, i as u32, 0x5354_4154])) < progress.max(0.25);
                let dot_col = if ok { secondary } else { primary };
                canvas.fill_rect(x0, iy, 5 * text_scale.min(2), 5 * text_scale.min(2), dot_col, 0.95);
                canvas.draw_text(x0 + 10 * text_scale.min(2), iy, item, text_scale, dot_col, 0.90);
                let bar_x = x0 + 42 * text_scale.min(2);
                let bar_w = (bw - 46 * text_scale.min(2)).max(8);
                let fill = ((bar_w as f32) * (if ok { 0.85 } else { 0.25 })).round() as i32;
                canvas.fill_rect(bar_x, iy + 2, fill, (3 * text_scale.min(2)).max(2), dot_col, 0.75);
            }
        }
        "coord_display" => {
            let msg = format!("X:{:04} Y:{:04} P:{:.2}", cx.max(0), cy.max(0), progress);
            let tw = (msg.chars().count() as i32) * 6 * text_scale;
            canvas.draw_text(cx - tw / 2, cy - (7 * text_scale) / 2, &msg, text_scale, secondary, 0.95);
            // Tiny axis triad to the left
            let tx = cx - tw / 2 - 12;
            canvas.draw_line(tx, cy, tx + 8, cy, thick.min(2), primary, 0.90);
            canvas.draw_line(tx, cy, tx, cy - 8, thick.min(2), secondary, 0.90);
        }
        "scrolling_fragments" => {
            let n_lines = rows.clamp(3, 18);
            let step_y = (bh / n_lines).max(3);
            for i in 0..n_lines {
                let row_id = (i as i64 + clock_f) as u32;
                let frac = 0.15 + 0.85 * unit_f32(mix_hash(&[seed, epoch, row_id, 0x5343_524C]));
                let len = (bw as f32 * frac).round() as i32;
                let x_off = (unit_f32(mix_hash(&[seed, epoch, row_id, 0x5343_5832]))
                    * (bw - len).max(0) as f32)
                    .round() as i32;
                let iy = y0 + i * step_y;
                let col = if (row_id & 3) == 0 { secondary } else { primary };
                canvas.fill_rect(x0 + x_off, iy, len.max(2), (step_y / 2).max(1), col, 0.82);
            }
        }
        "corner_markers" => {
            let arm = (bw.min(bh) / 5).max(4);
            // Top-left
            canvas.draw_line(x0, y0, x0 + arm, y0, thick, primary, 0.95);
            canvas.draw_line(x0, y0, x0, y0 + arm, thick, primary, 0.95);
            // Top-right
            canvas.draw_line(x0 + bw - arm, y0, x0 + bw, y0, thick, primary, 0.95);
            canvas.draw_line(x0 + bw, y0, x0 + bw, y0 + arm, thick, primary, 0.95);
            // Bottom-left
            canvas.draw_line(x0, y0 + bh, x0 + arm, y0 + bh, thick, primary, 0.95);
            canvas.draw_line(x0, y0 + bh - arm, x0, y0 + bh, thick, primary, 0.95);
            // Bottom-right
            canvas.draw_line(x0 + bw - arm, y0 + bh, x0 + bw, y0 + bh, thick, primary, 0.95);
            canvas.draw_line(x0 + bw, y0 + bh - arm, x0 + bw, y0 + bh, thick, primary, 0.95);
        }
        "tracking_rect" => {
            canvas.stroke_rect(x0, y0, bw, bh, 1, primary, 0.45);
            draw_diagnostic_component(
                canvas, "corner_markers", cx, cy, size_px, thick, spacing, progress, cols, rows,
                label, secondary, primary, seed, epoch, clock_f,
            );
            canvas.fill_rect(cx - thick, cy - thick, thick * 2, thick * 2, primary, 0.92);
            if !label.is_empty() {
                canvas.draw_text(x0 + 3, (y0 - 7 * text_scale - 3).max(0), label, text_scale, secondary, 0.95);
            }
        }
        "hud_bundle" => {
            // Composite original diagnostic HUD combining brackets, corner markers, grid, status & meter
            draw_diagnostic_component(
                canvas, "angular_brackets", cx, cy, size_px, thick, spacing, progress, cols, rows,
                label, primary, secondary, seed, epoch, clock_f,
            );
            draw_diagnostic_component(
                canvas, "corner_markers", cx, cy, size_px * 1.15, thick, spacing, progress, cols, rows,
                label, secondary, primary, seed, epoch, clock_f,
            );
            draw_diagnostic_component(
                canvas, "data_grid", cx + bw / 4, cy + bh / 4, size_px * 0.42, thick.min(2), spacing,
                progress, cols.min(6), rows.min(3), label, primary, secondary, seed, epoch, clock_f,
            );
            draw_diagnostic_component(
                canvas, "status_list", cx - bw / 4, cy - bh / 6, size_px * 0.45, thick.min(2), spacing,
                progress, cols, rows, label, primary, secondary, seed, epoch, clock_f,
            );
            draw_diagnostic_component(
                canvas, "progress_bar_h", cx, cy + bh / 2 - (thick * 3).max(6), size_px * 0.65,
                thick.min(2), spacing, progress, cols, rows, label, primary, secondary, seed, epoch,
                clock_f,
            );
        }
        _ => {
            // Safe fallback to angular_brackets for any unrecognized component name
            draw_diagnostic_component(
                canvas, "angular_brackets", cx, cy, size_px, thick, spacing, progress, cols, rows,
                label, primary, secondary, seed, epoch, clock_f,
            );
        }
    }
}

/// Generate procedural resolution-scaled diagnostic HUD graphics onto `frame` with linear
/// premultiplied RGBA and HDR `emission_gain` (`G-023`, §14.3, `GLT-074`).
pub fn apply_diagnostics(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    ref_h: u32,
) {
    let w = frame.width;
    let h = frame.height;
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    if w == 0 || h == 0 || amount <= 1e-6 {
        return;
    }

    let component = module.str_param("component", "angular_brackets");
    let label = module.str_param("label", "SYS::SIGNAL_SYNC");
    let pos_x = module.param("pos_x", 0.5).clamp(0.0, 1.0);
    let pos_y = module.param("pos_y", 0.5).clamp(0.0, 1.0);
    let size_frac = module.param("size", 0.35).clamp(0.04, 1.0);
    let stroke_px = scale_ref_px(module.param("stroke_px", 2.0), h, ref_h)
        .round()
        .clamp(1.0, 16.0) as i32;
    let spacing = scale_ref_px(module.param("spacing", 12.0), h, ref_h)
        .round()
        .clamp(2.0, 96.0) as i32;
    let progress = module.param("progress", 0.65).clamp(0.0, 1.0);
    let emission_gain = module.param("emission_gain", 1.2).max(0.0);
    let grid_cols = module.param("grid_cols", 8.0).round().clamp(2.0, 32.0) as i32;
    let grid_rows = module.param("grid_rows", 4.0).round().clamp(2.0, 32.0) as i32;

    let pal = resolve_module_palette(module, &[[0.95, 0.05, 0.08], [0.02, 0.72, 0.85]]);
    let primary = pal[0];
    let secondary = if pal.len() > 1 { pal[1] } else { [0.02, 0.72, 0.85] };

    let cx = (pos_x * w as f32).round() as i32;
    let cy = (pos_y * h as f32).round() as i32;
    let size_px = (w.min(h) as f32 * size_frac).max(4.0);

    let mut canvas = DiagCanvas {
        frame,
        amount,
        emission_gain,
    };

    draw_diagnostic_component(
        &mut canvas,
        component,
        cx,
        cy,
        size_px,
        stroke_px,
        spacing,
        progress,
        grid_cols,
        grid_rows,
        label,
        primary,
        secondary,
        mod_seed,
        epoch,
        clock_f,
    );
}

// ============================================================================
// 4. Fragment Reveal / Title Assembly (`G-024`, §14.4, `GLT-039`, Preset D)
// ============================================================================

#[inline]
fn smoothstep01(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Source-alpha-aware Fragment Reveal / Title Assembly (`G-024`, §14.4, `GLT-039`, Preset D).
///
/// Exact endpoint contracts:
/// - `progress <= 0.0`: source completely hidden (`transparent` or `black` per `hidden_fill`),
///   never leaving stray opaque black rectangles on transparent logos.
/// - `progress >= 1.0` with `preserve_final >= 0.5`: pixel-identical original source color & alpha.
pub fn apply_fragment_reveal(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    _clock_f: i64,
    ref_h: u32,
) {
    let w = frame.width;
    let h = frame.height;
    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    if w == 0 || h == 0 || amount <= 1e-6 {
        return;
    }

    let progress = module.param("progress", 0.5).clamp(0.0, 1.0);
    let preserve_final = module.param("preserve_final", 1.0) >= 0.5;
    let hidden_fill = module.str_param("hidden_fill", "transparent");

    // Exact endpoint 1: fully settled clean source (pixel-identical color & alpha, zero reveal emission!)
    if progress >= 1.0 && preserve_final {
        return;
    }

    let wi = w as usize;
    let hi = h as usize;
    let n_px = wi * hi;
    let hidden_px: [f32; 4] = if hidden_fill == "black" {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        [0.0, 0.0, 0.0, 0.0]
    };

    // Exact endpoint 0: source completely hidden under chosen `hidden_fill` (`GLT-039`)
    if progress <= 0.0 {
        for i in 0..n_px {
            let o = frame.rgba[i];
            frame.rgba[i] = [
                o[0] + (hidden_px[0] - o[0]) * amount,
                o[1] + (hidden_px[1] - o[1]) * amount,
                o[2] + (hidden_px[2] - o[2]) * amount,
                o[3] + (hidden_px[3] - o[3]) * amount,
            ];
            frame.damage_mask[i] = frame.damage_mask[i].max(amount);
        }
        return;
    }

    let layout_str = module.str_param("layout", "horizontal_blocks");
    let order = module.str_param("order", "edge_first");
    let min_size = module.param("min_size", 6.0).clamp(2.0, 256.0);
    let max_size = module.param("max_size", 40.0).clamp(min_size, 512.0);
    let softness = module.param("softness", 0.03).clamp(0.0, 0.25);
    let settle_frames = module.param("settle_frames", 6.0).clamp(1.0, 60.0);
    let init_dx = scale_ref_px(module.param("init_dx", 24.0), h, ref_h);
    let init_dy = scale_ref_px(module.param("init_dy", 4.0), h, ref_h);
    let dup_prob = module.param("dup_prob", 0.22).clamp(0.0, 1.0);
    let dup_copies = module.param("dup_copies", 2.0).round().clamp(0.0, 4.0) as u32;
    let temp_color_mix = module.param("temp_color_mix", 0.80).clamp(0.0, 1.0);
    let emission_gain = module.param("emission_gain", 1.8).max(0.0);
    let angle_rad = module.param("angle_deg", 0.0).to_radians();

    let pal = resolve_module_palette(
        module,
        &[
            parse_hex_srgb_linear("#D9381E"),
            parse_hex_srgb_linear("#FF8A2B"),
            parse_hex_srgb_linear("#24DDEB"),
        ],
    );

    let orig = frame.rgba.clone();
    let luma = frame.compute_luma_plane();

    // Build stable region map using fixed epoch=0 so region identity & reveal scores stay strictly
    // monotonic as `progress` animates (`GLT-039`). Clamp block extents relative to reference size
    // so small test fixtures still partition into multiple crisp reveal tiles.
    let ref_h_safe = ref_h.max(1);
    let ref_w_safe = ((w as f64 / h.max(1) as f64) * ref_h_safe as f64)
        .round()
        .max(1.0) as u32;
    let bw_ref = (max_size.round() as u32).clamp(2, (ref_w_safe / 4).max(2).min(512));
    let bh_ref = (((min_size + max_size * 0.35) * 0.5).round() as u32)
        .clamp(2, (ref_h_safe / 4).max(2).min(512));
    let rparams = RegionLayoutParams {
        kind: RegionLayoutKind::from_str(layout_str),
        count: (ref_h / bh_ref.max(4)).clamp(6, 128),
        min_thickness: min_size.round() as u32,
        max_thickness: max_size.round() as u32,
        block_w: bw_ref,
        block_h: bh_ref,
        angle_deg: module.param("angle_deg", 0.0),
        center_x: 0.5,
        center_y: 0.5,
        coverage: 1.0,
        clustering: 0.0,
        exact_area_budget: false,
        seed: mix_hash(&[mod_seed, 0x4652_4556]),
        epoch: 0,
        ref_height: ref_h,
    };
    let rmap = build_region_map(w, h, &rparams, Some(&luma), None);
    let n_reg = rmap.regions.len();
    if n_reg == 0 {
        return;
    }

    // Measure source alpha center-of-mass & per-region stats (luma, alpha coverage, centroid)
    let mut alpha_sum_x = 0.0f64;
    let mut alpha_sum_y = 0.0f64;
    let mut alpha_total = 0.0f64;
    let mut reg_px_cnt = vec![0u32; n_reg];
    let mut reg_alpha_cnt = vec![0u32; n_reg];
    let mut reg_luma_sum = vec![0.0f64; n_reg];
    let mut reg_cx_sum = vec![0.0f64; n_reg];
    let mut reg_cy_sum = vec![0.0f64; n_reg];

    for y in 0..hi {
        let row = y * wi;
        for x in 0..wi {
            let i = row + x;
            let a = orig[i][3] as f64;
            if a > 0.01 {
                alpha_sum_x += x as f64 * a;
                alpha_sum_y += y as f64 * a;
                alpha_total += a;
            }
            let rid = rmap.ids[i];
            if rid != INVALID_REGION_ID && (rid as usize) < n_reg {
                let ru = rid as usize;
                reg_px_cnt[ru] += 1;
                reg_cx_sum[ru] += x as f64;
                reg_cy_sum[ru] += y as f64;
                if a > 0.01 {
                    reg_alpha_cnt[ru] += 1;
                    reg_luma_sum[ru] += luma709([orig[i][0], orig[i][1], orig[i][2]]) as f64;
                }
            }
        }
    }

    let (com_x, com_y) = if alpha_total > 1e-4 {
        ((alpha_sum_x / alpha_total) as f32, (alpha_sum_y / alpha_total) as f32)
    } else {
        (w as f32 * 0.5, h as f32 * 0.5)
    };
    let max_rad = (w as f32).hypot(h as f32).max(1.0);
    let (dir_x, dir_y) = (angle_rad.cos(), angle_rad.sin());

    // Compute raw ordering keys per region, then rank-normalize active regions strictly into [0, 1)
    let mut raw_keys: Vec<(usize, f32)> = Vec::with_capacity(n_reg);
    for (ru, r) in rmap.regions.iter().enumerate() {
        let cnt = reg_px_cnt[ru].max(1) as f32;
        let rcx = (reg_cx_sum[ru] as f32) / cnt;
        let rcy = (reg_cy_sum[ru] as f32) / cnt;
        let rnd = unit_f32(mix_hash(&[mod_seed, r.id, 0x5241_4E44]));

        let key = match order {
            "edge_first" => {
                // Outer perimeter / partial-alpha edge regions get lowest key -> reveal FIRST
                let dist = (rcx - com_x).hypot(rcy - com_y) / max_rad;
                let partial_edge = if reg_alpha_cnt[ru] > 0 && reg_alpha_cnt[ru] < reg_px_cnt[ru] {
                    -0.15
                } else {
                    0.0
                };
                (1.0 - dist) * 0.72 + rnd * 0.28 + partial_edge
            }
            "center_out" => {
                let dist = (rcx - com_x).hypot(rcy - com_y) / max_rad;
                dist * 0.80 + rnd * 0.20
            }
            "directional" => {
                let nx = rcx / w.max(1) as f32 - 0.5;
                let ny = rcy / h.max(1) as f32 - 0.5;
                let proj = nx * dir_x + ny * dir_y + 0.5;
                proj * 0.85 + rnd * 0.15
            }
            "luminance" => {
                let mean_l = if reg_alpha_cnt[ru] > 0 {
                    (reg_luma_sum[ru] / reg_alpha_cnt[ru] as f64) as f32
                } else {
                    0.0
                };
                (1.0 - mean_l.clamp(0.0, 1.0)) * 0.80 + rnd * 0.20
            }
            "glyph_order" => {
                // Left-to-right, top-to-bottom reading order
                let band_row = (rcy / (bh_ref as f32).max(4.0)).floor();
                band_row * 1.1 + (rcx / w.max(1) as f32) + rnd * 0.04
            }
            // "random"
            _ => rnd,
        };
        raw_keys.push((ru, key));
    }

    // Rank only regions that contain visible source alpha (fallback to all regions if empty)
    let has_alpha_regions = reg_alpha_cnt.iter().any(|&c| c > 0);
    let mut active_indices: Vec<(usize, f32)> = raw_keys
        .iter()
        .copied()
        .filter(|&(ru, _)| !has_alpha_regions || reg_alpha_cnt[ru] > 0)
        .collect();
    active_indices.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let mut scores = vec![1.0f32; n_reg];
    let active_len = active_indices.len().max(1) as f32;
    for (rank, &(ru, _)) in active_indices.iter().enumerate() {
        scores[ru] = (rank as f32 + 0.5) / active_len;
    }

    // Per-region reveal & settle state derived strictly from `(progress - score_r)`
    let settle_span = (settle_frames * 0.025).clamp(0.02, 0.45);
    #[derive(Clone, Copy)]
    struct RegState {
        vis: f32,
        unsettled: f32,
        dx: i32,
        dy: i32,
        tint: [f32; 3],
        tint_w: f32,
        em_w: f32,
        dup: bool,
    }
    let mut reg_states = vec![
        RegState {
            vis: 0.0,
            unsettled: 0.0,
            dx: 0,
            dy: 0,
            tint: pal[0],
            tint_w: 0.0,
            em_w: 0.0,
            dup: false,
        };
        n_reg
    ];

    for (ru, r) in rmap.regions.iter().enumerate() {
        let sc = scores[ru];
        let delta = progress - sc;
        if delta <= -softness {
            continue;
        }
        let vis = if softness <= 1e-5 {
            if delta > 0.0 {
                1.0
            } else {
                0.0
            }
        } else {
            smoothstep01(-softness, softness, delta)
        };
        if vis <= 1e-4 {
            continue;
        }
        let settle_t = (delta / settle_span).clamp(0.0, 1.0);
        let smooth_settle = settle_t * settle_t * (3.0 - 2.0 * settle_t);
        let unsettled = (1.0 - smooth_settle).clamp(0.0, 1.0);

        let r_dx = (signed_f32(mix_hash(&[mod_seed, r.id, 1, 0x4652_4458])) * init_dx * unsettled)
            .round() as i32;
        let r_dy = (signed_f32(mix_hash(&[mod_seed, r.id, 2, 0x4652_4459])) * init_dy * unsettled)
            .round() as i32;

        let pal_t =
            (progress * 0.78 + unit_f32(mix_hash(&[mod_seed, r.id, 3, 0x4652_5041])) * 0.22)
                .clamp(0.0, 1.0);
        let tint = sample_palette_linear(&pal, pal_t);
        let tint_w = (temp_color_mix * unsettled).clamp(0.0, 1.0);
        let em_w = emission_gain * unsettled * vis;
        let dup = dup_copies > 0
            && dup_prob > 1e-5
            && unsettled > 0.05
            && unit_f32(mix_hash(&[mod_seed, r.id, epoch, 0x4652_4455])) < dup_prob;

        reg_states[ru] = RegState {
            vis,
            unsettled,
            dx: r_dx,
            dy: r_dy,
            tint,
            tint_w,
            em_w,
            dup,
        };
    }

    // Forward-splat visible source-alpha fragments onto clean hidden canvas (zero stray black boxes!)
    let mut out_rgba = vec![hidden_px; n_px];
    let mut add_em = vec![[0.0f32; 3]; n_px];
    let mut out_dmg = vec![0.0f32; n_px];

    for y in 0..hi {
        let row = y * wi;
        for x in 0..wi {
            let i = row + x;
            let src = orig[i];
            // Strictly respect source alpha: transparent background pixels never spawn rectangles!
            if src[3] <= 1e-5 {
                continue;
            }
            let rid = rmap.ids[i];
            if rid == INVALID_REGION_ID || (rid as usize) >= n_reg {
                continue;
            }
            let st = reg_states[rid as usize];
            if st.vis <= 1e-4 {
                continue;
            }

            let inv_a = 1.0 / src[3];
            let sr = src[0] * inv_a;
            let sg = src[1] * inv_a;
            let sb = src[2] * inv_a;

            let cr = sr + (st.tint[0] - sr) * st.tint_w;
            let cg = sg + (st.tint[1] - sg) * st.tint_w;
            let cb = sb + (st.tint[2] - sb) * st.tint_w;
            let ea = (src[3] * st.vis).clamp(0.0, 1.0);
            let frag_px = [cr * ea, cg * ea, cb * ea, ea];

            // Optional duplicated ghost fragments behind main settling fragment
            if st.dup {
                for copy in 1..=dup_copies {
                    let cf = copy as f32;
                    let jx = (signed_f32(mix_hash(&[mod_seed, rid, copy, 0x4748_5831]))
                        * init_dx
                        * 0.55
                        * st.unsettled)
                        .round() as i32;
                    let jy = (signed_f32(mix_hash(&[mod_seed, rid, copy, 0x4748_5932]))
                        * init_dy
                        * 0.55
                        * st.unsettled)
                        .round() as i32;
                    let gx = x as i32 + (st.dx as f32 * (1.0 + 0.65 * cf)).round() as i32 + jx;
                    let gy = y as i32 + (st.dy as f32 * (1.0 + 0.65 * cf)).round() as i32 + jy;
                    if gx >= 0 && gx < wi as i32 && gy >= 0 && gy < hi as i32 {
                        let gi = gy as usize * wi + gx as usize;
                        let ga = (ea * (0.42 / cf)).clamp(0.0, 1.0);
                        let gpx = [st.tint[0] * ga, st.tint[1] * ga, st.tint[2] * ga, ga];
                        out_rgba[gi] = over_composite_premul(out_rgba[gi], gpx);
                        let gem = st.em_w * (0.45 / cf) * ga;
                        add_em[gi][0] += st.tint[0] * gem;
                        add_em[gi][1] += st.tint[1] * gem;
                        add_em[gi][2] += st.tint[2] * gem;
                        out_dmg[gi] = out_dmg[gi].max(st.unsettled * ga);
                    }
                }
            }

            // Primary settling fragment
            let dx = x as i32 + st.dx;
            let dy = y as i32 + st.dy;
            if dx >= 0 && dx < wi as i32 && dy >= 0 && dy < hi as i32 {
                let di = dy as usize * wi + dx as usize;
                out_rgba[di] = over_composite_premul(out_rgba[di], frag_px);
                if st.em_w > 1e-4 {
                    add_em[di][0] += st.tint[0] * ea * st.em_w;
                    add_em[di][1] += st.tint[1] * ea * st.em_w;
                    add_em[di][2] += st.tint[2] * ea * st.em_w;
                }
                out_dmg[di] = out_dmg[di].max(st.unsettled * ea);
                frame.region_ids[di] = rid;
            }
        }
    }

    frame.rgba[..n_px]
        .par_iter_mut()
        .zip(frame.emission[..n_px].par_iter_mut())
        .zip(frame.damage_mask[..n_px].par_iter_mut())
        .enumerate()
        .for_each(|(i, ((rgba_dst, em_dst), dmg_dst))| {
            let o = orig[i];
            let n = out_rgba[i];
            *rgba_dst = [
                o[0] + (n[0] - o[0]) * amount,
                o[1] + (n[1] - o[1]) * amount,
                o[2] + (n[2] - o[2]) * amount,
                o[3] + (n[3] - o[3]) * amount,
            ];
            em_dst[0] += add_em[i][0] * amount;
            em_dst[1] += add_em[i][1] * amount;
            em_dst[2] += add_em[i][2] * amount;
            if out_dmg[i] > 0.0 {
                *dmg_dst = dmg_dst.max(out_dmg[i] * amount);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::settings::GlitchModuleKind;

    #[test]
    fn glt_040_cluster_aware_substitution_preserves_combining_and_rtl() {
        // Original string is `&str` (never mutated); Latin combining + Hebrew niqqud + Arabic harakat + ZWJ
        let latin = "e\u{0301}a\u{0308}o\u{0302}";
        let hebrew = "שָׁלוֹם";
        let arabic = "مَرْحَبًا";
        let zwj = "A👨\u{200D}💻B";

        assert_eq!(segment_grapheme_clusters(latin).len(), 3);
        assert_eq!(segment_grapheme_clusters(hebrew).len(), 4);
        assert_eq!(segment_grapheme_clusters(arabic).len(), 5);
        assert_eq!(segment_grapheme_clusters(zwj).len(), 3);

        for sample in [latin, hebrew, arabic, zwj] {
            let s = scramble_text_clusters(sample, "0123456789ABCDEF", 0.5, "scramble", 0.5, 77);
            // Verify NO orphaned combining mark ever appears at start of a cluster!
            for cl in segment_grapheme_clusters(&s) {
                let first = cl.chars().next().unwrap();
                assert!(
                    !is_extending_cluster_char(first),
                    "Orphaned combining mark detected in '{s}' from '{sample}'"
                );
            }
            // Reveal=1.0 restores exact original string
            let rev_full = scramble_text_clusters(sample, "0123456789", 1.0, "reveal", 1.0, 77);
            assert_eq!(rev_full, sample);
        }

        let bin = scramble_text_clusters("HELLO WORLD", "XYZ", 1.0, "binary", 0.0, 12);
        assert!(bin.chars().all(|c| c == '0' || c == '1' || c == ' '));

        let hex = scramble_text_clusters("HELLO WORLD", "XYZ", 1.0, "hex", 0.0, 12);
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit() || c == ' '));
    }

    #[test]
    fn glt_039_fragment_reveal_exact_endpoints_and_transparent_logo() {
        // Synthetic logo centered on fully transparent background
        let (w, h) = (32u32, 32u32);
        let mut rgba = vec![[0.0f32; 4]; (w * h) as usize];
        for y in 8..24 {
            for x in 8..24 {
                rgba[(y * w + x) as usize] = [0.85, 0.25, 0.15, 1.0];
            }
        }
        let orig = GlitchFrame::with_rgba(w, h, rgba);
        let mut m = GlitchModuleInstance::new("rev", GlitchModuleKind::FragmentReveal);
        m.string_params.insert("hidden_fill".into(), "transparent".into());
        m.params.insert("preserve_final".into(), 1.0);

        // Endpoint 0: completely hidden, zero stray black rectangles on transparent canvas
        let mut f0 = orig.clone();
        m.params.insert("progress".into(), 0.0);
        apply_fragment_reveal(&mut f0, &m, 42, 0, 0, 32);
        assert!(f0.rgba.iter().all(|&p| p == [0.0, 0.0, 0.0, 0.0]));

        // Endpoint 1: pixel-identical exact original source color and alpha, zero added emission
        let mut f1 = orig.clone();
        m.params.insert("progress".into(), 1.0);
        apply_fragment_reveal(&mut f1, &m, 42, 0, 0, 32);
        assert_eq!(f1.rgba, orig.rgba);
        assert!(f1.emission.iter().all(|&e| e == [0.0, 0.0, 0.0]));

        // Mid-reveal across all 6 ordering modes produces HDR emission & never turns untouched corner opaque
        for order in [
            "edge_first",
            "center_out",
            "directional",
            "random",
            "luminance",
            "glyph_order",
        ] {
            let mut fm = orig.clone();
            m.string_params.insert("order".into(), order.into());
            m.params.insert("progress".into(), 0.5);
            m.params.insert("init_dx".into(), 2.0);
            m.params.insert("init_dy".into(), 0.0);
            apply_fragment_reveal(&mut fm, &m, 42, 0, 0, 32);
            assert_eq!(fm.rgba[0], [0.0, 0.0, 0.0, 0.0], "Corner must remain transparent ({order})");
            let max_em = fm.emission.iter().map(|e| e[0].max(e[1]).max(e[2])).fold(0.0f32, f32::max);
            assert!(max_em > 0.0, "Mid-reveal should emit HDR energy ({order})");
        }
    }

    #[test]
    fn glt_074_diagnostics_all_components_and_glyph_damage_safe() {
        let components = [
            "crosshair",
            "segmented_ring",
            "angular_brackets",
            "data_grid",
            "progress_bar_h",
            "progress_bar_v",
            "segmented_meter",
            "line_graph",
            "numeric_readout",
            "binary_stream",
            "warning_label",
            "status_list",
            "coord_display",
            "scrolling_fragments",
            "corner_markers",
            "tracking_rect",
            "hud_bundle",
        ];
        for comp in components {
            let mut f = GlitchFrame::with_rgba(64, 64, vec![[0.0; 4]; 64 * 64]);
            let mut m = GlitchModuleInstance::new("diag", GlitchModuleKind::Diagnostics);
            m.string_params.insert("component".into(), comp.into());
            m.params.insert("emission_gain".into(), 1.5);
            apply_diagnostics(&mut f, &m, 9, 0, 3, 64);
            let lit = f.rgba.iter().filter(|p| p[3] > 0.01).count();
            assert!(lit > 0, "Diagnostic component '{comp}' must render visible pixels");
            let em_max = f.emission.iter().map(|e| e[0].max(e[1]).max(e[2])).fold(0.0f32, f32::max);
            assert!(em_max > 0.0, "Diagnostic component '{comp}' must emit HDR energy");
        }

        // Glyph damage with source_text on transparent frame + 1x1 safety
        let mut fg = GlitchFrame::with_rgba(64, 32, vec![[0.0; 4]; 64 * 32]);
        let mut mg = GlitchModuleInstance::new("gd", GlitchModuleKind::GlyphDamage);
        mg.params.insert("outline_dx".into(), 2.0);
        let orig_txt = "SIGNAL::OK";
        apply_glyph_damage(&mut fg, &mg, 3, 0, 2, 32, Some(orig_txt));
        assert_eq!(orig_txt, "SIGNAL::OK");
        assert!(fg.rgba.iter().any(|p| p[3] > 0.1));

        let mut tiny = GlitchFrame::with_rgba(1, 1, vec![[0.0; 4]]);
        apply_glyph_damage(&mut tiny, &mg, 3, 0, 2, 1080, Some("X"));
        assert!(tiny.rgba[0].iter().all(|v| v.is_finite()));
    }
}
