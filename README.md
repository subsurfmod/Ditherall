<p align="center">
  <img src="love-ui/assets/icon.png" alt="Undithered" width="220" />
</p>

<h1 align="center">Undithered</h1>

<p align="center">
  <strong>High-performance Rust + LÖVE2D image dithering, signal-processing, and multi-track video editing studio.</strong>
</p>

---

## Features

### Workspaces & Visual Gallery
- **Decoupled `IMAGE` & `VIDEO` Workspaces**: Edit still images and multi-track video timelines independently — video projects start clean/undithered until you add a Dither layer onto the timeline.
- **Live `DITHER EFFECTS` Gallery**: Full-canvas visual browser rendering all **51 algorithms** live on the default studio test image, filterable by category (`Ordered`, `Diffusion`, `Halftone & Print`, `Signal & FX`) with 1-click apply.
- **Projects (`.undither`)**: `New`, `Open`, and `Save` full project files with built-in aspect ratio templates (`16:9 HD`, `720p`, `9:16 Vertical`, `1:1 Square`, `4:3 Retro CRT`, `4:5 Social`, `21:9 Cinema`, `640×360 Pixel Canvas`).

### 51 Dithering, Signal & Generative Modes
- **Ordered & Blue Noise (15)**: 64×64 Void-and-Cluster Blue Noise, Temporal R2 Blue Noise, Bayer 2×2 / 4×4 / 8×8 / 16×16, Clustered Dot 4×4 & 8×8, Diagonal / Horizontal / Vertical / Crosshatch matrices, Interleaved Gradient Noise, Custom Pattern Tile, Nearest Quantize.
- **Error Diffusion (16)**: Floyd-Steinberg, False Floyd-Steinberg, Jarvis-Judice-Ninke, Stucki, Atkinson, Burkes, Sierra, Sierra Two-Row, Sierra Lite, Stevenson-Arce, Fan, Shiau-Fan 4 & 5, Ostromoukhov, Zhou-Fang, Stochastic Error Diffusion — with serpentine scanning and error strength controls.
- **Halftone, Print & Stipple (10)**: Riemersma Hilbert curve, White Noise 2D, Halftone Screen, CMYK 4-Plate Halftone (`15° / 75° / 0° / 45°`), Knuth Dot Diffusion, 2×2 & 3×3 Patterning, ASCII 8×8 Glyph Mosaic, Variable-Width Line Engraving (parallel/angled/concentric), Voronoi / Stippling.
- **Signal, Analog & Temporal (10)**: Modulation Wave (scanline threshold, UV warp, vertical phosphor contour), Rutt/Etra 3D Scanline Displacement, Chroma / Luma Delay (VHS YUV bleed), FM / AM Radio Waveform, Pixel Sorting, JPEG / DCT 8×8 Block Quantization, Bit-Plane & Bitwise XOR/AND, Reaction-Diffusion (Gray-Scott Turing patterns), Datamosh Optical Flow Smear, Slit-Scan Time Displacement (48-frame ring buffer).

### Multi-Track Video NLE & 27 Keyframeable FX Layers
- **Timeline Editing**: Add/delete video tracks (`V1, V2, ...`), add video or still image clips (still images extend to any duration via edge drag or Clip Inspector), drag clips horizontally & across tracks, split (`S`), delete, ripple delete, crop, scale, pan, speed, reverse, fades, and blend modes.
- **27 Layered Video Effects + Keyframes**: Stack, reorder, blend, and keyframe (`Linear`, `EaseIn`, `EaseOut`, `EaseInOut`, `Step`) standalone **Bloom Glow**, independent **Dither Engine** layers, Glitch Slice, VHS Warp, CRT & Scanlines, Chromatic Shift, Pixelate, Color Grade, Duotone Remap, Sobel Ink Edge, Blur, Sharpen, Vignette, Film Grain, Transform & Crop, plus all modular Signal/Generative/Temporal passes.
- **21 Built-in Presets & Multi-Pass Chains**: Includes **`Phosphor Modulation`**, **`1-Bit Retro Print`**, **`Broken Broadcast`**, **`Liquid Data`**, **`Phosphor Rutt/Etra`**, `1-Bit Statue / Noid`, `Crimson Noir`, `Red & Blue Duotone`, `Game Boy`, `Vaporwave`, and more.
- **Custom Colors & Palettes**: Inline swatch editor (`B&W`, `Red/Blu`, `B/W/Red`, arbitrary custom RGB palettes), Median-Cut & OkLab K-Means palette extraction, 30+ built-in palettes, `.gpl` / `.hex` / `.pal` import & `.gpl` export, and a cached O(1) RGB555 lookup table in OkLab / CIELAB / Linear / sRGB / Redmean.
- **Flexible Resolution, Framerate & Hardware Export**: Edit project resolution and FPS live anytime, and override export resolution & framerate (`MP4 h264_nvenc`, `MP4 libx264`, `GIF`, `WebP`, `PNG sequence`).

---

## Quick Start

### Requirements
- **Rust** (`cargo`, `rustc`)
- **LÖVE 11.5** (`love`)
- **FFmpeg / ffprobe** (for video decoding & export; `h264_nvenc` supported on NVIDIA GPUs)
- **zenity** (native Linux file dialogs)

### Build & Run
```bash
git clone https://github.com/subsurfmod/Undithered.git
cd Undithered
./run.sh
```

Rebuild the Rust core after code changes:
```bash
./run.sh --rebuild
```

### Headless CLI
```bash
./rust-core/target/release/dither-cli benchmark 640 360
./rust-core/target/release/dither-cli image input.png output.png --algo Bayer4 --palette mono_1bit
```

### Shortcuts
| Key | Action |
|---|---|
| `Ctrl+N` / `Ctrl+Shift+O` / `Ctrl+Shift+S` | New / Open / Save `.undither` project |
| `Ctrl+O` / `Ctrl+S` | Add media / Save image or project |
| `Ctrl+1` / `Ctrl+2` | Switch `IMAGE` / `VIDEO` workspace |
| `Space` / `,` / `.` | Play-Pause / Step -1f / Step +1f |
| `S` / `Delete` | Split clip at playhead / Delete clip |
| `[` / `]` | Cycle dithering algorithm |
| `C` / `H` / `F` | Split compare / Histogram / Fit canvas |

---

## Credits

- **[Krita](https://github.com/kde/krita)** — Reference inspiration for ordered dithering math, 64×64 void-and-cluster blue noise mask, bit-interleaved Bayer matrices, and palettization modes.
- **[Shotcut](https://github.com/mltframework/shotcut)** — Architectural inspiration for the multi-track NLE timeline, attached effect-layer stack, and keyframe model.
