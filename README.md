<p align="center">
  <img src="love-ui/assets/icon.png" alt="Undithered" width="220" />
</p>

<h1 align="center">Undithered</h1>

<p align="center">
  <strong>Non-destructive Rust + LÖVE2D dithering, spectral phosphor synthesis, signal-processing, and multi-track video editing studio.</strong>
</p>

---

## Features

### Four Unified Workspaces + Visual Gallery
- **`IMAGE` Workspace (Non-Destructive Layers & FX Stack)**: Edit single images or multi-layer compositions (`Media`, `Text`, `Solid`, `Gradient`, `Generator`, `Adjustment`, `Group`) with W3C linear-light premultiplied compositing, per-layer FX stacks, Master FX, per-layer masks (`LumaRange`, `Ellipse`, `Rectangle`), independent palettes per Dither pass, and live diagnostic Scopes (`Histogram`, `Luma Waveform`, `RGB Parade`, `Vectorscope`).
- **`VIDEO` Workspace (Multi-Track NLE)**: Rational-time multi-track video (`V1..Vn`) and 48 kHz audio (`A1..An` with waveform peaks, mute/solo/lock/pan/equal-power fades), Clip / Track / Adjustment / Master FX scopes, SMPTE drop-frame & non-drop-frame timecode, markers, work-area In/Out ranges, 10 timed two-input transitions (including monotonic `Ordered Bayer Dissolve`, `Palette Morph`, `Pixel Dissolve`, `Signal Tear`, `Datamosh Bridge`, `Halftone Wipe`, `CRT Power Cycle`), and professional NLE edit tools (`Split`, `Ripple`, `Roll`, `Slip`, `Slide`, `Insert`, `Overwrite`, `Lift/Extract`, `Rate Stretch`, `Freeze Frame`).
- **`PRESET LAB` (Editable Versioned Recipes & Macros)**: Every built-in and user preset opens as an inspectable multi-pass `.undither-preset.json` (v2) recipe. Edit stages, macro knobs, gradients, and masks in an isolated preview workspace without mutating your open project, fork built-ins into `$XDG_DATA_HOME/undithered/presets` with atomic saves, and append or replace stacks per workspace.
- **`EXPORT Q` (Immutable Snapshot Export Queue)**: Queue multiple delivery variants (`MP4 H.264 4:2:0`, `MP4 H.264 4:4:4`, lossless `MKV FFV1 bgr0`, `PNG Sequence`, `Animated GIF`, `48 kHz WAV Audio`) with work-area range scheduling, temporal preroll, multi-track audio mixdown, cancellation, and automatic `ffprobe` stream verification.
- **`DITHER GALLERY`**: Full-canvas live visual browser rendering all **53 algorithms** on the studio test image without wiping existing FX passes.

### 53 Dithering, Spectral Phosphor, Print & Signal Modes
- **Ordered & Blue Noise (16)**: 64×64 Void-and-Cluster Blue Noise, Temporal R2 Blue Noise (with locked/animated/loop policies), Bayer 2×2 / 4×4 / 8×8 / 16×16, Clustered Dot 4×4 & 8×8, Diagonal / Horizontal / Vertical / Crosshatch matrices, Interleaved Gradient Noise, Custom Pattern Tile, Nearest Quantize, and Raw Bypass.
- **Error Diffusion (16)**: Floyd-Steinberg, False Floyd-Steinberg, Jarvis-Judice-Ninke, Stucki, Atkinson, Burkes, Sierra, Sierra Two-Row, Sierra Lite, Stevenson-Arce, Fan, Shiau-Fan 4 & 5, Ostromoukhov, Zhou-Fang, Stochastic Error Diffusion — with configurable scan order, border policy, error limiter, and exact vs. LUT quantization.
- **Halftone, Print & Stipple (10)**: Riemersma Hilbert curve (`2..128` queue, locked/animated seeds), White Noise 2D, area-calibrated Halftone Screen (7 spot shapes), optical-density CMYK 4-Plate Halftone (`15° / 75° / 0° / 45°`, misregistration & plate previews), Knuth Dot Diffusion, 2×2 & 3×3 Patterning, scalable multi-charset ASCII Mosaic, Variable-Width Line Engraving (symmetric arbitrary angles, organic wobble, multiplicative crosshatch), and Voronoi / Weighted Centroidal Stippling.
- **Spectral Phosphor & Signal / Temporal FX (11)**:
  - **Spectral Phosphor Modulation**: Linear-light emission renderer separating carrier geometry (`DualCarrier`, `PhaseContours`, true integrated `AdaptiveFm`, `RgbSpectral`), physical pixel trace widths, Nyquist-triggered supersampling, 3 independent seeded noise streams (wander / jitter / dropout), reference-space stipple, editable multi-stop RGB/OkLab gradients, soft-knee 3-scale Gaussian glow, tone mapping, alpha policies, and 7 diagnostic views.
  - **Modular Signal & Temporal Suite**: Legacy Modulation Wave (preserved bit-identically), true 3D perspective Rutt/Etra Terrain, BT.709/601 Chroma/Luma Delay (real 4:4:4/4:2:2/4:2:0/4:1:1 subsampling), multi-oscillator FM/AM Wave, stable multi-key Pixel Sorting (H/V/Angle/Radial), orthonormal 4/8/16 JPEG/DCT Blocks, exact 8-bit Bit-Plane XOR/AND/Rotate, Gray-Scott Turing Reaction-Diffusion (snapshot & CFL-guarded live modes), Optical-Flow / Block-Match Datamosh, and Per-Layer Slit-Scan Time Displacement.

### 31 Schema-Driven Keyframeable FX Layers + Procedural Drivers
- Authoritative Rust parameter registry (`schema_version = 2`) driving both UI controls (Basic/Advanced, units, log sliders, conditional visibility, hover tooltips) and validation across all **31 composable FX layers** — including `SpectralPhosphor`, linear-light `Bloom`, `CRT & Scanlines` (aperture grille / slot / shadow dot + halation), `VHS Analog Warp`, `Color Grade`, `Gradient / Duotone`, `Video Feedback`, `RGB Time Split`, and `Frame Hold / Strobe`.
- **Per-Layer Temporal Isolation & Checkpoints**: 120 MiB exact byte-budgeted history store with per-layer state, same-frame slider idempotency, backward-seek reset, and periodic checkpoints for deterministic range exports.
- **Keyframes & Procedural / Audio-Reactive Drivers**: `Linear`, `EaseIn`, `EaseOut`, `EaseInOut`, `Step`, and solved `Cubic Bezier` easing plus deterministic LFO, Seeded Noise, Marker Pulse, and Hann-windowed FFT Audio Band (`Bass`, `Mid`, `High`, `RMS`, `Peak`, `Onset`) modulation drivers.
- **27 Built-in Presets**: Including **6 Spectral Phosphor recipes** (`Spectral Floral Phosphor`, `Amber Oscilloscope`, `Electric FM Engraving`, `RGB Signal Interference`, `Violet Phosphor`, `Coarse Analog Broadcast`), plus `Phosphor Modulation`, `1-Bit Retro Print`, `Broken Broadcast`, `Liquid Data`, and more.
- **16-Entry LRU Palette Cache**: Multi-palette compositions (`OkLab`, `CIELAB`, `Linear`, `sRGB`, `Redmean`) without cache thrashing, plus Median-Cut / OkLab K-Means extraction and `.gpl` / `.hex` / `.pal` I/O.

---

## Quick Start

### Requirements
- **Rust** (`cargo`, `rustc`)
- **LÖVE 11.5** (`love`)
- **FFmpeg / ffprobe** (for video/audio decoding & export; `h264_nvenc` supported on NVIDIA GPUs)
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
./rust-core/target/release/dither-cli benchmark 640 800
./rust-core/target/release/dither-cli image input.png output.png --preset spectral_phosphor_floral_v1
./rust-core/target/release/dither-cli image input.png output.png --algo Bayer4 --palette mono_1bit
```

### Shortcuts
| Key | Action |
|---|---|
| `Ctrl+Z` / `Ctrl+Shift+Z` | Undo / Redo |
| `Ctrl+N` / `Ctrl+Shift+O` / `Ctrl+Shift+S` | New / Open / Save `.undither` project |
| `Ctrl+O` / `Ctrl+S` | Add media / Save image or project |
| `Ctrl+1` / `Ctrl+2` / `Ctrl+3` | Switch `IMAGE` / `VIDEO` / `PRESET LAB` workspace |
| `Space` / `,` / `.` | Play-Pause / Step -1f / Step +1f |
| `S` / `Delete` | Split clip at playhead / Delete clip |
| `I` / `O` / `M` | Set Work Area In / Out / Add Timeline Marker |
| `[` / `]` | Cycle dithering algorithm on selected Dither instance |
| `C` / `H` / `Shift+S` | Split compare / Toggle Scopes / Cycle Scope (`Hist/Wave/RGB/Vec`) |
| `1` / `F` / `B` | 1:1 pixel zoom / Fit canvas / Cycle backdrop (`checker/dark/black/white`) |

---

## Credits

- **[Krita](https://github.com/kde/krita)** — Reference inspiration for ordered dithering math, 64×64 void-and-cluster blue noise mask, bit-interleaved Bayer matrices, non-destructive filter layers/masks, and gradient/palette mapping.
- **[Shotcut](https://www.shotcut.org/)** — Architectural inspiration for the multi-track NLE timeline, filter scopes, attached effect-layer stack, and keyframe workflow.
