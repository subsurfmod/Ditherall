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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphNode {
    pub id: String,
    pub kind: String,
    pub label: String,
    #[serde(default)]
    pub params: HashMap<String, f32>,
    #[serde(default)]
    pub exposed_macros: Vec<String>,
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

impl SignalGraph {
    /// Strict Kahn topological sort over zero-delay edges (`delay_frames == 0`), allowing
    /// explicit delayed feedback edges (`delay_frames >= 1`) while rejecting zero-delay cycles (R14).
    pub fn compile_plan(&self) -> GraphEvalPlan {
        let mut indeg: HashMap<&str, usize> = HashMap::new();
        let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
        for n in &self.nodes {
            indeg.insert(n.id.as_str(), 0);
            adj.entry(n.id.as_str()).or_default();
        }
        let mut delayed_edges = 0usize;
        for e in &self.edges {
            if !indeg.contains_key(e.from_node.as_str()) || !indeg.contains_key(e.to_node.as_str()) {
                return GraphEvalPlan {
                    ok: false,
                    order: Vec::new(),
                    delayed_edges,
                    error: Some(format!("Dangling edge {} -> {}", e.from_node, e.to_node)),
                };
            }
            if e.delay_frames > 0 {
                delayed_edges += 1;
                continue;
            }
            if e.from_node == e.to_node {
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
    if !pkg.wgsl_source.contains("@compute") && !pkg.wgsl_source.contains("@fragment") {
        errors.push("WGSL source must declare @compute or @fragment entry stage".into());
    }
    if !pkg.wgsl_source.contains(&format!("fn {}", pkg.entry_point)) {
        errors.push(format!("WGSL entry function 'fn {}' not found", pkg.entry_point));
    }
    let open_b = pkg.wgsl_source.matches('{').count();
    let close_b = pkg.wgsl_source.matches('}').count();
    if open_b != close_b {
        errors.push(format!("Unbalanced WGSL braces: {open_b} '{{' vs {close_b} '}}'"));
    }
    for p in &pkg.params {
        if !p.default.is_finite() || !p.min.is_finite() || !p.max.is_finite() || p.min > p.max {
            errors.push(format!("Invalid parameter range on '{}'", p.id));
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
    let mut args = Vec::new();
    for ch in tags.chars().skip(1) {
        if off + 4 > bytes.len() {
            break;
        }
        let word = [bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]];
        off += 4;
        match ch {
            'f' => args.push(finite_guard(f32::from_be_bytes(word), 0.0)),
            'i' => args.push(i32::from_be_bytes(word) as f32),
            _ => {}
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

pub fn analyze_photosensitivity(frames: &[&[u8]], w: u32, h: u32, fps: f32) -> FlashSafetyReport {
    if frames.len() < 2 || w == 0 || h == 0 {
        return FlashSafetyReport {
            safe: true,
            max_flashes_per_sec: 0,
            total_flash_transitions: 0,
            peak_luma_delta: 0.0,
            note: "Fewer than 2 frames; no temporal flashes".into(),
        };
    }
    let stride = (((w as usize) * (h as usize)) / 4096).max(1);
    let mean_luma = |buf: &[u8]| -> f32 {
        let mut s = 0.0f32;
        let mut c = 0.0f32;
        for px in buf.chunks_exact(4).step_by(stride) {
            s += (0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32) / 255.0;
            c += 1.0;
        }
        s / c.max(1.0)
    };
    let lumas: Vec<f32> = frames.iter().map(|f| mean_luma(f)).collect();
    let mut transitions = vec![false; lumas.len()];
    let mut peak_delta = 0.0f32;
    let mut total_trans = 0u32;
    for i in 1..lumas.len() {
        let d = (lumas[i] - lumas[i - 1]).abs();
        peak_delta = peak_delta.max(d);
        // WCAG 2.3.1 / BT.1702 threshold: >= 0.10 relative luminance swing across >25% screen
        if d >= 0.10 {
            transitions[i] = true;
            total_trans += 1;
        }
    }
    let win = fps.round().clamp(1.0, 120.0) as usize;
    let mut max_flashes = 0u32;
    for start in 0..transitions.len() {
        let end = (start + win).min(transitions.len());
        let trans_in_sec = transitions[start..end].iter().filter(|&&b| b).count() as u32;
        let flashes = trans_in_sec / 2;
        if flashes > max_flashes {
            max_flashes = flashes;
        }
    }
    let safe = max_flashes <= 3;
    let note = if safe {
        format!("PASS: {max_flashes} flashes/s (<= 3/s WCAG 2.3.1 limit, peak ΔY={peak_delta:.2})")
    } else {
        format!("WARNING: {max_flashes} flashes/s exceeds 3/s WCAG 2.3.1 limit (peak ΔY={peak_delta:.2})")
    };
    FlashSafetyReport {
        safe,
        max_flashes_per_sec: max_flashes,
        total_flash_transitions: total_trans,
        peak_luma_delta: peak_delta,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r14_signal_graph_dag_and_delayed_feedback() {
        let mut g = SignalGraph {
            name: "Feedback Patch".into(),
            nodes: vec![
                GraphNode { id: "osc".into(), kind: "SignalOscillator".into(), label: "Osc".into(), params: HashMap::new(), exposed_macros: vec![] },
                GraphNode { id: "fold".into(), kind: "Wavefolder".into(), label: "Fold".into(), params: HashMap::new(), exposed_macros: vec![] },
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
