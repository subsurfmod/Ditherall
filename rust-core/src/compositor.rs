use std::collections::HashMap;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::color::{linear_to_srgb_u8, srgb_u8_to_linear};
use crate::config::RenderConfig;
use crate::nle::{apply_effect_layers_v2, BlendMode, EffectLayer};
use crate::render_core::{
    floral_spectral_stops, sample_rgba_bicubic, sample_rgba_bilinear,
    sample_rgba_nearest, BorderMode, CompiledGradient, GradientInterp, GradientStop,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TrackMatteMode {
    #[default]
    Alpha,
    AlphaInverted,
    Luma,
    LumaInverted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackMatte {
    pub source_layer_id: u64,
    pub mode: TrackMatteMode,
}

impl Default for TrackMatte {
    fn default() -> Self {
        Self {
            source_layer_id: 0,
            mode: TrackMatteMode::Alpha,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    #[default]
    Rect,
    Ellipse,
    RoundedRect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CompositionTiming {
    pub fps_num: u32,
    pub fps_den: u32,
    pub duration_frames: u32,
}

impl Default for CompositionTiming {
    fn default() -> Self {
        Self {
            fps_num: 30,
            fps_den: 1,
            duration_frames: 150,
        }
    }
}

impl CompositionTiming {
    pub fn fps(&self) -> f64 {
        (self.fps_num.max(1) as f64) / (self.fps_den.max(1) as f64)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageLayerContent {
    /// Refers to the primary loaded image in the workspace.
    PrimaryMedia,
    /// Independent image file on disk (immutable asset).
    Media { path: String },
    /// Shared Project Bin asset reference (ST-05/ST-09).
    Asset {
        asset_id: String,
        #[serde(default)]
        path: String,
    },
    /// Non-rendering AE-style control / parent transform null (ST-19).
    Null,
    /// Vector-rasterized parametric shape layer (ST-13/ST-21).
    Shape {
        #[serde(default)]
        shape: ShapeKind,
        #[serde(default = "default_white_rgba")]
        fill: [u8; 4],
        #[serde(default)]
        stroke: [u8; 4],
        #[serde(default)]
        stroke_px: f32,
        #[serde(default)]
        corner_radius: f32,
        #[serde(default = "default_shape_frac")]
        width_frac: f32,
        #[serde(default = "default_shape_frac")]
        height_frac: f32,
    },
    /// Reusable nested composition reference (ST-09/ST-19).
    Composition { comp_id: String },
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

fn default_shape_frac() -> f32 { 0.5 }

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
    // AE-style composition extensions (Studio Redesign §6.2, ST-16/ST-19)
    pub parent_id: Option<u64>,
    pub track_matte: Option<TrackMatte>,
    pub guide_layer: bool,
    /// Active frame range in timed composition (0..0 = always active).
    pub in_frame: u32,
    pub out_frame: u32,
    pub start_offset: i32,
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
            parent_id: None,
            track_matte: None,
            guide_layer: false,
            in_frame: 0,
            out_frame: 0,
            start_offset: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageDocument {
    pub id: u64,
    pub comp_id: String,
    pub name: String,
    pub canvas_width: u32,
    pub canvas_height: u32,
    /// Transparent by default `[0,0,0,0]` for lossless alpha PNG export.
    pub background_rgba: [u8; 4],
    pub stack_mode: ImageStackMode,
    /// Optional time domain when artwork is animated (`None` = still artwork).
    pub timing: Option<CompositionTiming>,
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
            comp_id: "comp-main".into(),
            name: "Main Artwork".into(),
            canvas_width: 0,
            canvas_height: 0,
            background_rgba: [0, 0, 0, 0],
            stack_mode: ImageStackMode::ExplicitStack,
            timing: None,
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

    /// Validate acyclic parenting, acyclic track mattes, and acyclic nested compositions (ST-05/ST-19).
    pub fn validate_graph(&self, comps: &HashMap<String, &ImageDocument>) -> Result<(), String> {
        let mut flat: HashMap<u64, &ImageLayer> = HashMap::new();
        fn collect<'a>(layers: &'a [ImageLayer], map: &mut HashMap<u64, &'a ImageLayer>) {
            for l in layers {
                map.insert(l.id, l);
                if let ImageLayerContent::Group { ref children } = l.content {
                    collect(children, map);
                }
            }
        }
        collect(&self.layers, &mut flat);

        // 1. Check parent chains for cycles
        for (&id, _) in &flat {
            let mut visited = std::collections::HashSet::new();
            let mut cur = id;
            visited.insert(cur);
            while let Some(pid) = flat.get(&cur).and_then(|l| l.parent_id) {
                if !visited.insert(pid) {
                    return Err(format!("Parent cycle detected involving layer id {pid}"));
                }
                if !flat.contains_key(&pid) {
                    break;
                }
                cur = pid;
            }
        }

        // 2. Check track matte chains for self/cycle references
        for (&id, _) in &flat {
            let mut visited = std::collections::HashSet::new();
            let mut cur = id;
            visited.insert(cur);
            while let Some(mid) = flat.get(&cur).and_then(|l| l.track_matte.as_ref().map(|m| m.source_layer_id)) {
                if mid == 0 {
                    break;
                }
                if !visited.insert(mid) {
                    return Err(format!("Track matte cycle detected involving layer id {mid}"));
                }
                if !flat.contains_key(&mid) {
                    break;
                }
                cur = mid;
            }
        }

        // 3. Check nested composition graph for cycles
        fn check_comp_cycles(
            doc: &ImageDocument,
            comps: &HashMap<String, &ImageDocument>,
            stack: &mut Vec<String>,
        ) -> Result<(), String> {
            fn walk_layers(
                layers: &[ImageLayer],
                comps: &HashMap<String, &ImageDocument>,
                stack: &mut Vec<String>,
            ) -> Result<(), String> {
                for l in layers {
                    match &l.content {
                        ImageLayerContent::Composition { comp_id } => {
                            if stack.iter().any(|s| s == comp_id) {
                                return Err(format!(
                                    "Nested composition cycle: {} -> {}",
                                    stack.join(" -> "),
                                    comp_id
                                ));
                            }
                            if let Some(child) = comps.get(comp_id) {
                                stack.push(comp_id.clone());
                                check_comp_cycles(child, comps, stack)?;
                                stack.pop();
                            }
                        }
                        ImageLayerContent::Group { children } => walk_layers(children, comps, stack)?,
                        _ => {}
                    }
                }
                Ok(())
            }
            walk_layers(&doc.layers, comps, stack)
        }
        let mut stack = vec![self.comp_id.clone()];
        check_comp_cycles(self, comps, &mut stack)?;
        Ok(())
    }
}

/// Compose local transform with its ancestor parent chain (AE parenting: transform only, never FX/opacity!).
pub fn resolve_world_transform(layer: &ImageLayer, doc: &ImageDocument) -> Transform2D {
    let mut chain = vec![layer.transform.clone()];
    let mut visited = std::collections::HashSet::new();
    visited.insert(layer.id);
    let mut cur_pid = layer.parent_id;
    while let Some(pid) = cur_pid {
        if !visited.insert(pid) {
            break;
        }
        if let Some(parent) = doc.find_layer(pid) {
            chain.push(parent.transform.clone());
            cur_pid = parent.parent_id;
        } else {
            break;
        }
    }
    // Fold from root ancestor down to child
    chain.reverse();
    let mut world = chain[0].clone();
    for child in chain.iter().skip(1) {
        let rad = world.rotation_deg.to_radians();
        let cr = rad.cos();
        let sr = rad.sin();
        let sx = world.scale_x.clamp(0.02, 32.0);
        let sy = world.scale_y.clamp(0.02, 32.0);
        let lx = child.pos_x * sx;
        let ly = child.pos_y * sy;
        world.pos_x += lx * cr - ly * sr;
        world.pos_y += lx * sr + ly * cr;
        world.scale_x = (world.scale_x * child.scale_x).clamp(0.02, 32.0);
        world.scale_y = (world.scale_y * child.scale_y).clamp(0.02, 32.0);
        world.rotation_deg += child.rotation_deg;
        world.flip_h ^= child.flip_h;
        world.flip_v ^= child.flip_v;
        world.anchor_x = child.anchor_x;
        world.anchor_y = child.anchor_y;
        world.sampling = child.sampling;
    }
    world
}

/// Crisp SDF-antialiased parametric shape rasterizer (`Rect`, `Ellipse`, `RoundedRect`).
pub fn render_shape_rgba(
    w: u32,
    h: u32,
    shape: ShapeKind,
    fill: [u8; 4],
    stroke: [u8; 4],
    stroke_px: f32,
    corner_radius: f32,
    width_frac: f32,
    height_frac: f32,
) -> Vec<u8> {
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    if w == 0 || h == 0 {
        return out;
    }
    let hw = (w as f32 * width_frac.clamp(0.02, 1.0)) * 0.5;
    let hh = (h as f32 * height_frac.clamp(0.02, 1.0)) * 0.5;
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let r = match shape {
        ShapeKind::Rect => 0.0,
        ShapeKind::RoundedRect => corner_radius.clamp(0.0, hw.min(hh)),
        ShapeKind::Ellipse => hw.min(hh),
    };
    let half_s = stroke_px.max(0.0) * 0.5;
    let wi = w as usize;
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let py = (y as f32 + 0.5) - cy;
        for x in 0..wi {
            let px = (x as f32 + 0.5) - cx;
            let dist = match shape {
                ShapeKind::Ellipse => {
                    let nx = px / hw.max(1.0);
                    let ny = py / hh.max(1.0);
                    (nx.hypot(ny) - 1.0) * hw.min(hh)
                }
                _ => {
                    let qx = px.abs() - (hw - r);
                    let qy = py.abs() - (hh - r);
                    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
                }
            };
            let fill_cov = (0.5 - dist).clamp(0.0, 1.0);
            let stroke_cov = if half_s > 0.05 && stroke[3] > 0 {
                (half_s + 0.5 - dist.abs()).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let idx = x * 4;
            let fa = (fill[3] as f32 * (1.0 / 255.0)) * fill_cov;
            let sa = (stroke[3] as f32 * (1.0 / 255.0)) * stroke_cov;
            let oa = (sa + fa * (1.0 - sa)).clamp(0.0, 1.0);
            if oa > 1e-4 {
                for c in 0..3 {
                    let col = (stroke[c] as f32 * sa + fill[c] as f32 * fa * (1.0 - sa)) / oa;
                    row[idx + c] = (col + 0.5).clamp(0.0, 255.0) as u8;
                }
                row[idx + 3] = (oa * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    });
    out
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
    if op <= 1e-6 || w == 0 || h == 0 {
        return;
    }
    let wi = w as usize;
    let row_bytes = wi * 4;
    let is_normal = blend == BlendMode::Normal;
    dst.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, drow)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            let mrow = mask.map(|mp| &mp[y * wi..(y + 1) * wi]);
            for x in 0..wi {
                let i = x * 4;
                let sa_u8 = srow[i + 3];
                if sa_u8 == 0 {
                    continue;
                }
                let m = mrow.map(|mr| mr[x].clamp(0.0, 1.0)).unwrap_or(1.0);
                let eff_op = op * m;
                if eff_op <= 1e-6 {
                    continue;
                }
                let da_u8 = drow[i + 3];
                // Fast opaque / empty-destination copy for BlendMode::Normal (zero powf / zero roundtrip!)
                if is_normal && ((sa_u8 == 255 && eff_op >= 0.9999) || da_u8 == 0) {
                    drow[i] = srow[i];
                    drow[i + 1] = srow[i + 1];
                    drow[i + 2] = srow[i + 2];
                    drow[i + 3] = ((sa_u8 as f32 * eff_op) + 0.5).clamp(0.0, 255.0) as u8;
                    continue;
                }

                let sa = (sa_u8 as f32 * (1.0 / 255.0) * eff_op).clamp(0.0, 1.0);
                if sa <= 1e-6 {
                    continue;
                }
                let da = da_u8 as f32 * (1.0 / 255.0);
                let ao = (sa + da * (1.0 - sa)).clamp(0.0, 1.0);
                if ao <= 1e-6 {
                    drow[i..i + 4].copy_from_slice(&[0, 0, 0, 0]);
                    continue;
                }

                let sr = srgb_u8_to_linear(srow[i]);
                let sg = srgb_u8_to_linear(srow[i + 1]);
                let sb = srgb_u8_to_linear(srow[i + 2]);

                let dr = srgb_u8_to_linear(drow[i]);
                let dg = srgb_u8_to_linear(drow[i + 1]);
                let db = srgb_u8_to_linear(drow[i + 2]);

                let (cs_r, cs_g, cs_b) = if is_normal {
                    (sr, sg, sb)
                } else {
                    let blend_ch = |cb: f32, cs: f32| -> f32 {
                        match blend {
                            BlendMode::Normal => cs,
                            BlendMode::Add => (cb + cs).min(1.0),
                            BlendMode::Screen => 1.0 - (1.0 - cb) * (1.0 - cs),
                            BlendMode::Multiply => cb * cs,
                            BlendMode::Overlay => {
                                if cb < 0.5 { 2.0 * cb * cs } else { 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs) }
                            }
                            BlendMode::Lighten => cb.max(cs),
                            BlendMode::Darken => cb.min(cs),
                            BlendMode::Difference => (cb - cs).abs(),
                            BlendMode::Subtract => (cb - cs).max(0.0),
                            BlendMode::SoftLight => {
                                if cs <= 0.5 {
                                    cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
                                } else {
                                    let d = if cb <= 0.25 {
                                        ((16.0 * cb - 12.0) * cb + 4.0) * cb
                                    } else {
                                        cb.sqrt()
                                    };
                                    cb + (2.0 * cs - 1.0) * (d - cb)
                                }
                            }
                            BlendMode::HardLight => {
                                if cs < 0.5 { 2.0 * cb * cs } else { 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs) }
                            }
                            BlendMode::ColorDodge => {
                                if cb <= 0.0 { 0.0 } else if cs >= 0.9999 { 1.0 } else { (cb / (1.0 - cs)).min(1.0) }
                            }
                            BlendMode::ColorBurn => {
                                if cb >= 1.0 { 1.0 } else if cs <= 0.0001 { 0.0 } else { 1.0 - ((1.0 - cb) / cs).min(1.0) }
                            }
                        }
                    };
                    (
                        (1.0 - da) * sr + da * blend_ch(dr, sr),
                        (1.0 - da) * sg + da * blend_ch(dg, sg),
                        (1.0 - da) * sb + da * blend_ch(db, sb),
                    )
                };

                let inv_ao = 1.0 / ao;
                let dst_w = da * (1.0 - sa);
                let out_r = (sa * cs_r + dst_w * dr) * inv_ao;
                let out_g = (sa * cs_g + dst_w * dg) * inv_ao;
                let out_b = (sa * cs_b + dst_w * db) * inv_ao;

                drow[i] = linear_to_srgb_u8(out_r);
                drow[i + 1] = linear_to_srgb_u8(out_g);
                drow[i + 2] = linear_to_srgb_u8(out_b);
                drow[i + 3] = (ao * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        });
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

    let inv_sx = 1.0 / (sx * fit_scale);
    let inv_sy = 1.0 / (sy * fit_scale);
    let cwi = cw as usize;
    let sw_f = sw as f32;
    let sh_f = sh as f32;

    out.par_chunks_exact_mut(cwi * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let dy = (y as f32 + 0.5) - anchor_cy;
            for x in 0..cwi {
                let dx = (x as f32 + 0.5) - anchor_cx;
                let rx = dx * cos_r + dy * sin_r;
                let ry = -dx * sin_r + dy * cos_r;
                let mut u = rx * inv_sx + src_ax;
                let mut v = ry * inv_sy + src_ay;
                if tf.flip_h {
                    u = sw_f - u;
                }
                if tf.flip_v {
                    v = sh_f - v;
                }
                if u < 0.0 || v < 0.0 || u >= sw_f || v >= sh_f {
                    continue;
                }
                let px = match tf.sampling {
                    SamplingKernel::Nearest => sample_rgba_nearest(src, sw, sh, u - 0.5, v - 0.5, BorderMode::Transparent),
                    SamplingKernel::Bilinear => sample_rgba_bilinear(src, sw, sh, u - 0.5, v - 0.5, BorderMode::Transparent),
                    SamplingKernel::Bicubic => sample_rgba_bicubic(src, sw, sh, u - 0.5, v - 0.5, BorderMode::Transparent),
                };
                let idx = x * 4;
                row[idx] = (px[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[idx + 1] = (px[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[idx + 2] = (px[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[idx + 3] = (px[3] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
        });
    out
}

/// Procedural generators (`ColorBars`, `Checker`, `Noise`, `LumaRamp`, `RadialEdge`)
pub fn render_generator_rgba(w: u32, h: u32, kind: GeneratorKind, seed: u64, scale: f32) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let mut out = vec![0u8; wi * hi * 4];
    if wi == 0 || hi == 0 {
        return out;
    }
    let cell = scale.clamp(2.0, 256.0) as u32;
    let inv_w = 1.0 / (w.max(1) as f32);
    let inv_h = 1.0 / (h.max(1) as f32);
    out.par_chunks_exact_mut(wi * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let yu = y as u32;
            let ny = y as f32 * inv_h;
            for x in 0..wi {
                let xu = x as u32;
                let nx = x as f32 * inv_w;
                let idx = x * 4;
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
                        let on = ((xu / cell) + (yu / cell)) % 2 == 0;
                        let v = if on { 235 } else { 20 };
                        [v, v, v, 255]
                    }
                    GeneratorKind::Noise => {
                        let mut hsh = seed
                            ^ ((xu as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                            ^ ((yu as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
                        hsh ^= hsh >> 30;
                        hsh = hsh.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                        hsh ^= hsh >> 27;
                        let v = (hsh & 0xFF) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::LumaRamp => {
                        let v = (nx * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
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
                row[idx..idx + 4].copy_from_slice(&rgba);
            }
        });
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
/// isolated groups, adjustment layers, transforms, masks, parenting, track mattes,
/// null/shape/nested composition layers, and Master FX (Doc 3 §5.2–§5.3 + Studio Redesign §§5–6).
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
    let fps = doc.timing.as_ref().map(|t| t.fps()).unwrap_or(30.0);
    let ctx = RenderContext::for_frame(0, fps, cw, ch);
    let empty_comps: HashMap<String, &ImageDocument> = HashMap::new();
    render_image_document_ex(
        doc,
        primary_rgba,
        primary_w,
        primary_h,
        base_cfg,
        &ctx,
        false,
        false,
        &empty_comps,
        custom_pattern,
        media_cache,
        history,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_image_document_ex(
    doc: &ImageDocument,
    primary_rgba: &[u8],
    primary_w: u32,
    primary_h: u32,
    base_cfg: &RenderConfig,
    ctx: &RenderContext,
    is_video: bool,
    is_export: bool,
    comp_lookup: &HashMap<String, &ImageDocument>,
    custom_pattern: Option<&crate::krita::CustomThresholdPattern>,
    media_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
    history: Option<&mut LayerHistoryStore>,
    recursion_depth: u32,
) -> (Vec<u8>, u32, u32) {
    let cw = if doc.canvas_width > 0 { doc.canvas_width } else { primary_w.max(1) };
    let ch = if doc.canvas_height > 0 { doc.canvas_height } else { primary_h.max(1) };
    let mut canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
    for px in canvas.chunks_exact_mut(4) {
        px.copy_from_slice(&doc.background_rgba);
    }
    if recursion_depth > 8 {
        return (canvas, cw, ch);
    }

    let mut local_ctx = *ctx;
    local_ctx.output_width = cw.max(1);
    local_ctx.output_height = ch.max(1);
    if local_ctx.comp_local_frame.is_none() {
        local_ctx.comp_local_frame = Some(ctx.frame_idx as f64);
    }
    let any_solo = doc.layers.iter().any(|l| l.solo && l.visible);

    fn missing_placeholder(cw: u32, ch: u32) -> Vec<u8> {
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
        miss
    }

    #[allow(clippy::too_many_arguments)]
    fn render_single_layer_buffer(
        layer: &ImageLayer,
        root_doc: &ImageDocument,
        cw: u32,
        ch: u32,
        primary_rgba: &[u8],
        primary_w: u32,
        primary_h: u32,
        base_cfg: &RenderConfig,
        ctx: &RenderContext,
        is_video: bool,
        is_export: bool,
        comp_lookup: &HashMap<String, &ImageDocument>,
        custom_pattern: Option<&crate::krita::CustomThresholdPattern>,
        media_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
        mut history: Option<&mut LayerHistoryStore>,
        recursion_depth: u32,
    ) -> Option<Vec<u8>> {
        let world_tf = resolve_world_transform(layer, root_doc);
        let (src_buf, sw, sh): (Vec<u8>, u32, u32) = match &layer.content {
            ImageLayerContent::Null | ImageLayerContent::Adjustment => return None,
            ImageLayerContent::Group { children } => {
                let mut sub = vec![0u8; (cw as usize) * (ch as usize) * 4];
                let child_solo = children.iter().any(|c| c.solo && c.visible);
                eval_layer_list(
                    children,
                    root_doc,
                    &mut sub,
                    cw,
                    ch,
                    child_solo,
                    primary_rgba,
                    primary_w,
                    primary_h,
                    base_cfg,
                    ctx,
                    is_video,
                    is_export,
                    comp_lookup,
                    custom_pattern,
                    media_cache,
                    history.as_deref_mut(),
                    recursion_depth,
                );
                let processed = if layer.effects.is_empty() {
                    sub
                } else {
                    apply_effect_layers_v2(
                        &sub,
                        cw,
                        ch,
                        ctx,
                        is_video,
                        base_cfg,
                        &layer.effects,
                        custom_pattern,
                        history.as_deref_mut(),
                    )
                };
                return Some(transform_rgba_to_canvas(&processed, cw, ch, cw, ch, &world_tf));
            }
            ImageLayerContent::PrimaryMedia => (primary_rgba.to_vec(), primary_w, primary_h),
            ImageLayerContent::Media { path } | ImageLayerContent::Asset { path, .. } => {
                if let Some((b, w, h)) = media_cache.get(path) {
                    (b.clone(), *w, *h)
                } else if !path.is_empty() && std::path::Path::new(path).exists() {
                    if let Ok(img) = image::open(path) {
                        let rgba = img.to_rgba8();
                        let (w, h) = rgba.dimensions();
                        let v = rgba.into_raw();
                        media_cache.insert(path.clone(), (v.clone(), w, h));
                        (v, w, h)
                    } else {
                        (missing_placeholder(cw, ch), cw, ch)
                    }
                } else {
                    (missing_placeholder(cw, ch), cw, ch)
                }
            }
            ImageLayerContent::Shape {
                shape, fill, stroke, stroke_px, corner_radius, width_frac, height_frac,
            } => (
                render_shape_rgba(cw, ch, *shape, *fill, *stroke, *stroke_px, *corner_radius, *width_frac, *height_frac),
                cw,
                ch,
            ),
            ImageLayerContent::Composition { comp_id } => {
                if let Some(child_doc) = comp_lookup.get(comp_id) {
                    let child_f = (ctx.frame_idx as i64 - layer.start_offset as i64).max(0) as u32;
                    let child_fps = child_doc.timing.as_ref().map(|t| t.fps()).unwrap_or(ctx.fps);
                    let mut c_ctx = RenderContext::for_frame(child_f, child_fps, cw, ch);
                    c_ctx.sequence_frame = ctx.sequence_frame;
                    c_ctx.clip_local_frame = ctx.clip_local_frame;
                    c_ctx.source_frame = ctx.source_frame;
                    c_ctx.comp_local_frame = Some(child_f as f64);
                    c_ctx.loop_start_frame = ctx.loop_start_frame;
                    c_ctx.loop_period_frames = ctx.loop_period_frames;
                    render_image_document_ex(
                        child_doc,
                        primary_rgba,
                        primary_w,
                        primary_h,
                        base_cfg,
                        &c_ctx,
                        is_video,
                        is_export,
                        comp_lookup,
                        custom_pattern,
                        media_cache,
                        history.as_deref_mut(),
                        recursion_depth + 1,
                    )
                } else {
                    (missing_placeholder(cw, ch), cw, ch)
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
                let cwi = cw as usize;
                let inv_w = 1.0 / (cw.max(1) as f32);
                let inv_h = 1.0 / (ch.max(1) as f32);
                let is_radial = *radial;
                let mut buf = vec![0u8; cwi * (ch as usize) * 4];
                buf.par_chunks_exact_mut(cwi * 4)
                    .enumerate()
                    .for_each(|(y, row)| {
                        let ny = y as f32 * inv_h - 0.5;
                        for x in 0..cwi {
                            let nx = x as f32 * inv_w - 0.5;
                            let t = if is_radial {
                                (nx.hypot(ny) * 2.0).clamp(0.0, 1.0)
                            } else {
                                (nx * dx + ny * dy + 0.5).clamp(0.0, 1.0)
                            };
                            let lin = grad.sample_linear(t);
                            let i = x * 4;
                            row[i] = linear_to_srgb_u8(lin[0]);
                            row[i + 1] = linear_to_srgb_u8(lin[1]);
                            row[i + 2] = linear_to_srgb_u8(lin[2]);
                            row[i + 3] = 255;
                        }
                    });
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
        };

        let on_canvas = if sw == cw && sh == ch && world_tf.is_identity() {
            src_buf
        } else {
            transform_rgba_to_canvas(&src_buf, sw, sh, cw, ch, &world_tf)
        };
        let processed = if layer.effects.is_empty() {
            on_canvas
        } else {
            apply_effect_layers_v2(
                &on_canvas,
                cw,
                ch,
                ctx,
                is_video,
                base_cfg,
                &layer.effects,
                custom_pattern,
                history.as_deref_mut(),
            )
        };
        Some(processed)
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_combined_mask(
        layer: &ImageLayer,
        layer_buf: &[u8],
        root_doc: &ImageDocument,
        cw: u32,
        ch: u32,
        primary_rgba: &[u8],
        primary_w: u32,
        primary_h: u32,
        base_cfg: &RenderConfig,
        ctx: &RenderContext,
        is_video: bool,
        is_export: bool,
        comp_lookup: &HashMap<String, &ImageDocument>,
        custom_pattern: Option<&crate::krita::CustomThresholdPattern>,
        media_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
        history: Option<&mut LayerHistoryStore>,
        recursion_depth: u32,
    ) -> Option<Vec<f32>> {
        let mut combined: Option<Vec<f32>> = if layer.mask.is_active() {
            Some(layer.mask.compute_plane(layer_buf, cw, ch))
        } else {
            None
        };
        if let Some(ref tm) = layer.track_matte {
            if tm.source_layer_id != 0 && tm.source_layer_id != layer.id {
                if let Some(matte_layer) = root_doc.find_layer(tm.source_layer_id) {
                    // Track matte ALWAYS evaluates matte source even when matte layer visibility is hidden (AE contract!)
                    if let Some(matte_buf) = render_single_layer_buffer(
                        matte_layer,
                        root_doc,
                        cw,
                        ch,
                        primary_rgba,
                        primary_w,
                        primary_h,
                        base_cfg,
                        ctx,
                        is_video,
                        is_export,
                        comp_lookup,
                        custom_pattern,
                        media_cache,
                        history,
                        recursion_depth + 1,
                    ) {
                        let n = (cw as usize) * (ch as usize);
                        let mut mp = vec![1.0f32; n];
                        for p in 0..n {
                            let i = p * 4;
                            let a = matte_buf[i + 3] as f32 / 255.0;
                            let luma = (0.2126 * matte_buf[i] as f32
                                + 0.7152 * matte_buf[i + 1] as f32
                                + 0.0722 * matte_buf[i + 2] as f32)
                                / 255.0;
                            let v = match tm.mode {
                                TrackMatteMode::Alpha => a,
                                TrackMatteMode::AlphaInverted => 1.0 - a,
                                TrackMatteMode::Luma => luma * a,
                                TrackMatteMode::LumaInverted => 1.0 - (luma * a),
                            };
                            mp[p] = v.clamp(0.0, 1.0);
                        }
                        if let Some(ref mut existing) = combined {
                            for (e, m) in existing.iter_mut().zip(mp.iter()) {
                                *e *= *m;
                            }
                        } else {
                            combined = Some(mp);
                        }
                    }
                }
            }
        }
        combined
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_layer_list(
        layers: &[ImageLayer],
        root_doc: &ImageDocument,
        canvas: &mut Vec<u8>,
        cw: u32,
        ch: u32,
        any_solo: bool,
        primary_rgba: &[u8],
        primary_w: u32,
        primary_h: u32,
        base_cfg: &RenderConfig,
        ctx: &RenderContext,
        is_video: bool,
        is_export: bool,
        comp_lookup: &HashMap<String, &ImageDocument>,
        custom_pattern: Option<&crate::krita::CustomThresholdPattern>,
        media_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
        mut history: Option<&mut LayerHistoryStore>,
        recursion_depth: u32,
    ) {
        for layer in layers {
            if !layer.visible || layer.opacity <= 1e-4 {
                continue;
            }
            if is_export && layer.guide_layer {
                continue;
            }
            if any_solo && !layer.solo {
                continue;
            }
            // Active frame range check for timed compositions (0..0 = always active)
            if layer.out_frame > layer.in_frame
                && (ctx.frame_idx < layer.in_frame || ctx.frame_idx >= layer.out_frame)
            {
                continue;
            }
            match &layer.content {
                ImageLayerContent::Null => continue,
                ImageLayerContent::Adjustment => {
                    if layer.effects.is_empty() {
                        continue;
                    }
                    let processed = apply_effect_layers_v2(
                        canvas,
                        cw,
                        ch,
                        ctx,
                        is_video,
                        base_cfg,
                        &layer.effects,
                        custom_pattern,
                        history.as_deref_mut(),
                    );
                    let mask_plane = compute_combined_mask(
                        layer,
                        canvas,
                        root_doc,
                        cw,
                        ch,
                        primary_rgba,
                        primary_w,
                        primary_h,
                        base_cfg,
                        ctx,
                        is_video,
                        is_export,
                        comp_lookup,
                        custom_pattern,
                        media_cache,
                        history.as_deref_mut(),
                        recursion_depth,
                    );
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
                _ => {
                    let Some(processed) = render_single_layer_buffer(
                        layer,
                        root_doc,
                        cw,
                        ch,
                        primary_rgba,
                        primary_w,
                        primary_h,
                        base_cfg,
                        ctx,
                        is_video,
                        is_export,
                        comp_lookup,
                        custom_pattern,
                        media_cache,
                        history.as_deref_mut(),
                        recursion_depth,
                    ) else {
                        continue;
                    };
                    let mask_plane = compute_combined_mask(
                        layer,
                        &processed,
                        root_doc,
                        cw,
                        ch,
                        primary_rgba,
                        primary_w,
                        primary_h,
                        base_cfg,
                        ctx,
                        is_video,
                        is_export,
                        comp_lookup,
                        custom_pattern,
                        media_cache,
                        history.as_deref_mut(),
                        recursion_depth,
                    );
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
        doc,
        &mut canvas,
        cw,
        ch,
        any_solo,
        primary_rgba,
        primary_w,
        primary_h,
        base_cfg,
        &local_ctx,
        is_video,
        is_export,
        comp_lookup,
        custom_pattern,
        media_cache,
        hist_opt.as_deref_mut(),
        recursion_depth,
    );

    if !doc.master_fx.is_empty() {
        canvas = apply_effect_layers_v2(
            &canvas,
            cw,
            ch,
            &local_ctx,
            is_video,
            base_cfg,
            &doc.master_fx,
            custom_pattern,
            hist_opt,
        );
    }

    (canvas, cw, ch)
}
