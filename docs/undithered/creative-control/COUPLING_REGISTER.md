# Ditherall — Creative Control Coupling Register

**Deliverable:** Batch A (`CC-02`) — Repository-Wide Hidden Coupling, Overloaded Control, Constant & Mismatch Register  
**Pinned Base Commit SHA:** `15622c2ab0aa1903848b9599c9b7d7057b59ecec` *(working tree includes Electronic Material Synthesis, 33 Color Systems, Transparent Exporting, and the Creative Control baseline)*  
**Runtime Catalog Source:** `love-ui/libdither_core.so` (`ds_get_catalog_json`: 67 `EffectSchema`s / 710 registered params + 5 unregistered consumed params, 53 `Algorithm`s, 15 `GeneratorKind`s, 27 `AdvancedGlitch` modules / 393 nested params, 16 `ElectronicMaterial` structs / 289 nested fields, 21 `Transition`s — see [PARAMETER_INVENTORY.csv](./PARAMETER_INVENTORY.csv), 1,593 total rows)  
**Test Hardware Baseline:** AMD Ryzen 5 5600H, 7.1 GiB RAM, NVIDIA GeForce RTX 3050 Laptop GPU (4 GiB VRAM, Vulkan), Fedora Linux  

---

## 1. Constant & Coupling Classification Taxonomy (§2 Contract)

Every discovered constant, overloaded control, or semantic coupling is classified into exactly one category:

| Classification | Meaning | Action Policy |
|---|---|---|
| **`artistic`** | Hardcoded aesthetic choice, hidden mode branch, or forced cross-parameter ratio that restricts creative authorship. | **Decouple & expose** as independent editable property/curve in v2/programmable version while preserving v1 for legacy projects. |
| **`numerical`** | Stability guard (`finite_guard`, division epsilon, AA smoothstep width, clamp preventing NaN/Inf). | Keep private unless directly meaningful (e.g., AA width in experimental aliasing mode); document exact bounds. |
| **`resource policy`** | Resolution cap, RAM/VRAM history ring limit, iteration bound, or CPU/GPU dispatch gate. | Make limits explicit in diagnostics/preferences; never silently degrade final export quality without disclosure. |
| **`intrinsic algorithm definition`** | Defining mathematical constants of a canonical named algorithm (Bayer matrix, Floyd-Steinberg weights, Rec.709 coefficients, Gray-Scott PDE baseline). | Preserve exact math for the named reference algorithm; expose programmable variants separately where useful. |
| **`compatibility`** | Legacy v1 parameter mapping, alias, or default retained strictly so existing `.dith` projects open identically. | Freeze inside versioned legacy path (`renderer_version = 1`); migrate only on explicit user upgrade (`MIGRATION_MAP.md`). |

---

## 2. Cross-Cutting Systemic Findings (Repository-Wide)

### 2.1 Three-Way `seed` Type & Map Mismatch (`unreachable/no-op candidate`)
Ten effects declare `p_seed` in `rust-core/src/registry.rs` (`SpectralPhosphor`, `GlitchSlice`, `VhsWarp`, `VhsOverlay`, `ScreenShake`, `FilmGrain`, `VoronoiStipple`, `JpegDct`, `BitPlaneXor`, `Blackwall`), storing 64-bit string seeds in `EffectLayer.string_params["seed"]` and parsing them with `parse_seed_u64`. Three effects break this contract:

| Effect | Registry Schema | Consumer Code | Classification | Defect |
|---|---|---|---|---|
| `FrequencyProcessor` | `registry.rs:2218` (`p_int`, `0..9999`) | `dsp.rs:242`: `nums.get("seed").copied().unwrap_or(42.0) as u64` | `compatibility` / `artistic` | Ignores canonical `string_params["seed"]`; truncates seed domain to `0..9999` float. |
| `DctDpcmLab` | `registry.rs:2442` (`p_int`, `0..9999`) | `dsp.rs:2182`: `nums.get("seed").copied().unwrap_or(42.0) as u64` | `compatibility` / `artistic` | Ignores canonical `string_params["seed"]`; truncates seed domain to `0..9999` float. |
| `AnalogCircuitBend` | `registry.rs:1841` (`p_int`, `0..9999`) | `analog.rs:272`: `nums.get("seed").copied().unwrap_or(42.0) as u64` | `compatibility` / `artistic` | Ignores canonical `string_params["seed"]`; truncates seed domain to `0..9999` float. |

*(Note: `AdvancedGlitch` also uses `p_int("seed", ..., 4287, 0, 16777215)` at `registry.rs:2603` synced via `nle.rs:3109` into `GlitchGroup.seed: u32`, which is consistent with its own `u32` PRNG seed but inconsistent with `p_seed`.)*

### 2.2 Consumed Parameters Missing from `registry.rs` (`partially implemented`)
Five parameters are actively parsed by Rust evaluators yet completely absent from `registry.rs`, making them invisible to the schema-driven Lua inspector, keyframe/driver system, and catalog tooling:

| Effect | Missing Parameter Key | Consumer Location | Impact | Classification |
|---|---|---|---|---|
| `CustomKernel` | `kernel_csv` (`string_params`) | `dsp.rs:828` (`parse_kernel_csv`) | `preset = "custom_csv"` silently falls back to 3×3 identity (`dsp.rs:838`) because UI cannot author `kernel_csv`. | `artistic` |
| `TransferFunction` | `curve_points` (`string_params`) | `dsp.rs:890` (default `"0,0.25,0.75,1"`) | `mode = "custom_curve"` is locked to the hardcoded 4-point fallback unless JSON is hand-edited. | `artistic` |
| `MathExpression` | `formula` (`string_params`) | `dsp.rs:2693` | `preset = "custom"` cannot receive user expressions from the inspector. | `artistic` |
| `ColorLab` | `lut_path` (`string_params`) | `artistic.rs:1431` | `registry.rs` exposes `lut_strength` without exposing `lut_path` to load a `.cube` LUT file. | `artistic` |
| `TemporalEcho` | `delay_frames` (`params`) | `temporal.rs:56` (default `1.0`, clamped `1..24`) | `mode = "recursive_feedback"` cannot tap multi-frame output lags from UI despite full ring implementation at `temporal.rs:91-95`. | `artistic` |

### 2.3 UI-Only Preset Macros (`unsupported by design (UI preset macro)`)
- **`VhsWarp.damage_preset`** (`registry.rs:766`, `love-ui/lib/inspector.lua:720-760`): Zero Rust evaluator reads `"damage_preset"`. Changing it in Lua zeroes 25 `VhsWarp` numeric sliders and overwrites them with preset tuples. CLI, FFI, and headless renders setting `string_params["damage_preset"]` see no effect. Classification: `artistic` / `compatibility` (macro lives in Lua instead of Rust preset/macro system).
- **`ElectronicMaterial.preset_id`** (`registry.rs`, `nle.rs:3205-3228`): Declared as a choice parameter in `registry.rs`, but `apply_effect_layers_v2` never switches `layer.electronic_material` based on `strs["preset_id"]` — preset loading occurs via Lua/FFI commands. Classification: `compatibility`.

### 2.4 `apply_effect_layer_f32` Parameter Drift & Bailouts (`partially implemented`)
In `rust-core/src/signal.rs:1257-1474`, the linear-light / signed `f32` `ImageSurface` evaluator (`used by SignalGraph and f32 export`) diverges sharply from both `registry.rs` and the u8 evaluators:

| Effect | File & Lines | Exact Parameter Drift / Omission | Classification |
|---|---|---|---|
| `ColorGrade` | `signal.rs:1304-1332` | Reads only 7/14 registry params (`exposure`, `brightness`, `contrast`, `gamma`, `saturation`, `temperature`, `tint`); silently **drops** `hue_shift`, `vibrance`, `black_point`, `white_point`, `shadows`, `highlights`, `posterize`. | `artistic` |
| `Vignette` | `signal.rs:1333-1349` | Reads wrong key `"softness"` (`L1335`) instead of registry `"feather"`; silently **drops** `feather`, `roundness`, `radius`. | `artistic` |
| `Wavefolder` | `signal.rs:1350-1370` | Reads wrong keys `"thresh_lo"` / `"thresh_hi"` (`L1356-1357`) instead of registry `"threshold_lo"` / `"threshold_hi"`; drops `domain`; reads unregistered `"stages"` (`L1359`). | `artistic` |
| `SignalMixer` | `signal.rs:1371-1394` | Reads wrong keys `"mode"` (vs `"op"`), `"gain_a"` (vs `"level_a"`), `"gain_b"` (vs `"level_b"`), unregistered `"mix"`; drops `carrier_cycles`, `carrier_phase`, `normalize`, `ring_mul`, `key_mix`. Only `"bias"` matches! | `artistic` |
| `TransferFunction` | `signal.rs:1395-1415` | Implements only 5 modes (`identity`, `invert`, `gamma`, `soft_clip`/`tanh`, `abs`), reads unregistered `"bias"`, and **drops** `domain`, `pivot`, `thresh_lo`, `thresh_hi`, `levels`, `curve_points`, `solarize`, `threshold`, `window`, `posterize`, `s_curve`, `fold`, `custom_curve`. | `artistic` |
| `Bloom` | `signal.rs:1271-1274` | `effect_layer_supports_f32` allows only 6/11 `glare_mode` values (`legacy`, `multiscale`, `fog_glow`, `streaks`, `starburst`, `halation`), forcing 8-bit fallback on `simple_star`, `sun_beams`, `ghosts`, `phosphor`, `custom_aperture`. | `resource policy` / `artistic` |
| *All f32 effects* | `signal.rs:1261-1269` | Any active `mask`, `field_bindings`, `animated_channels`, `keyframes`, `opacity != 1.0`, or `blend_mode != Normal` immediately disables `effect_layer_supports_f32`, forcing 8-bit quantization. | `resource policy` |

### 2.5 `FieldBinding` Single-Route Limit & Byte-Only Extraction (`partially implemented`)
- **Single-route `.find()` limit** (`signal.rs:233-253` baseline): `resolve_param_field` calls `bindings.iter().find(|fb| fb.enabled && fb.strength.abs() > 1e-6 && fb.param_id == param_id)`. Attaching a second spatial route to the same parameter (e.g., Luma + Edge Mask on `spread`) silently drops all routes after the first.
- **Limited consumer coverage**: Only **15 of 67 effects** (20 parameter IDs) actually call `resolve_param_field` (`AnalogFilter`, `AnalogCircuitBend`, `GeometricWarp`, `Dither`, `BitPlaneProcessor`, `MathExpression`, `Bloom`, `SignalCompare`, `SpatialSwitch`, `SignalOscillator`, `Wavefolder`, `SignalColorEncoder`, `SignalMixer`, `TimeDisplacement`, `AdvancedGlitch`). Binding any other parameter is a silent no-op.
- **sRGB-byte luma & nearest sampling**: `ScalarField::from_rgba` (`signal.rs:124-146`) weights non-linear sRGB bytes (`0.2126*r + 0.7152*g + 0.0722*b`) without linearization, and `sample_aligned` (`signal.rs:181-188`) uses nearest-neighbor `.floor()` only (no bilinear filter, no coordinate-space transform, no `ResponseCurve`, no route mask, no reduction-to-uniform). Classification: `numerical` / `artistic`.

### 2.6 Duplicate State & Unsynced Effect Maps (`partially implemented`)
- **`AdvancedGlitch`** (`nle.rs:3096-3141` vs `registry.rs:2601-2626`): `EffectLayer` owns both `params`/`string_params` and `glitch_group: Option<GlitchGroup>`. On render, `nle.rs` only syncs `master_mix`, `seed`, `macro.*`, `mod.*`, `evt.*`; it **never syncs** `clock`, `timing_mode`, `output_view`, `preview_flash_attenuate`, or `preview_ref_frame` from `layer.params`/`string_params` into `group`.
- **`AdvancedGlitch` & `ElectronicMaterial` forced CPU path**: `nle.rs:3195` (`prefer_gpu: false`) and `nle.rs:3245, 3257` (`prefer_gpu = false`) hardcode CPU execution inside the NLE compositor even when the RTX 3050 Vulkan backend is active (`gpu::is_gpu_active()`), diverging from `signal.rs:1429` which honors `is_gpu_active()`. Classification: `resource policy`.

---

## 3. Family-by-Family Coupling Register (§9.1 – §9.9)

### §9.1 Dither / Halftone / Stipple / Engraving & Pilot Modulation Family

#### A. Pilot Family — Hidden Semantic Couplings (Priority Batch D)

| ID | Effect / Algorithm | File & Line(s) | Coupled Control / Constant | Exact Behavior in Current Code | Class |
|---|---|---|---|---|---|
| **C-01** | `Algorithm::ModulationWave` | `dither.rs:109-120` | `halftone_cell`, `spread`, `threshold_bias`, `halftone_angle` | `freq = (cell*0.08).clamp(0.05,2.0)`; `amp = (4+spread*14).clamp(1,26)`; `thresh = (0.5+bias).clamp(0.1,0.9)`; **`halftone_angle >= 120° -> warp=1.25`, `>= 60° -> warp=0.85`, `< 60° -> warp=0.0`** (rotation slider switches rendering mode!). | `artistic` / `compatibility` |
| **C-02** | `Effect::ModulationWave` | `signal_fx.rs:566-638` | `warp` (continuous float) | 3 mutually exclusive renderers disguised as one float: `<0.05` hard horizontal scanlines; `0.05..1.05` UV warp with hardcoded `dx*36.0`, `dy*12.0`, `freq*0.5`; `>=1.05` vertical contour phosphor with hardcoded `line_freq=freq*1.45`, `disp=amp*0.85`, `ripple=freq*0.35`, `cutoff=thresh*0.32`, fixed noise seed `0x51A1_C0DE`, `duty=0.72-0.48*norm_l`, edge slope `7.5`, intensity floor `0.28+0.72*norm_l^0.75`. | `artistic` |
| **C-03** | `Effect::ModulationWave` | `nle.rs:2900-2908`, `signal_fx.rs:561-564` | `phase_turns == 0` | When `phase_turns == 0` and no animation channel targets it, silently falls back to hardcoded auto-advance `frame_idx * 0.14` rad/frame (cannot hold a static phase=0 across frames!). | `artistic` / `compatibility` |
| **C-04** | `Algorithm::FmAmWaveform` | `dither.rs:140-151`, `signal_fx.rs:854-917` | `halftone_cell`, `spread`, `threshold_bias`, `halftone_angle` | Maps `cell*0.06->freq`, `1.8+3.5*spread->fm_dev`, `0.65+bias->pwm_mix`, **`halftone_angle >= 45° -> vertical: bool`** (binary axis switch). Hardcodes auto-phase `frame_idx * 0.16`, FM floor `0.25 + phase_mod*l`, edge slope `6.0`. | `artistic` / `compatibility` |
| **C-05** | `Effect::FmAmWave` (v2) | `signal_fx_v2.rs:1264-1324` | `vertical`, `angle_deg`, `phase_mod`, `oscillator` | (1) `L1266`: `if angle_raw.abs() < 1e-3 && legacy_vert { 90.0 }` — `vertical` silently blocks setting `angle_deg = 0°`! (2) `L1303`: `phi = coord*freq + l*fm_dev + t_phase` is **PM-only** (dropped true cumulative FM integration from v1!). (3) Hardcodes AA edge widths `0.08` (sine/tri), `0.06` (saw), `0.05` (square). | `artistic` |
| **C-06** | `Algorithm::RuttEtraScanline` | `dither.rs:121-131`, `signal_fx.rs:657-757` | `halftone_cell`, `spread`, `threshold_bias`, glow | Repurposes `cell->spacing`, `0.65+1.1*spread->elevation`, `1.4+2.5*bias->thickness`; **hardcodes `glow = 0.55`** (`dither.rs:128`), `elev_px = elev*h*0.14`, `l < 0.04` cutoff, `br = 0.35+0.65*l`, `0.55/0.45` tint mix, post-bloom `(0.28, glow*1.15, 4)`. | `artistic` / `compatibility` |
| **C-07** | `Effect::RuttEtra` (v2) | `signal_fx_v2.rs:615-856` | `mode = cross_grid`, background, 3D camera | `cross_grid` hardcodes vertical spacing `spacing * 1.35` (`L770,774`) and vertical trace brightness `0.72` (`L792-794`); opaque background hardcoded `[5, 7, 12]` (`L855`); 3D camera hardcoded `z_cam = 2.65 - z2` (`L627`), `elev_3d = elevation * 0.45` (`L615`). | `artistic` |
| **C-08** | `SpectralPhosphor` (`DualCarrier`) | `modulation.rs:3009-3142` | `angle_deg`, `guide`, `waveform`, `fine_gate_*`, `jitter_px`, `core_whitening`, `dropout` | (1) Coarse & fine carriers share one `angle_deg`, one `guide`, one `waveform`, one `pulse_duty` (`L3025, 3053-3058`). (2) Fine jitter hardcoded to `0.75 * d` (`L3029`). (3) Coarse gain forcibly attenuated by **`1.0 - 0.75 * fine_gate`** (`L3075, 3124`). (4) Coarse core whitening hardcoded to `0.45 * core_whitening * cov^3` (`L3076, 3125`). (5) Dropout highlight protection hardcoded `1.0 - smoothstep(0.60, 0.92, l) * 0.65` (`L3065, 3114`). | `artistic` |

#### B. Remaining Coupled `Dither` Signal Algorithms & Print/Texture Effects

| ID | Effect / Algorithm | File & Line(s) | Coupled Control / Constant | Exact Behavior in Current Code | Class |
|---|---|---|---|---|---|
| **C-09** | `Algorithm::ChromaLumaDelay` | `dither.rs:132-139`, `signal_fx.rs:772-823` | `halftone_cell`, `spread` | `halftone_cell` drives **both** `shift` (`1.0x`) and `blur_radius` (`0.9x`); `fx_chroma_delay` hardcodes `res_scale = (w/360).clamp(0.75,4.0)`, luma ringing `*0.22` at `x-2`. | `artistic` / `compatibility` |
| **C-10** | `Algorithm::LineEngraving` | `dither.rs:152-161` | `halftone_cell`, `threshold_bias` | `cell*16 -> lines`; **`threshold_bias > 0.12` switches binary `crosshatch` bool**. | `artistic` / `compatibility` |
| **C-11** | `Algorithm::VoronoiStipple` | `dither.rs:162-169` | `halftone_cell`, `threshold_bias` | `cell -> cell_size`; **`threshold_bias <= 0.05` switches binary `invert` bool**. | `artistic` / `compatibility` |
| **C-12** | `Algorithm::PixelSort` | `dither.rs:170-178` | `threshold_bias`, `halftone_angle`, `spread` | `bias` drives **both** `lo = 0.14+0.5*b` and `hi = 0.90+0.2*b`; `angle >= 45° -> vertical`; **`spread > 0.85 -> reverse`**. | `artistic` / `compatibility` |
| **C-13** | `Algorithm::JpegDctBlocks` | `dither.rs:179-185` | `halftone_cell`, `spread` | `cell*0.95 -> quant`; `1.6+3.0*spread -> chroma_sub`. | `artistic` / `compatibility` |
| **C-14** | `Algorithm::BitPlaneXor` | `dither.rs:186-194` | `halftone_cell`, `spread`, `halftone_angle` | `(cell-2)%8 -> bit_plane`; `1+2*spread -> strength`; **`angle (<60/<120) -> 3-way mode (0/1/2)`**. | `artistic` / `compatibility` |
| **C-15** | `Algorithm::ReactionDiffusion` | `dither.rs:195-204` | `halftone_cell`, `spread`, Gray-Scott `F/k` | `14+1.5*cell -> iters`; `0.8+spread -> contrast`; **hardcodes Gray-Scott `feed=0.039`, `kill=0.061`** (`dither.rs:200-201`). | `artistic` / `intrinsic algorithm definition` |
| **C-16** | `Algorithm::DatamoshSmear` | `dither.rs:205-224` | `spread`, `halftone_cell`, `decay`, `motion_only` | **Inconsistent mapping** between temporal (`0.78+0.18*spread`, `2.8*cell`) and stateless (`0.78+0.25*spread`, `3.2*cell`); hardcodes `decay=0.22`, `motion_only=1.0`. | `artistic` / `compatibility` |
| **C-17** | `Algorithm::SlitScanTime` | `dither.rs:225-243` | `halftone_cell`, `halftone_angle`, `spread` | `cell -> depth` (`4.0x` vs `4.5x`); **`angle (<40/<110) -> 3-way map_mode (0/1/2)`**; `1.8+3*spread -> freq`. | `artistic` / `compatibility` |
| **C-18** | `Effect::ArtisticMosaic` | `artistic.rs:688-1013` | `mode`, `detail`, `threshold`, `outline`, `angle_deg` | Six unrelated algorithms crammed onto 4 sliders: `threshold` becomes second-grating angle delta `a2 = angle+7.5+threshold*35°` in `moire_interference` (`L920`, with hardcoded PM depths `+3.2/-2.4`); `outline` becomes border darken (`0.75x`/`0.55x`), moire mix (clamped `>=0.15`, `L935`), Haar wavelet gain (`1+4*outline`, `L948`), or flow trail length (`8+24*outline`, `L986`, with hardcoded bg darken `0.22`, step `1.5`, decay `0.85`); `anisotropic_kuwahara` ignores `threshold`/`outline`/`angle_deg` and runs axis-aligned box Kuwahara (`rad=detail/4`). | `artistic` |
| **C-19** | `Effect::RisographPrint` | `artistic.rs:1023-1128` | `ink_set` | Bundles fixed ink RGB, fixed halftone screen angles (`15°, 75°, 0°, 30°, 45°`), and fixed RGB-to-density separation matrices (`L1074-1081`); plates cannot be edited independently. | `artistic` |
| **C-20** | `Effect::FlowEngraving` / `TopographicContours` | `artistic.rs:438-445`, `543-565` | `style` / `palette` | Hardcoded ink/paper color pairs and contour ramps inside named enum branches; no custom palette/gradient override. | `artistic` |
| **C-21** | Ordered/Diffusion Reference Algorithms | `dither.rs:286-335`, `1859-2210` | Bayer/ClusteredDot matrices, diffusion kernels | Fixed threshold matrices and causal error-diffusion stencils. | `intrinsic algorithm definition` |

---

### §9.2 Color / Palette / Mathematical Signal Processing

| ID | Effect | File & Line(s) | Issue / Hidden Constant | Class |
|---|---|---|---|---|
| **C-22** | `FrequencyProcessor` | `dsp.rs:242`, `dsp.rs:249-256` | (1) `nums.get("seed")` 3-way mismatch. (2) **Silent downscale**: any image with `w > 512` or `h > 512` is decimated by `ceil(max(w,h)/512)` before FFT, changing effective spatial frequency (`cyc/px`) and blurring reconstruction on HD/4K inputs! | `resource policy` / `artistic` |
| **C-23** | `DctDpcmLab` | `dsp.rs:2182` | `nums.get("seed")` 3-way mismatch (`p_int 0..9999` instead of `p_seed`). | `compatibility` |
| **C-24** | `CustomKernel` | `dsp.rs:828-838` | `kernel_csv` missing from `registry.rs`; invalid/empty CSV silently falls back to 3×3 identity. | `artistic` |
| **C-25** | `TransferFunction` | `dsp.rs:890`, `signal.rs:1395-1415` | `curve_points` missing from `registry.rs`; f32 path drops 7/12 modes + 5 params. | `artistic` |
| **C-26** | `MathExpression` | `dsp.rs:2693` | `formula` missing from `registry.rs`; evaluates strictly on u8 `[0,1]` RGB (no HDR/signed input). | `artistic` |
| **C-27** | `ColorLab` | `artistic.rs:1431` | `lut_path` missing from `registry.rs` while `lut_strength` is exposed. | `artistic` |
| **C-28** | `ColorGrade` / `Vignette` / `Wavefolder` / `SignalMixer` | `signal.rs:1304-1394` | Severe f32 vs u8 parameter drift (see §2.4 table). Also `ColorGrade` f32 hardcodes contrast pivot `0.18` (`L1318`) and temp/tint gains `0.22 / 0.18` (`L1314-1316`). | `artistic` / `numerical` |

---

### §9.3 Glare / HDR / Optical Processing

| ID | Effect | File & Line(s) | Issue / Hidden Constant | Class |
|---|---|---|---|---|
| **C-29** | `Bloom` (`glare_mode`) | `signal.rs:1271-1274`, `glare.rs:369`, `944` | `effect_layer_supports_f32` restricts f32 HDR path to 6/11 modes (`simple_star`, `sun_beams`, `ghosts`, `phosphor`, `custom_aperture` fall back to 8-bit). | `resource policy` / `artistic` |
| **C-30** | `Bloom` (`legacy` vs `v3`) | `nle.rs:2843-2896`, `glare.rs:348-366` | Legacy bloom (`fx_bloom_v2`) applies spatial `FieldBinding` on `intensity` as a post-hoc pixel delta multiplier `(eff/base).clamp(0,4)` (`nle.rs:2885`) rather than pre-blur source weighting; `fx_glare_v3` uses single-route `.find()` (`glare.rs:428`). | `artistic` / `compatibility` |
| **C-31** | `Bloom` (`multiscale` radii) | `glare.rs:369-600`, `registry.rs` | Single `radius` slider scales all 4 multiscale bands together (near/medium/wide/air weights are independent, but band radii are derived multiples of `radius`, not independently editable radii). | `artistic` |
| **C-32** | `Bloom` GPU path | `gpu.rs:587-729` | GPU `Bloom` shader handles subset of glare parameters; complex modes (`custom_aperture`, `phosphor` persistence) fall back to CPU. | `resource policy` |

---

### §9.4 CRT / VHS / Display & Analogue Signal Synthesis

| ID | Effect | File & Line(s) | Issue / Hidden Constant | Class |
|---|---|---|---|---|
| **C-33** | `AnalogCircuitBend` | `analog.rs:225-272`, `299-390` | (1) When `recipe != "custom"`, **ALL 6 user sliders are silently ignored** and replaced by hardcoded recipe tuples (`L227-271`). (2) `seed` reads `nums["seed"]` (`L272`). (3) Hardcodes `band_wave` freq `18.0`, `tear_gate` `0.72 -> (1.0/0.22)`, `0.35*band_wave`, ringing taps `(0.55, -0.35)` and RGB factors `(1.0, 0.85, -0.35)`, crosstalk `(0.35, 0.28, 0.35)`, diode drive `1 + 2.6*burn`. | `artistic` |
| **C-34** | `VhsWarp` | `registry.rs:766`, `love-ui/lib/inspector.lua:720-760` | `damage_preset` is a UI-only Lua macro with zero Rust consumer; mutates 25 sliders destructively without preserving previous values or undoable macro mapping. | `artistic` / `compatibility` |
| **C-35** | `ElectronicMaterial::RescanSettings` | `electronic_material/settings.rs:908-915`, `1217-1220` | **5 unconsumed fields** (`display_width`, `display_height`, `beam_duty`, `sensor_width`, `sensor_height`): serialized and clamped in `settings.rs` but NEVER read in `render.rs`, `operators.rs`, or `gpu.rs`. Virtual display/sensor grid mismatch is therefore only driven by `triad_pitch_px` & `sensor_angle_deg`/`phase`, not true dual-grid resolution! | `artistic` / `unreachable/no-op candidate` |
| **C-36** | `VirtualRescan` | `modular.rs:322-347` | `mode = "raster_deflect"` hardcodes 3-pixel vertical splat kernel `(-1..=1)` with weights `(0.45, 1.0, 0.45)` and additive u8 clamping; no beam width or phosphor mask interaction in `raster_deflect` mode. | `artistic` |

---

### §9.5 Generators / Electronic Material / Oscillators

| ID | Generator / Effect | File & Line(s) | Issue / Hidden Constant | Class |
|---|---|---|---|---|
| **C-37** | `GeneratorKind::SignalRamp` | `signal.rs:654-660` | **Overloads `seed` as orientation angle**: `ang = (seed % 360) deg`! Changing `seed` rotates the ramp instead of changing randomness. | `artistic` |
| **C-38** | All 15 `GeneratorKind`s | `compositor.rs:1107-1191`, `signal.rs:607-725` | All 15 generators share only 4 flat controls (`scale`, `seed`, `phase`, `speed`): **29 of 60 generator-parameter pairs are ignored no-ops** (`ColorBars`, `LumaRamp`, `RadialEdge`, `OpticalTestCard` ignore all 4; `Checker` ignores `seed/phase/speed`; `Noise` ignores `scale/phase/speed`; `Wave`/`Plasma`/`Spiral`/`Interference` ignore `seed`; `Truchet` ignores `phase/speed`). Hardcoded constants: `RadialEdge` radius `0.34`; `Checker` `[235,20]`; `SmoothNoise`/`FractalNoise`/`Voronoi` circular phase radius `0.85`; `FractalNoise` `4` octaves; `Voronoi` `F2-F1 * 1.6`; `Plasma` ratios `(1.0,0.8,1.1)` & HSV `(0.85,0.92)`; `Spiral` `2.0` arms; `Truchet` non-aspect UV, arc width `0.08`, slope `14.0`; `Interference` ratios `(1.0,0.75,0.5)` & phase `2.0x`. Output is quantized to RGBA8 before routing! | `artistic` |
| **C-39** | `ElectronicMaterial` | `nle.rs:3207`, `3245`, `3257` | (1) Global static `EM_FB_MAP: Mutex<Option<HashMap<u64, ...>>>` breaks preview/export isolation. (2) NLE compositor forces `prefer_gpu = false` despite `electronic_material/gpu.rs` existing. (3) 289 nested struct fields live outside `registry.rs` `ParamSpec` (only 17 master macros exposed in `registry.rs`). | `resource policy` / `artistic` |

---

### §9.6 Advanced Glitch / Corruption / Transitions

| ID | Effect / Subsystem | File & Line(s) | Issue / Hidden Constant | Class |
|---|---|---|---|---|
| **C-40** | `AdvancedGlitch` (top-level vs `GlitchGroup`) | `nle.rs:3096-3204`, `registry.rs:2601-2626` | 5 of 7 registry params (`clock`, `timing_mode`, `output_view`, `preview_flash_attenuate`, `preview_ref_frame`) are never synced into `layer.glitch_group` during NLE evaluation; `nle.rs:3145` uses `.find()` for single `group_mask`; `nle.rs:3195` forces `prefer_gpu: false`. | `compatibility` / `resource policy` |
| **C-41** | `AdvancedGlitch` (27 modules, 393 params) | `glitch/settings.rs:714-1188` | All 393 nested module parameters are untyped `HashMap<String, f32>` / `HashMap<String, String>` defaults without `ParamSpec` units, soft/hard ranges, or capability declarations in `registry.rs`. | `artistic` |
| **C-42** | `Transition` (21 transitions) | `transitions.rs:189`, `catalog.json` | Catalog exposes only `id` and `label`; no per-transition `ParamSpec` schema for transition parameters (angle, feather, seed, per-channel mix, curve). | `artistic` |

---

### §9.7 Transform / Masks / Regional Processing / Compositing

| ID | Effect / Subsystem | File & Line(s) | Issue / Hidden Constant | Class |
|---|---|---|---|---|
| **C-43** | `MaskConfig` & `LayerComposite` | `signal.rs:1261-1269`, `nle.rs:2508` | Any active `mask`, `opacity != 1.0`, or `blend_mode != Normal` disables the f32 HDR pipeline (`effect_layer_supports_f32 == false`) and falls back to 8-bit sRGB compositing. | `resource policy` / `numerical` |
| **C-44** | `SpatialSwitch` / `GeometricWarp` | `modular.rs:228-229`, `analog.rs:537-538` | Both rely on single-route `resolve_param_field` (`.find()`) over RGBA8 `FieldSourceMap` (no native f32 signed vector2 port yet). | `numerical` / `artistic` |

---

### §9.8 Temporal / Motion / Audio / Live Performance

| ID | Effect / Subsystem | File & Line(s) | Issue / Hidden Constant | Class |
|---|---|---|---|---|
| **C-45** | `SignalGraph` feedback | `graph.rs:39`, `727-765`, `820-835` | Baseline v1 `GraphExecState` stored only `prev_outputs` (collapsing all `delay_frames >= 1` to 1-frame delay); non-mixer nodes with a feedback edge hardcode a **65/35 linear mix** (`0.65 * primary + 0.35 * feedback`, `graph.rs:826`)! | `artistic` / `resource policy` |
| **C-46** | `TemporalEcho` | `temporal.rs:56` | `delay_frames` (`1..24`) is consumed in `recursive_feedback` mode but absent from `registry.rs`. | `artistic` |
| **C-47** | `ElectronicMaterial` feedback | `nle.rs:3207` | Process-global `static EM_FB_MAP` mixes preview and export feedback buffers for the same `layer.id`. | `resource policy` |
| **C-48** | `LayerTemporalState` | `signal_fx.rs:13`, `253` | Hardcoded global budget `DEFAULT_HISTORY_BUDGET_BYTES = 120 MiB` and ring cap `clamp(2, 64)` frames. | `resource policy` |

---

### §9.9 Text, Vector, Drawing & Export

| ID | Subsystem | File & Line(s) | Issue / Hidden Constant | Class |
|---|---|---|---|---|
| **C-49** | Text / Shape Rasterization | `compositor.rs:725`, `1194`, `1912` | Text & vector shapes are immediately rasterized to RGBA8 before entering the effect stack; `glyph_5x7` fallback bitmap (`L1194`) is hardcoded monochrome geometry; no primitive-preserving pass-through across compatible vector-capable effects (`Engraving`, `RuttEtra`, `ModulationStudio`). | `resource policy` / `artistic` |
| **C-50** | High-Precision Export Boundary | `ffi.rs:7237-7268`, `signal.rs:1257` | f32/EXR export chain checks `effect_layer_supports_f32`; any unsupported effect (60 of 67 effects) or active mask/keyframe/binding drops the entire stack to 8-bit sRGB upscaled to float unless explicitly separated. | `resource policy` / `numerical` |

---

## 4. Summary Statistics & Pilot Gate Readiness

- **Total Inventory Rows Audited:** `1,593` (`PARAMETER_INVENTORY.csv`)
- **Flagged Findings:** `51` `hidden coupling`, `86` `partially implemented`, `36` `unreachable/no-op candidate`, `2` `unsupported by design (UI preset macro)`
- **Pilot Family (`ModulationWave`, `FmAmWaveform`/`FmAmWave`, `RuttEtraScanline`/`RuttEtra`, `SpectralPhosphor`) Status:** All hidden semantic couplings (`C-01` through `C-08`) are documented with exact line numbers and mapped to exact backward-compatible `v1 -> v2` upgrade transforms in [MIGRATION_MAP.md](./MIGRATION_MAP.md).
