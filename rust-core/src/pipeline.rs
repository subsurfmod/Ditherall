use crate::adjust::{preprocess_image, upscale_nearest};
use crate::config::RenderConfig;
use crate::dither::apply_dithering;
use crate::effects::apply_post_effects;
use crate::keyframes::{apply_crop, evaluate_config_at_frame};
use crate::krita::CustomThresholdPattern;
use crate::palette::CompiledPalette;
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

/// Run the complete DitherStudio pipeline on one RGBA8 image/video frame,
/// evaluating any active keyframe tracks at `frame_idx` and applying crop.
pub fn process_frame(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    base_cfg: &RenderConfig,
    frame_idx: u32,
    custom_pattern: Option<&CustomThresholdPattern>,
) -> ProcessedFrame {
    // 0. Evaluate animated keyframe tracks for this exact frame
    let cfg = evaluate_config_at_frame(base_cfg, frame_idx);

    // 0b. Non-destructive crop
    let (cropped, cw, ch) = apply_crop(src_rgba, src_w, src_h, &cfg.timeline.edit);

    // 1. Pre-dither editing & optional downscale
    let (pre_rgba, pw, ph, geo_orig, gw, gh) = preprocess_image(&cropped, cw, ch, &cfg.adjust);

    // 2. Compile palette in chosen working color space
    let palette = CompiledPalette::from_settings(&cfg.palette, cfg.dither.color_space);

    // 3. Apply selected dithering algorithm
    let dithered_small = apply_dithering(&pre_rgba, pw, ph, &cfg.dither, &palette, frame_idx, custom_pattern);

    // 4. Optional crisp nearest-neighbor upscale back to original size
    let (dithered, out_w, out_h, orig_matched) = if cfg.adjust.upscale_output && (pw != gw || ph != gh) {
        (upscale_nearest(&dithered_small, pw, ph, gw, gh), gw, gh, geo_orig)
    } else if pw != gw || ph != gh {
        let orig_small = crate::adjust::downsample_box(&geo_orig, gw, gh, cfg.adjust.pixel_scale.clamp(1, 16)).0;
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
        cfg.adjust.pixel_scale.max(1),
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
