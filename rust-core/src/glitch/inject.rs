// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic Signal Injection — flagship source-independent HDR procedural generator
//! (`G-006`, §7, `GLT-018`, `GLT-020`, `GLT-021`, `GLT-022`).

use rayon::prelude::*;

use super::{
    hash32, luma709, mix_hash, parse_hex_srgb_linear, sample_palette_linear, scale_ref_px,
    signed_f32, unit_f32, GlitchFrame, GlitchModuleInstance, HolePolicy, InjectionAlphaPolicy,
    INVALID_REGION_ID,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Orientation {
    Horizontal,
    Vertical,
    Diagonal,
    Radial,
}

impl Orientation {
    fn from_str(s: &str) -> Self {
        match s {
            "vertical" => Self::Vertical,
            "diagonal" => Self::Diagonal,
            "radial" => Self::Radial,
            _ => Self::Horizontal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OverlapMode {
    Over,
    Max,
    Add,
}

impl OverlapMode {
    fn from_str(s: &str) -> Self {
        match s {
            "max" => Self::Max,
            "add" | "additive" => Self::Add,
            _ => Self::Over,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InjectBlend {
    Replace,
    AddEmission,
    Screen,
    Subtract,
    Over,
}

impl InjectBlend {
    fn from_str(s: &str) -> Self {
        match s {
            "add_emission" | "add" | "additive" => Self::AddEmission,
            "screen" => Self::Screen,
            "subtract" | "darken" => Self::Subtract,
            "over" => Self::Over,
            _ => Self::Replace,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waveform {
    Pulse,
    Sine,
    Saw,
    Triangle,
    Square,
    Raster,
    BinaryNoise,
    Constant,
}

impl Waveform {
    fn from_str(s: &str) -> Self {
        match s {
            "sine" => Self::Sine,
            "saw" | "sawtooth" => Self::Saw,
            "triangle" | "tri" => Self::Triangle,
            "square" => Self::Square,
            "raster" | "raster_stripe" => Self::Raster,
            "binary_noise" | "binary" => Self::BinaryNoise,
            "constant" | "flat" => Self::Constant,
            _ => Self::Pulse,
        }
    }
}

fn parse_hole_policy(s: &str) -> HolePolicy {
    match s {
        "reveal_lower" => HolePolicy::RevealLower,
        "black" => HolePolicy::Black,
        "transparent" => HolePolicy::Transparent,
        _ => HolePolicy::RevealSource,
    }
}

fn parse_alpha_policy(s: &str) -> InjectionAlphaPolicy {
    match s {
        "respect_source_alpha" => InjectionAlphaPolicy::RespectSourceAlpha,
        "separate_emission" => InjectionAlphaPolicy::SeparateEmission,
        _ => InjectionAlphaPolicy::GenerateCoverage,
    }
}

#[inline]
fn to_out_px(module: &GlitchModuleInstance, v: f32, out_h: u32, ref_h: u32) -> f32 {
    match module.str_param("size_units", "reference_px") {
        "absolute_px" | "px" | "output_px" => v,
        "normalized" | "uv" => v * out_h.max(1) as f32,
        _ => scale_ref_px(v, out_h, ref_h),
    }
}

/// Hard half-open (`d < 0`) at `feather_px <= 0.001`, smoothstep across `feather_px` otherwise (§7.2).
#[inline]
fn inside_or_feathered(d: f32, feather_px: f32) -> f32 {
    if feather_px <= 0.001 {
        if d < 0.0 {
            1.0
        } else {
            0.0
        }
    } else {
        let t = (0.5 - d / feather_px).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// Piecewise-constant stepped edge jitter so bands have broken cybernetic rectangular notches (§7.2).
#[inline]
fn stepped_edge_jitter(t_pos: f32, seg_w: f32, max_jitter: f32, band_seed: u32, edge_tag: u32) -> f32 {
    if max_jitter <= 1e-4 {
        return 0.0;
    }
    let sw1 = seg_w.max(2.0);
    let idx1 = (t_pos / sw1).floor() as i32;
    let j1 = signed_f32(mix_hash(&[band_seed, edge_tag, idx1 as u32, 0x454A_3131]));

    let sw2 = (seg_w * 0.28).max(1.5);
    let idx2 = (t_pos / sw2).floor() as i32;
    let j2 = signed_f32(mix_hash(&[band_seed, edge_tag, idx2 as u32, 0x454A_3232]));

    // Occasional sharp rectangular step notch
    let notch_gate = unit_f32(mix_hash(&[band_seed, edge_tag, idx1 as u32, 0x4E4F_5443]));
    let notch = if notch_gate < 0.28 { 1.0 } else { 0.42 };
    (j1 * 0.72 + j2 * 0.28) * max_jitter * notch
}

/// Evaluate carrier waveform in `[-1, 1]` (§7.4).
#[inline]
fn eval_carrier_wave(
    waveform: Waveform,
    t_coord: f32,
    axis_len: f32,
    n_coord: f32,
    freq: f32,
    phase: f32,
    band_seed: u32,
) -> f32 {
    let u = ((freq * (t_coord / axis_len.max(1.0))) + phase).rem_euclid(1.0);
    match waveform {
        Waveform::Constant => 1.0,
        Waveform::Sine => (u * std::f32::consts::TAU).sin(),
        Waveform::Pulse => if u < 0.36 { 1.0 } else { -1.0 },
        Waveform::Square => if u < 0.50 { 1.0 } else { -1.0 },
        Waveform::Saw => 2.0 * u - 1.0,
        Waveform::Triangle => 1.0 - 4.0 * (u - 0.5).abs(),
        Waveform::Raster => {
            let line_i = n_coord.floor() as i32;
            let scan = if (line_i & 1) == 0 { 1.0 } else { -0.60 };
            let mod_s = (u * std::f32::consts::TAU).sin();
            (scan * 0.65 + mod_s * 0.35).clamp(-1.0, 1.0)
        }
        Waveform::BinaryNoise => {
            let cell_w = (axis_len / freq.max(1.0)).max(1.0);
            let cx = (t_coord / cell_w).floor() as i32;
            let cy = (n_coord / 2.0).floor() as i32;
            let h = hash32(mix_hash(&[band_seed, cx as u32, cy as u32, 0x4249_4E4E]));
            if (h & 1) == 0 {
                1.0
            } else {
                -1.0
            }
        }
    }
}

/// Evaluate hierarchical coarse + fine cutouts inside a band, returning hole fraction in `[0, 1]` (§7.3).
#[inline]
fn eval_band_holes(
    t_rel: f32,
    n_rel: f32,
    band_seed: u32,
    coarse_cov: f32,
    hole_w: f32,
    hole_h: f32,
    fine_drop: f32,
    fine_cell_x: f32,
    fine_cell_y: f32,
) -> f32 {
    let mut d_coarse = 0.0f32;
    if coarse_cov > 1e-4 {
        let hw = hole_w.max(1.0);
        let hh = hole_h.max(1.0);
        let ry = (n_rel / hh).floor() as i32;
        let row_off = unit_f32(mix_hash(&[band_seed, ry as u32, 0x484F_3031])) * hw;
        let row_scale = 0.55 + 0.90 * unit_f32(mix_hash(&[band_seed, ry as u32, 0x484F_3032]));
        let cw = (hw * row_scale).max(1.0);
        let rx = ((t_rel + row_off) / cw).floor() as i32;
        let h1 = unit_f32(mix_hash(&[band_seed, ry as u32, rx as u32, 0x484F_4C45]));
        if h1 < coarse_cov {
            d_coarse = 1.0;
        } else {
            // Secondary medium-scale rectangular cutout tier for cybernetic stepping
            let hw2 = (hw * 0.45).max(1.0);
            let hh2 = (hh * 0.65).max(1.0);
            let ry2 = (n_rel / hh2).floor() as i32;
            let off2 = unit_f32(mix_hash(&[band_seed, ry2 as u32, 0x484F_3033])) * hw2;
            let rx2 = ((t_rel + off2) / hw2).floor() as i32;
            let h2 = unit_f32(mix_hash(&[band_seed, ry2 as u32, rx2 as u32, 0x484F_4C32]));
            if h2 < coarse_cov * 0.30 {
                d_coarse = 1.0;
            }
        }
    }

    let mut d_fine = 0.0f32;
    if fine_drop > 1e-4 && d_coarse < 0.5 {
        let fx = (t_rel / fine_cell_x.max(1.0)).floor() as i32;
        let fy = (n_rel / fine_cell_y.max(1.0)).floor() as i32;
        let hf = unit_f32(mix_hash(&[band_seed, fx as u32, fy as u32, 0x4649_4E45]));
        if hf < fine_drop {
            d_fine = 1.0;
        }
    }

    (1.0 - (1.0 - d_coarse) * (1.0 - d_fine)).clamp(0.0, 1.0)
}

#[derive(Clone, Debug)]
struct PrimaryBand {
    id: u32,
    seed: u32,
    n_center: f32,
    half_thick: f32,
    t_center: f32,
    half_len: f32,
    energy: f32,
    pal_bias: f32,
    phase_off: f32,
    seg_w: f32,
}

#[derive(Clone, Debug)]
struct DetachedFragment {
    id: u32,
    seed: u32,
    n_center: f32,
    half_thick: f32,
    t_center: f32,
    half_len: f32,
    energy: f32,
    pal_t: f32,
    white_boost: f32,
}

#[derive(Clone, Debug)]
struct CrossLine {
    id: u32,
    t_pos: f32,
    half_width: f32,
    n_center: f32,
    half_len: f32,
    energy: f32,
    pal_t: f32,
}

#[inline]
fn composite_layer_sample(
    overlap: OverlapMode,
    acc_cov: &mut f32,
    acc_sig: &mut [f32; 3],
    m: f32,
    c: [f32; 3],
) {
    match overlap {
        OverlapMode::Over => {
            let inv_m = 1.0 - m;
            acc_sig[0] = acc_sig[0] * inv_m + c[0] * m;
            acc_sig[1] = acc_sig[1] * inv_m + c[1] * m;
            acc_sig[2] = acc_sig[2] * inv_m + c[2] * m;
            *acc_cov = *acc_cov * inv_m + m;
        }
        OverlapMode::Max => {
            acc_sig[0] = acc_sig[0].max(c[0] * m);
            acc_sig[1] = acc_sig[1].max(c[1] * m);
            acc_sig[2] = acc_sig[2].max(c[2] * m);
            *acc_cov = acc_cov.max(m);
        }
        OverlapMode::Add => {
            acc_sig[0] = (acc_sig[0] + c[0] * m).min(64.0);
            acc_sig[1] = (acc_sig[1] + c[1] * m).min(64.0);
            acc_sig[2] = (acc_sig[2] + c[2] * m).min(64.0);
            *acc_cov = (*acc_cov + m).clamp(0.0, 1.0);
        }
    }
}

/// Apply Synthetic Signal Injection (`G-006`, §7).
pub fn apply_signal_inject(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    fps: f64,
    ref_h: u32,
) {
    let w = frame.width;
    let h = frame.height;
    let n_px = (w as usize).saturating_mul(h as usize);
    if w == 0 || h == 0 || frame.rgba.len() < n_px {
        return;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let source_atten = module.param("source_attenuation", 0.0).clamp(0.0, 1.0);
    if amount <= 0.0 && source_atten <= 0.0 {
        return;
    }

    let orientation = Orientation::from_str(module.str_param("orientation", "horizontal"));
    let distribution = module.str_param("distribution", "clustered");
    let hole_policy = parse_hole_policy(module.str_param("hole_policy", "reveal_source"));
    let waveform = Waveform::from_str(module.str_param("waveform", "pulse"));
    let alpha_policy = parse_alpha_policy(module.str_param("alpha_policy", "generate_coverage"));
    let overlap_mode = OverlapMode::from_str(module.str_param("overlap_mode", "over"));
    let blend_mode = InjectBlend::from_str(module.str_param("blend", "replace"));
    let signal_source = module.str_param("signal_source", "procedural");

    let band_count = module.param("band_count", 2.0).round().clamp(0.0, 128.0) as u32;
    let detached_count = module
        .param("detached_count", 18.0)
        .round()
        .clamp(0.0, 4096.0) as u32;
    let vline_count = module.param("vline_count", 0.0).round().clamp(0.0, 512.0) as u32;

    let emission_gain = module.param("emission_gain", 2.5).clamp(0.0, 64.0);
    let center_y = module.param("center_y", 0.36).clamp(0.0, 1.0);
    let center_x = module.param("center_x", 0.50).clamp(0.0, 1.0);
    let center_jitter = module.param("center_jitter", 0.15).clamp(0.0, 1.0);

    // Optional FailureSequence coverage_target override (`mod.rs` §4.4)
    let cov_target_opt = module
        .params
        .get("coverage_target")
        .copied()
        .filter(|v| v.is_finite());

    let min_t_ref = module.param("min_thickness", 12.0).clamp(0.5, 1080.0);
    let max_t_ref = module.param("max_thickness", 64.0).clamp(min_t_ref, 1080.0);
    let mut min_thick_px = to_out_px(module, min_t_ref, h, ref_h).max(0.5);
    let mut max_thick_px = to_out_px(module, max_t_ref, h, ref_h).max(min_thick_px);

    let wf = w as f32;
    let hf = h as f32;
    let diag_len = wf.hypot(hf).max(1.0);
    let (axis_x, axis_y, norm_x, norm_y, axis_len, norm_len, orig_x, orig_y) = match orientation {
        Orientation::Horizontal => (1.0f32, 0.0f32, 0.0f32, 1.0f32, wf, hf, 0.0f32, 0.0f32),
        Orientation::Vertical => (0.0f32, 1.0f32, 1.0f32, 0.0f32, hf, wf, 0.0f32, 0.0f32),
        Orientation::Diagonal => {
            let deg = module.param("angle_deg", 0.0);
            let eff_deg = if deg.abs() < 0.01 { 30.0 } else { deg };
            let rad = eff_deg.to_radians();
            let (s, c) = rad.sin_cos();
            (c, s, -s, c, diag_len, diag_len, wf * 0.5, hf * 0.5)
        }
        Orientation::Radial => {
            let max_r = (diag_len * 0.55).max(1.0);
            (1.0f32, 0.0f32, 0.0f32, 1.0f32, max_r * std::f32::consts::TAU, max_r, wf * center_x, hf * center_y)
        }
    };

    if let Some(cov_t) = cov_target_opt {
        let ct = cov_t.clamp(0.0, 1.0);
        if ct <= 1e-4 {
            min_thick_px = 0.0;
            max_thick_px = 0.0;
        } else {
            let target_per_band = (ct * norm_len) / (band_count.max(1) as f32 * 0.72);
            min_thick_px = min_thick_px.max(target_per_band * 0.55).min(norm_len);
            max_thick_px = max_thick_px.max(target_per_band * 1.15).min(norm_len);
        }
    }

    let length_frac = module.param("length_frac", 1.0).clamp(0.01, 1.5);
    let edge_jitter_px = to_out_px(module, module.param("edge_jitter", 3.0).clamp(0.0, 128.0), h, ref_h);
    let feather_px = to_out_px(module, module.param("feather", 1.0).clamp(0.0, 64.0), h, ref_h);

    let detail_scale = module.param("detail_scale", 1.0).clamp(0.1, 8.0);
    let coarse_hole_cov = module.param("coarse_hole_coverage", 0.18).clamp(0.0, 1.0);
    let hole_w_px = to_out_px(module, module.param("hole_w", 40.0).clamp(1.0, 512.0) * detail_scale, h, ref_h).max(1.0);
    let hole_h_px = to_out_px(module, module.param("hole_h", 8.0).clamp(1.0, 512.0) * detail_scale, h, ref_h).max(1.0);
    let fine_dropout = module.param("fine_dropout", 0.12).clamp(0.0, 1.0);
    let fine_cell_ref = module.param("fine_cell_size", 3.0).clamp(0.5, 64.0);
    let fine_cell_x = to_out_px(module, fine_cell_ref * detail_scale, h, ref_h).max(1.0);
    let fine_cell_y = to_out_px(module, fine_cell_ref * (2.0 / 3.0) * detail_scale, h, ref_h).max(1.0);

    let det_min_len = to_out_px(module, module.param("detached_min_len", 8.0).clamp(1.0, 1024.0), h, ref_h).max(1.0);
    let det_max_len = to_out_px(module, module.param("detached_max_len", 60.0).clamp(1.0, 1024.0), h, ref_h).max(det_min_len);
    let det_min_thick = to_out_px(module, module.param("detached_min_thick", 1.0).clamp(0.5, 128.0), h, ref_h).max(0.5);
    let det_max_thick = to_out_px(module, module.param("detached_max_thick", 5.0).clamp(0.5, 128.0), h, ref_h).max(det_min_thick);
    let det_spread = module.param("detached_spread", 0.20).clamp(0.0, 1.0);

    let vline_width_px = to_out_px(module, module.param("vline_width", 1.5).clamp(0.25, 64.0), h, ref_h).max(0.5);
    let vline_length = module.param("vline_length", 0.60).clamp(0.0, 1.5);

    let carrier_freq = module.param("carrier_freq", 90.0).clamp(0.0, 1024.0);
    let carrier_phase = module.param("carrier_phase", 0.0);
    let carrier_contrast = module.param("carrier_contrast", 0.25).clamp(0.0, 1.0);
    let static_amount = module.param("static_amount", 0.25).clamp(0.0, 1.0);
    let white_core = module.param("white_core", 0.25).clamp(0.0, 1.0);
    let drift_px_s = module.param("drift_px_s", 0.0);
    let radial_twist = module.param("angle_deg", 0.0).to_radians();

    let time_s = clock_f as f64 / fps.max(1.0);
    let drift_px = to_out_px(module, drift_px_s, h, ref_h) * (time_s as f32);

    // Decode linear palette swatches (§2.2, §7.4)
    let palette_lin: Vec<[f32; 3]> = if module.palette_srgb.is_empty() {
        vec![
            parse_hex_srgb_linear("#1734A0"),
            parse_hex_srgb_linear("#24DDEB"),
            parse_hex_srgb_linear("#D6FFFF"),
        ]
    } else {
        module
            .palette_srgb
            .iter()
            .map(|hex| parse_hex_srgb_linear(hex))
            .collect()
    };

    // ---- 1. Generate deterministic primary bands (stable per-band IDs! §7.2) ----
    let mut bands = Vec::with_capacity(band_count as usize);
    let base_anchor = match orientation {
        Orientation::Diagonal => (center_y - 0.5) * norm_len,
        _ => center_y * norm_len,
    };

    for bi in 0..band_count {
        if max_thick_px <= 0.0 {
            break;
        }
        let bseed = mix_hash(&[mod_seed, epoch, bi, 0x4241_4E44]);
        let h_pos = mix_hash(&[bseed, 1]);
        let h_thick = mix_hash(&[bseed, 2]);
        let h_len = mix_hash(&[bseed, 3]);
        let h_tc = mix_hash(&[bseed, 4]);
        let h_energy = mix_hash(&[bseed, 5]);
        let h_pal = mix_hash(&[bseed, 6]);
        let h_phase = mix_hash(&[bseed, 7]);

        let mut n_center = match distribution {
            "fixed" => base_anchor + signed_f32(h_pos) * center_jitter * norm_len * 0.5,
            "even" => {
                let slot = ((bi as f32 + 0.5) / band_count.max(1) as f32) * norm_len;
                let base_slot = if orientation == Orientation::Diagonal {
                    slot - norm_len * 0.5
                } else {
                    slot
                };
                base_slot + signed_f32(h_pos) * center_jitter * (norm_len / band_count.max(1) as f32) * 0.5
            }
            "random" => {
                let r = unit_f32(h_pos) * norm_len;
                if orientation == Orientation::Diagonal {
                    r - norm_len * 0.5
                } else {
                    r
                }
            }
            // "clustered" (default): dominant band near center_y, secondary bands clustered nearby
            _ => {
                if bi == 0 {
                    base_anchor + signed_f32(h_pos) * center_jitter * norm_len * 0.65
                } else {
                    let spread = center_jitter.max(0.08) * norm_len * 1.45;
                    let s = signed_f32(h_pos);
                    let cluster_off = s.signum() * s.abs().powf(1.25) * spread;
                    base_anchor + cluster_off
                }
            }
        };

        if drift_px.abs() > 1e-4 {
            if orientation == Orientation::Diagonal {
                n_center = ((n_center + norm_len * 0.5 + drift_px).rem_euclid(norm_len)) - norm_len * 0.5;
            } else {
                n_center = (n_center + drift_px).rem_euclid(norm_len);
            }
        }

        let thick = min_thick_px + (max_thick_px - min_thick_px) * unit_f32(h_thick);
        let len = if length_frac >= 0.99 {
            axis_len * length_frac
        } else {
            axis_len * length_frac * (0.72 + 0.28 * unit_f32(h_len))
        };
        let t_center = if length_frac >= 0.99 {
            if orientation == Orientation::Diagonal {
                0.0
            } else {
                axis_len * 0.5
            }
        } else {
            let raw = unit_f32(h_tc) * axis_len;
            if orientation == Orientation::Diagonal {
                raw - axis_len * 0.5
            } else {
                raw
            }
        };

        let energy = if bi == 0 {
            0.88 + 0.12 * unit_f32(h_energy)
        } else {
            0.65 + 0.35 * unit_f32(h_energy)
        };
        let pal_bias = signed_f32(h_pal) * 0.14;
        let phase_off = unit_f32(h_phase);
        let seg_w = (hole_w_px * (0.65 + 0.70 * unit_f32(mix_hash(&[bseed, 8])))).max(2.0);

        bands.push(PrimaryBand {
            id: bi,
            seed: bseed,
            n_center,
            half_thick: (thick * 0.5).max(0.5),
            t_center,
            half_len: (len * 0.5).max(0.5),
            energy,
            pal_bias,
            phase_off,
            seg_w,
        });
    }

    // ---- 2. Generate detached child fragments coherently linked to parent bands (§7.3) ----
    let mut detached = Vec::with_capacity(detached_count as usize);
    for di in 0..detached_count {
        let dseed = mix_hash(&[mod_seed, epoch, di, 0x4445_5443]);
        let (parent_n, parent_ht) = if !bands.is_empty() {
            let p = &bands[(di as usize) % bands.len()];
            (p.n_center, p.half_thick)
        } else {
            let mut base = base_anchor;
            if drift_px.abs() > 1e-4 {
                base = (base + drift_px).rem_euclid(norm_len);
            }
            (base, to_out_px(module, 24.0, h, ref_h))
        };

        let sn = signed_f32(mix_hash(&[dseed, 1]));
        let dn = sn.signum() * (parent_ht * 0.75 + sn.abs().powf(1.35) * det_spread * norm_len);
        let n_center = parent_n + dn;
        let t_raw = unit_f32(mix_hash(&[dseed, 2])) * axis_len;
        let t_center = if orientation == Orientation::Diagonal {
            t_raw - axis_len * 0.5
        } else {
            t_raw
        };
        let dlen = det_min_len + (det_max_len - det_min_len) * unit_f32(mix_hash(&[dseed, 3]));
        let dthick = det_min_thick + (det_max_thick - det_min_thick) * unit_f32(mix_hash(&[dseed, 4]));
        let energy = 0.55 + 0.55 * unit_f32(mix_hash(&[dseed, 5]));
        let pal_t = unit_f32(mix_hash(&[dseed, 6]));
        let white_boost = if unit_f32(mix_hash(&[dseed, 7])) < 0.25 {
            0.35
        } else {
            0.0
        };

        detached.push(DetachedFragment {
            id: 1000 + di,
            seed: dseed,
            n_center,
            half_thick: (dthick * 0.5).max(0.35),
            t_center,
            half_len: (dlen * 0.5).max(0.5),
            energy,
            pal_t,
            white_boost,
        });
    }

    // ---- 3. Generate separate vertical / perpendicular line family (§7.3) ----
    let mut vlines = Vec::with_capacity(vline_count as usize);
    if vline_count > 0 && vline_length > 1e-4 {
        let n_clusters = 3u32;
        let mut c_pos = [0.5f32; 3];
        for ci in 0..n_clusters as usize {
            c_pos[ci] = unit_f32(mix_hash(&[mod_seed, epoch, ci as u32, 0x5643_4C53]));
        }
        for vi in 0..vline_count {
            let vseed = mix_hash(&[mod_seed, epoch, vi, 0x564C_494E]);
            let cl = c_pos[(vi as usize) % (n_clusters as usize)];
            let t_norm = (cl + signed_f32(mix_hash(&[vseed, 1])) * 0.22).clamp(0.01, 0.99);
            let t_pos = if orientation == Orientation::Diagonal {
                (t_norm - 0.5) * axis_len
            } else {
                t_norm * axis_len
            };
            let vlen = (vline_length * norm_len * (0.45 + 0.55 * unit_f32(mix_hash(&[vseed, 2])))).max(2.0);
            let n_norm = unit_f32(mix_hash(&[vseed, 3]));
            let n_center = if orientation == Orientation::Diagonal {
                (n_norm - 0.5) * norm_len
            } else {
                n_norm * norm_len
            };
            let vw = vline_width_px * (0.7 + 0.6 * unit_f32(mix_hash(&[vseed, 4])));
            let energy = 0.75 + 0.45 * unit_f32(mix_hash(&[vseed, 5]));
            let pal_t = 0.45 + 0.55 * unit_f32(mix_hash(&[vseed, 6]));

            vlines.push(CrossLine {
                id: 10_000 + vi,
                t_pos,
                half_width: (vw * 0.5).max(0.25),
                n_center,
                half_len: vlen * 0.5,
                energy,
                pal_t,
            });
        }
    }

    // ---- 4. Evaluate primary bands per pixel (parallel by scanline, bit-deterministic) ----
    let track_black_hole = hole_policy == HolePolicy::Black;
    let track_trans_hole = hole_policy == HolePolicy::Transparent;
    let track_void_hole = track_black_hole || track_trans_hole;
    let full_span = length_frac >= 0.999;

    let mut acc_cov_buf = vec![0.0f32; n_px];
    let mut acc_sig_buf = vec![[0.0f32; 3]; n_px];
    // Zero-initialized (`id + 1`, 0 = none) so Linux demand-paging skips untouched scanlines!
    let mut acc_rid_buf = vec![0u32; n_px];
    let mut hole_void_buf = vec![0.0f32; if track_void_hole { n_px } else { 0 }];

    let src_rgba = &frame.rgba;
    let w_usize = w as usize;

    if !bands.is_empty() && amount > 0.0 {
        let band_n_pad = edge_jitter_px + feather_px + 1.0;
        let hw = hole_w_px.max(1.0);
        let hh = hole_h_px.max(1.0);
        let hw2 = (hw * 0.45).max(1.0);
        let hh2 = (hh * 0.65).max(1.0);
        let inv_hw2 = 1.0 / hw2;
        let inv_fx = 1.0 / fine_cell_x.max(1.0);
        let inv_fy = 1.0 / fine_cell_y.max(1.0);

        let eval_row = |y_u: usize,
                        cov_row: &mut [f32],
                        sig_row: &mut [[f32; 3]],
                        rid_row: &mut [u32],
                        mut void_row: Option<&mut [f32]>| {
            let y = y_u as u32;
            let py = y as f32 + 0.5;
            let row_off = y_u * w_usize;

            // For Horizontal bands (most presets!), pre-filter bands intersecting this scanline ONCE,
            // hoist all y-invariant hole/static hashes out of the x loop, and skip untouched scanlines!
            if orientation == Orientation::Horizontal {
                #[derive(Clone, Copy)]
                struct HorizRowBand {
                    bi: usize,
                    n_rel: f32,
                    edge_tag: u32,
                    deep_interior: bool,
                    ry: u32,
                    row_off: f32,
                    inv_cw: f32,
                    ry2: u32,
                    off2: f32,
                    fy: u32,
                    row_n: f32,
                    last_rx: i32,
                    last_h1_hit: bool,
                    last_rx2: i32,
                    last_h2_hit: bool,
                    last_fx: i32,
                    last_fine_hit: bool,
                }
                let mut row_bands: [HorizRowBand; 64] = [HorizRowBand {
                    bi: 0,
                    n_rel: 0.0,
                    edge_tag: 0,
                    deep_interior: false,
                    ry: 0,
                    row_off: 0.0,
                    inv_cw: 1.0,
                    ry2: 0,
                    off2: 0.0,
                    fy: 0,
                    row_n: 0.0,
                    last_rx: i32::MIN,
                    last_h1_hit: false,
                    last_rx2: i32::MIN,
                    last_h2_hit: false,
                    last_fx: i32::MIN,
                    last_fine_hit: false,
                }; 64];
                let mut row_band_n = 0usize;
                let mut all_fit = true;
                for (bi, b) in bands.iter().enumerate() {
                    let n_rel = py - b.n_center;
                    if n_rel.abs() <= b.half_thick + band_n_pad {
                        if row_band_n < row_bands.len() {
                            let ry_i = (n_rel / hh).floor() as i32;
                            let ry = ry_i as u32;
                            let (roff, inv_cw, ry2, off2) = if coarse_hole_cov > 1e-4 {
                                let ro = unit_f32(mix_hash(&[b.seed, ry, 0x484F_3031])) * hw;
                                let rsc =
                                    0.55 + 0.90 * unit_f32(mix_hash(&[b.seed, ry, 0x484F_3032]));
                                let cw = (hw * rsc).max(1.0);
                                let ry2_u = ((n_rel / hh2).floor() as i32) as u32;
                                let o2 = unit_f32(mix_hash(&[b.seed, ry2_u, 0x484F_3033])) * hw2;
                                (ro, 1.0 / cw, ry2_u, o2)
                            } else {
                                (0.0, 1.0, 0, 0.0)
                            };
                            let fy = ((n_rel * inv_fy).floor() as i32) as u32;
                            let row_n = if static_amount > 1e-4 {
                                signed_f32(mix_hash(&[b.seed, y, 0x5354_5231]))
                            } else {
                                0.0
                            };
                            row_bands[row_band_n] = HorizRowBand {
                                bi,
                                n_rel,
                                edge_tag: if n_rel < 0.0 { 0x544F_5001 } else { 0x424F_5402 },
                                deep_interior: n_rel.abs() + edge_jitter_px + feather_px
                                    <= b.half_thick,
                                ry,
                                row_off: roff,
                                inv_cw,
                                ry2,
                                off2,
                                fy,
                                row_n,
                                last_rx: i32::MIN,
                                last_h1_hit: false,
                                last_rx2: i32::MIN,
                                last_h2_hit: false,
                                last_fx: i32::MIN,
                                last_fine_hit: false,
                            };
                            row_band_n += 1;
                        } else {
                            all_fit = false;
                            break;
                        }
                    }
                }
                if all_fit && row_band_n == 0 {
                    return;
                }
                if all_fit {
                    let active_bands = &mut row_bands[..row_band_n];
                    for x in 0..w {
                        let px = x as f32 + 0.5;
                        let t_coord = px;

                        let mut acc_cov = 0.0f32;
                        let mut acc_sig = [0.0f32; 3];
                        let mut acc_rid = INVALID_REGION_ID;
                        let mut h_void = 0.0f32;

                        for rb in active_bands.iter_mut() {
                            let b = &bands[rb.bi];
                            let t_rel = t_coord - b.t_center;
                            let m_t = if full_span {
                                1.0
                            } else {
                                if t_rel.abs() > b.half_len + feather_px + 1.0 {
                                    continue;
                                }
                                inside_or_feathered(t_rel.abs() - b.half_len, feather_px)
                            };
                            if m_t <= 1e-5 {
                                continue;
                            }

                            let m_n = if rb.deep_interior {
                                1.0
                            } else {
                                let ej = stepped_edge_jitter(
                                    t_coord,
                                    b.seg_w,
                                    edge_jitter_px,
                                    b.seed,
                                    rb.edge_tag,
                                );
                                inside_or_feathered(
                                    rb.n_rel.abs() - b.half_thick - ej,
                                    feather_px,
                                )
                            };
                            let m_band = m_t * m_n;
                            if m_band <= 1e-5 {
                                continue;
                            }

                            // Hoisted + horizontal run-cached hierarchical band hole test (100% bit-identical!)
                            let mut d_coarse = 0.0f32;
                            if coarse_hole_cov > 1e-4 {
                                let rx = ((t_rel + rb.row_off) * rb.inv_cw).floor() as i32;
                                if rx != rb.last_rx {
                                    rb.last_rx = rx;
                                    rb.last_h1_hit = unit_f32(mix_hash(&[
                                        b.seed,
                                        rb.ry,
                                        rx as u32,
                                        0x484F_4C45,
                                    ])) < coarse_hole_cov;
                                }
                                if rb.last_h1_hit {
                                    d_coarse = 1.0;
                                } else {
                                    let rx2 = ((t_rel + rb.off2) * inv_hw2).floor() as i32;
                                    if rx2 != rb.last_rx2 {
                                        rb.last_rx2 = rx2;
                                        rb.last_h2_hit = unit_f32(mix_hash(&[
                                            b.seed,
                                            rb.ry2,
                                            rx2 as u32,
                                            0x484F_4C32,
                                        ])) < coarse_hole_cov * 0.30;
                                    }
                                    if rb.last_h2_hit {
                                        d_coarse = 1.0;
                                    }
                                }
                            }
                            let mut d_fine = 0.0f32;
                            if fine_dropout > 1e-4 && d_coarse < 0.5 {
                                let fx = (t_rel * inv_fx).floor() as i32;
                                if fx != rb.last_fx {
                                    rb.last_fx = fx;
                                    rb.last_fine_hit = unit_f32(mix_hash(&[
                                        b.seed,
                                        fx as u32,
                                        rb.fy,
                                        0x4649_4E45,
                                    ])) < fine_dropout;
                                }
                                if rb.last_fine_hit {
                                    d_fine = 1.0;
                                }
                            }
                            let hole_frac = (1.0 - (1.0 - d_coarse) * (1.0 - d_fine)).clamp(0.0, 1.0);
                            let m_i = m_band * (1.0 - hole_frac);
                            let h_i = m_band * hole_frac;

                            if h_i > 1e-5 {
                                match hole_policy {
                                    HolePolicy::RevealLower => {}
                                    HolePolicy::RevealSource => {
                                        let keep = 1.0 - h_i;
                                        acc_cov *= keep;
                                        acc_sig[0] *= keep;
                                        acc_sig[1] *= keep;
                                        acc_sig[2] *= keep;
                                        h_void *= keep;
                                        if acc_cov < 0.05 {
                                            acc_rid = INVALID_REGION_ID;
                                        }
                                    }
                                    HolePolicy::Black | HolePolicy::Transparent => {
                                        let keep = 1.0 - h_i;
                                        acc_cov *= keep;
                                        acc_sig[0] *= keep;
                                        acc_sig[1] *= keep;
                                        acc_sig[2] *= keep;
                                        h_void = h_void * keep + h_i;
                                        acc_rid = b.id;
                                    }
                                }
                            }

                            if m_i > 1e-5 {
                                let wave = eval_carrier_wave(
                                    waveform,
                                    t_coord,
                                    axis_len,
                                    py,
                                    carrier_freq,
                                    carrier_phase + b.phase_off,
                                    b.seed,
                                );
                                let carrier = (0.65
                                    + 0.35 * wave * (0.25 + 0.75 * carrier_contrast))
                                    .clamp(0.0, 1.0);
                                let static_n = if static_amount > 1e-4 {
                                    let px_n = signed_f32(mix_hash(&[b.seed, x, y, 0x5354_5032]));
                                    (rb.row_n * 0.35 + px_n * 0.65) * static_amount * 0.38
                                } else {
                                    0.0
                                };
                                let pal_t = (carrier + static_n + b.pal_bias).clamp(0.0, 1.0);
                                let mut base = sample_palette_linear(&palette_lin, pal_t);

                                if signal_source == "source_derived" || signal_source == "mix" {
                                    let sp = src_rgba[row_off + x as usize];
                                    let sa = sp[3].clamp(0.0, 1.0);
                                    let s_lin = if sa > 1e-5 {
                                        [
                                            (sp[0] / sa).max(0.0),
                                            (sp[1] / sa).max(0.0),
                                            (sp[2] / sa).max(0.0),
                                        ]
                                    } else {
                                        [0.0; 3]
                                    };
                                    let lum = luma709(s_lin);
                                    let mod_s = [
                                        s_lin[0] * 0.75 + lum * base[0] * 0.5,
                                        s_lin[1] * 0.75 + lum * base[1] * 0.5,
                                        s_lin[2] * 0.75 + lum * base[2] * 0.5,
                                    ];
                                    if signal_source == "source_derived" {
                                        base = mod_s;
                                    } else {
                                        base = [
                                            base[0] * 0.5 + mod_s[0] * 0.5,
                                            base[1] * 0.5 + mod_s[1] * 0.5,
                                            base[2] * 0.5 + mod_s[2] * 0.5,
                                        ];
                                    }
                                }

                                let core_t = ((carrier - 0.68) / 0.32).clamp(0.0, 1.0).powf(1.5)
                                    * white_core;
                                let col = [
                                    base[0] + (1.0 - base[0]) * core_t,
                                    base[1] + (1.0 - base[1]) * core_t,
                                    base[2] + (1.0 - base[2]) * core_t,
                                ];
                                let gain_eff =
                                    (emission_gain * b.energy * (0.82 + 0.18 * carrier)).max(0.0);
                                let sig_i = [
                                    (col[0] * gain_eff).max(0.0),
                                    (col[1] * gain_eff).max(0.0),
                                    (col[2] * gain_eff).max(0.0),
                                ];

                                composite_layer_sample(
                                    overlap_mode,
                                    &mut acc_cov,
                                    &mut acc_sig,
                                    m_i,
                                    sig_i,
                                );
                                h_void *= 1.0 - m_i;
                                acc_rid = b.id;
                            }
                        }

                        if acc_cov > 0.0 || h_void > 0.0 {
                            cov_row[x as usize] = acc_cov;
                            sig_row[x as usize] = acc_sig;
                            rid_row[x as usize] = if acc_rid == INVALID_REGION_ID {
                                0
                            } else {
                                acc_rid.saturating_add(1)
                            };
                            if let Some(vr) = void_row.as_deref_mut() {
                                vr[x as usize] = h_void.clamp(0.0, 1.0);
                            }
                        }
                    }
                    return;
                }
            }

            for x in 0..w {
                let px = x as f32 + 0.5;
                let (t_coord, n_coord) = match orientation {
                    Orientation::Horizontal => (px, py),
                    Orientation::Vertical => (py, px),
                    Orientation::Diagonal => {
                        let dx = px - orig_x;
                        let dy = py - orig_y;
                        (dx * axis_x + dy * axis_y, dx * norm_x + dy * norm_y)
                    }
                    Orientation::Radial => {
                        let dx = px - orig_x;
                        let dy = py - orig_y;
                        let r = dx.hypot(dy);
                        let ang = if r < 1e-4 {
                            0.0
                        } else {
                            (dy.atan2(dx) + radial_twist).rem_euclid(std::f32::consts::TAU)
                        };
                        (ang * norm_len, r)
                    }
                };

                let mut acc_cov = 0.0f32;
                let mut acc_sig = [0.0f32; 3];
                let mut acc_rid = INVALID_REGION_ID;
                let mut h_void = 0.0f32;

                for b in &bands {
                    let n_rel = n_coord - b.n_center;
                    if n_rel.abs() > b.half_thick + band_n_pad {
                        continue;
                    }
                    let t_rel = if orientation == Orientation::Radial {
                        ((t_coord - b.t_center + axis_len * 0.5).rem_euclid(axis_len))
                            - axis_len * 0.5
                    } else {
                        t_coord - b.t_center
                    };
                    let m_t = if full_span {
                        1.0
                    } else {
                        if t_rel.abs() > b.half_len + feather_px + 1.0 {
                            continue;
                        }
                        inside_or_feathered(t_rel.abs() - b.half_len, feather_px)
                    };
                    if m_t <= 1e-5 {
                        continue;
                    }

                    let edge_tag = if n_rel < 0.0 { 0x544F_5001 } else { 0x424F_5402 };
                    let ej =
                        stepped_edge_jitter(t_coord, b.seg_w, edge_jitter_px, b.seed, edge_tag);
                    let m_n = inside_or_feathered(n_rel.abs() - b.half_thick - ej, feather_px);
                    let m_band = m_t * m_n;
                    if m_band <= 1e-5 {
                        continue;
                    }

                    let hole_frac = eval_band_holes(
                        t_rel,
                        n_rel,
                        b.seed,
                        coarse_hole_cov,
                        hole_w_px,
                        hole_h_px,
                        fine_dropout,
                        fine_cell_x,
                        fine_cell_y,
                    );
                    let m_i = m_band * (1.0 - hole_frac);
                    let h_i = m_band * hole_frac;

                    if h_i > 1e-5 {
                        match hole_policy {
                            HolePolicy::RevealLower => {}
                            HolePolicy::RevealSource => {
                                let keep = 1.0 - h_i;
                                acc_cov *= keep;
                                acc_sig[0] *= keep;
                                acc_sig[1] *= keep;
                                acc_sig[2] *= keep;
                                h_void *= keep;
                                if acc_cov < 0.05 {
                                    acc_rid = INVALID_REGION_ID;
                                }
                            }
                            HolePolicy::Black | HolePolicy::Transparent => {
                                let keep = 1.0 - h_i;
                                acc_cov *= keep;
                                acc_sig[0] *= keep;
                                acc_sig[1] *= keep;
                                acc_sig[2] *= keep;
                                h_void = h_void * keep + h_i;
                                acc_rid = b.id;
                            }
                        }
                    }

                    if m_i > 1e-5 {
                        let wave = eval_carrier_wave(
                            waveform,
                            t_coord,
                            axis_len,
                            n_coord,
                            carrier_freq,
                            carrier_phase + b.phase_off,
                            b.seed,
                        );
                        let carrier = (0.65 + 0.35 * wave * (0.25 + 0.75 * carrier_contrast))
                            .clamp(0.0, 1.0);

                        let static_n = if static_amount > 1e-4 {
                            let line_idx = if orientation == Orientation::Vertical {
                                x
                            } else {
                                y
                            };
                            let row_n = signed_f32(mix_hash(&[b.seed, line_idx, 0x5354_5231]));
                            let px_n = signed_f32(mix_hash(&[b.seed, x, y, 0x5354_5032]));
                            (row_n * 0.35 + px_n * 0.65) * static_amount * 0.38
                        } else {
                            0.0
                        };

                        let pal_t = (carrier + static_n + b.pal_bias).clamp(0.0, 1.0);
                        let mut base = sample_palette_linear(&palette_lin, pal_t);

                        if signal_source == "source_derived" || signal_source == "mix" {
                            let sp = src_rgba[row_off + x as usize];
                            let sa = sp[3].clamp(0.0, 1.0);
                            let s_lin = if sa > 1e-5 {
                                [
                                    (sp[0] / sa).max(0.0),
                                    (sp[1] / sa).max(0.0),
                                    (sp[2] / sa).max(0.0),
                                ]
                            } else {
                                [0.0; 3]
                            };
                            let lum = luma709(s_lin);
                            let mod_s = [
                                s_lin[0] * 0.75 + lum * base[0] * 0.5,
                                s_lin[1] * 0.75 + lum * base[1] * 0.5,
                                s_lin[2] * 0.75 + lum * base[2] * 0.5,
                            ];
                            if signal_source == "source_derived" {
                                base = mod_s;
                            } else {
                                base = [
                                    base[0] * 0.5 + mod_s[0] * 0.5,
                                    base[1] * 0.5 + mod_s[1] * 0.5,
                                    base[2] * 0.5 + mod_s[2] * 0.5,
                                ];
                            }
                        }

                        let core_t =
                            ((carrier - 0.68) / 0.32).clamp(0.0, 1.0).powf(1.5) * white_core;
                        let col = [
                            base[0] + (1.0 - base[0]) * core_t,
                            base[1] + (1.0 - base[1]) * core_t,
                            base[2] + (1.0 - base[2]) * core_t,
                        ];
                        let gain_eff =
                            (emission_gain * b.energy * (0.82 + 0.18 * carrier)).max(0.0);
                        let sig_i = [
                            (col[0] * gain_eff).max(0.0),
                            (col[1] * gain_eff).max(0.0),
                            (col[2] * gain_eff).max(0.0),
                        ];

                        composite_layer_sample(
                            overlap_mode,
                            &mut acc_cov,
                            &mut acc_sig,
                            m_i,
                            sig_i,
                        );
                        h_void *= 1.0 - m_i;
                        acc_rid = b.id;
                    }
                }

                if acc_cov > 0.0 || h_void > 0.0 {
                    cov_row[x as usize] = acc_cov;
                    sig_row[x as usize] = acc_sig;
                    rid_row[x as usize] = if acc_rid == INVALID_REGION_ID {
                        0
                    } else {
                        acc_rid.saturating_add(1)
                    };
                    if let Some(vr) = void_row.as_deref_mut() {
                        vr[x as usize] = h_void.clamp(0.0, 1.0);
                    }
                }
            }
        };

        if track_void_hole {
            acc_cov_buf
                .par_chunks_mut(w_usize)
                .zip(acc_sig_buf.par_chunks_mut(w_usize))
                .zip(acc_rid_buf.par_chunks_mut(w_usize))
                .zip(hole_void_buf.par_chunks_mut(w_usize))
                .enumerate()
                .for_each(|(y_u, (((cov_row, sig_row), rid_row), void_row))| {
                    eval_row(y_u, cov_row, sig_row, rid_row, Some(void_row));
                });
        } else {
            acc_cov_buf
                .par_chunks_mut(w_usize)
                .zip(acc_sig_buf.par_chunks_mut(w_usize))
                .zip(acc_rid_buf.par_chunks_mut(w_usize))
                .enumerate()
                .for_each(|(y_u, ((cov_row, sig_row), rid_row))| {
                    eval_row(y_u, cov_row, sig_row, rid_row, None);
                });
        }
    }

    // ---- 5. Rasterize detached child fragments in tight bounding boxes (deterministic z-order!) ----
    if amount > 0.0 && !detached.is_empty() {
        let pad = feather_px.ceil() + 1.0;
        for frag in &detached {
            let base = sample_palette_linear(&palette_lin, frag.pal_t);
            let core_t = if white_core > 1e-4 {
                (white_core * 0.5 + frag.white_boost * white_core.min(1.0)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let col = [
                base[0] + (1.0 - base[0]) * core_t,
                base[1] + (1.0 - base[1]) * core_t,
                base[2] + (1.0 - base[2]) * core_t,
            ];
            let sig_f = [
                (col[0] * emission_gain * frag.energy).max(0.0),
                (col[1] * emission_gain * frag.energy).max(0.0),
                (col[2] * emission_gain * frag.energy).max(0.0),
            ];

            let (x0, x1, y0, y1) = match orientation {
                Orientation::Horizontal => {
                    let fx0 = frag.t_center - frag.half_len - pad;
                    let fx1 = frag.t_center + frag.half_len + pad;
                    let fy0 = frag.n_center - frag.half_thick - pad;
                    let fy1 = frag.n_center + frag.half_thick + pad;
                    if fx1 < 0.0 || fx0 >= wf || fy1 < 0.0 || fy0 >= hf {
                        continue;
                    }
                    (
                        (fx0.floor() as i32).clamp(0, w as i32 - 1) as u32,
                        (fx1.ceil() as i32).clamp(0, w as i32 - 1) as u32,
                        (fy0.floor() as i32).clamp(0, h as i32 - 1) as u32,
                        (fy1.ceil() as i32).clamp(0, h as i32 - 1) as u32,
                    )
                }
                Orientation::Vertical => {
                    let fx0 = frag.n_center - frag.half_thick - pad;
                    let fx1 = frag.n_center + frag.half_thick + pad;
                    let fy0 = frag.t_center - frag.half_len - pad;
                    let fy1 = frag.t_center + frag.half_len + pad;
                    if fx1 < 0.0 || fx0 >= wf || fy1 < 0.0 || fy0 >= hf {
                        continue;
                    }
                    (
                        (fx0.floor() as i32).clamp(0, w as i32 - 1) as u32,
                        (fx1.ceil() as i32).clamp(0, w as i32 - 1) as u32,
                        (fy0.floor() as i32).clamp(0, h as i32 - 1) as u32,
                        (fy1.ceil() as i32).clamp(0, h as i32 - 1) as u32,
                    )
                }
                Orientation::Diagonal => {
                    let cx = orig_x + frag.t_center * axis_x + frag.n_center * norm_x;
                    let cy = orig_y + frag.t_center * axis_y + frag.n_center * norm_y;
                    let ex = frag.half_len * axis_x.abs() + frag.half_thick * norm_x.abs() + pad;
                    let ey = frag.half_len * axis_y.abs() + frag.half_thick * norm_y.abs() + pad;
                    if cx + ex < 0.0 || cx - ex >= wf || cy + ey < 0.0 || cy - ey >= hf {
                        continue;
                    }
                    (
                        ((cx - ex).floor() as i32).clamp(0, w as i32 - 1) as u32,
                        ((cx + ex).ceil() as i32).clamp(0, w as i32 - 1) as u32,
                        ((cy - ey).floor() as i32).clamp(0, h as i32 - 1) as u32,
                        ((cy + ey).ceil() as i32).clamp(0, h as i32 - 1) as u32,
                    )
                }
                Orientation::Radial => {
                    let ang_c = frag.t_center / norm_len.max(1.0) - radial_twist;
                    let r_c = frag.n_center.clamp(0.0, norm_len);
                    let cx = orig_x + r_c * ang_c.cos();
                    let cy = orig_y + r_c * ang_c.sin();
                    let ext = (frag.half_len + frag.half_thick + pad).min(diag_len * 0.5);
                    if cx + ext < 0.0 || cx - ext >= wf || cy + ext < 0.0 || cy - ext >= hf {
                        continue;
                    }
                    (
                        ((cx - ext).floor() as i32).clamp(0, w as i32 - 1) as u32,
                        ((cx + ext).ceil() as i32).clamp(0, w as i32 - 1) as u32,
                        ((cy - ext).floor() as i32).clamp(0, h as i32 - 1) as u32,
                        ((cy + ext).ceil() as i32).clamp(0, h as i32 - 1) as u32,
                    )
                }
            };

            let frag_feather = feather_px.min(0.75);
            for y in y0..=y1 {
                let row = (y * w) as usize;
                let py = y as f32 + 0.5;
                for x in x0..=x1 {
                    let px = x as f32 + 0.5;
                    let (t_c, n_c) = match orientation {
                        Orientation::Horizontal => (px, py),
                        Orientation::Vertical => (py, px),
                        Orientation::Diagonal => {
                            let dx = px - orig_x;
                            let dy = py - orig_y;
                            (dx * axis_x + dy * axis_y, dx * norm_x + dy * norm_y)
                        }
                        Orientation::Radial => {
                            let dx = px - orig_x;
                            let dy = py - orig_y;
                            let r = dx.hypot(dy);
                            let ang = if r < 1e-4 {
                                0.0
                            } else {
                                (dy.atan2(dx) + radial_twist).rem_euclid(std::f32::consts::TAU)
                            };
                            (ang * norm_len, r)
                        }
                    };
                    let t_diff = if orientation == Orientation::Radial {
                        ((t_c - frag.t_center + axis_len * 0.5).rem_euclid(axis_len)) - axis_len * 0.5
                    } else {
                        t_c - frag.t_center
                    };
                    let dt = t_diff.abs() - frag.half_len;
                    let dn = (n_c - frag.n_center).abs() - frag.half_thick;
                    let m = inside_or_feathered(dt, frag_feather) * inside_or_feathered(dn, frag_feather);
                    if m <= 1e-5 {
                        continue;
                    }
                    let idx = row + x as usize;
                    let micro = 0.85 + 0.15 * unit_f32(mix_hash(&[frag.seed, x, y, 9]));
                    let sig_m = [sig_f[0] * micro, sig_f[1] * micro, sig_f[2] * micro];
                    composite_layer_sample(
                        overlap_mode,
                        &mut acc_cov_buf[idx],
                        &mut acc_sig_buf[idx],
                        m,
                        sig_m,
                    );
                    if track_void_hole {
                        hole_void_buf[idx] *= 1.0 - m;
                    }
                    acc_rid_buf[idx] = frag.id.saturating_add(1);
                }
            }
        }
    }

    // ---- 6. Rasterize separate vertical / perpendicular line family with crisp bright cores (§7.3) ----
    if amount > 0.0 && !vlines.is_empty() {
        let aa_px = 0.65f32;
        for vl in &vlines {
            let base = sample_palette_linear(&palette_lin, vl.pal_t);
            let core_w = (white_core * 0.65 + 0.35).clamp(0.0, 1.0);
            let col = [
                base[0] + (1.0 - base[0]) * core_w,
                base[1] + (1.0 - base[1]) * core_w,
                base[2] + (1.0 - base[2]) * core_w,
            ];
            let sig_l = [
                (col[0] * emission_gain * vl.energy).max(0.0),
                (col[1] * emission_gain * vl.energy).max(0.0),
                (col[2] * emission_gain * vl.energy).max(0.0),
            ];

            let (x0, x1, y0, y1) = match orientation {
                Orientation::Horizontal => {
                    let fx0 = vl.t_pos - vl.half_width - 1.0;
                    let fx1 = vl.t_pos + vl.half_width + 1.0;
                    let fy0 = vl.n_center - vl.half_len - 1.0;
                    let fy1 = vl.n_center + vl.half_len + 1.0;
                    if fx1 < 0.0 || fx0 >= wf || fy1 < 0.0 || fy0 >= hf {
                        continue;
                    }
                    (
                        (fx0.floor() as i32).clamp(0, w as i32 - 1) as u32,
                        (fx1.ceil() as i32).clamp(0, w as i32 - 1) as u32,
                        (fy0.floor() as i32).clamp(0, h as i32 - 1) as u32,
                        (fy1.ceil() as i32).clamp(0, h as i32 - 1) as u32,
                    )
                }
                Orientation::Vertical => {
                    let fx0 = vl.n_center - vl.half_len - 1.0;
                    let fx1 = vl.n_center + vl.half_len + 1.0;
                    let fy0 = vl.t_pos - vl.half_width - 1.0;
                    let fy1 = vl.t_pos + vl.half_width + 1.0;
                    if fx1 < 0.0 || fx0 >= wf || fy1 < 0.0 || fy0 >= hf {
                        continue;
                    }
                    (
                        (fx0.floor() as i32).clamp(0, w as i32 - 1) as u32,
                        (fx1.ceil() as i32).clamp(0, w as i32 - 1) as u32,
                        (fy0.floor() as i32).clamp(0, h as i32 - 1) as u32,
                        (fy1.ceil() as i32).clamp(0, h as i32 - 1) as u32,
                    )
                }
                Orientation::Diagonal => {
                    let cx = orig_x + vl.t_pos * axis_x + vl.n_center * norm_x;
                    let cy = orig_y + vl.t_pos * axis_y + vl.n_center * norm_y;
                    let ex = vl.half_width * axis_x.abs() + vl.half_len * norm_x.abs() + 2.0;
                    let ey = vl.half_width * axis_y.abs() + vl.half_len * norm_y.abs() + 2.0;
                    if cx + ex < 0.0 || cx - ex >= wf || cy + ey < 0.0 || cy - ey >= hf {
                        continue;
                    }
                    (
                        ((cx - ex).floor() as i32).clamp(0, w as i32 - 1) as u32,
                        ((cx + ex).ceil() as i32).clamp(0, w as i32 - 1) as u32,
                        ((cy - ey).floor() as i32).clamp(0, h as i32 - 1) as u32,
                        ((cy + ey).ceil() as i32).clamp(0, h as i32 - 1) as u32,
                    )
                }
                Orientation::Radial => {
                    // Radial spoke perpendicular to concentric bands
                    (0, w - 1, 0, h - 1)
                }
            };

            let spoke_ang = vl.t_pos / norm_len.max(1.0) - radial_twist;
            let spoke_dx = spoke_ang.cos();
            let spoke_dy = spoke_ang.sin();

            for y in y0..=y1 {
                let row = (y * w) as usize;
                let py = y as f32 + 0.5;
                for x in x0..=x1 {
                    let px = x as f32 + 0.5;
                    let (d_w, d_l) = match orientation {
                        Orientation::Horizontal => (
                            (px - vl.t_pos).abs() - vl.half_width,
                            (py - vl.n_center).abs() - vl.half_len,
                        ),
                        Orientation::Vertical => (
                            (py - vl.t_pos).abs() - vl.half_width,
                            (px - vl.n_center).abs() - vl.half_len,
                        ),
                        Orientation::Diagonal => {
                            let dx = px - orig_x;
                            let dy = py - orig_y;
                            let t_c = dx * axis_x + dy * axis_y;
                            let n_c = dx * norm_x + dy * norm_y;
                            (
                                (t_c - vl.t_pos).abs() - vl.half_width,
                                (n_c - vl.n_center).abs() - vl.half_len,
                            )
                        }
                        Orientation::Radial => {
                            let dx = px - orig_x;
                            let dy = py - orig_y;
                            let along = dx * spoke_dx + dy * spoke_dy;
                            let perp = (-dx * spoke_dy + dy * spoke_dx).abs();
                            (
                                perp - vl.half_width,
                                (along - vl.n_center).abs() - vl.half_len,
                            )
                        }
                    };
                    let m = inside_or_feathered(d_w, aa_px) * inside_or_feathered(d_l, aa_px);
                    if m <= 1e-5 {
                        continue;
                    }
                    let idx = row + x as usize;
                    composite_layer_sample(
                        overlap_mode,
                        &mut acc_cov_buf[idx],
                        &mut acc_sig_buf[idx],
                        m,
                        sig_l,
                    );
                    if track_void_hole {
                        hole_void_buf[idx] *= 1.0 - m;
                    }
                    acc_rid_buf[idx] = vl.id.saturating_add(1);
                }
            }
        }
    }

    // ---- 7. Premultiplied linear HDR compositing without emission double-counting (`GLT-021`, `GLT-022`) ----
    let src_keep = 1.0 - source_atten;
    let hole_slice = hole_void_buf.as_slice();
    frame
        .rgba
        .par_chunks_mut(w_usize)
        .zip(frame.emission.par_chunks_mut(w_usize))
        .zip(frame.signal.par_chunks_mut(w_usize))
        .zip(frame.damage_mask.par_chunks_mut(w_usize))
        .zip(frame.region_ids.par_chunks_mut(w_usize))
        .enumerate()
        .for_each(|(y_u, ((((rgba_row, em_row), sig_row), dmg_row), rid_row))| {
            let row_off = y_u * w_usize;
            for xi in 0..w_usize {
                let i = row_off + xi;
                let raw_cov = (acc_cov_buf[i] * amount).clamp(0.0, 1.0);
                let h_void_v = if track_void_hole { (hole_slice[i] * amount).clamp(0.0, 1.0) } else { 0.0 };
                let h_blk = if track_black_hole { h_void_v } else { 0.0 };
                let h_trn = if track_trans_hole { h_void_v } else { 0.0 };

                // Fast path for untouched pixels (zero signal, zero hole, zero attenuation)
                if raw_cov <= 1e-6 && h_void_v <= 1e-5 && source_atten <= 1e-6 {
                    sig_row[xi] = [0.0; 3];
                    continue;
                }

                let src = rgba_row[xi];
                let prev_em = em_row[xi];

                // Independent source attenuation (preserves source alpha!)
                let mut base_rgba = [
                    src[0] * src_keep,
                    src[1] * src_keep,
                    src[2] * src_keep,
                    src[3].clamp(0.0, 1.0),
                ];
                let mut base_em = prev_em;

                let premul_sig = [
                    (acc_sig_buf[i][0] * amount).max(0.0),
                    (acc_sig_buf[i][1] * amount).max(0.0),
                    (acc_sig_buf[i][2] * amount).max(0.0),
                ];

                if h_blk > 1e-5 {
                    let k = 1.0 - h_blk;
                    base_rgba = [
                        base_rgba[0] * k,
                        base_rgba[1] * k,
                        base_rgba[2] * k,
                        base_rgba[3] * k + h_blk,
                    ];
                    base_em = [base_em[0] * k, base_em[1] * k, base_em[2] * k];
                }
                if h_trn > 1e-5 {
                    let k = 1.0 - h_trn;
                    base_rgba = [
                        base_rgba[0] * k,
                        base_rgba[1] * k,
                        base_rgba[2] * k,
                        base_rgba[3] * k,
                    ];
                    base_em = [base_em[0] * k, base_em[1] * k, base_em[2] * k];
                }

                // Resolve alpha policy coverage & scaled premultiplied signal
                let (m, eff_sig) = match alpha_policy {
                    InjectionAlphaPolicy::RespectSourceAlpha => {
                        let sa = base_rgba[3];
                        (
                            raw_cov * sa,
                            [premul_sig[0] * sa, premul_sig[1] * sa, premul_sig[2] * sa],
                        )
                    }
                    InjectionAlphaPolicy::GenerateCoverage | InjectionAlphaPolicy::SeparateEmission => {
                        (raw_cov, premul_sig)
                    }
                };

                // Populate diagnostic signal, damage_mask, and region_ids ports
                sig_row[xi] = eff_sig;
                let dmg = m.max(h_blk).max(h_trn);
                if dmg > 1e-5 {
                    dmg_row[xi] = dmg_row[xi].max(dmg).clamp(0.0, 1.0);
                }
                if acc_rid_buf[i] != 0 && (m > 0.05 || h_blk > 0.05 || h_trn > 0.05) {
                    rid_row[xi] = acc_rid_buf[i] - 1;
                }

                if m <= 1e-6 {
                    rgba_row[xi] = base_rgba;
                    em_row[xi] = base_em;
                    continue;
                }

                // Split SDR base (`<= 1.0`) and HDR excess (`> 1.0`) so `rgba + emission == exact HDR` (ZERO double count!)
                if alpha_policy == InjectionAlphaPolicy::SeparateEmission || blend_mode == InjectBlend::AddEmission {
                    rgba_row[xi] = base_rgba;
                    em_row[xi] = [
                        (base_em[0] + eff_sig[0]).min(64.0),
                        (base_em[1] + eff_sig[1]).min(64.0),
                        (base_em[2] + eff_sig[2]).min(64.0),
                    ];
                } else {
                    match blend_mode {
                        InjectBlend::Replace | InjectBlend::Over => {
                            let inv_m = 1.0 - m;
                            let mut out_rgba = [0.0f32; 4];
                            let mut out_em = [0.0f32; 3];
                            for ch in 0..3 {
                                let sdr_sig = eff_sig[ch].min(m);
                                let hdr_sig = (eff_sig[ch] - sdr_sig).max(0.0);
                                out_rgba[ch] = base_rgba[ch] * inv_m + sdr_sig;
                                out_em[ch] = (base_em[ch] * inv_m + hdr_sig).min(64.0);
                            }
                            out_rgba[3] = match alpha_policy {
                                InjectionAlphaPolicy::GenerateCoverage => (base_rgba[3] * inv_m + m).clamp(0.0, 1.0),
                                InjectionAlphaPolicy::RespectSourceAlpha => base_rgba[3],
                                InjectionAlphaPolicy::SeparateEmission => base_rgba[3],
                            };
                            rgba_row[xi] = out_rgba;
                            em_row[xi] = out_em;
                        }
                        InjectBlend::Screen => {
                            let mut out_rgba = [0.0f32; 4];
                            let mut out_em = [0.0f32; 3];
                            for ch in 0..3 {
                                let s0 = base_rgba[ch].clamp(0.0, 1.0);
                                let g0 = eff_sig[ch].clamp(0.0, 1.0);
                                let scr = s0 + g0 - s0 * g0;
                                let s_ex = (base_rgba[ch] - 1.0).max(0.0);
                                let g_ex = (eff_sig[ch] - 1.0).max(0.0);
                                out_rgba[ch] = scr;
                                out_em[ch] = (base_em[ch] + s_ex + g_ex).min(64.0);
                            }
                            out_rgba[3] = match alpha_policy {
                                InjectionAlphaPolicy::GenerateCoverage => (base_rgba[3] + m - base_rgba[3] * m).clamp(0.0, 1.0),
                                _ => base_rgba[3],
                            };
                            rgba_row[xi] = out_rgba;
                            em_row[xi] = out_em;
                        }
                        InjectBlend::Subtract => {
                            rgba_row[xi] = [
                                (base_rgba[0] - eff_sig[0]).max(0.0),
                                (base_rgba[1] - eff_sig[1]).max(0.0),
                                (base_rgba[2] - eff_sig[2]).max(0.0),
                                base_rgba[3],
                            ];
                            em_row[xi] = [
                                (base_em[0] - eff_sig[0]).max(0.0),
                                (base_em[1] - eff_sig[1]).max(0.0),
                                (base_em[2] - eff_sig[2]).max(0.0),
                            ];
                        }
                        InjectBlend::AddEmission => unreachable!(),
                    }
                }
            }
        });
}
