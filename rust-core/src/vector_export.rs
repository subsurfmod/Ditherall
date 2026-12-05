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

fn sanitize_svg_color(raw: &str, fallback: &str) -> String {
    let s = raw.trim();
    let valid_hex = s.starts_with('#')
        && matches!(s.len(), 4 | 5 | 7 | 9)
        && s[1..].chars().all(|c| c.is_ascii_hexdigit());
    let valid_word = !s.is_empty() && s.len() <= 24 && s.chars().all(|c| c.is_ascii_alphabetic());
    if valid_hex || valid_word {
        s.to_string()
    } else {
        fallback.to_string()
    }
}

fn ensure_parent_dir(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Create parent directory '{}' failed: {e}", parent.display()))?;
        }
    }
    Ok(())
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
    let mode = opts.mode.trim();
    if !matches!(mode, "flow_engraving" | "contours" | "stipple" | "halftone") {
        return Err(format!(
            "Unsupported SVG export mode '{}' (expected flow_engraving, contours, stipple, or halftone)",
            opts.mode
        ));
    }
    let ppi = if opts.ppi.is_finite() { opts.ppi.clamp(36.0, 2400.0) } else { 300.0 };
    let px_per_mm = ppi / 25.4;
    let bleed_px = if opts.bleed_mm.is_finite() { opts.bleed_mm.clamp(0.0, 25.0) } else { 0.0 } * px_per_mm;
    let spacing = if opts.spacing.is_finite() { opts.spacing } else { 8.0 };
    let bg_hex = sanitize_svg_color(&opts.bg_hex, "#F5F1E6");
    let ink_hex = sanitize_svg_color(&opts.ink_hex, "#14161E");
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
        bg_hex
    );
    let _ = writeln!(
        svg,
        r#"  <g transform="translate({bleed_px:.2},{bleed_px:.2})">"#
    );

    let mut prim_count = 0usize;
    match mode {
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
                        ink_hex, pl.stroke_width
                    );
                    prim_count += 1;
                }
            }
        }
        "stipple" => {
            let dots = extract_stipple_dots(src_rgba, w, h, spacing.clamp(4.0, 48.0), opts.seed);
            for d in &dots {
                let _ = writeln!(
                    svg,
                    r#"    <circle cx="{:.2}" cy="{:.2}" r="{:.2}" fill="{}"/>"#,
                    d.x, d.y, d.radius, ink_hex
                );
                prim_count += 1;
            }
        }
        "halftone" => {
            let cs = spacing.clamp(4.0, 48.0);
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
                            x, y, r, ink_hex
                        );
                        prim_count += 1;
                    }
                    x += cs;
                }
                y += cs;
            }
        }
        "flow_engraving" => {
            let lines = extract_flow_engraving_polylines(
                src_rgba,
                w,
                h,
                spacing.clamp(3.0, 40.0),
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
                        ink_hex, pl.stroke_width
                    );
                    prim_count += 1;
                }
            }
        }
        _ => unreachable!(),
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

    ensure_parent_dir(out_path)?;
    crate::project_io::atomic_write_verified(out_path, svg.as_bytes())
        .map_err(|e| format!("Failed writing SVG: {e}"))?;
    Ok(SvgExportReport {
        path: out_path.display().to_string(),
        mode: mode.to_string(),
        primitive_count: prim_count,
        width_mm,
        height_mm,
        bytes: svg.len(),
    })
}

fn save_image_atomic<P, C>(img: &ImageBuffer<P, C>, out_path: &Path) -> Result<(), String>
where
    P: image::Pixel + image::PixelWithColorType,
    [P::Subpixel]: image::EncodableLayout,
    C: std::ops::Deref<Target = [P::Subpixel]>,
{
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    ensure_parent_dir(out_path)?;
    let ext = out_path.extension().and_then(|s| s.to_str()).unwrap_or("png");
    let fname = out_path.file_name().and_then(|s| s.to_str()).unwrap_or("export");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = out_path.with_file_name(format!(".{fname}.tmp-{}-{seq}.{ext}", std::process::id()));
    img.save(&tmp).map_err(|e| format!("Failed encoding image: {e}"))?;
    if let Ok(f) = std::fs::File::open(&tmp) {
        let _ = f.sync_all();
    }
    #[cfg(windows)]
    if out_path.exists() {
        let _ = std::fs::remove_file(out_path);
    }
    if let Err(e) = std::fs::rename(&tmp, out_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Failed committing image to '{}': {e}", out_path.display()));
    }
    Ok(())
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
    let need = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).unwrap_or(0);
    if w == 0 || h == 0 || need == 0 || src_rgba.len() < need {
        return Err("Invalid source RGBA buffer for Risograph plate export".into());
    }
    std::fs::create_dir_all(out_dir).map_err(|e| format!("Create plates dir failed: {e}"))?;
    let screen = if screen_px.is_finite() { screen_px } else { 6.0 };
    let plates = separate_riso_plates(&src_rgba[..need], w, h, preset, screen);
    let mut written = Vec::new();
    for (name, buf) in plates {
        let img = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(w, h, buf)
            .ok_or_else(|| "Invalid plate dimensions".to_string())?;
        let p = out_dir.join(format!("plate_{name}.png"));
        save_image_atomic(&img, &p).map_err(|e| format!("Failed saving plate {name}: {e}"))?;
        written.push(p.display().to_string());
    }
    let mut strs = std::collections::HashMap::new();
    strs.insert("ink_set".into(), preset.to_string());
    let comp = fx_risograph_print(&src_rgba[..need], w, h, &std::collections::HashMap::new(), &strs);
    let cimg = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(w, h, comp)
        .ok_or_else(|| "Invalid composite dimensions".to_string())?;
    let cp = out_dir.join("composite_preview.png");
    save_image_atomic(&cimg, &cp).map_err(|e| format!("Failed saving composite: {e}"))?;
    written.push(cp.display().to_string());
    Ok(written)
}

/// Export 16-bit RGBA PNG or TIFF from 8-bit source (`R42`).
pub fn export_16bit_image(src_rgba: &[u8], w: u32, h: u32, out_path: &Path) -> Result<String, String> {
    let need = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).unwrap_or(0);
    if w == 0 || h == 0 || need == 0 || src_rgba.len() < need {
        return Err("Invalid source buffer".into());
    }
    let mut buf16 = Vec::with_capacity(need);
    for &b in &src_rgba[..need] {
        buf16.push((b as u16) * 257);
    }
    let img = ImageBuffer::<Rgba<u16>, Vec<u16>>::from_raw(w, h, buf16)
        .ok_or_else(|| "Invalid 16-bit image dimensions".to_string())?;
    save_image_atomic(&img, out_path).map_err(|e| format!("Failed saving 16-bit image: {e}"))?;
    Ok(out_path.display().to_string())
}

/// Export true 16-bit RGBA PNG or TIFF from normalized `[0..1]` float RGBA without 8-bit quantization (BUG-001).
pub fn export_16bit_image_f32(src_f32_rgba: &[f32], w: u32, h: u32, out_path: &Path) -> Result<String, String> {
    let need = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).unwrap_or(0);
    if w == 0 || h == 0 || need == 0 || src_f32_rgba.len() < need {
        return Err("Invalid float source buffer".into());
    }
    let mut buf16 = Vec::with_capacity(need);
    for &v in &src_f32_rgba[..need] {
        let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        buf16.push((clamped * 65535.0).round() as u16);
    }
    let img = ImageBuffer::<Rgba<u16>, Vec<u16>>::from_raw(w, h, buf16)
        .ok_or_else(|| "Invalid 16-bit image dimensions".to_string())?;
    save_image_atomic(&img, out_path).map_err(|e| format!("Failed saving 16-bit image: {e}"))?;
    Ok(out_path.display().to_string())
}

fn encode_rgbe_pixel(r: f32, g: f32, b: f32) -> [u8; 4] {
    let r = if r.is_finite() { r.max(0.0) } else { 0.0 };
    let g = if g.is_finite() { g.max(0.0) } else { 0.0 };
    let b = if b.is_finite() { b.max(0.0) } else { 0.0 };
    let max_c = r.max(g).max(b);
    if max_c < 1e-32 {
        [0, 0, 0, 0]
    } else {
        let exp = max_c.log2().floor() as i32 + 1;
        let scale = 256.0 / (2.0f32).powi(exp);
        [
            (r * scale).clamp(0.0, 255.0) as u8,
            (g * scale).clamp(0.0, 255.0) as u8,
            (b * scale).clamp(0.0, 255.0) as u8,
            (exp + 128).clamp(0, 255) as u8,
        ]
    }
}

/// Export linear-light Radiance `.hdr` (RGBE 32-bit float dynamic range, `R43`).
pub fn export_linear_hdr(src_rgba: &[u8], w: u32, h: u32, out_path: &Path) -> Result<String, String> {
    let need = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).unwrap_or(0);
    if w == 0 || h == 0 || need == 0 || src_rgba.len() < need {
        return Err("Invalid source buffer".into());
    }
    let mut bytes = Vec::with_capacity(need + 128);
    bytes.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n");
    bytes.extend_from_slice(format!("-Y {h} +X {w}\n").as_bytes());
    for px in src_rgba[..need].chunks_exact(4) {
        let rgbe = encode_rgbe_pixel(
            srgb_u8_to_linear(px[0]),
            srgb_u8_to_linear(px[1]),
            srgb_u8_to_linear(px[2]),
        );
        bytes.extend_from_slice(&rgbe);
    }
    ensure_parent_dir(out_path)?;
    crate::project_io::atomic_write_verified(out_path, &bytes)
        .map_err(|e| format!("Failed saving HDR: {e}"))?;
    Ok(out_path.display().to_string())
}

/// Export true scene-linear float RGBA (preserving values > 1.0) to Radiance `.hdr` (BUG-002).
pub fn export_linear_hdr_f32(src_linear_rgba: &[f32], w: u32, h: u32, out_path: &Path) -> Result<String, String> {
    let need = (w as usize).checked_mul(h as usize).and_then(|n| n.checked_mul(4)).unwrap_or(0);
    if w == 0 || h == 0 || need == 0 || src_linear_rgba.len() < need {
        return Err("Invalid float source buffer".into());
    }
    let mut bytes = Vec::with_capacity(need + 128);
    bytes.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n");
    bytes.extend_from_slice(format!("-Y {h} +X {w}\n").as_bytes());
    for px in src_linear_rgba[..need].chunks_exact(4) {
        bytes.extend_from_slice(&encode_rgbe_pixel(px[0], px[1], px[2]));
    }
    ensure_parent_dir(out_path)?;
    crate::project_io::atomic_write_verified(out_path, &bytes)
        .map_err(|e| format!("Failed saving HDR: {e}"))?;
    Ok(out_path.display().to_string())
}

/// Decode Radiance `.hdr` (both uncompressed and adaptive RLE RGBE) into scene-linear `Vec<f32>` RGBA (BUG-002).
pub fn decode_radiance_hdr(bytes: &[u8]) -> Result<(Vec<f32>, u32, u32), String> {
    if !(bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE")) {
        return Err("Not a Radiance HDR file (missing #?RADIANCE header)".into());
    }
    // Find blank line separating header from resolution line
    let mut pos = 0usize;
    let mut found_blank = false;
    while pos < bytes.len() {
        let line_end = bytes[pos..].iter().position(|&b| b == b'\n').map(|o| pos + o).unwrap_or(bytes.len());
        let line = &bytes[pos..line_end];
        pos = (line_end + 1).min(bytes.len());
        if line.is_empty() || line == b"\r" {
            found_blank = true;
            break;
        }
    }
    if !found_blank || pos >= bytes.len() {
        return Err("Malformed Radiance HDR header".into());
    }
    let res_end = bytes[pos..].iter().position(|&b| b == b'\n').map(|o| pos + o).unwrap_or(bytes.len());
    let res_line = std::str::from_utf8(&bytes[pos..res_end]).unwrap_or("").trim();
    pos = (res_end + 1).min(bytes.len());
    let parts: Vec<&str> = res_line.split_whitespace().collect();
    if parts.len() != 4 || parts[0] != "-Y" || parts[2] != "+X" {
        return Err(format!("Unsupported Radiance HDR resolution line '{res_line}'"));
    }
    let h: u32 = parts[1].parse().map_err(|_| "Invalid HDR height")?;
    let w: u32 = parts[3].parse().map_err(|_| "Invalid HDR width")?;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return Err(format!("Invalid HDR dimensions {w}x{h}"));
    }
    let wi = w as usize;
    let hi = h as usize;
    let pixel_count = wi.checked_mul(hi).ok_or_else(|| "HDR dimensions overflow".to_string())?;
    if pixel_count > 64_000_000 {
        return Err(format!("HDR image {w}x{h} exceeds 64 MP safety cap"));
    }
    // Each scanline requires at least 4 bytes (RLE header or uncompressed RGBE)
    let remaining = bytes.len().saturating_sub(pos);
    let min_bytes = if wi >= 8 && wi <= 0x7FFF {
        hi.saturating_mul(4)
    } else {
        pixel_count.saturating_mul(4)
    };
    if remaining < min_bytes {
        return Err(format!(
            "Truncated Radiance HDR payload ({remaining} bytes for {w}x{h})"
        ));
    }
    let mut out = vec![0.0f32; pixel_count * 4];
    let mut scan = vec![0u8; wi * 4];
    for y in 0..hi {
        let is_new_rle = wi >= 8
            && wi <= 0x7FFF
            && pos + 4 <= bytes.len()
            && bytes[pos] == 2
            && bytes[pos + 1] == 2
            && ((bytes[pos + 2] as usize) << 8 | bytes[pos + 3] as usize) == wi;
        if is_new_rle {
            pos += 4;
            for ch in 0..4usize {
                let mut x = 0usize;
                while x < wi {
                    if pos >= bytes.len() {
                        return Err("Truncated Radiance HDR RLE stream".into());
                    }
                    let count = bytes[pos] as usize;
                    pos += 1;
                    if count > 128 {
                        let run = count - 128;
                        if pos >= bytes.len() || x + run > wi {
                            return Err("Corrupt Radiance HDR RLE run".into());
                        }
                        let val = bytes[pos];
                        pos += 1;
                        for k in 0..run {
                            scan[(x + k) * 4 + ch] = val;
                        }
                        x += run;
                    } else {
                        if count == 0 || pos + count > bytes.len() || x + count > wi {
                            return Err("Corrupt Radiance HDR RLE literal".into());
                        }
                        for k in 0..count {
                            scan[(x + k) * 4 + ch] = bytes[pos + k];
                        }
                        pos += count;
                        x += count;
                    }
                }
            }
        } else {
            let row_bytes = wi * 4;
            if pos + row_bytes > bytes.len() {
                return Err("Truncated uncompressed Radiance HDR data".into());
            }
            scan.copy_from_slice(&bytes[pos..pos + row_bytes]);
            pos += row_bytes;
        }
        for x in 0..wi {
            let si = x * 4;
            let di = (y * wi + x) * 4;
            let e = scan[si + 3];
            if e == 0 {
                out[di] = 0.0;
                out[di + 1] = 0.0;
                out[di + 2] = 0.0;
            } else {
                let f = (2.0f32).powi(e as i32 - 128 - 8);
                out[di] = (scan[si] as f32 + 0.5) * f;
                out[di + 1] = (scan[si + 1] as f32 + 0.5) * f;
                out[di + 2] = (scan[si + 2] as f32 + 0.5) * f;
            }
            out[di + 3] = 1.0;
        }
    }
    Ok((out, w, h))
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
    let aw = w.checked_mul(cols).ok_or_else(|| "Sprite atlas width overflow".to_string())?;
    let ah = h.checked_mul(rows).ok_or_else(|| "Sprite atlas height overflow".to_string())?;
    let total_bytes = (aw as usize)
        .checked_mul(ah as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "Sprite atlas byte size overflow".to_string())?;
    if total_bytes > 512 * 1024 * 1024 {
        return Err(format!("Sprite atlas {}x{} exceeds 512 MB safety cap", aw, ah));
    }
    let frame_need = (w as usize) * (h as usize) * 4;
    let mut atlas = vec![0u8; total_bytes];
    let row_bytes = (w as usize) * 4;
    for (idx, frame) in frames.iter().enumerate() {
        if frame.len() < frame_need {
            return Err(format!("Sprite atlas frame {idx} truncated ({} < {frame_need} bytes)", frame.len()));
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
    save_image_atomic(&img, out_path).map_err(|e| format!("Failed saving sprite atlas: {e}"))?;
    Ok(out_path.display().to_string())
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// Export true native vector geometry from an `ImageDocument` (Shape, Solid, Text, Groups, transforms,
/// opacity, physical mm dimensions, crop marks) WITHOUT rasterizing first (`IMP-016` / `A46`).
pub fn export_composition_geometry_svg(
    doc: &crate::compositor::ImageDocument,
    out_path: &Path,
    ppi: f32,
    bleed_mm: f32,
    crop_marks: bool,
) -> Result<SvgExportReport, String> {
    use crate::compositor::{ImageLayer, ImageLayerContent, ShapeKind};
    let w = doc.canvas_width.max(1);
    let h = doc.canvas_height.max(1);
    let safe_ppi = if ppi.is_finite() { ppi.clamp(72.0, 2400.0) } else { 300.0 };
    let safe_bleed = if bleed_mm.is_finite() { bleed_mm.clamp(0.0, 25.0) } else { 3.0 };
    let width_mm = (w as f32 / safe_ppi) * 25.4 + safe_bleed * 2.0;
    let height_mm = (h as f32 / safe_ppi) * 25.4 + safe_bleed * 2.0;
    let bleed_px = (safe_bleed / 25.4) * safe_ppi;
    let total_w = w as f32 + bleed_px * 2.0;
    let total_h = h as f32 + bleed_px * 2.0;

    let mut svg = String::with_capacity(8192);
    let _ = writeln!(svg, r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width_mm:.2}mm" height="{height_mm:.2}mm" viewBox="0 0 {total_w:.2} {total_h:.2}">"#
    );
    let bg = doc.background_rgba;
    if bg[3] > 0 {
        let _ = writeln!(
            svg,
            r##"  <rect x="0" y="0" width="{total_w:.2}" height="{total_h:.2}" fill="#{0:02X}{1:02X}{2:02X}" fill-opacity="{3:.3}"/>"##,
            bg[0], bg[1], bg[2], bg[3] as f32 / 255.0
        );
    }
    let _ = writeln!(svg, r#"  <g transform="translate({bleed_px:.2},{bleed_px:.2})">"#);

    let mut prim_count = 0usize;
    fn walk_svg(
        layers: &[ImageLayer],
        cw: f32,
        ch: f32,
        svg: &mut String,
        prims: &mut usize,
    ) {
        for l in layers {
            if !l.visible || l.guide_layer || l.field_only || l.opacity <= 1e-4 {
                continue;
            }
            let tf = &l.transform;
            let cx = cw * tf.anchor_x;
            let cy = ch * tf.anchor_y;
            let _ = writeln!(
                svg,
                r#"    <g id="layer-{}" opacity="{:.3}" transform="translate({:.2},{:.2}) rotate({:.2}) scale({:.4},{:.4}) translate({:.2},{:.2})">"#,
                l.id,
                l.opacity.clamp(0.0, 1.0),
                cx + tf.pos_x,
                cy + tf.pos_y,
                tf.rotation_deg,
                tf.scale_x,
                tf.scale_y,
                -cx,
                -cy
            );
            match &l.content {
                ImageLayerContent::Solid { color } => {
                    let _ = writeln!(
                        svg,
                        r##"      <rect x="0" y="0" width="{cw:.2}" height="{ch:.2}" fill="#{0:02X}{1:02X}{2:02X}" fill-opacity="{3:.3}"/>"##,
                        color[0], color[1], color[2], color[3] as f32 / 255.0
                    );
                    *prims += 1;
                }
                ImageLayerContent::Shape {
                    shape, fill, stroke, stroke_px, corner_radius, width_frac, height_frac,
                } => {
                    let sw = (cw * width_frac.clamp(0.01, 2.0)).max(1.0);
                    let sh = (ch * height_frac.clamp(0.01, 2.0)).max(1.0);
                    let x0 = (cw - sw) * 0.5;
                    let y0 = (ch - sh) * 0.5;
                    let mx = cw * 0.5;
                    let my = ch * 0.5;
                    let fill_attr = format!(
                        r##"fill="#{0:02X}{1:02X}{2:02X}" fill-opacity="{3:.3}""##,
                        fill[0], fill[1], fill[2], fill[3] as f32 / 255.0
                    );
                    let stroke_attr = if *stroke_px > 0.05 && stroke[3] > 0 {
                        format!(
                            r##" stroke="#{0:02X}{1:02X}{2:02X}" stroke-opacity="{3:.3}" stroke-width="{4:.2}""##,
                            stroke[0], stroke[1], stroke[2], stroke[3] as f32 / 255.0, stroke_px
                        )
                    } else {
                        String::new()
                    };
                    match shape {
                        ShapeKind::Rect => {
                            let _ = writeln!(svg, r#"      <rect x="{x0:.2}" y="{y0:.2}" width="{sw:.2}" height="{sh:.2}" {fill_attr}{stroke_attr}/>"#);
                        }
                        ShapeKind::RoundedRect => {
                            let rx = (sw.min(sh) * corner_radius.clamp(0.0, 0.5)).max(0.0);
                            let _ = writeln!(svg, r#"      <rect x="{x0:.2}" y="{y0:.2}" width="{sw:.2}" height="{sh:.2}" rx="{rx:.2}" ry="{rx:.2}" {fill_attr}{stroke_attr}/>"#);
                        }
                        ShapeKind::Ellipse => {
                            let _ = writeln!(svg, r#"      <ellipse cx="{mx:.2}" cy="{my:.2}" rx="{:.2}" ry="{:.2}" {fill_attr}{stroke_attr}/>"#, sw * 0.5, sh * 0.5);
                        }
                        ShapeKind::Ring => {
                            let r = sw.min(sh) * 0.42;
                            let rw = (sw.min(sh) * 0.12).max(*stroke_px).max(1.0);
                            let _ = writeln!(
                                svg,
                                r##"      <circle cx="{mx:.2}" cy="{my:.2}" r="{r:.2}" fill="none" stroke="#{0:02X}{1:02X}{2:02X}" stroke-width="{rw:.2}"/>"##,
                                fill[0], fill[1], fill[2]
                            );
                        }
                        ShapeKind::Triangle => {
                            let _ = writeln!(
                                svg,
                                r#"      <polygon points="{mx:.2},{y0:.2} {:.2},{:.2} {x0:.2},{:.2}" {fill_attr}{stroke_attr}/>"#,
                                x0 + sw, y0 + sh, y0 + sh
                            );
                        }
                        ShapeKind::Diamond => {
                            let _ = writeln!(
                                svg,
                                r#"      <polygon points="{mx:.2},{y0:.2} {:.2},{my:.2} {mx:.2},{:.2} {x0:.2},{my:.2}" {fill_attr}{stroke_attr}/>"#,
                                x0 + sw, y0 + sh
                            );
                        }
                        ShapeKind::Star => {
                            let mut pts = String::new();
                            let r_out = sw.min(sh) * 0.5;
                            let r_in = r_out * 0.42;
                            for k in 0..10 {
                                let ang = -std::f32::consts::FRAC_PI_2 + (k as f32) * std::f32::consts::PI / 5.0;
                                let r = if k % 2 == 0 { r_out } else { r_in };
                                let _ = write!(pts, "{:.2},{:.2} ", mx + ang.cos() * r, my + ang.sin() * r);
                            }
                            let _ = writeln!(svg, r#"      <polygon points="{}" {fill_attr}{stroke_attr}/>"#, pts.trim());
                        }
                    }
                    *prims += 1;
                }
                ImageLayerContent::Text { text, size_px, color, .. } => {
                    let esc = xml_escape(text);
                    let tx = cw * 0.5;
                    let ty = ch * 0.5;
                    let fs = size_px.max(6.0);
                    let _ = writeln!(
                        svg,
                        r##"      <text x="{tx:.2}" y="{ty:.2}" font-size="{fs:.1}" text-anchor="middle" dominant-baseline="central" fill="#{0:02X}{1:02X}{2:02X}" fill-opacity="{3:.3}">{esc}</text>"##,
                        color[0], color[1], color[2], color[3] as f32 / 255.0
                    );
                    *prims += 1;
                }
                ImageLayerContent::Group { children } => {
                    walk_svg(children, cw, ch, svg, prims);
                }
                _ => {}
            }
            let _ = writeln!(svg, "    </g>");
        }
    }

    walk_svg(&doc.layers, w as f32, h as f32, &mut svg, &mut prim_count);
    let _ = writeln!(svg, "  </g>");
    if crop_marks && bleed_px >= 2.0 {
        let m = (bleed_px * 0.75).max(4.0);
        let x1 = bleed_px;
        let y1 = bleed_px;
        let x2 = bleed_px + w as f32;
        let y2 = bleed_px + h as f32;
        let _ = writeln!(svg, r##"  <g stroke="#000000" stroke-width="0.5" fill="none">"##);
        let _ = writeln!(svg, r#"    <path d="M {x1:.2} 0 V {m:.2} M 0 {y1:.2} H {m:.2} M {x2:.2} 0 V {m:.2} M {total_w:.2} {y1:.2} H {:.2} M {x1:.2} {total_h:.2} V {:.2} M 0 {y2:.2} H {m:.2} M {x2:.2} {total_h:.2} V {:.2} M {total_w:.2} {y2:.2} H {:.2}"/>"#, total_w - m, total_h - m, total_h - m, total_w - m);
        let _ = writeln!(svg, "  </g>");
    }
    let _ = writeln!(svg, "</svg>");

    ensure_parent_dir(out_path)?;
    crate::project_io::atomic_write_verified(out_path, svg.as_bytes())
        .map_err(|e| format!("Failed writing composition SVG: {e}"))?;
    Ok(SvgExportReport {
        path: out_path.display().to_string(),
        mode: "composition_geometry".into(),
        primitive_count: prim_count,
        width_mm,
        height_mm,
        bytes: svg.len(),
    })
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
