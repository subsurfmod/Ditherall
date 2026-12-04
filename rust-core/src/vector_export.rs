//! Milestone 5 — Print, Vector SVG, Per-Ink Risograph Plates, 16-bit PNG/TIFF,
//! Linear Float HDR, and Seamless Sprite Atlas Export (Roadmap SYN-036, Acceptance R42–R43).

use std::fmt::Write as _;
use std::path::Path;

use image::{ImageBuffer, Rgba};
use serde::{Deserialize, Serialize};

use crate::artistic::{
    extract_contour_polylines, extract_flow_engraving_polylines, extract_stipple_dots,
    fx_risograph_print, separate_riso_plates,
};
use crate::color::srgb_u8_to_linear;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SvgExportOptions {
    /// `"flow_engraving"` | `"contours"` | `"stipple"` | `"halftone"`
    pub mode: String,
    pub ppi: f32,
    pub bleed_mm: f32,
    pub crop_marks: bool,
    pub spacing: f32,
    pub levels: usize,
    pub bg_hex: String,
    pub ink_hex: String,
    pub seed: u64,
}

impl Default for SvgExportOptions {
    fn default() -> Self {
        Self {
            mode: "flow_engraving".into(),
            ppi: 300.0,
            bleed_mm: 3.0,
            crop_marks: true,
            spacing: 7.0,
            levels: 10,
            bg_hex: "#F4F0E6".into(),
            ink_hex: "#14181E".into(),
            seed: 42,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SvgExportReport {
    pub path: String,
    pub mode: String,
    pub primitive_count: usize,
    pub width_mm: f32,
    pub height_mm: f32,
    pub bytes: usize,
}

/// Export deterministic, physically dimensioned SVG vector art (SYN-036 / R42).
pub fn export_svg_file(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    out_path: &Path,
    opts: &SvgExportOptions,
) -> Result<SvgExportReport, String> {
    if w == 0 || h == 0 || src_rgba.len() < (w as usize) * (h as usize) * 4 {
        return Err("Invalid source RGBA buffer for SVG export".into());
    }
    let ppi = opts.ppi.clamp(36.0, 2400.0);
    let px_per_mm = ppi / 25.4;
    let bleed_px = opts.bleed_mm.clamp(0.0, 25.0) * px_per_mm;
    let total_w_px = w as f32 + bleed_px * 2.0;
    let total_h_px = h as f32 + bleed_px * 2.0;
    let width_mm = total_w_px / px_per_mm;
    let height_mm = total_h_px / px_per_mm;

    let mut svg = String::with_capacity(64 * 1024);
    let _ = writeln!(
        svg,
        r#"<?xml version="1.0" encoding="UTF-8"?>"#
    );
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width_mm:.2}mm" height="{height_mm:.2}mm" viewBox="0 0 {total_w_px:.2} {total_h_px:.2}">"#
    );
    let _ = writeln!(
        svg,
        r#"  <rect width="100%" height="100%" fill="{}"/>"#,
        opts.bg_hex
    );
    let _ = writeln!(
        svg,
        r#"  <g transform="translate({bleed_px:.2},{bleed_px:.2})">"#
    );

    let mut prim_count = 0usize;
    match opts.mode.as_str() {
        "contours" => {
            let lines = extract_contour_polylines(src_rgba, w, h, opts.levels.clamp(2, 32), 1.0, [20, 24, 30]);
            for pl in &lines {
                if pl.points.len() >= 2 {
                    let _ = write!(
                        svg,
                        r#"    <path d="M{:.2},{:.2}"#,
                        pl.points[0][0], pl.points[0][1]
                    );
                    for p in &pl.points[1..] {
                        let _ = write!(svg, " L{:.2},{:.2}", p[0], p[1]);
                    }
                    let _ = writeln!(
                        svg,
                        r#"" fill="none" stroke="{}" stroke-width="{:.2}" stroke-linecap="round"/>"#,
                        opts.ink_hex, pl.stroke_width
                    );
                    prim_count += 1;
                }
            }
        }
        "stipple" => {
            let dots = extract_stipple_dots(src_rgba, w, h, opts.spacing.clamp(4.0, 48.0), opts.seed);
            for d in &dots {
                let _ = writeln!(
                    svg,
                    r#"    <circle cx="{:.2}" cy="{:.2}" r="{:.2}" fill="{}"/>"#,
                    d.x, d.y, d.radius, opts.ink_hex
                );
                prim_count += 1;
            }
        }
        "halftone" => {
            let cs = opts.spacing.clamp(4.0, 48.0);
            let wi = w as usize;
            let mut y = cs * 0.5;
            while y < h as f32 {
                let mut x = cs * 0.5;
                while x < w as f32 {
                    let i = ((y as usize).min(h as usize - 1) * wi + (x as usize).min(wi - 1)) * 4;
                    let luma = (0.2126 * src_rgba[i] as f32
                        + 0.7152 * src_rgba[i + 1] as f32
                        + 0.0722 * src_rgba[i + 2] as f32)
                        / 255.0;
                    let r = ((1.0 - luma).clamp(0.0, 1.0).sqrt() * cs * 0.46).clamp(0.0, cs * 0.48);
                    if r > 0.35 {
                        let _ = writeln!(
                            svg,
                            r#"    <circle cx="{:.2}" cy="{:.2}" r="{:.2}" fill="{}"/>"#,
                            x, y, r, opts.ink_hex
                        );
                        prim_count += 1;
                    }
                    x += cs;
                }
                y += cs;
            }
        }
        _ => {
            // "flow_engraving"
            let lines = extract_flow_engraving_polylines(
                src_rgba,
                w,
                h,
                opts.spacing.clamp(3.0, 40.0),
                32,
                true,
                [20, 24, 30],
            );
            for pl in &lines {
                if pl.points.len() >= 2 {
                    let _ = write!(
                        svg,
                        r#"    <path d="M{:.2},{:.2}"#,
                        pl.points[0][0], pl.points[0][1]
                    );
                    for p in &pl.points[1..] {
                        let _ = write!(svg, " L{:.2},{:.2}", p[0], p[1]);
                    }
                    let _ = writeln!(
                        svg,
                        r#"" fill="none" stroke="{}" stroke-width="{:.2}" stroke-linecap="round" stroke-linejoin="round"/>"#,
                        opts.ink_hex, pl.stroke_width
                    );
                    prim_count += 1;
                }
            }
        }
    }
    let _ = writeln!(svg, "  </g>");

    if opts.crop_marks && bleed_px > 2.0 {
        let m = (bleed_px * 0.8).max(6.0);
        let x0 = bleed_px;
        let y0 = bleed_px;
        let x1 = bleed_px + w as f32;
        let y1 = bleed_px + h as f32;
        let _ = writeln!(
            svg,
            r##"  <g stroke="#000000" stroke-width="0.6" fill="none">
    <line x1="{x0:.2}" y1="0" x2="{x0:.2}" y2="{m:.2}"/>
    <line x1="0" y1="{y0:.2}" x2="{m:.2}" y2="{y0:.2}"/>
    <line x1="{x1:.2}" y1="0" x2="{x1:.2}" y2="{m:.2}"/>
    <line x1="{tx:.2}" y1="{y0:.2}" x2="{total_w_px:.2}" y2="{y0:.2}"/>
    <line x1="{x0:.2}" y1="{ty:.2}" x2="{x0:.2}" y2="{total_h_px:.2}"/>
    <line x1="0" y1="{y1:.2}" x2="{m:.2}" y2="{y1:.2}"/>
    <line x1="{x1:.2}" y1="{ty:.2}" x2="{x1:.2}" y2="{total_h_px:.2}"/>
    <line x1="{tx:.2}" y1="{y1:.2}" x2="{total_w_px:.2}" y2="{y1:.2}"/>
  </g>"##,
            tx = total_w_px - m,
            ty = total_h_px - m,
        );
    }
    let _ = writeln!(svg, "</svg>");

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    std::fs::write(out_path, svg.as_bytes()).map_err(|e| format!("Failed writing SVG: {e}"))?;
    Ok(SvgExportReport {
        path: out_path.display().to_string(),
        mode: opts.mode.clone(),
        primitive_count: prim_count,
        width_mm,
        height_mm,
        bytes: svg.len(),
    })
}

/// Export individual Risograph grayscale spot-ink plates + composite PNG (SYN-027 / SYN-036).
pub fn export_riso_plates_dir(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    out_dir: &Path,
    preset: &str,
    screen_px: f32,
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Create plates dir failed: {e}"))?;
    let plates = separate_riso_plates(src_rgba, w, h, preset, screen_px);
    let mut written = Vec::new();
    for (name, buf) in plates {
        let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(w, h, buf)
            .ok_or_else(|| "Invalid plate dimensions".to_string())?;
        let p = out_dir.join(format!("plate_{name}.png"));
        img.save(&p).map_err(|e| format!("Failed saving plate {name}: {e}"))?;
        written.push(p.display().to_string());
    }
    let mut strs = std::collections::HashMap::new();
    strs.insert("ink_set".into(), preset.to_string());
    let comp = fx_risograph_print(src_rgba, w, h, &std::collections::HashMap::new(), &strs);
    let cimg = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(w, h, comp)
        .ok_or_else(|| "Invalid composite dimensions".to_string())?;
    let cp = out_dir.join("composite_preview.png");
    cimg.save(&cp).map_err(|e| format!("Failed saving composite: {e}"))?;
    written.push(cp.display().to_string());
    Ok(written)
}

/// Export 16-bit RGBA PNG or TIFF (`R42` high-precision print master).
pub fn export_16bit_image(src_rgba: &[u8], w: u32, h: u32, out_path: &Path) -> Result<String, String> {
    if w == 0 || h == 0 || src_rgba.len() < (w as usize) * (h as usize) * 4 {
        return Err("Invalid source buffer".into());
    }
    let mut buf16 = Vec::with_capacity(src_rgba.len());
    for &b in src_rgba {
        buf16.push((b as u16) * 257);
    }
    let img = ImageBuffer::<Rgba<u16>, Vec<u16>>::from_raw(w, h, buf16)
        .ok_or_else(|| "Invalid 16-bit image dimensions".to_string())?;
    img.save(out_path).map_err(|e| format!("Failed saving 16-bit image: {e}"))?;
    Ok(out_path.display().to_string())
}

/// Export linear-light Radiance `.hdr` (RGBE 32-bit float dynamic range, `R43`).
pub fn export_linear_hdr(src_rgba: &[u8], w: u32, h: u32, out_path: &Path) -> Result<String, String> {
    if w == 0 || h == 0 || src_rgba.len() < (w as usize) * (h as usize) * 4 {
        return Err("Invalid source buffer".into());
    }
    let mut bytes = Vec::with_capacity((w as usize) * (h as usize) * 4 + 128);
    bytes.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n");
    bytes.extend_from_slice(format!("-Y {h} +X {w}\n").as_bytes());
    for px in src_rgba.chunks_exact(4) {
        let r = srgb_u8_to_linear(px[0]);
        let g = srgb_u8_to_linear(px[1]);
        let b = srgb_u8_to_linear(px[2]);
        let max_c = r.max(g).max(b);
        if max_c < 1e-32 {
            bytes.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let exp = max_c.log2().floor() as i32 + 1;
            let scale = 256.0 / (2.0f32).powi(exp);
            let er = (r * scale).clamp(0.0, 255.0) as u8;
            let eg = (g * scale).clamp(0.0, 255.0) as u8;
            let eb = (b * scale).clamp(0.0, 255.0) as u8;
            let ee = (exp + 128).clamp(0, 255) as u8;
            bytes.extend_from_slice(&[er, eg, eb, ee]);
        }
    }
    std::fs::write(out_path, &bytes).map_err(|e| format!("Failed saving HDR: {e}"))?;
    Ok(out_path.display().to_string())
}

/// Pack N frames into a seamless sprite atlas PNG (SYN-036).
pub fn export_seamless_atlas(
    frames: &[&[u8]],
    w: u32,
    h: u32,
    cols: u32,
    out_path: &Path,
) -> Result<String, String> {
    if frames.is_empty() || w == 0 || h == 0 {
        return Err("No frames for sprite atlas".into());
    }
    let cols = cols.clamp(1, frames.len() as u32);
    let rows = ((frames.len() as u32) + cols - 1) / cols;
    let aw = w * cols;
    let ah = h * rows;
    let mut atlas = vec![0u8; (aw as usize) * (ah as usize) * 4];
    let row_bytes = (w as usize) * 4;
    for (idx, frame) in frames.iter().enumerate() {
        if frame.len() < (w as usize) * (h as usize) * 4 {
            continue;
        }
        let cx = (idx as u32 % cols) * w;
        let cy = (idx as u32 / cols) * h;
        for y in 0..h {
            let src_off = (y as usize) * row_bytes;
            let dst_off = (((cy + y) as usize) * (aw as usize) + (cx as usize)) * 4;
            atlas[dst_off..dst_off + row_bytes].copy_from_slice(&frame[src_off..src_off + row_bytes]);
        }
    }
    let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(aw, ah, atlas)
        .ok_or_else(|| "Invalid atlas dimensions".to_string())?;
    img.save(out_path).map_err(|e| format!("Failed saving sprite atlas: {e}"))?;
    Ok(out_path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r42_r43_svg_plates_16bit_hdr_and_atlas_export() {
        let dir = std::env::temp_dir().join(format!("undithered_syn036_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let w = 48u32;
        let h = 32u32;
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                src[i] = ((x * 5) % 256) as u8;
                src[i + 1] = ((y * 7) % 256) as u8;
                src[i + 2] = 160;
                src[i + 3] = 255;
            }
        }
        for mode in ["flow_engraving", "contours", "stipple", "halftone"] {
            let p = dir.join(format!("test_{mode}.svg"));
            let opts = SvgExportOptions { mode: mode.into(), ..SvgExportOptions::default() };
            let rep = export_svg_file(&src, w, h, &p, &opts).unwrap();
            assert!(rep.primitive_count > 0, "SVG mode {mode} produced 0 primitives");
            let text = std::fs::read_to_string(&p).unwrap();
            assert!(text.contains("<svg ") && text.contains("</svg>"));
        }
        let plates = export_riso_plates_dir(&src, w, h, &dir.join("plates"), "pink_blue_yellow", 5.0).unwrap();
        assert_eq!(plates.len(), 4);
        assert!(export_16bit_image(&src, w, h, &dir.join("out16.png")).is_ok());
        assert!(export_linear_hdr(&src, w, h, &dir.join("out.hdr")).is_ok());
        assert!(export_seamless_atlas(&[&src, &src], w, h, 2, &dir.join("atlas.png")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
