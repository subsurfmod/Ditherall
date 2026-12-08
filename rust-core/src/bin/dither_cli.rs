//! Standalone high-performance Ditherall CLI (`dither-cli`)
//! Shares the exact same Rust renderer, v2 Preset recipes, ImageDocument compositor,
//! and multi-track NLE engine as the Love2D Studio UI.

use dither_core::compositor::{render_image_document_ex, ImageDocument, ImageStackMode};
use dither_core::config::{builtin_style_presets, Algorithm, PaletteSource, RenderConfig};
use dither_core::effects::generate_test_image;
use dither_core::krita::CustomThresholdPattern;
use dither_core::nle::{
    apply_effect_layers_v2, apply_effect_layers_v2_driven, composite_nle_frame_full, EffectKind,
    EffectLayer, NleProject,
};
use dither_core::palette::builtin_palettes;
use dither_core::pipeline::process_frame;
use dither_core::preset_store::{builtin_preset_records, parse_preset_json, PresetRecord};
use dither_core::project_io::{load_project_staged, save_dith_atomic, LoadedProject};
use dither_core::registry::build_effect_schemas;
use dither_core::render_core::RenderContext;
use dither_core::timecode::RationalTime;
use dither_core::video::{probe_video, render_video_sync, VideoExportOptions};
use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

fn print_help() {
    println!(
        concat!(
            "Ditherall CLI v",
            env!("CARGO_PKG_VERSION"),
            r#" (Rust Core — 53 Algorithms, 68 Layered Effects, 120 Presets, 33 Color Systems)

USAGE:
  dither-cli --version
  dither-cli list-algorithms
  dither-cli list-palettes
  dither-cli list-presets
  dither-cli list-effects [--json]
  dither-cli list-parameters [--json]
  dither-cli image <input> <output> [--preset <id|file.json>] [--algo <Algorithm>] [--palette <id>] [--scale <1..16>] [--spread <0..4>] [--pattern <img.png>]
  dither-cli render-preset <input> <output> --preset <id|file.json> [--pattern <img.png>]
  dither-cli project validate <file.dith|file.undither>
  dither-cli project inspect <file.dith|file.undither>
  dither-cli project migrate <old.undither> [--out <new.dith>] [--dry-run]
  dither-cli validate-project <file.dith|file.undither>
  dither-cli render-project <file.dith|file.undither> <output.png> [--frame <N>] [--input <override.png>]
  dither-cli video <input> <output> [--preset <id|file.json>] [--algo <Algorithm>] [--palette <id>] [--scale <1..16>] [--spread <0..4>] [--format mp4_nvenc|mp4_x264|gif|webp|png_seq] [--crf <0..51>]
  dither-cli test-pattern <output.png> [width] [height] [--preset <id|file.json>] [--algo <Algorithm>] [--palette <id>] [--scale <1..16>] [--spread <0..4>]
  dither-cli export-svg <input> <output.svg> [--mode flow_engraving|contours|stipple|halftone] [--spacing <px>] [--ppi <dpi>]
  dither-cli export-plates <input> <output-dir> [--inks pink_blue_yellow|pink_teal|sunflower_blue_black]
  dither-cli validate-shader <manifest.json>
  dither-cli benchmark [width] [height]
"#
        )
    );
}

struct ParsedOptions {
    config: RenderConfig,
    preset_v2: Option<PresetRecord>,
    has_algo_override: bool,
    has_palette_override: bool,
    has_scale_override: bool,
    has_spread_override: bool,
    pattern_path: Option<String>,
    format: Option<String>,
    crf: Option<u32>,
    frame: u32,
    input_override: Option<String>,
}

fn require_value<'a>(args: &'a [String], i: usize, flag: &str) -> Result<&'a str, String> {
    let val = args
        .get(i + 1)
        .ok_or_else(|| format!("Option '{flag}' requires a value"))?;
    if val.starts_with("--") {
        return Err(format!("Option '{flag}' requires a value (got flag '{val}')"));
    }
    Ok(val.as_str())
}

fn resolve_preset_arg(p: &str) -> Result<(Option<PresetRecord>, Option<RenderConfig>), String> {
    if Path::new(p).exists() {
        let s = std::fs::read_to_string(p).map_err(|e| format!("Read preset '{p}' failed: {e}"))?;
        if let Ok((rec, _warns)) = parse_preset_json(&s) {
            return Ok((Some(rec), None));
        }
        let cfg: RenderConfig =
            serde_json::from_str(&s).map_err(|e| format!("Parse preset JSON '{p}' failed: {e}"))?;
        return Ok((None, Some(cfg)));
    }
    // Check authoritative v2 built-in recipes first (matches full multi-stage chains + single-stage recipes!)
    let v2_list = builtin_preset_records();
    let prefixed = format!("builtin:{p}");
    if let Some(rec) = v2_list
        .into_iter()
        .find(|r| r.preset_id == p || r.preset_id == prefixed)
    {
        return Ok((Some(rec), None));
    }
    if let Some(found) = builtin_style_presets().into_iter().find(|pr| pr.id == p) {
        return Ok((None, Some(found.config)));
    }
    Err(format!("Preset '{p}' not found (file or built-in id)"))
}

fn parse_options(args: &[String], allow_video_opts: bool, allow_project_opts: bool) -> Result<ParsedOptions, String> {
    let mut out = ParsedOptions {
        config: RenderConfig::default(),
        preset_v2: None,
        has_algo_override: false,
        has_palette_override: false,
        has_scale_override: false,
        has_spread_override: false,
        pattern_path: None,
        format: None,
        crf: None,
        frame: 0,
        input_override: None,
    };

    let valid_palettes: Vec<&'static str> = builtin_palettes().into_iter().map(|p| p.id).collect();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "--preset" => {
                let p = require_value(args, i, flag)?;
                let (rec_opt, cfg_opt) = resolve_preset_arg(p)?;
                out.preset_v2 = rec_opt;
                if let Some(c) = cfg_opt {
                    out.config = c;
                }
                i += 2;
            }
            "--algo" => {
                let val = require_value(args, i, flag)?;
                let quoted = format!("\"{val}\"");
                out.config.dither.algorithm = serde_json::from_str(&quoted)
                    .map_err(|_| format!("Unknown algorithm '{val}'. Run `dither-cli list-algorithms`."))?;
                if out.config.dither.algorithm == Algorithm::SpectralPhosphor
                    && out.config.dither.spectral.is_none()
                {
                    out.config.dither.spectral =
                        Some(dither_core::modulation::SpectralSettings::preset_floral_spectral());
                }
                out.has_algo_override = true;
                i += 2;
            }
            "--palette" => {
                let val = require_value(args, i, flag)?;
                if !valid_palettes.iter().any(|id| *id == val) {
                    return Err(format!(
                        "Unknown palette '{val}'. Run `dither-cli list-palettes`."
                    ));
                }
                out.config.palette.source = PaletteSource::Preset;
                out.config.palette.preset_id = val.to_string();
                out.has_palette_override = true;
                i += 2;
            }
            "--scale" => {
                let val = require_value(args, i, flag)?;
                let sc: u32 = val
                    .parse()
                    .map_err(|_| format!("Invalid --scale '{val}': expected integer 1..16"))?;
                if !(1..=16).contains(&sc) {
                    return Err(format!("Invalid --scale '{sc}': must be in range 1..16"));
                }
                out.config.adjust.pixel_scale = sc;
                out.has_scale_override = true;
                i += 2;
            }
            "--spread" => {
                let val = require_value(args, i, flag)?;
                let sp: f32 = val
                    .parse()
                    .map_err(|_| format!("Invalid --spread '{val}': expected finite float"))?;
                if !sp.is_finite() || !(0.0..=4.0).contains(&sp) {
                    return Err(format!("Invalid --spread '{sp}': must be finite in 0.0..4.0"));
                }
                out.config.dither.spread = sp;
                out.has_spread_override = true;
                i += 2;
            }
            "--pattern" => {
                let val = require_value(args, i, flag)?;
                if !Path::new(val).exists() {
                    return Err(format!("Custom pattern file not found: '{val}'"));
                }
                out.pattern_path = Some(val.to_string());
                i += 2;
            }
            "--format" if allow_video_opts => {
                let val = require_value(args, i, flag)?;
                const ALLOWED: &[&str] = &[
                    "mp4_nvenc",
                    "mp4_x264",
                    "mp4_h264_444",
                    "mkv_ffv1",
                    "gif",
                    "webp",
                    "png_seq",
                ];
                if !ALLOWED.contains(&val) {
                    return Err(format!(
                        "Unknown --format '{val}'. Allowed: {}",
                        ALLOWED.join(", ")
                    ));
                }
                out.format = Some(val.to_string());
                i += 2;
            }
            "--crf" if allow_video_opts => {
                let val = require_value(args, i, flag)?;
                let crf: u32 = val
                    .parse()
                    .map_err(|_| format!("Invalid --crf '{val}': expected integer 0..51"))?;
                if crf > 51 {
                    return Err(format!("Invalid --crf '{crf}': must be in range 0..51"));
                }
                out.crf = Some(crf);
                i += 2;
            }
            "--frame" if allow_project_opts => {
                let val = require_value(args, i, flag)?;
                out.frame = val
                    .parse()
                    .map_err(|_| format!("Invalid --frame '{val}': expected non-negative integer"))?;
                i += 2;
            }
            "--input" if allow_project_opts => {
                let val = require_value(args, i, flag)?;
                if !Path::new(val).exists() {
                    return Err(format!("Input override image not found: '{val}'"));
                }
                out.input_override = Some(val.to_string());
                i += 2;
            }
            _ => {
                return Err(format!("Unknown or unexpected argument: '{flag}'"));
            }
        }
    }
    Ok(out)
}

fn load_pattern(opt_path: Option<&str>) -> Result<Option<CustomThresholdPattern>, String> {
    let Some(pp) = opt_path else { return Ok(None); };
    let im = image::open(pp)
        .map_err(|e| format!("Failed to open custom pattern '{pp}': {e}"))?
        .to_rgba8();
    Ok(Some(CustomThresholdPattern::from_rgba(
        im.width(),
        im.height(),
        im.as_raw(),
    )))
}

fn render_rgba_with_options(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    opts: &ParsedOptions,
    pattern: Option<&CustomThresholdPattern>,
) -> (Vec<u8>, u32, u32) {
    if let Some(ref rec) = opts.preset_v2 {
        let mut layers: Vec<EffectLayer> = rec.evaluate_stages_with_macros();
        // Apply explicit CLI overrides onto Dither stages if supplied alongside --preset
        for l in &mut layers {
            if l.kind == EffectKind::Dither {
                let dc = l.dither_config.get_or_insert_with(RenderConfig::default);
                if opts.has_algo_override {
                    dc.dither.algorithm = opts.config.dither.algorithm;
                    if opts.config.dither.algorithm == Algorithm::SpectralPhosphor && dc.dither.spectral.is_none() {
                        dc.dither.spectral = opts.config.dither.spectral.clone();
                    }
                }
                if opts.has_palette_override {
                    dc.palette = opts.config.palette.clone();
                }
                if opts.has_scale_override {
                    dc.adjust.pixel_scale = opts.config.adjust.pixel_scale;
                }
                if opts.has_spread_override {
                    dc.dither.spread = opts.config.dither.spread;
                }
            }
        }
        let ctx = RenderContext::for_frame(0, 30.0, w, h);
        let out = if layers.is_empty() {
            src_rgba.to_vec()
        } else {
            apply_effect_layers_v2(
                src_rgba,
                w,
                h,
                &ctx,
                false,
                &opts.config,
                &layers,
                pattern,
                None,
            )
        };
        (out, w, h)
    } else {
        let pf = process_frame(src_rgba, w, h, &opts.config, 0, pattern);
        (pf.rgba, pf.width, pf.height)
    }
}

fn load_any_project(path: &str) -> Result<LoadedProject, String> {
    load_project_staged(Path::new(path))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_help();
        return;
    }

    match args[1].as_str() {
        "-h" | "--help" | "help" => print_help(),
        "-V" | "--version" | "version" => println!("dither-cli {}", env!("CARGO_PKG_VERSION")),
        "list-algorithms" => {
            println!("Available Dithering Algorithms ({}):", Algorithm::ALL.len());
            for a in Algorithm::ALL {
                let info = a.info();
                println!("  {:28} [{:9}]  {}", info.id, info.category, info.description);
            }
        }
        "list-palettes" => {
            let pals = builtin_palettes();
            println!("Available Built-in Palettes ({}):", pals.len());
            for p in pals {
                println!("  {:18} [{:8}]  {} ({} colors)", p.id, p.category, p.name, p.colors.len());
            }
        }
        "list-presets" => {
            let prs = builtin_preset_records();
            println!("Available Built-in Recipes ({}):", prs.len());
            for p in prs {
                println!(
                    "  {:36}  [{} stage(s)]  {} — {}",
                    p.preset_id,
                    p.stages.len(),
                    p.name,
                    p.description
                );
            }
        }
        "list-effects" => {
            let schemas = build_effect_schemas();
            if args.get(2).map(|s| s.as_str()) == Some("--json") {
                println!("{}", serde_json::to_string_pretty(&schemas).unwrap_or_else(|_| "[]".into()));
            } else if args.len() > 2 {
                eprintln!("Error: Unknown argument '{}'. Use `dither-cli list-effects [--json]`.", args[2]);
                std::process::exit(2);
            } else {
                println!("Available Layered Effects ({}):", schemas.len());
                for s in schemas {
                    println!("  {:24}  [v{}]  {} ({} params)", s.kind, s.renderer_version, s.label, s.params.len());
                }
            }
        }
        "list-parameters" => {
            let algos: Vec<_> = Algorithm::ALL.iter().map(|a| a.info()).collect();
            let schemas = dither_core::registry::cached_effect_schemas();
            let recipes = dither_core::animation::builtin_motion_presets(150, 1);
            let out = serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "algorithms": algos,
                "effect_schemas": schemas,
                "spectral_numeric_ids": dither_core::modulation::ALL_SPECTRAL_NUMERIC_IDS.as_slice(),
                "motion_recipes": recipes,
            });
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".into()));
        }
        "image" | "render-preset" => {
            let is_render_preset = args[1] == "render-preset";
            if args.len() < 4 {
                eprintln!("Usage: dither-cli {} <input> <output> [options]", args[1]);
                std::process::exit(2);
            }
            let input = &args[2];
            let output = &args[3];
            let opts = match parse_options(&args[4..], false, false) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(2);
                }
            };
            if is_render_preset && opts.preset_v2.is_none() {
                eprintln!("Error: `render-preset` requires --preset <id|file.json>");
                std::process::exit(2);
            }
            let pattern = match load_pattern(opts.pattern_path.as_deref()) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(2);
                }
            };

            let img = image::open(input)
                .unwrap_or_else(|e| {
                    eprintln!("Failed to open '{input}': {e}");
                    std::process::exit(1);
                })
                .to_rgba8();

            let t0 = Instant::now();
            let (rgba, ow, oh) = render_rgba_with_options(img.as_raw(), img.width(), img.height(), &opts, pattern.as_ref());
            let dt = t0.elapsed().as_secs_f32() * 1000.0;

            let out_img = image::RgbaImage::from_raw(ow, oh, rgba).unwrap_or_else(|| {
                eprintln!("Internal error: output RGBA buffer size mismatch");
                std::process::exit(1);
            });
            out_img.save(output).unwrap_or_else(|e| {
                eprintln!("Failed to save '{output}': {e}");
                std::process::exit(1);
            });
            println!("Rendered '{input}' ({ow}x{oh}) in {dt:.1} ms -> '{output}'");
        }
        "project" => {
            if args.len() < 4 {
                eprintln!("Usage: dither-cli project <validate|inspect|migrate> <file> [--out <dest.dith>] [--dry-run]");
                std::process::exit(2);
            }
            let sub = args[2].as_str();
            let target = args[3].as_str();
            match sub {
                "validate" | "inspect" => match load_any_project(target) {
                    Ok(loaded) => {
                        let pf = &loaded.project;
                        let summary = serde_json::json!({
                            "ok": true,
                            "format": pf.format,
                            "schema_version": pf.schema_version,
                            "source_format": loaded.source_format,
                            "migrated_from_version": loaded.migrated_from_version,
                            "project_id": pf.project_id,
                            "title": pf.title,
                            "revision": pf.revision,
                            "workspace_tab": pf.workspace_tab,
                            "width": pf.nle.width,
                            "height": pf.nle.height,
                            "fps": pf.nle.fps,
                            "assets": pf.nle.assets.len(),
                            "compositions": pf.nle.compositions.len(),
                            "video_tracks": pf.nle.tracks.len(),
                            "audio_tracks": pf.nle.audio_tracks.len(),
                            "video_fx_layers": pf.nle.effect_layers.len(),
                            "image_fx_layers": pf.nle.image_effect_layers.len(),
                            "has_image_doc": pf.nle.image_doc.is_some(),
                            "missing_media": loaded.missing_media,
                            "warnings": loaded.warnings,
                        });
                        println!("{}", serde_json::to_string_pretty(&summary).unwrap());
                    }
                    Err(e) => {
                        eprintln!("Project {sub} failed: {e}");
                        std::process::exit(1);
                    }
                },
                "migrate" => {
                    let mut out_path: Option<String> = None;
                    let mut dry_run = false;
                    let mut idx = 4;
                    while idx < args.len() {
                        match args[idx].as_str() {
                            "--out" => {
                                let v = match require_value(&args, idx, "--out") {
                                    Ok(s) => s,
                                    Err(e) => { eprintln!("Error: {e}"); std::process::exit(2); }
                                };
                                out_path = Some(v.to_string());
                                idx += 2;
                            }
                            "--dry-run" => {
                                dry_run = true;
                                idx += 1;
                            }
                            other => {
                                eprintln!("Unknown flag '{other}'");
                                std::process::exit(2);
                            }
                        }
                    }
                    match load_any_project(target) {
                        Ok(loaded) => {
                            let dest = out_path.unwrap_or_else(|| {
                                let p = Path::new(target);
                                p.with_extension("dith").display().to_string()
                            });
                            if dry_run {
                                let rep = serde_json::json!({
                                    "ok": true,
                                    "dry_run": true,
                                    "source": target,
                                    "destination": dest,
                                    "source_format": loaded.source_format,
                                    "migrated_from_version": loaded.migrated_from_version,
                                    "warnings": loaded.warnings,
                                    "missing_media_count": loaded.missing_media.len(),
                                });
                                println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                            } else {
                                match save_dith_atomic(Path::new(&dest), &loaded.project) {
                                    Ok(receipt) => {
                                        let rep = serde_json::json!({
                                            "ok": true,
                                            "source": target,
                                            "destination": receipt.path,
                                            "bytes": receipt.bytes,
                                            "source_format": loaded.source_format,
                                            "migrated_from_version": loaded.migrated_from_version,
                                            "warnings": loaded.warnings,
                                        });
                                        println!("{}", serde_json::to_string_pretty(&rep).unwrap());
                                    }
                                    Err(e) => {
                                        eprintln!("Migration write failed: {e}");
                                        std::process::exit(1);
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("Migration load failed: {e}");
                            std::process::exit(1);
                        }
                    }
                }
                other => {
                    eprintln!("Unknown project subcommand '{other}'. Expected: validate | inspect | migrate");
                    std::process::exit(2);
                }
            }
        }
        "validate-project" => {
            if args.len() != 3 {
                eprintln!("Usage: dither-cli validate-project <file.dith|file.undither>");
                std::process::exit(2);
            }
            match load_any_project(&args[2]) {
                Ok(loaded) => {
                    let pf = &loaded.project;
                    let summary = serde_json::json!({
                        "ok": true,
                        "format": pf.format,
                        "schema_version": pf.schema_version,
                        "source_format": loaded.source_format,
                        "workspace_tab": pf.workspace_tab,
                        "width": pf.nle.width,
                        "height": pf.nle.height,
                        "fps": pf.nle.fps,
                        "assets": pf.nle.assets.len(),
                        "compositions": pf.nle.compositions.len(),
                        "video_tracks": pf.nle.tracks.len(),
                        "audio_tracks": pf.nle.audio_tracks.len(),
                        "video_fx_layers": pf.nle.effect_layers.len(),
                        "image_fx_layers": pf.nle.image_effect_layers.len(),
                        "has_image_doc": pf.nle.image_doc.is_some(),
                        "image_doc_enabled": pf.nle.image_doc_enabled,
                        "missing_media": loaded.missing_media.len(),
                    });
                    println!("{}", serde_json::to_string_pretty(&summary).unwrap());
                }
                Err(e) => {
                    eprintln!("Validation failed: {e}");
                    std::process::exit(1);
                }
            }
        }
        "render-project" => {
            if args.len() < 4 {
                eprintln!("Usage: dither-cli render-project <file.dith|file.undither> <output.png> [--frame N] [--input img.png]");
                std::process::exit(2);
            }
            let proj_path = &args[2];
            let out_path = &args[3];
            let opts = match parse_options(&args[4..], false, true) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(2);
                }
            };
            let loaded = match load_any_project(proj_path) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
            };
            let pf = loaded.project;
            let t0 = Instant::now();
            let (rgba, ow, oh) = if pf.workspace_tab == "video" && pf.nle.has_clips() {
                let mut vcache = HashMap::new();
                let mut icache = HashMap::new();
                let mut streams = HashMap::new();
                let proj_rate = pf.nle.project_rate();
                let proj_fps = proj_rate.to_f64();
                let marker_times: Vec<f64> = pf
                    .nle
                    .markers
                    .iter()
                    .map(|m| RationalTime::from_frames(m.frame as i64, proj_rate).to_seconds())
                    .collect();
                let (raw, cw, ch) = composite_nle_frame_full(
                    &pf.nle,
                    opts.frame,
                    0,
                    &pf.image_config,
                    None,
                    &mut vcache,
                    &mut icache,
                    &mut streams,
                    None,
                    None,
                );
                let ctx = RenderContext::for_frame(opts.frame, proj_fps, cw, ch);
                let out = apply_effect_layers_v2_driven(
                    &raw,
                    cw,
                    ch,
                    &ctx,
                    true,
                    &pf.image_config,
                    &pf.nle.effect_layers,
                    None,
                    None,
                    &pf.nle.procedural_drivers,
                    pf.nle.project_seed,
                    None,
                    &marker_times,
                );
                (out, cw, ch)
            } else {
                let src_path = opts
                    .input_override
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        if !pf.image_source_path.is_empty() && Path::new(&pf.image_source_path).exists() {
                            Some(pf.image_source_path.as_str())
                        } else {
                            None
                        }
                    });
                let (src_rgba, sw, sh) = if let Some(sp) = src_path {
                    let im = image::open(sp)
                        .unwrap_or_else(|e| {
                            eprintln!("Failed to open source image '{sp}': {e}");
                            std::process::exit(1);
                        })
                        .to_rgba8();
                    let w = im.width();
                    let h = im.height();
                    (im.into_raw(), w, h)
                } else {
                    (generate_test_image(960, 640), 960, 640)
                };
                if pf.nle.image_doc_enabled && pf.nle.image_doc.is_some() {
                    let mut icache = HashMap::new();
                    let doc = pf.nle.image_doc.as_ref().unwrap();
                    let comp_lookup: HashMap<String, &ImageDocument> = pf
                        .nle
                        .compositions
                        .iter()
                        .map(|c| (c.comp_id.clone(), c))
                        .collect();
                    let fps = doc.timing.as_ref().map(|t| t.fps()).unwrap_or(pf.nle.fps);
                    let cw = if doc.canvas_width > 0 { doc.canvas_width } else { sw };
                    let ch = if doc.canvas_height > 0 { doc.canvas_height } else { sh };
                    let ctx = RenderContext::for_frame(opts.frame, fps, cw, ch);
                    render_image_document_ex(
                        doc,
                        &src_rgba,
                        sw,
                        sh,
                        &pf.image_config,
                        &ctx,
                        doc.timing.is_some() || opts.frame > 0,
                        true,
                        &comp_lookup,
                        None,
                        &mut icache,
                        None,
                        0,
                    )
                } else if pf.nle.image_stack_mode == ImageStackMode::ExplicitStack {
                    if pf.nle.image_effect_layers.is_empty() {
                        (src_rgba, sw, sh)
                    } else {
                        let ctx = RenderContext::for_frame(opts.frame, pf.nle.fps.max(1.0), sw, sh);
                        let out = apply_effect_layers_v2(
                            &src_rgba,
                            sw,
                            sh,
                            &ctx,
                            opts.frame > 0,
                            &pf.image_config,
                            &pf.nle.image_effect_layers,
                            None,
                            None,
                        );
                        (out, sw, sh)
                    }
                } else if !pf.nle.image_effect_layers.is_empty() {
                    let ctx = RenderContext::for_frame(opts.frame, pf.nle.fps.max(1.0), sw, sh);
                    let out = apply_effect_layers_v2(
                        &src_rgba,
                        sw,
                        sh,
                        &ctx,
                        opts.frame > 0,
                        &pf.image_config,
                        &pf.nle.image_effect_layers,
                        None,
                        None,
                    );
                    (out, sw, sh)
                } else {
                    let out = process_frame(&src_rgba, sw, sh, &pf.image_config, opts.frame, None);
                    (out.rgba, out.width, out.height)
                }
            };
            let dt = t0.elapsed().as_secs_f32() * 1000.0;
            let out_img = image::RgbaImage::from_raw(ow, oh, rgba).unwrap_or_else(|| {
                eprintln!("Internal error: output RGBA buffer size mismatch");
                std::process::exit(1);
            });
            out_img.save(out_path).unwrap_or_else(|e| {
                eprintln!("Failed to save '{out_path}': {e}");
                std::process::exit(1);
            });
            println!("Rendered project '{proj_path}' ({ow}x{oh}) in {dt:.1} ms -> '{out_path}'");
        }
        "video" => {
            if args.len() < 4 {
                eprintln!("Usage: dither-cli video <input> <output> [options]");
                std::process::exit(2);
            }
            let input = &args[2];
            let output = &args[3];
            let opts_parsed = match parse_options(&args[4..], true, false) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(2);
                }
            };
            let pattern = match load_pattern(opts_parsed.pattern_path.as_deref()) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(2);
                }
            };
            let info = probe_video(input).unwrap_or_else(|e| {
                eprintln!("Video probe error: {e}");
                std::process::exit(1);
            });
            let mut vopts = VideoExportOptions::default();
            vopts.output_path = output.clone();
            if let Some(fmt) = opts_parsed.format {
                vopts.format = fmt;
            }
            if let Some(crf) = opts_parsed.crf {
                vopts.crf = crf;
            }
            let cancel = AtomicBool::new(false);
            let cur = AtomicU32::new(0);
            let tot = AtomicU32::new(info.total_frames);
            let t0 = Instant::now();
            println!(
                "Rendering video '{}' ({}x{} @ {:.2} fps, {} frames) -> '{}' [{}]...",
                input, info.width, info.height, info.fps, info.total_frames, output, vopts.format
            );
            let render_res = if let Some(ref rec) = opts_parsed.preset_v2 {
                // Full multi-stage preset video export via NLE pipeline!
                let mut proj = NleProject::default();
                let mut vcache = HashMap::new();
                let mut icache = HashMap::new();
                if let Err(e) = proj.add_clip_from_path(0, input, 0, &mut vcache, &mut icache) {
                    Err(e)
                } else {
                    proj.effect_layers = rec.evaluate_stages_with_macros();
                    for l in &mut proj.effect_layers {
                        if l.kind == dither_core::nle::EffectKind::Dither {
                            let dcfg = l.dither_config.get_or_insert_with(|| opts_parsed.config.clone());
                            if opts_parsed.has_algo_override {
                                dcfg.dither.algorithm = opts_parsed.config.dither.algorithm;
                            }
                            if opts_parsed.has_palette_override {
                                dcfg.palette = opts_parsed.config.palette.clone();
                            }
                            if opts_parsed.has_scale_override {
                                dcfg.adjust.pixel_scale = opts_parsed.config.adjust.pixel_scale;
                            }
                            if opts_parsed.has_spread_override {
                                dcfg.dither.spread = opts_parsed.config.dither.spread;
                            }
                        }
                    }
                    dither_core::video::render_nle_video_sync(
                        &proj,
                        &opts_parsed.config,
                        &vopts,
                        pattern.as_ref(),
                        &cancel,
                        &cur,
                        &tot,
                    )
                }
            } else {
                render_video_sync(&info, &opts_parsed.config, &vopts, pattern.as_ref(), &cancel, &cur, &tot)
            };
            if let Err(e) = render_res {
                eprintln!("Video render error: {e}");
                std::process::exit(1);
            }
            let secs = t0.elapsed().as_secs_f32().max(0.01);
            let done = cur.load(Ordering::Relaxed);
            println!("Done: {} frames in {:.2}s ({:.1} fps) -> '{}'", done, secs, done as f32 / secs, output);
        }
        "test-pattern" => {
            if args.len() < 3 {
                eprintln!("Usage: dither-cli test-pattern <output.png> [w] [h] [options]");
                std::process::exit(2);
            }
            let output = &args[2];
            let mut idx = 3;
            let mut w: u32 = 960;
            let mut h: u32 = 640;
            if idx < args.len() && !args[idx].starts_with("--") {
                w = args[idx].parse().unwrap_or_else(|_| {
                    eprintln!("Error: Invalid width '{}'", args[idx]);
                    std::process::exit(2);
                });
                idx += 1;
            }
            if idx < args.len() && !args[idx].starts_with("--") {
                h = args[idx].parse().unwrap_or_else(|_| {
                    eprintln!("Error: Invalid height '{}'", args[idx]);
                    std::process::exit(2);
                });
                idx += 1;
            }
            if w == 0 || h == 0 || w > 8192 || h > 8192 {
                eprintln!("Error: Invalid dimensions {}x{} (must be 1..8192)", w, h);
                std::process::exit(2);
            }
            let opts = match parse_options(&args[idx..], false, false) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(2);
                }
            };
            let pattern = match load_pattern(opts.pattern_path.as_deref()) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(2);
                }
            };
            let raw = generate_test_image(w, h);
            let (rgba, ow, oh) = render_rgba_with_options(&raw, w, h, &opts, pattern.as_ref());
            let out_img = image::RgbaImage::from_raw(ow, oh, rgba).unwrap();
            out_img.save(output).unwrap_or_else(|e| {
                eprintln!("Failed to save '{output}': {e}");
                std::process::exit(1);
            });
            println!("Saved {ow}x{oh} test pattern -> '{output}'");
        }
        "export-svg" => {
            if args.len() < 4 {
                eprintln!("Usage: dither-cli export-svg <input> <output.svg> [--mode flow_engraving|contours|stipple|halftone] [--spacing <px>] [--ppi <dpi>]");
                std::process::exit(2);
            }
            let inp = &args[2];
            let outp = &args[3];
            let mut opts = dither_core::vector_export::SvgExportOptions::default();
            let mut i = 4usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--mode" => {
                        let v = require_value(&args, i, "--mode").unwrap_or_else(|e| { eprintln!("Error: {e}"); std::process::exit(2); });
                        opts.mode = v.into();
                        i += 2;
                    }
                    "--spacing" => {
                        let v = require_value(&args, i, "--spacing").unwrap_or_else(|e| { eprintln!("Error: {e}"); std::process::exit(2); });
                        let parsed: f32 = v.parse().unwrap_or(f32::NAN);
                        if !parsed.is_finite() || parsed <= 0.0 {
                            eprintln!("Error: Invalid --spacing '{v}'");
                            std::process::exit(2);
                        }
                        opts.spacing = parsed;
                        i += 2;
                    }
                    "--ppi" => {
                        let v = require_value(&args, i, "--ppi").unwrap_or_else(|e| { eprintln!("Error: {e}"); std::process::exit(2); });
                        let parsed: f32 = v.parse().unwrap_or(f32::NAN);
                        if !parsed.is_finite() || parsed <= 0.0 {
                            eprintln!("Error: Invalid --ppi '{v}'");
                            std::process::exit(2);
                        }
                        opts.ppi = parsed;
                        i += 2;
                    }
                    other => {
                        eprintln!("Error: Unknown argument '{other}' for export-svg");
                        std::process::exit(2);
                    }
                }
            }
            let img = image::open(inp).unwrap_or_else(|e| { eprintln!("Failed to open '{inp}': {e}"); std::process::exit(1); }).to_rgba8();
            let (w, h) = img.dimensions();
            match dither_core::vector_export::export_svg_file(img.as_raw(), w, h, Path::new(outp), &opts) {
                Ok(rep) => println!("Exported SVG ({}, {} primitives, {:.1}x{:.1}mm) -> '{}'", rep.mode, rep.primitive_count, rep.width_mm, rep.height_mm, rep.path),
                Err(e) => { eprintln!("Error: {e}"); std::process::exit(1); }
            }
        }
        "export-plates" => {
            if args.len() < 4 {
                eprintln!("Usage: dither-cli export-plates <input> <output-dir> [--inks pink_blue_yellow|pink_teal|sunflower_blue_black]");
                std::process::exit(2);
            }
            let inp = &args[2];
            let outd = &args[3];
            let mut inks = "pink_blue_yellow".to_string();
            let mut i = 4usize;
            while i < args.len() {
                if args[i] == "--inks" {
                    let v = require_value(&args, i, "--inks").unwrap_or_else(|e| { eprintln!("Error: {e}"); std::process::exit(2); });
                    if !matches!(v, "pink_blue_yellow" | "pink_teal" | "sunflower_blue_black") {
                        eprintln!("Error: Unsupported --inks '{v}'");
                        std::process::exit(2);
                    }
                    inks = v.into();
                    i += 2;
                } else {
                    eprintln!("Error: Unknown argument '{}' for export-plates", args[i]);
                    std::process::exit(2);
                }
            }
            let img = image::open(inp).unwrap_or_else(|e| { eprintln!("Failed to open '{inp}': {e}"); std::process::exit(1); }).to_rgba8();
            let (w, h) = img.dimensions();
            match dither_core::vector_export::export_riso_plates_dir(img.as_raw(), w, h, Path::new(outd), &inks, 5.0) {
                Ok(files) => println!("Exported {} Risograph plates to '{outd}'", files.len()),
                Err(e) => { eprintln!("Error: {e}"); std::process::exit(1); }
            }
        }
        "validate-shader" => {
            if args.len() < 3 {
                eprintln!("Usage: dither-cli validate-shader <manifest.json>");
                std::process::exit(2);
            }
            let raw = std::fs::read_to_string(&args[2]).unwrap_or_else(|e| { eprintln!("Error: {e}"); std::process::exit(1); });
            let rep = dither_core::graph::validate_custom_shader_package_json(&raw);
            println!("{}", serde_json::to_string_pretty(&rep).unwrap());
            if !rep.valid { std::process::exit(1); }
        }
        "benchmark" => {
            let mut w: u32 = 1280;
            let mut h: u32 = 720;
            if let Some(s) = args.get(2) {
                w = s.parse().unwrap_or_else(|_| {
                    eprintln!("Error: Invalid width '{s}'");
                    std::process::exit(2);
                });
            }
            if let Some(s) = args.get(3) {
                h = s.parse().unwrap_or_else(|_| {
                    eprintln!("Error: Invalid height '{s}'");
                    std::process::exit(2);
                });
            }
            if args.len() > 4 {
                eprintln!("Error: Unexpected argument '{}'", args[4]);
                std::process::exit(2);
            }
            if w == 0 || h == 0 || w > 8192 || h > 8192 {
                eprintln!("Error: Invalid dimensions {}x{} (must be 1..8192)", w, h);
                std::process::exit(2);
            }
            let raw = generate_test_image(w, h);
            println!("Benchmarking all {} algorithms at {}x{} (PICO-8 OkLab):", Algorithm::ALL.len(), w, h);
            for &algo in Algorithm::ALL {
                let mut cfg = RenderConfig::default();
                cfg.dither.algorithm = algo;
                let t0 = Instant::now();
                let _ = process_frame(&raw, w, h, &cfg, 0, None);
                let ms = t0.elapsed().as_secs_f32() * 1000.0;
                println!("  {:28}  {:6.1} ms  ({:5.1} fps)", algo.info().id, ms, 1000.0 / ms.max(0.01));
            }
        }
        unknown => {
            eprintln!("Error: Unknown command '{unknown}'. Run `dither-cli --help` for usage.");
            std::process::exit(2);
        }
    }
}
