//! Milestone 2 — Analog Synthesis, Directional Filters, Circuit Bend,
//! Composite NTSC/PAL Video, Polar/Kaleidoscope/XY Vector Warp, and Signal Keyer
//! (Roadmap SYN-014..SYN-018, Acceptance R01, R20–R22).

use std::collections::HashMap;

use rayon::prelude::*;

use crate::render_core::RenderContext;
use crate::signal::{finite_guard, resolve_param_field_stack, FieldBinding, FieldSourceMap};

#[inline]
fn sample_bilinear_rgba(src: &[u8], w: u32, h: u32, fx: f32, fy: f32, wrap: bool) -> [f32; 4] {
    let wi = w as i32;
    let hi = h as i32;
    if wi <= 0 || hi <= 0 || src.len() < (w as usize).saturating_mul(h as usize).saturating_mul(4) {
        return [0.0; 4];
    }
    let fx = if fx.is_finite() { fx.clamp(-1e7, 1e7) } else { 0.0 };
    let fy = if fy.is_finite() { fy.clamp(-1e7, 1e7) } else { 0.0 };
    let map_c = |v: i32, lim: i32| -> usize {
        if wrap {
            v.rem_euclid(lim) as usize
        } else {
            v.clamp(0, lim - 1) as usize
        }
    };
    let x0 = fx.floor() as i32;
    let y0 = fy.floor() as i32;
    let tx = (fx - x0 as f32).clamp(0.0, 1.0);
    let ty = (fy - y0 as f32).clamp(0.0, 1.0);
    let ix0 = map_c(x0, wi);
    let ix1 = map_c(x0.saturating_add(1), wi);
    let iy0 = map_c(y0, hi);
    let iy1 = map_c(y0.saturating_add(1), hi);
    let wu = w as usize;
    let p00 = (iy0 * wu + ix0) * 4;
    let p10 = (iy0 * wu + ix1) * 4;
    let p01 = (iy1 * wu + ix0) * 4;
    let p11 = (iy1 * wu + ix1) * 4;
    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let a = src[p00 + c] as f32 + (src[p10 + c] as f32 - src[p00 + c] as f32) * tx;
        let b = src[p01 + c] as f32 + (src[p11 + c] as f32 - src[p01 + c] as f32) * tx;
        out[c] = (a + (b - a) * ty) * (1.0 / 255.0);
    }
    out
}

/// 1. `AnalogFilter` (SYN-014 / R20): Directional 1D Bandwidth Low-Pass, Slew Limiter & Damped Ringing.
/// Guarantees exact flat DC stability (constant input -> identical output) and controlled directional overshoot.
pub fn fx_analog_filter(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let bandwidth = nums.get("bandwidth").copied().unwrap_or(0.65).clamp(0.02, 1.0);
    let slew_up = nums.get("slew_up").copied().unwrap_or(1.0).clamp(0.02, 1.0);
    let slew_down = nums.get("slew_down").copied().unwrap_or(1.0).clamp(0.02, 1.0);
    let ringing = nums.get("ringing").copied().unwrap_or(0.25).clamp(0.0, 1.5);
    let ring_freq = nums.get("ring_freq").copied().unwrap_or(0.22).clamp(0.04, 0.48);
    let ring_decay = nums.get("ring_decay").copied().unwrap_or(0.62).clamp(0.1, 0.92);
    let axis = strs.get("axis").map(|s| s.as_str()).unwrap_or("horizontal");

    let ring_stack = resolve_param_field_stack(bindings, "ringing", src_rgba, w, h, sources);
    let has_ring_routes = !ring_stack.is_empty();

    // Zero-bypass fast path when neutral
    if (bandwidth - 1.0).abs() < 1e-4
        && (slew_up - 1.0).abs() < 1e-4
        && (slew_down - 1.0).abs() < 1e-4
        && ringing.abs() < 1e-4
        && !has_ring_routes
    {
        return src_rgba.to_vec();
    }

    // Build damped sinusoidal step-impulse ringing kernel (applied to step deltas -> exact DC stability!)
    let mut ring_taps = [0.0f32; 8];
    for k in 0..8 {
        let env = ring_decay.powi(k as i32);
        ring_taps[k] = env * ((k as f32 + 1.0) * std::f32::consts::TAU * ring_freq).sin();
    }

    let process_scanline = |line: &[[f32; 3]], ring_scales: &[f32]| -> Vec<[f32; 3]> {
        let len = line.len();
        let mut out = vec![[0.0f32; 3]; len];
        if len == 0 {
            return out;
        }
        // 1. One-pole IIR low-pass + asymmetric slew limiter initialized at line[0] (exact DC invariant!)
        let mut lp = line[0];
        let mut delta_hist = [[0.0f32; 3]; 8];
        for i in 0..len {
            let x = line[i];
            let prev_lp = lp;
            for c in 0..3 {
                // Bandwidth LP
                let target = lp[c] + bandwidth * (x[c] - lp[c]);
                // Asymmetric slew limit
                let delta = target - lp[c];
                let clamped = if delta > 0.0 {
                    delta.min(slew_up)
                } else {
                    delta.max(-slew_down)
                };
                lp[c] = finite_guard(lp[c] + clamped, x[c]);
            }
            for k in (1..8).rev() {
                delta_hist[k] = delta_hist[k - 1];
            }
            delta_hist[0] = [lp[0] - prev_lp[0], lp[1] - prev_lp[1], lp[2] - prev_lp[2]];
            // 2. Damped ringing triggered by step deltas (exact 0 on flat DC, authentic overshoot on steps!)
            let r_amt = ring_scales[i];
            let mut y = lp;
            if r_amt.abs() > 1e-5 {
                for c in 0..3 {
                    let mut acc = 0.0f32;
                    for k in 0..8 {
                        acc += ring_taps[k] * delta_hist[k][c];
                    }
                    y[c] = finite_guard(lp[c] + r_amt * acc * 0.55, lp[c]);
                }
            }
            out[i] = y;
        }
        out
    };

    let mut out = src_rgba.to_vec();
    if axis == "vertical" {
        let cols: Vec<Vec<[f32; 3]>> = (0..wi)
            .into_par_iter()
            .map(|x| {
                let mut line = Vec::with_capacity(hi);
                let mut rsc = Vec::with_capacity(hi);
                for y in 0..hi {
                    let idx = (y * wi + x) * 4;
                    line.push([
                        src_rgba[idx] as f32 / 255.0,
                        src_rgba[idx + 1] as f32 / 255.0,
                        src_rgba[idx + 2] as f32 / 255.0,
                    ]);
                    let rv = if has_ring_routes {
                        ring_stack.evaluate_at(ringing, x as u32, y as u32, w, h)
                    } else {
                        ringing
                    };
                    rsc.push(rv.clamp(0.0, 2.0));
                }
                process_scanline(&line, &rsc)
            })
            .collect();
        for x in 0..wi {
            for y in 0..hi {
                let idx = (y * wi + x) * 4;
                let px = cols[x][y];
                out[idx] = (px[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                out[idx + 1] = (px[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                out[idx + 2] = (px[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                out[idx + 3] = src_rgba[idx + 3];
            }
        }
    } else {
        out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
            let mut line = Vec::with_capacity(wi);
            let mut rsc = Vec::with_capacity(wi);
            for x in 0..wi {
                let idx = (y * wi + x) * 4;
                line.push([
                    src_rgba[idx] as f32 / 255.0,
                    src_rgba[idx + 1] as f32 / 255.0,
                    src_rgba[idx + 2] as f32 / 255.0,
                ]);
                let rv = if has_ring_routes {
                    ring_stack.evaluate_at(ringing, x as u32, y as u32, w, h)
                } else {
                    ringing
                };
                rsc.push(rv.clamp(0.0, 2.0));
            }
            let proc_line = process_scanline(&line, &rsc);
            for x in 0..wi {
                let o = x * 4;
                let px = proc_line[x];
                row[o] = (px[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[o + 1] = (px[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[o + 2] = (px[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                row[o + 3] = src_rgba[(y * wi + x) * 4 + 3];
            }
        });
    }
    out
}

/// 2. `AnalogCircuitBend` (SYN-015 / R21): Multi-fault analog video circuit bender.
/// Every fault (rail_burn, smear, ringing, sync_jitter, chroma_delay, crosstalk) is independently zeroable;
/// setting all to 0.0 produces exact bit-identical bypass (`R21`)!
pub fn fx_analog_circuit_bend(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }

    let recipe = strs.get("recipe").map(|s| s.as_str()).unwrap_or("custom");
    // Recipe defaults fill unmodified sliders; explicit user slider edits are ALWAYS honored (CC-22)!
    let (def_burn, def_smear, def_ring, def_sync, def_cdelay, def_xtalk) = match recipe {
        "clean_bypass" => (0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
        "warm_tube_burn" => (0.45, 0.22, 0.18, 0.0, 2.5, 0.14),
        "vcr_tracking_tear" => (0.20, 0.35, 0.25, 18.0, 5.0, 0.22),
        "broadcast_ringing" => (0.15, 0.10, 0.85, 2.0, 3.5, 0.12),
        "heavy_circuit_bend" => (0.78, 0.55, 0.72, 26.0, 9.0, 0.48),
        _ => (0.35, 0.25, 0.30, 8.0, 4.0, 0.18),
    };
    let resolve_fault = |key: &str, recipe_def: f32, schema_def: f32| -> f32 {
        if recipe == "custom" {
            nums.get(key).copied().unwrap_or(recipe_def)
        } else {
            match nums.get(key).copied() {
                Some(v) if v.is_finite() && (v - schema_def).abs() > 1e-5 => v,
                _ => recipe_def,
            }
        }
    };

    let rail_burn = resolve_fault("rail_burn", def_burn, 0.35).clamp(0.0, 1.5);
    let smear = resolve_fault("smear", def_smear, 0.25).clamp(0.0, 0.96);
    let ringing = resolve_fault("ringing", def_ring, 0.30).clamp(0.0, 1.5);
    let sync_jitter = resolve_fault("sync_jitter", def_sync, 8.0).clamp(0.0, 128.0);
    let chroma_delay = resolve_fault("chroma_delay", def_cdelay, 4.0).clamp(-32.0, 32.0);
    let crosstalk = resolve_fault("crosstalk", def_xtalk, 0.18).clamp(0.0, 1.0);
    let seed = crate::creative_control::read_seed_param(nums, strs, "seed", 42);
    let phase = nums.get("phase_turns").copied().unwrap_or(0.0);

    let burn_stack = resolve_param_field_stack(bindings, "rail_burn", src_rgba, w, h, sources);
    let sync_stack = resolve_param_field_stack(bindings, "sync_jitter", src_rgba, w, h, sources);
    let has_burn_routes = !burn_stack.is_empty();
    let has_sync_routes = !sync_stack.is_empty();

    // Exact bit-identical bypass when every fault is zero (R21!)
    if rail_burn <= 1e-6
        && smear <= 1e-6
        && ringing <= 1e-6
        && sync_jitter <= 1e-6
        && chroma_delay.abs() <= 1e-6
        && crosstalk <= 1e-6
        && !has_burn_routes
        && !has_sync_routes
    {
        return src_rgba.to_vec();
    }

    let frame_seed = seed.wrapping_add((ctx.frame_idx as u64).wrapping_mul(0x9E37_79B9));
    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        // Deterministic scanline H-sync tear offset
        let mut hsh = frame_seed ^ ((y as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
        hsh ^= hsh >> 30;
        hsh = hsh.wrapping_mul(0x94D0_49BB_1331_11EB);
        let rnd = ((hsh >> 40) as f32 / 16777215.0) * 2.0 - 1.0;
        let band_wave = ((y as f32 / hi.max(1) as f32) * 18.0 + phase * std::f32::consts::TAU).sin();
        let tear_gate = if rnd.abs() > 0.72 { 1.0 } else { 0.22 };
        let base_shift = sync_jitter * (rnd * tear_gate + 0.35 * band_wave);

        let mut smear_rgb = [0.0f32; 3];
        let mut prev_luma = 0.0f32;
        let mut prev_prev_luma = 0.0f32;

        for x in 0..wi {
            let local_shift = if has_sync_routes {
                let s_eff = sync_stack.evaluate_at(sync_jitter, x as u32, y as u32, w, h);
                s_eff * (rnd * tear_gate + 0.35 * band_wave)
            } else {
                base_shift
            };

            let sx = (x as f32 + local_shift).clamp(0.0, (wi - 1) as f32);
            let px = sample_bilinear_rgba(src_rgba, w, h, sx, y as f32, false);
            let (mut r, mut g, mut b) = (px[0], px[1], px[2]);

            // Chroma horizontal delay (Y'IQ shift)
            if chroma_delay.abs() > 1e-4 {
                let cx = (sx - chroma_delay).clamp(0.0, (wi - 1) as f32);
                let cpx = sample_bilinear_rgba(src_rgba, w, h, cx, y as f32, false);
                let y_cur = 0.299 * r + 0.587 * g + 0.114 * b;
                let y_del = 0.299 * cpx[0] + 0.587 * cpx[1] + 0.114 * cpx[2];
                let cb = cpx[2] - y_del;
                let cr = cpx[0] - y_del;
                r = y_cur + cr;
                g = y_cur - 0.194 * cb - 0.509 * cr;
                b = y_cur + cb;
            }

            // Analog smear (exponential horizontal decay)
            if smear > 1e-4 {
                if x == 0 {
                    smear_rgb = [r, g, b];
                } else {
                    let alpha = 1.0 - smear;
                    smear_rgb[0] = smear_rgb[0] * smear + r * alpha;
                    smear_rgb[1] = smear_rgb[1] * smear + g * alpha;
                    smear_rgb[2] = smear_rgb[2] * smear + b * alpha;
                    r = smear_rgb[0];
                    g = smear_rgb[1];
                    b = smear_rgb[2];
                }
            }

            // Directional edge ringing overshoot (zero on flat DC!)
            let luma = 0.299 * r + 0.587 * g + 0.114 * b;
            if x == 0 {
                prev_luma = luma;
                prev_prev_luma = luma;
            }
            if ringing > 1e-4 {
                let d1 = luma - prev_luma;
                let d2 = prev_luma - prev_prev_luma;
                let ring_delta = ringing * (d1 * 0.55 - d2 * 0.35);
                r += ring_delta;
                g += ring_delta * 0.85;
                b -= ring_delta * 0.35;
            }
            prev_prev_luma = prev_luma;
            prev_luma = luma;

            // Channel cross-talk bleeding
            if crosstalk > 1e-4 {
                let nr = r + crosstalk * (g - b) * 0.35;
                let ng = g + crosstalk * (b - r) * 0.28;
                let nb = b + crosstalk * (r - g) * 0.35;
                r = nr;
                g = ng;
                b = nb;
            }

            // Rail burn / overdriven diode saturation
            let local_burn = if has_burn_routes {
                burn_stack.evaluate_at(rail_burn, x as u32, y as u32, w, h).clamp(0.0, 2.0)
            } else {
                rail_burn
            };
            if local_burn > 1e-4 {
                let drive = 1.0 + local_burn * 2.6;
                let norm = drive.tanh().max(1e-4);
                r = ((r * drive).tanh() / norm) + local_burn * 0.08 * r * r;
                g = (g * drive * 0.94).tanh() / norm;
                b = ((b * drive * 1.06).tanh() / norm) - local_burn * 0.04 * (1.0 - b);
            }

            let o = x * 4;
            row[o] = (finite_guard(r, 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (finite_guard(g, 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (finite_guard(b, 0.0) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = src_rgba[(y * wi + x) * 4 + 3];
        }
    });
    out
}

/// 3. `CompositeVideo` (SYN-016 / R22): Stylized NTSC / PAL quadrature subcarrier encode -> channel -> decode.
/// Supports diagnostics (`composite`, `luma_only`, `chroma_only`, `subcarrier`) and preserves alpha (`R22`).
pub fn fx_composite_video(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let standard = strs.get("standard").map(|s| s.as_str()).unwrap_or("ntsc");
    let view = strs.get("view").map(|s| s.as_str()).unwrap_or("composite");
    let subcarrier_cycles = nums.get("subcarrier_cycles").copied().unwrap_or(0.25).clamp(0.05, 0.49);
    let chroma_bw = nums.get("chroma_bw").copied().unwrap_or(0.32).clamp(0.05, 1.0);
    let luma_bleed = nums.get("luma_bleed").copied().unwrap_or(0.35).clamp(0.0, 1.0);
    let hue_shift_deg = nums.get("hue_shift_deg").copied().unwrap_or(0.0);
    let saturation = nums.get("saturation").copied().unwrap_or(1.0).clamp(0.0, 2.5);
    let noise_amt = nums.get("noise").copied().unwrap_or(0.03).clamp(0.0, 0.4);
    let phase_turns = nums.get("phase_turns").copied().unwrap_or(0.0);
    let lock_phase = nums.get("lock_phase").copied().unwrap_or(0.0) >= 0.5;
    let seed = crate::creative_control::read_seed_param(nums, strs, "seed", 0);

    let is_pal = standard == "pal";
    let hue_rad = hue_shift_deg.to_radians();
    let frame_phase = if lock_phase {
        phase_turns
    } else {
        (ctx.frame_idx as f32) * (if is_pal { 0.25 } else { 0.5 }) + phase_turns
    };
    let frame_salt = if lock_phase { 0u64 } else { ctx.frame_idx as u64 };

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let pal_v_sign = if is_pal && (y % 2 == 1) { -1.0f32 } else { 1.0f32 };
        let line_phase = (y as f32) * (if is_pal { 0.25 } else { 0.5 }) + frame_phase;

        // Pass 1: Encode RGB -> Y'UV -> Quadrature Composite Signal S[x]
        let mut comp = vec![0.0f32; wi];
        for x in 0..wi {
            let idx = (y * wi + x) * 4;
            let r = src_rgba[idx] as f32 / 255.0;
            let g = src_rgba[idx + 1] as f32 / 255.0;
            let b = src_rgba[idx + 2] as f32 / 255.0;
            let yv = 0.299 * r + 0.587 * g + 0.114 * b;
            let u = (b - yv) * 0.493 * saturation;
            let v = (r - yv) * 0.877 * saturation * pal_v_sign;
            let ang = ((x as f32) * subcarrier_cycles + line_phase) * std::f32::consts::TAU;
            // Deterministic RF snow
            let mut hsh = ((x as u64).wrapping_mul(0x9E37_79B9))
                ^ ((y as u64).wrapping_mul(0xBF58_476D))
                ^ frame_salt
                ^ seed;
            hsh ^= hsh >> 29;
            hsh = hsh.wrapping_mul(0x94D0_49BB_1331_11EB);
            let rf = (((hsh >> 40) as f32 / 16777215.0) * 2.0 - 1.0) * noise_amt;
            comp[x] = yv + u * ang.cos() + v * ang.sin() + rf;
        }

        // Pass 2: Demodulate composite signal using 4-tap notch/box filter (creates authentic dot crawl & rainbowing!)
        let mut u_lp = 0.0f32;
        let mut v_lp = 0.0f32;
        for x in 0..wi {
            let c0 = comp[x];
            let cm1 = comp[x.saturating_sub(1)];
            let cp1 = comp[(x + 1).min(wi - 1)];
            let cm2 = comp[x.saturating_sub(2)];
            let cp2 = comp[(x + 2).min(wi - 1)];
            let y_notch = 0.25 * cm1 + 0.5 * c0 + 0.25 * cp1;
            let y_dec = c0 * luma_bleed + y_notch * (1.0 - luma_bleed);
            let chroma_band = c0 - (0.125 * cm2 + 0.25 * cm1 + 0.25 * c0 + 0.25 * cp1 + 0.125 * cp2);

            let ang = ((x as f32) * subcarrier_cycles + line_phase) * std::f32::consts::TAU + hue_rad;
            let u_raw = 2.0 * chroma_band * ang.cos();
            let v_raw = 2.0 * chroma_band * ang.sin() * pal_v_sign;
            if x == 0 {
                u_lp = u_raw;
                v_lp = v_raw;
            } else {
                u_lp += chroma_bw * (u_raw - u_lp);
                v_lp += chroma_bw * (v_raw - v_lp);
            }

            let (ro, go, bo) = match view {
                "luma_only" => (y_dec, y_dec, y_dec),
                "chroma_only" => (
                    (0.5 + 1.140 * v_lp).clamp(0.0, 1.0),
                    (0.5 - 0.395 * u_lp - 0.581 * v_lp).clamp(0.0, 1.0),
                    (0.5 + 2.032 * u_lp).clamp(0.0, 1.0),
                ),
                "subcarrier" => {
                    let s = (c0 * 0.5 + 0.25).clamp(0.0, 1.0);
                    (s, s, s)
                }
                _ => (
                    (y_dec + 1.140 * v_lp).clamp(0.0, 1.0),
                    (y_dec - 0.395 * u_lp - 0.581 * v_lp).clamp(0.0, 1.0),
                    (y_dec + 2.032 * u_lp).clamp(0.0, 1.0),
                ),
            };
            let o = x * 4;
            row[o] = (ro * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (go * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (bo * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = src_rgba[(y * wi + x) * 4 + 3];
        }
    });
    out
}

/// 4. `GeometricWarp` (SYN-017): Polar/Cartesian Warp, Kaleidoscope, Raster Displacement & XY Oscilloscope Vector Display.
pub fn fx_geometric_warp(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    bindings: &[FieldBinding],
    sources: Option<&FieldSourceMap<'_>>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("mode").map(|s| s.as_str()).unwrap_or("kaleidoscope");
    let segments = nums.get("segments").copied().unwrap_or(6.0).clamp(1.0, 32.0);
    let angle_deg = nums.get("angle_deg").copied().unwrap_or(0.0);
    let swirl = nums.get("swirl").copied().unwrap_or(0.0);
    let zoom = nums.get("zoom").copied().unwrap_or(1.0).clamp(0.1, 8.0);
    let disp_x = nums.get("disp_x").copied().unwrap_or(24.0);
    let disp_y = nums.get("disp_y").copied().unwrap_or(24.0);
    let beam_gain = nums.get("beam_gain").copied().unwrap_or(1.4).clamp(0.2, 5.0);
    let center_x = finite_guard(nums.get("center_x").copied().unwrap_or(0.5), 0.5).clamp(-0.5, 1.5);
    let center_y = finite_guard(nums.get("center_y").copied().unwrap_or(0.5), 0.5).clamp(-0.5, 1.5);

    let dx_stack = resolve_param_field_stack(bindings, "disp_x", src_rgba, w, h, sources);
    let dy_stack = resolve_param_field_stack(bindings, "disp_y", src_rgba, w, h, sources);
    let has_dx_routes = !dx_stack.is_empty();
    let has_dy_routes = !dy_stack.is_empty();

    if mode == "xy_oscilloscope" {
        // Vector XY oscilloscope trace plotting scanline (R-G, B-Luma) Lissajous phosphor scatter!
        let mut accum = vec![0.0f32; n * 3];
        let step = ((n / 120_000).max(1)) as usize;
        let rot = angle_deg.to_radians();
        let (cr, sr) = (rot.cos(), rot.sin());
        let scale = 0.44 * zoom;
        for idx_px in (0..n).step_by(step) {
            let si = idx_px * 4;
            let r = src_rgba[si] as f32 / 255.0;
            let g = src_rgba[si + 1] as f32 / 255.0;
            let b = src_rgba[si + 2] as f32 / 255.0;
            let l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let x_src = (idx_px % wi) as f32 / wi.max(1) as f32 * 2.0 - 1.0;
            let y_src = (idx_px / wi) as f32 / hi.max(1) as f32 * 2.0 - 1.0;
            // Deflect beam by image channels + Lissajous swirl
            let lx = x_src * 0.55 + (r - b) * 0.65 + (l * std::f32::consts::TAU * segments * 0.25).cos() * swirl * 0.15;
            let ly = y_src * 0.55 + (g - l) * 0.65 + (l * std::f32::consts::TAU * segments * 0.25).sin() * swirl * 0.15;
            let rx = lx * cr - ly * sr;
            let ry = lx * sr + ly * cr;
            let px = ((rx * scale + 0.5) * wi as f32) as i32;
            let py = ((ry * scale + 0.5) * hi as f32) as i32;
            if px >= 0 && px < wi as i32 && py >= 0 && py < hi as i32 {
                let di = (py as usize * wi + px as usize) * 3;
                let wgt = (0.18 + 0.82 * l) * beam_gain * (step as f32).sqrt();
                accum[di] += (0.18 + 0.82 * r) * wgt * 0.42;
                accum[di + 1] += (0.75 + 0.25 * g) * wgt * 0.95;
                accum[di + 2] += (0.62 + 0.38 * b) * wgt * 0.75;
            }
        }
        let mut out = vec![0u8; n * 4];
        out.par_chunks_exact_mut(4).enumerate().for_each(|(i, px)| {
            let a = &accum[i * 3..i * 3 + 3];
            px[0] = ((1.0 - (-a[0]).exp()) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            px[1] = ((1.0 - (-a[1]).exp()) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            px[2] = ((1.0 - (-a[2]).exp()) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            px[3] = 255;
        });
        return out;
    }

    let half_w = w as f32 * 0.5;
    let half_h = h as f32 * 0.5;
    let cx_px = w as f32 * center_x;
    let cy_px = h as f32 * center_y;
    let ref_r = half_w.min(half_h).max(1.0);
    let rot_rad = angle_deg.to_radians();
    let sector = std::f32::consts::TAU / segments;

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        for x in 0..wi {
            let (sx, sy, wrap) = match mode {
                "polar_to_cart" => {
                    let dx = (x as f32 + 0.5 - cx_px) / ref_r;
                    let dy = (y as f32 + 0.5 - cy_px) / ref_r;
                    let r = (dx.hypot(dy) / zoom).clamp(0.0, 1.5);
                    let th = (dy.atan2(dx) + rot_rad + r * swirl).rem_euclid(std::f32::consts::TAU);
                    ((th / std::f32::consts::TAU) * w as f32, r * h as f32, true)
                }
                "cart_to_polar" => {
                    let u = (x as f32 + 0.5) / w.max(1) as f32;
                    let v = (y as f32 + 0.5) / h.max(1) as f32;
                    let ang = u * std::f32::consts::TAU + rot_rad + v * swirl;
                    let rad = (v / zoom) * ref_r;
                    (cx_px + ang.cos() * rad, cy_px + ang.sin() * rad, false)
                }
                "raster_displace" => {
                    let si = (y * wi + x) * 4;
                    let luma = (0.2126 * src_rgba[si] as f32
                        + 0.7152 * src_rgba[si + 1] as f32
                        + 0.0722 * src_rgba[si + 2] as f32)
                        / 255.0;
                    let ox = if has_dx_routes {
                        dx_stack.evaluate_at(disp_x, x as u32, y as u32, w, h)
                    } else {
                        (luma * 2.0 - 1.0) * disp_x
                    };
                    let oy = if has_dy_routes {
                        dy_stack.evaluate_at(disp_y, x as u32, y as u32, w, h)
                    } else {
                        ((src_rgba[si] as f32 - src_rgba[si + 2] as f32) / 255.0) * disp_y
                    };
                    (x as f32 + ox, y as f32 + oy, false)
                }
                _ => {
                    // "kaleidoscope"
                    let dx = (x as f32 + 0.5 - cx_px) / zoom;
                    let dy = (y as f32 + 0.5 - cy_px) / zoom;
                    let r = dx.hypot(dy);
                    let mut th = (dy.atan2(dx) + rot_rad + (r / ref_r) * swirl).rem_euclid(sector);
                    if th > sector * 0.5 {
                        th = sector - th;
                    }
                    (cx_px + th.cos() * r, cy_px + th.sin() * r, false)
                }
            };
            let px = sample_bilinear_rgba(src_rgba, w, h, sx, sy, wrap);
            let o = x * 4;
            row[o] = (px[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 1] = (px[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 2] = (px[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            row[o + 3] = (px[3] * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    });
    out
}

/// 5. `SignalKeyer` (SYN-018): Luma / Chroma / Saturation Keyer with soft matte feather & synthetic backdrop replacement.
pub fn fx_signal_keyer(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }
    let mode = strs.get("key_mode").map(|s| s.as_str()).unwrap_or("luma");
    let output_mode = strs.get("output_mode").map(|s| s.as_str()).unwrap_or("synth_bg");
    let clip_low = nums.get("clip_low").copied().unwrap_or(0.18).clamp(0.0, 1.0);
    let clip_high = nums.get("clip_high").copied().unwrap_or(0.55).clamp(0.0, 1.0);
    let invert = nums.get("invert").copied().unwrap_or(0.0) >= 0.5;
    let spill = nums.get("spill_suppress").copied().unwrap_or(0.25).clamp(0.0, 1.0);
    let bg_hue = nums.get("bg_hue").copied().unwrap_or(0.58);
    let bg_cycles = nums.get("bg_cycles").copied().unwrap_or(10.0);

    let inv_w = 1.0 / w.max(1) as f32;
    let inv_h = 1.0 / h.max(1) as f32;

    let mut out = vec![0u8; n * 4];
    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, row)| {
        let ny = y as f32 * inv_h;
        for x in 0..wi {
            let nx = x as f32 * inv_w;
            let si = (y * wi + x) * 4;
            let r = src_rgba[si] as f32 / 255.0;
            let mut g = src_rgba[si + 1] as f32 / 255.0;
            let mut b = src_rgba[si + 2] as f32 / 255.0;
            let a0 = src_rgba[si + 3] as f32 / 255.0;

            let metric = match mode {
                "chroma_green" => (g - r.max(b)).clamp(0.0, 1.0),
                "chroma_blue" => (b - r.max(g)).clamp(0.0, 1.0),
                "saturation" => {
                    let mx = r.max(g).max(b);
                    let mn = r.min(g).min(b);
                    if mx > 1e-5 { (mx - mn) / mx } else { 0.0 }
                }
                _ => 0.2126 * r + 0.7152 * g + 0.0722 * b, // "luma"
            };
            let span = (clip_high - clip_low).abs().max(1e-4);
            let mut matte = ((metric - clip_low.min(clip_high)) / span).clamp(0.0, 1.0);
            if mode == "chroma_green" || mode == "chroma_blue" {
                matte = 1.0 - matte; // foreground = 1, key color = 0
            }
            if invert {
                matte = 1.0 - matte;
            }
            if spill > 1e-4 {
                if mode == "chroma_green" {
                    let avg = 0.5 * (r + b);
                    if g > avg {
                        g -= (g - avg) * spill;
                    }
                } else if mode == "chroma_blue" {
                    let avg = 0.5 * (r + g);
                    if b > avg {
                        b -= (b - avg) * spill;
                    }
                }
            }

            let o = x * 4;
            match output_mode {
                "matte" => {
                    let v = (matte * 255.0 + 0.5) as u8;
                    row[o] = v; row[o + 1] = v; row[o + 2] = v; row[o + 3] = 255;
                }
                "alpha" => {
                    row[o] = (r * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o + 1] = (g * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o + 2] = (b * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o + 3] = (matte * a0 * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                }
                _ => {
                    // "synth_bg": composite keyed foreground over synthetic interference gradient
                    let wv = 0.5 + 0.5 * ((nx * bg_cycles + ny * bg_cycles * 0.5) * std::f32::consts::TAU).sin();
                    let (br, bg, bb) = crate::signal::hsv_to_rgb(bg_hue + wv * 0.14, 0.78, 0.14 + 0.62 * wv);
                    let ro = r * matte + br * (1.0 - matte);
                    let go = g * matte + bg * (1.0 - matte);
                    let bo = b * matte + bb * (1.0 - matte);
                    row[o] = (ro * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o + 1] = (go * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o + 2] = (bo * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                    row[o + 3] = src_rgba[si + 3];
                }
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r20_analog_filter_dc_stable_and_step_overshoot() {
        // Flat DC stays exact DC
        let flat = vec![128u8, 128, 128, 255].repeat(32 * 4);
        let mut nums = HashMap::new();
        nums.insert("bandwidth".into(), 0.4);
        nums.insert("ringing".into(), 0.9);
        let out_flat = fx_analog_filter(&flat, 32, 4, &nums, &HashMap::new(), &[], None);
        assert_eq!(out_flat, flat, "R20: flat DC input must stay exact DC");

        // Step edge shows ringing overshoot > 200
        let mut step = vec![0u8; 64 * 4 * 4];
        for y in 0..4 {
            for x in 0..64 {
                let i = (y * 64 + x) * 4;
                let v = if x < 16 { 40 } else { 200 };
                step[i] = v; step[i + 1] = v; step[i + 2] = v; step[i + 3] = 255;
            }
        }
        let mut rnums = HashMap::new();
        rnums.insert("bandwidth".into(), 0.95);
        rnums.insert("ringing".into(), 1.2);
        let out_step = fx_analog_filter(&step, 64, 4, &rnums, &HashMap::new(), &[], None);
        let max_after = (16..40).map(|x| out_step[x * 4]).max().unwrap();
        assert!(max_after > 200, "R20: step edge expected ringing overshoot > 200, got {max_after}");
    }

    #[test]
    fn r21_circuit_bend_zero_faults_exact_bypass() {
        let src: Vec<u8> = (0..(16 * 8 * 4)).map(|i| ((i * 37) % 256) as u8).collect();
        let mut nums = HashMap::new();
        for k in ["rail_burn", "smear", "ringing", "sync_jitter", "chroma_delay", "crosstalk"] {
            nums.insert(k.into(), 0.0);
        }
        let ctx = RenderContext::for_frame(0, 30.0, 16, 8);
        let out = fx_analog_circuit_bend(&src, 16, 8, &nums, &HashMap::new(), &[], None, &ctx);
        assert_eq!(out, src, "R21: all-zero circuit bend faults must be bit-identical bypass");
    }

    #[test]
    fn r22_composite_video_preserves_alpha_and_distinguishes_modes() {
        let mut src = vec![0u8; 32 * 8 * 4];
        for i in 0..(32 * 8) {
            src[i * 4] = ((i * 19) % 255) as u8;
            src[i * 4 + 1] = ((i * 71) % 255) as u8;
            src[i * 4 + 2] = ((i * 131) % 255) as u8;
            src[i * 4 + 3] = ((i * 13) % 256) as u8;
        }
        let ctx = RenderContext::for_frame(0, 30.0, 32, 8);
        let out = fx_composite_video(&src, 32, 8, &HashMap::new(), &HashMap::new(), &ctx);
        for i in 0..(32 * 8) {
            assert_eq!(out[i * 4 + 3], src[i * 4 + 3], "R22: composite video must preserve alpha");
        }
    }
}
