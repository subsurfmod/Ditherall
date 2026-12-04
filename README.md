<p align="center">
  <img src="love-ui/assets/icon.png" alt="Undithered" width="220" />
</p>

<h1 align="center">Undithered Studio v1.2.0</h1>

<p align="center">
  <strong>Non-destructive Rust + LÖVE2D dithering, spectral phosphor synthesis, signal-processing, multi-track video editing, and seamless loop animation studio — with Vulkan/DX12 GPU compute acceleration.</strong>
</p>

## Screenshots

<p align="center">
  <img src="docs/screenshots/studio_cyber_crt.png" alt="Undithered Studio — Cyber Phosphor CRT unpacked 6-stage FX stack" width="100%" />
</p>

| Preset Library (27 Unpacked Multi-Stage Recipes) | Preferences — Live GPU Compute & Software Fallback |
|---|---|
| ![Preset Library](docs/screenshots/preset_lab.png) | ![GPU Preferences](docs/screenshots/preferences_gpu.png) |

---

## Install (Linux & Windows 10+)

- **Linux (Debian/Ubuntu `apt`, Fedora/RHEL `dnf`, Arch `pacman`, or `flatpak` — auto-detected with SHA-256 verification):**
  ```bash
  curl -fsSL https://raw.githubusercontent.com/subsurfmod/Undithered/main/install.sh | sh
  ```
  *(Prefer a specific format? Pass `UNDITHERED_METHOD=flatpak` / `apt` / `dnf` / `pacman`, or grab packages directly from [GitHub Releases](https://github.com/subsurfmod/Undithered/releases/latest).)*
- **Windows 10 / 11 (x64)** — from [GitHub Releases](https://github.com/subsurfmod/Undithered/releases/latest):
  - **Installer:** `Undithered-1.2.0-win64-Setup.exe`
  - **Portable (no install / no admin):** `Undithered-1.2.0-win64-Portable.exe` (or `Undithered-1.2.0-win64-Portable.zip`)

---

## GPU Compute Acceleration (`wgpu` Vulkan / DX12)

Undithered Studio accelerates multi-stage FX stacks directly on your GPU (`Color Grade`, ordered/blue-noise/halftone `Dither`, `Chromatic Aberration`, `Bloom`, `CRT & Scanlines`, `Vignette`, `Blur`, `Sharpen`, `Sobel`, `Film Grain`, `Pixelate`) in a single VRAM command submission, with transparent multi-threaded CPU (`Rayon`) fallback for serial error-diffusion or masked layers.

Switch live between **Auto (GPU)**, **GPU Accelerated**, **Software (CPU)**, any detected GPU adapter (e.g. discrete NVIDIA vs integrated AMD/Intel), and **GPU NVENC vs Software CPU x264** video encoding under **`Preferences (Ctrl+,) -> Playback / Export Defaults`**.

| 4K (`3840×2160`) Full-Res Render | Software (CPU) | Integrated GPU | Discrete GPU (RTX 3050) |
|---|---:|---:|---:|
| **Cyber Phosphor CRT (6 FX)** | 515.0 ms | 118.7 ms | **59.0 ms** (8.7× vs CPU) |
| **GameBoy DMG LCD (4 FX)** | 91.8 ms | 44.1 ms | **27.3 ms** (3.4× vs CPU) |
| **ASCII Amber Terminal (5 FX)** | 491.0 ms | 159.0 ms | **103.6 ms** (4.7× vs CPU) |

---

## Features

### Four Unified Workspaces + Integrated Video Animation Dock
- **`HOME` Workspace (Welcome, Recovery & Starter Templates)**: Clean cold start with Crash Recovery discovery (atomic autosave ring buffer + corrupt-snapshot quarantine), pinned Recent `.dith` Projects, 8 Starter Templates (Image, Video, and certified Seamless Loops), and a technical New Project Wizard.
- **`IMAGE` Workspace (Non-Destructive Layers & FX Stack)**: Edit single images or multi-layer compositions (`Media`, `Text`, `Solid`, `Gradient`, `Generator`, `Adjustment`, `Null`, `Group`, nested `Pre-Comp`) with 13 W3C linear-light blend modes (`Normal`, `Multiply`, `Screen`, `Overlay`, `Add`, `Darken`, `Lighten`, `Difference`, `Subtract`, `SoftLight`, `HardLight`, `ColorDodge`, `ColorBurn`), per-layer & Master FX stacks, `Basic | Advanced` schema inspector across all 31 effects and 53 dithering algorithms, per-layer masks, scoped palettes, Before/After compare, live diagnostic Scopes, and one-click `Send Editable Artwork -> Video` / `Animate Artwork...` handoff.
- **`VIDEO` Workspace (Multi-Track NLE + Embedded Animation Dock)**: Rational-time multi-track video (`V1..Vn`), live linked editable Image Compositions, 48 kHz audio (`A1..An` with waveform peaks, mute/solo/lock/pan/equal-power fades), Source & Project Monitors, Clip / Track / Adjustment / Master FX scopes, SMPTE timecode, markers, work-area In/Out ranges, 10 timed transitions, atomic NLE editing (`Select`, `Razor`, `Trim`, `Roll`, `Slip`, `Slide`, `Rate Stretch`, `Three-Point Insert/Overwrite`, `Split`, `Ripple Delete`, `Unlink`, `Freeze`), AND an embedded **`Timeline | Keyframes | Curves | Drivers & Loop`** dock featuring per-property `[f]` drivers (`Phase Loop`, `Sine`, `Loop Noise`, `Linear`, `Audio`, sandboxed `Expression`), Blender-style **F-Curve Modifiers** (`Generator`, `Function`, `Cycles`, periodic/free `Noise`, `Envelope`, `Limits`, `Stepped`, `Expression`), curve baking, compatible loop recipes, and exact pixel-level seamless loop certification (`frame 0 == virtual frame N`).
- **`PRESET LAB` (Editable Versioned Recipes & Macros)**: Inspect, edit, fork, and save multi-pass `.undither-preset.json` (v2) recipes in an isolated preview lab while keeping your active Image or Video FX target explicitly locked.
- **Unified `Export...` Delivery Dialog (`Ctrl+E`) & Background Render Queue**: Export still images (`PNG`, `JPEG` with alpha flatten, `WebP`), certified seamless loops (`Animated GIF`, pure-RIFF-verified `Animated WebP`, `MP4 H.264`, `PNG Sequence 0..N-1`), and full multi-track video/audio (`H.264 4:2:0`, `H.264 4:4:4`, lossless `FFV1 MKV`, `PNG Sequence`, `48 kHz WAV`) with automatic post-export verification (`ffprobe` + built-in RIFF WebP / PNG-sequence verifiers).
- **Preferences, Project Packaging & Logical UI Scaling**: Atomic `.dith` project save/load with referential integrity checks, Collect Files & Relink Missing Media workflows, and responsive logical UI scaling (`0.75x–2.0x`).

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
| `Ctrl+K` | Command Palette |
| `Ctrl+E` | Deliver / Export Dialog |
| `Ctrl+,` | Preferences (Themes, Logical UI Scale, Autosave Retention, FPS) |
| `Ctrl+Z` / `Ctrl+Shift+Z` | Undo / Redo |
| `Ctrl+N` / `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` | New / Open / Save / Save As `.dith` project |
| `Alt+1` / `Alt+2` / `Alt+3` / `Alt+4` | Switch `HOME` / `IMAGE` / `VIDEO` (or Animation Dock) / `PRESETS` |
| `Space` / `J` / `K` / `L` / `Left` / `Right` | Play-Pause / Shuttle Reverse-Stop-Forward / Step -1f / +1f |
| `V` / `X` / `S` / `U` | Select tool / Razor tool / Split at playhead / Reveal Animated Keyframes |
| `0` / `1` / `\` | Fit canvas / 100% 1:1 pixel zoom / Before-After Compare (Image) |

---

## License & Third-Party Attributions

Undithered Studio is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)** — see [LICENSE](LICENSE).

- **Portions derived from [Krita](https://invent.kde.org/graphics/krita)** (`GPL-2.0-or-later`; `KisDitherMaths.h` also incorporates work from [Pixman](https://gitlab.freedesktop.org/pixman/pixman) under `MIT`, and `indexcolors.cpp` is under `ISC` — all compatible with `GPL-3.0-or-later`, with no `GPL-2.0-only` files):
  - Rust and WGSL ports of `KisDitherMaths.h` (64×64 void-and-cluster blue-noise mask, bit-interleaved Bayer matrices, unbiased `apply_dither`), `KisDitherUtil.cpp` (spread mapping and pattern heuristics), and `palettize.cpp` (nearest-two ordered dithering and alpha modes) in `rust-core/src/krita.rs`, `rust-core/src/palette.rs`, `rust-core/src/dither.rs`, and `rust-core/src/gpu.rs`, preserving the original Pixman and Krita copyright headers.
  - Verbatim upstream reference files with intact SPDX/copyright headers are kept in `reference/krita/`.
- **Portions derived from and informed by [Shotcut](https://github.com/mltframework/shotcut)** (`GPL-3.0-or-later`, Copyright © 2013–2026 Meltytech, LLC):
  - Multi-track NLE timeline, attached filter stack, and keyframe model architecture (`rust-core/src/nle.rs`), with verbatim upstream reference files and original copyright headers preserved in `reference/shotcut/`.
- **[Blender](https://www.blender.org/)** (`GPL-2.0-or-later` / `GPL-3.0-or-later`):
  - No Blender source files are included or ported in this repository; the F-Curve modifier stack (`Generator`, `Function`, `Cycles`, `Noise`, `Envelope`, `Limits`, `Stepped`) in `rust-core/src/animation.rs` is a clean-room Rust implementation conceptually modeled after Blender's F-Curve modifier workflow.
