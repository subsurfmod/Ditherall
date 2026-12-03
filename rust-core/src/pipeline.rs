use crate::adjust::{preprocess_image, upscale_nearest};
use crate::config::{Algorithm, RenderConfig};
use crate::dither::apply_dithering_with_ctx;
use crate::effects::apply_post_effects;
use crate::keyframes::{apply_crop, evaluate_config_at_frame};
use crate::krita::CustomThresholdPattern;
use crate::palette::CompiledPalette;
use crate::render_core::RenderContext;
use crate::signal_fx::LayerTemporalState;
use rayon::prelude::*;

pub struct ProcessedFrame {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Transformed original (same dimensions as output) for before/after split compare
    pub original_rgba: Vec<u8>,
}

/// Blend small per-pixel deltas with the previous stabilized frame to reduce
/// temporal boiling / flicker when applying error diffusion to video.
pub fn stabilize_temporal(current: &mut [u8], prev: &[u8], stability: f32) {
    if stability <= 0.005 || current.len() != prev.len() {
        return;
    }
    let s = stability.clamp(0.0, 0.9);
    // Adaptive threshold: blend strongly on small deltas (< 18 levels), let true motion pass freely
    let motion_thresh = 24.0f32;
    current
        .par_chunks_exact_mut(4)
        .zip(prev.par_chunks_exact(4))
        .for_each(|(c, p)| {
            let dr = (c[0] as f32 - p[0] as f32).abs();
            let dg = (c[1] as f32 - p[1] as f32).abs();
            let db = (c[2] as f32 - p[2] as f32).abs();
            let diff = dr.max(dg).max(db);
            let keep_prev = s * (1.0 - (diff / motion_thresh).clamp(0.0, 1.0));
            if keep_prev > 0.001 {
                for ch in 0..3 {
                    let v = p[ch] as f32 * keep_prev + c[ch] as f32 * (1.0 - keep_prev);
                    c[ch] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        });
}

/// Run the complete Undithered pipeline on one RGBA8 image/video frame,
/// evaluating any active keyframe tracks at `frame_idx` and applying crop.
pub fn process_frame(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    base_cfg: &RenderConfig,
    frame_idx: u32,
    custom_pattern: Option<&CustomThresholdPattern>,
) -> ProcessedFrame {
    let ctx = RenderContext::for_frame(frame_idx, 30.0, src_w, src_h);
    process_frame_with_ctx(src_rgba, src_w, src_h, base_cfg, &ctx, custom_pattern, None)
}

/// Context-aware pipeline entry point with explicit FPS/time & optional per-layer temporal state.
pub fn process_frame_with_ctx(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    base_cfg: &RenderConfig,
    ctx: &RenderContext,
    custom_pattern: Option<&CustomThresholdPattern>,
    temporal_state: Option<&mut LayerTemporalState>,
) -> ProcessedFrame {
    let frame_idx = ctx.frame_idx;
    // 0. Evaluate animated keyframe tracks for this exact frame
    let cfg = evaluate_config_at_frame(base_cfg, frame_idx);

    // 0b. Non-destructive crop
    let (cropped, cw, ch) = apply_crop(src_rgba, src_w, src_h, &cfg.timeline.edit);

    // 1. Pre-dither editing & optional downscale (SpectralPhosphor defaults to output-pixel geometry)
    let mut adj = cfg.adjust.clone();
    if cfg.dither.algorithm == Algorithm::SpectralPhosphor && adj.pixel_scale <= 1 {
        adj.pixel_scale = 1;
    }
    let (pre_rgba, pw, ph, geo_orig, gw, gh) = preprocess_image(&cropped, cw, ch, &adj);

    // 2. Compile palette in chosen working color space
    let palette = CompiledPalette::from_settings(&cfg.palette, cfg.dither.color_space);

    // 3. Apply selected dithering algorithm with shared RenderContext
    let mut d_ctx = *ctx;
    d_ctx.output_width = pw;
    d_ctx.output_height = ph;
    let dithered_small = apply_dithering_with_ctx(
        &pre_rgba,
        pw,
        ph,
        &cfg.dither,
        &palette,
        &d_ctx,
        custom_pattern,
        temporal_state,
    );

    // 4. Optional crisp nearest-neighbor upscale back to original size
    let (dithered, out_w, out_h, orig_matched) = if adj.upscale_output && (pw != gw || ph != gh) {
        (upscale_nearest(&dithered_small, pw, ph, gw, gh), gw, gh, geo_orig)
    } else if pw != gw || ph != gh {
        let orig_small = crate::adjust::downsample_box(&geo_orig, gw, gh, adj.pixel_scale.clamp(1, 16)).0;
        (dithered_small, pw, ph, orig_small)
    } else {
        (dithered_small, pw, ph, geo_orig)
    };

    // 5. Post-dither rendering effects (CRT, bloom, aberration, grid, vignette, grain, blend)
    let final_rgba = apply_post_effects(
        &dithered,
        &orig_matched,
        out_w,
        out_h,
        adj.pixel_scale.max(1),
        &cfg.effects,
        frame_idx,
    );

    ProcessedFrame {
        rgba: final_rgba,
        width: out_w,
        height: out_h,
        original_rgba: orig_matched,
    }
}
