use serde::{Deserialize, Serialize};
use crate::render_core::{linear_to_srgb, smoothstep, srgb_to_linear};

/// Timed two-input video transitions including dithering-specific creative transitions (Doc 3 §7.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    #[default]
    CrossDissolve,
    DipToColor,
    Wipe,
    /// Stable Bayer 8×8 / blue-noise monotonic threshold reveal (`mask = threshold(x,y) < progress`)
    OrderedDissolve,
    /// Perceptual color-palette interpolation between outgoing and incoming frames
    PaletteMorph,
    /// Seeded block/cell pixel reveal with optional directional bias
    PixelDissolve,
    /// Moving phase discontinuity, chroma tear, and horizontal scanline jitter envelope
    SignalTear,
    /// Explicit controlled optical-smear handoff between clip A and clip B (deterministic, not seek-dependent!)
    DatamoshBridge,
    /// Directional halftone dot screen wipe
    HalftoneWipe,
    /// Classic CRT vertical/horizontal collapse + phosphor flash + power-on expand
    CrtPowerCycle,
    /// Advanced Glitch Transitions (G-025, §15.1, GLT-041)
    DigitalBreakdown,
    PacketLoss,
    ChannelSwap,
    DatamoshCut,
    SignalReboot,
    RasterCollapse,
    PixelStreaming,
    FrequencyDissolve,
    BitPlaneTransition,
    FragmentReconstruction,
    InterfaceHack,
}

impl TransitionKind {
    pub const ALL: &'static [TransitionKind] = &[
        Self::CrossDissolve,
        Self::DipToColor,
        Self::Wipe,
        Self::OrderedDissolve,
        Self::PaletteMorph,
        Self::PixelDissolve,
        Self::SignalTear,
        Self::DatamoshBridge,
        Self::HalftoneWipe,
        Self::CrtPowerCycle,
        Self::DigitalBreakdown,
        Self::PacketLoss,
        Self::ChannelSwap,
        Self::DatamoshCut,
        Self::SignalReboot,
        Self::RasterCollapse,
        Self::PixelStreaming,
        Self::FrequencyDissolve,
        Self::BitPlaneTransition,
        Self::FragmentReconstruction,
        Self::InterfaceHack,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::CrossDissolve => "Cross Dissolve",
            Self::DipToColor => "Dip to Color",
            Self::Wipe => "Directional Wipe",
            Self::OrderedDissolve => "Ordered Bayer Dissolve",
            Self::PaletteMorph => "Palette Morph",
            Self::PixelDissolve => "Pixel Dissolve",
            Self::SignalTear => "Signal Tear",
            Self::DatamoshBridge => "Datamosh Bridge",
            Self::HalftoneWipe => "Halftone Wipe",
            Self::CrtPowerCycle => "CRT Power Cycle",
            Self::DigitalBreakdown => "Digital Breakdown",
            Self::PacketLoss => "Packet Loss",
            Self::ChannelSwap => "Channel Swap",
            Self::DatamoshCut => "Datamosh Cut",
            Self::SignalReboot => "Signal Reboot",
            Self::RasterCollapse => "Raster Collapse",
            Self::PixelStreaming => "Pixel Streaming",
            Self::FrequencyDissolve => "Frequency Dissolve",
            Self::BitPlaneTransition => "Bit-Plane Transition",
            Self::FragmentReconstruction => "Fragment Reconstruction",
            Self::InterfaceHack => "Interface Hack",
        }
    }

    pub fn glitch_transition_id(self) -> Option<&'static str> {
        match self {
            Self::DigitalBreakdown => Some("digital_breakdown"),
            Self::PacketLoss => Some("packet_loss"),
            Self::ChannelSwap => Some("channel_swap"),
            Self::DatamoshCut => Some("datamosh_cut"),
            Self::SignalReboot => Some("signal_reboot"),
            Self::RasterCollapse => Some("raster_collapse"),
            Self::PixelStreaming => Some("pixel_streaming"),
            Self::FrequencyDissolve => Some("frequency_dissolve"),
            Self::BitPlaneTransition => Some("bit_plane_transition"),
            Self::FragmentReconstruction => Some("fragment_reconstruction"),
            Self::InterfaceHack => Some("interface_hack"),
            _ => None,
        }
    }
}

fn default_transition_severity() -> f32 {
    0.65
}

fn default_transition_handle_policy() -> String {
    "freeze".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipTransition {
    pub kind: TransitionKind,
    /// Transition duration in project frames.
    pub duration_frames: u32,
    /// "start" | "center" | "end"
    pub alignment: String,
    pub angle_deg: f32,
    pub cell_size: f32,
    pub softness: f32,
    pub seed: u64,
    pub color: [u8; 3],
    pub audio_crossfade: bool,
    #[serde(default = "default_transition_severity")]
    pub severity: f32,
    #[serde(default = "default_transition_handle_policy")]
    pub handle_policy: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glitch_group: Option<crate::glitch::GlitchGroup>,
}

impl Default for ClipTransition {
    fn default() -> Self {
        Self {
            kind: TransitionKind::CrossDissolve,
            duration_frames: 15,
            alignment: "center".to_string(),
            angle_deg: 0.0,
            cell_size: 4.0,
            softness: 0.04,
            seed: 42,
            color: [0, 0, 0],
            audio_crossfade: true,
            severity: default_transition_severity(),
            handle_policy: default_transition_handle_policy(),
            glitch_group: None,
        }
    }
}

/// 8×8 normalized Bayer matrix rank in [0, 1) for stable monotonic OrderedDissolve.
fn bayer8_threshold(x: u32, y: u32) -> f32 {
    const B8: [u8; 64] = [
        0, 32, 8, 40, 2, 34, 10, 42,
        48, 16, 56, 24, 50, 18, 58, 26,
        12, 44, 4, 36, 14, 46, 6, 38,
        60, 28, 52, 20, 62, 30, 54, 22,
        3, 35, 11, 43, 1, 33, 9, 41,
        51, 19, 59, 27, 49, 17, 57, 25,
        15, 47, 7, 39, 13, 45, 5, 37,
        63, 31, 55, 23, 61, 29, 53, 21,
    ];
    let idx = (((y & 7) << 3) | (x & 7)) as usize;
    (B8[idx] as f32 + 0.5) / 64.0
}

fn hash2d_01(x: u32, y: u32, seed: u64) -> f32 {
    let mut h = seed
        ^ (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 30;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    ((h >> 40) as f32) / 16_777_216.0
}

/// Evaluate a two-input transition between `frame_a` (outgoing) and `frame_b` (incoming)
/// at normalized `progress` in `[0.0, 1.0]`.
/// Enforces exact endpoints: `progress <= 0` returns exact `frame_a`, `progress >= 1` returns exact `frame_b`.
pub fn apply_transition(
    frame_a: &[u8],
    frame_b: &[u8],
    w: u32,
    h: u32,
    progress: f32,
    tr: &ClipTransition,
) -> Vec<u8> {
    let len = (w as usize) * (h as usize) * 4;
    if frame_a.len() < len || frame_b.len() < len {
        return frame_b.to_vec();
    }
    let p = progress.clamp(0.0, 1.0);
    if p <= 0.0 {
        return frame_a[..len].to_vec();
    }
    if p >= 1.0 {
        return frame_b[..len].to_vec();
    }

    if let Some(glitch_type) = tr.kind.glitch_transition_id() {
        let accent = if tr.color == [0, 0, 0] {
            [36, 221, 235]
        } else {
            tr.color
        };
        return crate::glitch::transitions::apply_glitch_transition_u8(
            frame_a,
            frame_b,
            w,
            h,
            p,
            glitch_type,
            tr.severity,
            tr.seed as u32,
            tr.angle_deg,
            accent,
            tr.glitch_group.as_ref(),
        );
    }

    let mut out = vec![0u8; len];
    let wi = w as usize;
    let hi = h as usize;

    match tr.kind {
        TransitionKind::CrossDissolve => {
            for i in 0..len {
                let a = frame_a[i] as f32;
                let b = frame_b[i] as f32;
                out[i] = (a + (b - a) * p).round().clamp(0.0, 255.0) as u8;
            }
        }
        TransitionKind::DipToColor => {
            let dip = [tr.color[0] as f32, tr.color[1] as f32, tr.color[2] as f32];
            for px in 0..(wi * hi) {
                let i = px * 4;
                if p < 0.5 {
                    let t = p * 2.0;
                    for c in 0..3 {
                        out[i + c] = (frame_a[i + c] as f32 * (1.0 - t) + dip[c] * t).round().clamp(0.0, 255.0) as u8;
                    }
                    out[i + 3] = frame_a[i + 3];
                } else {
                    let t = (p - 0.5) * 2.0;
                    for c in 0..3 {
                        out[i + c] = (dip[c] * (1.0 - t) + frame_b[i + c] as f32 * t).round().clamp(0.0, 255.0) as u8;
                    }
                    out[i + 3] = frame_b[i + 3];
                }
            }
        }
        TransitionKind::Wipe => {
            let rad = tr.angle_deg.to_radians();
            let dx = rad.cos();
            let dy = rad.sin();
            let soft = tr.softness.clamp(0.001, 0.35);
            for y in 0..hi {
                let ny = y as f32 / (hi.max(1) as f32) - 0.5;
                for x in 0..wi {
                    let nx = x as f32 / (wi.max(1) as f32) - 0.5;
                    let proj = (nx * dx + ny * dy) / (dx.abs() + dy.abs()).max(1e-4) + 0.5;
                    let m = 1.0 - smoothstep(p - soft, p + soft, proj);
                    let i = (y * wi + x) * 4;
                    for c in 0..4 {
                        let a = frame_a[i + c] as f32;
                        let b = frame_b[i + c] as f32;
                        out[i + c] = (a + (b - a) * m).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        TransitionKind::OrderedDissolve => {
            // Monotonic threshold reveal: fixed rank across frames, zero flicker (Doc 3 §7.6).
            let scale = tr.cell_size.clamp(1.0, 32.0).round() as u32;
            let soft = tr.softness.clamp(0.0, 0.15);
            for y in 0..hi {
                let by = (y as u32) / scale;
                for x in 0..wi {
                    let bx = (x as u32) / scale;
                    let thr = bayer8_threshold(bx, by);
                    let m = if soft <= 1e-4 {
                        if thr < p { 1.0 } else { 0.0 }
                    } else {
                        1.0 - smoothstep(p - soft, p + soft, thr)
                    };
                    let i = (y * wi + x) * 4;
                    for c in 0..4 {
                        let a = frame_a[i + c] as f32;
                        let b = frame_b[i + c] as f32;
                        out[i + c] = (a + (b - a) * m).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        TransitionKind::PaletteMorph => {
            // Linear-light perceptual cross-quantized blend
            for px in 0..(wi * hi) {
                let i = px * 4;
                for c in 0..3 {
                    let la = srgb_to_linear(frame_a[i + c] as f32 / 255.0);
                    let lb = srgb_to_linear(frame_b[i + c] as f32 / 255.0);
                    // Quantize midpoint into crisp stepped palette strata that morph smoothly
                    let mid_mix = la + (lb - la) * p;
                    let strata_weight = (p * std::f32::consts::PI).sin() * 0.65;
                    let levels = 6.0;
                    let quant = (mid_mix * levels).round() / levels;
                    let fin = mid_mix * (1.0 - strata_weight) + quant * strata_weight;
                    out[i + c] = (linear_to_srgb(fin) * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                let aa = frame_a[i + 3] as f32;
                let ab = frame_b[i + 3] as f32;
                out[i + 3] = (aa + (ab - aa) * p).round().clamp(0.0, 255.0) as u8;
            }
        }
        TransitionKind::PixelDissolve => {
            let cell = tr.cell_size.clamp(2.0, 64.0).round() as u32;
            let rad = tr.angle_deg.to_radians();
            let dx = rad.cos();
            let dy = rad.sin();
            for y in 0..hi {
                let cy = (y as u32) / cell;
                let ny = y as f32 / (hi.max(1) as f32) - 0.5;
                for x in 0..wi {
                    let cx = (x as u32) / cell;
                    let nx = x as f32 / (wi.max(1) as f32) - 0.5;
                    let bias = ((nx * dx + ny * dy) * 0.35 + 0.5).clamp(0.0, 1.0);
                    let r = hash2d_01(cx, cy, tr.seed) * 0.65 + bias * 0.35;
                    let i = (y * wi + x) * 4;
                    if r < p {
                        out[i..i + 4].copy_from_slice(&frame_b[i..i + 4]);
                    } else {
                        out[i..i + 4].copy_from_slice(&frame_a[i..i + 4]);
                    }
                }
            }
        }
        TransitionKind::SignalTear => {
            let env = (p * std::f32::consts::PI).sin();
            let max_shift = (wi as f32 * 0.14 * env).round() as i32;
            let chroma_shift = (env * 10.0).round() as i32;
            for y in 0..hi {
                let row_rnd = hash2d_01(0, (y as u32) / 3, tr.seed ^ ((p * 100.0) as u64));
                let tear_y = (y as f32 / hi.max(1) as f32) < p + (row_rnd - 0.5) * 0.25 * env;
                let shift = ((row_rnd - 0.5) * 2.0 * max_shift as f32).round() as i32;
                let src = if tear_y { frame_b } else { frame_a };
                for x in 0..wi {
                    let xr = (x as i32 + shift + chroma_shift).clamp(0, wi as i32 - 1) as usize;
                    let xg = (x as i32 + shift).clamp(0, wi as i32 - 1) as usize;
                    let xb = (x as i32 + shift - chroma_shift).clamp(0, wi as i32 - 1) as usize;
                    let i = (y * wi + x) * 4;
                    out[i] = src[(y * wi + xr) * 4];
                    out[i + 1] = src[(y * wi + xg) * 4 + 1];
                    out[i + 2] = src[(y * wi + xb) * 4 + 2];
                    out[i + 3] = src[(y * wi + xg) * 4 + 3];
                }
            }
        }
        TransitionKind::DatamoshBridge => {
            // Deterministic pixel-displacement bridge using B's spatial gradients to warp A into B
            let env = (p * std::f32::consts::PI).sin();
            let disp = 32.0 * env;
            for y in 0..hi {
                let ym = y.saturating_sub(1);
                let yp = (y + 1).min(hi - 1);
                for x in 0..wi {
                    let xm = x.saturating_sub(1);
                    let xp = (x + 1).min(wi - 1);
                    let l_r = frame_b[(y * wi + xp) * 4] as f32 - frame_b[(y * wi + xm) * 4] as f32;
                    let l_d = frame_b[(yp * wi + x) * 4] as f32 - frame_b[(ym * wi + x) * 4] as f32;
                    let sx = (x as f32 + (l_r / 255.0) * disp).round().clamp(0.0, (wi - 1) as f32) as usize;
                    let sy = (y as f32 + (l_d / 255.0) * disp).round().clamp(0.0, (hi - 1) as f32) as usize;
                    let ia = (sy * wi + sx) * 4;
                    let ib = (y * wi + x) * 4;
                    let mix_b = smoothstep(0.15, 0.92, p);
                    for c in 0..4 {
                        let a = frame_a[ia + c] as f32;
                        let b = frame_b[ib + c] as f32;
                        out[ib + c] = (a + (b - a) * mix_b).round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        TransitionKind::HalftoneWipe => {
            let cell = tr.cell_size.clamp(4.0, 48.0);
            let rad = tr.angle_deg.to_radians();
            let dx = rad.cos();
            let dy = rad.sin();
            for y in 0..hi {
                let ny = y as f32 / (hi.max(1) as f32) - 0.5;
                for x in 0..wi {
                    let nx = x as f32 / (wi.max(1) as f32) - 0.5;
                    let sweep = (nx * dx + ny * dy) * 0.7 + 0.5;
                    let local_p = (p * 1.4 - sweep * 0.4).clamp(0.0, 1.0);
                    let lx = (x as f32 % cell) / cell - 0.5;
                    let ly = (y as f32 % cell) / cell - 0.5;
                    let dist = (lx * lx + ly * ly).sqrt() / 0.7071;
                    let i = (y * wi + x) * 4;
                    if dist < local_p {
                        out[i..i + 4].copy_from_slice(&frame_b[i..i + 4]);
                    } else {
                        out[i..i + 4].copy_from_slice(&frame_a[i..i + 4]);
                    }
                }
            }
        }
        TransitionKind::CrtPowerCycle => {
            // Collapse A into horizontal phosphor line at p=0.5, then expand B back out!
            let (src, phase) = if p < 0.5 { (frame_a, p * 2.0) } else { (frame_b, (1.0 - p) * 2.0) };
            let sy_scale = (1.0 - phase * 0.97).max(0.015);
            let sx_scale = if phase > 0.72 { (1.0 - (phase - 0.72) / 0.28 * 0.92).max(0.04) } else { 1.0 };
            let flash = if phase > 0.78 { (phase - 0.78) / 0.22 } else { 0.0 };
            let cy = hi as f32 * 0.5;
            let cx = wi as f32 * 0.5;
            for y in 0..hi {
                let ny = (y as f32 - cy) / sy_scale + cy;
                for x in 0..wi {
                    let nx = (x as f32 - cx) / sx_scale + cx;
                    let i = (y * wi + x) * 4;
                    if ny >= 0.0 && ny < hi as f32 && nx >= 0.0 && nx < wi as f32 {
                        let si = (ny as usize * wi + nx as usize) * 4;
                        for c in 0..3 {
                            let v = src[si + c] as f32 + flash * 240.0;
                            out[i + c] = v.round().clamp(0.0, 255.0) as u8;
                        }
                        out[i + 3] = 255;
                    } else {
                        out[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
                    }
                }
            }
        }
        TransitionKind::DigitalBreakdown
        | TransitionKind::PacketLoss
        | TransitionKind::ChannelSwap
        | TransitionKind::DatamoshCut
        | TransitionKind::SignalReboot
        | TransitionKind::RasterCollapse
        | TransitionKind::PixelStreaming
        | TransitionKind::FrequencyDissolve
        | TransitionKind::BitPlaneTransition
        | TransitionKind::FragmentReconstruction
        | TransitionKind::InterfaceHack => unreachable!("handled above"),
    }

    out
}
