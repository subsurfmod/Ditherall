# Undithered — Creative Control & Programmable Effects
## Application-wide architecture, implementation roadmap and release contract

**Prepared:** 2026-12-08. **Target:** Undithered Rust + LÖVE2D, building on the public main branch whose README identifies v3.0.0. **Status:** proposed engineering specification, not a code patch or a claim that the current local build passes these requirements.

## 0. Read this before implementing

The purpose is not to inflate the number of effects, sliders, workspaces or shader variants. It is to increase the number of useful, distinct, deliberately constructible results from the effects already in Undithered. Make independent artistic choices independently editable; make the relationship between a source and a parameter configurable; make intermediate signals reusable; keep defaults approachable; make unconventional sampling and processing possible without undefined behavior. Treat the supplied red/coral/yellow luminous silhouette with dotted vertical carriers, diamond lattice, stochastic granular regions and solid highlights as the first creative proof of this architecture. A preset is not a screenshot, a prerecorded animation or a special shader that recognizes one input.

This plan supplements the earlier Glare/HDR/Raster Weaver, mathematical DSP, advanced glitch and procedural electronic material specifications. Do not create competing versions of FFT, noise, history, graph execution, Glare, audio analysis or animation. Inspect current checkout and tests before implementation. Previous QA findings are historical regression obligations, not assumptions about the newest build. Do not reintroduce a separate Motion workspace, redesign the dark monospace UI, or force users into a graph for simple edits. Preserve `.dith` projects, exact editable source properties after Image-to-Video transfer, existing presets and CLI behavior. Rust owns math, schemas, validation, state and evaluation; Lua owns interaction/presentation; WGSL owns GPU kernels where appropriate. All illustrative structures below must be reconciled with current names and types, not pasted as a parallel subsystem.

### What is actually known about the current implementation

Public source inspected in this conversation, including the main branch and earlier indexed revision `15622c2ab0aa1903848b9599c9b7d7057b59ecec`:

- [README](https://github.com/subsurfmod/Undithered/blob/main/README.md) identifies v3.0.0 and describes the existing workspaces, 64 FX layers, 53 algorithms, 53 presets, drivers and GPU controls. Counts are documentation claims, not a fresh runtime inventory.
- [`registry.rs`](https://github.com/subsurfmod/Undithered/blob/main/rust-core/src/registry.rs): `ParamSpec` already has ID, label, group, kind, numeric/string defaults, soft/hard ranges, unit, scale, keyframe interpolation, choices, advanced flag, conditional visibility and help. `EffectSchema` has renderer version, mask/gradient/history support and basic toggle. Extend this rather than introducing a second catalog.
- [`nle.rs`](https://github.com/subsurfmod/Undithered/blob/main/rust-core/src/nle.rs): `EffectLayer` owns versioned rendering, numeric/string maps, keyframes, animated channels, mask, gradient, typed Spectral settings, dither configuration, field bindings and advanced glitch group. New defaults are derived from registry schemas. Reconcile overlapping typed settings and maps to one canonical value per property.
- [`animation.rs`](https://github.com/subsurfmod/Undithered/blob/main/rust-core/src/animation.rs): existing time domains, curve interpolation, PhaseLoop, LinearDrift, Oscillator, PeriodicNoise, AudioEnvelope, LinkParam and Expression provide a strong starting point. Do not implement duplicate LFO/keyframe machinery.
- [`signal.rs`](https://github.com/subsurfmod/Undithered/blob/main/rust-core/src/signal.rs): existing `FieldBinding` specifies target parameter, source layer or current input, channel, input/output ranges, inversion, strength, combine and address mode. `ScalarField` is floating-point. `evaluate_field_binding` defines add/multiply/replace/min/max. `resolve_param_field` resolves the first active binding for a target and receives RGBA bytes in this inspected function; this is a specific limitation, not proof that all current processing is byte-based. Extend resolution to ordered multi-route stacks and typed resource ports.
- [`dither.rs`](https://github.com/subsurfmod/Undithered/blob/main/rust-core/src/dither.rs#L109): ModulationWave computes frequency from halftone cell, amplitude from spread, threshold from threshold bias, and chooses warp branches from angle thresholds 60/120 degrees. FM/AM maps angle to a Boolean axis switch. Rutt/Etra also derives controls from generic settings. These are concrete examples of hidden semantic coupling. Retain them only for legacy compatibility.
- [`modulation.rs`](https://github.com/subsurfmod/Undithered/blob/main/rust-core/src/modulation.rs#L334): SpectralSettings already has geometry, guide, jitter, stipple, gradient, emission, glow, sampling and diagnostics. DualCarrier shares orientation, waveform and guide, has predetermined jitter scaling and attenuation `1 - 0.75 * fine_gate`. Preserve exact legacy path; expose independent controls and make the relationships optional in a new engine.
- [`inspector.lua`](https://github.com/subsurfmod/Undithered/blob/main/love-ui/lib/inspector.lua): already intended to be driven by Rust effect schemas; retain that principle. Inspect actual controls and nested groups to confirm any inconsistencies.

Dither Boy is a functional/design reference, not a source-code reference. Its public tutorials illustrate independent pattern scales and customizable luminance-dependent shapes. The algorithms proposed here are native designs, not claims about proprietary internals. No new hardware GPU or GUI runtime tests were performed for this plan; check the current revision before treating any specific limitation as still present.

## 1. Design constitution: rules for every effect

1. **One control, one primary meaning.** Rotation rotates, period controls period, mode selects mode. A macro may intentionally drive many targets but must visibly be a macro, with an editable mapping.
2. **Separate independent dimensions.** Source sampling, guide sampling, pattern geometry, quantization, temporal evolution, emission and display resolution are distinct. Do not repurpose generic sliders to hide effect-specific variables.
3. **Make policy explicit.** If luminance darkens coarse lines, expose the attenuation curve and amount. If thresholds select an internal branch, expose the branch as a choice. Keep technical implementation details private when they have no artistic meaning (workgroup size, allocation offsets, FFT plan IDs).
4. **Expose meaningful intermediate stages.** Guide, phase, coverage, displacement, threshold, emission, motion, history and residual can be inspected and, where useful, routed. Not all intermediates need to be public.
5. **Enable combinations, not just modes.** Modular sub-stages with per-stage bypass, mix, reorder and compatible ports. Distinguish mutually exclusive mathematical alternatives from independent effects.
6. **Every editable property has declared capabilities.** Temporal, spatial, uniform-only, structural, discrete, read-only; no misleading modulation buttons or invisible no-op controls. Spatial modulation of a global FFT size, algorithm choice or texture allocation is not meaningful; instead provide a per-pixel blend between precomputed alternatives when useful.
7. **Sensible defaults, wide artistic range.** Soft slider bounds are ergonomic; hard bounds protect finite math, memory and runtime. Experimental mode enables intentional aliasing, overshoot, wrapping, negative signals and unusual combinations; never unbounded allocations, shader hangs, invalid data or undefined behavior.
8. **Non-destructive and deterministic.** Same project, time, quality and backend settings give the same output independent of UI navigation. Live randomness and performance state can be explicitly recorded or baked. All preset stages remain editable.
9. **One engine in both workspaces.** Image edits and Video animation target the same objects and property IDs. The graph is optional; presets and standard inspectors remain first-class.
10. **Prove creativity with actual output.** A schema entry, passing unit test, menu item or render success is not proof a feature is complete. Require visual studies, GUI authoring, save/reload, animation, export and performance evidence.

### What NOT to do

Do not turn every constant into a slider. Preserve inherent mathematical constraints, e.g. causal error-diffusion order, conjugate symmetry when requesting real FFT output, proper DCT normalization, nonnegative physical radii, finite history budgets. Expose meaningful alternatives rather than breaking contracts. Do not replace a 4-control effect with a 100-control default view. Do not add a second node engine, separate video renderer or separate modulation editor for each effect. Do not change established preset appearances silently. Do not falsely label a fixed uniform parameter as per-pixel controllable merely because a binding exists.

## 2. First deliverable: repository-wide parameter and processing inventory

Create a versioned inventory generated from registry and reviewed against actual Rust/WGSL consumers. Include all current effect kinds, algorithms, generators, transitions, masks, layer operations, nested glitch/optical modules and preset macros. Count actual items, not README counts. For each, record:

```
kind, renderer_version, stable_parameter_id, display_label, units,
source_of_truth, default, soft_range, hard_range, evaluator_consumer,
active_modes, time_capability, spatial_capability, resource_dependency,
backend_path, legacy_mapping, hidden_artistic_constants, diagnostic_ports,
fixture, status, evidence
```

Statuses: verified, partially implemented, unsupported by design (reason), hidden coupling, unreachable/no-op candidate, blocked, unverified. Classify constants as artistic, numerical, resource policy, intrinsic algorithm definition or compatibility. Flag any two unrelated concepts sharing one slider, mode switch disguised as continuous control, default mismatch, unconsumed parameter, missing units, duplicate state, hidden source response, missing CPU/GPU counterpart, early quantization, hard-coded phase speed, fixed random seed or feedback history. Inspect shader uniforms, CPU closures, FFI serialization, schema visibility and parameter resolution. Audit each branch with suitable fixtures rather than treating an unchanged pixel hash at an inactive setting as a bug.

Produce `docs/undithered/creative-control/PARAMETER_INVENTORY.csv`, `COUPLING_REGISTER.md`, `MIGRATION_MAP.md` and `EVIDENCE.md`. Pin commit SHA and test hardware. First PR should be mostly inventory plus tests, not wholesale architecture edits. Mark new plans as proposed until evidence is produced.

## 3. Canonical property system

### 3.1 Extend existing registry

Use `ParamSpec` as the sole public schema; extend it with typed value shape, unit semantics, capabilities and dependency metadata. New types need serde defaults for old saved data. Keep old public APIs working via adapters. Suggested Rust types (illustrative):

```rust
struct PropertyRef {
    composition: StableId,
    owner: StableId, // layer / effect / generator
    subobject: Vec<StableId>, // carrier, stage, gradient stop, route, etc.
    key: String,
    component: Option<Component>,
}
enum ValueKind { Float, Int, Bool, Choice, Seed, Vec2, Vec3, Color, Curve, Gradient, Matrix, AssetRef, PortRef }
enum SpatialCapability { None, Pointwise, CoordinateField, KernelField, HistoryField, VariantBlend }
enum Rate { Constant, Frame, Field, Structural }
struct Capabilities {
    keyframe: bool, driver: bool, field: SpatialCapability,
    expression: bool, link: bool, rate: Rate,
    affects_topology: bool, affects_history: bool,
}
```

Use stable opaque IDs (string-safe across Lua JSON); never refer to a carrier by array index or display name. Stable IDs survive reorder and rename. Duplicate groups remap internal IDs, preserve external references according to explicit policy, and do not accidentally share animation state. Define property alias migration for old string channels. Store one canonical base value; do not let typed settings, numeric maps and Lua copies disagree. Separate serialized values from runtime evaluated values and UI edit buffers. Type conversions must be explicit and lossless where possible. Enums animate by hold, booleans by step; integers snap once after evaluation; angles can use unwrapped interpolation, vectors/colors have component and whole-value channels. Units: turns internally for phase where feasible; degrees UI; distinguish line tangent angle from normal; pixels in project coordinates, normalized canvas fractions, seconds, frames, cycles/pixel, stops, linear gain, signed normalized values. Document which dimensions scale with output resolution. Avoid silent remapping of legacy units.

### 3.2 Evaluation contract

At frame T, obtain the authored base, evaluate keyframes at the property's declared time domain, apply ordered existing temporal drivers, resolve ordered uniform parameter links, then evaluate spatial routes at their defined coordinates, then sanitize according to the target's contract. Keep separate raw/effective and diagnostic outputs. This is a conceptual order: compile all dependencies together so upstream fields and linked properties evaluate in a topologically valid order. Explicit delayed ports are the only legal feedback cycles. Legacy effects retain their existing evaluation order; conversion must account for it. Do not clamp between routes unless the route requests it. Wrap angle/phase only at evaluation boundary; preserve unwrapped values in animation. Apply structural changes once per frame/transaction, not per pixel.

```text
base value -> temporal curve -> ordered temporal drivers / uniform links
           -> ordered spatial routes -> property domain policy -> kernel
```

A route stack uses the previous route result, not always the original base. Show this order in inspector. `strength=0` or bypass returns exactly the previous value. On a missing source: preserve the unmodulated value, show a broken-link badge and project warning; no silent substitution of unrelated media. Invalid routes are rejected before compilation. Preserve prior valid render plan on failed edit and report error.

### 3.3 Authoring semantics

Editing an animated property must not silently edit a base value while the evaluated value stays unchanged. Show base versus evaluated value, keyframe state, active driver and route status. At a keyframe update its authored value; between keyframes offer Add Key / auto-key or explicit Edit Base. Drivers and spatial routes remain active; show a preview of actual post-modulation value and allow temporary solo of base. Do not automatically bake or solve arbitrary inverse routes. One undo transaction per drag; undo/redo restores values, routes, IDs and cache invalidation. Make multi-select edits and reset to schema defaults work. Discrete and topology-changing changes use a commit transaction and clear dependent history where necessary.

## 4. Universal modulation routing

### 4.1 Sources and rates

Reuse animation and signal infrastructure. Add a unified source picker grouped by current effect input, source before/after chosen stage, layer/mask/alpha, generator output, another effect's named intermediate, mathematical field, shared LFO, audio band/envelope, analyzed motion/edges, prior frame, manual constant and expression. Separate uniform frame signals from per-pixel fields; do not accidentally sample one pixel to turn a field into a scalar. Use explicit reductions (mean, percentile, maximum, centroid, motion energy) and define latency. Source coordinates: project, layer-local, source UV, carrier-local or screen/output pixel; transforms must be explicit, including pixel-center convention and aspect ratio. Address modes clamp, repeat, mirror, zero; filters nearest, linear and supported high-quality sampling. Signed fields preserve negative and HDR values, never gamma-convert scalar data. Channel extraction declares linear luma vs display luma, RGB, alpha, vector components/magnitude and signed encoding. Avoid global copies: reuse source resource by ID.

### 4.2 Route model and math

Extend `FieldBinding` via a versioned adapter. Existing route remap/strength semantics must survive loading legacy projects. New route object: ID, enabled, source port, target PropertyRef, source channel, coordinate transform, range, out-of-range policy, response curve, gain/offset, operation, strength, optional mask, time domain, delay, debug name. Multiple routes allowed per target; exact order serialized. Curves support linear, hold, monotone cubic (no unwanted overshoot), explicit Bezier, periodic LUT/custom curve; evaluate via CPU reference and shared LUT on GPU. Equal endpoints have a documented step policy; reversed ranges allowed; finite checks for all input. Extrapolate, clamp, wrap or mirror chosen explicitly. Normalize source only when route asks.

For previous value p, mapped value q and effective influence a (strength times mask): add `p + a*q`; multiply `p*(1+a*(q-1))`; replace `mix(p,q,a)`; min/max `mix(p,min/max(p,q),a)`; subtract `p-a*q`; difference `mix(p,abs(p-q),a)`; divide only with explicitly defined near-zero policy. For mix/min/max constrain a to [0,1] unless a documented extrapolation operation exists. Signed additive/multiplicative influence can be allowed within finite bounds. At a=0 return p without evaluating invalid arithmetic. Keep unit compatibility: addition uses target units, multiplication dimensionless factors; curve/range mapping is an explicit unit conversion. Replace source and remove route are different actions. Route masks must not be confused with effect masks or alpha.

Example: carrier width base 1 px, temporal oscillator +/-0.25 px, luma mapping [0,1] -> [0,2] px add, edge mask adds 0.7 px, noise multiplier [0.8,1.2]. The result is one authored property with ordered independent routes. Show effective range/histogram, solo route, bypass, reorder, duplicate, reverse map, choose source, set strength and inspect curve. One click to add common Luma → property binding. Advanced source picker reveals arbitrary ports. A hidden field generator remains usable without contributing to image composite.

### 4.3 Uniform-only and expensive fields

Per-pixel threshold, color, gain, phase, UV offset and opacity are natural pointwise fields. Local orientation can define a coordinate warp or a vector field; it is not necessarily an integrable global phase. Local FM requires integration along a specified axis/path. Local blur radius needs gather or a blend between multiple blurred scales; document approximation, not silently pretending global kernel radius is spatial. Global FFT size, kernel dimensions, history capacity, enum choice and algorithm topology are frame/structural. For algorithm selection by mask, render explicit alternatives and blend their coverage or outputs; do not promise local error diffusion without defining boundary and error propagation. Provide clear capability reasons in UI.

## 5. Shared processing stages and optional graph

Define typed ports: linear color (including HDR + alpha convention), scalar, signed scalar, vector2 (units/coordinate frame), phase (wrapped/unwrapped), coverage, discrete index, geometry, temporal history, uniform scalar, event stream. Conversion nodes explicit (luma, normalize, quantize, sample, vector magnitude, color-space conversion). Every port declares domain/resolution/time and backend support. Use existing graph compiler/executor where present; do not build a competing graph. Graph validation checks unique IDs, port names/types, direction/cardinality, resource limits, cycles and delayed history. No instantaneous self-dependencies through hidden inspector links. Delay edges define initial state, delay frames, reset rules and checkpoint behavior. Use one combined dependency graph for effects, sources, parameter links, nested modules and feedback.

A simple effect is still one item in the layer stack. Internally it may be a versioned group of reusable operators. A group can expose curated controls and macro mappings; Advanced opens its substage list; optional graph reveals wiring only when needed. Users can promote a nested property to group inspector, assign label/unit/default/range, group presets and export/import group packages. Macro maps multiple properties through curves with unit-aware targets; avoid replacing existing animation unless explicitly asked. A group is not just flattening rendered pixels. Preserve IDs, resource references, asset manifests, dependencies and required engine versions; validate import, missing assets, incompatible modules, and migrations. No external code execution through preset files.

Compiler plans only necessary passes, caches immutable inputs/guide/LUTs, inserts required conversions, prunes disabled/unused ports, reuses shared resources and aliases scratch buffers only when lifetimes do not overlap. Reorder independent stages only when mathematical semantics are equivalent; order is an artistic choice. Feedback must not read/write same resource without an explicit supported mechanism. Diagnostics request additional outputs lazily and must not alter final render or history.

## 6. Independent sampling, quantization and scale

Define a reusable `SamplingSettings` model rather than one overloaded scale slider:

| Domain | Controls | Contract |
|---|---|---|
| Source | sampling resolution, nearest/linear/high-quality | sampled media detail |
| Guide | resolution, smoothing, edge preservation | signal driving effect |
| Carrier | period, angle, origin, X/Y scale | geometric frequency in project pixels |
| Pattern | cell dimensions, rotation, offset, tile transform | pattern motif geometry |
| Decision | quantization grid, sample/hold, threshold resolution | where decisions occur |
| Noise | correlation length, octave scale, time evolution | stochastic structure |
| Raster/display | scan pitch, triad pitch, physical display grid | optical sampling |
| Output | export resolution, aspect, pixel ratio | final raster |
| Optics | diffusion radii, PSF resolution | light spread independent of pattern |

Use explicit pixel-center transforms; normalized vs absolute scale policy; proxy preview uses same project-coordinate pattern geometry. Clean mode uses derivative-aware coverage, filtering, band-limited sources and supersampling where appropriate; experimental mode offers nearest sampling, deliberate grid mismatch, phase snapping, reduced quantization, hard edges, undersampling, wrap and controlled aliasing. Intentional aliasing must survive export predictably, not be an accident of UI zoom. Expose preview pixel-perfect view at 100% and nearest-neighbor zoom for evaluation. Sampling and raster grids can interact without resizing output. Add quality diagnostics (local phase gradient/Nyquist risk, supersampling cost, grid resolution). Use deterministic stochastic sampling; do not redraw random seed on every UI refresh.

## 7. First vertical slice: Modulation Studio

Implement as advanced configurable modulation effect/algorithm inside existing workspaces, not new workspace. Reuse spectral phase integration, guide extraction, noise, coverage, gradient and HDR/Glare routines. Maintain exact old rendering path for existing ModulationWave, FM/AM and Spectral Phosphor. New default version selects independent controls. Begin with line/dotted/diamond/stochastic/solid and two or more independent carriers; add further geometry only after full workflow passes.

### 7.1 Carrier model

Stable carrier ID, enabled, name, geometry, waveform, spacing X/Y (positive finite), orientation, independent origins, unwrapped phases in turns, duty cycle, line width in pixels, softness, amplitude, offset, guide routes, modulation routes, tonal weight curve, quantization, color/gradient, emission gain, dropout/jitter, blend and named ports. Add per-axis values only when meaningful. Each carrier can have its own guide and palette. Main group controls are curated macros, not hidden coupling. Provide duplicate, reorder, solo, bypass, add, remove, select as modulation source. Arbitrary count within explicit resource budget (e.g. initial 8 interactive carriers, larger offline if supported, not a fixed artistic limit of two). Use dynamically scheduled passes or bounded GPU arrays; report actual limits. Carriers can be purely internal fields (not visible) or emit coverage/color.

For tangent angle theta, normal n=(-sin(theta),cos(theta)), phase in cycles `phi = dot(p-origin,n)/period + phase0`. PM adds `depth_turns * guide`; amplitude changes waveform magnitude, PWM changes duty, frequency modulation integrates `f0 + delta_f * guide` along normal coordinate (prefix sum for axis-aligned paths; rotated-domain resampling or defined path integration for arbitrary angles). Multiplying coordinate by variable frequency is not true integrated FM; label separately as coordinate warp. Apply periodic phase wrap at waveform evaluation. Local width coverage from distance to nearest crest divided by local phase derivative where valid; use supersampling near singularities; define zero-gradient behavior. For a periodic line, `d = abs(fract(phi+0.5)-0.5)*period` and coverage `1-smoothstep(width/2-aa,width/2+aa,d)`. Clamp or wrap according to waveform; do not apply arbitrary gamma to coverage. Preserve physical width when period changes (except intentional overlap). Dotted lines use a second tangent phase to gate coverage; diamond lattice uses independent crossed carriers or lattice SDF; allow multiply for intersection, max for union and add for emission, not identical synonyms. Rings and spirals use radial/angular coordinates; hex/Truchet/custom tile use existing shape/pattern primitives. Flow field carrier requires defined integration/streamlines and termination; stage after simpler forms.

### 7.2 Tonal mixer and response curves

Each band chooses one or more carrier outputs, signal source, response curve or interval, feathering, composition policy and priority. Continuous coverage transitions vs stochastic selection vs additive emission are different modes. For ordered thresholds t1<t2<t3 and soft step S_i, a normalized partition can be constructed with `w0=1-S1; w1=S1*(1-S2); w2=S1*S2*(1-S3); w3=S1*S2*S3`. Sum=1 even if soft ranges overlap. Alternatively normalized arbitrary nonnegative curves with explicit fallback if all zero. Additive overlap need not sum to one; label it and preserve over-range emission. Solid fill is an independent carrier (coverage 1 times mask/response), not a side effect of setting width beyond its valid range. Allow a mask override so the subject remains solid while background textures persist at the same luma. Color may be sourced from different fields for each band. Curves can govern density, phase amplitude, line width, jitter, dropout, orientation, emission and palette coordinate separately. Provide isolated tonal weights and combined coverage previews.

### 7.3 Quantization and interference

Use reusable threshold waveform/custom tile/blue noise, independent offset, rotation, anisotropic cell size, threshold amplitude and bias. Compare scalar coverage to threshold; use stochastic thresholds preserving expected coverage (mean test across many cells). Offer hard threshold, soft coverage, palette quantization, signed residual and binary coverage. Sample-and-hold freezes values per decision cell, not per output pixel. Local dither scale can use defined warped coordinates or explicit variant blend; warn at discontinuities. Route carrier A waveform to B phase, A coverage to B duty, noise to B dropout, external edges to C orientation, etc. Feedback only through delay with initial state. Interference operators: add, multiply, difference, min/max, XOR of binary operands, signed ring modulation, PM/FM/PWM and UV warp. Preserve intermediate signed values. Reuse existing noise and DSP implementations.

### 7.4 Emission

Each carrier supplies coverage and linear HDR color/gain. Compose coverage according to mix policy; additive emission can exceed 1.0, independent opacity/coverage alpha. Preserve source color or choose independent gradient. Support emission-only, source-preserving overlay, full replacement and matte output. Separate display transform; do not tone-map inside every carrier. Feed combined emission to existing Glare service; independent near/medium/wide diffusion, optional per-carrier optical treatment where materially different. Distinguish additive light from physical scattering; reuse common HDR/alpha contract. Provide diagnostics: raw guide, phase, local frequency, waveform, coverage, threshold, density, dropout, band weights, emission, glare, route contribution and final.

## 8. Flagship preset: Emissive Lattice — Spectral Silhouette

Reference is the user-supplied 1080x1440 image with coarse dotted red vertical lines, diamond coral interference, granular pink/coral region, yellow-green solid silhouette. The original source image, guide values and artist's settings are unknown. Match visible structure, not pixel-exact reconstruction. Use any input image/clip/alpha silhouette; additionally ship a fully procedural or original/licensed test silhouette plus soft asymmetric background field. Do not embed reference image as rendered content. Supply an inspectable preset group and a complete asset-free demonstration composition where possible. Source selector offers input luminance or alpha for transparent media; for opaque silhouette use a prepared guide. Keep group editable in Image and Video.

Project size 1080x1440, 30 fps, 120-frame 4s optional loop. Background linearized from #101118. For a demo source, create a soft asymmetric bright region behind a bright silhouette: subject mask value 0.96–1, background outer near 0.02–0.10, middle region 0.20–0.70 with right-side noisy texture, smooth falloffs. Guide smoothing 1.5 px; optional independent edge guide from Sobel with 2 px presmooth. Thresholds below are guide values for the demo, not inferred input values. All colors entered in sRGB and converted to linear.

| Stage | Starting configuration |
|---|---|
| A: coarse dotted lines | tangent vertical 90°, period 100 px, width 1.2 px, tangent dot pitch 4 px, duty 0.35, phase 0 turns, red #FA4560, gain 1.25, weight curve 1 at guide 0.02–0.14, fades to 0.18 at 0.45, 0 at 0.82; jitter 0.15 px; do not gate all shadows off |
| B: diamond lattice | two independent diagonal carriers +45/-45°, periods 12/13 px, widths 1.5/1.3 px, multiply coverage or custom diamond cell SDF, guide PM depths 0.6/0.35 turns, gain 2.0, #FF8968, tonal band 0.12–0.48 feather 0.10, correlated phase warp 0.45 px |
| C: stochastic granular | 2.5 px decision cells, blue-noise threshold plus correlated noise (scale 9 px, strength 0.18), coverage response 0.14 at luma .28 to .85 at .78, dropout 0.22 with independently mapped noise, coral #FF6587 to #FFAE71 by guide, gain 1.8, band .32–.88 feather .12 |
| D: solid fill | constant coverage, guide weight smoothstep(.78,.92,L), optional subject alpha override, #EDFF79, gain 2.6, no forced core whitening |
| Optical | multiscale Glare, max-channel extraction where supported, threshold .65 linear, knee .25, near radius 2 px, medium 8 px, wide 36 px, normalized weights .50/.32/.18; start moderate strength .75, retain sharp source, final exposure tuned to keep yellow-green rather than white clipping |

Above values are starting points to tune against reference and test patterns; match actual engine radius definition. If additive B overlaps C excessively, normalize B/C tonal coverage without reducing independent shadow carrier A. Grain must remain visible at 100% output; avoid giant halos turning everything into smooth blobs. The coarse red traces should extend above and below central textured area. Lattice must clearly appear in middle regions, not just random glowing dots. Granular branch should be visibly different and coexist with lattice under separate spatial mask. Solid silhouette must be readable with textured edges; the result must not require blackening original input manually or clipping all color to white.

**Exposed preset macros:** Coarse Density (period A only), Lattice Density (B periods), Lattice Angle (two diagonal carriers with editable relative angle), Grain Structure (C decision cell size + separately exposed noise), Solid Crossover (D response endpoints translated together), Colour Temperature/Palette (independent stage colors), Phase Motion (route multipliers), Pattern Warp, Optical Spread (Glare radii scaled relative), Emission (all gains), Texture Balance (B/C band weights). All macro targets inspectable and editable; no irreversible flattening. Default macros neutral relative to above authored values.

**Motion variant:** independent phase-loop drivers A=0 or 1 turn/120 frames; B1 +1 turn, B2 -2 turns; C use periodic noise with 120-frame period or stationary seed with periodic coordinate motion; D stationary coverage, optional emission oscillator ±0.1 linear. Final frame virtual 120 equals frame 0 for stateless fixed input. Export frames 0–119, no duplicated endpoint. Source video itself must also be periodic if whole composition claims loop. Glare stateless; persistence off for this loop. Also ship static version for Image. Export a side-by-side reference comparison and contact sheet at frames 0,30,60,90,119,120; direct seek and sequential match. Use actual GUI to adjust B orientation without changing A; adjust grain without changing period; move crossover without changing emission. Show distinct outcomes for arbitrary test input, not a one-image special case.

Companion presets: Cross-Carrier Weave, Clean Phosphor Lines, Granular Electric Surface, Adaptive FM Engraving, Radial Signal Lattice, Chromatic Interference, Experimental Grid Mismatch, Tonal Pattern Study. Each constructed from editable stages with meaningful differences; at least flagship and two companions must pass before declaring initial vertical slice shipped.

## 9. Apply the architecture to every effect family

The following is a migration target, not an assertion that every listed control is missing. Audit current implementation first and preserve working controls. The criterion is that each meaningful artist-facing choice is independently accessible, meaningful in the current mode and composable with the rest of the application. Prefer existing effect names and schemas; add versions or nested stages instead of duplicate effects. Each family must ship a representative preset and real editing workflow evidence.

### 9.1 Dither / halftone / stipple / engraving

- Separate color quantizer from spatial threshold generator, sampling lattice and output geometry. Permit palette, fixed level, binary, per-channel, perceptual color distance and other supported choices independently of threshold pattern where mathematically compatible. Preserve traditional algorithms as named reference implementations.
- Ordered dithering: matrix size, threshold distribution, matrix origin, X/Y scale, rotation, cell shape, bias, spread, threshold normalization, inversion, phase, input prefilter, palette distance and output mix. Editable/imported threshold matrices and tiles. Pattern decision resolution is distinct from geometry and output resolution. For arbitrary rotated matrices define coordinate transform and edge addressing. Canonical Bayer at defaults must match reference.
- Error diffusion: stencil weights, divisor, scan order, serpentine, error gain, clipping policy, edge policy, palette metric and channel coupling; custom kernel validation must enforce causal dependencies for declared scan order and safe finite weights. Do not promise independent per-pixel kernel size or arbitrary orientation without a defined traversal. Provide deterministic parallel variants only where algorithm equivalence or differences are explicitly documented. Spatial error gain/threshold can be meaningful; local switching between diffusion algorithms needs explicit independent render/blend or tiled-reset semantics.
- Stipple/halftone: density, radius, shape, orientation, aspect, spacing, jitter, overlap, placement distribution, local contrast and seed; independent mappings from luma/edges/color/motion. Allow dark sparse dots and bright solid fill. For geometry export preserve primitive list rather than regenerate from raster. Point density is not the same as point radius. Retain stable sample positions across animated radius changes where possible. Distinguish changing placement from moving existing points.
- Engraving/crosshatch: independently configurable hatch families, tangent field, line spacing, width, phase, edge attraction, tonal band weights, multi-pass angle and line ends; explicit path integration for contour-following lines. Expose sampled guide vs source; use existing vector output when geometry exists. Preset: three hatching directions with independent tone bands, editable weights, vector export. Tests: density-only changes counts without radius changes; radius-only changes size without positions; rotating one hatch doesn't rotate another.

### 9.2 Color / palette / mathematical processing

Separate source color space, working domain, tone mapping, output encoding. No hidden display transform between stages. Offer channel selection, arithmetic, independent color ramps and stop IDs, perceptual vs linear RGB interpolation, domain remap, cyclic palette/phase, stop position animation, out-of-range behavior and independent alpha. Expose palette assignment criteria and palette entries separately. Add explicit premultiplied/unassociated conversion when appropriate; preserve transparent edges. Per-pixel gain, hue, curve influence and palette coordinate are valid; palette count and discrete metric are structural, use variant blending if requested. Grade presets are editable stages, not concealed transfer curves.

FFT: named spectrum, magnitude, phase, masks and reconstruction outputs; frequency coordinates in cycles/pixel or normalized Nyquist, DC handling, window, padding, boundary and transform normalization. Separate phase from magnitude modification and preserve conjugate symmetry for real reconstruction (or explicitly expose complex output). Editable masks and spatial-frequency bands; frequency-domain masks are not ordinary image-space masks. DCT: block dimensions, coefficient gain matrix, DC/AC, selection, quantization, scrambling and seed; mathematically correct neutral inverse. Wavelet: decomposition levels, basis, boundary, band gains and selective reconstruction. Kernel: editable matrix, normalization, anchor, iterations, boundary, per-channel strategy, separability optimization. Morphology: shape, radius, iterations, channel/alpha policy, signed distance; local radius needs explicit definition and cost. Expressions: typed, sandboxed, finite, resource-bounded, proper parser/validation. No arbitrary shell or unbounded shader execution. Preset: directional spectral texture with live frequency mask, then independent palette; neutral reconstruction tests plus actual frequency isolation fixture.

### 9.3 Glare / HDR / optical processing

Separate source selection (source RGB, luminance, max-channel, explicit emission field, mask), extraction threshold/soft knee, source gain, highlight limiter, optical model, physical size, independent scale contributions, tint and compositing. Near and wide blur must be independently visible; do not collapse to one effective sigma as an unannounced optimization. Separate horizontal/vertical diffusion, kernel rotation, falloff, chromatic PSF, diffraction rays, ghosts, halation and persistence. Each stage has its own bypass and diagnostic. Reuse shared GPU pyramid, PSF convolution and HDR surfaces; CPU reference defines math, GPU approximation declared and tested. For spatially varying radius support quantized multi-scale gather/blend with clearly labeled semantics; source-space scatter and output-space gather are different. Emission gain should preserve values above 1.0 in supported pipeline; no implicit tone mapping until display/export. Ordinary glow stateless; phosphor persistence uses history resource with checkpoints. Preset: crisp red/coral dotted emission and diffuse halo; wide radius independent of near, mask, threshold and gain. Test impulse PSF, alpha fringe, high precision, no wrap, preview/export, legacy appearance, resolution independence.

### 9.4 CRT / VHS / display and analogue signal synthesis

Separate content transform, display raster resolution, physical phosphor mask, beam width, scan pitch and phase, convergence, horizontal/vertical sync, bandwidth, noise, chroma encoding/decoding, tape transport, head switching, dropout, optical diffusion and camera rescan. Analog imperfections per-stage rather than always post-overlay. Independently switch and reorder compatible components, define units and domains (source samples, display pixels, line time, output pixels). True raster deflection is not an overlay; display coordinates, virtual sensor coordinates and source image coordinates must be separate. Local convergence/deflection can be vector fields, while line count and physical sensor dimensions structural. Expose wave shape, frequency, gain, noise spectrum and temporal coherence; no forced VHS texture when only sync jitter wanted. Provide clean vs intentionally aliased virtual display, and independent source/camera zoom. Preset: CRT phosphor aperture grille with separate display and camera grids, stationary mask and animated source. Tests: disable all imperfections -> ideal display or declared identity mode; phase independent of scan pitch; rescan moiré changes without moving source geometry; masking/alpha correct; no unwanted clipping.

### 9.5 Generators / electronic material / oscillators

Every generator must have a proper type-specific schema. Replace generic scale/seed-only inspection where still present. Geometry: size, origin, rotation, aspect, shape/SDF parameters; gradient: coordinates, repeat, phase, warp, ramp; wave: period, orientation, phase, amplitude, waveform, duty, offset, sync and FM/PM/AM; noise: distribution, correlation length, anisotropy, seed, octaves, lacunarity, gain, time evolution and periodicity; Voronoi: distance metric, feature output, jitter, cell ID; interference: independent carrier inputs and combination. Expose relevant output ports: scalar, signed, vector, color, mask, phase, distance, edge/ID and geometry. Field-only generators do not need to render visible pixels. Route generator parameters exactly like effect parameters, with phase as native animation target. Reuse existing electronic material implementation; provide independently editable foreground/background, texture/quantization, silhouette, raster and rescan. Preset: Spectral Orb (existing dedicated spec) with independently editable foreground/backdrop phase and material grain. Tests: same seed same output, changing phase alters output without scaling, independent axes, 4s loop, transfer to Video and direct keyframing of generator property.

### 9.6 Advanced glitch / corruption / transitions

Apply architecture to existing AdvancedGlitch group rather than new damage engine. Every stage owns region selection, distribution, displacement, transform, channel, time, signal injection, bit/compression parameters, probability and intensity. Separate corruption coverage from displacement distance, event timing from event shape, noise seed from time evolution, source visibility from synthetic emission. Stage order matters; enable/disable individual operators. Use shared event and driver infrastructure; deterministic event IDs derived from project seed, event index and time domain; timeline events should not depend on wall clock. Permit region masks, motion/edge/luma fields, multiple routes and per-stage history. Reuse DCT/FFT/bit planes, optical flow, rescan and Glare. True codec manipulation is separate optional offline process; don't label procedural block damage as actual bitstream corruption. For transitions define two source inputs, endpoints and independent per-channel/region mix; handle clip boundaries and missing history. Preset: Cybernetic Interference with separately editable injected HDR bands, dropout and fine static; and Signal Termination with collapse/blackout/residual. Tests: zero intensity identity, deterministic event/split behavior, random access equals sequential, exact source at transition endpoints, no accidental flashing warnings omitted (analysis is not a guarantee of safety).

### 9.7 Transform / masks / regional processing / compositing

Separate coordinate transform from resampling kernel, boundary, anchor, order, crop, output bounds and blend. User-defined transform order where valid; vector field displacement with units and source address mode. Rotation should not trigger alternate effects. Masks independent from guide and modulation mask; combine union/intersection/subtract/invert, feather, dilation/erosion, alpha, luma and shape/SDF masks. Preserve mask coordinates through transforms and source crop; define pre/post-FX attachment. Regional effect variants use explicit branches, output compositing and optional boundary handling. Brush edits non-destructive; export mask or field for reuse. Blend modes define working color space and alpha; additive emission distinct from normal alpha. Preset: split-region engraving vs stochastic dither with a painted or generated mask, independently animated edge feather. Tests: transform-only identity, mask order, transparent edges, same mask at proxy/export, save and reopen, vector field coordinate correctness.

### 9.8 Temporal / motion / audio / live performance

Separate animation clock from source frame mapping, playback speed, loop, event timing and frame history. Reuse existing composition, sequence, clip-local, source and loop-local time domains. Drivers can attach to any declared eligible property. Shared LFOs have independent phase/rate/wave, reusable output; animation curves, link chains, audio analysis and expressions use same property references. Distinguish signed wave from normalized control. Audio envelopes define sample/window time, attack/release, band, latency, normalization and smoothing; do not derive from playback wall clock. Stateful effects specify history start, reset on cut or continuation, maximum frames, checkpoint policy, preview/export isolation, reverse/seek reconstruction, pre-roll and cancellation. History capacity structural, sampling offset spatial where supported. Expose delayed sources with clear read/write timing; loop certification for stateful effects requires convergence/history, not just endpoint hashes. Live triggers explicitly recorded into timeline events or mark project non-reproducible until baked. Preset: audio-reactive lattice with shared LFO phase, independently routed RMS and bass, editable masks and signal outputs. Tests: direct seek, reverse and split, preview/export equivalence; playback at native and proxy quality; sample-aligned driver values; no unintended transport wrapping.

### 9.9 Text, vector, drawing and export

Use the same property system for geometry, glyphs, strokes, fills, outline widths, text/glyph transforms, spacing, reveal, path sampling and modifiers. Distinguish true geometry from raster-derived trace and keep source primitive identity through compatible effects. Provide explicit rasterization boundary when applying pixel-only effects. Geometry modifiers may expose frame-rate parameters and field-based per-vertex sampling; topology changes need stable IDs or clear invalidation. Export actual primitives where supported, vector conversion separately; raster-only optical stages may require companion bitmap or explicit flattening. Export dialog should report precision, working color, output transform, alpha policy, rasterization and backend. High-bit-depth output must preserve actual source/intermediate precision, not just upscale 8-bit values. Do not assume arbitrary output is lossless; label codecs appropriately. Include user-selectable destination and overwrite handling. Preset: animated typographic lattice with a native SVG-compatible geometry branch and optional raster Glare. Tests: import/export geometry fidelity, 16-bit gradient levels, HDR values, alpha, project roundtrip and user-selected path.

## 10. UI: more creative control without more clutter

Use existing contextual inspector, layer list, Preset Lab and Video Curves. Do not alter workspace layout or create mandatory panels. Provide three depth levels with stable view state per effect instance:

- **Basic:** 4–8 high-value controls, preset selector, clear reset, master intensity/mix, quick guide/source choice, grouped tabs only when useful.
- **Advanced:** explicit parameter groups, nested stage/carrier lists, full units/ranges, mode-aware visibility, contextual route controls, per-stage bypass/solo, property search. Reveal advanced settings on demand; preserve collapse state. If a hidden parameter still affects render, mark group as modified. Avoid silently changing hidden settings on mode switch; preserve values per compatible mode and offer reset.
- **Expert:** route editor, response curves, signal previews, optional graph, custom matrices/waveforms, diagnostics, resource cost and export group. Open within current workspace as contextual popover/dock, not a separate mandatory workflow.

Property row: label + numeric field or typed editor + keyframe indicator + compact modulation/link affordance. Click modulation button opens contextual editor anchored to property, displays base/evaluated and route list, source search, curve, ranges, blend, mask, strength and solo. Badge count indicates active routes, broken links visibly warn. Unsupported field modulation disabled with meaningful reason (e.g. allocation size). Advanced menu: reset, copy/paste value/route, copy link, expose as macro, show in Curves, inspect source field, bypass route. Use keyboard navigation, numeric entry, scroll and accessible focus. At 100/150/200% UI scaling, no clipped buttons, obscured popups or unreachable scroll content. Do not hide original image effect controls in Video; selecting linked source shows same inspector and same IDs; direct edits update intended shared or local object with clear scope.

Response curve editor: input/output axes with units, editable knots and handles, interpolation/extrapolation, live histogram/source preview, reset/invert, copy/paste and preset curves. Stable knot IDs. Prevent malformed duplicate x or define step semantics. Add test for edit, reorder, undo and keyframing of curve parameters if supported. Threshold/gradient editors share controls where feasible but do not conflate color ramps and scalar curves. Matrix/custom tile editors use editable grid, import/export, preview and validation. Carrier/processing list supports drag reorder, enable, duplicate, rename, add, delete and solo; route references survive reordering. Deleting a target with routes requires confirmation and shows unresolved references rather than silently losing work. Performance status visible: selected backend, proxy quality, fallback reason, processing cost, history warmup and pending render state. Cancel long operations and avoid synchronous blocking while sliders drag.

Example first-use workflow: import image -> add Modulation Studio -> choose Emissive Lattice -> adjust master emission and pattern size -> open carrier B, change angle -> attach luma response to C density -> preview coverage -> save -> transfer editable artwork to Video -> animate original A phase with existing driver -> play -> export. User never opens graph unless choosing to. The same workflow should be possible through project serialization and CLI.

## 11. GPU and resource implementation

Use existing renderer/backend abstractions; verify actual current HDR and GPU routes before integrating. Resource descriptors carry dimensions, format, color space, alpha convention, scalar/vector/phase type, coordinates and time. Use R16F/R32F for scalar where supported and precision adequate; RG16F/RG32F for vectors; RGBA16F/32F for HDR color; explicit integer buffers for IDs/seeds. Do not assume all formats support required wgpu storage bindings, filtering or adapter features; negotiate format/capabilities and select validated fallback. Keep unwrapped phase in sufficiently precise format (f32 may require local phase origins for large coordinates; CPU f64 reference). Avoid CPU readback for ordinary GPU-resident chains. Use render DAG with resource lifetimes, pooled textures, reusable cached LUTs and shared guide/phase fields. Dispatch fused pointwise passes where semantics preserved; multi-pass FM prefix scan, convolution, reductions and temporal algorithms require explicit passes. Use stable integer hashes on CPU/WGSL; no sine-hash expectation of exact parity. Compute in linear light, avoid implicit clipping, preserve alpha and signed fields. GPU output format and tolerance documented. Distinguish supported hardware from software adapters; do not assert acceleration without actual backend evidence.

Memory estimate for 1080x1440: 1.5552M pixels; R32F ~5.93 MiB, RGBA16F ~11.87 MiB; 8 full-resolution scalar fields ~47.46 MiB; 16 full-resolution RGBA16F history frames ~189.84 MiB, before other resources. 4K RGBA16F one frame ~63.3 MiB. Budget per adapter/preferences; stage scratch buffers only while live; use proxy or lower precision if validated, not silent changes to final export. Cache key includes resource revision, property values/time, resolution, coordinate policy, renderer version and backend quality. Invalidate downstream only; structural graph changes rebuild topology; parameter edits re-evaluate uniforms/affected resources; history changes invalidate dependent checkpoints from first affected frame. Diagnostics lazy and isolated; asynchronous readback for probes, UI never waits for full image unnecessarily. Preview scheduling may coalesce slider changes; final rendering must evaluate exact requested settings. No stale preview presented as final output.

Benchmark actual representative 720p/1080p/4K static, animation and video workloads on real supported adapters; log adapter, driver, CPU, resolution, frame budget, median/p95 frame cost, decode/transfer/render times, VRAM, cache hits, CPU fallback and dropped frames. Set concrete budgets after baseline; aim at interactive 30 fps for reference preset at defined proxy on target hardware, not unsupported blanket claims. If hardware unavailable, mark blocked and require CI/local evidence before release. CPU fallback must remain deterministic and produce equivalent output within declared tolerances; no silent lower-feature fallback. Test device loss, allocation failure, cancellation and pathological settings; preserve project and user state.

## 12. Compatibility, migration and serialization

Version each effect/group and property schema independently; do not globally bump all old effects into new math. Existing project opens with exact legacy rendering, original IDs, parameter maps, curves and presets. Legacy ModulationWave retains angle-as-mode mapping; new version uses actual orientation, explicit mode, frequency, amplitude, threshold and warp. Convert on user command (`Upgrade to programmable version`), with before/after preview and undo. Where exact mathematical equivalent cannot be represented, retain a Legacy node/stage or document approximate conversion; never silently alter output. Spectral DualCarrier migration shares same orientation/guide, sets coarse attenuation amount .75, preserves jitter coefficient, old color mapping and time behavior; only unlock independent properties once upgraded. No need to claim new engine bit-exact legacy unless demonstrated; keep old renderer for old versions. Preserve unknown fields and unsupported module data when feasible, warn and offer read-only recovery; never silently discard animated routes.

Example proposed serialization fragment (not current project format):

```json
{
  "kind": "ModulationStudio",
  "renderer_version": 1,
  "id": "fx_74",
  "carriers": [
    {"id":"c_a","geometry":"dotted_lines","period_px":100,"angle_deg":90,"phase_turns":0},
    {"id":"c_b","geometry":"lines","period_px":12,"angle_deg":45,"phase_turns":0}
  ],
  "routes": [
    {"id":"r1","target":{"owner":"fx_74","subobject":["c_b"],"key":"phase_turns"},"source":{"owner":"fx_74","subobject":["c_a"],"port":"waveform"},"combine":"add","strength":0.6,"enabled":true},
    {"id":"r2","target":{"owner":"fx_74","subobject":["c_b"],"key":"phase_turns"},"source":{"port":"input_luma"},"combine":"add","in_range":[0,1],"out_range":[0,0.5],"strength":1,"enabled":true}
  ]
}
```

Actual serde types should integrate existing effect group/field binding and animation schema. Preserve ordered routes; serialization format includes module versions, IDs, time domain, defaults, asset references, settings and required capabilities, not GPU handles. Validate schema, units, finite values, references, cycle constraints, memory limits and migration at load; provide contextual errors and recovery. Undo/redo and save/reload reproduce state. Presets store complete editable groups and optional animation clips, stable source slots and versioned defaults. Applying preset offers replace or insert, and source remapping; do not overwrite project unexpectedly. Maintain old CLI names and migration fixtures; expose schema and capability metadata via existing FFI/CLI for testing and documentation.

## 13. Implementation sequence and release gates

Do this incrementally; do not refactor every effect at once. Each PR is a compilable, tested vertical change with rollback/legacy path. A named module being present is not sufficient. Stop and repair if previous stage breaks editing or determinism.

| Batch | Scope | Exit evidence |
|---|---|---|
| A — inventory | Actual registry/renderer/GUI inventory, coupling register, legacy golden fixtures and baseline profiling | Reviewed all current effect/algorithm/generator entries, actual commit and test coverage, no unclassified hidden artistic coupling in pilot family |
| B — property contract | Extend ParamSpec, stable references, canonical base values, capabilities, typed evaluation and edit semantics | Schema/consumer tests, old project opens, keyframes and route edits work in GUI, ID/reorder/save regression tests |
| C — multi-route signal system | Ordered routes, source ports, response curves, coordinate domains, warnings, graph validation, diagnostics | At least two independent spatial routes plus existing time driver on one actual property; GPU and CPU route fixture; broken link and cycles tested |
| D — first modulation slice | Decouple ModulationWave/FM controls, generalized independent carriers, tonal mixer, sampling/coverage, emission | Emissive Lattice preset and two variants, GUI Image-to-Video animation and 120-frame export; legacy golden fixtures unchanged |
| E — broader sampling/quantization | Shared coordinate policy, custom thresholds and response editor, dither/halftone/stipple/engraving migration | Four family presets; isolated parameter tests; no misleading field-capability controls |
| F — optics/color/DSP | Shared programmable stages for Glare, color, FFT/DCT/kernels/morphology, precision paths | HDR impulse and high-precision tests, mode-aware controls, arbitrary frequency/curve/kernel editing |
| G — analog/generators | CRT, VHS, virtual rescan, generator-specific schemas, electronic materials | Spectral Orb and CRT presets using shared routes, full animation/export tests |
| H — glitch/temporal | Advanced glitch nested properties, event control, temporal/feedback ports, two-source transitions | Cybernetic Interference + termination, direct seek/playback/export consistency, source-time/split tests |
| I — compositing/vector/audio | Regional branches, masks, geometry, text and audio drivers, optional graph group authoring | End-to-end mask and vector workflows, audio sample-aligned controls, groups/presets reusability |
| J — release | All family inventory closed or explicitly unsupported with rationale, performance and UX QA, docs, packaged builds | Native Linux/Windows launches, actual hardware GPU test, repeatable evidence, no P0/P1 creative workflow regressions |

The first meaningful release can contain A–D as a bounded feature milestone; do not claim the application-wide philosophy complete until E–J. Parallelize families only after shared contract stabilizes. Avoid broad incompatible schema changes during ongoing feature work. Do not invent a delivery time estimate without team capacity and benchmarks.

## 14. Engineering backlog (assignable tickets)

| ID | Deliverable | Dependency | Acceptance |
|---|---|---|---|
| CC-01 | Generated parameter/effect inventory | none | Actual runtime catalog matches inventory; consumer mapping reviewed |
| CC-02 | Coupling register and legacy render fixtures | 01 | All pilot hidden branches documented; old saved project outputs recorded |
| CC-03 | Extend registry types and capability metadata | 01 | Rust schema exported; Lua consumes without duplicated definitions |
| CC-04 | Stable nested property IDs and aliases | 03 | Reorder/rename/duplicate/delete and migration tests |
| CC-05 | Canonical value evaluation and edit transaction | 03,04 | Base/evaluated semantics and correct keyframe GUI authoring |
| CC-06 | Ordered route stack | 05 | Multi-source numeric fixture including zero strength and order sensitivity |
| CC-07 | Shared response curves and editor | 06 | CPU/LUT parity, knot edit/undo/reload |
| CC-08 | Named typed ports and field coordinates | 06 | Correct scalar/vector/color semantics, transformed field fixture |
| CC-09 | Unified dependencies and delayed edges | 08 | Reject invalid ports/cycles, valid delayed loop, diagnostics |
| CC-10 | Contextual modulation UI | 06–09 | Multi-route workflow without mandatory graph |
| CC-11 | Independent scale/sampling policy | 08 | Proxy/final geometry, clean and experimental controlled aliasing |
| CC-12 | ModulationWave/FM explicit settings | 02,03,05 | Mode/angle/frequency/warp independent; legacy unchanged |
| CC-13 | Independent carrier data/rendering | 08,11,12 | Carrier A and B independent controls and output previews |
| CC-14 | Carrier interactions and tonal mixer | 13 | Add/multiply/PM, normalized band weights, solid coverage |
| CC-15 | Stochastic quantization and lattice geometry | 13,14 | Dots/diamond/grain/solid distinguishable; deterministic seed |
| CC-16 | Emission/Glare integration | 13–15 | HDR preservation and independent optical spread |
| CC-17 | Emissive Lattice preset + loop | 16 | 4s export, editable Image/Video, visual evidence |
| CC-18 | Dither/halftone/engraving migration | 11,14 | Custom pattern and causal diffusion semantics; geometry export |
| CC-19 | Color/DSP migration | 07,08 | True curve, coefficient, mask and matrix editing |
| CC-20 | Glare/optics migration | 08,11 | Independent extraction/radii/tint, HDR regression |
| CC-21 | Generator schemas + electronic material | 13,14 | Native generator keyframes, Spectral Orb demo |
| CC-22 | CRT/VHS/raster decomposition | 11,20 | Independent physical grids, time and optical processing |
| CC-23 | Glitch module parameter migration | 09,10 | Editable event, coverage, displacement, HDR injection |
| CC-24 | History and temporal source contract | 09 | Deterministic seek/split/export, independent states |
| CC-25 | Masks, regional effects, transform and compositing | 08,11 | Correct coordinate/alpha/mask and branch order |
| CC-26 | Text/geometry and mastering | 18,25 | Original geometry export, actual high precision |
| CC-27 | Shared audio/control sources | 05,08,24 | Deterministic sample-aligned routes and bake |
| CC-28 | Editable group/preset macros and packaging | 04,09,10 | Promote property, nested routes retained, import validation |
| CC-29 | GPU scheduling and performance | 08,09; parallel throughout | Real hardware evidence, no hidden fallback, memory budget |
| CC-30 | Migration and release QA | all relevant | Full report, fixtures, source commit, packaged build and documentation |

## 15. Test matrix: acceptance is functional, not checkbox-driven

Use Rust unit/property tests, backend numerical fixtures, actual GUI workflows and exported output evidence. Test both CPU and real hardware GPU where claimed. Compare image pixels in appropriate linear/encoded domain and document tolerances by effect. Identity paths should be exact where specified, not merely visually similar. Numerical fixtures: constant black/white, impulse, grayscale ramp, high-bit-depth ramp, checkerboard, sinusoid, alpha silhouette, RGB patches, 1x1/odd sizes, arbitrary rotated grids, known motion translation and periodic clip. Use signed/HDR fields including negative and >1 values. Tests should be reproducible with fixed inputs, seed and time, and report backend/version.

### Shared properties and routing

- CC-T01 catalog IDs unique within owner/version; every editable property has renderer consumer or explicit structural/macro role.
- CC-T02 default range/units consistent across schema, Rust, FFI, Lua and CLI.
- CC-T03 each meaningful control tested in active mode with nondegenerate fixture; known inactive controls hidden or explained.
- CC-T04 rotation changes geometry continuously; does not change mode; independent warp slider changes warp only.
- CC-T05 source sampling vs pattern period vs output size independently controlled.
- CC-T06 parameter base edit, current-key edit, between-key auto-key and explicit base edit all predictable.
- CC-T07 existing temporal driver remains active when field route added; final values match numerical oracle.
- CC-T08 two add routes, add then multiply, reorder sensitivity, bypass and zero strength exactly verified.
- CC-T09 min/max/replace/multiply and negative signed routes follow documented operation math.
- CC-T10 inverted/equal/reversed input ranges; nonfinite values rejected or sanitized by declared policy.
- CC-T11 curve interpolation, wrap, extrapolation, knot edits and CPU/GPU lookup tolerance.
- CC-T12 source field coordinate transform and address modes with known checkerboard.
- CC-T13 field reduction to uniform uses explicit chosen reduction, not accidental single sample.
- CC-T14 broken source warns and preserves prior unmodulated property; restoration works.
- CC-T15 unknown port/type/cardinality/duplicate ID rejected; no instantaneous cycle accepted.
- CC-T16 delayed cycle legal with declared reset/history policy.
- CC-T17 carrier/route reorder and rename preserve all animation links; duplication remaps internal IDs.
- CC-T18 undo/redo restore topology, route stack, history invalidation and rendered pixels.
- CC-T19 save/reload/CLI roundtrip preserves every property, macro, route and output.
- CC-T20 unsupported spatial structural property not advertised as modulatable; explicit variant blend works if implemented.

### Modulation and visual proof

- CC-T21 two independent carriers rotate/phase/scale separately; isolate each output and compare invariance of unaffected carrier.
- CC-T22 period change does not alter physical line width except defined overlap/aliasing.
- CC-T23 true FM matches prefix integral of constant and ramp frequency; PM independently correct.
- CC-T24 dotted lines have independent tangent pitch; diamond lattice has measurable two orientations.
- CC-T25 normalized tone weights sum to 1 within tolerance across entire ramp including overlaps; additive mode intentionally can exceed 1.
- CC-T26 band endpoints/feather/solid crossover behave as documented; independent alpha override works.
- CC-T27 same seed/frame reproduces stochastic coverage; expected density within defined tolerance over large fixture.
- CC-T28 custom threshold rotation/offset/stretch/phase operate independently; clean vs experimental sampling visibly distinct with predictable export.
- CC-T29 separate source color/guide/edge/noise routes produce independent effects; no forced shared luma.
- CC-T30 >1 emission survives downstream Glare; zero glow preserves source and alpha, near/wide controls independent.
- CC-T31 Emissive Lattice reference test at 100% zoom: coarse dots, diamond lattice, dense grain and solid yellow-green fill all present; no baked screenshot.
- CC-T32 arbitrary input test (photo, grayscale ramp, transparent glyph, moving clip) yields guide-dependent structure.
- CC-T33 preset macro maps visible/editable; changing one macro does not silently rewrite other controls.
- CC-T34 120-frame loop with stateless fixed input closes at virtual endpoint; no duplicate exported end frame.
- CC-T35 actual GUI user imports, applies preset, edits carrier, attaches routes, previews field, saves, reopens and transfers to Video.
- CC-T36 Video exposes original properties, keys new values directly, plays actual clip/composition, exports full duration; frame hashes compare preview-equivalent output with declared conversion.

### Application-wide and release

- CC-T37 legacy projects/presets preserve golden output; explicit upgrade preview and undo, no silent migration.
- CC-T38 dither matrices, diffusion causality, palette and geometry separation; neutral/reference outputs tested.
- CC-T39 FFT/DCT/wavelet identity and custom kernel numerical fixtures; invalid dimensions safely rejected.
- CC-T40 optical impulse/alpha/highlight and HDR/16-bit actual precision tests.
- CC-T41 independent CRT/display/camera grids, scan phase, sync, chroma and blur controls.
- CC-T42 generator native keyframe parameters, stable seeds and periodic motion.
- CC-T43 glitch module/event independence, exact zero intensity, transition endpoints and deterministic seeds.
- CC-T44 history direct seek/sequential/reverse and split/source-time consistency with isolated preview/export state.
- CC-T45 masks/transform coordinate order and premultiplied alpha edge correctness.
- CC-T46 geometry vs raster export correctly labeled; actual high precision and export path choice.
- CC-T47 audio envelope sample alignment, shared driver routes and recorded/baked live input.
- CC-T48 all active parameter UI controls reachable at multiple UI scales, popovers do not hide key controls, no unnecessary new workspace.
- CC-T49 actual packaged app launches on supported glibc baseline and Windows; no diagnostic library modifications required.
- CC-T50 real hardware GPU parity, backend status, performance/memory logs, device-loss handling and no invisible fallback.
- CC-T51 full-duration flash analysis available for intense imagery, warnings do not imply certified safety.
- CC-T52 final inventory marks incomplete/unverified items honestly; no release certification based only on registered effects, draft renders or unit tests.

### Visual and numerical QA deliverables

For each family retain input assets/fixture generator, complete project, exported frames/video, settings dump, screenshots of actual inspector and timeline, source commit, test script and quantitative result. For reference presets include labeled contact sheets at consistent scale and enlarged crops; compare structural features rather than claiming original artist's exact settings. Manual user flow must include undo, save/reload, animation authoring, playback and export. Use real clip with audio for video test; separately report audible monitoring vs audio export. Profile end-to-end playback and frame presentation, not merely playhead increment. If GPU blocked, mark test blocked and run locally/CI before claim. Record runtime blockers, test quality, and outstanding issues explicitly.

## 16. Documentation, preset authoring and contributor gate

Update `AGENTS.md` by merging these principles into existing instructions, not replacing repository-specific build commands. Add this plan to `docs/undithered/specifications/` or existing documentation structure; link from roadmap. Add `docs/undithered/creative-control/` inventory, capability matrix, migration map, and test evidence. Generate parameter reference from same Rust registry; document each control's unit, actual behavior, capabilities and meaningful modes, with examples of interaction and intentional aliasing. Add a short tutorial for each depth level (basic/advanced/expert) and preset reconstruction tutorial. Preset author guide: define source slots, stable IDs, explicit stage order, macro mappings, preview thumbnail, required renderer version, time/loop contract, and known limitations. Presets must demonstrate distinct creative behavior rather than repeat same output with different colors. Document how to expose a new property: schema + consumer + validation + UI + animation/field capability + migration + fixture. Review checklist: independent artistic semantics, no hidden state, documented constraints, source/units, meaningful defaults, no silent bypass, actual controls and save/restore, backend support and evidence. Make CI fail on duplicate parameter IDs, schema/consumer contract errors and failing numerical/regression tests; manual creative review remains necessary for visual quality.

## 17. Prompt for Codex — begin with inventory, not a rewrite

Read AGENTS.md, the existing project context and this specification. Inspect the exact current checkout, including registry, effect layer configuration, generator schemas, animation evaluator, signal resources/field routing, render scheduling, HDR/GPU paths, graph execution, glitch group, inspectors, project serialization and tests. Confirm what is already implemented, what is actually reachable, and which historical findings are fixed. Do not assume README counts or earlier audit results represent current truth.

First produce the parameter inventory and coupling register, list existing APIs to reuse and exact migration strategy, pin a baseline commit, and implement regression fixtures for the pilot family. Then deliver B and C as small compatible changes before D. Reuse existing schema/animation/signal/graph/HDR systems; extend them, don't implement parallel frameworks. Prioritize native Rust and WGSL, with schema-driven Lua. Preserve legacy rendering and Image/Video editing semantics. Do not redesign the UI. Do not implement an effect by adding placeholder controls or silently ignoring unsupported properties. Provide exact file changes, test commands, results and remaining blockers after each batch. If hardware GPU or GUI unavailable, say so and mark blocked; do not certify. Only after real Emissive Lattice preset passes actual Image-to-Video workflow and export should pilot milestone be closed. Then apply same architecture family-by-family according to inventory and plan. Never mark the overall project complete simply because carrier system compiles.

## 18. References and boundaries

- [Undithered repository](https://github.com/subsurfmod/Undithered): actual current checkout is authoritative. Public source links in section 0 are evidence for observed architecture, not a full source audit or runtime certification.
- [Dither Boy modulation lines demo](https://studioaaa.com/modulation-lines-demo/) and [Glitched Bitmap guide](https://studioaaa.com/glitched-bitmap-effect-guide/): functional inspiration for independent parameter and sampling control.
- [Dither Boy Shape Shifter](https://studioaaa.com/introducing-shape-shifter-free-in-dither-boy-v6-6-6/): functional reference for editable tonal shapes; do not infer proprietary implementation.
- [Raster Weaver manual](https://meltedelectronics.com/raster-weaver/manual/): functional inspiration for spatial signal routing, independent modules and explicit feedback.
- [Blender Glare manual](https://docs.blender.org/manual/en/latest/compositing/types/filter/glare.html): optical control reference; adapt algorithms natively to Rust/WGSL, honor applicable licenses if using actual code.
- Earlier Undithered specifications: Glare/HDR/Raster Weaver, Mathematical Image & Signal Processing, Advanced Glitch, Procedural Electronic Material Synthesis; reconcile current checkout and reuse existing modules. The current plan is cross-cutting, not replacement of effect-specific math.

**Definition of done:** the user can construct a result that the original author never anticipated by combining independent artistic controls, routing signals and changing internal relationships — without editing code, duplicating hidden effect stacks or abandoning the familiar workspace. Existing simple workflows remain simple; advanced workflows become genuinely programmable. Demonstrate this for the reference preset first, then every major family. No claim that the proposed work has already been implemented or tested is made by this document.
