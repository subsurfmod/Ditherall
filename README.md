<p align="center">
  <img src="love-ui/assets/icon.png" alt="Undithered Studio" width="180" />
</p>

<h1 align="center">Undithered Studio v2.1.0</h1>

<p align="center">
  <strong>GPU-accelerated Rust + LÖVE2D dithering, spectral phosphor, VHS/CRT signal synthesis, and multi-track video FX studio.</strong>
</p>

<p align="center">
  <a href="docs/user-manual.html"><strong>Full HTML User Manual</strong></a> ·
  <a href="https://github.com/subsurfmod/Undithered/releases/latest"><strong>Download Releases</strong></a>
</p>

---

## Showcase

![Spectral Phosphor Synthesis](docs/showcase/spectral_phosphor_knight.gif)
*Animated Spectral Phosphor wave-carrier synthesis and bloom rendered as a seamless loop.*

![Monochrome CRT Loop](docs/showcase/monochrome_crt_loop.gif)
*Curved monochrome CRT phosphor beam emulation with rolling scanlines and halation.*

![VHS CCTV Overlay & Handheld Shake](docs/showcase/vhs_cctv_corridor.gif)
*Customizable VHS Camcorder / Security CCTV overlay with live ticking timecode, physical tape static, and smooth handheld shake.*

| CRT Split Comparison | Duotone Dither Split | Crimson Dither Close-Up |
|---|---|---|
| ![CRT Compare](docs/showcase/crt_compare.png)<br>*Live Before/After split comparing original footage against CRT scanlines & halation.* | ![Cyberpunk Dither Split](docs/showcase/cyberpunk_dither_split.png)<br>*Real-time Before/After split comparing raw footage with crimson duotone dithering.* | ![Crimson Dither Close-Up](docs/showcase/crimson_dither_closeup.png)<br>*High-contrast crimson halftone/dither detail with crisp edge preservation.* |

---

## Workspace

| Image Workspace | Video Editorial Workspace |
|---|---|
| ![Image Workspace](docs/showcase/ui_image_workspace.png)<br>*Non-destructive layer stack, composable FX inspector, masks, and live viewport.* | ![Video Workspace](docs/showcase/ui_video_workspace.png)<br>*Multi-track NLE timeline, grabbable playhead, keyframes, drivers, and live VHS/shake FX.* |

| Preset Library | Home & Templates | Themes & Preferences |
|---|---|---|
| ![Preset Library](docs/showcase/ui_preset_library.png)<br>*53 unpacked multi-stage FX recipes with instant previews.* | ![Home Workspace](docs/showcase/ui_home_welcome.png)<br>*Crash recovery, recent `.dith` projects, and starter templates.* | ![Preferences & Themes](docs/showcase/ui_preferences_themes.png)<br>*Dark/Light themes, UI scaling, and Vulkan/DX12 GPU controls.* |

---

## Install

- **Linux (`apt`, `dnf`, `pacman`, or `flatpak` — auto-detected & SHA-256 verified):**
  ```bash
  curl -fsSL https://raw.githubusercontent.com/subsurfmod/Undithered/main/install.sh | sh
  ```
- **Windows 10/11 (x64):** Download `Undithered-2.1.0-win64-Setup.exe`, `Undithered-2.1.0-win64-Portable.exe`, or `Undithered-2.1.0-win64-Portable.zip` from [GitHub Releases](https://github.com/subsurfmod/Undithered/releases/latest).
- **From source:** `./run.sh` (requires Rust, LÖVE 11.5, and FFmpeg).

## Documentation

For the full reference covering all 64 FX layers, 53 dithering/signal algorithms, 53 presets, VHS/CRT & camera shake parameters, animation drivers, CLI usage, and shortcuts, open **[docs/user-manual.html](docs/user-manual.html)** (or press **`F1`** / **Help → User Manual** inside the app).

## License

Licensed under **GPL-3.0-or-later** ([LICENSE](LICENSE)). Includes math/architecture attributions to Krita, Pixman, and Shotcut (`reference/`).
