# Ditherall — Creative Control Migration & Compatibility Map (`v1 -> v2`)

**Deliverable:** Batch A (`CC-01` / `CC-02`) — Exact Backward-Compatibility & Explicit Upgrade Specification  
**Pinned Base Commit SHA:** `15622c2ab0aa1903848b9599c9b7d7057b59ecec` *(working tree includes Electronic Material Synthesis, 33 Color Systems, Transparent Exporting, and the Creative Control baseline)*  
**Companion Documents:** [PARAMETER_INVENTORY.csv](./PARAMETER_INVENTORY.csv) · [COUPLING_REGISTER.md](./COUPLING_REGISTER.md)  
**Test Hardware Baseline:** AMD Ryzen 5 5600H, 7.1 GiB RAM, NVIDIA GeForce RTX 3050 Laptop GPU (4 GiB VRAM, Vulkan), Fedora Linux  

---

## 1. Compatibility & Versioning Contract (§12)

1. **Zero silent migration:** Every `EffectLayer`, `Algorithm`, `GeneratorKind`, `FieldBinding`, and `SignalGraph` carries an independent `renderer_version` (or schema version). Loading an existing `.dith` project or preset **must execute the exact legacy renderer** bit-identically with original IDs, parameter maps, keyframes, drivers, and golden hashes (`CC-T37`).
2. **Explicit user upgrade:** Users opt into decoupled programmable controls via **`Upgrade to Programmable Version`** (UI button / FFI / CLI command), which:
   - computes the exact parameter translation below;
   - displays a **before/after split preview** and warns if any branch is approximate (e.g. legacy 8-bit quantization vs linear HDR);
   - executes as a single atomic **undoable transaction** preserving layer ID, keyframes, drivers, and route references (remapping aliased channel paths automatically);
   - retains unknown fields and unsupported module payloads read-only rather than dropping data.
3. **Canonical seed dual-read adapter:** During migration, `read_seed_param(nums, strs, "seed", fallback)` checks `strs["seed"]` first (via `parse_seed_u64`), then falls back to `nums["seed"]` so both legacy `p_int` projects and canonical `p_seed` projects reproduce identical PRNG sequences.

---

## 2. Pilot Family Migrations (Batch D)

### 2.1 `ModulationWave` (`v1 -> v2 / ModulationStudio`)

#### Source Legacy Paths Preserved (`renderer_version = 1`)
- **`Algorithm::ModulationWave`** (`dither.rs:109-120` -> `signal_fx.rs:544`):
  - `freq = (halftone_cell * 0.08).clamp(0.05, 2.0)`
  - `amp = (4.0 + spread * 14.0).clamp(1.0, 26.0)`
  - `thresh = (0.5 + threshold_bias).clamp(0.1, 0.9)`
  - `warp = if halftone_angle >= 120.0 { 1.25 } else if halftone_angle >= 60.0 { 0.85 } else { 0.0 }`
- **`EffectKind::ModulationWave` (v1)** (`nle.rs:2899-2921` -> `signal_fx.rs:544`):
  - `warp < 0.05` -> horizontal scanlines; `0.05 <= warp < 1.05` -> UV warp; `warp >= 1.05` -> vertical contour phosphor; `phase_turns == 0` un-animated -> auto-phase `frame_idx * 0.14` rad/frame.

#### Exact `v1 -> v2` Upgrade Mapping

| v1 Condition / Input | v2 Programmable Field | Exact Formula / Value | Exact Parity? |
|---|---|---|---|
| `warp < 0.05` *(or `halftone_angle < 60°`)* | `mode` | `"scanline_threshold"` | Exact |
| `0.05 <= warp < 1.05` *(or `60° <= angle < 120°`)* | `mode` | `"uv_warp"` | Exact |
| `warp >= 1.05` *(or `angle >= 120°`)* | `mode` | `"contour_phosphor"` | Exact |
| *(mode = `scanline_threshold` / `uv_warp`)* | `angle_deg` | `0.0` (horizontal scanlines) | Exact (now continuous `[-180°, 180°]` without switching mode!) |
| *(mode = `contour_phosphor`)* | `angle_deg` | `90.0` (vertical contours) | Exact (now continuous `[-180°, 180°]`) |
| `frequency` *(or `halftone_cell * 0.08`)* | `frequency` | `v1_freq` (in `contour_phosphor`: `v1_freq * 1.45` with `ripple_freq_ratio = 0.35 / 1.45`) | Exact |
| `amplitude` *(or `4.0 + spread * 14.0`)* | `amplitude` | `v1_amp` (in `contour_phosphor`: `v1_amp * 0.85`, `ripple_amp_ratio = 0.38`) | Exact |
| `threshold` *(or `0.5 + threshold_bias`)* | `threshold` | `v1_thresh` (in `contour_phosphor`: `shadow_cutoff = (v1_thresh * 0.32).clamp(0.03, 0.45)`) | Exact |
| `warp` *(in `uv_warp` mode)* | `warp_x_px`, `warp_y_px` | `warp_x_px = v1_warp * 36.0`, `warp_y_px = v1_warp * 12.0`, `warp_freq_y_ratio = 0.5` | Exact |
| `phase_turns` *(animated or `!= 0`)* | `phase_turns`, `phase_speed` | `phase_turns = v1_phase_turns`, `phase_speed = 0.0` | Exact |
| `phase_turns == 0` *(un-animated in v1)* | `phase_turns`, `phase_speed` | `phase_turns = 0.0`, `phase_speed = 0.14 * fps / TAU` turns/s *(explicit driver!)* | Exact at fixed fps |
| *(hidden `contour_phosphor` constants)* | `dither_noise`, `seed`, `duty_dark`, `duty_light`, `edge_sharpness`, `intensity_floor` | `0.24`, `"1369555166"` (`0x51A1_C0DE`), `0.72`, `0.24`, `7.5`, `0.28` | Exact |

---

### 2.2 `FmAmWaveform` / `FmAmWave` (`v1/v2 -> v3 Programmable`)

#### Source Legacy Paths Preserved
- **`Algorithm::FmAmWaveform` (v1)** (`dither.rs:140-151`, `signal_fx.rs:854-917`): **true cumulative FM prefix integral** along X or Y, binary `vertical = halftone_angle >= 45°`, hardcoded auto-phase `frame_idx * 0.16`, FM floor `0.25 + phase_mod * l`.
- **`EffectKind::FmAmWave` (v2)** (`signal_fx_v2.rs:1249-1345`): **PM-only** (`coord * freq + l * fm_dev + t_phase`), `vertical` silently overrides `angle_deg == 0.0` to `90.0`, hardcoded oscillator AA widths (`0.08 / 0.06 / 0.05`).

#### Exact Upgrade Mapping

| Legacy Source | v3 Programmable Field | Exact Mapping |
|---|---|---|
| `Algorithm::FmAmWaveform` (v1) | `modulation_type` | `"fm_integrated"` (true cumulative frequency integral along normal axis) |
| `EffectKind::FmAmWave` (v2) | `modulation_type` | `"pm"` (pure phase modulation, preserving v2 visual appearance) |
| `v1: halftone_angle >= 45°` | `angle_deg` | `90.0` if true else `0.0` (continuous angle unlocked; `vertical` flag removed!) |
| `v2: angle_deg, vertical` | `angle_deg` | `if angle_deg.abs() < 1e-3 && vertical >= 0.5 { 90.0 } else { angle_deg }` |
| `v1: halftone_cell * 0.06` / `v2: frequency` | `frequency` | Preserved directly (`rad/px` or converted to `period_px = TAU / freq`) |
| `v1: 1.8 + spread * 3.5` | `fm_depth`, `fm_floor`, `pm_depth` | `fm_depth = v1_phase_mod`, `fm_floor = 0.25`, `pm_depth = 0.0` |
| `v2: phase_mod` | `pm_depth`, `fm_depth` | `pm_depth = v2_phase_mod`, `fm_depth = 0.0` |
| `v1: 0.65 + bias` / `v2: pwm_mix` | `pwm_mix`, `duty_min`, `duty_max` | v1: `duty_min = 0.0, duty_max = 1.0, invert_duty = true`; v2: preserved directly |
| `v2: oscillator` | `oscillator`, `edge_softness` | `sine/triangle -> 0.08`, `saw -> 0.06`, `square -> 0.05` (now independently editable) |
| `v1: un-animated phase` | `phase_speed` | `0.16 * fps` rad/s (explicit, stoppable at `0.0`) |

---

### 2.3 `RuttEtraScanline` / `RuttEtra` (`v1/v2 -> v3 Programmable`)

#### Source Legacy Paths Preserved
- **`Algorithm::RuttEtraScanline` (v1)** (`dither.rs:121-131`, `signal_fx.rs:657-757`): repurposed `halftone_cell`/`spread`/`threshold_bias` + hardcoded **`glow = 0.55`**, `elev_px = elev * h * 0.14`, `luma_cutoff = 0.04`, post-bloom `(0.28, glow * 1.15, 4)`.
- **`EffectKind::RuttEtra` (v2)** (`signal_fx_v2.rs:538-860`): hardcoded `cross_grid` vertical column spacing `1.35 * line_spacing` (`L770`) and column brightness `0.72` (`L792-794`), hardcoded opaque background `[5, 7, 12]` (`L855`), hardcoded `z_cam = 2.65` (`L627`), `elev_3d = elevation * 0.45` (`L615`).

#### Exact Upgrade Mapping

| Legacy Source | v3 Programmable Field | Exact Mapping |
|---|---|---|
| `v1: halftone_cell` / `v2: line_spacing` | `line_spacing` | Preserved directly (`px`) |
| `v1: 0.65 + spread * 1.1` / `v2: elevation` | `elevation`, `elev_scale_3d`, `camera_distance` | `elevation` preserved; `elev_scale_3d = 0.45`, `camera_distance = 2.65` |
| `v1: 1.4 + bias * 2.5` / `v2: thickness` | `thickness` | Preserved directly (`px`) |
| `v1: hardcoded 0.55` / `v2: glow` | `glow`, `glow_threshold` | v1 -> `glow = 0.55, glow_threshold = 0.28`; v2 -> preserved (independent of line geometry) |
| `v2: mode == "cross_grid"` | `cross_grid_enabled`, `cross_grid_spacing`, `cross_grid_brightness` | `true`, `line_spacing * 1.35`, `0.72` (now independently editable!) |
| `v2: transparent_bg == false` | `bg_color_rgb`, `transparent_bg` | `[5, 7, 12]` (`#05070C`), `false` (background now user-editable!) |

---

### 2.4 `SpectralPhosphor` (`DualCarrier` v1 -> v2 / `ModulationStudio`)

#### Source Legacy Path Preserved (`renderer_version = 1`, `modulation.rs:3009-3142`)
`SpectralSettings` (`64` params in `registry.rs`) remains bit-identical when `renderer_version == 1`. Upgrading converts `DualCarrier` into a 2-carrier `ModulationStudio` group (`c_coarse`, `c_fine`) with explicit `TonalMixer` and shared `Glare` emission stage:

| v1 `SpectralSettings` Field / Hardcoded Coupling | v2 `ModulationStudio` Target | Exact Initial Migrated Value | Unlocked After Upgrade |
|---|---|---|---|
| `background_spacing_px`, `line_width_px`, `coarse_phase_amplitude_rad`, `phase_offset_rad` | `carriers[c_coarse]` (`period_px`, `line_width_px`, `pm_depth_turns`, `phase_turns`) | Exact conversion (`rad / TAU` -> `turns`) | Independent carrier count (up to 8 interactive) |
| `highlight_spacing_px`, `fine_width_px`, `fine_phase_amplitude_rad`, `fine_phase_offset_rad` | `carriers[c_fine]` (`period_px`, `line_width_px`, `pm_depth_turns`, `phase_turns`) | Exact conversion (`rad / TAU` -> `turns`) | Independent carrier count & geometry (`lines`, `dotted_lines`, `diamond`, `stochastic`, `solid`) |
| Shared `angle_deg` (`modulation.rs:3025`) | `c_coarse.angle_deg`, `c_fine.angle_deg` | Both initialized to `v1.angle_deg` | Rotate `c_fine` (e.g. `±45°`) independently of `c_coarse` (`90°`)! |
| Shared `guide_*` (`modulation.rs:3026`) | `c_coarse.guide_port`, `c_fine.guide_port` | Both initialized to shared `guide_0` | Route Sobel edges, alpha, noise, or separate layer to each carrier! |
| Shared `waveform`, `pulse_duty`, `edge_softness_px` | `c_coarse.*`, `c_fine.*` | Copied to both carriers | Independent waveforms/duties per carrier |
| Hardcoded fine jitter `0.75 * d` (`modulation.rs:3029`) | `c_coarse.jitter_px`, `c_fine.jitter_px` | `c_coarse = v1.jitter_px`, `c_fine = 0.75 * v1.jitter_px` | Independently editable jitter & scale per carrier |
| Hardcoded coarse attenuation `1.0 - 0.75 * fine_gate` (`modulation.rs:3075,3124`) | `tonal_mixer[c_coarse].attenuation_curve` & `attenuation_amount` | Inverted `smoothstep(fine_gate_low, fine_gate_high, l)` with `attenuation_amount = 0.75` | Editable curve/amount (`0.0` keeps full coarse lines through highlights!) |
| Hardcoded coarse core whitening `0.45 * core_whitening` (`modulation.rs:3076`) | `c_coarse.core_whitening`, `c_fine.core_whitening` | `0.45 * v1.core_whitening`, `1.0 * v1.core_whitening` | Independent whitening (`0.0` preserves pure saturated yellow-green!) |
| Hardcoded dropout highlight band `1 - smoothstep(0.60, 0.92, l) * 0.65` (`modulation.rs:3065`) | `c_fine.dropout_response_curve` | `[0.60, 0.92] -> [1.0, 0.35]` | Fully editable dropout vs luma/edge curve |
| `background_trace_gain`, `emission_gain`, `color_mode`, `gradient`, `glow_*` | Per-carrier `emission_gain` + `palette` + downstream `Glare` stage | Exact values mapped into linear HDR emission buffer | Independent per-band colors & HDR glare radii |

---

## 3. Core Infrastructure Migrations (Batches B & C)

### 3.1 `FieldBinding` (`v1 -> v2 ParamRouteStack`)

| v1 `FieldBinding` (`signal.rs:69-85`) | v2 `FieldRoute` (`ParamRouteStack`) | Backward-Compatibility Rule |
|---|---|---|
| Single active route (`resolve_param_field` `.find()` at `signal.rs:241`) | Ordered `Vec<FieldBinding>` evaluated sequentially (`val = eval(val, ...)` per route) | Single-route v1 projects produce bit-identical output. Multi-route projects evaluate in exact serialized order. |
| `param_id: String` | `target: PropertyRef` (`owner`, `subobject: Vec<StableId>`, `key`, `component`) | Alias table maps legacy flat `"spread"` / `"spread_mul"` / `"phase_turns"` to `PropertyRef` automatically. |
| `source_layer_id: u64` (`0` = self) | `source: PortRef` (`CurrentInput`, `Layer(id)`, `EffectPort(id, port)`, `Generator(id, port)`, `SharedLfo(id)`, `AudioBand(id)`, `DelayedFrame(id, lag)`) | `source_layer_id == 0` -> `PortRef::CurrentInput`; `id > 0` -> `PortRef::Layer(id)`. Missing source warns in `broken_sources` & preserves prior value (`CC-T14`). |
| `channel: FieldChannel` (sRGB byte weights) | `channel: FieldChannel` + `color_domain: DisplaySrgb \| Linear` | Legacy v1 routes default to `DisplaySrgb` for parity; new v2 routes default to `Linear`. |
| `in_min..in_max` (always clamped `[0,1]`) | `in_min..in_max` + `out_of_range: Clamp \| Extrapolate \| Wrap \| Mirror` | Defaults to `Clamp` (`serde(default)`). |
| Linear `out_min..out_max` only | `out_min..out_max` + `response_curve: Option<ResponseCurve>` + `gain` + `offset` | Defaults to `None` (linear), `gain = 1.0`, `offset = 0.0`. |
| `combine: Add \| Multiply \| Replace \| Min \| Max` | Adds `Subtract`, `Difference`, `DivideSafe` | All 5 v1 ops preserve exact math (`signal.rs:213-228`). |
| `address: FieldAddress` + nearest-only `sample_aligned` | `address` + `filter: Nearest \| Linear` + `coord_space: Project \| LayerLocal \| SourceUv \| CarrierLocal \| OutputPx` + `reduction: None \| Mean \| Max \| Percentile \| Centroid \| MotionEnergy` + `mask_source: Option<PortRef>` + `delay_frames: u32` | Legacy v1 routes default to `filter = Nearest`, `coord_space = SourceUv`, `reduction = None`, `mask_source = None`, `delay_frames = 0`. |

### 3.2 `SignalGraph` (`v1 -> v2 Typed DAG & Multi-Frame Delay`)

| v1 `SignalGraph` (`graph.rs:17-55`, `710-865`) | v2 Programmable `SignalGraph` | Migration Rule |
|---|---|---|
| `GraphExecState.prev_outputs` (1-frame lag only) | `history: HashMap<NodeId, VecDeque<TypedSignalValue>>` (`delay_frames: 1..=64`, explicit `initial_state`, reset on cut/seek/resize) | v1 edges with `delay_frames == 1` map identically to `history.back()`. Edges with `delay_frames > 1` now honor true `N`-frame lag! |
| Untyped string `from_socket` / `to_socket` coerced via `as_image()` | Typed `PortKind` (`ColorLinearHdr`, `Scalar`, `SignedScalar`, `Vector2`, `Phase`, `Coverage`, `DiscreteIndex`, `Geometry`, `History`, `UniformScalar`, `EventStream`) with compile-time validation | v1 edges with `"out" -> "in"` / `"in_b"` map to `ColorLinearHdr`; invalid port types rejected with clear diagnostic (`CC-T15`). |
| Hardcoded non-mixer feedback blend `0.65 * primary + 0.35 * feedback` (`graph.rs:826`) | Explicit `feedback_mix` parameter (`default 0.35` on upgraded legacy graphs) or explicit `SignalMixer` node | Legacy v1 graphs preserve `0.35` feedback weight when upgraded; new graphs require explicit mix control. |
| No parameter-edge wiring | `GraphEdge::Parameter { from_node, from_port, to_target: PropertyRef, route: FieldRoute }` | Enables driving any node parameter directly from any upstream typed port. |

---

## 4. Application-Wide Family Migrations (Batches E – I)

### 4.1 `GeneratorKind` (`v1 -> v2 Per-Generator Typed Schemas`, Batch G)

All 15 `GeneratorKind`s currently share 4 flat fields (`scale`, `seed`, `phase`, `speed`) on `ImageLayerContent::Generator` (`compositor.rs:166`, `1107-1191`; `signal.rs:607-725`).

| Generator(s) | Exact `v1 -> v2` Translation | Unlocked v2 Controls & Typed Output Ports |
|---|---|---|
| `SignalRamp` | `angle_deg = (v1.seed % 360) as f32`; `cycles = (v1.scale / 16.0).max(0.5)`; `phase_turns = v1.phase`; `seed` retired | Independent `angle_deg`, `cycles`, `repeat_mode` (`wrap`/`mirror`/`clamp`), `origin_xy`, `signed_output`; ports: `scalar`, `signed_scalar`, `phase`. |
| `Wave` | `cycles = (v1.scale / 4.0).clamp(0.5, 64.0)`; `angle_deg = 0.0`; `waveform = "sine"`; `phase_turns = v1.phase` | Independent `angle_deg`, `waveform` (`sine`/`tri`/`saw`/`pulse`), `duty`, `amplitude`, `offset`, `fm_input`; ports: `signed_scalar`, `phase`, `color`. |
| `SmoothNoise` / `FractalNoise` | `freq = (v1.scale / 4.0)`; `seed = v1.seed`; `octaves = 4` (Fractal); `lacunarity = 2.0`; `gain = 0.5`; `loop_radius = 0.85`; `phase_turns = v1.phase` | Independent `octaves`, `lacunarity`, `gain`, `anisotropy_xy`, `angle_deg`, `loop_radius`, `periodic_frames`; ports: `scalar`, `signed_scalar`, `grad_vec2`. |
| `Voronoi` | `freq = (v1.scale / 4.0)`; `seed = v1.seed`; `feature = "f2_minus_f1"`; `feature_gain = 1.6`; `jitter = 1.0`; `loop_radius = 0.85` | Independent `metric` (`euclidean`/`manhattan`/`chebyshev`), `feature` (`f1`/`f2`/`f2_minus_f1`/`cell_id`), `jitter`; ports: `distance`, `edge`, `cell_id`, `vec2`. |
| `Plasma` / `Interference` | `freq = (v1.scale / 4.0)`; `phase_turns = v1.phase`; Plasma ratios `(1.0, 0.8, 1.1)` & HSV `(0.85, 0.92)`; Interference ratios `(1.0, 0.75, 0.5)` & `phase_mul_b = 2.0` | Independent per-wave frequencies, angles, phase multipliers, and output gradient/palette; ports: `signed_scalar`, `color`. |
| `Spiral` | `freq = (v1.scale / 4.0)`; `arms = 2.0`; `phase_turns = v1.phase`; `origin = (0.5, 0.5)` | Independent `arms`, `origin_xy`, `chirality`, `radial_power`, `waveform`; ports: `phase`, `signed_scalar`, `distance`. |
| `Truchet` | `cells = (v1.scale / 2.0)`; `seed = v1.seed`; `arc_width = 0.08`; `aa_sharpness = 14.0`; `aspect_correct = false` (v1) / `true` (v2 default) | Independent `aspect_correct`, `arc_width`, `tile_mode`, `phase_turns`, `seed`; ports: `distance`, `coverage`, `cell_id`. |
| `Checker` / `Noise` / `LumaRamp` / `RadialEdge` / `ColorBars` / `OpticalTestCard` | `Checker`: `cell_x = cell_y = v1.scale`, `col_a = 235, col_b = 20`; `RadialEdge`: `radius = 0.34, origin = (0.5,0.5)`; unused v1 controls removed from schema! | Only parameters actually consumed by each generator appear in UI; native f32 field output without 8-bit quantization when routed as field source (`CC-T42`). |

---

### 4.2 `AdvancedGlitch` (`v2 -> v2.1 Unified Schema`, Batch H)

- **Duplicate top-level state reconciliation:** Sync `clock`, `timing_mode`, `output_view`, `preview_flash_attenuate`, `preview_ref_frame` bidirectionally with `layer.glitch_group` (single canonical source of truth in `GlitchGroup`; `registry.rs` reads/writes directly through typed adapters instead of orphaned `EffectLayer.params`/`string_params` entries).
- **Nested module schemas:** Export typed `ParamSpec` metadata (units, soft/hard bounds, `SpatialCapability`, `Rate`) for all **27 `GlitchModuleKind`s (393 nested parameters)** from `glitch/settings.rs` into `ds_get_catalog_json()` so every `mod.<stable_id>.<param>` participates in keyframes, drivers, and `ParamRouteStack`.
- **Multi-route group/module masks & GPU policy:** Replace `.find()` at `nle.rs:3145` with `ParamRouteStack`; replace hardcoded `prefer_gpu: false` at `nle.rs:3195` with an explicit backend policy honoring `gpu::is_gpu_active()` and VRAM budget.

---

### 4.3 `ElectronicMaterial` (`v2 -> v2.1 Complete Rescan & Isolated Feedback`, Batch G)

- **Wire the 5 unconsumed `RescanSettings` fields** (`electronic_material/settings.rs:908-915`):
  - `display_width`, `display_height` -> virtual display raster grid resolution (independent of canvas/output resolution, enabling true display-to-sensor rescan moiré!).
  - `beam_duty` -> vertical CRT scanline aperture duty cycle (separate from `scan_strength`).
  - `sensor_width`, `sensor_height` -> virtual camera sensor sampling lattice before final homography projection.
  - *Legacy compatibility:* Projects saved at `em_schema_version = 1` default `rescan.legacy_canvas_grid = true` so pre-fix renders remain bit-identical until explicitly upgraded.
- **Isolate feedback state:** Move `EM_FB_MAP` (`nle.rs:3207`) out of process-global static `Mutex` into per-session `LayerTemporalState` so preview scrubbing never contaminates offline exports (`CC-T44`).
- **Unified `ParamSpec` promotion:** Expose nested `ElectronicMaterialSettings` fields (`ShapeSettings`, `MaterialBranchSettings`, `SilhouetteSettings`, `RasterWeaveSettings`, `RasterDeflectionSettings`, `AnalogNetworkSettings`, `OpticalSettings`, `RescanSettings`, `CollapseSettings`, `FeedbackSettings`) via stable `em.<subobject>.<field>` property IDs and make `preset_id` an explicit Rust preset loader rather than an inert string param.

---

### 4.4 `Glare` (`Bloom` v2/v3 -> Programmable Optical Pipeline, Batch F)

- **Preserve `glare_mode == "legacy"`** (`fx_bloom_v2`) untouched for existing `.dith` projects.
- **Full f32 HDR coverage:** Extend `effect_layer_supports_f32` (`signal.rs:1271-1274`) from 6/11 modes to all 11 modes (`+ simple_star`, `sun_beams`, `ghosts`, `phosphor`, `custom_aperture`) and support `mask`, `opacity`, `field_bindings`, and `blend_mode` natively in linear `f32` without dropping to 8-bit.
- **Decouple multiscale band radii:** Upgrade single `radius` multiplier into explicit independent `near_radius_px`, `medium_radius_px`, `wide_radius_px`, `air_radius_px` (migrating v3 `radius` to the exact legacy multiplier ratios so visual appearance is preserved on upgrade while allowing independent near/wide spread editing per §8 & §9.3!).
- **Pre-blur spatial weighting:** Replace post-hoc pixel delta scaling (`nle.rs:2885`) with pre-diffusion source weighting / mask modulation in linear light.

---

### 4.5 `DSP` & `Color` (`v2 -> v2.1 Schema Parity & True f32`, Batch F)

- **3-way `seed` unification (`FrequencyProcessor`, `DctDpcmLab`, `AnalogCircuitBend`):** Change registry entries from `p_int(0..9999)` to `p_seed` (`strs["seed"]`) while consumers call `read_seed_param(nums, strs, "seed", 42)` so legacy numeric `params["seed"]` loads identically.
- **Register 5 missing consumed keys:** Add `CustomKernel.kernel_csv`, `TransferFunction.curve_points`, `MathExpression.formula`, `ColorLab.lut_path`, and `TemporalEcho.delay_frames` to `registry.rs` with typed string/curve/matrix/file/int editors and validation.
- **Eliminate `apply_effect_layer_f32` param drift (`signal.rs:1304-1415`):**
  - `ColorGrade`: implement all 14 registry params on f32 (adding `hue_shift`, `vibrance`, `black_point`, `white_point`, `shadows`, `highlights`, `posterize`).
  - `Vignette`: read `"feather"` (aliasing `"softness"` for legacy JSON), plus `"roundness"` and `"radius"`.
  - `Wavefolder`: read `"threshold_lo"` / `"threshold_hi"` (aliasing `"thresh_lo"` / `"thresh_hi"`), honor `"domain"`.
  - `SignalMixer`: read `"op"` (aliasing `"mode"`), `"level_a"` / `"level_b"` (aliasing `"gain_a"` / `"gain_b"`), implement `ring_mul`, `key_mix`, `carrier_cycles`, `carrier_phase`, `normalize`.
  - `TransferFunction`: implement all 12 modes + `domain`, `pivot`, `thresh_lo`, `thresh_hi`, `levels`, `curve_points` identically to `dsp.rs:863`.
- **`FrequencyProcessor` resolution policy (`dsp.rs:249`):** Replace silent `max_dim = 512` downscale with explicit `fft_resolution_policy` (`"native"` | `"cap_512"` | `"cap_1024"`, defaulting to `"cap_512"` only on legacy v2 projects and `"native"` on new exports, with GPU FFT offload via `gpu_fft.rs` when active).

---

### 4.6 `Analog` (`AnalogCircuitBend`, `VhsWarp`, `VirtualRescan`, Batch G)

- **`AnalogCircuitBend` (`analog.rs:225-272`):** Convert `recipe` from a render-time override lock into an explicit preset macro that populates the 6 sliders (`rail_burn`, `smear`, `ringing`, `sync_jitter`, `chroma_delay`, `crosstalk`) on selection — leaving all 6 sliders live and editable at all times! For legacy v2 projects saved with `recipe != "custom"`, upgrade copies that recipe's exact tuple into the 6 numeric params and sets `recipe = "custom"`. Also expose hardcoded `band_wave_freq = 18.0`, `tear_threshold = 0.72`, and `ringing_rgb_tint` as advanced parameters.
- **`VhsWarp.damage_preset` (`love-ui/lib/inspector.lua:720-760`):** Move the 10 preset tables from Lua into Rust preset/macro metadata so CLI/FFI/Lua share one canonical definition; mark `damage_preset` as an explicit non-serialized UI macro trigger rather than a fake render parameter.
- **`VirtualRescan` (`modular.rs:292-347`):** Expose `beam_width_px` (migrated from hardcoded `3px` kernel `-1..=1` weights `0.45/1.0/0.45`) and allow combining `raster_deflect` with phosphor mask & camera homography instead of mutually exclusive branches.

---

### 4.7 `Artistic` (`ArtisticMosaic`, `RisographPrint`, `FlowEngraving`, `TopographicContours`, Batch E)

- **`ArtisticMosaic` (`artistic.rs:688-1013`) `v2 -> v3` Mode-Specific Decoupling:**

| v2 `ArtisticMosaic` Mode | Exact `v2 -> v3` Parameter Translation |
|---|---|
| `quadtree` | `min_cell_px = detail`, `variance_threshold = threshold`, `border_strength = outline`, `border_darken_factor = 0.75` |
| `delaunay_poly` | `cell_px = detail`, `edge_strength = outline`, `edge_width = 0.045`, `edge_darken_factor = 0.55` |
| `anisotropic_kuwahara` | `kernel_radius_px = (detail / 4.0).round().clamp(2.0, 7.0)` *(drops unused `threshold`/`outline`/`angle_deg`; v3 adds true tensor-oriented anisotropy!)* |
| `moire_interference` | `period_px = detail`, `angle_a_deg = angle_deg`, `angle_b_deg = angle_deg + 7.5 + threshold * 35.0`, `pm_depth_a = 3.2`, `pm_depth_b = -2.4`, `mix = outline.clamp(0.15, 1.0)` *(removes forced `0.15` floor!)* |
| `wavelet_detail` | `detail_gain = 1.0 + outline * 4.0` *(drops unused `detail`/`threshold`/`angle_deg`)* |
| `flow_particles` | `seed_grid_px = detail`, `trail_steps = (8.0 + outline * 24.0).round()`, `step_px = 1.5`, `bg_darken = 0.22`, `trail_decay = 0.85` |

- **`RisographPrint` (`artistic.rs:1023-1128`):** Upgrade `ink_set` presets (`pink_teal`, `sunflower_blue_black`, `pink_blue_yellow`) into an editable plate list (`Vec<RisoPlate>` with independent `color_rgb`, `angle_deg`, `offset_xy`, `density_gain`, and custom separation weights) preserving exact legacy plate defaults on upgrade.
- **`FlowEngraving` & `TopographicContours` (`artistic.rs:428-565`):** Upgrade `style` / `palette` enums into editable `bg_color`, `ink_color`, and `gradient` stops initialized from the exact legacy preset colors.

---

## 5. Migration Verification & Regression Gate (`CC-T37`)

Before closing any family migration batch (`D`–`I`), every upgraded effect must pass:
1. **Legacy Golden Invariance:** Saved v1/v2 `.dith` fixtures rendered **without** clicking Upgrade produce **0-pixel diff** (exact SHA-256 frame hash match) against baseline commit `15622c2ab0aa1903848b9599c9b7d7057b59ecec`.
2. **Upgraded Equivalence Fixture:** Clicking `Upgrade to Programmable Version` with untouched upgraded defaults reproduces the legacy output within declared tolerance (`0` diff for exact algebraic translations; documented PSNR/ΔE tolerance where linear-HDR precision intentionally removes 8-bit banding).
3. **Independence Proof (`CC-T04`, `CC-T21`):** Post-upgrade, editing each formerly coupled control (e.g., rotating `ModulationWave` angle, rotating `DualCarrier` carrier B, editing `AnalogCircuitBend` sliders after picking a recipe, changing `ArtisticMosaic` moiré angle B without touching threshold) changes **only** its declared dimension.
4. **Undo & Roundtrip (`CC-T18`, `CC-T19`):** Upgrade -> Undo restores exact v1 schema & pixels; Upgrade -> Save -> Reload -> CLI render reproduces identical frames.
