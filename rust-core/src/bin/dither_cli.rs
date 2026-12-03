//! Standalone high-performance DitherStudio CLI (`dither-cli`)
//! Lets you reuse presets saved from the Love2D Studio UI inside external
//! build pipelines, batch scripts, or other projects!

use dither_core::config::{builtin_style_presets, Algorithm, RenderConfig};
use dither_core::effects::generate_test_image;
use dither_core::krita::CustomThresholdPattern;
use dither_core::palette::builtin_palettes;
use dither_core::pipeline::process_frame;
use dither_core::video::{probe_video, render_video_sync, VideoExportOptions};
use std::env;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Instant;

fn print_help() {
    println!(
        r#"DitherStudio CLI (Rust Core + Krita KisDitherMaths)

USAGE:
  dither-cli list-algorithms
  dither-cli list-palettes
  dither-cli list-presets
  dither-cli image <input> <output> [--preset <id|file.json>] [--algo <Algorithm>] [--palette <id>] [--scale <1..16>]
  dither-cli video <input> <output> [--preset <id|file.json>] [--algo <Algorithm>] [--palette <id>] [--format mp4_nvenc|mp4_x264|gif|webp|png_seq] [--crf <18>]
  dither-cli test-pattern <output.png> [width] [height] [--preset <id|file.json>]
  dither-cli benchmark [width] [height]
"#
    );
}

fn load_config_from_args(args: &[String]) -> Result<RenderConfig, String> {
    let mut cfg = RenderConfig::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--preset" if i + 1 < args.len() => {
                let p = &args[i + 1];
                if Path::new(p).exists() {
                    let s = std::fs::read_to_string(p).map_err(|e| format!("Read preset failed: {e}"))?;
                    cfg = serde_json::from_str(&s).map_err(|e| format!("Parse preset JSON failed: {e}"))?;
                } else if let Some(found) = builtin_style_presets().into_iter().find(|pr| pr.id == *p) {
                    cfg = found.config;
                } else {
                    return Err(format!("Preset '{}' not found (file or built-in id)", p));
                }
                i += 2;
            }
            "--algo" if i + 1 < args.len() => {
                let quoted = format!("\"{}\"", args[i + 1]);
                cfg.dither.algorithm = serde_json::from_str(&quoted)
                    .map_err(|_| format!("Unknown algorithm '{}'. Run `dither-cli list-algorithms`.", args[i + 1]))?;
                i += 2;
            }
            "--palette" if i + 1 < args.len() => {
                cfg.palette.source = dither_core::config::PaletteSource::Preset;
                cfg.palette.preset_id = args[i + 1].clone();
                i += 2;
            }
            "--scale" if i + 1 < args.len() => {
                cfg.adjust.pixel_scale = args[i + 1].parse().unwrap_or(1).clamp(1, 16);
                i += 2;
            }
            "--spread" if i + 1 < args.len() => {
                cfg.dither.spread = args[i + 1].parse().unwrap_or(0.45);
                i += 2;
            }
            _ => i += 1,
        }
    }
    Ok(cfg)
}

fn find_opt(args: &[String], flag: &str) -> Option<String> {
    for w in args.windows(2) {
        if w[0] == flag {
            return Some(w[1].clone());
        }
    }
    None
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_help();
        return;
    }

    match args[1].as_str() {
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
            let prs = builtin_style_presets();
            println!("Available Built-in Style Presets ({}):", prs.len());
            for p in prs {
                println!("  {:22}  {} — {}", p.id, p.name, p.description);
            }
        }
        "image" => {
            if args.len() < 4 {
                eprintln!("Usage: dither-cli image <input> <output> [options]");
                std::process::exit(1);
            }
            let input = &args[2];
            let output = &args[3];
            let cfg = match load_config_from_args(&args[4..]) {
                Ok(c) => c,
                Err(e) => { eprintln!("Error: {e}"); std::process::exit(1); }
            };
            let pattern: Option<CustomThresholdPattern> = find_opt(&args[4..], "--pattern").and_then(|pp| {
                image::open(&pp).ok().map(|im| {
                    let rgba = im.to_rgba8();
                    CustomThresholdPattern::from_rgba(rgba.width(), rgba.height(), rgba.as_raw())
                })
            });

            let img = image::open(input).unwrap_or_else(|e| {
                eprintln!("Failed to open '{}': {}", input, e);
                std::process::exit(1);
            }).to_rgba8();

            let t0 = Instant::now();
            let pf = process_frame(img.as_raw(), img.width(), img.height(), &cfg, 0, pattern.as_ref());
            let dt = t0.elapsed().as_secs_f32() * 1000.0;

            let out_img = image::RgbaImage::from_raw(pf.width, pf.height, pf.rgba).unwrap();
            out_img.save(output).unwrap_or_else(|e| {
                eprintln!("Failed to save '{}': {}", output, e);
                std::process::exit(1);
            });
            println!("Rendered '{}' ({}x{}) in {:.1} ms -> '{}'", input, pf.width, pf.height, dt, output);
        }
        "video" => {
            if args.len() < 4 {
                eprintln!("Usage: dither-cli video <input> <output> [options]");
                std::process::exit(1);
            }
            let input = &args[2];
            let output = &args[3];
            let cfg = match load_config_from_args(&args[4..]) {
                Ok(c) => c,
                Err(e) => { eprintln!("Error: {e}"); std::process::exit(1); }
            };
            let info = probe_video(input).unwrap_or_else(|e| {
                eprintln!("Video probe error: {e}");
                std::process::exit(1);
            });
            let mut opts = VideoExportOptions::default();
            opts.output_path = output.clone();
            if let Some(fmt) = find_opt(&args[4..], "--format") {
                opts.format = fmt;
            }
            if let Some(crf) = find_opt(&args[4..], "--crf").and_then(|s| s.parse().ok()) {
                opts.crf = crf;
            }
            let cancel = AtomicBool::new(false);
            let cur = AtomicU32::new(0);
            let tot = AtomicU32::new(info.total_frames);
            let t0 = Instant::now();
            println!("Rendering video '{}' ({}x{} @ {:.2} fps, {} frames) -> '{}' [{}]...",
                input, info.width, info.height, info.fps, info.total_frames, output, opts.format);
            if let Err(e) = render_video_sync(&info, &cfg, &opts, None, &cancel, &cur, &tot) {
                eprintln!("Video render error: {e}");
                std::process::exit(1);
            }
            let secs = t0.elapsed().as_secs_f32().max(0.01);
            let done = cur.load(Ordering::Relaxed);
            println!("Done: {} frames in {:.2}s ({:.1} fps) -> '{}'", done, secs, done as f32 / secs, output);
        }
        "test-pattern" => {
            if args.len() < 3 {
                eprintln!("Usage: dither-cli test-pattern <output.png> [w] [h]");
                std::process::exit(1);
            }
            let output = &args[2];
            let w: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(960);
            let h: u32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(640);
            let cfg = load_config_from_args(&args[3..]).unwrap_or_default();
            let raw = generate_test_image(w, h);
            let pf = process_frame(&raw, w, h, &cfg, 0, None);
            let out_img = image::RgbaImage::from_raw(pf.width, pf.height, pf.rgba).unwrap();
            out_img.save(output).expect("save failed");
            println!("Saved {}x{} test pattern -> '{}'", pf.width, pf.height, output);
        }
        "benchmark" => {
            let w: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(1280);
            let h: u32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(720);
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
        _ => print_help(),
    }
}
