# AGENTS.md — Ditherall Engineering & Creative Control Constitution

This document governs all contributors and coding agents working on **Ditherall** (`rust-core/` + `love-ui/`).

---

## 1. Repository Architecture & Build Commands

- **Core Engine (`rust-core/`):** Rust `cdylib` (`dither_core`, currently `v3.2.1`) providing deterministic RGBA8/HDR-F32 rendering, `wgpu` Vulkan/DX12/Metal GPU compute, 68 effects (including `ModulationStudio`, `ElectronicMaterial`, `AdvancedGlitch`, 33 Color Systems), NLE timeline, SignalGraph, and silent compiled-release Auto-Updater.
- **UI Frontend (`love-ui/`):** LÖVE 11.5 / LuaJIT immediate-mode studio calling `libdither_core.so` (`dither_core.dll` on Windows) via LuaJIT FFI (`love-ui/lib/ffi_bridge.lua`).

### Standard Build & Verification Commands
```bash
# Run full Rust library test suite (offline)
cd rust-core && cargo test --offline --lib

# Build optimized native shared library and install into love-ui/
cd rust-core && cargo build --offline --release
cp rust-core/target/release/libdither_core.so love-ui/libdither_core.so

# Syntax-check all edited Lua files with LuaJIT
luajit -bl love-ui/main.lua > /dev/null
```

### Mandatory Workspace Hygiene
- **Never commit `rust-core/target/`.** Delete `rust-core/target/` after copying the final `libdither_core.so` before git commits/pushes.
- **Lua JSON Guardrail:** In `love-ui/lib/ffi_bridge.lua`, empty Lua tables `{}` serialize as `[]` unless explicitly wrapped in `json.object(...)` for Rust `HashMap`s or `json.array(...)` for Rust `Vec`s. Always preserve `deserialize_map_or_empty_seq` compatibility.
- **Zero Warnings Policy:** Both `cargo check --offline --lib` and `cargo test --offline --lib` must pass with zero compiler errors and clean tests.

---

## 2. Creative Control Design Constitution (Mandatory Gate for Every New Effect & Parameter)

Every new or refactored effect, generator, carrier, and preset **MUST** satisfy these non-negotiable rules:

1. **Single Source of Truth (`registry.rs`):**
   - Every numeric, boolean, choice, seed, and text parameter consumed by a renderer MUST be declared in `rust-core/src/registry.rs` (`CATALOG_SCHEMA_VERSION >= 3`) with explicit `ValueKind`, `ParamCapabilities` (`animatable`, `spatial`, `rate`, `keyframe_mode`), `scale_with_resolution`, and `spatial_disabled_reason` (whenever `spatial == SpatialCapability::None`).
   - Never hide renderer parameters in undocumented maps or hardcode magic constants that cannot be inspected or modulated.
2. **Decoupled Primitives Over Hardcoded Couples:**
   - Do not couple orientation/angle to mode names, phase modulation to spatial coordinate warping (`TrueIntegratedFm` must remain distinct from `CoordWarp`), or multiple texture bands to a single locked frequency ratio.
   - Always provide independent per-carrier geometry, waveform, frequency, angle, phase speed, modulation mode, tonal band, and blend mode when building multi-layer synthesis engines.
3. **Ordered Multi-Route Spatial Modulation (`resolve_param_field_stack`):**
   - Every spatially modulatable parameter MUST consume `ParamRouteStack` (`resolve_param_field_stack`) supporting multiple ordered `FieldBinding`s, per-route masks (`mask_source_id`), explicit `ResponseCurve` shaping, `FieldFilter::{Nearest, Linear}`, and broken-link preservation (`broken_sources` tracked without crashing or zeroing prior value).
   - A route with `enabled = false` or `strength == 0.0` MUST produce bit-exact identity against an unmodulated render.
4. **Canonical 64-bit Seed Handling (`read_seed_param`):**
   - Always resolve seeds through `crate::creative_control::read_seed_param(&nums, &strs, "seed", default)` so LuaJIT 53-bit float limits never corrupt 64-bit decimal seeds stored in `string_params`.
5. **Backward Compatibility & Legacy Golden Invariance:**
   - Legacy `v1` presets and `.dith` files MUST deserialize cleanly via `#[serde(default)]` and preserve legacy visual output unless explicitly upgraded (`renderer_version >= 2`).
6. **Three-Depth Progressive Disclosure UI:**
   - **Basic:** Neutral-default curated macro controls (`default = 1.0` scale / `0.0` offset) and preset selector.
   - **Advanced:** Full independent carrier/stage parameters + per-parameter contextual Modulation Popover (multi-route stack + draggable Response Curve Editor).
   - **Expert:** Diagnostic inspection ports, sampling/coord-space settings, glare/tonemap internals, and lossless `GroupPackage` JSON export/import.
7. **Arbitrary Input & Transparency Invariance:**
   - Every effect and Modulation Studio preset MUST operate cleanly on arbitrary user imagery (photos, gradients, video, transparent RGBA glyphs/logos) as well as procedural demo guides, without forcing an opaque black background or assuming a hardcoded orb/silhouette.
8. **Auto-Updater UX Contract:**
   - Perform a silent GitHub Releases check on startup when `prefs.general.auto_check_updates` is enabled.
   - Show the top-bar Update button **ONLY** when a newer compiled release is available (or actively downloading/verifying/installing/awaiting restart). Otherwise keep updater controls tucked cleanly inside **Preferences → General → Software Updates**.
   - Always verify downloaded installers against `SHA256SUMS.txt` before executing any OS installer.

---

## 3. Contributor Pre-Merge Checklist

- [ ] New/changed params registered in `registry.rs` with `ParamCapabilities` and `spatial_disabled_reason` (if non-spatial).
- [ ] `docs/undithered/creative-control/PARAMETER_INVENTORY.csv` updated if catalog rows change.
- [ ] Deterministic unit tests added in `rust-core/src/creative_control_tests.rs` (or module test suite).
- [ ] `cargo test --offline --lib` passes 100%.
- [ ] `luajit -bl` passes on every touched `.lua` file.
- [ ] `rust-core/target/` deleted before commit/push.
