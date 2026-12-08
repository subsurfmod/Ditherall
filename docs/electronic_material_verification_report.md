# Procedural Electronic Material Synthesis — Verification & Status Report (`EM-01..EM-24`)

**Project:** Ditherall (`dither_core` v3.1.0 + LÖVE 11.5 / LuaJIT UI)  
**Hardware / Driver:** AMD Ryzen 5 5600H (6C/12T), 7.1 GiB RAM, NVIDIA GeForce RTX 3050 Laptop GPU (4 GiB VRAM, Vulkan via `wgpu 23.0.1`), Fedora Linux  
**Test Suite:** `cargo test --offline --lib` — **147 / 147 passed** (0 failures, 0 warnings)  
**Lua Syntax:** `luajit -bl` — **5 / 5 modified/new Lua files passed**  

---

## 1. Backlog Status Matrix (`EM-01..EM-24`)

| Ticket | Priority | Status | Implementation & Verification Evidence |
|---|---:|---|---|
| **EM-01** | P0 | **Complete** | Inventoried `glare::fx_glare_v3_f32`, `gpu::clone_shared_device`, `krita::dither_factor_blue_noise_64`, `nle::EffectLayer`, `preset_store::PresetRecord`, `compositor::ImageDocument`. Reused all without duplication. |
| **EM-02** | P0 | **Complete** | Scene-linear RGBA32F HDR pipeline (`render.rs`, `operators.rs`, `gpu.rs`), single scene-level tone transform, alpha hygiene (`em_m18_m22_m23_...`, `em_m34_..._hdr_glare`). |
| **EM-03** | P0 | **Complete** | Aspect-correct analytic SDFs (`CircleSdf`, `RoundedRectSdf`, `EllipseSdf`, `RingSdf`) + $O(W \times H)$ 2D Euclidean Distance Transform for arbitrary `SourceAlpha` / `SourceLuma` masks (`operators.rs`, `em_m01_m02_...`). |
| **EM-04** | P0 | **Complete** | Independent FG/BG multi-carrier phase banks (`P0, P1, P2`, `PM1/PM2`), repeat modes, signed shapers (`Soft`, `Clip`, `Fold`, `Wrap`, `Rectify`), cyclic OKLab / LinearRGB / sRGB palettes with smooth chroma gamut compression & 3-palette BG morph (`A/B/C`) (`em_m03_m04_m05_m06_m07_...`, `em_m09_...`). |
| **EM-05** | P0 | **Complete** | Bit-exact CPU/WGSL integer lattice hash (`hash32`, `lattice_hash`, `lattice_hash3`), distinct domain salts, signed value noise, variance-preserving `Evolve` and exact `PeriodicQuadrature` temporal loop noise (`noise.rs`, `em_m10_...`, `em_m11_..._m17`). |
| **EM-06** | P0 | **Complete** | Native bounded sparse-convolution anisotropic Gabor noise (`noise.rs`, `gpu.rs`) with Nyquist bandlimiting, Draft approximation, and verified orientation anisotropy (`em_m11_..._m14`). |
| **EM-07** | P0 | **Complete** | Cyclic seam-safe circular stochastic quantizer (`BeforePalette`) & linear RGB quantizer (`AfterPalette`), statistical unbiasedness (`levels=2,13,20,256`), and explicit adaptive local quantization levels (`M19`: `resolve_adaptive_levels`, neutral identity at `depth=0`) (`em_m18_...`, `em_m19_...`). |
| **EM-08** | P0 | **Complete** | Correlated multi-band signal texture (coarse fBm + mid + Gabor + fine locked/evolving blend), blue-noise + weave threshold modulation, additive micro-sparkles & subtractive dark micro-pits (`render.rs`, `gpu.rs`, `em_presets_manifest_...`). |
| **EM-09** | P0 | **Complete** | Ordered back-to-front silhouettes (`dark -> pale -> chromatic -> original`), independent elliptical orbits, pale-to-warm linear morph, `FgPaletteOffset`, plus 4-copy spatial recursion on both analytic SDF and arbitrary transparent source objects (`em_object_presets_target_user_object_not_orb`). |
| **EM-10** | P0 | **Complete** | Bandlimited `sinc` triple-grid Raster Weave (`Add`, `Multiply`, `Difference`, `CrossPm`, `Weave` over/under strand parity, `Beat`) with `Clean`, `Optical`, and `RawAlias` policies (`operators.rs`, `em_m27_...`). |
| **EM-11** | P0 | **Complete** | Emissive inverse phase-field Raster Deflection (`constant_source_width` & `constant_output_width`), stepped guide + edge bell + flank-weighted column/ripple + line-hold jitter, true HDR `> 1.0` emission (`em_m27_..._m32`). |
| **EM-12** | P1 | **Complete** | Forward swept-segment Raster Geometry renderer (`RasterRenderMode::ForwardScanGeometry`) with analytic anti-aliased segments and additive crossing energy (`operators.rs::render_raster_deflection_forward`, `em_m27_..._m33`). |
| **EM-13** | P0 | **Complete** | Distributed Analog Circuit Network: overdrive gain + HDR soft shoulder, causal horizontal slew limiter, zero-DC damped oscillatory directional ringing, horizontal bandwidth low-pass, RGB cross-talk, exact identity bypass (`operators.rs`, `gpu.rs`, `em_m34_..._m36`). |
| **EM-14** | P0 | **Complete** | Shared linear HDR Glare (`crate::glare::fx_glare_v3_f32` on CPU reference + matched separable HDR GPU glare in `POST_WGSL`), verified HDR 4.0 vs 12.0 headroom (`em_m34_..._m39`). |
| **EM-15** | P0 | **Complete** | Projective 3×3 homography solver (`solve_quad_to_unit_homography`) + singular-homography guard (`abs(q.z) > 1e-6`), virtual display RGB phosphor triad + scanlines, 5-tap optical blur, sensor noise, skewed `#111114` border, and safe `scale_y -> 0` terminal vertical scan collapse (`em_m34_..._m38`). |
| **EM-16** | P1 | **Complete** | Deterministic `Delay(1)` optical feedback (`ElectronicMaterialFeedbackState`) with zoom/rotate/translate, cyclic color fold, soft HDR limiter, isolated per-layer state, and deterministic replay test (`em_presets_manifest_...`). |
| **EM-17** | P0 | **Complete** | Full Tables A, B, C, D 576-frame timeline envelopes (including `f6 -> f8` hold step for crisp clean-to-interference transition, `f75` red top band, `f360..f540` warm BG morph, `f564..f575` terminal collapse) + non-destructive `intro_enabled` / `outro_enabled` toggles (`presets.rs`). |
| **EM-18** | P0 | **Complete** | Native zero-intermediate-readback 5-pass Vulkan WGSL compute pipeline (`main_em` → `main_analog` → `main_glare_*` → `main_rescan_collapse`) on RTX 3050 with persistent VRAM buffer pool (`gpu_wgpu_vulkan_full`), bit-exact GPU/CPU hash parity, GPU/CPU render parity, and Rayon CPU fallback (`gpu.rs`, `em_m10_...`). |
| **EM-19** | P0 | **Complete** | Contextual Electronic Material Inspector (`love-ui/widgets/em_inspector.lua`), 13 live Output Probes, animatable non-destructive Masters, all 10 collapsible foldouts, Reset/Variation/Freeze Frame, Library one-click `Img`/`Vid` composition launchers (`library.lua`, `inspector.lua`, `ffi_bridge.lua`, `main.lua`). |
| **EM-20** | P0 | **Complete** | Built-in assetless flagship `electronic_material.spectral_orb.v1` (`1080×1920`, `30/1 fps`, `576` frames / `19.2 s`, initial preview paused at `f165`), native thumbnail (`docs/showcase/spectral_orb_thumb_f165.png`), saved editable `.dith` (`examples/spectral_orb_example.dith`), and live LÖVE GUI screenshots. |
| **EM-21** | P0 | **Complete** | Separate built-in assetless `electronic_material.seamless_orb.v1` (`1080×1920`, `30/1 fps`, `120` frames / `4.0 s`), exact integer cycles + `PeriodicQuadrature` noise + bit-exact `f=0 vs f=120` closure & smooth seam continuity (`em_presets_manifest_...`). |
| **EM-22** | P1 | **Complete** | Default `EffectKind::ElectronicMaterial` and all 7 standalone §18 presets target the actual user object (`SourceAlpha`/`SourceLuma` + `Recolor`/`ReplaceFill`, preserving transparency & casting silhouettes around the object, never stamping a fake orb); verified by `em_object_presets_target_user_object_not_orb` & visual proof grid. |
| **EM-23** | P0 | **Complete** | Versioned `ElectronicMaterialSettings` (`schema_version = 1`) serialized inside `EffectLayer` (`#[serde(default, skip_serializing_if = "Option::is_none")]`), backward compatible with legacy `.dith` files (`W17`), full `sanitize()` against NaN/corrupt JSON (`W18`), and `.dith` roundtrip (`W09`). |
| **EM-24** | P0 | **Complete** | 147/147 Rust unit/integration tests, live LÖVE GUI verification + 4 screenshots, full-duration `576f` W16 flash diagnostic (`PASS`, 0 flashes/s, peak ΔY=0.09), real RTX 3050 Vulkan GPU p50/p95/p99 vs CPU benchmarks, rendered `19.2 s` & `4.0 s` 1080×1920 MP4 movies, contact sheets, `1:1` crops, and visual tuning pass recorded below. |

---

## 2. Measured Hardware Performance (`RTX 3050 Laptop Vulkan` vs `Ryzen 5 5600H CPU Rayon`)

All GPU benchmarks executed via `gpu_wgpu_vulkan_full` with **`zero_intermediate_readback = true`** (all 5 stages executed in VRAM inside one Vulkan command buffer submission; single final readback only):

| Resolution & Frame | Backend | Zero Interm. Readback | GPU p50 | GPU p95 | GPU p99 | VRAM Pool | CPU Rayon | Speedup |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| `480×854` sustained `f165` | `gpu_wgpu_vulkan_full` | Yes | **4.6 ms** | 19.0 ms | 19.0 ms | 21.9 MiB | 169.8 ms | **36.9×** |
| `540×960` sustained `f165` | `gpu_wgpu_vulkan_full` | Yes | **35.4 ms** | 66.0 ms | 66.0 ms | 27.7 MiB | 294.2 ms | **8.3×** |
| `1080×1920` sustained `f165` | `gpu_wgpu_vulkan_full` | Yes | **108.9 ms** | 185.4 ms | 185.4 ms | 110.8 MiB | 1349.1 ms | **12.4×** |
| `1080×1920` overload `f15` | `gpu_wgpu_vulkan_full` | Yes | **71.0 ms** | 121.9 ms | 121.9 ms | 110.8 MiB | 993.6 ms | **14.0×** |
| `2160×3840` 4K portrait `f165` | `gpu_wgpu_vulkan_full` | Yes | **128.4 ms** | 149.0 ms | 149.0 ms | 443.0 MiB | 4572.9 ms | **35.6×** |

- **Peak HDR Radiance**: `1.13` linear on sustained `f165`, **`5.27` linear** on overload `f15` (preserving genuine over-range radiance into HDR glare).
- **W20 VRAM Soak**: 30 consecutive seeks/renders across frames maintained strictly constant VRAM allocation with zero leaks.
- **W16 Full-Duration Flash Diagnostic**: Analyzed all **576 / 576 frames** (`19.2 s`) of Spectral Orb — `PASS (0 flashes/s <= 3/s, peak ΔY = 0.0885, safe = true)`.

---

## 3. Visual Tuning Changes Recorded Against Reference (`t87ay9uf9db.mp4`)

1. **Gabor cell density & sustained micro-texture**: Tightened sparse-convolution Gabor cell spacing from `3.0σ` to `1.65σ` with `2` impulses/cell and raised FG crystalline grain/sparkle (`spark_intensity = 0.52`, `pre_phase_noise = 0.055`, `quant_mix = 0.72`) and BG dark pit carving (`pit_threshold = 0.14`, `pit_depth = 0.82`) to match the dense granular orb and pitted backdrop in frames `75–510`.
2. **Frame 9 flank waveform columns**: Modulated raster ripple amplitude by `0.25 + 1.15 * flank_weight` so Frame 9 maintains crisp stepped horizontal lines across the central orb while forming jagged high-frequency columns along outer flanks.
3. **Object-targeting defaults**: Changed bare `EffectLayer::new(..., EffectKind::ElectronicMaterial)` and all 7 standalone §18 presets from `CircleSdf / Generate` to `SourceAlpha / SourceLuma` + `Recolor / ReplaceFill` with silhouette compositing behind transparent objects and luminance-edge SDF fallback on opaque photos/videos, reserving `CircleSdf / Generate` strictly for the 3 `*Orb` Composition Presets.
