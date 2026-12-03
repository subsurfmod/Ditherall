use std::collections::HashMap;
use serde::{Deserialize, Serialize};

use crate::config::RenderConfig;
use crate::nle::{apply_effect_layers_v2, BlendMode, EffectLayer};
use crate::render_core::{
    floral_spectral_stops, linear_to_srgb, sample_rgba_bicubic, sample_rgba_bilinear,
    sample_rgba_nearest, srgb_to_linear, BorderMode, CompiledGradient, GradientInterp, GradientStop,
    LayerMask, RenderContext,
};
use crate::signal_fx::LayerHistoryStore;

/// Distinguishes historical single-pipeline image mode from an explicit non-destructive stack (Doc 3 §3.2, P10/P11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageStackMode {
    /// Legacy v1 behavior: if `image_effect_layers` is empty, run the base `RenderConfig` pipeline.
    #[default]
    LegacySinglePipeline,
    /// Explicit stack: an empty stack means identity (no hidden automatic dithering!).
    ExplicitStack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SamplingKernel {
    Nearest,
    #[default]
    Bilinear,
    Bicubic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Transform2D {
    pub pos_x: f32,
    pub pos_y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub rotation_deg: f32,
    pub anchor_x: f32,
    pub anchor_y: f32,
    pub flip_h: bool,
    pub flip_v: bool,
    pub sampling: SamplingKernel,
}

impl Default for Transform2D {
    fn default() -> Self {
        Self {
            pos_x: 0.0,
            pos_y: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            rotation_deg: 0.0,
            anchor_x: 0.5,
            anchor_y: 0.5,
            flip_h: false,
            flip_v: false,
            sampling: SamplingKernel::Bilinear,
        }
    }
}

impl Transform2D {
    pub fn is_identity(&self) -> bool {
        self.pos_x.abs() < 1e-4
            && self.pos_y.abs() < 1e-4
            && (self.scale_x - 1.0).abs() < 1e-4
            && (self.scale_y - 1.0).abs() < 1e-4
            && self.rotation_deg.abs() < 1e-4
            && !self.flip_h
            && !self.flip_v
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GeneratorKind {
    #[default]
    ColorBars,
    Checker,
    Noise,
    LumaRamp,
    RadialEdge,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageLayerContent {
    /// Refers to the primary loaded image in the workspace.
    PrimaryMedia,
    /// Independent image file on disk (immutable asset).
    Media { path: String },
    Solid { color: [u8; 4] },
    Gradient {
        #[serde(default = "floral_spectral_stops")]
        stops: Vec<GradientStop>,
        #[serde(default)]
        angle_deg: f32,
        #[serde(default)]
        radial: bool,
    },
    Text {
        text: String,
        #[serde(default = "default_text_size")]
        size_px: f32,
        #[serde(default = "default_white_rgba")]
        color: [u8; 4],
        #[serde(default)]
        align: String, // "left" | "center" | "right"
        #[serde(default)]
        tracking_px: f32,
        #[serde(default = "default_line_spacing")]
        line_spacing: f32,
        #[serde(default)]
        outline_px: f32,
        #[serde(default = "default_black_rgba")]
        outline_color: [u8; 4],
        #[serde(default)]
        shadow_px: f32,
        #[serde(default)]
        bg_color: [u8; 4],
    },
    Generator {
        kind: GeneratorKind,
        #[serde(default = "default_gen_seed")]
        seed: u64,
        #[serde(default = "default_gen_scale")]
        scale: f32,
    },
    /// Processes the accumulated lower composite, then mixes back by opacity × mask.
    Adjustment,
    /// Isolated group: composites children into transparent canvas, then applies group FX & blends.
    Group { children: Vec<ImageLayer> },
}

fn default_text_size() -> f32 { 42.0 }
fn default_line_spacing() -> f32 { 1.25 }
fn default_white_rgba() -> [u8; 4] { [255, 255, 255, 255] }
fn default_black_rgba() -> [u8; 4] { [0, 0, 0, 255] }
fn default_gen_seed() -> u64 { 42 }
fn default_gen_scale() -> f32 { 16.0 }

impl Default for ImageLayerContent {
    fn default() -> Self {
        Self::PrimaryMedia
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageLayer {
    pub id: u64,
    pub name: String,
    pub visible: bool,
    pub locked: bool,
    pub solo: bool,
    pub opacity: f32,
    pub blend_mode: BlendMode,
    pub transform: Transform2D,
    pub mask: LayerMask,
    pub effects: Vec<EffectLayer>,
    pub content: ImageLayerContent,
}

impl Default for ImageLayer {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Background".to_string(),
            visible: true,
            locked: false,
            solo: false,
            opacity: 1.0,
            blend_mode: BlendMode::Normal,
            transform: Transform2D::default(),
            mask: LayerMask::default(),
            effects: Vec::new(),
            content: ImageLayerContent::PrimaryMedia,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageDocument {
    pub id: u64,
    pub canvas_width: u32,
    pub canvas_height: u32,
    /// Transparent by default `[0,0,0,0]` for lossless alpha PNG export.
    pub background_rgba: [u8; 4],
    pub stack_mode: ImageStackMode,
    /// Bottom-to-top non-destructive layers.
    pub layers: Vec<ImageLayer>,
    /// Master FX applied after all layers composite (e.g. final CRT / Grain).
    pub master_fx: Vec<EffectLayer>,
    pub next_id: u64,
}

impl Default for ImageDocument {
    fn default() -> Self {
        Self {
            id: 1,
            canvas_width: 0,
            canvas_height: 0,
            background_rgba: [0, 0, 0, 0],
            stack_mode: ImageStackMode::ExplicitStack,
            layers: vec![ImageLayer::default()],
            master_fx: Vec::new(),
            next_id: 10,
        }
    }
}

impl ImageDocument {
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        id
    }

    pub fn find_layer_mut(&mut self, id: u64) -> Option<&mut ImageLayer> {
        fn rec(layers: &mut [ImageLayer], id: u64) -> Option<&mut ImageLayer> {
            for l in layers {
                if l.id == id {
                    return Some(l);
                }
                if let ImageLayerContent::Group { ref mut children } = l.content {
                    if let Some(found) = rec(children, id) {
                        return Some(found);
                    }
                }
            }
            None
        }
        rec(&mut self.layers, id)
    }

    pub fn find_layer(&self, id: u64) -> Option<&ImageLayer> {
        fn rec(layers: &[ImageLayer], id: u64) -> Option<&ImageLayer> {
            for l in layers {
                if l.id == id {
                    return Some(l);
                }
                if let ImageLayerContent::Group { ref children } = l.content {
                    if let Some(found) = rec(children, id) {
                        return Some(found);
                    }
                }
            }
            None
        }
        rec(&self.layers, id)
    }
}

/// W3C Compositing & Blending (Doc 3 §5.3):
/// Premultiplied linear-light source-over + alpha-aware separable blend modes.
/// Guarantees ZERO dark fringes on alpha edges and ZERO division by zero at `alpha == 0`.
pub fn composite_rgba_premul_linear(
    dst: &mut [u8],
    src: &[u8],
    w: u32,
    h: u32,
    opacity: f32,
    blend: BlendMode,
    mask: Option<&[f32]>,
) {
    let op = opacity.clamp(0.0, 1.0);
    if op <= 1e-6 {
        return;
    }
    let n = (w as usize) * (h as usize);
    for p in 0..n {
        let i = p * 4;
        let m = mask.map(|mp| mp[p].clamp(0.0, 1.0)).unwrap_or(1.0);
        let eff_op = op * m;
        if eff_op <= 1e-6 {
            continue;
        }
        let sa_raw = src[i + 3] as f32 / 255.0;
        let sa = (sa_raw * eff_op).clamp(0.0, 1.0);
        if sa <= 1e-6 {
            continue;
        }
        let da = dst[i + 3] as f32 / 255.0;

        let sr = srgb_to_linear(src[i] as f32 / 255.0);
        let sg = srgb_to_linear(src[i + 1] as f32 / 255.0);
        let sb = srgb_to_linear(src[i + 2] as f32 / 255.0);

        let dr = srgb_to_linear(dst[i] as f32 / 255.0);
        let dg = srgb_to_linear(dst[i + 1] as f32 / 255.0);
        let db = srgb_to_linear(dst[i + 2] as f32 / 255.0);

        let blend_ch = |cb: f32, cs: f32| -> f32 {
            match blend {
                BlendMode::Normal => cs,
                BlendMode::Add => (cb + cs).min(1.0),
                BlendMode::Screen => 1.0 - (1.0 - cb) * (1.0 - cs),
                BlendMode::Multiply => cb * cs,
                BlendMode::Overlay => {
                    if cb < 0.5 {
                        2.0 * cb * cs
                    } else {
                        1.0 - 2.0 * (1.0 - cb) * (1.0 - cs)
                    }
                }
                BlendMode::Lighten => cb.max(cs),
                BlendMode::Darken => cb.min(cs),
                BlendMode::Difference => (cb - cs).abs(),
            }
        };

        // W3C general Porter-Duff Source-Over with separable blend function B(Cb, Cs):
        // Cs' = (1 - Ab)*Cs + Ab*B(Cb, Cs)
        // Co = As*Cs' + Ab*(1 - As)*Cb
        // Ao = As + Ab*(1 - As)
        let ao = (sa + da * (1.0 - sa)).clamp(0.0, 1.0);
        if ao <= 1e-6 {
            dst[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let cs_r = (1.0 - da) * sr + da * blend_ch(dr, sr);
        let cs_g = (1.0 - da) * sg + da * blend_ch(dg, sg);
        let cs_b = (1.0 - da) * sb + da * blend_ch(db, sb);

        let out_r = (sa * cs_r + da * (1.0 - sa) * dr) / ao;
        let out_g = (sa * cs_g + da * (1.0 - sa) * dg) / ao;
        let out_b = (sa * cs_b + da * (1.0 - sa) * db) / ao;

        dst[i] = (linear_to_srgb(out_r) * 255.0).round().clamp(0.0, 255.0) as u8;
        dst[i + 1] = (linear_to_srgb(out_g) * 255.0).round().clamp(0.0, 255.0) as u8;
        dst[i + 2] = (linear_to_srgb(out_b) * 255.0).round().clamp(0.0, 255.0) as u8;
        dst[i + 3] = (ao * 255.0).round().clamp(0.0, 255.0) as u8;
    }
}

/// Transform `src` (`sw × sh`) onto canvas (`cw × ch`) using inverse 3×3 affine sampling
/// with anchor, independent X/Y scale, rotation, flips, and selectable Nearest/Bilinear/Bicubic kernel.
pub fn transform_rgba_to_canvas(
    src: &[u8],
    sw: u32,
    sh: u32,
    cw: u32,
    ch: u32,
    tf: &Transform2D,
) -> Vec<u8> {
    if sw == cw && sh == ch && tf.is_identity() {
        return src.to_vec();
    }
    let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
    if sw == 0 || sh == 0 || cw == 0 || ch == 0 {
        return out;
    }
    let sx = tf.scale_x.clamp(0.02, 32.0);
    let sy = tf.scale_y.clamp(0.02, 32.0);
    let rad = tf.rotation_deg.to_radians();
    let cos_r = rad.cos();
    let sin_r = rad.sin();
    let fit_scale = (cw as f32 / sw as f32).min(ch as f32 / sh as f32);
    let anchor_cx = cw as f32 * tf.anchor_x + tf.pos_x * cw as f32;
    let anchor_cy = ch as f32 * tf.anchor_y + tf.pos_y * ch as f32;
    let src_ax = sw as f32 * tf.anchor_x;
    let src_ay = sh as f32 * tf.anchor_y;

    for y in 0..ch {
        let dy = (y as f32 + 0.5) - anchor_cy;
        for x in 0..cw {
            let dx = (x as f32 + 0.5) - anchor_cx;
            // Inverse rotate then inverse scale
            let rx = dx * cos_r + dy * sin_r;
            let ry = -dx * sin_r + dy * cos_r;
            let mut u = rx / (sx * fit_scale) + src_ax;
            let mut v = ry / (sy * fit_scale) + src_ay;
            if tf.flip_h {
                u = sw as f32 - u;
            }
            if tf.flip_v {
                v = sh as f32 - v;
            }
            if u < 0.0 || v < 0.0 || u >= sw as f32 || v >= sh as f32 {
                continue;
            }
            let px = match tf.sampling {
                SamplingKernel::Nearest => sample_rgba_nearest(src, sw, sh, u - 0.5, v - 0.5, BorderMode::Transparent),
                SamplingKernel::Bilinear => sample_rgba_bilinear(src, sw, sh, u - 0.5, v - 0.5, BorderMode::Transparent),
                SamplingKernel::Bicubic => sample_rgba_bicubic(src, sw, sh, u - 0.5, v - 0.5, BorderMode::Transparent),
            };
            let idx = (y as usize * cw as usize + x as usize) * 4;
            for c in 0..4 {
                out[idx + c] = (px[c] * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Procedural generators (`ColorBars`, `Checker`, `Noise`, `LumaRamp`, `RadialEdge`)
pub fn render_generator_rgba(w: u32, h: u32, kind: GeneratorKind, seed: u64, scale: f32) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let cell = scale.clamp(2.0, 256.0) as u32;
    for y in 0..h {
        let ny = y as f32 / (h.max(1) as f32);
        for x in 0..w {
            let nx = x as f32 / (w.max(1) as f32);
            let idx = (y as usize * w as usize + x as usize) * 4;
            let rgba: [u8; 4] = match kind {
                GeneratorKind::ColorBars => {
                    const BARS: [[u8; 3]; 7] = [
                        [235, 235, 235],
                        [235, 235, 16],
                        [16, 235, 235],
                        [16, 235, 16],
                        [235, 16, 235],
                        [235, 16, 16],
                        [16, 16, 235],
                    ];
                    let b = ((nx * 7.0) as usize).min(6);
                    [BARS[b][0], BARS[b][1], BARS[b][2], 255]
                }
                GeneratorKind::Checker => {
                    let on = ((x / cell) + (y / cell)) % 2 == 0;
                    let v = if on { 235 } else { 20 };
                    [v, v, v, 255]
                }
                GeneratorKind::Noise => {
                    let mut hsh = seed ^ ((x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ ((y as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
                    hsh ^= hsh >> 30;
                    hsh = hsh.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    hsh ^= hsh >> 27;
                    let v = (hsh & 0xFF) as u8;
                    [v, v, v, 255]
                }
                GeneratorKind::LumaRamp => {
                    let v = (nx * 255.0).round().clamp(0.0, 255.0) as u8;
                    [v, v, v, 255]
                }
                GeneratorKind::RadialEdge => {
                    let dx = nx - 0.5;
                    let dy = ny - 0.5;
                    let d = (dx * dx + dy * dy).sqrt();
                    let v = if d < 0.34 {
                        ((1.0 - d / 0.34) * 255.0) as u8
                    } else {
                        0
                    };
                    [v, v, v, 255]
                }
            };
            out[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
    out
}

/// Crisp self-contained 5×7 bitmap title/caption rasterizer (Doc 3 §7.7) — zero external font licensing risk.
fn glyph_5x7(ch: char) -> [u8; 7] {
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
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x06, 0x04, 0x00, 0x04],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        ' ' => [0x00; 7],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_text_rgba(
    w: u32,
    h: u32,
    text: &str,
    size_px: f32,
    color: [u8; 4],
    align: &str,
    tracking_px: f32,
    line_spacing: f32,
    outline_px: f32,
    outline_color: [u8; 4],
    shadow_px: f32,
    bg_color: [u8; 4],
) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let lines: Vec<&str> = if text.is_empty() { vec!["UNDITHERED"] } else { text.lines().collect() };
    let px_scale = (size_px / 7.0).clamp(1.0, 48.0).round() as i32;
    let char_w = 5 * px_scale;
    let char_h = 7 * px_scale;
    let adv_x = char_w + (px_scale + tracking_px.round() as i32).max(1);
    let adv_y = ((char_h as f32) * line_spacing.clamp(0.8, 3.0)).round() as i32;
    let total_h = (lines.len() as i32) * adv_y;
    let start_y = ((h as i32 - total_h) / 2).max(0);

    // Optional background box behind text block
    if bg_color[3] > 0 {
        let max_w = lines.iter().map(|l| (l.chars().count() as i32) * adv_x).max().unwrap_or(0);
        let pad = px_scale * 2;
        let bx0 = match align {
            "left" => (w as i32 / 12).saturating_sub(pad),
            "right" => (w as i32 - w as i32 / 12 - max_w).saturating_sub(pad),
            _ => ((w as i32 - max_w) / 2).saturating_sub(pad),
        }
        .max(0);
        let bx1 = (bx0 + max_w + pad * 2).min(w as i32);
        let by0 = (start_y - pad).max(0);
        let by1 = (start_y + total_h + pad).min(h as i32);
        for y in by0..by1 {
            for x in bx0..bx1 {
                let idx = (y as usize * w as usize + x as usize) * 4;
                out[idx..idx + 4].copy_from_slice(&bg_color);
            }
        }
    }

    // Rasterize crisp text mask
    let mut mask = vec![0u8; (w as usize) * (h as usize)];
    for (li, line) in lines.iter().enumerate() {
        let line_w = (line.chars().count() as i32) * adv_x;
        let sx = match align {
            "left" => w as i32 / 12,
            "right" => w as i32 - w as i32 / 12 - line_w,
            _ => (w as i32 - line_w) / 2,
        };
        let sy = start_y + (li as i32) * adv_y;
        for (ci, ch) in line.chars().enumerate() {
            let bits = glyph_5x7(ch);
            let gx0 = sx + (ci as i32) * adv_x;
            for (row, &row_bits) in bits.iter().enumerate() {
                for col in 0..5 {
                    if (row_bits & (1 << (4 - col))) != 0 {
                        for dy in 0..px_scale {
                            let py = sy + (row as i32) * px_scale + dy;
                            if py < 0 || py >= h as i32 {
                                continue;
                            }
                            for dx in 0..px_scale {
                                let px = gx0 + col * px_scale + dx;
                                if px >= 0 && px < w as i32 {
                                    mask[py as usize * w as usize + px as usize] = 255;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let sh_off = shadow_px.round() as i32;
    if sh_off > 0 {
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let sx = x - sh_off;
                let sy = y - sh_off;
                if sx >= 0 && sy >= 0 && sx < w as i32 && sy < h as i32 && mask[sy as usize * w as usize + sx as usize] > 0 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    out[idx..idx + 4].copy_from_slice(&[0, 0, 0, 175]);
                }
            }
        }
    }

    let out_r = outline_px.round().clamp(0.0, 12.0) as i32;
    if out_r > 0 && outline_color[3] > 0 {
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                if mask[y as usize * w as usize + x as usize] > 0 {
                    continue;
                }
                let mut hit = false;
                'search: for dy in -out_r..=out_r {
                    let ny = y + dy;
                    if ny < 0 || ny >= h as i32 { continue; }
                    for dx in -out_r..=out_r {
                        if dx * dx + dy * dy > out_r * out_r { continue; }
                        let nx = x + dx;
                        if nx >= 0 && nx < w as i32 && mask[ny as usize * w as usize + nx as usize] > 0 {
                            hit = true;
                            break 'search;
                        }
                    }
                }
                if hit {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    out[idx..idx + 4].copy_from_slice(&outline_color);
                }
            }
        }
    }

    for p in 0..(w as usize * h as usize) {
        if mask[p] > 0 {
            let idx = p * 4;
            out[idx..idx + 4].copy_from_slice(&color);
        }
    }
    out
}

/// Render an entire non-destructive `ImageDocument` bottom-to-top with per-layer FX,
/// isolated groups, adjustment layers, transforms, masks, and Master FX (Doc 3 §5.2–§5.3).
#[allow(clippy::too_many_arguments)]
pub fn render_image_document(
    doc: &ImageDocument,
    primary_rgba: &[u8],
    primary_w: u32,
    primary_h: u32,
    base_cfg: &RenderConfig,
    custom_pattern: Option<&crate::krita::CustomThresholdPattern>,
    media_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    history: Option<&mut LayerHistoryStore>,
) -> (Vec<u8>, u32, u32) {
    let cw = if doc.canvas_width > 0 { doc.canvas_width } else { primary_w.max(1) };
    let ch = if doc.canvas_height > 0 { doc.canvas_height } else { primary_h.max(1) };
    let mut canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
    for px in canvas.chunks_exact_mut(4) {
        px.copy_from_slice(&doc.background_rgba);
    }

    let ctx = RenderContext::for_frame(0, 30.0, cw, ch);
    let any_solo = doc.layers.iter().any(|l| l.solo && l.visible);

    fn eval_layer_list(
        layers: &[ImageLayer],
        canvas: &mut Vec<u8>,
        cw: u32,
        ch: u32,
        any_solo: bool,
        primary_rgba: &[u8],
        primary_w: u32,
        primary_h: u32,
        base_cfg: &RenderConfig,
        ctx: &RenderContext,
        custom_pattern: Option<&crate::krita::CustomThresholdPattern>,
        media_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
        mut history: Option<&mut LayerHistoryStore>,
    ) {
        for layer in layers {
            if !layer.visible || layer.opacity <= 1e-4 {
                continue;
            }
            if any_solo && !layer.solo {
                continue;
            }
            match &layer.content {
                ImageLayerContent::Adjustment => {
                    // Doc 3 §5.2: Adjustment layer takes accumulated lower composite as input,
                    // runs its FX stack, then mixes back by opacity × mask!
                    if layer.effects.is_empty() {
                        continue;
                    }
                    let processed = apply_effect_layers_v2(
                        canvas,
                        cw,
                        ch,
                        ctx,
                        false,
                        base_cfg,
                        &layer.effects,
                        custom_pattern,
                        history.as_deref_mut(),
                    );
                    let mask_plane = if layer.mask.is_active() {
                        Some(layer.mask.compute_plane(canvas, cw, ch))
                    } else {
                        None
                    };
                    let n = (cw as usize) * (ch as usize);
                    let op = layer.opacity.clamp(0.0, 1.0);
                    for p in 0..n {
                        let cov = op * mask_plane.as_ref().map(|m| m[p]).unwrap_or(1.0);
                        if cov <= 1e-6 {
                            continue;
                        }
                        let i = p * 4;
                        for c in 0..4 {
                            let a = canvas[i + c] as f32;
                            let b = processed[i + c] as f32;
                            canvas[i + c] = (a + (b - a) * cov).round().clamp(0.0, 255.0) as u8;
                        }
                    }
                }
                ImageLayerContent::Group { children } => {
                    // Isolated group composites children into transparent canvas, applies group FX, then blends
                    let mut sub = vec![0u8; (cw as usize) * (ch as usize) * 4];
                    let child_solo = children.iter().any(|c| c.solo && c.visible);
                    eval_layer_list(
                        children,
                        &mut sub,
                        cw,
                        ch,
                        child_solo,
                        primary_rgba,
                        primary_w,
                        primary_h,
                        base_cfg,
                        ctx,
                        custom_pattern,
                        media_cache,
                        history.as_deref_mut(),
                    );
                    let processed = if layer.effects.is_empty() {
                        sub
                    } else {
                        apply_effect_layers_v2(
                            &sub,
                            cw,
                            ch,
                            ctx,
                            false,
                            base_cfg,
                            &layer.effects,
                            custom_pattern,
                            history.as_deref_mut(),
                        )
                    };
                    let transformed = transform_rgba_to_canvas(&processed, cw, ch, cw, ch, &layer.transform);
                    let mask_plane = if layer.mask.is_active() {
                        Some(layer.mask.compute_plane(&transformed, cw, ch))
                    } else {
                        None
                    };
                    composite_rgba_premul_linear(
                        canvas,
                        &transformed,
                        cw,
                        ch,
                        layer.opacity,
                        layer.blend_mode,
                        mask_plane.as_deref(),
                    );
                }
                _ => {
                    // Render source content at native or canvas dimensions
                    let (src_buf, sw, sh) = match &layer.content {
                        ImageLayerContent::PrimaryMedia => (primary_rgba.to_vec(), primary_w, primary_h),
                        ImageLayerContent::Media { path } => {
                            if let Some((b, w, h)) = media_cache.get(path) {
                                (b.clone(), *w, *h)
                            } else if let Ok(img) = image::open(path) {
                                let rgba = img.to_rgba8();
                                let (w, h) = rgba.dimensions();
                                let v = rgba.into_raw();
                                media_cache.insert(path.clone(), (v.clone(), w, h));
                                (v, w, h)
                            } else {
                                // Missing asset magenta-black diagonal warning placeholder (never silent!)
                                let mut miss = vec![0u8; (cw as usize) * (ch as usize) * 4];
                                for y in 0..ch {
                                    for x in 0..cw {
                                        let i = (y as usize * cw as usize + x as usize) * 4;
                                        let stripe = ((x + y) / 16) % 2 == 0;
                                        miss[i] = if stripe { 180 } else { 20 };
                                        miss[i + 1] = 16;
                                        miss[i + 2] = if stripe { 140 } else { 24 };
                                        miss[i + 3] = 255;
                                    }
                                }
                                (miss, cw, ch)
                            }
                        }
                        ImageLayerContent::Solid { color } => {
                            let mut buf = vec![0u8; (cw as usize) * (ch as usize) * 4];
                            for px in buf.chunks_exact_mut(4) {
                                px.copy_from_slice(color);
                            }
                            (buf, cw, ch)
                        }
                        ImageLayerContent::Gradient { stops, angle_deg, radial } => {
                            let grad = CompiledGradient::compile(stops, GradientInterp::LinearRgb);
                            let rad = angle_deg.to_radians();
                            let dx = rad.cos();
                            let dy = rad.sin();
                            let mut buf = vec![0u8; (cw as usize) * (ch as usize) * 4];
                            for y in 0..ch {
                                let ny = y as f32 / (ch.max(1) as f32) - 0.5;
                                for x in 0..cw {
                                    let nx = x as f32 / (cw.max(1) as f32) - 0.5;
                                    let t = if *radial {
                                        (nx.hypot(ny) * 2.0).clamp(0.0, 1.0)
                                    } else {
                                        (nx * dx + ny * dy + 0.5).clamp(0.0, 1.0)
                                    };
                                    let lin = grad.sample_linear(t);
                                    let i = (y as usize * cw as usize + x as usize) * 4;
                                    buf[i] = (linear_to_srgb(lin[0]) * 255.0).round().clamp(0.0, 255.0) as u8;
                                    buf[i + 1] = (linear_to_srgb(lin[1]) * 255.0).round().clamp(0.0, 255.0) as u8;
                                    buf[i + 2] = (linear_to_srgb(lin[2]) * 255.0).round().clamp(0.0, 255.0) as u8;
                                    buf[i + 3] = 255;
                                }
                            }
                            (buf, cw, ch)
                        }
                        ImageLayerContent::Text {
                            text, size_px, color, align, tracking_px, line_spacing,
                            outline_px, outline_color, shadow_px, bg_color,
                        } => (
                            render_text_rgba(
                                cw, ch, text, *size_px, *color, align, *tracking_px,
                                *line_spacing, *outline_px, *outline_color, *shadow_px, *bg_color,
                            ),
                            cw,
                            ch,
                        ),
                        ImageLayerContent::Generator { kind, seed, scale } => {
                            (render_generator_rgba(cw, ch, *kind, *seed, *scale), cw, ch)
                        }
                        ImageLayerContent::Adjustment | ImageLayerContent::Group { .. } => unreachable!(),
                    };

                    let on_canvas = transform_rgba_to_canvas(&src_buf, sw, sh, cw, ch, &layer.transform);
                    let processed = if layer.effects.is_empty() {
                        on_canvas
                    } else {
                        apply_effect_layers_v2(
                            &on_canvas,
                            cw,
                            ch,
                            ctx,
                            false,
                            base_cfg,
                            &layer.effects,
                            custom_pattern,
                            history.as_deref_mut(),
                        )
                    };
                    let mask_plane = if layer.mask.is_active() {
                        Some(layer.mask.compute_plane(&processed, cw, ch))
                    } else {
                        None
                    };
                    composite_rgba_premul_linear(
                        canvas,
                        &processed,
                        cw,
                        ch,
                        layer.opacity,
                        layer.blend_mode,
                        mask_plane.as_deref(),
                    );
                }
            }
        }
    }

    let mut hist_opt = history;
    eval_layer_list(
        &doc.layers,
        &mut canvas,
        cw,
        ch,
        any_solo,
        primary_rgba,
        primary_w,
        primary_h,
        base_cfg,
        &ctx,
        custom_pattern,
        media_cache,
        hist_opt.as_deref_mut(),
    );

    if !doc.master_fx.is_empty() {
        canvas = apply_effect_layers_v2(
            &canvas,
            cw,
            ch,
            &ctx,
            false,
            base_cfg,
            &doc.master_fx,
            custom_pattern,
            hist_opt,
        );
    }

    (canvas, cw, ch)
}
