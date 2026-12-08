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
    // Milestone 1 procedural signal & pattern generators (SYN-005 / SYN-008)
    Wave,
    SignalRamp,
    SmoothNoise,
    FractalNoise,
    Voronoi,
    Plasma,
    Spiral,
    Truchet,
    Interference,
    OpticalTestCard,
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
    Triangle,
    Diamond,
    Star,
    Ring,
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
        #[serde(default)]
        font_family: String,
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
        #[serde(default)]
        phase_turns: f32,
        #[serde(default)]
        speed_hz: f32,
        /// Per-generator typed numeric parameters (`CC-21`, `CC-T42`).
        #[serde(default)]
        params: HashMap<String, f32>,
        /// Per-generator typed string/enum parameters (`CC-21`, `CC-T42`).
        #[serde(default)]
        string_params: HashMap<String, String>,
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
    /// Non-visual field source layer (hidden from composite, available to spatial `FieldBinding`s — SYN-004).
    #[serde(default)]
    pub field_only: bool,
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
            field_only: false,
            in_frame: 0,
            out_frame: 0,
            start_offset: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissingFieldBinding {
    pub owner_layer_id: u64,
    pub owner_layer_name: String,
    pub effect_id: u64,
    pub effect_name: String,
    pub param_id: String,
    pub missing_source_layer_id: u64,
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

    /// Collect unresolved spatial field bindings referencing missing/deleted layers (BUG-010).
    pub fn find_missing_field_bindings(&self) -> Vec<MissingFieldBinding> {
        let mut out = Vec::new();
        fn check_fx(doc: &ImageDocument, owner_id: u64, owner_name: &str, effects: &[EffectLayer], out: &mut Vec<MissingFieldBinding>) {
            for fx in effects {
                for b in &fx.field_bindings {
                    if b.enabled && b.source_layer_id > 0 && doc.find_layer(b.source_layer_id).is_none() {
                        out.push(MissingFieldBinding {
                            owner_layer_id: owner_id,
                            owner_layer_name: owner_name.to_string(),
                            effect_id: fx.id,
                            effect_name: fx.name.clone(),
                            param_id: b.param_id.clone(),
                            missing_source_layer_id: b.source_layer_id,
                        });
                    }
                }
                if let Some(ref gg) = fx.glitch_group {
                    if let Some(ref gm) = gg.group_mask {
                        if gm.enabled && gm.source_layer_id > 0 && doc.find_layer(gm.source_layer_id).is_none() {
                            out.push(MissingFieldBinding {
                                owner_layer_id: owner_id,
                                owner_layer_name: owner_name.to_string(),
                                effect_id: fx.id,
                                effect_name: fx.name.clone(),
                                param_id: format!("group.{}", gm.param_id),
                                missing_source_layer_id: gm.source_layer_id,
                            });
                        }
                    }
                    for m in &gg.modules {
                        for b in &m.fields {
                            if b.enabled && b.source_layer_id > 0 && doc.find_layer(b.source_layer_id).is_none() {
                                out.push(MissingFieldBinding {
                                    owner_layer_id: owner_id,
                                    owner_layer_name: owner_name.to_string(),
                                    effect_id: fx.id,
                                    effect_name: fx.name.clone(),
                                    param_id: format!("mod.{}.{}", m.id, b.param_id),
                                    missing_source_layer_id: b.source_layer_id,
                                });
                            }
                        }
                    }
                }
            }
        }
        fn walk(doc: &ImageDocument, layers: &[ImageLayer], out: &mut Vec<MissingFieldBinding>) {
            for l in layers {
                check_fx(doc, l.id, &l.name, &l.effects, out);
                if let ImageLayerContent::Group { children, .. } = &l.content {
                    walk(doc, children, out);
                }
            }
        }
        walk(self, &self.layers, &mut out);
        check_fx(self, 0, "Master FX", &self.master_fx, &mut out);
        out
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

#[inline]
fn shape_sdf(shape: ShapeKind, px: f32, py: f32, hw: f32, hh: f32, corner_radius: f32) -> f32 {
    let min_h = hw.min(hh).max(1.0);
    match shape {
        ShapeKind::Rect => {
            let qx = px.abs() - hw;
            let qy = py.abs() - hh;
            qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0)
        }
        ShapeKind::RoundedRect => {
            let r = if corner_radius <= 1.0 {
                (corner_radius.clamp(0.0, 1.0)) * min_h
            } else {
                corner_radius.clamp(0.0, min_h)
            };
            let qx = px.abs() - (hw - r);
            let qy = py.abs() - (hh - r);
            qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
        }
        ShapeKind::Ellipse => {
            let nx = px / hw.max(1.0);
            let ny = py / hh.max(1.0);
            (nx.hypot(ny) - 1.0) * min_h
        }
        ShapeKind::Triangle => {
            // Isosceles triangle: apex (0, -hh), base (-hw, +hh) to (+hw, +hh)
            let ax = px.abs();
            // Edge 1: apex (0, -hh) -> bottom-right (hw, +hh)
            let ex = hw;
            let ey = 2.0 * hh;
            let e2 = (ex * ex + ey * ey).max(1e-6);
            let dx1 = ax;
            let dy1 = py + hh;
            let t1 = ((dx1 * ex + dy1 * ey) / e2).clamp(0.0, 1.0);
            let d1 = (dx1 - ex * t1).hypot(dy1 - ey * t1);
            // Edge 2: base (0, +hh) -> (hw, +hh)
            let d2 = (ax - hw).max(0.0).hypot(py - hh);
            // Signed inside test
            let side_e1 = ey * ax - ex * (py + hh); // <= 0 inside
            let side_base = py - hh; // <= 0 inside
            let inside = side_e1 <= 0.0 && side_base <= 0.0;
            let d = d1.min(d2);
            if inside { -d } else { d }
        }
        ShapeKind::Diamond => {
            let ax = px.abs();
            let ay = py.abs();
            // Segment from (hw, 0) to (0, hh)
            let ex = -hw;
            let ey = hh;
            let e2 = (ex * ex + ey * ey).max(1e-6);
            let t = (((ax - hw) * ex + ay * ey) / e2).clamp(0.0, 1.0);
            let cx = hw + ex * t;
            let cy = ey * t;
            let d = (ax - cx).hypot(ay - cy);
            let inside = (ax / hw.max(1.0) + ay / hh.max(1.0)) <= 1.0;
            if inside { -d } else { d }
        }
        ShapeKind::Star => {
            // 5-point star normalized to (hw, hh)
            let nx = px / hw.max(1.0);
            let ny = py / hh.max(1.0);
            let r = nx.hypot(ny);
            if r < 1e-6 {
                return -0.42 * min_h;
            }
            // Rotate so apex points straight up (-Y)
            let ang = ny.atan2(nx) + std::f32::consts::FRAC_PI_2;
            let sector = std::f32::consts::TAU / 5.0;
            let half_sec = sector * 0.5;
            let a = ((ang.rem_euclid(sector)) - half_sec).abs();
            let p_x = r * a.cos();
            let p_y = r * a.sin();
            // Segment from outer tip (1, 0) to inner valley (r_in * cos(half_sec), r_in * sin(half_sec))
            let r_in = 0.42f32;
            let vx = r_in * half_sec.cos();
            let vy = r_in * half_sec.sin();
            let ex = vx - 1.0;
            let ey = vy;
            let e2 = (ex * ex + ey * ey).max(1e-6);
            let t = (((p_x - 1.0) * ex + p_y * ey) / e2).clamp(0.0, 1.0);
            let d = (p_x - (1.0 + ex * t)).hypot(p_y - ey * t);
            let cross = (p_x - 1.0) * ey - p_y * ex;
            (if cross >= 0.0 { -d } else { d }) * min_h
        }
        ShapeKind::Ring => {
            let nx = px / hw.max(1.0);
            let ny = py / hh.max(1.0);
            let d_outer = (nx.hypot(ny) - 1.0) * min_h;
            let thickness = (min_h * 0.34).max(2.0);
            (d_outer + thickness * 0.5).abs() - thickness * 0.5
        }
    }
}

#[inline]
fn eval_shape_rgba(
    shape: ShapeKind,
    px: f32,
    py: f32,
    hw: f32,
    hh: f32,
    fill: [u8; 4],
    stroke: [u8; 4],
    half_s: f32,
    corner_radius: f32,
) -> Option<[u8; 4]> {
    let dist = shape_sdf(shape, px, py, hw, hh, corner_radius);
    let fill_cov = (0.5 - dist).clamp(0.0, 1.0);
    let stroke_cov = if half_s > 0.05 && stroke[3] > 0 {
        (half_s + 0.5 - dist.abs()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let fa = (fill[3] as f32 * (1.0 / 255.0)) * fill_cov;
    let sa = (stroke[3] as f32 * (1.0 / 255.0)) * stroke_cov;
    let oa = (sa + fa * (1.0 - sa)).clamp(0.0, 1.0);
    if oa <= 1e-4 {
        return None;
    }
    let inv = 1.0 / oa;
    Some([
        ((stroke[0] as f32 * sa + fill[0] as f32 * fa * (1.0 - sa)) * inv + 0.5).clamp(0.0, 255.0) as u8,
        ((stroke[1] as f32 * sa + fill[1] as f32 * fa * (1.0 - sa)) * inv + 0.5).clamp(0.0, 255.0) as u8,
        ((stroke[2] as f32 * sa + fill[2] as f32 * fa * (1.0 - sa)) * inv + 0.5).clamp(0.0, 255.0) as u8,
        (oa * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
    ])
}

/// Crisp SDF-antialiased parametric shape rasterizer (`Rect`, `Ellipse`, `RoundedRect`, `Triangle`, `Diamond`, `Star`, `Ring`).
/// Restricts evaluation strictly to the shape's tight bounding box for high-res performance!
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
    let half_s = stroke_px.max(0.0) * 0.5;
    let pad = half_s + 2.5;
    let x0 = ((cx - hw - pad).floor() as i32).clamp(0, w as i32) as usize;
    let x1 = ((cx + hw + pad).ceil() as i32).clamp(0, w as i32) as usize;
    let y0 = ((cy - hh - pad).floor() as i32).clamp(0, h as i32) as usize;
    let y1 = ((cy + hh + pad).ceil() as i32).clamp(0, h as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return out;
    }
    let wi = w as usize;
    let row_bytes = wi * 4;
    out[y0 * row_bytes..y1 * row_bytes]
        .par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(ry, row)| {
            let y = y0 + ry;
            let py = (y as f32 + 0.5) - cy;
            for x in x0..x1 {
                let px = (x as f32 + 0.5) - cx;
                if let Some(rgba) = eval_shape_rgba(shape, px, py, hw, hh, fill, stroke, half_s, corner_radius) {
                    let idx = x * 4;
                    row[idx..idx + 4].copy_from_slice(&rgba);
                }
            }
        });
    out
}

#[inline]
fn blend_channel_linear(blend: BlendMode, cb: f32, cs: f32) -> f32 {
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
            if cb <= 1e-6 { 0.0 } else if cs >= 0.9999 { 1.0 } else { (cb / (1.0 - cs)).min(1.0) }
        }
        BlendMode::ColorBurn => {
            if cb >= 0.9999 { 1.0 } else if cs <= 1e-6 { 0.0 } else { (1.0 - (1.0 - cb) / cs).max(0.0) }
        }
    }
}

fn blend_pixel_premul_linear(dpx: &mut [u8], spx: [u8; 4], op: f32, blend: BlendMode) {
    let sa_u8 = spx[3];
    if sa_u8 == 0 || op <= 1e-6 {
        return;
    }
    let is_normal = blend == BlendMode::Normal;
    let da_u8 = dpx[3];
    if is_normal && ((sa_u8 == 255 && op >= 0.9999) || da_u8 == 0) {
        dpx[0] = spx[0];
        dpx[1] = spx[1];
        dpx[2] = spx[2];
        dpx[3] = ((sa_u8 as f32 * op) + 0.5).clamp(0.0, 255.0) as u8;
        return;
    }
    let sa = (sa_u8 as f32 * (1.0 / 255.0) * op).clamp(0.0, 1.0);
    if sa <= 1e-6 {
        return;
    }
    let da = da_u8 as f32 * (1.0 / 255.0);
    let ao = (sa + da * (1.0 - sa)).clamp(0.0, 1.0);
    if ao <= 1e-6 {
        dpx[0..4].copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    let sr = srgb_u8_to_linear(spx[0]);
    let sg = srgb_u8_to_linear(spx[1]);
    let sb = srgb_u8_to_linear(spx[2]);
    let dr = srgb_u8_to_linear(dpx[0]);
    let dg = srgb_u8_to_linear(dpx[1]);
    let db = srgb_u8_to_linear(dpx[2]);
    let (cs_r, cs_g, cs_b) = if is_normal {
        (sr, sg, sb)
    } else {
        (
            blend_channel_linear(blend, dr, sr),
            blend_channel_linear(blend, dg, sg),
            blend_channel_linear(blend, db, sb),
        )
    };
    let inv_ao = 1.0 / ao;
    let out_r = (sa * (1.0 - da) * sr + sa * da * cs_r + (1.0 - sa) * da * dr) * inv_ao;
    let out_g = (sa * (1.0 - da) * sg + sa * da * cs_g + (1.0 - sa) * da * dg) * inv_ao;
    let out_b = (sa * (1.0 - da) * sb + sa * da * cs_b + (1.0 - sa) * da * db) * inv_ao;
    dpx[0] = linear_to_srgb_u8(out_r);
    dpx[1] = linear_to_srgb_u8(out_g);
    dpx[2] = linear_to_srgb_u8(out_b);
    dpx[3] = (ao * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
}

/// Zero-allocation direct in-place transformed SDF shape compositor (touches ONLY the transformed bbox!).
#[allow(clippy::too_many_arguments)]
fn composite_shape_direct(
    canvas: &mut [u8],
    cw: u32,
    ch: u32,
    shape: ShapeKind,
    fill: [u8; 4],
    stroke: [u8; 4],
    stroke_px: f32,
    corner_radius: f32,
    width_frac: f32,
    height_frac: f32,
    tf: &Transform2D,
    opacity: f32,
    blend: BlendMode,
) {
    let op = opacity.clamp(0.0, 1.0);
    if op <= 1e-6 || cw == 0 || ch == 0 {
        return;
    }
    let hw = (cw as f32 * width_frac.clamp(0.02, 1.0)) * 0.5;
    let hh = (ch as f32 * height_frac.clamp(0.02, 1.0)) * 0.5;
    let half_s = stroke_px.max(0.0) * 0.5;
    let pad = half_s + 2.5;
    let bx = hw + pad;
    let by = hh + pad;

    let sx = tf.scale_x.clamp(0.01, 32.0);
    let sy = tf.scale_y.clamp(0.01, 32.0);
    let rad = tf.rotation_deg.to_radians();
    let cos_r = rad.cos();
    let sin_r = rad.sin();
    let ax = cw as f32 * tf.anchor_x;
    let ay = ch as f32 * tf.anchor_y;
    let cx = ax + cw as f32 * tf.pos_x;
    let cy = ay + ch as f32 * tf.pos_y;
    let off_x = cw as f32 * 0.5 - ax;
    let off_y = ch as f32 * 0.5 - ay;

    // Project local bbox corners (shifted around anchor) to canvas to find tight screen-space bounds
    let corners = [
        (off_x - bx, off_y - by),
        (off_x + bx, off_y - by),
        (off_x - bx, off_y + by),
        (off_x + bx, off_y + by),
    ];
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (lx, ly) in corners {
        let sxp = if tf.flip_h { -lx } else { lx } * sx;
        let syp = if tf.flip_v { -ly } else { ly } * sy;
        let wx = cx + sxp * cos_r - syp * sin_r;
        let wy = cy + sxp * sin_r + syp * cos_r;
        min_x = min_x.min(wx);
        max_x = max_x.max(wx);
        min_y = min_y.min(wy);
        max_y = max_y.max(wy);
    }
    let x0 = (min_x.floor() as i32).clamp(0, cw as i32) as usize;
    let x1 = (max_x.ceil() as i32).clamp(0, cw as i32) as usize;
    let y0 = (min_y.floor() as i32).clamp(0, ch as i32) as usize;
    let y1 = (max_y.ceil() as i32).clamp(0, ch as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let inv_sx = 1.0 / sx;
    let inv_sy = 1.0 / sy;
    let flip_x = if tf.flip_h { -1.0f32 } else { 1.0f32 };
    let flip_y = if tf.flip_v { -1.0f32 } else { 1.0f32 };
    let row_bytes = (cw as usize) * 4;
    canvas[y0 * row_bytes..y1 * row_bytes]
        .par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(ry, row)| {
            let dy = (y0 + ry) as f32 + 0.5 - cy;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let rx = dx * cos_r + dy * sin_r;
                let ry_l = -dx * sin_r + dy * cos_r;
                let lx = rx * inv_sx * flip_x - off_x;
                let ly = ry_l * inv_sy * flip_y - off_y;
                if lx.abs() > bx || ly.abs() > by {
                    continue;
                }
                if let Some(rgba) = eval_shape_rgba(shape, lx, ly, hw, hh, fill, stroke, half_s, corner_radius) {
                    let i = x * 4;
                    blend_pixel_premul_linear(&mut row[i..i + 4], rgba, op, blend);
                }
            }
        });
}

/// W3C Compositing & Blending (Doc 3 §5.3):
/// Premultiplied linear-light source-over + alpha-aware separable blend modes.
/// Delegates per-pixel math to `blend_pixel_premul_linear` (single source of truth).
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
    let wi = w as usize;
    let hi = h as usize;
    let need = wi.checked_mul(hi).and_then(|n| n.checked_mul(4)).unwrap_or(0);
    if op <= 1e-6 || need == 0 || dst.len() < need || src.len() < need {
        return;
    }
    let mask_ok = mask.filter(|m| m.len() >= wi * hi);
    let row_bytes = wi * 4;
    let fast_opaque_normal = op >= 0.9999 && blend == BlendMode::Normal && mask_ok.is_none();
    dst[..need]
        .par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(y, drow)| {
            let srow = &src[y * row_bytes..(y + 1) * row_bytes];
            if fast_opaque_normal {
                let mut all_opaque = true;
                for px in srow.chunks_exact(4) {
                    if px[3] != 255 {
                        all_opaque = false;
                        break;
                    }
                }
                if all_opaque {
                    drow.copy_from_slice(srow);
                    return;
                }
                for x in 0..wi {
                    let i = x * 4;
                    let sa_u8 = srow[i + 3];
                    if sa_u8 == 0 {
                        continue;
                    }
                    if sa_u8 == 255 {
                        drow[i..i + 4].copy_from_slice(&srow[i..i + 4]);
                    } else {
                        blend_pixel_premul_linear(
                            &mut drow[i..i + 4],
                            [srow[i], srow[i + 1], srow[i + 2], sa_u8],
                            1.0,
                            BlendMode::Normal,
                        );
                    }
                }
                return;
            }
            let mrow = mask_ok.map(|mp| &mp[y * wi..(y + 1) * wi]);
            for x in 0..wi {
                let i = x * 4;
                let sa_u8 = srow[i + 3];
                if sa_u8 == 0 {
                    continue;
                }
                let eff_op = op * mrow.map(|mr| mr[x].clamp(0.0, 1.0)).unwrap_or(1.0);
                if eff_op <= 1e-6 {
                    continue;
                }
                blend_pixel_premul_linear(
                    &mut drow[i..i + 4],
                    [srow[i], srow[i + 1], srow[i + 2], sa_u8],
                    eff_op,
                    blend,
                );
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

/// Procedural generators (classic 5 + Milestone 1 procedural signal & pattern generators)
pub fn render_generator_rgba(w: u32, h: u32, kind: GeneratorKind, seed: u64, scale: f32) -> Vec<u8> {
    render_generator_rgba_with_phase(w, h, kind, seed, scale, 0.0)
}

pub fn render_generator_rgba_with_phase(
    w: u32,
    h: u32,
    kind: GeneratorKind,
    seed: u64,
    scale: f32,
    phase_turns: f32,
) -> Vec<u8> {
    let empty_nums: HashMap<String, f32> = HashMap::new();
    let empty_strs: HashMap<String, String> = HashMap::new();
    render_generator_rgba_ex(w, h, kind, seed, scale, phase_turns, &empty_nums, &empty_strs)
}

#[inline]
fn gen_hash_u64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

#[inline]
fn gen_hash_2d(ix: i32, iy: i32, seed: u64) -> f32 {
    let h = gen_hash_u64(
        seed ^ (ix as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (iy as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9),
    );
    ((h >> 40) as f32) * (1.0 / 16_777_215.0)
}

#[inline]
fn gen_smooth_noise_2d(x: f32, y: f32, seed: u64) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let v00 = gen_hash_2d(ix, iy, seed);
    let v10 = gen_hash_2d(ix + 1, iy, seed);
    let v01 = gen_hash_2d(ix, iy + 1, seed);
    let v11 = gen_hash_2d(ix + 1, iy + 1, seed);
    let a = v00 + (v10 - v00) * ux;
    let b = v01 + (v11 - v01) * ux;
    a + (b - a) * uy
}

#[inline]
fn gen_fbm_2d(x: f32, y: f32, seed: u64, octaves: u32, lacunarity: f32, gain: f32) -> f32 {
    let mut sum = 0.0f32;
    let mut norm = 0.0f32;
    let mut amp = 1.0f32;
    let mut freq = 1.0f32;
    for oct in 0..octaves.clamp(1, 8) {
        sum += amp * gen_smooth_noise_2d(x * freq, y * freq, seed.wrapping_add(oct as u64 * 1013));
        norm += amp;
        amp *= gain;
        freq *= lacunarity;
    }
    sum / norm.max(1e-6)
}

#[inline]
fn gen_voronoi(x: f32, y: f32, seed: u64, jitter: f32, metric: &str) -> (f32, f32, f32) {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let mut f1 = 1e9f32;
    let mut f2 = 1e9f32;
    let mut best_id = 0.0f32;
    let j = jitter.clamp(0.0, 1.0);
    let base_off = 0.5 * (1.0 - j);
    for dy in -1..=1 {
        for dx in -1..=1 {
            let cx = ix + dx;
            let cy = iy + dy;
            let jx = gen_hash_2d(cx, cy, seed ^ 0xA5A5_1234);
            let jy = gen_hash_2d(cx, cy, seed ^ 0x5A5A_4321);
            let px = cx as f32 + base_off + j * jx;
            let py = cy as f32 + base_off + j * jy;
            let ddx = (px - x).abs();
            let ddy = (py - y).abs();
            let d = match metric {
                "manhattan" => ddx + ddy,
                "chebyshev" => ddx.max(ddy),
                _ => ddx.hypot(ddy),
            };
            if d < f1 {
                f2 = f1;
                f1 = d;
                best_id = gen_hash_2d(cx, cy, seed ^ 0x1357_9BDF);
            } else if d < f2 {
                f2 = d;
            }
        }
    }
    (f1, f2, best_id)
}

/// Extended procedural generator renderer honoring per-generator typed parameters (`CC-21`, `CC-T42`).
/// When `params` and `string_params` are empty, preserves bit-exact parity with legacy output.
#[allow(clippy::too_many_arguments)]
pub fn render_generator_rgba_ex(
    w: u32,
    h: u32,
    kind: GeneratorKind,
    seed: u64,
    scale: f32,
    phase_turns: f32,
    params: &HashMap<String, f32>,
    string_params: &HashMap<String, String>,
) -> Vec<u8> {
    let has_custom = !params.is_empty() || !string_params.is_empty();
    let safe_scale = if scale.is_finite() { scale } else { 16.0 };
    let safe_phase = if phase_turns.is_finite() { phase_turns } else { 0.0 };

    if !has_custom {
        if kind == GeneratorKind::OpticalTestCard {
            return crate::modular::render_optical_test_card_rgba(w, h);
        }
        if let Some(ext) = crate::signal::render_extended_generator_rgba(
            w,
            h,
            kind,
            seed,
            safe_scale,
            safe_phase as f64,
        ) {
            return ext;
        }
    } else if kind == GeneratorKind::OpticalTestCard {
        return crate::modular::render_optical_test_card_rgba(w, h);
    }

    let wi = w as usize;
    let hi = h as usize;
    let mut out = vec![0u8; wi * hi * 4];
    if wi == 0 || hi == 0 {
        return out;
    }

    if !has_custom {
        // Legacy classic-5 fast path (bit-identical to prior `render_generator_rgba_with_phase`)
        let cell = (safe_scale.clamp(2.0, 256.0) as u32).max(2);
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
                        _ => [0, 0, 0, 255],
                    };
                    row[idx..idx + 4].copy_from_slice(&rgba);
                }
            });
        return out;
    }

    // Parameterized generator path honoring all typed GeneratorSchema parameters (`CC-21`, `CC-T42`)
    let p_num = |key: &str, default: f32| -> f32 {
        params
            .get(key)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    };
    let p_str = |key: &str, default: &'static str| -> &str {
        string_params
            .get(key)
            .map(|s| s.as_str())
            .unwrap_or(default)
    };

    let eff_scale = p_num("scale", safe_scale);
    let eff_phase = p_num("phase_turns", safe_phase);
    let phi = crate::signal::phase_fract(eff_phase as f64) as f32;
    let circ_x = (phi * std::f32::consts::TAU).cos() * 0.85;
    let circ_y = (phi * std::f32::consts::TAU).sin() * 0.85;
    let inv_w = 1.0 / (w.max(1) as f32);
    let inv_h = 1.0 / (h.max(1) as f32);
    let min_dim = (w.min(h).max(1)) as f32;
    let inv_min = 1.0 / min_dim;
    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;

    let angle_deg = p_num("angle_deg", 0.0);
    let (cos_a, sin_a) = {
        let r = angle_deg.to_radians();
        (r.cos(), r.sin())
    };
    let aspect = p_num("aspect", 1.0).clamp(0.1, 10.0);
    let contrast = p_num("contrast", 1.0).clamp(0.0, 3.0);
    let saturation = p_num("saturation", 1.0).clamp(0.0, 2.0);
    let center_x = p_num("center_x", 0.5);
    let center_y = p_num("center_y", 0.5);
    let radius = p_num("radius", 0.34).clamp(0.01, 2.0);
    let feather = p_num("feather", 0.18).clamp(0.0, 1.0);
    let waveform = p_str("waveform", "sine");
    let duty = p_num("duty", 0.5).clamp(0.02, 0.98);
    let amplitude = p_num("amplitude", 1.0).clamp(0.0, 2.0);
    let repeat_mode = p_str("repeat_mode", "clamp");
    let gamma = p_num("gamma", 1.0).clamp(0.1, 8.0);
    let anisotropy = p_num("anisotropy", 1.0).clamp(0.1, 8.0);
    let octaves = p_num("octaves", 4.0).round().clamp(1.0, 8.0) as u32;
    let lacunarity = p_num("lacunarity", 2.0).clamp(1.1, 4.0);
    let gain = p_num("gain", 0.5).clamp(0.05, 0.95);
    let jitter = p_num("jitter", 0.85).clamp(0.0, 1.0);
    let voronoi_feature = p_str("feature", "f2_minus_f1");
    let voronoi_metric = p_str("metric", "euclidean");
    let arms = p_num("arms", 2.0).round().clamp(1.0, 16.0);
    let stroke_width = p_num("stroke_width", 0.08).clamp(0.005, 0.45);
    let softness = p_num("softness", 0.07).clamp(0.002, 0.4);
    let fold_gain = p_num("fold_gain", 1.6).clamp(0.25, 8.0);
    let (ca_i, sa_i) = {
        let r = p_num("angle_a", 45.0).to_radians();
        (r.cos(), r.sin())
    };
    let (cb_i, sb_i) = {
        let r = p_num("angle_b", -45.0).to_radians();
        (r.cos(), r.sin())
    };
    let freq = (eff_scale / 4.0).clamp(0.25, 64.0);
    let noise_grain = p_num("scale", 1.0).clamp(1.0, 32.0);
    let noise_seed = if phi.abs() > 1e-6 {
        seed ^ ((phi * 65536.0).round() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
    } else {
        seed
    };
    let checker_cell = eff_scale.clamp(2.0, 256.0);
    let checker_contrast = p_num("contrast", 0.85).clamp(0.0, 1.0);
    let ramp_reps = p_num("scale", 1.0).clamp(0.1, 32.0);
    let sig_ramp_ang = p_num("angle_deg", (seed % 360) as f32).to_radians();
    let (sr_ca, sr_sa) = (sig_ramp_ang.cos(), sig_ramp_ang.sin());
    let sig_ramp_cyc = if params.contains_key("scale") {
        eff_scale.clamp(0.1, 64.0)
    } else {
        (freq * 0.25).max(0.5)
    };
    let color_bar_scale = p_num("scale", 1.0).clamp(0.25, 8.0);
    let plasma_sat = p_num("saturation", 0.85).clamp(0.0, 1.0);
    let radial_pulse = if phi.abs() > 1e-6 {
        1.0 + 0.15 * (phi * std::f32::consts::TAU).sin()
    } else {
        1.0
    };
    let eff_radius = (radius * radial_pulse).max(0.005);

    out.par_chunks_exact_mut(wi * 4)
        .enumerate()
        .for_each(|(y, row)| {
            let ny = (y as f32 + 0.5) * inv_h;
            let cy = (y as f32 + 0.5 - half_h) * inv_min;
            let py_c = y as f32 - half_h;
            for x in 0..wi {
                let nx = (x as f32 + 0.5) * inv_w;
                let cx = (x as f32 + 0.5 - half_w) * inv_min;
                let px_c = x as f32 - half_w;
                let idx = x * 4;
                let rgba: [u8; 4] = match kind {
                    GeneratorKind::ColorBars => {
                        const BARS: [[f32; 3]; 7] = [
                            [235.0, 235.0, 235.0],
                            [235.0, 235.0, 16.0],
                            [16.0, 235.0, 235.0],
                            [16.0, 235.0, 16.0],
                            [235.0, 16.0, 235.0],
                            [235.0, 16.0, 16.0],
                            [16.0, 16.0, 235.0],
                        ];
                        let u = (nx * color_bar_scale + phi).rem_euclid(1.0);
                        let b = ((u * 7.0) as usize).min(6);
                        let [r, g, bl] = BARS[b];
                        let l = 0.2126 * r + 0.7152 * g + 0.0722 * bl;
                        [
                            (l + (r - l) * saturation + 0.5).clamp(0.0, 255.0) as u8,
                            (l + (g - l) * saturation + 0.5).clamp(0.0, 255.0) as u8,
                            (l + (bl - l) * saturation + 0.5).clamp(0.0, 255.0) as u8,
                            255,
                        ]
                    }
                    GeneratorKind::Checker => {
                        let rx = (px_c * cos_a + py_c * sin_a) / checker_cell + phi * 2.0;
                        let ry = (-px_c * sin_a + py_c * cos_a) / (checker_cell * aspect) + phi * 2.0;
                        let on = ((rx.floor() as i32) + (ry.floor() as i32)).rem_euclid(2) == 0;
                        let half_amp = 0.4215 * checker_contrast;
                        let v_norm = if on { 0.5 + half_amp } else { 0.5 - half_amp };
                        let v = (v_norm * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Noise => {
                        let gx = (x as f32 / noise_grain).floor() as u64;
                        let gy = (y as f32 / noise_grain).floor() as u64;
                        let hsh = gen_hash_u64(
                            noise_seed
                                ^ gx.wrapping_mul(0x9E37_79B9_7F4A_7C15)
                                ^ gy.wrapping_mul(0xBF58_476D_1CE4_E5B9),
                        );
                        let raw = ((hsh & 0xFF) as f32) * (1.0 / 255.0);
                        let v_norm = ((raw - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
                        let v = (v_norm * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::LumaRamp => {
                        let t = ((nx - 0.5) * cos_a + (ny - 0.5) * sin_a) * ramp_reps + 0.5 + phi;
                        let u = match repeat_mode {
                            "repeat" => t.rem_euclid(1.0),
                            "mirror" => {
                                let m = t.rem_euclid(2.0);
                                if m <= 1.0 { m } else { 2.0 - m }
                            }
                            _ => t.clamp(0.0, 1.0),
                        };
                        let v = (u * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::RadialEdge => {
                        let dx = (nx - center_x) * aspect;
                        let dy = ny - center_y;
                        let d = (dx * dx + dy * dy).sqrt();
                        let cov = if feather <= 1e-5 {
                            if d <= eff_radius { 1.0 } else { 0.0 }
                        } else {
                            let inner = (eff_radius - feather).max(0.0);
                            let t = ((d - inner) / (eff_radius - inner).max(1e-5)).clamp(0.0, 1.0);
                            let smooth = t * t * (3.0 - 2.0 * t);
                            1.0 - smooth
                        };
                        let v = (cov * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Wave => {
                        let proj = cx * cos_a + cy * sin_a;
                        let s = crate::signal::signed_wave((proj * freq + phi) as f64, waveform, duty)
                            * amplitude
                            * 0.5
                            + 0.5;
                        let v = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::SignalRamp => {
                        let s = (cx * sr_ca + cy * sr_sa) * sig_ramp_cyc + 0.5 + phi;
                        let u = (s - s.floor()).clamp(0.0, 1.0).powf(gamma);
                        let v = (u * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::SmoothNoise => {
                        let rx = (cx * cos_a + cy * sin_a) * freq * anisotropy + circ_x;
                        let ry = (-cx * sin_a + cy * cos_a) * freq / anisotropy + circ_y;
                        let n = gen_smooth_noise_2d(rx, ry, seed);
                        let v = (n * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::FractalNoise => {
                        let n = gen_fbm_2d(
                            cx * freq * anisotropy + circ_x,
                            cy * freq / anisotropy + circ_y,
                            seed,
                            octaves,
                            lacunarity,
                            gain,
                        );
                        let v = (n * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Voronoi => {
                        let (f1, f2, cid) = gen_voronoi(
                            cx * freq + circ_x,
                            cy * freq + circ_y,
                            seed,
                            jitter,
                            voronoi_metric,
                        );
                        let val = match voronoi_feature {
                            "f1" => f1.clamp(0.0, 1.0),
                            "cell_id" => cid.clamp(0.0, 1.0),
                            _ => ((f2 - f1) * 1.6).clamp(0.0, 1.0),
                        };
                        let v = (val * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Plasma => {
                        let a = ((cx * freq + phi) * std::f32::consts::TAU).sin();
                        let b = ((cy * freq * 0.8 - phi) * std::f32::consts::TAU).cos();
                        let c = (((cx.hypot(cy) * freq * 1.1) + phi) * std::f32::consts::TAU).sin();
                        let h_val = (a + b + c) * (1.0 / 6.0) + 0.5;
                        let (r, g, bl) = crate::signal::hsv_to_rgb(h_val, plasma_sat, 0.92);
                        let rc = ((r - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
                        let gc = ((g - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
                        let bc = ((bl - 0.5) * contrast + 0.5).clamp(0.0, 1.0);
                        [
                            (rc * 255.0 + 0.5) as u8,
                            (gc * 255.0 + 0.5) as u8,
                            (bc * 255.0 + 0.5) as u8,
                            255,
                        ]
                    }
                    GeneratorKind::Spiral => {
                        let dx = (x as f32 + 0.5 - center_x * w as f32) * inv_min;
                        let dy = (y as f32 + 0.5 - center_y * h as f32) * inv_min;
                        let r = dx.hypot(dy);
                        let th = dy.atan2(dx) / std::f32::consts::TAU;
                        let p = r * freq + th * arms + phi;
                        let s = if r < 1e-4 {
                            0.5
                        } else {
                            (p * std::f32::consts::TAU).sin() * 0.5 + 0.5
                        };
                        let v = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Truchet => {
                        let u = nx * freq * 2.0 + phi;
                        let v_coord = ny * freq * 2.0 + phi;
                        let gx = u.floor() as i32;
                        let gy = v_coord.floor() as i32;
                        let mut fx = u - gx as f32;
                        let fy = v_coord - gy as f32;
                        if gen_hash_2d(gx, gy, seed) > 0.5 {
                            fx = 1.0 - fx;
                        }
                        let d1 = (fx.hypot(fy) - 0.5).abs();
                        let d2 = ((1.0 - fx).hypot(1.0 - fy) - 0.5).abs();
                        let d = d1.min(d2);
                        let cov = 1.0 - ((d - stroke_width) / softness).clamp(0.0, 1.0);
                        let v = (cov * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::Interference => {
                        let pa = cx * ca_i + cy * sa_i;
                        let pb = cx * cb_i + cy * sb_i;
                        let a = ((pa * freq + phi) * std::f32::consts::TAU).sin();
                        let b = ((pb * freq * 0.85 + phi * 2.0) * std::f32::consts::TAU).cos();
                        let c = ((((cx.abs() + cy.abs()) * freq * 0.5) + phi) * std::f32::consts::TAU).sin();
                        let s = crate::signal::fold_signal(fold_gain * (a * b + 0.35 * c)) * 0.5 + 0.5;
                        let v = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        [v, v, v, 255]
                    }
                    GeneratorKind::OpticalTestCard => [0, 0, 0, 255],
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

/// Rasterize a crisp tight-bbox text patch `(patch_rgba, patch_w, patch_h, origin_x, origin_y)`
/// so high-res canvases never allocate or scan empty transparent margins!
#[allow(clippy::too_many_arguments)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FontInfo {
    pub id: String,
    pub label: String,
    pub path: String,
}

static FONT_CATALOG_CACHE: std::sync::OnceLock<Vec<FontInfo>> = std::sync::OnceLock::new();
static LOADED_FONTS_CACHE: std::sync::OnceLock<
    std::sync::Mutex<HashMap<String, Option<std::sync::Arc<ab_glyph::FontVec>>>>,
> = std::sync::OnceLock::new();

fn find_bundled_jetbrains_path() -> Option<String> {
    let mut candidates = vec![
        std::path::PathBuf::from("love-ui/assets/JetBrainsMono.ttf"),
        std::path::PathBuf::from("assets/JetBrainsMono.ttf"),
        std::path::PathBuf::from("../love-ui/assets/JetBrainsMono.ttf"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets/JetBrainsMono.ttf"));
            candidates.push(dir.join("../love-ui/assets/JetBrainsMono.ttf"));
        }
    }
    for p in candidates {
        if p.is_file() {
            return Some(p.display().to_string());
        }
    }
    None
}

fn discover_system_fonts() -> Vec<FontInfo> {
    let mut out: Vec<FontInfo> = Vec::new();
    let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();

    if let Some(jb) = find_bundled_jetbrains_path() {
        seen_ids.insert("JetBrains Mono".into());
        out.push(FontInfo {
            id: "JetBrains Mono".into(),
            label: "JetBrains Mono (Bundled)".into(),
            path: jb,
        });
    }

    let mut raw_entries: Vec<(String, String)> = Vec::new();
    if let Ok(cmd_out) = std::process::Command::new("fc-list")
        .args([":", "family", "style", "file"])
        .output()
    {
        if cmd_out.status.success() {
            let stdout = String::from_utf8_lossy(&cmd_out.stdout);
            for line in stdout.lines() {
                // Format: "/path/to/font.ttf: Family,Alt:style=Regular"
                let Some((path_part, rest)) = line.split_once(':') else { continue; };
                let path = path_part.trim();
                let lower = path.to_ascii_lowercase();
                if !(lower.ends_with(".ttf") || lower.ends_with(".otf")) {
                    continue;
                }
                let (fam_part, style_part) = rest.split_once(":style=").unwrap_or((rest, ""));
                let family = fam_part.split(',').next().unwrap_or("").trim();
                if family.is_empty() {
                    continue;
                }
                let style = style_part.split(',').next().unwrap_or("").trim();
                let id = if style.is_empty() || style.eq_ignore_ascii_case("regular") {
                    family.to_string()
                } else {
                    format!("{family} {style}")
                };
                raw_entries.push((id, path.to_string()));
            }
        }
    }

    // Cross-platform fallback scan if fc-list was unavailable
    if raw_entries.is_empty() {
        let dirs = [
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/Library/Fonts",
            "/System/Library/Fonts",
            "C:\\Windows\\Fonts",
        ];
        fn scan_dir(dir: &std::path::Path, depth: usize, acc: &mut Vec<(String, String)>) {
            if depth > 4 || acc.len() > 400 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir) else { return; };
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    scan_dir(&p, depth + 1, acc);
                } else if let Some(ext) = p.extension().and_then(|s| s.to_str()) {
                    let le = ext.to_ascii_lowercase();
                    if le == "ttf" || le == "otf" {
                        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                            acc.push((stem.replace(['_', '-'], " "), p.display().to_string()));
                        }
                    }
                }
            }
        }
        for d in dirs {
            scan_dir(std::path::Path::new(d), 0, &mut raw_entries);
        }
    }

    // Prioritize clean widely-used editorial/UI/mono families first, then alphabetical
    let priority = |name: &str| -> u8 {
        let l = name.to_ascii_lowercase();
        if l.starts_with("inter") || l.starts_with("noto sans") || l.starts_with("noto serif")
            || l.starts_with("liberation") || l.starts_with("source code") || l.starts_with("dejavu")
            || l.starts_with("adwaita") || l.starts_with("freesans") || l.starts_with("freeserif")
            || l.starts_with("roboto") || l.starts_with("ubuntu") || l.starts_with("cantarell")
            || l.starts_with("helvetica") || l.starts_with("arial") || l.starts_with("georgia")
            || l.starts_with("segoe") || l.starts_with("consolas")
        {
            0
        } else {
            1
        }
    };
    raw_entries.sort_by(|a, b| priority(&a.0).cmp(&priority(&b.0)).then_with(|| a.0.cmp(&b.0)));

    // Keep clean Regular/Bold/Italic/Black/Medium/Light styles, avoiding 15+ Condensed/ExtraLight duplicates per family
    for (id, path) in raw_entries {
        if out.len() >= 120 {
            break;
        }
        let low = id.to_ascii_lowercase();
        if low.contains("extracondensed") || low.contains("semicondensed") || low.contains("extralight")
            || low.contains("emoji") || low.contains("symbols") || low.contains("math")
        {
            continue;
        }
        if seen_ids.insert(id.clone()) {
            out.push(FontInfo {
                label: id.clone(),
                id,
                path,
            });
        }
    }

    // Always include the classic built-in retro pixel bitmap font!
    out.push(FontInfo {
        id: "Pixel 5x7".into(),
        label: "Pixel 5x7 (Retro Bitmap)".into(),
        path: String::new(),
    });
    out
}

pub fn list_available_fonts() -> Vec<FontInfo> {
    FONT_CATALOG_CACHE.get_or_init(discover_system_fonts).clone()
}

fn load_font_for_key(font_family: &str) -> Option<std::sync::Arc<ab_glyph::FontVec>> {
    let key = font_family.trim();
    if key.eq_ignore_ascii_case("Pixel 5x7") || key.eq_ignore_ascii_case("pixel") {
        return None;
    }
    let cache = LOADED_FONTS_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    let lookup_key = if key.is_empty() { "__default__" } else { key };
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(lookup_key) {
            return hit.clone();
        }
    }

    let path_opt: Option<String> = if !key.is_empty() && std::path::Path::new(key).is_file() {
        Some(key.to_string())
    } else {
        let catalog = FONT_CATALOG_CACHE.get_or_init(discover_system_fonts);
        if key.is_empty() {
            // Default to first available crisp TrueType/OpenType font (e.g. JetBrains Mono / Inter / Noto Sans)
            catalog
                .iter()
                .find(|f| !f.path.is_empty())
                .map(|f| f.path.clone())
        } else {
            catalog
                .iter()
                .find(|f| f.id.eq_ignore_ascii_case(key) || f.label.eq_ignore_ascii_case(key))
                .or_else(|| {
                    let kl = key.to_ascii_lowercase();
                    catalog.iter().find(|f| !f.path.is_empty() && f.id.to_ascii_lowercase().contains(&kl))
                })
                .and_then(|f| if f.path.is_empty() { None } else { Some(f.path.clone()) })
        }
    };

    let loaded = path_opt
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|bytes| ab_glyph::FontVec::try_from_vec(bytes).ok())
        .map(std::sync::Arc::new);

    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 64 {
            guard.clear();
        }
        guard.insert(lookup_key.to_string(), loaded.clone());
    }
    loaded
}

#[inline]
fn blend_straight_over(dst: &mut [u8], src: [u8; 4], cov: u8) {
    if cov == 0 || src[3] == 0 {
        return;
    }
    let sa = (src[3] as f32 / 255.0) * (cov as f32 / 255.0);
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return;
    }
    let inv = 1.0 / out_a;
    let da_rem = da * (1.0 - sa);
    dst[0] = ((src[0] as f32 * sa + dst[0] as f32 * da_rem) * inv + 0.5).clamp(0.0, 255.0) as u8;
    dst[1] = ((src[1] as f32 * sa + dst[1] as f32 * da_rem) * inv + 0.5).clamp(0.0, 255.0) as u8;
    dst[2] = ((src[2] as f32 * sa + dst[2] as f32 * da_rem) * inv + 0.5).clamp(0.0, 255.0) as u8;
    dst[3] = (out_a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
}

#[allow(clippy::too_many_arguments)]
fn composite_text_mask_to_patch(
    out: &mut [u8],
    mask: &[u8],
    pw: u32,
    ph: u32,
    color: [u8; 4],
    outline_px: f32,
    outline_color: [u8; 4],
    shadow_px: f32,
) {
    let pwi = pw as usize;
    let phi = ph as usize;
    let out_r = if outline_color[3] > 0 { outline_px.round().clamp(0.0, 16.0) as i32 } else { 0 };
    let sh_off = shadow_px.round().clamp(0.0, 48.0) as i32;

    if sh_off > 0 {
        for y in sh_off..(ph as i32) {
            let sy = (y - sh_off) as usize;
            let dy = y as usize;
            for x in sh_off..(pw as i32) {
                let cov = mask[sy * pwi + (x - sh_off) as usize];
                if cov > 0 {
                    let idx = (dy * pwi + x as usize) * 4;
                    blend_straight_over(&mut out[idx..idx + 4], [0, 0, 0, 175], cov);
                }
            }
        }
    }

    if out_r > 0 {
        let r2 = out_r * out_r;
        out.par_chunks_exact_mut(pwi * 4).enumerate().for_each(|(y, row)| {
            let yi = y as i32;
            for x in 0..pwi {
                let xi = x as i32;
                let mut best: u8 = 0;
                for dy in -out_r..=out_r {
                    let ny = yi + dy;
                    if ny < 0 || ny >= ph as i32 { continue; }
                    let n_off = ny as usize * pwi;
                    let dy2 = dy * dy;
                    for dx in -out_r..=out_r {
                        if dx * dx + dy2 > r2 { continue; }
                        let nx = xi + dx;
                        if nx >= 0 && nx < pw as i32 {
                            let c = mask[n_off + nx as usize];
                            if c > best {
                                best = c;
                                if best == 255 { break; }
                            }
                        }
                    }
                    if best == 255 { break; }
                }
                if best > 0 {
                    let idx = x * 4;
                    blend_straight_over(&mut row[idx..idx + 4], outline_color, best);
                }
            }
        });
    }

    for p in 0..(pwi * phi) {
        let cov = mask[p];
        if cov > 0 {
            let idx = p * 4;
            blend_straight_over(&mut out[idx..idx + 4], color, cov);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_text_patch_ttf(
    font: &ab_glyph::FontVec,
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
) -> (Vec<u8>, u32, u32, i32, i32) {
    use ab_glyph::{point, Font, PxScale, ScaleFont};
    let lines: Vec<&str> = if text.is_empty() { vec!["TITLE"] } else { text.lines().collect() };
    let sz = size_px.clamp(8.0, 900.0);
    let scale = PxScale::from(sz);
    let sf = font.as_scaled(scale);
    let ascent = sf.ascent().max(sz * 0.65);
    let descent = sf.descent().min(-sz * 0.15);
    let line_h = (ascent - descent).max(sz * 0.8);
    let adv_y = (line_h * line_spacing.clamp(0.75, 3.0)).max(1.0);
    let track = tracking_px.clamp(-500.0, 500.0);

    let line_widths: Vec<f32> = lines
        .iter()
        .take(256)
        .map(|line| {
            let mut cur_x = 0.0f32;
            let mut prev: Option<ab_glyph::GlyphId> = None;
            let mut count = 0usize;
            for ch in line.chars().take(4096) {
                let gid = sf.glyph_id(ch);
                if let Some(p) = prev {
                    cur_x += sf.kern(p, gid);
                }
                cur_x += sf.h_advance(gid);
                if count > 0 {
                    cur_x += track;
                }
                prev = Some(gid);
                count += 1;
            }
            cur_x.max(0.0)
        })
        .collect();

    let max_line_w = line_widths.iter().copied().fold(0.0f32, f32::max).ceil() as i32;
    let total_h = (((line_widths.len().saturating_sub(1)) as f32) * adv_y + line_h).ceil() as i32;
    let start_y = (h as i32 - total_h) / 2;

    let bg_pad = if bg_color[3] > 0 { (sz * 0.22).round().max(6.0) as i32 } else { 0 };
    let out_r = if outline_color[3] > 0 { outline_px.round().clamp(0.0, 16.0) as i32 } else { 0 };
    let sh_off = shadow_px.round().clamp(0.0, 48.0) as i32;
    let glyph_pad = (sz * 0.15).ceil() as i32;
    let margin = bg_pad.max(out_r).max(sh_off) + glyph_pad + 4;

    let base_x0 = match align {
        "left" => w as i32 / 12,
        "right" => w as i32 - w as i32 / 12 - max_line_w,
        _ => (w as i32 - max_line_w) / 2,
    };
    let bx0 = (base_x0 - margin).clamp(0, w as i32);
    let bx1 = (base_x0 + max_line_w + margin + sh_off).clamp(bx0, w as i32);
    let by0 = (start_y - margin).clamp(0, h as i32);
    let by1 = (start_y + total_h + margin + sh_off).clamp(by0, h as i32);
    let pw = (bx1 - bx0).max(0) as u32;
    let ph = (by1 - by0).max(0) as u32;
    if pw == 0 || ph == 0 {
        return (Vec::new(), 0, 0, bx0, by0);
    }

    let pwi = pw as usize;
    let phi = ph as usize;
    let mut out = vec![0u8; pwi * phi * 4];

    if bg_color[3] > 0 {
        let rx0 = (base_x0 - bg_pad - bx0).clamp(0, pw as i32) as usize;
        let rx1 = (base_x0 + max_line_w + bg_pad - bx0).clamp(rx0 as i32, pw as i32) as usize;
        let ry0 = (start_y - bg_pad - by0).clamp(0, ph as i32) as usize;
        let ry1 = (start_y + total_h + bg_pad - by0).clamp(ry0 as i32, ph as i32) as usize;
        for y in ry0..ry1 {
            for x in rx0..rx1 {
                let idx = (y * pwi + x) * 4;
                out[idx..idx + 4].copy_from_slice(&bg_color);
            }
        }
    }

    let mut mask = vec![0u8; pwi * phi];
    for (li, (line, &lw_f)) in lines.iter().zip(line_widths.iter()).enumerate() {
        let line_w = lw_f.ceil() as i32;
        let sx = (match align {
            "left" => w as i32 / 12,
            "right" => w as i32 - w as i32 / 12 - line_w,
            _ => (w as i32 - line_w) / 2,
        } - bx0) as f32;
        let baseline_y = (start_y - by0) as f32 + (li as f32) * adv_y + ascent;
        let mut cur_x = sx;
        let mut prev: Option<ab_glyph::GlyphId> = None;
        for (ci, ch) in line.chars().take(4096).enumerate() {
            let gid = sf.glyph_id(ch);
            if let Some(p) = prev {
                cur_x += sf.kern(p, gid);
            }
            if ci > 0 {
                cur_x += track;
            }
            let glyph = gid.with_scale_and_position(scale, point(cur_x, baseline_y));
            if let Some(outlined) = sf.outline_glyph(glyph) {
                let b = outlined.px_bounds();
                let ox0 = b.min.x.floor() as i32;
                let oy0 = b.min.y.floor() as i32;
                outlined.draw(|rx, ry, cov| {
                    let px = ox0 + rx as i32;
                    let py = oy0 + ry as i32;
                    if px >= 0 && px < pw as i32 && py >= 0 && py < ph as i32 {
                        let a = (cov.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                        let idx = py as usize * pwi + px as usize;
                        if a > mask[idx] {
                            mask[idx] = a;
                        }
                    }
                });
            }
            cur_x += sf.h_advance(gid);
            prev = Some(gid);
        }
    }

    composite_text_mask_to_patch(&mut out, &mask, pw, ph, color, outline_px, outline_color, shadow_px);
    (out, pw, ph, bx0, by0)
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct TextPatchKey {
    w: u32,
    h: u32,
    text: String,
    font_family: String,
    size_bits: u32,
    color: [u8; 4],
    align: String,
    tracking_bits: u32,
    line_spacing_bits: u32,
    outline_bits: u32,
    outline_color: [u8; 4],
    shadow_bits: u32,
    bg_color: [u8; 4],
}

static TEXT_PATCH_CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<TextPatchKey, (Vec<u8>, u32, u32, i32, i32)>>> =
    std::sync::OnceLock::new();

#[allow(clippy::too_many_arguments)]
fn render_text_patch(
    w: u32,
    h: u32,
    text: &str,
    font_family: &str,
    size_px: f32,
    color: [u8; 4],
    align: &str,
    tracking_px: f32,
    line_spacing: f32,
    outline_px: f32,
    outline_color: [u8; 4],
    shadow_px: f32,
    bg_color: [u8; 4],
) -> (Vec<u8>, u32, u32, i32, i32) {
    let key = TextPatchKey {
        w,
        h,
        text: text.to_string(),
        font_family: font_family.to_string(),
        size_bits: size_px.to_bits(),
        color,
        align: align.to_string(),
        tracking_bits: tracking_px.to_bits(),
        line_spacing_bits: line_spacing.to_bits(),
        outline_bits: outline_px.to_bits(),
        outline_color,
        shadow_bits: shadow_px.to_bits(),
        bg_color,
    };
    let cache = TEXT_PATCH_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(&key) {
            return hit.clone();
        }
    }
    let res = render_text_patch_uncached(
        w, h, text, font_family, size_px, color, align, tracking_px, line_spacing, outline_px, outline_color, shadow_px, bg_color,
    );
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 16 {
            guard.clear();
        }
        guard.insert(key, res.clone());
    }
    res
}

#[allow(clippy::too_many_arguments)]
fn render_text_patch_uncached(
    w: u32,
    h: u32,
    text: &str,
    font_family: &str,
    size_px: f32,
    color: [u8; 4],
    align: &str,
    tracking_px: f32,
    line_spacing: f32,
    outline_px: f32,
    outline_color: [u8; 4],
    shadow_px: f32,
    bg_color: [u8; 4],
) -> (Vec<u8>, u32, u32, i32, i32) {
    if let Some(font) = load_font_for_key(font_family) {
        return render_text_patch_ttf(
            &font, w, h, text, size_px, color, align, tracking_px,
            line_spacing, outline_px, outline_color, shadow_px, bg_color,
        );
    }
    let lines: Vec<&str> = if text.is_empty() { vec!["TITLE"] } else { text.lines().collect() };
    let px_scale = (size_px / 7.0).clamp(1.0, 140.0).round() as i32;
    let char_w = 5 * px_scale;
    let char_h = 7 * px_scale;
    let adv_x = char_w.saturating_add(px_scale.saturating_add(tracking_px.clamp(-500.0, 500.0).round() as i32).max(1));
    let adv_y = ((char_h as f32) * line_spacing.clamp(0.8, 3.0)).round() as i32;
    let total_h = (lines.len().min(256) as i32).saturating_mul(adv_y);
    let start_y = (h as i32 - total_h) / 2;
    let max_line_w = lines
        .iter()
        .map(|l| (l.chars().count().min(4096) as i32).saturating_mul(adv_x))
        .max()
        .unwrap_or(char_w);
    let bg_pad = if bg_color[3] > 0 { px_scale * 2 } else { 0 };
    let out_r = if outline_color[3] > 0 { outline_px.round().clamp(0.0, 16.0) as i32 } else { 0 };
    let sh_off = shadow_px.round().clamp(0.0, 48.0) as i32;
    let margin = bg_pad.max(out_r).max(sh_off) + 2;

    let base_x0 = match align {
        "left" => w as i32 / 12,
        "right" => w as i32 - w as i32 / 12 - max_line_w,
        _ => (w as i32 - max_line_w) / 2,
    };
    let bx0 = (base_x0 - margin).clamp(0, w as i32);
    let bx1 = (base_x0 + max_line_w + margin + sh_off).clamp(bx0, w as i32);
    let by0 = (start_y - margin).clamp(0, h as i32);
    let by1 = (start_y + total_h + margin + sh_off).clamp(by0, h as i32);
    let pw = (bx1 - bx0).max(0) as u32;
    let ph = (by1 - by0).max(0) as u32;
    if pw == 0 || ph == 0 {
        return (Vec::new(), 0, 0, bx0, by0);
    }

    let pwi = pw as usize;
    let phi = ph as usize;
    let mut out = vec![0u8; pwi * phi * 4];

    // Optional background box behind text block
    if bg_color[3] > 0 {
        let rx0 = (base_x0 - bg_pad - bx0).clamp(0, pw as i32) as usize;
        let rx1 = (base_x0 + max_line_w + bg_pad - bx0).clamp(rx0 as i32, pw as i32) as usize;
        let ry0 = (start_y - bg_pad - by0).clamp(0, ph as i32) as usize;
        let ry1 = (start_y + total_h + bg_pad - by0).clamp(ry0 as i32, ph as i32) as usize;
        for y in ry0..ry1 {
            for x in rx0..rx1 {
                let idx = (y * pwi + x) * 4;
                out[idx..idx + 4].copy_from_slice(&bg_color);
            }
        }
    }

    // Rasterize crisp text mask strictly inside the tight patch
    let mut mask = vec![0u8; pwi * phi];
    for (li, line) in lines.iter().enumerate() {
        let line_w = (line.chars().count() as i32) * adv_x;
        let sx = match align {
            "left" => w as i32 / 12,
            "right" => w as i32 - w as i32 / 12 - line_w,
            _ => (w as i32 - line_w) / 2,
        } - bx0;
        let sy = start_y + (li as i32) * adv_y - by0;
        for (ci, ch) in line.chars().enumerate() {
            let bits = glyph_5x7(ch);
            let gx0 = sx + (ci as i32) * adv_x;
            for (row, &row_bits) in bits.iter().enumerate() {
                for col in 0..5 {
                    if (row_bits & (1 << (4 - col))) != 0 {
                        let py0 = (sy + (row as i32) * px_scale).max(0);
                        let py1 = (sy + (row as i32 + 1) * px_scale).min(ph as i32);
                        let px0 = (gx0 + col * px_scale).max(0);
                        let px1 = (gx0 + (col + 1) * px_scale).min(pw as i32);
                        for py in py0..py1 {
                            let row_off = py as usize * pwi;
                            for px in px0..px1 {
                                mask[row_off + px as usize] = 255;
                            }
                        }
                    }
                }
            }
        }
    }

    if sh_off > 0 {
        for y in sh_off..(ph as i32) {
            let sy = (y - sh_off) as usize;
            let dy = y as usize;
            for x in sh_off..(pw as i32) {
                if mask[sy * pwi + (x - sh_off) as usize] > 0 {
                    let idx = (dy * pwi + x as usize) * 4;
                    out[idx..idx + 4].copy_from_slice(&[0, 0, 0, 175]);
                }
            }
        }
    }

    if out_r > 0 {
        let r2 = out_r * out_r;
        out.par_chunks_exact_mut(pwi * 4).enumerate().for_each(|(y, row)| {
            let yi = y as i32;
            for x in 0..pwi {
                if mask[y * pwi + x] > 0 {
                    continue;
                }
                let xi = x as i32;
                let mut hit = false;
                'search: for dy in -out_r..=out_r {
                    let ny = yi + dy;
                    if ny < 0 || ny >= ph as i32 { continue; }
                    let n_off = ny as usize * pwi;
                    for dx in -out_r..=out_r {
                        if dx * dx + dy * dy > r2 { continue; }
                        let nx = xi + dx;
                        if nx >= 0 && nx < pw as i32 && mask[n_off + nx as usize] > 0 {
                            hit = true;
                            break 'search;
                        }
                    }
                }
                if hit {
                    let idx = x * 4;
                    row[idx..idx + 4].copy_from_slice(&outline_color);
                }
            }
        });
    }

    for p in 0..(pwi * phi) {
        if mask[p] > 0 {
            let idx = p * 4;
            out[idx..idx + 4].copy_from_slice(&color);
        }
    }
    (out, pw, ph, bx0, by0)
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
    render_text_rgba_with_font(
        w, h, text, "", size_px, color, align, tracking_px, line_spacing, outline_px, outline_color, shadow_px, bg_color,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_text_rgba_with_font(
    w: u32,
    h: u32,
    text: &str,
    font_family: &str,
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
    let (patch, pw, ph, bx0, by0) = render_text_patch(
        w, h, text, font_family, size_px, color, align, tracking_px, line_spacing, outline_px, outline_color, shadow_px, bg_color,
    );
    if pw == 0 || ph == 0 {
        return out;
    }
    let wi = w as usize;
    let pwi = pw as usize;
    for py in 0..(ph as usize) {
        let dy = by0 + py as i32;
        if dy < 0 || dy >= h as i32 { continue; }
        let dst_off = (dy as usize * wi + bx0 as usize) * 4;
        let src_off = py * pwi * 4;
        let len = pwi * 4;
        out[dst_off..dst_off + len].copy_from_slice(&patch[src_off..src_off + len]);
    }
    out
}

/// Zero-allocation direct transformed patch compositor for Text / Media layers (touches ONLY destination bbox!).
#[allow(clippy::too_many_arguments)]
fn composite_patch_direct(
    canvas: &mut [u8],
    cw: u32,
    ch: u32,
    patch: &[u8],
    pw: u32,
    ph: u32,
    patch_x0: i32,
    patch_y0: i32,
    tf: &Transform2D,
    opacity: f32,
    blend: BlendMode,
) {
    let op = opacity.clamp(0.0, 1.0);
    if op <= 1e-6 || pw == 0 || ph == 0 || cw == 0 || ch == 0 {
        return;
    }
    let row_bytes = (cw as usize) * 4;
    let pwi = pw as usize;
    if tf.is_identity() {
        let y0 = patch_y0.max(0) as usize;
        let y1 = (patch_y0 + ph as i32).min(ch as i32) as usize;
        let x0 = patch_x0.max(0) as usize;
        let x1 = (patch_x0 + pw as i32).min(cw as i32) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        canvas[y0 * row_bytes..y1 * row_bytes]
            .par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(|(ry, row)| {
                let sy = (y0 + ry) as i32 - patch_y0;
                let srow = &patch[(sy as usize) * pwi * 4..((sy as usize) + 1) * pwi * 4];
                for x in x0..x1 {
                    let sx = (x as i32 - patch_x0) as usize;
                    let si = sx * 4;
                    let sa = srow[si + 3];
                    if sa == 0 {
                        continue;
                    }
                    let di = x * 4;
                    blend_pixel_premul_linear(&mut row[di..di + 4], [srow[si], srow[si + 1], srow[si + 2], sa], op, blend);
                }
            });
        return;
    }

    let sx_s = tf.scale_x.clamp(0.01, 32.0);
    let sy_s = tf.scale_y.clamp(0.01, 32.0);
    let rad = tf.rotation_deg.to_radians();
    let cos_r = rad.cos();
    let sin_r = rad.sin();
    let ax = cw as f32 * tf.anchor_x;
    let ay = ch as f32 * tf.anchor_y;
    let cx = ax + cw as f32 * tf.pos_x;
    let cy = ay + ch as f32 * tf.pos_y;

    let lx0 = patch_x0 as f32 - ax;
    let ly0 = patch_y0 as f32 - ay;
    let lx1 = (patch_x0 + pw as i32) as f32 - ax;
    let ly1 = (patch_y0 + ph as i32) as f32 - ay;
    let corners = [(lx0, ly0), (lx1, ly0), (lx0, ly1), (lx1, ly1)];
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for (lx, ly) in corners {
        let sxp = if tf.flip_h { -lx } else { lx } * sx_s;
        let syp = if tf.flip_v { -ly } else { ly } * sy_s;
        let wx = cx + sxp * cos_r - syp * sin_r;
        let wy = cy + sxp * sin_r + syp * cos_r;
        min_x = min_x.min(wx);
        max_x = max_x.max(wx);
        min_y = min_y.min(wy);
        max_y = max_y.max(wy);
    }
    let x0 = (min_x.floor() as i32).clamp(0, cw as i32) as usize;
    let x1 = (max_x.ceil() as i32).clamp(0, cw as i32) as usize;
    let y0 = (min_y.floor() as i32).clamp(0, ch as i32) as usize;
    let y1 = (max_y.ceil() as i32).clamp(0, ch as i32) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let inv_sx = 1.0 / sx_s;
    let inv_sy = 1.0 / sy_s;
    let flip_x = if tf.flip_h { -1.0f32 } else { 1.0f32 };
    let flip_y = if tf.flip_v { -1.0f32 } else { 1.0f32 };
    let pw_f = pw as f32;
    let ph_f = ph as f32;

    canvas[y0 * row_bytes..y1 * row_bytes]
        .par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(ry, row)| {
            let dy = (y0 + ry) as f32 + 0.5 - cy;
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let rx = dx * cos_r + dy * sin_r;
                let ry_l = -dx * sin_r + dy * cos_r;
                let px = rx * inv_sx * flip_x + ax - patch_x0 as f32;
                let py = ry_l * inv_sy * flip_y + ay - patch_y0 as f32;
                if px < 0.0 || px >= pw_f || py < 0.0 || py >= ph_f {
                    continue;
                }
                let ix = (px.floor() as usize).min(pwi - 1);
                let iy = (py.floor() as usize).min(ph as usize - 1);
                let si = (iy * pwi + ix) * 4;
                let sa = patch[si + 3];
                if sa == 0 {
                    continue;
                }
                let di = x * 4;
                blend_pixel_premul_linear(&mut row[di..di + 4], [patch[si], patch[si + 1], patch[si + 2], sa], op, blend);
            }
        });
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
    let cw = (if doc.canvas_width > 0 { doc.canvas_width } else { primary_w.max(1) }).min(16384);
    let ch = (if doc.canvas_height > 0 { doc.canvas_height } else { primary_h.max(1) }).min(16384);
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
    let cw = (if doc.canvas_width > 0 { doc.canvas_width } else { primary_w.max(1) }).min(16384);
    let ch = (if doc.canvas_height > 0 { doc.canvas_height } else { primary_h.max(1) }).min(16384);
    let canvas_len = (cw as usize) * (ch as usize) * 4;
    // Lazy canvas allocation: avoid 56+ MB OS zero-page faults when Layer 0 will overwrite the canvas!
    let mut canvas = if doc.background_rgba != [0, 0, 0, 0] {
        let mut c = vec![0u8; canvas_len];
        c.par_chunks_exact_mut(4).for_each(|px| px.copy_from_slice(&doc.background_rgba));
        c
    } else {
        Vec::new()
    };
    let mut canvas_empty = doc.background_rgba[3] == 0;
    if recursion_depth > 8 {
        if canvas.is_empty() {
            canvas = vec![0u8; canvas_len];
        }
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

    fn has_external_field_refs(effects: &[EffectLayer]) -> bool {
        let is_ext = |b: &crate::signal::FieldBinding| {
            b.enabled && b.strength.abs() > 1e-6 && b.source_layer_id != 0
        };
        effects.iter().any(|fx| {
            if !fx.enabled {
                return false;
            }
            if fx.field_bindings.iter().any(is_ext) {
                return true;
            }
            if let Some(ref gg) = fx.glitch_group {
                if gg.group_mask.as_ref().is_some_and(is_ext) {
                    return true;
                }
                if gg.modules.iter().any(|m| m.enabled && m.fields.iter().any(is_ext)) {
                    return true;
                }
            }
            false
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_fx_resolving_fields(
        src_rgba: &[u8],
        owner_layer_id: u64,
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
        effects: &[EffectLayer],
        comp_lookup: &HashMap<String, &ImageDocument>,
        custom_pattern: Option<&crate::krita::CustomThresholdPattern>,
        media_cache: &mut HashMap<String, (Vec<u8>, u32, u32)>,
        mut history: Option<&mut LayerHistoryStore>,
        recursion_depth: u32,
    ) -> Vec<u8> {
        if !has_external_field_refs(effects) || recursion_depth >= 3 {
            return apply_effect_layers_v2(
                src_rgba,
                cw,
                ch,
                ctx,
                is_video,
                base_cfg,
                effects,
                custom_pattern,
                history,
            );
        }
        let mut ref_ids: Vec<u64> = Vec::new();
        let mut push_ref = |b: &crate::signal::FieldBinding| {
            if b.enabled
                && b.strength.abs() > 1e-6
                && b.source_layer_id != 0
                && b.source_layer_id != owner_layer_id
                && !ref_ids.contains(&b.source_layer_id)
            {
                ref_ids.push(b.source_layer_id);
            }
        };
        for fx in effects {
            if !fx.enabled {
                continue;
            }
            for b in &fx.field_bindings {
                push_ref(b);
            }
            if let Some(ref gg) = fx.glitch_group {
                if let Some(ref gm) = gg.group_mask {
                    push_ref(gm);
                }
                for m in &gg.modules {
                    if !m.enabled {
                        continue;
                    }
                    for b in &m.fields {
                        push_ref(b);
                    }
                }
            }
        }
        let mut owned_bufs: Vec<(u64, Vec<u8>)> = Vec::with_capacity(ref_ids.len());
        for rid in ref_ids {
            if let Some(src_layer) = root_doc.find_layer(rid) {
                if let Some(buf) = render_single_layer_buffer(
                    src_layer,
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
                    recursion_depth + 1,
                ) {
                    owned_bufs.push((rid, buf));
                }
            }
        }
        let mut fmap: crate::signal::FieldSourceMap<'_> = HashMap::with_capacity(owned_bufs.len());
        for (rid, buf) in &owned_bufs {
            fmap.insert(*rid, (buf.as_slice(), cw, ch));
        }
        crate::nle::apply_effect_layers_v2_with_fields(
            src_rgba,
            cw,
            ch,
            ctx,
            is_video,
            base_cfg,
            effects,
            custom_pattern,
            history,
            &[],
            42,
            None,
            &[],
            Some(&fmap),
        )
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
                if children.is_empty() {
                    return None;
                }
                let mut sub = Vec::new();
                let mut sub_empty = true;
                let child_solo = children.iter().any(|c| c.solo && c.visible);
                eval_layer_list(
                    children,
                    root_doc,
                    &mut sub,
                    &mut sub_empty,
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
                if sub.is_empty() {
                    return None;
                }
                let processed = if layer.effects.is_empty() {
                    sub
                } else {
                    apply_fx_resolving_fields(
                        &sub,
                        layer.id,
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
                        &layer.effects,
                        comp_lookup,
                        custom_pattern,
                        media_cache,
                        history.as_deref_mut(),
                        recursion_depth,
                    )
                };
                if world_tf.is_identity() {
                    return Some(processed);
                }
                return Some(transform_rgba_to_canvas(&processed, cw, ch, cw, ch, &world_tf));
            }
            ImageLayerContent::PrimaryMedia => {
                // Zero-copy fast path: pass primary_rgba directly into FX stack when size & transform match!
                if primary_w == cw && primary_h == ch && world_tf.is_identity() && !layer.effects.is_empty() {
                    return Some(apply_fx_resolving_fields(
                        primary_rgba,
                        layer.id,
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
                        &layer.effects,
                        comp_lookup,
                        custom_pattern,
                        media_cache,
                        history.as_deref_mut(),
                        recursion_depth,
                    ));
                }
                (primary_rgba.to_vec(), primary_w, primary_h)
            }
            ImageLayerContent::Media { path } | ImageLayerContent::Asset { path, .. } => {
                // Ensure original full-res image is decoded ONCE into media_cache
                if !path.is_empty() && !media_cache.contains_key(path) && std::path::Path::new(path).exists() {
                    if let Ok(img) = image::open(path) {
                        let rgba = img.to_rgba8();
                        let (w, h) = rgba.dimensions();
                        media_cache.insert(path.clone(), (rgba.into_raw(), w, h));
                    }
                }
                if let Some((orig_len, orig_w, orig_h)) = media_cache.get(path).map(|(b, w, h)| (b.len(), *w, *h)) {
                    let _ = orig_len;
                    let ext_fields = has_external_field_refs(&layer.effects);
                    // Fast path A: exact canvas size + identity transform -> ZERO-COPY borrow directly into FX stack!
                    if orig_w == cw && orig_h == ch && world_tf.is_identity() && !layer.effects.is_empty() && !ext_fields {
                        let slice = &media_cache.get(path).unwrap().0;
                        return Some(apply_effect_layers_v2(
                            slice,
                            cw,
                            ch,
                            ctx,
                            is_video,
                            base_cfg,
                            &layer.effects,
                            custom_pattern,
                            history.as_deref_mut(),
                        ));
                    }
                    // Fast path B: high-res image rendered into smaller canvas (Video preview / 1080p export / proxy)
                    // with identity transform -> cache resized `(cw, ch)` buffer ONCE, then ZERO-COPY borrow every frame!
                    if world_tf.is_identity() && (orig_w > cw || orig_h > ch) {
                        let scaled_key = format!("{path}@@{cw}x{ch}");
                        if !media_cache.contains_key(&scaled_key) {
                            let scaled = {
                                let (b, w, h) = media_cache.get(path).unwrap();
                                transform_rgba_to_canvas(b, *w, *h, cw, ch, &world_tf)
                            };
                            media_cache.insert(scaled_key.clone(), (scaled, cw, ch));
                        }
                        if !layer.effects.is_empty() && !ext_fields {
                            let slice = &media_cache.get(&scaled_key).unwrap().0;
                            return Some(apply_effect_layers_v2(
                                slice,
                                cw,
                                ch,
                                ctx,
                                is_video,
                                base_cfg,
                                &layer.effects,
                                custom_pattern,
                                history.as_deref_mut(),
                            ));
                        }
                        let (sb, sw, sh) = media_cache.get(&scaled_key).unwrap();
                        (sb.clone(), *sw, *sh)
                    } else {
                        let (b, w, h) = media_cache.get(path).unwrap();
                        (b.clone(), *w, *h)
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
                text, font_family, size_px, color, align, tracking_px, line_spacing,
                outline_px, outline_color, shadow_px, bg_color,
            } => (
                render_text_rgba_with_font(
                    cw, ch, text, font_family, *size_px, *color, align, *tracking_px,
                    *line_spacing, *outline_px, *outline_color, *shadow_px, *bg_color,
                ),
                cw,
                ch,
            ),
            ImageLayerContent::Generator {
                kind,
                seed,
                scale,
                phase_turns,
                speed_hz,
                params,
                string_params,
            } => {
                let eff_phase = *phase_turns + (*speed_hz * ctx.time_seconds as f32);
                (
                    render_generator_rgba_ex(
                        cw,
                        ch,
                        *kind,
                        *seed,
                        *scale,
                        eff_phase,
                        params,
                        string_params,
                    ),
                    cw,
                    ch,
                )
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
            apply_fx_resolving_fields(
                &on_canvas,
                layer.id,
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
                &layer.effects,
                comp_lookup,
                custom_pattern,
                media_cache,
                history.as_deref_mut(),
                recursion_depth,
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
        canvas_empty: &mut bool,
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
            if !layer.visible || layer.opacity <= 1e-4 || layer.field_only {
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
                    if canvas.is_empty() {
                        *canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
                    }
                    let processed = apply_fx_resolving_fields(
                        canvas,
                        layer.id,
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
                        &layer.effects,
                        comp_lookup,
                        custom_pattern,
                        media_cache,
                        history.as_deref_mut(),
                        recursion_depth,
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
                    // Alpha-preserving adjustment blend: interpolates canvas toward processed (never Source-Over stacking alpha onto itself!)
                    let op = layer.opacity.clamp(0.0, 1.0);
                    let blend = layer.blend_mode;
                    let mask_ref = mask_plane.as_deref();
                    if op >= 0.9999 && blend == BlendMode::Normal && mask_ref.is_none() && processed.len() == canvas.len() {
                        *canvas = processed;
                        continue;
                    }
                    canvas
                        .par_chunks_exact_mut(4)
                        .zip(processed.par_chunks_exact(4))
                        .enumerate()
                        .for_each(|(i, (dpx, spx))| {
                            let m = mask_ref.map(|mp| mp[i]).unwrap_or(1.0);
                            let eff = (op * m).clamp(0.0, 1.0);
                            if eff <= 1e-6 {
                                return;
                            }
                            if blend == BlendMode::Normal {
                                if eff >= 0.9999 {
                                    dpx.copy_from_slice(spx);
                                } else {
                                    for c in 0..4 {
                                        let v = dpx[c] as f32 + (spx[c] as f32 - dpx[c] as f32) * eff;
                                        dpx[c] = (v + 0.5).clamp(0.0, 255.0) as u8;
                                    }
                                }
                            } else {
                                let dr = srgb_u8_to_linear(dpx[0]);
                                let dg = srgb_u8_to_linear(dpx[1]);
                                let db = srgb_u8_to_linear(dpx[2]);
                                let sr = srgb_u8_to_linear(spx[0]);
                                let sg = srgb_u8_to_linear(spx[1]);
                                let sb = srgb_u8_to_linear(spx[2]);
                                let br = blend_channel_linear(blend, dr, sr);
                                let bg = blend_channel_linear(blend, dg, sg);
                                let bb = blend_channel_linear(blend, db, sb);
                                dpx[0] = linear_to_srgb_u8(dr + (br - dr) * eff);
                                dpx[1] = linear_to_srgb_u8(dg + (bg - dg) * eff);
                                dpx[2] = linear_to_srgb_u8(db + (bb - db) * eff);
                                let a = dpx[3] as f32 + (spx[3] as f32 - dpx[3] as f32) * eff;
                                dpx[3] = (a + 0.5).clamp(0.0, 255.0) as u8;
                            }
                        });
                    *canvas_empty = false;
                }
                // Zero-allocation direct in-place fast paths for Shape, Text & Solid layers (when unmasked & no per-layer FX):
                // eliminates 56+ MB full-canvas allocations and cuts per-layer cost from ~270ms down to ~2-4ms on 5K!
                ImageLayerContent::Shape {
                    shape, fill, stroke, stroke_px, corner_radius, width_frac, height_frac,
                } if layer.effects.is_empty() && !layer.mask.is_active() && layer.track_matte.is_none() => {
                    if canvas.is_empty() {
                        *canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
                    }
                    let world_tf = resolve_world_transform(layer, root_doc);
                    composite_shape_direct(
                        canvas, cw, ch, *shape, *fill, *stroke, *stroke_px, *corner_radius,
                        *width_frac, *height_frac, &world_tf, layer.opacity, layer.blend_mode,
                    );
                    *canvas_empty = false;
                }
                ImageLayerContent::Text {
                    text, font_family, size_px, color, align, tracking_px, line_spacing,
                    outline_px, outline_color, shadow_px, bg_color,
                } if layer.effects.is_empty() && !layer.mask.is_active() && layer.track_matte.is_none() => {
                    if canvas.is_empty() {
                        *canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
                    }
                    let (patch, pw, ph, bx0, by0) = render_text_patch(
                        cw, ch, text, font_family, *size_px, *color, align, *tracking_px,
                        *line_spacing, *outline_px, *outline_color, *shadow_px, *bg_color,
                    );
                    if pw > 0 && ph > 0 {
                        let world_tf = resolve_world_transform(layer, root_doc);
                        composite_patch_direct(
                            canvas, cw, ch, &patch, pw, ph, bx0, by0,
                            &world_tf, layer.opacity, layer.blend_mode,
                        );
                        *canvas_empty = false;
                    }
                }
                ImageLayerContent::Solid { color }
                    if layer.effects.is_empty()
                        && !layer.mask.is_active()
                        && layer.track_matte.is_none()
                        && resolve_world_transform(layer, root_doc).is_identity() =>
                {
                    if canvas.is_empty() {
                        *canvas = vec![0u8; (cw as usize) * (ch as usize) * 4];
                    }
                    let col = *color;
                    let op = layer.opacity.clamp(0.0, 1.0);
                    let bm = layer.blend_mode;
                    if bm == BlendMode::Normal && col[3] == 255 && op >= 0.9999 {
                        canvas.par_chunks_exact_mut(4).for_each(|px| px.copy_from_slice(&col));
                    } else {
                        canvas.par_chunks_exact_mut(4).for_each(|px| blend_pixel_premul_linear(px, col, op, bm));
                    }
                    *canvas_empty = false;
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
                    let target_len = (cw as usize) * (ch as usize) * 4;
                    if *canvas_empty
                        && layer.opacity >= 0.9999
                        && layer.blend_mode == BlendMode::Normal
                        && mask_plane.is_none()
                        && processed.len() == target_len
                    {
                        *canvas = processed;
                        *canvas_empty = false;
                    } else {
                        if canvas.is_empty() {
                            *canvas = vec![0u8; target_len];
                        }
                        composite_rgba_premul_linear(
                            canvas,
                            &processed,
                            cw,
                            ch,
                            layer.opacity,
                            layer.blend_mode,
                            mask_plane.as_deref(),
                        );
                        *canvas_empty = false;
                    }
                }
            }
        }
    }

    let mut hist_opt = history;
    eval_layer_list(
        &doc.layers,
        doc,
        &mut canvas,
        &mut canvas_empty,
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

    if canvas.is_empty() {
        canvas = vec![0u8; canvas_len];
    }
    if !doc.master_fx.is_empty() {
        canvas = apply_fx_resolving_fields(
            &canvas,
            0,
            doc,
            cw,
            ch,
            primary_rgba,
            primary_w,
            primary_h,
            base_cfg,
            &local_ctx,
            is_video,
            is_export,
            &doc.master_fx,
            comp_lookup,
            custom_pattern,
            media_cache,
            hist_opt,
            recursion_depth,
        );
    }

    (canvas, cw, ch)
}

/// Rescale / reframe an RGBA frame to exact `(dst_w, dst_h)` for Deliver / Export resolution overrides.
/// - `fit_mode`:
///   - `"fit"` (default): uniform downscale/upscale to fit inside target (letterbox/pillarbox with `matte_rgba`)
///   - `"fill"`: uniform downscale/upscale to cover target and center-crop overflow (zero bars)
///   - `"crop"`: 1:1 pixel center crop (or center pad with `matte_rgba`), zero scaling
///   - `"stretch"`: non-uniform scale to fill exact `(dst_w, dst_h)`
/// - `sampling`: `"nearest"` (pixel-art crisp nearest-neighbor) | `"smooth"` (area-averaged downscale / bilinear upscale)
pub fn rescale_frame_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    fit_mode: &str,
    sampling: &str,
    matte_rgba: [u8; 4],
) -> Vec<u8> {
    let dw = dst_w.max(1);
    let dh = dst_h.max(1);
    let dst_len = (dw as usize) * (dh as usize) * 4;
    if src_w == 0 || src_h == 0 || src.len() < (src_w as usize) * (src_h as usize) * 4 {
        let mut out = vec![0u8; dst_len];
        for px in out.chunks_exact_mut(4) {
            px.copy_from_slice(&matte_rgba);
        }
        return out;
    }
    if src_w == dw && src_h == dh {
        return src[..dst_len].to_vec();
    }

    let sw_f = src_w as f32;
    let sh_f = src_h as f32;
    let dw_f = dw as f32;
    let dh_f = dh as f32;
    let mode = fit_mode.trim().to_ascii_lowercase();
    let (scale_x, scale_y) = match mode.as_str() {
        "crop" => (1.0f32, 1.0f32),
        "fill" => {
            let s = (dw_f / sw_f).max(dh_f / sh_f);
            (s, s)
        }
        "stretch" => (dw_f / sw_f, dh_f / sh_f),
        _ => {
            // "fit"
            let s = (dw_f / sw_f).min(dh_f / sh_f);
            (s, s)
        }
    };

    let use_nearest = mode == "crop" || sampling.trim().eq_ignore_ascii_case("nearest");
    let use_area = !use_nearest && (scale_x < 0.5 || scale_y < 0.5);
    let half_fx = (0.5 / scale_x.max(1e-4)).clamp(0.5, 4.0);
    let half_fy = (0.5 / scale_y.max(1e-4)).clamp(0.5, 4.0);
    let sw_i = src_w as i32;
    let sh_i = src_h as i32;
    let sw_u = src_w as usize;
    let row_bytes = (dw as usize) * 4;

    let mut out = vec![0u8; dst_len];
    out.par_chunks_exact_mut(row_bytes)
        .enumerate()
        .for_each(|(dy, row)| {
            let sy = ((dy as f32 + 0.5) - dh_f * 0.5) / scale_y + sh_f * 0.5;
            if sy < 0.0 || sy >= sh_f {
                for px in row.chunks_exact_mut(4) {
                    px.copy_from_slice(&matte_rgba);
                }
                return;
            }
            for dx in 0..(dw as usize) {
                let sx = ((dx as f32 + 0.5) - dw_f * 0.5) / scale_x + sw_f * 0.5;
                let di = dx * 4;
                if sx < 0.0 || sx >= sw_f {
                    row[di..di + 4].copy_from_slice(&matte_rgba);
                    continue;
                }
                if use_nearest {
                    let ix = (sx.floor() as i32).clamp(0, sw_i - 1) as usize;
                    let iy = (sy.floor() as i32).clamp(0, sh_i - 1) as usize;
                    let si = (iy * sw_u + ix) * 4;
                    row[di..di + 4].copy_from_slice(&src[si..si + 4]);
                } else if use_area {
                    // Anti-aliased box-average downscale (clamped to <= 4x4 grid for speed)
                    let x0 = ((sx - half_fx).floor() as i32).clamp(0, sw_i - 1);
                    let x1 = ((sx + half_fx).floor() as i32).clamp(x0, sw_i - 1);
                    let y0 = ((sy - half_fy).floor() as i32).clamp(0, sh_i - 1);
                    let y1 = ((sy + half_fy).floor() as i32).clamp(y0, sh_i - 1);
                    let step_x = ((x1 - x0) / 3).max(1);
                    let step_y = ((y1 - y0) / 3).max(1);
                    let mut acc = [0.0f32; 4];
                    let mut n = 0.0f32;
                    let mut yy = y0;
                    while yy <= y1 {
                        let mut xx = x0;
                        while xx <= x1 {
                            let si = (yy as usize * sw_u + xx as usize) * 4;
                            acc[0] += src[si] as f32;
                            acc[1] += src[si + 1] as f32;
                            acc[2] += src[si + 2] as f32;
                            acc[3] += src[si + 3] as f32;
                            n += 1.0;
                            xx += step_x;
                        }
                        yy += step_y;
                    }
                    let inv = 1.0 / n.max(1.0);
                    row[di] = (acc[0] * inv + 0.5).clamp(0.0, 255.0) as u8;
                    row[di + 1] = (acc[1] * inv + 0.5).clamp(0.0, 255.0) as u8;
                    row[di + 2] = (acc[2] * inv + 0.5).clamp(0.0, 255.0) as u8;
                    row[di + 3] = (acc[3] * inv + 0.5).clamp(0.0, 255.0) as u8;
                } else {
                    // Crisp bilinear interpolation
                    let fx = (sx - 0.5).clamp(0.0, sw_f - 1.0);
                    let fy = (sy - 0.5).clamp(0.0, sh_f - 1.0);
                    let x0 = fx.floor() as usize;
                    let y0 = fy.floor() as usize;
                    let x1 = (x0 + 1).min(sw_u - 1);
                    let y1 = (y0 + 1).min(src_h as usize - 1);
                    let tx = fx - x0 as f32;
                    let ty = fy - y0 as f32;
                    let w00 = (1.0 - tx) * (1.0 - ty);
                    let w10 = tx * (1.0 - ty);
                    let w01 = (1.0 - tx) * ty;
                    let w11 = tx * ty;
                    let i00 = (y0 * sw_u + x0) * 4;
                    let i10 = (y0 * sw_u + x1) * 4;
                    let i01 = (y1 * sw_u + x0) * 4;
                    let i11 = (y1 * sw_u + x1) * 4;
                    for c in 0..4 {
                        let v = src[i00 + c] as f32 * w00
                            + src[i10 + c] as f32 * w10
                            + src[i01 + c] as f32 * w01
                            + src[i11 + c] as f32 * w11;
                        row[di + c] = (v + 0.5).clamp(0.0, 255.0) as u8;
                    }
                }
            }
        });
    out
}

#[cfg(test)]
mod rescale_tests {
    use super::rescale_frame_rgba;

    #[test]
    fn rescale_modes_fit_fill_crop_stretch_and_nearest() {
        // 8x4 source: red left half, green right half
        let mut src = vec![0u8; 8 * 4 * 4];
        for y in 0..4 {
            for x in 0..8 {
                let i = (y * 8 + x) * 4;
                src[i] = if x < 4 { 200 } else { 20 };
                src[i + 1] = if x < 4 { 20 } else { 200 };
                src[i + 2] = 40;
                src[i + 3] = 255;
            }
        }
        // Fit 8x4 into 4x4 -> letterboxed top/bottom with matte
        let fit = rescale_frame_rgba(&src, 8, 4, 4, 4, "fit", "nearest", [1, 2, 3, 255]);
        assert_eq!(&fit[0..4], &[1, 2, 3, 255], "top letterbox bar must be matte");
        assert_eq!(&fit[(2 * 4) * 4..(2 * 4) * 4 + 4], &[200, 20, 40, 255], "center-left must be red");

        // Fill 8x4 into 4x4 -> no letterbox bars, center-cropped sides
        let fill = rescale_frame_rgba(&src, 8, 4, 4, 4, "fill", "nearest", [1, 2, 3, 255]);
        assert_eq!(&fill[0..4], &[200, 20, 40, 255], "top-left must be filled, no matte bars");

        // Crop 8x4 into 4x4 -> 1:1 center pixels
        let crop = rescale_frame_rgba(&src, 8, 4, 4, 4, "crop", "smooth", [1, 2, 3, 255]);
        assert_eq!(&crop[0..4], &[200, 20, 40, 255]);
        assert_eq!(&crop[(3) * 4..(3) * 4 + 4], &[20, 200, 40, 255]);

        // Stretch 8x4 into 4x8 -> fills entire 4x8 without matte
        let st = rescale_frame_rgba(&src, 8, 4, 4, 8, "stretch", "smooth", [1, 2, 3, 255]);
        assert_ne!(&st[0..4], &[1, 2, 3, 255]);
        assert_eq!(st.len(), 4 * 8 * 4);
    }
}
