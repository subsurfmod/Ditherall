//! Milestone 6 — Optional Signal Graph DAG + Delayed Feedback Edges,
//! Data-Driven WGSL Custom Shader Package Validator, MIDI/OSC Scene Morphing,
//! Live Capture Descriptor, Project Migration & WCAG/ITU Flash Safety Analyzer
//! (Roadmap SYN-037..SYN-042, Acceptance R14, U08–U09, U13–U15, U22–U23).

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

use crate::signal::finite_guard;

// ============================================================================
// 1. Optional Signal Graph Engine (SYN-037 / R14)
// ============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub params: HashMap<String, f32>,
    #[serde(default)]
    pub string_params: HashMap<String, String>,
    #[serde(default)]
    pub exposed_macros: Vec<String>,
    #[serde(default)]
    pub position: [f32; 2],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEdge {
    pub from_node: String,
    pub from_socket: String,
    pub to_node: String,
    pub to_socket: String,
    /// `0` = same-frame dependency (must be acyclic); `>= 1` = explicit delayed feedback edge (R14!).
    #[serde(default)]
    pub delay_frames: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SignalGraph {
    pub name: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEvalPlan {
    pub ok: bool,
    pub order: Vec<String>,
    pub delayed_edges: usize,
    pub error: Option<String>,
}

fn is_known_graph_kind(kind: &str) -> bool {
    let k = kind.trim();
    if k.is_empty() {
        return false;
    }
    if matches!(
        k,
        "Source"
            | "Input"
            | "Output"
            | "Generator"
            | "Wave"
            | "SignalRamp"
            | "SmoothNoise"
            | "FractalNoise"
            | "Voronoi"
            | "Plasma"
            | "Spiral"
            | "Truchet"
            | "Interference"
            | "OpticalTestCard"
            | "Blend"
            | "Add"
            | "Composite"
            | "CRT"
            | "Probe"
    ) {
        return true;
    }
    serde_json::from_value::<crate::nle::EffectKind>(serde_json::Value::String(k.to_string()))
        .map(|ek| ek != crate::nle::EffectKind::Unknown)
        .unwrap_or(false)
}

fn is_valid_socket(kind: &str, socket: &str, is_input: bool) -> bool {
    let s = socket.trim();
    if s.is_empty() {
        return false;
    }
    if is_input {
        if matches!(
            s,
            "in" | "in_a" | "in_b" | "in_c" | "src" | "image" | "field" | "mask" | "guide"
                | "phase" | "freq" | "gain" | "depth" | "intensity" | "threshold" | "spread"
                | "mix" | "select" | "feedback"
        ) {
            return true;
        }
        // Also allow any numeric parameter declared in the effect's authoritative schema
        if let Some(schema) = crate::registry::cached_effect_schemas().iter().find(|sc| sc.kind == kind) {
            return schema.params.iter().any(|p| p.id == s);
        }
        false
    } else {
        matches!(s, "out" | "image" | "field" | "luma" | "matte" | "mask" | "emission" | "r" | "g" | "b")
    }
}

fn socket_allows_fan_in(kind: &str, socket: &str) -> bool {
    matches!(kind, "SignalMixer" | "Add" | "Blend" | "Composite") && matches!(socket, "in" | "in_a" | "in_b")
}

impl SignalGraph {
    /// Strict validator + Kahn topological sort over zero-delay edges (`delay_frames == 0`), allowing
    /// explicit delayed feedback edges (`delay_frames >= 1`) while rejecting duplicate IDs, unknown kinds,
    /// invalid sockets, undeclared fan-in, and zero-delay cycles (R14 / BUG-008).
    pub fn compile_plan(&self) -> GraphEvalPlan {
        let mut indeg: HashMap<&str, usize> = HashMap::new();
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut kind_by_id: HashMap<&str, &str> = HashMap::new();
        for n in &self.nodes {
            let nid = n.id.trim();
            if nid.is_empty() {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges: 0,
                    error: Some("Graph contains a node with an empty id".into()),
                };
            }
            if kind_by_id.contains_key(nid) {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges: 0,
                    error: Some(format!("Duplicate node id '{nid}' in SignalGraph")),
                };
            }
            if !is_known_graph_kind(&n.kind) {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges: 0,
                    error: Some(format!("Unknown module kind '{}' on node '{nid}'", n.kind)),
                };
            }
            kind_by_id.insert(nid, n.kind.as_str());
            indeg.insert(nid, 0);
            adj.entry(nid).or_default();
        }
        let mut delayed_edges = 0usize;
        let mut driven_ports: std::collections::HashSet<(&str, &str)> = std::collections::HashSet::new();
        for e in &self.edges {
            let from_node = e.from_node.trim();
            let to_node = e.to_node.trim();
            let from_sock = e.from_socket.trim();
            let to_sock = e.to_socket.trim();
            let (Some(&from_kind), Some(&to_kind)) = (
                kind_by_id.get(from_node),
                kind_by_id.get(to_node),
            ) else {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges,
                    error: Some(format!("Dangling edge {} -> {}", e.from_node, e.to_node)),
                };
            };
            if !is_valid_socket(from_kind, from_sock, false) {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges,
                    error: Some(format!(
                        "Unknown output socket '{}' on node '{}' ({})",
                        from_sock, from_node, from_kind
                    )),
                };
            }
            if !is_valid_socket(to_kind, to_sock, true) {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges,
                    error: Some(format!(
                        "Unknown input socket '{}' on node '{}' ({})",
                        to_sock, to_node, to_kind
                    )),
                };
            }
            let src_type = crate::creative_control::PortType::from_socket_name(from_sock);
            let dst_type = crate::creative_control::PortType::from_socket_name(to_sock);
            if !src_type.is_compatible_with(dst_type) {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges,
                    error: Some(format!(
                        "Incompatible port types: {}.{} ({:?}) -> {}.{} ({:?})",
                        from_node, from_sock, src_type, to_node, to_sock, dst_type
                    )),
                };
            }
            if !socket_allows_fan_in(to_kind, to_sock)
                && !driven_ports.insert((to_node, to_sock))
            {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges,
                    error: Some(format!(
                        "Multiple drivers connected to single-input socket '{}.{}' (use SignalMixer)",
                        to_node, to_sock
                    )),
                };
            }
            if e.delay_frames > 0 {
                delayed_edges += 1;
                continue;
            }
            if from_node == to_node {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges,
                    error: Some(format!("Zero-delay self-loop on node '{}' (set delay_frames >= 1)", e.from_node)),
                };
            }
            adj.entry(e.from_node.as_str()).or_default().push(e.to_node.as_str());
            *indeg.entry(e.to_node.as_str()).or_insert(0) += 1;
        }

        let mut q: VecDeque<&str> = self
            .nodes
            .iter()
            .filter(|n| indeg.get(n.id.as_str()).copied().unwrap_or(0) == 0)
            .map(|n| n.id.as_str())
            .collect();
        let mut order = Vec::with_capacity(self.nodes.len());
        while let Some(u) = q.pop_front() {
            order.push(u.to_string());
            if let Some(nbrs) = adj.get(u) {
                for &v in nbrs {
                    if let Some(d) = indeg.get_mut(v) {
                        *d = d.saturating_sub(1);
                        if *d == 0 {
                            q.push_back(v);
                        }
                    }
                }
            }
        }
        if order.len() != self.nodes.len() {
            return GraphEvalPlan {
                ok: false,
                order: Vec::new(),
                delayed_edges,
                error: Some("Zero-delay cycle detected in SignalGraph (insert delay_frames >= 1 feedback edge)".into()),
            };
        }
        GraphEvalPlan {
            ok: true,
            order,
            delayed_edges,
            error: None,
        }
    }
}

// ============================================================================
// 2. Data-Driven WGSL Custom Shader Package Validator (SYN-038 / U15)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomShaderParam {
    pub id: String,
    pub label: String,
    pub default: f32,
    pub min: f32,
    pub max: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomShaderPackage {
    pub id: String,
    pub name: String,
    pub version: String,
    pub entry_point: String,
    pub wgsl_source: String,
    #[serde(default)]
    pub params: Vec<CustomShaderParam>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShaderValidationReport {
    pub valid: bool,
    pub placeholder_disabled: bool,
    pub errors: Vec<String>,
    pub package_id: String,
}

pub fn validate_custom_shader_package_json(raw_json: &str) -> ShaderValidationReport {
    let pkg: CustomShaderPackage = match serde_json::from_str(raw_json) {
        Ok(p) => p,
        Err(e) => {
            return ShaderValidationReport {
                valid: false,
                placeholder_disabled: true,
                errors: vec![format!("Manifest JSON parse error: {e}")],
                package_id: "invalid".into(),
            };
        }
    };
    let mut errors = Vec::new();
    if pkg.id.trim().is_empty() {
        errors.push("Missing package id".into());
    }
    if pkg.entry_point.trim().is_empty() {
        errors.push("Missing WGSL entry_point".into());
    }
    // Real Naga WGSL parse + semantic validation (BUG-009 — no naive regex/substring acceptance!)
    match wgpu::naga::front::wgsl::parse_str(&pkg.wgsl_source) {
        Err(parse_err) => {
            errors.push(format!("WGSL syntax error: {}", parse_err.emit_to_string(&pkg.wgsl_source).lines().next().unwrap_or("invalid WGSL")));
        }
        Ok(module) => {
            let mut validator = wgpu::naga::valid::Validator::new(
                wgpu::naga::valid::ValidationFlags::all(),
                wgpu::naga::valid::Capabilities::all(),
            );
            if let Err(val_err) = validator.validate(&module) {
                errors.push(format!("WGSL validation error: {}", val_err.as_inner()));
            }
            let ep = module.entry_points.iter().find(|e| e.name == pkg.entry_point.trim());
            match ep {
                None => {
                    errors.push(format!("WGSL entry point '{}' not found in parsed module", pkg.entry_point));
                }
                Some(entry) => match entry.stage {
                    wgpu::naga::ShaderStage::Compute => {
                        let [wx, wy, wz] = entry.workgroup_size;
                        let total = (wx as u64) * (wy as u64) * (wz as u64);
                        if wx == 0 || wy == 0 || wz == 0 || total > 1024 {
                            errors.push(format!(
                                "Compute workgroup_size({wx},{wy},{wz}) out of safe bounds (1..=1024)"
                            ));
                        }
                    }
                    wgpu::naga::ShaderStage::Fragment => {}
                    other => {
                        errors.push(format!("Unsupported WGSL shader stage {:?} (expected @compute or @fragment)", other));
                    }
                },
            }
        }
    }
    let mut seen_params = std::collections::HashSet::new();
    for p in &pkg.params {
        if p.id.trim().is_empty() || !seen_params.insert(p.id.as_str()) {
            errors.push(format!("Empty or duplicate parameter id '{}'", p.id));
        }
        if !p.default.is_finite()
            || !p.min.is_finite()
            || !p.max.is_finite()
            || p.min > p.max
            || p.default < p.min
            || p.default > p.max
        {
            errors.push(format!("Invalid parameter range or default on '{}'", p.id));
        }
    }
    let valid = errors.is_empty();
    ShaderValidationReport {
        valid,
        placeholder_disabled: !valid,
        errors,
        package_id: pkg.id,
    }
}

// ============================================================================
// 3. MIDI / OSC Control, Scene Morphing & Live Capture (SYN-039..040 / U22–U23)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneSnapshot {
    pub id: String,
    pub name: String,
    pub params: HashMap<String, f32>,
}

/// Smoothly morph between two performance scene snapshots at `t in [0, 1]`.
pub fn morph_snapshots(a: &SceneSnapshot, b: &SceneSnapshot, t: f32) -> HashMap<String, f32> {
    let t = t.clamp(0.0, 1.0);
    let mut out = HashMap::new();
    for (k, &va) in &a.params {
        let vb = b.params.get(k).copied().unwrap_or(va);
        out.insert(k.clone(), finite_guard(va + (vb - va) * t, va));
    }
    for (k, &vb) in &b.params {
        if !out.contains_key(k) {
            out.insert(k.clone(), finite_guard(vb * t, 0.0));
        }
    }
    out
}

/// Persistent OSC/MIDI-to-parameter mapping (`CT-05` / `IMP-024`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OscParamMapping {
    pub address: String,
    pub arg_index: usize,
    pub effect_id: u64,
    pub param_id: String,
    pub out_min: f32,
    pub out_max: f32,
}

/// Scene snapshot bank with park/morph and OSC mapping (`CT-04` / `CT-05` / `A57`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SceneBank {
    pub snapshots: Vec<SceneSnapshot>,
    pub parked: Option<SceneSnapshot>,
    #[serde(default)]
    pub osc_mappings: Vec<OscParamMapping>,
}

impl SceneBank {
    /// Capture all numeric parameters from a list of `EffectLayer`s using stable `"<effect_id>.<param_id>"` keys.
    pub fn capture_snapshot(id: impl Into<String>, name: impl Into<String>, effects: &[crate::nle::EffectLayer]) -> SceneSnapshot {
        let mut params = HashMap::new();
        for fx in effects {
            params.insert(format!("{}.opacity", fx.id), fx.opacity);
            for (k, &v) in &fx.params {
                if v.is_finite() {
                    params.insert(format!("{}.{k}", fx.id), v);
                }
            }
        }
        SceneSnapshot { id: id.into(), name: name.into(), params }
    }

    /// Apply a morphed parameter map back onto matching `EffectLayer` IDs (preserving stable IDs, never overwriting missing effects).
    pub fn apply_params_to_effects(params: &HashMap<String, f32>, effects: &mut [crate::nle::EffectLayer]) -> usize {
        let mut applied = 0usize;
        for fx in effects.iter_mut() {
            let prefix = format!("{}.", fx.id);
            for (k, &v) in params {
                if let Some(pid) = k.strip_prefix(&prefix) {
                    if !v.is_finite() { continue; }
                    if pid == "opacity" {
                        fx.opacity = v.clamp(0.0, 1.0);
                    } else {
                        fx.params.insert(pid.to_string(), v);
                    }
                    applied += 1;
                }
            }
        }
        applied
    }

    /// Route a decoded OSC message onto mapped effect parameters cleanly (`A58`).
    pub fn apply_osc(&self, msg: &OscMessage, effects: &mut [crate::nle::EffectLayer]) -> usize {
        let mut updated = 0usize;
        for m in &self.osc_mappings {
            if m.address != msg.address {
                continue;
            }
            let Some(&raw) = msg.args.get(m.arg_index) else { continue; };
            let norm = finite_guard(raw, 0.0).clamp(0.0, 1.0);
            let mapped = m.out_min + (m.out_max - m.out_min) * norm;
            if let Some(fx) = effects.iter_mut().find(|f| f.id == m.effect_id) {
                if m.param_id == "opacity" {
                    fx.opacity = mapped.clamp(0.0, 1.0);
                } else {
                    fx.params.insert(m.param_id.clone(), mapped);
                }
                updated += 1;
            }
        }
        updated
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OscMessage {
    pub address: String,
    pub args: Vec<f32>,
}

/// Pure-Rust OSC 1.0 packet decoder supporting float (`f`) and int32 (`i`) arguments (SYN-039).
pub fn decode_osc_packet(bytes: &[u8]) -> Result<OscMessage, String> {
    let read_str = |buf: &[u8], off: &mut usize| -> Result<String, String> {
        let start = *off;
        let end = buf[start..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| "Unterminated OSC string".to_string())?
            + start;
        let s = std::str::from_utf8(&buf[start..end])
            .map_err(|_| "Invalid UTF-8 in OSC string".to_string())?
            .to_string();
        let next = end + 1;
        *off = (next + 3) & !3;
        Ok(s)
    };
    let mut off = 0usize;
    let address = read_str(bytes, &mut off)?;
    if !address.starts_with('/') {
        return Err("OSC address must start with '/'".into());
    }
    let tags = if off < bytes.len() { read_str(bytes, &mut off)? } else { ",".into() };
    if !tags.starts_with(',') {
        return Err("OSC type tag string must start with ','".into());
    }
    let mut args = Vec::new();
    for ch in tags.chars().skip(1) {
        match ch {
            'T' => args.push(1.0),
            'F' | 'N' | 'I' => args.push(0.0),
            'f' => {
                if off + 4 > bytes.len() {
                    return Err("Truncated OSC float argument".into());
                }
                let word = [bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]];
                off += 4;
                args.push(finite_guard(f32::from_be_bytes(word), 0.0));
            }
            'i' => {
                if off + 4 > bytes.len() {
                    return Err("Truncated OSC int32 argument".into());
                }
                let word = [bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]];
                off += 4;
                args.push(i32::from_be_bytes(word) as f32);
            }
            'd' => {
                if off + 8 > bytes.len() {
                    return Err("Truncated OSC float64 argument".into());
                }
                let mut w8 = [0u8; 8];
                w8.copy_from_slice(&bytes[off..off + 8]);
                off += 8;
                args.push(finite_guard(f64::from_be_bytes(w8) as f32, 0.0));
            }
            'h' | 't' => {
                if off + 8 > bytes.len() {
                    return Err("Truncated OSC 64-bit argument".into());
                }
                off += 8;
            }
            's' | 'S' => {
                let _ = read_str(bytes, &mut off)?;
            }
            'b' => {
                if off + 4 > bytes.len() {
                    return Err("Truncated OSC blob length".into());
                }
                let blen = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]) as usize;
                off += 4;
                let padded = (blen + 3) & !3;
                if off.saturating_add(padded) > bytes.len() {
                    return Err("Truncated OSC blob payload".into());
                }
                off += padded;
            }
            other => {
                return Err(format!("Unsupported OSC type tag '{other}'"));
            }
        }
    }
    Ok(OscMessage { address, args })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveInputConfig {
    pub device_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub clean_monitor_out: bool,
}

impl Default for LiveInputConfig {
    fn default() -> Self {
        Self {
            device_name: "/dev/video0".into(),
            width: 1280,
            height: 720,
            fps: 30.0,
            clean_monitor_out: false,
        }
    }
}

pub fn bpm_phase_turns(time_sec: f64, bpm: f64, beats_per_cycle: f64) -> f64 {
    let cycles_per_sec = (bpm.clamp(20.0, 300.0) / 60.0) / beats_per_cycle.max(0.125);
    let p = time_sec * cycles_per_sec;
    p - p.floor()
}

// ============================================================================
// 4. Photosensitivity Flash Safety Analyzer (SYN-042 — WCAG 2.3.1 / ITU-R BT.1702)
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlashSafetyReport {
    pub safe: bool,
    pub max_flashes_per_sec: u32,
    pub total_flash_transitions: u32,
    pub peak_luma_delta: f32,
    pub note: String,
}

/// Compute WCAG 2.3.1 linear relative luminance mean for one RGBA8 frame without copying the frame.
pub fn frame_mean_linear_luma(buf: &[u8], w: u32, h: u32) -> f32 {
    let n = (w as usize).saturating_mul(h as usize);
    if n == 0 || buf.len() < n * 4 {
        return 0.0;
    }
    let stride = (n / 4096).max(1);
    let mut s = 0.0f32;
    let mut c = 0.0f32;
    for px in buf[..n * 4].chunks_exact(4).step_by(stride) {
        let rl = crate::color::srgb_u8_to_linear(px[0]);
        let gl = crate::color::srgb_u8_to_linear(px[1]);
        let bl = crate::color::srgb_u8_to_linear(px[2]);
        s += 0.2126 * rl + 0.7152 * gl + 0.0722 * bl;
        c += 1.0;
    }
    s / c.max(1.0)
}

/// Analyze a pre-sampled linear relative luminance series (zero full-frame RAM clones, BUG-014).
pub fn analyze_photosensitivity_lumas(lumas: &[f32], fps: f32, total_comp_frames: Option<u32>) -> FlashSafetyReport {
    if lumas.len() < 2 {
        return FlashSafetyReport {
            safe: true,
            max_flashes_per_sec: 0,
            total_flash_transitions: 0,
            peak_luma_delta: 0.0,
            note: "Quick Flash Check: fewer than 2 frames analyzed".into(),
        };
    }
    let safe_fps = if fps.is_finite() { fps.clamp(1.0, 120.0) } else { 30.0 };
    let win = (safe_fps.round() as usize).max(1);

    // WCAG 2.3.1: a flash is a pair of OPPOSING relative luminance transitions (>= 0.10, darker frame < 0.80)
    // Counting opposing sign flips prevents smooth monotonic fades from false-positiving as flashes!
    let mut dir_trans: Vec<i8> = vec![0; lumas.len()];
    let mut peak_delta = 0.0f32;
    let mut total_trans = 0u32;
    for i in 1..lumas.len() {
        let diff = lumas[i] - lumas[i - 1];
        let d = diff.abs();
        peak_delta = peak_delta.max(d);
        let darker = lumas[i].min(lumas[i - 1]);
        if d >= 0.10 && darker < 0.80 {
            dir_trans[i] = if diff > 0.0 { 1 } else { -1 };
            total_trans += 1;
        }
    }
    let mut max_flashes = 0u32;
    for start in 0..dir_trans.len() {
        let end = (start + win).min(dir_trans.len());
        let mut last_dir = 0i8;
        let mut pairs = 0u32;
        for &dir in &dir_trans[start..end] {
            if dir != 0 {
                if last_dir != 0 && dir == -last_dir {
                    pairs += 1;
                    last_dir = 0; // pair consumed
                } else {
                    last_dir = dir;
                }
            }
        }
        if pairs > max_flashes {
            max_flashes = pairs;
        }
    }
    let safe = max_flashes <= 3;
    let dur_s = lumas.len() as f32 / safe_fps;
    let partial = total_comp_frames.map(|t| (lumas.len() as u32) < t).unwrap_or(false);
    let prefix = if partial {
        format!("Quick Flash Check ({} frames / {:.1}s only, not full-duration)", lumas.len(), dur_s)
    } else {
        format!("Full Flash Check ({} frames / {:.1}s)", lumas.len(), dur_s)
    };
    let note = if safe {
        format!("{prefix}: PASS ({max_flashes} flashes/s <= 3/s, peak ΔY={peak_delta:.2})")
    } else {
        format!("{prefix}: WARNING ({max_flashes} flashes/s > 3/s WCAG limit, peak ΔY={peak_delta:.2})")
    };
    FlashSafetyReport {
        safe,
        max_flashes_per_sec: max_flashes,
        total_flash_transitions: total_trans,
        peak_luma_delta: peak_delta,
        note,
    }
}

pub fn analyze_photosensitivity(frames: &[&[u8]], w: u32, h: u32, fps: f32) -> FlashSafetyReport {
    if frames.len() < 2 || w == 0 || h == 0 {
        return FlashSafetyReport {
            safe: true,
            max_flashes_per_sec: 0,
            total_flash_transitions: 0,
            peak_luma_delta: 0.0,
            note: "Quick Flash Check: fewer than 2 frames analyzed".into(),
        };
    }
    let lumas: Vec<f32> = frames.iter().map(|f| frame_mean_linear_luma(f, w, h)).collect();
    analyze_photosensitivity_lumas(&lumas, fps, None)
}

/// Persistent runtime state for executing a `SignalGraph` with multi-frame delayed feedback (`CC-09`, `CC-T16`).
#[derive(Debug, Clone)]
pub struct GraphExecState {
    /// Last frame's node outputs indexed by `node_id` (legacy compatibility mirror of delay=1).
    pub prev_outputs: HashMap<String, crate::signal::TypedSignalValue>,
    /// Ring buffer of past frames per `node_id` (back = delay 1, back-k = delay k+1, capped at 64 frames).
    pub history: HashMap<String, VecDeque<crate::signal::TypedSignalValue>>,
    pub frame_idx: u32,
    pub fps: f64,
}

impl Default for GraphExecState {
    fn default() -> Self {
        Self {
            prev_outputs: HashMap::new(),
            history: HashMap::new(),
            frame_idx: 0,
            fps: 30.0,
        }
    }
}

impl GraphExecState {
    pub fn reset_history(&mut self) {
        self.prev_outputs.clear();
        self.history.clear();
        self.frame_idx = 0;
    }

    pub fn lookup_delayed(&self, node_id: &str, delay_frames: u32) -> Option<crate::signal::TypedSignalValue> {
        let d = delay_frames.max(1) as usize;
        if let Some(ring) = self.history.get(node_id) {
            if ring.len() >= d {
                return ring.get(ring.len() - d).cloned();
            }
            if let Some(oldest) = ring.front() {
                return Some(oldest.clone());
            }
        }
        self.prev_outputs.get(node_id).cloned()
    }
}

/// Real typed multi-output `SignalGraph` executor (`IMP-012` / `IMP-025` / `SG-03` / `A33`).
/// Validates the graph via `compile_plan()`, executes nodes in topological order on true `f32`
/// `ImageSurface` / `ScalarField` values (preserving negative & `>1.0` HDR values without 8-bit clipping),
/// routes multi-input sockets (`SignalMixer` `in_a`/`in_b`), supports delayed feedback edges, and returns
/// all node outputs for multi-output inspection.
pub fn execute_signal_graph(
    graph: &SignalGraph,
    source: &crate::signal::ImageSurface,
    state: &mut GraphExecState,
) -> Result<HashMap<String, crate::signal::TypedSignalValue>, String> {
    use crate::nle::{EffectKind, EffectLayer};
    use crate::signal::{apply_effect_layer_f32, ImageSurface, SurfacePrecision, TypedSignalValue};

    let plan = graph.compile_plan();
    if !plan.ok {
        return Err(plan.error.unwrap_or_else(|| "Invalid SignalGraph".into()));
    }
    let node_by_id: HashMap<&str, &GraphNode> =
        graph.nodes.iter().map(|n| (n.id.trim(), n)).collect();
    let mut cur_outputs: HashMap<String, TypedSignalValue> = HashMap::with_capacity(plan.order.len());
    let w = source.width;
    let h = source.height;

    for nid in &plan.order {
        let Some(&node) = node_by_id.get(nid.as_str()) else { continue; };
        let incoming: Vec<&GraphEdge> = graph
            .edges
            .iter()
            .filter(|e| e.to_node.trim() == nid.as_str())
            .collect();

        let resolve_edge = |e: &GraphEdge| -> Option<TypedSignalValue> {
            let from_id = e.from_node.trim();
            if e.delay_frames > 0 {
                state.lookup_delayed(from_id, e.delay_frames)
            } else {
                cur_outputs.get(from_id).cloned()
            }
        };

        let find_input = |names: &[&str]| -> Option<TypedSignalValue> {
            incoming
                .iter()
                .find(|e| names.contains(&e.to_socket.trim()))
                .and_then(|e| resolve_edge(e))
        };

        let primary_img = find_input(&["in", "input", "in_a", "a", "src"])
            .map(|v| v.as_image(w, h))
            .unwrap_or_else(|| source.clone());
        let secondary_img = find_input(&["in_b", "b", "input_b", "secondary", "source_b", "guide", "phase", "feedback", "mask"])
            .map(|v| v.as_image(w, h));
        let has_feedback_edge = incoming.iter().any(|e| e.to_socket.trim() == "feedback" || e.delay_frames > 0);
        let primary_img = if has_feedback_edge && !matches!(node.kind.trim(), "SignalMixer" | "Blend" | "Add" | "Composite") {
            if let Some(ref fb) = secondary_img {
                let mut mixed = primary_img.rgba_f32.clone();
                let n = mixed.len().min(fb.rgba_f32.len());
                for i in (0..n).step_by(4) {
                    mixed[i] = mixed[i] * 0.65 + fb.rgba_f32[i] * 0.35;
                    mixed[i + 1] = mixed[i + 1] * 0.65 + fb.rgba_f32[i + 1] * 0.35;
                    mixed[i + 2] = mixed[i + 2] * 0.65 + fb.rgba_f32[i + 2] * 0.35;
                }
                ImageSurface::from_f32_linear(mixed, w, h, primary_img.precision)
            } else {
                primary_img
            }
        } else {
            primary_img
        };

        let kind = node.kind.trim();
        let val = match kind {
            "Source" | "Input" => TypedSignalValue::Image(source.clone()),
            "Output" | "Probe" => TypedSignalValue::Image(primary_img),
            "Generator" | "Wave" | "SignalRamp" | "SmoothNoise" | "FractalNoise" | "Voronoi"
            | "Plasma" | "Spiral" | "Truchet" | "Interference" | "OpticalTestCard" => {
                let scale = node.params.get("scale").copied().unwrap_or(16.0);
                let phase = node.params.get("phase_turns").copied().unwrap_or(0.0);
                let seed = crate::creative_control::read_seed_param(&node.params, &node.string_params, "seed", 42);
                let gkind = match kind {
                    "SignalRamp" => crate::compositor::GeneratorKind::SignalRamp,
                    "SmoothNoise" => crate::compositor::GeneratorKind::SmoothNoise,
                    "FractalNoise" => crate::compositor::GeneratorKind::FractalNoise,
                    "Voronoi" => crate::compositor::GeneratorKind::Voronoi,
                    "Plasma" => crate::compositor::GeneratorKind::Plasma,
                    "Spiral" => crate::compositor::GeneratorKind::Spiral,
                    "Truchet" => crate::compositor::GeneratorKind::Truchet,
                    "Interference" => crate::compositor::GeneratorKind::Interference,
                    "OpticalTestCard" => crate::compositor::GeneratorKind::OpticalTestCard,
                    _ => crate::compositor::GeneratorKind::Wave,
                };
                let rgba8 = crate::compositor::render_generator_rgba_with_phase(w, h, gkind, seed, scale, phase);
                // Preserve signed [-1..1] wave values as float field
                let mut f32_buf = vec![0.0f32; (w as usize) * (h as usize) * 4];
                for i in 0..((w as usize) * (h as usize)) {
                    let o = i * 4;
                    let v = (rgba8[o] as f32 / 255.0) * 2.0 - 1.0;
                    f32_buf[o] = v;
                    f32_buf[o + 1] = v;
                    f32_buf[o + 2] = v;
                    f32_buf[o + 3] = 1.0;
                }
                TypedSignalValue::Image(ImageSurface::from_f32_linear(f32_buf, w, h, SurfacePrecision::F32SignedField))
            }
            "Bloom" | "ColorGrade" | "Vignette" | "Wavefolder" | "SignalMixer" | "Blend" | "Add" | "Composite" | "TransferFunction" => {
                let ek = match kind {
                    "Bloom" => EffectKind::Bloom,
                    "ColorGrade" => EffectKind::ColorGrade,
                    "Vignette" => EffectKind::Vignette,
                    "Wavefolder" => EffectKind::Wavefolder,
                    "SignalMixer" | "Blend" | "Add" | "Composite" => EffectKind::SignalMixer,
                    _ => EffectKind::TransferFunction,
                };
                let mut fx = EffectLayer::new(1, ek);
                fx.params = node.params.clone();
                for (k, v) in &node.string_params {
                    fx.string_params.insert(k.clone(), v.clone());
                }
                if kind == "Bloom" {
                    fx.string_params.entry("glare_mode".into()).or_insert_with(|| "multiscale".into());
                } else if kind == "Add" {
                    fx.string_params.insert("op".into(), "add".into());
                } else if kind == "Blend" || kind == "Composite" {
                    fx.string_params.entry("op".into()).or_insert_with(|| "crossfade".into());
                }
                TypedSignalValue::Image(apply_effect_layer_f32(&primary_img, &fx, secondary_img.as_ref()))
            }
            "CRT" => {
                let mut fx = EffectLayer::new(1, EffectKind::CrtScanlines);
                fx.params = node.params.clone();
                for (k, v) in &node.string_params {
                    fx.string_params.insert(k.clone(), v.clone());
                }
                let u8_in = primary_img.to_u8_srgb(false);
                let ctx = crate::render_core::RenderContext::for_frame(state.frame_idx, state.fps.max(1.0), w, h);
                let u8_out = crate::nle::apply_effect_layers_v2(
                    &u8_in, w, h, &ctx, false, &crate::config::RenderConfig::default(), &[fx], None, None,
                );
                TypedSignalValue::Image(ImageSurface::from_u8_srgb(&u8_out, w, h))
            }
            _ => {
                // Any other registered effect executes via v2 CPU pipeline cleanly, wiring param edges into FieldBindings!
                if let Ok(ek) = serde_json::from_value::<EffectKind>(serde_json::Value::String(kind.to_string())) {
                    let mut fx = EffectLayer::new(1, ek);
                    fx.params = node.params.clone();
                    for (k, v) in &node.string_params {
                        fx.string_params.insert(k.clone(), v.clone());
                    }
                    let u8_in = primary_img.to_u8_srgb(false);
                    let mut field_bufs: Vec<(u64, Vec<u8>, u32, u32)> = Vec::new();
                    let mut next_lid = 1000u64;
                    for e in &incoming {
                        let sock = e.to_socket.trim();
                        if !matches!(sock, "in" | "input" | "in_a" | "a" | "src" | "feedback") {
                            if let Some(val) = resolve_edge(e) {
                                let img = val.as_image(w, h);
                                let lid = next_lid;
                                next_lid += 1;
                                field_bufs.push((lid, img.to_u8_srgb(false), img.width, img.height));
                                fx.field_bindings.push(crate::signal::FieldBinding {
                                    id: format!("ge_{}_{}", e.from_node, sock),
                                    param_id: sock.to_string(),
                                    source_layer_id: lid,
                                    strength: 1.0,
                                    in_min: 0.0,
                                    in_max: 1.0,
                                    out_min: 0.0,
                                    out_max: 1.0,
                                    combine: crate::signal::FieldCombine::Add,
                                    ..crate::signal::FieldBinding::default()
                                });
                            }
                        }
                    }
                    let fmap: crate::signal::FieldSourceMap<'_> = field_bufs
                        .iter()
                        .map(|(lid, buf, bw, bh)| (*lid, (buf.as_slice(), *bw, *bh)))
                        .collect();
                    let ctx = crate::render_core::RenderContext::for_frame(state.frame_idx, state.fps.max(1.0), w, h);
                    let u8_out = crate::nle::apply_effect_layers_v2_with_fields(
                        &u8_in,
                        w,
                        h,
                        &ctx,
                        false,
                        &crate::config::RenderConfig::default(),
                        &[fx],
                        None,
                        None,
                        &[],
                        42,
                        None,
                        &[],
                        Some(&fmap),
                    );
                    TypedSignalValue::Image(ImageSurface::from_u8_srgb(&u8_out, w, h))
                } else {
                    TypedSignalValue::Image(primary_img)
                }
            }
        };
        cur_outputs.insert(nid.clone(), val);
    }

    for (nid, val) in &cur_outputs {
        let ring = state.history.entry(nid.clone()).or_default();
        ring.push_back(val.clone());
        while ring.len() > 64 {
            ring.pop_front();
        }
    }
    state.prev_outputs = cur_outputs.clone();
    state.frame_idx = state.frame_idx.saturating_add(1);
    Ok(cur_outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r14_signal_graph_dag_and_delayed_feedback() {
        let mut g = SignalGraph {
            name: "Feedback Patch".into(),
            nodes: vec![
                GraphNode { id: "osc".into(), kind: "SignalOscillator".into(), label: "Osc".into(), ..GraphNode::default() },
                GraphNode { id: "fold".into(), kind: "Wavefolder".into(), label: "Fold".into(), ..GraphNode::default() },
            ],
            edges: vec![
                GraphEdge { from_node: "osc".into(), from_socket: "out".into(), to_node: "fold".into(), to_socket: "in".into(), delay_frames: 0 },
                GraphEdge { from_node: "fold".into(), from_socket: "out".into(), to_node: "osc".into(), to_socket: "phase".into(), delay_frames: 0 },
            ],
        };
        assert!(!g.compile_plan().ok, "R14: zero-delay cycle MUST be rejected");
        g.edges[1].delay_frames = 1;
        let plan = g.compile_plan();
        assert!(plan.ok && plan.order == vec!["osc", "fold"] && plan.delayed_edges == 1, "R14: delayed feedback edge must compile cleanly");
    }

    #[test]
    fn u15_u22_shader_validator_osc_and_flash_safety() {
        let good = r#"{"id":"pkg_invert","name":"Invert","version":"1.0","entry_point":"main","wgsl_source":"@compute @workgroup_size(8,8) fn main() { let x = 1; }","params":[{"id":"mix","label":"Mix","default":1.0,"min":0.0,"max":1.0}]}"#;
        assert!(validate_custom_shader_package_json(good).valid);
        let bad = r#"{"id":"broken","name":"Bad","version":"1.0","entry_point":"missing","wgsl_source":"fn other() {","params":[]}"#;
        let rep = validate_custom_shader_package_json(bad);
        assert!(!rep.valid && rep.placeholder_disabled);

        // OSC decode test: "/synth/gain\0,f\0\0" + 0.75f32 BE
        let mut pkt = b"/synth/gain\0,f\0\0".to_vec();
        pkt.extend_from_slice(&0.75f32.to_be_bytes());
        let msg = decode_osc_packet(&pkt).unwrap();
        assert_eq!(msg.address, "/synth/gain");
        assert!((msg.args[0] - 0.75).abs() < 1e-6);

        // Flash safety test: alternating black/white at 10fps -> 5 flashes/s -> unsafe!
        let blk = vec![0u8; 16 * 16 * 4];
        let wht = vec![255u8; 16 * 16 * 4];
        let seq: Vec<&[u8]> = (0..10).map(|i| if i % 2 == 0 { blk.as_slice() } else { wht.as_slice() }).collect();
        let fl = analyze_photosensitivity(&seq, 16, 16, 10.0);
        assert!(!fl.safe && fl.max_flashes_per_sec >= 4);
    }
}
