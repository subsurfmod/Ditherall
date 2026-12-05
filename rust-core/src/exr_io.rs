// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure-Rust OpenEXR 2.0 (`.exr`) Single-Part Scanline Reader & Writer (`SYN-036` / `GL-02` / `GL-06`).
//!
//! - Preserves full scene-linear RGBA `f32` dynamic range (including `< 0.0` negative gamut values,
//!   `> 1.0` HDR highlights, and full linear alpha).
//! - Writer emits standards-compliant uncompressed single-part scanline OpenEXR 2.0 (`FLOAT` RGBA
//!   in canonical alphabetical channel order `A, B, G, R`) atomically via `atomic_write_verified`.
//! - Decoder validates magic/version/attributes, supports both `FLOAT (32-bit)` and IEEE-754
//!   `HALF (16-bit)` channels (plus grayscale `Y`), and enforces pixel/byte bounds BEFORE allocating
//!   to defend against malformed/OOM-bomb files.

use std::path::Path;

/// Standard OpenEXR magic bytes (`20000630u32` little-endian).
pub const EXR_MAGIC: [u8; 4] = [0x76, 0x2F, 0x31, 0x01];

/// Maximum decoded or encoded pixel count (`64 MP`, prevents OOM bombs on corrupt headers).
pub const MAX_EXR_PIXELS: usize = 64_000_000;

/// Maximum on-disk file size accepted by `read_exr_rgba_f32` (1 GiB).
const MAX_EXR_FILE_BYTES: u64 = 1024 * 1024 * 1024;

const EXR_VERSION_NUMBER: u32 = 2;
const EXR_FLAG_TILED: u32 = 0x0000_0200;
const EXR_FLAG_DEEP: u32 = 0x0000_0800;
const EXR_FLAG_MULTIPART: u32 = 0x0000_1000;

const PIXEL_TYPE_UINT: i32 = 0;
const PIXEL_TYPE_HALF: i32 = 1;
const PIXEL_TYPE_FLOAT: i32 = 2;

const COMPRESSION_NONE: u8 = 0;
const LINE_ORDER_INCREASING_Y: u8 = 0;

/// Exact IEEE-754 binary16 (`HALF`) to binary32 (`f32`) conversion.
/// Preserves signed zeros, subnormals, normalized values, infinities, and NaN payloads.
#[inline]
pub fn half_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;

    if exp == 0 {
        if frac == 0 {
            return f32::from_bits(sign);
        }
        // Subnormal half: (-1)^sign * 2^-14 * (frac / 2^10)
        let mut m = frac;
        let mut e: i32 = -14;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03FF;
        let f_exp = ((e + 127) as u32) << 23;
        let f_frac = m << 13;
        f32::from_bits(sign | f_exp | f_frac)
    } else if exp == 31 {
        // Infinity (frac == 0) or NaN (frac != 0)
        let f_exp = 0xFFu32 << 23;
        let f_frac = frac << 13;
        f32::from_bits(sign | f_exp | f_frac)
    } else {
        // Normalized half
        let f_exp = (exp + 112) << 23;
        let f_frac = frac << 13;
        f32::from_bits(sign | f_exp | f_frac)
    }
}

/// Convert `f32` to IEEE-754 binary16 (`HALF`) using round-to-nearest-even.
#[inline]
pub fn f32_to_half(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let frac = bits & 0x007F_FFFF;

    if exp == 255 {
        // Inf or NaN
        if frac == 0 {
            return sign | 0x7C00;
        }
        let nan_frac = ((frac >> 13) as u16).max(1);
        return sign | 0x7C00 | nan_frac;
    }

    let h_exp = exp - 112; // 127 - 15
    if h_exp >= 31 {
        // Overflow to infinity
        return sign | 0x7C00;
    }
    if h_exp <= 0 {
        if h_exp < -10 {
            return sign;
        }
        let mant = frac | 0x0080_0000;
        let shift = (14 - h_exp) as u32;
        let half_lsb = 1u32 << (shift - 1);
        let rounded = mant + half_lsb + ((mant >> shift) & 1) - 1;
        return sign | ((rounded >> shift) as u16);
    }

    // Normalized with round-to-nearest-even
    let round_bit = 0x0000_1000u32;
    let rounded = frac + round_bit - 1 + ((frac >> 13) & 1);
    if (rounded & 0x0080_0000) != 0 {
        let next_exp = h_exp + 1;
        if next_exp >= 31 {
            return sign | 0x7C00;
        }
        return sign | ((next_exp as u16) << 10);
    }
    sign | ((h_exp as u16) << 10) | ((rounded >> 13) as u16)
}

fn push_attr(buf: &mut Vec<u8>, name: &str, ty: &str, value: &[u8]) {
    buf.extend_from_slice(name.as_bytes());
    buf.push(0);
    buf.extend_from_slice(ty.as_bytes());
    buf.push(0);
    buf.extend_from_slice(&(value.len() as i32).to_le_bytes());
    buf.extend_from_slice(value);
}

fn push_channel_entry(chlist: &mut Vec<u8>, name: &str, pixel_type: i32, p_linear: u8) {
    chlist.extend_from_slice(name.as_bytes());
    chlist.push(0);
    chlist.extend_from_slice(&pixel_type.to_le_bytes());
    chlist.push(p_linear);
    chlist.extend_from_slice(&[0u8; 3]); // reserved
    chlist.extend_from_slice(&1i32.to_le_bytes()); // xSampling = 1
    chlist.extend_from_slice(&1i32.to_le_bytes()); // ySampling = 1
}

/// Encode interleaved scene-linear RGBA `f32` pixels into an uncompressed OpenEXR 2.0 byte buffer.
pub fn encode_exr_rgba_f32(rgba_f32: &[f32], w: u32, h: u32) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 {
        return Err(format!("EXR dimensions must be positive (got {w}x{h})"));
    }
    if w > i32::MAX as u32 || h > i32::MAX as u32 {
        return Err(format!("EXR dimensions {w}x{h} exceed i32 range"));
    }
    let wi = w as usize;
    let hi = h as usize;
    let pixels = wi
        .checked_mul(hi)
        .ok_or_else(|| format!("EXR pixel count overflow for {w}x{h}"))?;
    if pixels > MAX_EXR_PIXELS {
        return Err(format!(
            "EXR pixel count {pixels} exceeds safety limit {MAX_EXR_PIXELS}"
        ));
    }
    let expected_floats = pixels
        .checked_mul(4)
        .ok_or_else(|| "EXR RGBA float buffer size overflow".to_string())?;
    if rgba_f32.len() < expected_floats {
        return Err(format!(
            "EXR RGBA buffer too small: need {expected_floats} floats for {w}x{h}, got {}",
            rgba_f32.len()
        ));
    }
    let row_data_bytes = (wi as u64)
        .checked_mul(16)
        .ok_or_else(|| "EXR scanline byte size overflow".to_string())?;
    if row_data_bytes > i32::MAX as u64 {
        return Err(format!("EXR scanline byte size {row_data_bytes} exceeds i32::MAX"));
    }

    let chunk_size = 8u64 + row_data_bytes;
    let est_total = 512usize
        .saturating_add(hi.saturating_mul(8))
        .saturating_add(hi.saturating_mul(chunk_size as usize));
    let mut buf = Vec::with_capacity(est_total);

    // 1. Magic + Version (2, single-part scanline, flags = 0)
    buf.extend_from_slice(&EXR_MAGIC);
    buf.extend_from_slice(&EXR_VERSION_NUMBER.to_le_bytes());

    // 2. Header attributes
    // channels: alphabetical A, B, G, R (FLOAT = 2, pLinear = 0, sampling 1x1)
    let mut chlist = Vec::with_capacity(73);
    push_channel_entry(&mut chlist, "A", PIXEL_TYPE_FLOAT, 0);
    push_channel_entry(&mut chlist, "B", PIXEL_TYPE_FLOAT, 0);
    push_channel_entry(&mut chlist, "G", PIXEL_TYPE_FLOAT, 0);
    push_channel_entry(&mut chlist, "R", PIXEL_TYPE_FLOAT, 0);
    chlist.push(0); // end of chlist
    push_attr(&mut buf, "channels", "chlist", &chlist);

    push_attr(&mut buf, "compression", "compression", &[COMPRESSION_NONE]);

    let mut box2i = [0u8; 16];
    box2i[0..4].copy_from_slice(&0i32.to_le_bytes());
    box2i[4..8].copy_from_slice(&0i32.to_le_bytes());
    box2i[8..12].copy_from_slice(&((w - 1) as i32).to_le_bytes());
    box2i[12..16].copy_from_slice(&((h - 1) as i32).to_le_bytes());
    push_attr(&mut buf, "dataWindow", "box2i", &box2i);
    push_attr(&mut buf, "displayWindow", "box2i", &box2i);

    push_attr(&mut buf, "lineOrder", "lineOrder", &[LINE_ORDER_INCREASING_Y]);
    push_attr(&mut buf, "pixelAspectRatio", "float", &1.0f32.to_le_bytes());

    let mut center = [0u8; 8];
    center[0..4].copy_from_slice(&0.0f32.to_le_bytes());
    center[4..8].copy_from_slice(&0.0f32.to_le_bytes());
    push_attr(&mut buf, "screenWindowCenter", "v2f", &center);
    push_attr(&mut buf, "screenWindowWidth", "float", &1.0f32.to_le_bytes());

    // End of header
    buf.push(0);

    // 3. Scanline offset table (h x u64 LE)
    let first_scanline_offset = (buf.len() as u64)
        .checked_add((hi as u64) * 8)
        .ok_or_else(|| "EXR offset table overflow".to_string())?;
    for y in 0..hi {
        let off = first_scanline_offset + (y as u64) * chunk_size;
        buf.extend_from_slice(&off.to_le_bytes());
    }

    // 4. Scanline chunks: y (i32), pixel_data_size (i32 = w*16), planar A[w], B[w], G[w], R[w]
    let row_data_i32 = row_data_bytes as i32;
    for y in 0..hi {
        buf.extend_from_slice(&(y as i32).to_le_bytes());
        buf.extend_from_slice(&row_data_i32.to_le_bytes());
        let row_start = y * wi * 4;
        // Planar order matches chlist alphabetical order: A (3), B (2), G (1), R (0)
        for &ch_idx in &[3usize, 2usize, 1usize, 0usize] {
            for x in 0..wi {
                let v = rgba_f32[row_start + x * 4 + ch_idx];
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
    }

    Ok(buf)
}

/// Write scene-linear RGBA `f32` pixels to an uncompressed OpenEXR 2.0 `.exr` file atomically.
/// Returns the verified content fingerprint hex digest on success.
pub fn write_exr_rgba_f32(rgba_f32: &[f32], w: u32, h: u32, out_path: &Path) -> Result<String, String> {
    let bytes = encode_exr_rgba_f32(rgba_f32, w, h)?;
    crate::project_io::atomic_write_verified(out_path, &bytes)
}

#[derive(Debug, Clone)]
struct ExrChannel {
    name: String,
    pixel_type: i32,
}

impl ExrChannel {
    fn byte_width(&self) -> Option<usize> {
        match self.pixel_type {
            PIXEL_TYPE_UINT => Some(4),
            PIXEL_TYPE_HALF => Some(2),
            PIXEL_TYPE_FLOAT => Some(4),
            _ => None,
        }
    }
}

fn read_cstr<'a>(bytes: &'a [u8], pos: &mut usize, max_len: usize) -> Result<&'a str, String> {
    let start = *pos;
    let limit = bytes.len().min(start.saturating_add(max_len + 1));
    let Some(rel_nul) = bytes[start..limit].iter().position(|&b| b == 0) else {
        return Err("Truncated or unterminated OpenEXR string".into());
    };
    let s = std::str::from_utf8(&bytes[start..start + rel_nul])
        .map_err(|_| "Invalid UTF-8 in OpenEXR header string".to_string())?;
    *pos = start + rel_nul + 1;
    Ok(s)
}

fn read_i32_le(bytes: &[u8], pos: &mut usize) -> Result<i32, String> {
    if pos.saturating_add(4) > bytes.len() {
        return Err("Unexpected EOF reading OpenEXR i32".into());
    }
    let v = i32::from_le_bytes([bytes[*pos], bytes[*pos + 1], bytes[*pos + 2], bytes[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

fn read_u64_le(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
    if pos.saturating_add(8) > bytes.len() {
        return Err("Unexpected EOF reading OpenEXR u64".into());
    }
    let v = u64::from_le_bytes([
        bytes[*pos],
        bytes[*pos + 1],
        bytes[*pos + 2],
        bytes[*pos + 3],
        bytes[*pos + 4],
        bytes[*pos + 5],
        bytes[*pos + 6],
        bytes[*pos + 7],
    ]);
    *pos += 8;
    Ok(v)
}

fn compression_name(code: u8) -> &'static str {
    match code {
        0 => "NO_COMPRESSION",
        1 => "RLE",
        2 => "ZIPS",
        3 => "ZIP",
        4 => "PIZ",
        5 => "PXR24",
        6 => "B44",
        7 => "B44A",
        8 => "DWAA",
        9 => "DWAB",
        _ => "UNKNOWN",
    }
}

/// Decode an uncompressed single-part scanline OpenEXR 2.0 byte buffer (`FLOAT` or `HALF` channels)
/// into interleaved scene-linear RGBA `f32` pixels.
///
/// - Defaults alpha to `1.0` if no `"A"` channel is present.
/// - Duplicates luminance `"Y"` into `R, G, B` if only grayscale `"Y"` is present.
/// - Guards against OOM bombs by validating total pixel count (`<= 64_000_000`) and verifying
///   remaining file bytes BEFORE allocating the output image buffer.
pub fn decode_exr_rgba_f32(bytes: &[u8]) -> Result<(Vec<f32>, u32, u32), String> {
    if bytes.len() < 8 {
        return Err("OpenEXR file too short (< 8 bytes)".into());
    }
    if bytes[0..4] != EXR_MAGIC {
        return Err("Invalid OpenEXR magic header".into());
    }

    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let ver_num = version & 0xFF;
    if ver_num != EXR_VERSION_NUMBER {
        return Err(format!("Unsupported OpenEXR format version {ver_num} (expected 2)"));
    }
    if (version & EXR_FLAG_TILED) != 0 {
        return Err("Tiled OpenEXR images are not supported (expected single-part scanline)".into());
    }
    if (version & EXR_FLAG_DEEP) != 0 {
        return Err("Deep-data OpenEXR images are not supported".into());
    }
    if (version & EXR_FLAG_MULTIPART) != 0 {
        return Err("Multi-part OpenEXR images are not supported (expected single-part scanline)".into());
    }

    let mut pos = 8usize;
    let mut channels: Option<Vec<ExrChannel>> = None;
    let mut compression: Option<u8> = None;
    let mut data_window: Option<(i32, i32, i32, i32)> = None;

    // Parse header attributes until empty attribute name (0x00)
    let mut attr_count = 0usize;
    loop {
        if pos >= bytes.len() {
            return Err("Unexpected EOF inside OpenEXR header".into());
        }
        if bytes[pos] == 0 {
            pos += 1;
            break;
        }
        attr_count += 1;
        if attr_count > 4096 {
            return Err("OpenEXR header contains too many attributes".into());
        }

        let attr_name = read_cstr(bytes, &mut pos, 255)?;
        let attr_type = read_cstr(bytes, &mut pos, 255)?;
        let attr_size = read_i32_le(bytes, &mut pos)?;
        if attr_size < 0 {
            return Err(format!("Negative size {attr_size} on OpenEXR attribute '{attr_name}'"));
        }
        let attr_len = attr_size as usize;
        let attr_end = pos
            .checked_add(attr_len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| format!("OpenEXR attribute '{attr_name}' extends past EOF"))?;
        let val = &bytes[pos..attr_end];
        pos = attr_end;

        match attr_name {
            "channels" if attr_type == "chlist" => {
                let mut cp = 0usize;
                let mut chs = Vec::new();
                while cp < val.len() {
                    if val[cp] == 0 {
                        break;
                    }
                    let ch_name = read_cstr(val, &mut cp, 255)?.to_string();
                    if cp + 16 > val.len() {
                        return Err(format!("Truncated OpenEXR channel descriptor '{ch_name}'"));
                    }
                    let pixel_type = read_i32_le(val, &mut cp)?;
                    let _p_linear = val[cp];
                    cp += 4; // pLinear (1) + reserved (3)
                    let x_sampling = read_i32_le(val, &mut cp)?;
                    let y_sampling = read_i32_le(val, &mut cp)?;
                    if x_sampling != 1 || y_sampling != 1 {
                        return Err(format!(
                            "Subsampled OpenEXR channel '{ch_name}' ({x_sampling}x{y_sampling}) is not supported"
                        ));
                    }
                    if !matches!(pixel_type, PIXEL_TYPE_UINT | PIXEL_TYPE_HALF | PIXEL_TYPE_FLOAT) {
                        return Err(format!(
                            "Unsupported OpenEXR pixel_type {pixel_type} on channel '{ch_name}'"
                        ));
                    }
                    chs.push(ExrChannel {
                        name: ch_name,
                        pixel_type,
                    });
                }
                channels = Some(chs);
            }
            "compression" if attr_len == 1 => {
                compression = Some(val[0]);
            }
            "dataWindow" if attr_len == 16 => {
                let mut bp = 0usize;
                let x_min = read_i32_le(val, &mut bp)?;
                let y_min = read_i32_le(val, &mut bp)?;
                let x_max = read_i32_le(val, &mut bp)?;
                let y_max = read_i32_le(val, &mut bp)?;
                data_window = Some((x_min, y_min, x_max, y_max));
            }
            _ => {}
        }
    }

    let comp = compression.ok_or_else(|| "Missing required OpenEXR 'compression' attribute".to_string())?;
    if comp != COMPRESSION_NONE {
        return Err(format!(
            "Unsupported OpenEXR compression '{}' (code {comp}); only uncompressed (NO_COMPRESSION = 0) scanline EXR is supported",
            compression_name(comp)
        ));
    }

    let chs = channels
        .filter(|c| !c.is_empty())
        .ok_or_else(|| "Missing or empty OpenEXR 'channels' attribute".to_string())?;

    let (x_min, y_min, x_max, y_max) =
        data_window.ok_or_else(|| "Missing required OpenEXR 'dataWindow' attribute".to_string())?;
    if x_max < x_min || y_max < y_min {
        return Err(format!(
            "Invalid OpenEXR dataWindow ({x_min}, {y_min})..({x_max}, {y_max})"
        ));
    }

    let w_i64 = (x_max as i64) - (x_min as i64) + 1;
    let h_i64 = (y_max as i64) - (y_min as i64) + 1;
    if w_i64 <= 0 || h_i64 <= 0 || w_i64 > u32::MAX as i64 || h_i64 > u32::MAX as i64 {
        return Err(format!("OpenEXR dimensions {w_i64}x{h_i64} out of range"));
    }
    let w = w_i64 as u32;
    let h = h_i64 as u32;
    let wi = w as usize;
    let hi = h as usize;

    let total_pixels = wi
        .checked_mul(hi)
        .ok_or_else(|| format!("OpenEXR pixel count overflow for {w}x{h}"))?;
    if total_pixels > MAX_EXR_PIXELS {
        return Err(format!(
            "OpenEXR pixel count {total_pixels} ({w}x{h}) exceeds safety limit {MAX_EXR_PIXELS}"
        ));
    }

    // Calculate exact expected scanline byte size and verify remaining input length BEFORE allocating!
    let mut bytes_per_pixel = 0usize;
    for ch in &chs {
        let bw = ch
            .byte_width()
            .ok_or_else(|| format!("Unsupported pixel_type {} on channel '{}'", ch.pixel_type, ch.name))?;
        bytes_per_pixel = bytes_per_pixel
            .checked_add(bw)
            .ok_or_else(|| "OpenEXR channel stride overflow".to_string())?;
    }
    let expected_row_bytes = (wi as u64)
        .checked_mul(bytes_per_pixel as u64)
        .ok_or_else(|| "OpenEXR scanline byte size overflow".to_string())?;
    let offset_table_bytes = (hi as u64)
        .checked_mul(8)
        .ok_or_else(|| "OpenEXR offset table size overflow".to_string())?;
    let min_scanline_bytes = (hi as u64)
        .checked_mul(8u64.saturating_add(expected_row_bytes))
        .ok_or_else(|| "OpenEXR payload size overflow".to_string())?;
    let min_remaining = offset_table_bytes
        .checked_add(min_scanline_bytes)
        .ok_or_else(|| "OpenEXR total payload overflow".to_string())?;

    let remaining = (bytes.len().saturating_sub(pos)) as u64;
    if remaining < min_remaining {
        return Err(format!(
            "Truncated OpenEXR payload: header declares {w}x{h} needing at least {min_remaining} bytes, only {remaining} bytes remain"
        ));
    }

    // Map channels to RGBA roles (supports R/G/B/A, case-insensitive fallbacks, or grayscale Y)
    let find_channel = |exact: &str, alt: &str| -> Option<usize> {
        chs.iter()
            .position(|c| c.name == exact)
            .or_else(|| chs.iter().position(|c| c.name.eq_ignore_ascii_case(alt)))
    };

    let idx_r = find_channel("R", "r");
    let idx_g = find_channel("G", "g");
    let idx_b = find_channel("B", "b");
    let idx_a = find_channel("A", "a");
    let idx_y = find_channel("Y", "y");
    let use_gray_y = idx_r.is_none() && idx_g.is_none() && idx_b.is_none() && idx_y.is_some();

    if !use_gray_y && idx_r.is_none() && idx_g.is_none() && idx_b.is_none() {
        return Err("OpenEXR image has no recognizable R/G/B or Y luminance channels".into());
    }

    // Read scanline offset table (h entries of u64 LE)
    let mut offsets = Vec::with_capacity(hi);
    for _ in 0..hi {
        offsets.push(read_u64_le(bytes, &mut pos)?);
    }

    let rgba_len = total_pixels
        .checked_mul(4)
        .ok_or_else(|| "OpenEXR output buffer overflow".to_string())?;
    let mut out = vec![0.0f32; rgba_len];
    if idx_a.is_none() {
        // Default opaque alpha when A channel is absent
        for px in out.chunks_exact_mut(4) {
            px[3] = 1.0;
        }
    }

    for &raw_off in &offsets {
        let off = usize::try_from(raw_off)
            .map_err(|_| format!("OpenEXR scanline offset {raw_off} overflows usize"))?;
        if off.saturating_add(8) > bytes.len() {
            return Err(format!("OpenEXR scanline offset {off} out of bounds"));
        }
        let mut sp = off;
        let y_coord = read_i32_le(bytes, &mut sp)?;
        let data_size = read_i32_le(bytes, &mut sp)?;
        if y_coord < y_min || y_coord > y_max {
            return Err(format!(
                "OpenEXR scanline y={y_coord} outside dataWindow [{y_min}..={y_max}]"
            ));
        }
        if data_size < 0 || (data_size as u64) != expected_row_bytes {
            return Err(format!(
                "OpenEXR scanline y={y_coord} has unexpected data size {data_size} (expected {expected_row_bytes})"
            ));
        }
        let data_end = sp
            .checked_add(data_size as usize)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| format!("OpenEXR scanline y={y_coord} extends past EOF"))?;

        let row_y = (y_coord - y_min) as usize;
        let row_base = row_y * wi * 4;
        let mut cursor = sp;

        for (ci, ch) in chs.iter().enumerate() {
            let target: Option<usize> = if use_gray_y && Some(ci) == idx_y {
                Some(4) // sentinel: copy to R, G, B
            } else if Some(ci) == idx_r {
                Some(0)
            } else if Some(ci) == idx_g {
                Some(1)
            } else if Some(ci) == idx_b {
                Some(2)
            } else if Some(ci) == idx_a {
                Some(3)
            } else {
                None
            };

            let bw = ch.byte_width().unwrap_or(4);
            let plane_bytes = wi * bw;
            if cursor + plane_bytes > data_end {
                return Err(format!("Truncated channel '{}' on scanline y={y_coord}", ch.name));
            }

            if let Some(dst_ch) = target {
                match ch.pixel_type {
                    PIXEL_TYPE_FLOAT => {
                        for x in 0..wi {
                            let o = cursor + x * 4;
                            let v = f32::from_le_bytes([
                                bytes[o],
                                bytes[o + 1],
                                bytes[o + 2],
                                bytes[o + 3],
                            ]);
                            let p = row_base + x * 4;
                            if dst_ch == 4 {
                                out[p] = v;
                                out[p + 1] = v;
                                out[p + 2] = v;
                            } else {
                                out[p + dst_ch] = v;
                            }
                        }
                    }
                    PIXEL_TYPE_HALF => {
                        for x in 0..wi {
                            let o = cursor + x * 2;
                            let bits = u16::from_le_bytes([bytes[o], bytes[o + 1]]);
                            let v = half_to_f32(bits);
                            let p = row_base + x * 4;
                            if dst_ch == 4 {
                                out[p] = v;
                                out[p + 1] = v;
                                out[p + 2] = v;
                            } else {
                                out[p + dst_ch] = v;
                            }
                        }
                    }
                    PIXEL_TYPE_UINT => {
                        for x in 0..wi {
                            let o = cursor + x * 4;
                            let v = u32::from_le_bytes([
                                bytes[o],
                                bytes[o + 1],
                                bytes[o + 2],
                                bytes[o + 3],
                            ]) as f32;
                            let p = row_base + x * 4;
                            if dst_ch == 4 {
                                out[p] = v;
                                out[p + 1] = v;
                                out[p + 2] = v;
                            } else {
                                out[p + dst_ch] = v;
                            }
                        }
                    }
                    _ => {}
                }
            }
            cursor += plane_bytes;
        }
    }

    Ok((out, w, h))
}

/// Read an OpenEXR 2.0 `.exr` file from disk and decode to interleaved scene-linear RGBA `f32`.
pub fn read_exr_rgba_f32(path: &Path) -> Result<(Vec<f32>, u32, u32), String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("stat OpenEXR '{}': {e}", path.display()))?;
    if meta.len() > MAX_EXR_FILE_BYTES {
        return Err(format!(
            "OpenEXR '{}' exceeds safety file size limit ({} > {} bytes)",
            path.display(),
            meta.len(),
            MAX_EXR_FILE_BYTES
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| format!("read OpenEXR '{}': {e}", path.display()))?;
    decode_exr_rgba_f32(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_to_f32_handles_normals_subnormals_zeros_and_specials() {
        assert_eq!(half_to_f32(0x0000).to_bits(), 0.0f32.to_bits());
        assert_eq!(half_to_f32(0x8000).to_bits(), (-0.0f32).to_bits());
        assert_eq!(half_to_f32(0x3C00), 1.0f32);
        assert_eq!(half_to_f32(0xC000), -2.0f32);
        assert_eq!(half_to_f32(0x7BFF), 65504.0f32);
        // Smallest positive subnormal: 2^-24
        assert!((half_to_f32(0x0001) - 2.0f32.powi(-24)).abs() < 1e-12);
        // Largest subnormal: (1023/1024) * 2^-14
        let expected_max_sub = (1023.0f32 / 1024.0) * 2.0f32.powi(-14);
        assert!((half_to_f32(0x03FF) - expected_max_sub).abs() < 1e-12);
        // +Inf, -Inf, NaN
        assert!(half_to_f32(0x7C00).is_infinite() && half_to_f32(0x7C00).is_sign_positive());
        assert!(half_to_f32(0xFC00).is_infinite() && half_to_f32(0xFC00).is_sign_negative());
        assert!(half_to_f32(0x7E00).is_nan());
    }

    #[test]
    fn exr_f32_roundtrip_preserves_hdr_negative_and_alpha() {
        let (w, h) = (3u32, 2u32);
        let src: Vec<f32> = vec![
            -0.25, 0.0, 1.5, 0.25,
            12.75, 0.5, -3.5, 1.0,
            0.125, 4.0, 0.0, 0.0,
            100.5, -0.01, 0.99, 0.75,
            0.0, 0.0, 0.0, 0.5,
            3.1415925, 2.7182817, 1.4142135, 0.875,
        ];
        let encoded = encode_exr_rgba_f32(&src, w, h).expect("encode exr");
        assert_eq!(&encoded[0..4], &EXR_MAGIC);

        let (decoded, dw, dh) = decode_exr_rgba_f32(&encoded).expect("decode exr");
        assert_eq!((dw, dh), (w, h));
        assert_eq!(decoded.len(), src.len());
        for (a, b) in decoded.iter().zip(src.iter()) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn exr_decodes_half16_grayscale_y_with_default_alpha() {
        // Construct a minimal valid 2x1 HALF grayscale ("Y") OpenEXR file
        let mut buf = Vec::new();
        buf.extend_from_slice(&EXR_MAGIC);
        buf.extend_from_slice(&EXR_VERSION_NUMBER.to_le_bytes());

        let mut chlist = Vec::new();
        push_channel_entry(&mut chlist, "Y", PIXEL_TYPE_HALF, 0);
        chlist.push(0);
        push_attr(&mut buf, "channels", "chlist", &chlist);
        push_attr(&mut buf, "compression", "compression", &[COMPRESSION_NONE]);
        let mut box2i = [0u8; 16];
        box2i[8..12].copy_from_slice(&1i32.to_le_bytes()); // xMax = 1 -> w = 2, h = 1
        push_attr(&mut buf, "dataWindow", "box2i", &box2i);
        push_attr(&mut buf, "displayWindow", "box2i", &box2i);
        push_attr(&mut buf, "lineOrder", "lineOrder", &[LINE_ORDER_INCREASING_Y]);
        buf.push(0);

        let off = (buf.len() + 8) as u64;
        buf.extend_from_slice(&off.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes()); // y = 0
        buf.extend_from_slice(&4i32.to_le_bytes()); // 2 pixels * 2 bytes
        buf.extend_from_slice(&f32_to_half(2.5).to_le_bytes());
        buf.extend_from_slice(&f32_to_half(-0.5).to_le_bytes());

        let (rgba, w, h) = decode_exr_rgba_f32(&buf).expect("decode half Y exr");
        assert_eq!((w, h), (2, 1));
        assert_eq!(rgba, vec![2.5, 2.5, 2.5, 1.0, -0.5, -0.5, -0.5, 1.0]);
    }

    #[test]
    fn exr_rejects_oom_bomb_before_allocating() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&EXR_MAGIC);
        buf.extend_from_slice(&EXR_VERSION_NUMBER.to_le_bytes());
        let mut chlist = Vec::new();
        push_channel_entry(&mut chlist, "R", PIXEL_TYPE_FLOAT, 0);
        chlist.push(0);
        push_attr(&mut buf, "channels", "chlist", &chlist);
        push_attr(&mut buf, "compression", "compression", &[COMPRESSION_NONE]);
        let mut box2i = [0u8; 16];
        box2i[8..12].copy_from_slice(&9999i32.to_le_bytes());
        box2i[12..16].copy_from_slice(&9999i32.to_le_bytes()); // 100M px > 64M cap
        push_attr(&mut buf, "dataWindow", "box2i", &box2i);
        buf.push(0);

        let err = decode_exr_rgba_f32(&buf).unwrap_err();
        assert!(err.contains("exceeds safety limit"), "unexpected error: {err}");
    }
}
