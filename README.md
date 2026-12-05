<p align="center">
  <img src="love-ui/assets/icon.png" alt="Undithered Studio" width="180" />
</p>

<h1 align="center">Undithered Studio v2.1.0</h1>

<p align="center">
  <strong>GPU-accelerated Rust + LÖVE2D dithering, spectral phosphor, VHS/CRT signal synthesis, and multi-track video FX studio.</strong>
</p>

<p align="center">
  <a href="https://github.com/subsurfmod/Undithered/releases/latest"><strong>Download Releases</strong></a> ·
  <a href="docs/user-manual.html"><strong>User Manual (HTML)</strong></a>
</p>

---

## Showcase

<p align="center">
  <img src="docs/showcase/spectral_phosphor_knight.gif" alt="Spectral Phosphor Synthesis" width="720" />
  <br />
  <em>Animated Spectral Phosphor wave-carrier synthesis and bloom rendered as a seamless loop.</em>
</p>

<p align="center">
  <img src="docs/showcase/monochrome_crt_loop.gif" alt="Monochrome CRT Loop" width="720" />
  <br />
  <em>Curved monochrome CRT phosphor beam emulation with rolling scanlines and halation.</em>
</p>

<p align="center">
  <img src="docs/showcase/vhs_cctv_corridor.gif" alt="VHS CCTV Overlay &amp; Handheld Shake" width="380" />
  <br />
  <em>Customizable VHS Camcorder / Security CCTV overlay with live ticking timecode, physical tape static, and smooth handheld shake.</em>
</p>

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/showcase/crt_compare.png" alt="CRT Split Comparison" width="100%" />
      <br />
      <em>Live Before/After split comparing original footage against CRT scanlines &amp; halation.</em>
    </td>
    <td align="center" width="33%">
      <img src="docs/showcase/cyberpunk_dither_split.png" alt="Duotone Dither Split" width="100%" />
      <br />
      <em>Real-time Before/After split comparing raw footage with crimson duotone dithering.</em>
    </td>
    <td align="center" width="33%">
      <img src="docs/showcase/crimson_dither_closeup.png" alt="Crimson Dither Close-Up" width="100%" />
      <br />
      <em>High-contrast crimson halftone/dither detail with crisp edge preservation.</em>
    </td>
  </tr>
</table>

---

## Workspace

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/showcase/ui_image_workspace.png" alt="Image Workspace" width="100%" />
      <br />
      <strong>Image Workspace</strong> — <em>Non-destructive layer stack, composable FX inspector, masks, and live viewport.</em>
    </td>
    <td align="center" width="50%">
      <img src="docs/showcase/ui_video_workspace.png" alt="Video Editorial Workspace" width="100%" />
      <br />
      <strong>Video Workspace</strong> — <em>Multi-track NLE timeline, grabbable playhead, keyframes, drivers, and live VHS/shake FX.</em>
    </td>
  </tr>
</table>

<table>
  <tr>
    <td align="center" width="33%">
      <img src="docs/showcase/ui_preset_library.png" alt="Preset Library" width="100%" />
      <br />
      <strong>Preset Library</strong> — <em>53 unpacked multi-stage FX recipes with instant previews.</em>
    </td>
    <td align="center" width="33%">
      <img src="docs/showcase/ui_home_welcome.png" alt="Home &amp; Templates" width="100%" />
      <br />
      <strong>Home &amp; Templates</strong> — <em>Crash recovery, recent <code>.dith</code> projects, and starter templates.</em>
    </td>
    <td align="center" width="33%">
      <img src="docs/showcase/ui_preferences_themes.png" alt="Themes &amp; Preferences" width="100%" />
      <br />
      <strong>Preferences &amp; Themes</strong> — <em>Dark/Light themes, UI scaling, and Vulkan/DX12 GPU controls.</em>
    </td>
  </tr>
</table>

---

## Install

- **Linux (`apt`, `dnf`, `pacman`, or `flatpak` — auto-detected & SHA-256 verified):**
  ```bash
  curl -fsSL https://raw.githubusercontent.com/subsurfmod/Undithered/main/install.sh | sh
  ```
- **Windows 10/11 (x64):** Download `Undithered-2.1.0-win64-Setup.exe`, `Undithered-2.1.0-win64-Portable.exe`, or `Undithered-2.1.0-win64-Portable.zip` from [GitHub Releases](https://github.com/subsurfmod/Undithered/releases/latest).
- **From source:** `./run.sh` (requires Rust, LÖVE 11.5, and FFmpeg).

## User Manual

Open **[docs/user-manual.html](docs/user-manual.html)** (or press **`F1`** / **Help → User Manual** inside the app) for the full searchable reference covering all 64 FX layers, 53 dithering/signal algorithms, 53 presets, VHS/CRT & camera shake controls, animation drivers, CLI usage, and shortcuts.

## License

Licensed under **GPL-3.0-or-later** ([LICENSE](LICENSE)). Includes math/architecture attributions to Krita, Pixman, and Shotcut (`reference/`).
