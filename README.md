<p align="center">
  <img src="love-ui/assets/icon.png" alt="Ditherall" width="180" />
</p>

<h1 align="center">Ditherall v3.2.0</h1>

<p align="center">
  <strong>GPU-accelerated Rust + LÖVE2D dithering, programmable Modulation Studio, 33 Color Systems, procedural electronic material synthesis, true-alpha compositing, VHS/CRT signal synthesis, and multi-track video FX studio.</strong>
</p>

<p align="center">
  <a href="https://github.com/subsurfmod/Undithered/releases/latest"><strong>Download Releases</strong></a> ·
  <a href="docs/user-manual.html"><strong>User Manual (HTML)</strong></a>
</p>

---

## Highlights (v3.2.0)

- **Creative Control &amp; Programmable Effects (`Modulation Studio`):** 3-depth progressive Inspector (`Basic` / `Advanced` / `Expert`), per-parameter Contextual Modulation Popover with ordered multi-route spatial modulation stacks, draggable interactive Response Curve editor, 13 diagnostic inspection ports, lossless `GroupPackage` JSON export/import, and the flagship **`Emissive Lattice — Spectral Silhouette`** preset plus 8 companion presets.
- **33 Color Systems Engine:** Perceptual, industrial, and historical color systems including NCS, Munsell, Ostwald, PCCS, DIN 6164, OSA-UCS, RAL Classic, OKLCH, CIELAB, and CAM16-UCS.
- **Transparent Checkerboard Stage &amp; True Alpha Exporting:** Non-destructive alpha preservation across the full viewport and pipeline with true RGBA export for PNG, WebP, TIFF, WebM VP9 (`yuva420p`), ProRes 4444, FFV1, Animated WebP, and GIF.
- **Procedural Electronic Material Synthesis:** Zero-intermediate-readback Vulkan WGSL Gabor noise, multi-carrier OKLab palettes, chromatic silhouettes, raster weave &amp; HDR deflection.
- **68 Composable FX Layers &amp; 120 Built-in Presets:** 53 dithering/signal algorithms, 15 procedural generators, Advanced Glitch &amp; Signal Corruption, VHS/CRT/handheld shake, and multi-track NLE with active RAM preview caching.
- **Automatic Compiled-Release Updater:** Silent startup check against GitHub Releases, zero-clutter top-bar Update CTA shown only when a newer release is available, manual controls in **Preferences → General → Software Updates**, and strict `SHA256SUMS.txt` verification.

---

## Showcase

<p align="center">
  <img src="docs/showcase/spectral_orb_thumb_f165.png" alt="Procedural Electronic Material Synthesis — Spectral Orb" width="320" />
  <br />
  <em>Procedural Electronic Material Synthesis (<code>electronic_material.spectral_orb.v1</code>): zero-intermediate-readback Vulkan WGSL Gabor noise, multi-carrier OKLab palettes, chromatic silhouettes, raster weave &amp; HDR deflection.</em>
</p>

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
      <strong>Preset Library</strong> — <em>120 built-in presets including unpacked multi-stage FX recipes &amp; Modulation Studio looks with instant previews.</em>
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

- **Linux (`apt`, `dnf`, `pacman`, or `flatpak` — auto-detected & SHA-256 verified Ditherall installer):**
  ```bash
  curl -fsSL https://raw.githubusercontent.com/subsurfmod/Undithered/main/install.sh | sh
  ```
- **Windows 10/11 (x64):** Download the **Ditherall** installer (`Ditherall-3.2.0-win64-Setup.exe`), single-file portable launcher (`Ditherall-3.2.0-win64-Portable.exe`), or portable archive (`Ditherall-3.2.0-win64-Portable.zip`) from [GitHub Releases](https://github.com/subsurfmod/Undithered/releases/latest).
- **From source:** `./run.sh` (requires Rust, LÖVE 11.5, and FFmpeg).

## User Manual

Open **[docs/user-manual.html](docs/user-manual.html)** (or press **`F1`** / **Help → User Manual** inside the app) for the full searchable reference covering all 68 FX layers (including `Modulation Studio` and Procedural Electronic Material Synthesis), 33 Color Systems, 53 dithering/signal algorithms, 120 built-in presets (including flagship `Emissive Lattice — Spectral Silhouette` + 8 companion presets, assetless Spectral Orb &amp; Seamless Orb compositions, and 7 object-targeted material presets), Transparent Checkerboard Stage &amp; True Alpha Exporting, VHS/CRT &amp; camera shake controls, animation drivers, automatic compiled-release updates, CLI usage, and shortcuts. See **[docs/undithered/creative-control/TUTORIALS_AND_PRESET_GUIDE.md](docs/undithered/creative-control/TUTORIALS_AND_PRESET_GUIDE.md)** for the Creative Control &amp; Auto-Updater guide, **[docs/electronic_material_verification_report.md](docs/electronic_material_verification_report.md)** for the `EM-01..EM-24` verification and GPU/CPU benchmark report, and **[examples/spectral_orb_example.dith](examples/spectral_orb_example.dith)** for a ready-to-open procedural project.

## License

Licensed under **GPL-3.0-or-later** ([LICENSE](LICENSE)). Includes math/architecture attributions to Krita, Pixman, and Shotcut (`reference/`).
