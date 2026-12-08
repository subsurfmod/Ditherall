# Creative Control Capability Matrix (Ditherall v3.2.0)

**Catalog Schema Version:** `3` (`CATALOG_SCHEMA_VERSION = 3` in `rust-core/src/registry.rs`)  
**Registered Effects:** `68` (Effects #1–#67 migrated + Effect #68 `ModulationStudio`)  
**Audited Parameter Rows:** `1,593` (see [`PARAMETER_INVENTORY.csv`](./PARAMETER_INVENTORY.csv))  
**Typed Generator Schemas:** `15` (`build_generator_schemas()` in `rust-core/src/creative_control.rs`)

---

## 1. Canonical Parameter Capability Contract

Every `ParamSpec` exported by `ds_get_catalog_json` now carries explicit metadata:

| Field | Type | Description |
|---|---|---|
| `value_kind` | `ValueKind` | `float`, `int`, `bool`, `choice`, `seed`, `text`, `vec2`, `vec3`, `color`, `curve`, `gradient`, `matrix`, `asset_ref`, `port_ref` |
| `capabilities.animatable` | `bool` | Whether keyframe & driver channels can target this property |
| `capabilities.spatial` | `SpatialCapability` | `none`, `pointwise`, `coordinate_field`, `kernel_field`, `history_field`, `variant_blend` |
| `capabilities.rate` | `ParamRate` | `per_pixel`, `per_tile`, `per_frame`, `structural` |
| `capabilities.keyframe_mode` | `string` | `"continuous"` or `"step"` |
| `scale_with_resolution` | `bool` | `true` for pixel-space radii/pitches (`unit == "px"`) so preview proxy scales match full-resolution exports |
| `spatial_disabled_reason` | `Option<string>` | Explicit UI explanation whenever `spatial == none` (e.g., structural FFT dimension, discrete recipe selector, or seed) |
| `aliases` | `Vec<string>` | Legacy parameter names resolved transparently via `resolve_canonical_param_alias()` |

---

## 2. Multi-Route Modulation & Response Curve Capabilities

| Capability | Status | Implementation |
|---|---|---|
| Ordered Multi-Route Stack per Parameter | **Implemented** | `ParamRouteStack` + `resolve_param_field_stack` (`rust-core/src/signal.rs`) |
| Combine Operators | **Implemented** | `Add`, `Multiply`, `Replace`, `Min`, `Max`, `Subtract`, `Difference`, `DivideSafe` |
| Per-Route Spatial Masking | **Implemented** | `FieldBinding.mask_source_id` (`evaluate_field_binding_masked`) |
| Broken-Link Preservation | **Implemented** | Missing `source_layer_id` recorded in `ParamRouteStack.broken_sources`, prior value preserved |
| Response Curve Shaping | **Implemented** | `ResponseCurve` (`Linear`, `Hold`, `MonotoneCubic` Fritsch-Carlson, `Bezier`, `PeriodicLut`) |
| Out-of-Range Policies | **Implemented** | `Clamp`, `Wrap`, `Mirror`, `Extrapolate` |
| GPU Curve Parity | **Implemented** | 256-entry `bake_lut_256()` / `sample_lut_256()` verified `< 0.015` max delta vs CPU |
| Field Sampling Filters | **Implemented** | `FieldFilter::{Nearest, Linear}` via `ScalarField::sample_aligned_filtered` |
| Explicit Field Reductions | **Implemented** | `FieldReduction::{Mean, Max, Min, Center, StdDev, Peak95}` via `ScalarField::reduce` |
| Typed SignalGraph Ports | **Implemented** | `PortType` compatibility checks + cycle rejection + 64-frame multi-delay ring buffer (`rust-core/src/graph.rs`) |
| Lossless Group Packaging | **Implemented** | `GroupPackage` JSON schema + `remap_stable_ids()` for collision-free duplication |

---

## 3. Effect Family Migration Summary (§9.1–§9.9)

| Family | Key Upgraded Effects | Unlocked Creative Controls |
|---|---|---|
| **§9.1 Modulation & Carriers** | `ModulationStudio` (#68), `ModulationWave` (v2), `FmAmWave`, `RuttEtra`, `DualCarrier` | 16/32 independent carriers, 10 geometries, 5 waveforms, true prefix-sum integrated FM vs CoordWarp, decoupled `angle_deg`, cross-carrier routing, 3 tonal mix modes incl. telescoping `NormalizedPartition` |
| **§9.2 Optical Glare & Bloom** | `Bloom` / `Glare` v3 | Fixed `ray_*` / `edge_sensitivity` param wiring, independent near/medium/wide PSF radii & weights, hue-preserving HDR shoulder tonemap, multi-route field stack |
| **§9.3 DSP & Frequency** | `MorphologyLab`, `FrequencyProcessor`, `CustomKernel`, `TransferFunction`, `MathExpression`, `BitPlaneProcessor` | `MorphologyLab.se_shape` (`square\|cross\|disk`), `FrequencyProcessor` `max_fft_dim` & `symmetry_mode`, exposed `kernel_csv` / `curve_points` / `formula`, 64-bit `read_seed_param` |
| **§9.4 Analog & Geometric** | `AnalogCircuitBend`, `CompositeVideo`, `GeometricWarp`, `Vignette`, `Wavefolder`, `SignalMixer` | Recipe override lock + 64-bit seed fix, `CompositeVideo` `lock_phase` & `seed`, `GeometricWarp` `center_x/y`, fixed `Vignette.feather` / `Wavefolder.threshold_lo/hi` / `SignalMixer.op/level_a/level_b` |
| **§9.5 Electronic Material** | `ElectronicMaterial` | Wired all 5 previously unconsumed `RescanSettings` fields (`display_width`, `display_height`, `beam_duty`, `sensor_width`, `sensor_height`) identically on CPU & WGSL GPU |
| **§9.6 Artistic & Halftone** | `FlowEngraving`, `TopographicContours`, `ArtisticMosaic`, `ColorLab` | Independent multi-family hatch + stroke ratio, `TopographicContours.phase_offset`, rotated anisotropic Kuwahara, exposed `ColorLab.lut_path` |
| **§9.7 Dither Engine** | `Dither` | Multi-route spatial modulation stack + `validate_causal_diffusion_kernel()` gate + 33 Color Systems |
| **§9.8 Procedural Generators** | All 15 `GeneratorKind`s | Full typed `GeneratorSchema` catalog + `render_generator_rgba_ex()` consuming `params` & `string_params` |
| **§9.9 UI & Authoring** | Inspector, Modulation Popover, Curve Editor, Modulation Studio Inspector | 3-depth Basic / Advanced / Expert inspector, draggable Response Curve Editor, broken-link warnings, 13-port diagnostic viewer, JSON `GroupPackage` export/import |

---

## 4. Modulation Studio Diagnostic Inspection Ports (13 Ports)

1. `final` — Tonemapped HDR + 3-band optical glare composite
2. `guide_raw` — Unconditioned guide scalar field
3. `guide_conditioned` — Guide field after conditioning & curve shaping
4. `carrier_phase` — Wrapped carrier phase `fract(phi)`
5. `carrier_frequency` — Instantaneous spatial carrier frequency
6. `carrier_waveform` — Raw carrier oscillator waveform
7. `carrier_coverage` — Anti-aliased carrier mask coverage
8. `carrier_tonal_weight` — Evaluated tonal partition weight (`NormalizedPartition` / `Independent` / `PriorityStack`)
9. `grain_threshold` — Stochastic blue-noise / correlated threshold field
10. `grain_density` — Local stochastic grain firing probability
11. `grain_dropout` — Stochastic micro-dropout retention mask
12. `emission_pre_glare` — Linear HDR emission before optical PSF glare
13. `glare_only` — Isolated 3-band optical glare contribution
