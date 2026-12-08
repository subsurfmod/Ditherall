# Ditherall v3.2.0 — Creative Control, Modulation Studio & Auto-Updater Guide

## 1. Three-Depth Inspector Workflow

Every effect in the Inspector now supports **three progressive depth modes** (`Basic` / `Advanced` / `Expert`) at the top of the panel:

- **Basic:** Essential controls and curated **neutral-default macros** (`1.0` scale / `0.0` offset) so presets can be sculpted immediately without touching low-level carrier math.
- **Advanced:** Unlocks every decoupled parameter, carrier stack controls, and the **per-parameter Modulation (`~`) icon** to open the **Contextual Modulation Popover**.
- **Expert:** Exposes **Diagnostic Inspection Ports** (13 ports on `ModulationStudio`), sampling/coordinate scaling (`SamplingSettings`), 3-band HDR glare internals, and lossless **`GroupPackage` JSON Export/Import**.

---

## 2. Using the Contextual Modulation Popover & Response Curve Editor

Click the **`~`** button beside any spatially modulatable parameter:

1. **Multi-Route Stack:** Add multiple ordered routes targeting the same parameter. Each route selects:
   - **Source Layer** (`Self` or any other layer/generator in the project)
   - **Channel** (`Luma`, `LinearLuma`, `SignedLuma`, `Red`, `Green`, `Blue`, `Alpha`)
   - **Combine Op** (`Add`, `Multiply`, `Replace`, `Min`, `Max`, `Subtract`, `Difference`, `DivideSafe`)
   - **Strength, Gain, Offset & Filter** (`Linear` bilinear or `Nearest` crisp pixel sampling)
   - **Optional Spatial Mask** (`mask_source_id`) to gate where the route applies
2. **Broken-Link Safety:** If a referenced source layer is deleted or unavailable, the route displays a clear amber warning badge and safely preserves the parameter's prior value instead of crashing or snapping to zero.
3. **Interactive Response Curve Editor:** Drag knots directly on the live curve canvas, double-click to add a knot, right-click to remove a knot, switch interpolation (`Linear`, `Hold`, `MonotoneCubic`, `Bezier`), and choose `OutOfRangePolicy` (`Clamp`, `Wrap`, `Mirror`, `Extrapolate`).

---

## 3. Flagship Preset: `Emissive Lattice — Spectral Silhouette`

Located under **Effects → Add Modulation Studio (Emissive Lattice)** or **Preset Lab → Modulation Studio**:

- **Target Resolution & Loop:** Designed for `1080×1440` @ `30 fps`, **120-frame seamless loop** (4.0 s, `frame 0 == frame 120`), while scaling cleanly to any aspect ratio and any user image/video/transparent glyph.
- **4-Stage Architecture:**
  1. **Coarse Dotted Verticals:** Deep nocturnal crimson dotted carrier anchoring the dark silhouette field.
  2. **+45° / −45° Coral Diamond Lattice:** Dual counter-rotated fine carriers with independent phase velocities and tonal band weights.
  3. **Stochastic Blue-Noise Grain:** High-frequency granular sparkle with independent decision cell size and dropout retention.
  4. **Luminous `#EDFF79` Solid Core + 3-Band HDR Optical Glare:** Linear HDR emission (`> 1.0`) feeding separable near/medium/wide PSF glare and hue-preserving highlight shoulder tonemapping.
- **11 Neutral-Default Editable Macros:** `Coarse Density`, `Fine Density`, `Carrier Angle Offset`, `FM Depth`, `Phase Motion Speed`, `Tonal Band Spread`, `Grain Amount`, `Emission Boost`, `Glare Intensity`, `Palette Shift`, and `Exposure`.

### 8 Companion Presets Included
1. **Cross-Carrier Weave** — Internal sine oscillator modulating `+30°` warp phase and `-30°` dotted weft duty.
2. **Clean Phosphor Lines** — Derivative-aware anti-aliased phosphor traces with smooth guide phase modulation.
3. **Granular Electric Surface** — Dual-scale blue-noise stochastic grain over a deep hex-grid bed.
4. **Adaptive FM Engraving** — True prefix-sum integrated FM line engraving where local frequency tracks image luminance.
5. **Radial Signal Lattice** — Concentric radial rings crossed by angular spokes with spiral phase drift.
6. **Chromatic Interference** — Tri-carrier RGB-separated wave interference generating prismatic moiré fringes.
7. **Experimental Grid Mismatch** — Intentional non-harmonic pitch mismatch across orthogonal carriers for kinetic beating patterns.
8. **Tonal Pattern Study** — Four-band `NormalizedPartition` showcase assigning a distinct geometric carrier to shadows, low-mids, high-mids, and highlights.

---

## 4. Automatic Compiled-Release Updater

Ditherall v3.2.0 ships with a built-in GitHub Releases updater (`subsurfmod/Undithered`):

- **Silent Startup Check:** On launch, if **Preferences → General → Software Updates → Check Silently for Updates on Startup** is enabled (default: **ON**), Ditherall checks GitHub Releases asynchronously in the background without blocking startup or showing error popups when offline.
- **Zero-Clutter Top Bar:** The top bar **never** shows an update button when you are already up to date. Only when a newer compiled release is detected (or actively downloading/verifying/installing/awaiting restart) does the accented **`Update vX.Y.Z`** CTA appear in the top bar.
- **Tucked in Preferences:** You can always inspect the installed version, switch between **Stable** and **Pre-release** channels, or run a manual **Check for Updates Now** under **Preferences (`Ctrl+,`) → General → Software Updates**.
- **SHA-256 Verified Installers:** Downloaded packages are verified against the release's `SHA256SUMS.txt` before launching the matching platform installer (`.flatpak`, `.rpm` via `dnf`/`pkexec`, `.deb` via `apt`/`pkexec`, `.pkg.tar.zst` via `pacman`, `.tar.gz` overlay, or Windows `-win64-Setup.exe` / `-win64-Portable.zip`).
