-- Advanced Glitch & Signal Corruption Inspector (`G-013`, `G-026`, §17.1)
-- Clean monochrome monospace UI matching Undithered's exact aesthetic (`lib/ui.lua`).
-- Stable module IDs (`m.id`), animatable paths (`master_mix`, `macro.<id>`, `mod.<mid>.<pid>`),
-- unknown-module preservation (`GLT-063`), mode-aware compact/advanced module controls,
-- event tracks + baking, failure stages, shared glare, and diagnostics/output view.

local UI   = require("lib.ui")
local json = require("lib.json")

local GlitchInspector = {}

GlitchInspector._catalog = nil
GlitchInspector._catalog_tried = false
GlitchInspector._picker_open = {}      -- [fx_id] = bool
GlitchInspector._mod_expanded = {}     -- [fx_id .. ":" .. mod_id] = bool
GlitchInspector._mod_advanced = {}     -- [fx_id .. ":" .. mod_id] = bool
GlitchInspector._pal_sel = {}          -- [fx_id .. ":" .. mod_id] = swatch_idx
GlitchInspector._trk_expanded = {}     -- [fx_id .. ":" .. trk_id] = bool
GlitchInspector._evt_expanded = {}     -- [fx_id .. ":" .. trk_id .. ":" .. ev_id] = bool
GlitchInspector._stg_expanded = {}     -- [fx_id .. ":" .. stg_id] = bool
GlitchInspector._sections = {}         -- [fx_id .. ":" .. sec] = bool
GlitchInspector._text_inputs = {}      -- [input_id] = { get = fn, set = fn }
GlitchInspector._id_seq = 100

-- ---------------------------------------------------------------------------
-- Authoritative Option Lists (exact Rust serde snake_case values)
-- ---------------------------------------------------------------------------

local CLOCK_OPTS = {
    { value = "source",      label = "Source" },
    { value = "clip_local",  label = "Clip" },
    { value = "composition", label = "Comp" },
    { value = "project",     label = "Project" },
}

local TIMING_OPTS = {
    { value = "manual",   label = "Manual" },
    { value = "events",   label = "Events" },
    { value = "sequence", label = "Sequence" },
}

local OUTPUT_VIEW_OPTS = {
    { value = "combined",    label = "Combined" },
    { value = "damage_mask", label = "Damage Mask" },
    { value = "signal",      label = "Signal" },
    { value = "emission",    label = "Emission" },
    { value = "regions",     label = "Regions" },
    { value = "flow_debug",  label = "Flow" },
    { value = "block_state", label = "Block State" },
}

local TRIGGER_MODE_OPTS = {
    { value = "authored",         label = "Authored" },
    { value = "one_shot",         label = "One-Shot" },
    { value = "periodic",         label = "Periodic" },
    { value = "random",           label = "Random" },
    { value = "cluster",          label = "Cluster" },
    { value = "markers",          label = "Markers" },
    { value = "bpm_beat",         label = "BPM Beat" },
    { value = "audio_transient",  label = "Audio Transient" },
    { value = "threshold_motion", label = "Motion Threshold" },
    { value = "transition",       label = "Transition" },
    { value = "midi_osc",         label = "MIDI / OSC" },
}

local OVERLAP_OPTS = {
    { value = "max",            label = "Max" },
    { value = "add",            label = "Add" },
    { value = "multiply",       label = "Mul" },
    { value = "priority",       label = "Prio" },
    { value = "weighted_blend", label = "Blend" },
}

local EASING_OPTS = {
    { value = "linear",        label = "Linear" },
    { value = "smoothstep",    label = "Smooth" },
    { value = "exp_in",        label = "ExpIn" },
    { value = "exp_out",       label = "ExpOut" },
    { value = "stepped",       label = "Step" },
    { value = "endpoint_zero", label = "EndZero" },
}

local STAGE_CURVE_OPTS = {
    { value = "linear",     label = "Linear" },
    { value = "smoothstep", label = "Smooth" },
    { value = "step",       label = "Step" },
    { value = "exp_in",     label = "ExpIn" },
    { value = "exp_out",    label = "ExpOut" },
}

local RANDOM_MODE_OPTS = {
    { value = "event",    label = "Event" },
    { value = "hold",     label = "Hold" },
    { value = "frame",    label = "Frame" },
    { value = "static",   label = "Static" },
    { value = "periodic", label = "Periodic" },
}

local SAMPLING_OPTS = {
    { value = "nearest", label = "Nearest" },
    { value = "linear",  label = "Linear" },
}

local EDGE_MODE_OPTS = {
    { value = "clamp",       label = "Clamp" },
    { value = "wrap",        label = "Wrap" },
    { value = "mirror",      label = "Mirror" },
    { value = "transparent", label = "Transp" },
}

local SPACE_OPTS = {
    { value = "layer",       label = "Layer" },
    { value = "source",      label = "Source" },
    { value = "composition", label = "Comp" },
}

local SIZE_UNITS_OPTS = {
    { value = "reference_px", label = "Ref 1080p" },
    { value = "absolute_px",  label = "Native px" },
}

local REGION_LAYOUT_OPTS = {
    { value = "horizontal",        label = "Horizontal Bands" },
    { value = "vertical",          label = "Vertical Strips" },
    { value = "rect_grid",         label = "Rect Grid" },
    { value = "cross_grid",        label = "Cross Grid" },
    { value = "hierarchical",      label = "Hierarchical Quadtree" },
    { value = "adaptive_quadtree", label = "Adaptive Quadtree" },
    { value = "diagonal",          label = "Diagonal" },
    { value = "radial",            label = "Radial" },
    { value = "voronoi",           label = "Voronoi" },
    { value = "luma_edge",         label = "Luma Edge" },
    { value = "external_id",       label = "External / Painted Mask" },
}

local FIELD_TARGET_OPTS = {
    { value = "mask",           label = "Mask" },
    { value = "coverage",       label = "Coverage" },
    { value = "displacement_x", label = "Displace X" },
    { value = "displacement_y", label = "Displace Y" },
    { value = "temporal_delay", label = "Temporal Delay" },
    { value = "emission_mask",  label = "Emission Mask" },
}

local FIELD_CHAN_OPTS = {
    { value = "luma",        label = "Luma [0..1]" },
    { value = "signed_luma", label = "Signed [-1..1]" },
    { value = "red",         label = "Red" },
    { value = "green",       label = "Green" },
    { value = "blue",        label = "Blue" },
    { value = "alpha",       label = "Alpha" },
}

local FIELD_COMBINE_OPTS = {
    { value = "multiply", label = "Multiply" },
    { value = "add",      label = "Add" },
    { value = "replace",  label = "Replace" },
    { value = "min",      label = "Min" },
    { value = "max",      label = "Max" },
}

local TRANSITION_TYPE_OPTS = {
    { value = "digital_breakdown",       label = "Digital Breakdown" },
    { value = "packet_loss",             label = "Packet Loss" },
    { value = "channel_swap",            label = "Channel Swap" },
    { value = "datamosh_cut",            label = "Datamosh Cut" },
    { value = "signal_reboot",           label = "Signal Reboot" },
    { value = "raster_collapse",         label = "Raster Collapse" },
    { value = "pixel_streaming",         label = "Pixel Streaming" },
    { value = "frequency_dissolve",      label = "Frequency Dissolve" },
    { value = "bit_plane_transition",    label = "Bit-Plane Transition" },
    { value = "fragment_reconstruction", label = "Fragment Reconstruction" },
    { value = "interface_hack",          label = "Interface Hack" },
}

-- Fallback catalog covering all 28 built-in glitch presets (§18.1-§18.5)
local FALLBACK_PRESETS = {
    { id = "cybernetic_interference",  name = "Cybernetic Interference",  category = "Flagship",  preview_frames = { -1, 2, 10 } },
    { id = "neural_overload",          name = "Neural Overload",          category = "Flagship",  flash_warning = true, preview_frames = { -1, 5, 14 } },
    { id = "optical_implant_failure",  name = "Optical Implant Failure",  category = "Flagship",  preview_frames = { -1, 5, 9 } },
    { id = "digital_title_assembly",   name = "Digital Title Assembly",   category = "Flagship",  preview_frames = { 0, 55, 110 } },
    { id = "cybernetic_breakdown",     name = "Cybernetic Breakdown",     category = "Signal" },
    { id = "neural_link_failure",      name = "Neural Link Failure",      category = "Signal" },
    { id = "corrupted_broadcast",      name = "Corrupted Broadcast",      category = "Broadcast" },
    { id = "digital_avalanche",        name = "Digital Avalanche",        category = "Spatial" },
    { id = "holographic_interference", name = "Holographic Interference", category = "Signal" },
    { id = "codec_meltdown",           name = "Codec Meltdown",           category = "Codec" },
    { id = "data_stream",              name = "Data Stream",              category = "Spatial" },
    { id = "analog_overdrive",         name = "Analog Overdrive",         category = "Analog" },
    { id = "terminal_corruption",      name = "Terminal Corruption",      category = "HUD" },
    { id = "satellite_dropout",        name = "Satellite Dropout",        category = "Broadcast" },
    { id = "broken_lcd",               name = "Broken LCD",               category = "Display" },
    { id = "vhs_tracking_failure",     name = "VHS Tracking Failure",     category = "Analog" },
    { id = "spectral_tearing",         name = "Spectral Tearing",         category = "Spectral" },
    { id = "chromatic_stutter",        name = "Chromatic Stutter",        category = "Channel" },
    { id = "bitcrusher",               name = "Bitcrusher",               category = "Bit" },
    { id = "fragmented_memory",        name = "Fragmented Memory",        category = "Temporal" },
    { id = "frozen_packets",           name = "Frozen Packets",           category = "Temporal" },
    { id = "data_rot",                 name = "Data Rot",                 category = "Codec" },
    { id = "recursive_corruption",     name = "Recursive Corruption",     category = "Temporal" },
    { id = "frequency_collapse",       name = "Frequency Collapse",       category = "Spectral" },
    { id = "digital_ghost",            name = "Digital Ghost",            category = "Temporal" },
    { id = "residual_memory",          name = "Residual Memory",          category = "Signal" },
    { id = "corrupted_hud",            name = "Corrupted HUD",            category = "HUD" },
    { id = "signal_reboot_transition", name = "Signal Reboot Transition", category = "Transition", is_transition = true },
}

-- All 26 core module kinds + Codec Lab (27 total) grouped cleanly for the inline `+ Add` picker
local MODULE_PICKER_GROUPS = {
    {
        title = "Spatial & Distortion",
        items = {
            { kind = "fragment",        label = "Directional Fragmentation" },
            { kind = "block_damage",    label = "Macroblock Damage" },
            { kind = "pixel_stream",    label = "Pixel Stretch & Stream" },
            { kind = "pixel_sort",      label = "Pixel Sorting / Smear" },
            { kind = "raster_damage",   label = "Raster & Sync Failure" },
            { kind = "display_failure", label = "Virtual Display Failure" },
        },
    },
    {
        title = "Signal & Energy",
        items = {
            { kind = "signal_inject",   label = "Synthetic Signal Injection" },
            { kind = "channel_desync",  label = "Channel Desynchronization" },
            { kind = "static",          label = "Correlated Electronic Static" },
            { kind = "overload",        label = "Signal Saturation & Overload" },
            { kind = "source_gate",     label = "Source Visibility / Blackout" },
            { kind = "disintegrate",    label = "Signal Disintegration" },
            { kind = "residual",        label = "Residual Signal Bursts" },
        },
    },
    {
        title = "Temporal & Codec",
        items = {
            { kind = "time_fragments",   label = "Temporal Fragmentation" },
            { kind = "packet_loss",      label = "Packet-loss Propagation" },
            { kind = "motion_damage",    label = "Motion-vector Datamosh" },
            { kind = "compression",      label = "DCT / Predictive Damage" },
            { kind = "bit_damage",       label = "Bit-plane Corruption" },
            { kind = "spectral_damage",  label = "Frequency Corruption" },
            { kind = "codec_experiment", label = "Codec Lab (Offline)" },
        },
    },
    {
        title = "HUD, Reveal & Timing",
        items = {
            { kind = "glyph_damage",     label = "HUD & Glyph Corruption" },
            { kind = "diagnostics",      label = "Diagnostic Graphics" },
            { kind = "fragment_reveal",  label = "Fragment Reveal" },
            { kind = "transition",       label = "Two-source Transition" },
            { kind = "event_driver",     label = "Glitch Events" },
            { kind = "failure_sequence", label = "Failure & Recovery" },
            { kind = "legacy_slice",     label = "Legacy Slice" },
        },
    },
}

local MODULE_LABELS = {}
for _, grp in ipairs(MODULE_PICKER_GROUPS) do
    for _, it in ipairs(grp.items) do
        MODULE_LABELS[it.kind] = it.label
    end
end
MODULE_LABELS["unknown"] = "Unknown Module (Placeholder)"

local STATEFUL_KINDS = {
    time_fragments = true,
    packet_loss = true,
    motion_damage = true,
}

local PALETTE_KINDS = {
    signal_inject = true,
    static = true,
    disintegrate = true,
    residual = true,
    diagnostics = true,
    fragment_reveal = true,
    transition = true,
}

local QUICK_PALETTE_RECIPES = {
    { label = "Cyan HUD",  colors = { "#1734A0", "#24DDEB", "#D6FFFF" } },
    { label = "Overload",  colors = { "#1A54D5", "#5AF3F4", "#F1FFFF" } },
    { label = "Implant",   colors = { "#2738CD", "#6145FF", "#E336EB" } },
    { label = "Alert Red", colors = { "#D9381E", "#FF8A2B", "#24DDEB" } },
}

-- ---------------------------------------------------------------------------
-- Authoritative Module Defaults (matches `populate_module_defaults` in settings.rs)
-- ---------------------------------------------------------------------------

local function populate_module_defaults(kind)
    local p = json.object({
        amount = 1.0,
        severity = 0.35,
        coverage = 0.25,
        hold_frames = 2.0,
        feather = 0.0,
    })
    local s = json.object({
        random_mode = "event",
        space = "layer",
        size_units = "reference_px",
        sampling = "nearest",
        edge_mode = "clamp",
        blend = "replace",
    })
    local pal = json.array({})

    if kind == "legacy_slice" then
        p.intensity = 0.45; p.slices = 18.0; p.rgb_split = 6.0; p.lock_seed = 0.0
        s.direction = "horizontal"; s.slice_op = "shift"; s.seed = "77"
    elseif kind == "fragment" then
        s.layout = "horizontal"; s.fill_mode = "source"; s.transform_mode = "sample_displacement"
        p.count = 20.0; p.min_thickness = 3.0; p.max_thickness = 22.0; p.block_w = 32.0; p.block_h = 16.0
        p.angle_deg = 0.0; p.center_x = 0.5; p.center_y = 0.5; p.coverage = 0.20; p.clustering = 0.35
        p.dx = 24.0; p.dy = 2.0; p.variation = 0.70; p.rotation_deg = 0.0; p.scale_x = 1.0; p.scale_y = 1.0
        p.shear_x = 0.0; p.shear_y = 0.0; p.flip_prob = 0.0; p.dup_prob = 0.0; p.exact_area_budget = 0.0
        p.op_invert_w = 0.0; p.op_tint_w = 0.0; p.op_swap_w = 0.0; p.op_pixelate_w = 0.0; p.op_erase_w = 0.0
    elseif kind == "block_damage" then
        p.block_w = 32.0; p.block_h = 16.0; p.subblock_size = 0.0; p.coverage = 0.18; p.severity = 0.50
        p.clustering = 0.55; p.shift_px = 32.0; p.w_displace = 0.35; p.w_duplicate = 0.25
        p.w_dropout = 0.20; p.w_chroma = 0.20; p.w_freeze = 0.0; p.w_invert = 0.0
        p.w_quantize = 0.0; p.w_noise = 0.0; p.w_scale = 0.0; p.w_dct = 0.0; p.w_conceal = 0.0
        p.quant_levels = 6.0
        s.dropout_fill = "black"; s.conceal_mode = "nearest_neighbor"; s.layout = "rect_grid"
    elseif kind == "signal_inject" then
        s.signal_source = "procedural"; s.orientation = "horizontal"; s.distribution = "clustered"
        s.hole_policy = "reveal_source"; s.waveform = "pulse"; s.alpha_policy = "generate_coverage"
        s.overlap_mode = "over"
        p.band_count = 2.0; p.center_y = 0.36; p.center_jitter = 0.15; p.min_thickness = 12.0
        p.max_thickness = 64.0; p.length_frac = 1.0; p.edge_jitter = 3.0; p.feather = 1.0
        p.coarse_hole_coverage = 0.18; p.hole_w = 40.0; p.hole_h = 8.0; p.fine_dropout = 0.12
        p.fine_cell_size = 3.0; p.detail_scale = 1.0
        p.detached_count = 18.0; p.detached_min_len = 8.0; p.detached_max_len = 60.0
        p.detached_min_thick = 1.0; p.detached_max_thick = 5.0; p.detached_spread = 0.20
        p.vline_count = 0.0; p.vline_width = 1.5; p.vline_length = 0.60
        p.carrier_freq = 90.0; p.carrier_phase = 0.0; p.carrier_contrast = 0.25
        p.static_amount = 0.25; p.white_core = 0.25; p.emission_gain = 2.5
        p.source_attenuation = 0.0; p.drift_px_s = 0.0; p.angle_deg = 0.0
        pal = json.array({ "#1734A0", "#24DDEB", "#D6FFFF" })
    elseif kind == "channel_desync" then
        s.color_domain = "rgb"; s.alpha_policy = "follow_source"
        p.r_dx = -2.0; p.r_dy = 0.0; p.g_dx = 0.0; p.g_dy = 0.0; p.b_dx = 2.0; p.b_dy = 0.0
        p.r_delay = 0.0; p.g_delay = 0.0; p.b_delay = 0.0
        p.r_gain = 1.0; p.g_gain = 1.0; p.b_gain = 1.0
        p.r_bias = 0.0; p.g_bias = 0.0; p.b_bias = 0.0
        p.r_scale = 1.0; p.g_scale = 1.0; p.b_scale = 1.0
        p.r_pixelate = 1.0; p.g_pixelate = 1.0; p.b_pixelate = 1.0
        p.m00 = 1.0; p.m01 = 0.0; p.m02 = 0.0; p.m10 = 0.0; p.m11 = 1.0; p.m12 = 0.0
        p.m20 = 0.0; p.m21 = 0.0; p.m22 = 1.0
        p.region_only = 0.0; p.coverage = 1.0; p.quant_bits = 0.0
        p.r_mute = 0.0; p.g_mute = 0.0; p.b_mute = 0.0; p.r_invert = 0.0; p.g_invert = 0.0; p.b_invert = 0.0
    elseif kind == "pixel_stream" then
        s.direction = "vertical"; s.source_select = "manual"; s.variant = "single_sample"; s.sampling = "linear"
        p.angle_deg = 90.0; p.source_pos = 0.5; p.source_variation = 0.0; p.strip_width = 2.0
        p.collapse = 0.5; p.coverage = 0.30; p.stream_width = 8.0; p.stream_length = 0.80
        p.address_jitter = 1.0; p.step_px = 1.0; p.decay = 0.30; p.channel_variation = 0.0
        p.feedback = 0.0; p.emission_boost = 0.0
    elseif kind == "static" then
        s.mode = "clustered_speckle"; s.placement = "overlay"; s.alpha_policy = "respect_source_alpha"
        p.density = 0.10; p.amplitude = 0.20; p.coarse_scale = 32.0; p.fine_scale = 1.0
        p.correlation = 0.60; p.anisotropy = 0.70; p.direction_deg = 90.0; p.channel_corr = 0.80
        p.impulse_tail = 0.0; p.use_damage_mask = 0.0
        pal = json.array({ "#FFFFFF", "#3BF0FF", "#7B5CFF" })
    elseif kind == "overload" then
        s.target = "injected"; s.shaper = "soft_clip"
        p.gain = 3.0; p.rail = 4.0; p.bias = 0.0; p.chroma_gain = 1.2; p.white_core = 0.35
        p.luma_floor = 0.0; p.source_attenuation = 0.25; p.coverage = 0.50; p.emission_mix = 1.0
    elseif kind == "source_gate" then
        s.blackout_mode = "opaque_black"
        p.visibility = 1.0; p.gate_generated = 0.0; p.gate_emission = 0.0; p.blackout_all = 0.0
    elseif kind == "disintegrate" then
        s.layout = "hybrid"; s.survival_order = "random"; s.alpha_mode = "opaque_black"
        p.progress = 0.0; p.min_size = 4.0; p.max_size = 48.0; p.softness = 0.04
        p.line_conv_point = 0.55; p.line_width = 2.0; p.point_size = 2.0; p.source_color_mix = 0.50
        p.emission_gain = 1.8; p.persistence_frames = 0.0; p.collapse_angle_deg = 90.0
        pal = json.array({ "#2738CD", "#6145FF", "#E336EB" })
    elseif kind == "residual" then
        s.quiet_mode = "true"
        p.count = 12.0; p.coverage = 0.01; p.min_length = 2.0; p.max_length = 60.0
        p.min_thick = 1.0; p.max_thick = 3.0; p.hv_mix = 0.50; p.hdr_gain = 0.30
        p.burst_duration = 2.0; p.decay = 0.45; p.cluster_strength = 0.40; p.quiet_interval = 6.0
        pal = json.array({ "#2738CD", "#6145FF", "#E336EB", "#24DDEB" })
    elseif kind == "event_driver" then
        s.trigger = "one_shot"; s.overlap = "max"
        p.start_frame = 0.0; p.duration = 6.0; p.attack = 1.0; p.release = 2.0
        p.peak = 1.0; p.period = 30.0; p.probability = 0.25
    elseif kind == "failure_sequence" then
        p.time_scale = 1.0; p.reverse = 0.0
    elseif kind == "pixel_sort" then
        s.direction = "horizontal"; s.sort_key = "luma"; s.order = "ascending"; s.mode = "sort"
        p.threshold_min = 0.25; p.threshold_max = 0.85; p.min_run = 4.0; p.max_run = 128.0
        p.tail_decay = 0.25; p.angle_deg = 0.0
    elseif kind == "time_fragments" then
        s.layout = "rect_grid"; s.mode = "fixed_delay"; s.boundary = "hold"; s.temporal_interp = "nearest"
        p.block_w = 40.0; p.block_h = 24.0; p.delay_min = 1.0; p.delay_max = 6.0
        p.hold_duration = 4.0; p.coverage = 0.20; p.feedback_mix = 0.0; p.feather = 0.0
    elseif kind == "packet_loss" then
        s.topology = "four_neighbor"; s.conceal_mode = "previous_valid"
        p.block_w = 32.0; p.block_h = 16.0; p.coverage = 0.12; p.prop_prob = 0.18
        p.ttl_min = 2.0; p.ttl_max = 8.0; p.decay = 0.75; p.max_coverage = 0.60
        p.resync_interval = 0.0; p.dir_bias_x = 0.0; p.dir_bias_y = 0.0
    elseif kind == "motion_damage" then
        s.mode = "artistic"; s.cross_cut = "reset"
        p.block_w = 32.0; p.block_h = 16.0; p.coverage = 0.18; p.vector_gain = 1.4
        p.vector_angle_deg = 0.0; p.vector_quant = 0.0; p.vector_jitter = 8.0
        p.residual_gain = 0.35; p.retention = 0.75; p.confidence_thresh = 0.30
        p.resync_interval = 0.0; p.freeze_vectors = 0.0
    elseif kind == "raster_damage" then
        s.field_order = "top_first"
        p.line_offset = 0.0; p.line_jitter = 0.0; p.pixel_jump = 0.0; p.scanline_repeat = 0.0
        p.raster_skip = 0.0; p.vertical_roll = 0.0; p.hsync_amp = 8.0; p.hsync_freq = 4.0
        p.hsync_tear = 0.20; p.clock_jitter = 0.0; p.chroma_phase_deg = 0.0; p.crosstalk = 0.0
        p.ringing = 0.0; p.ringing_freq = 0.35; p.dropout_cov = 0.0
        p.interlace_offset = 0.0; p.interlace_enable = 0.0
    elseif kind == "compression" then
        s.mode = "dct_blocks"; s.predictor = "left"; s.recon_predictor = "left"; s.chroma_mode = "444"
        p.block_size = 8.0; p.coverage = 0.15; p.dc_gain = 1.0; p.ac_low_gain = 1.0
        p.ac_mid_gain = 1.0; p.ac_high_gain = 1.0; p.ac_drop_prob = 0.30; p.sign_flip_prob = 0.0
        p.scramble = 0.0; p.quant_step = 0.0; p.block_swap = 0.0
        p.dpcm_residual_gain = 1.0; p.dpcm_quant = 0.0; p.dpcm_reset_rows = 16.0
    elseif kind == "bit_damage" then
        s.op = "xor"; s.hdr_mode = "preserve_residual"
        p.bit_depth = 8.0; p.plane_mask = 15.0; p.operand = 85.0; p.shift_bits = 0.0
        p.channel_mask = 7.0; p.coverage = 0.25; p.displace_x = 0.0; p.displace_y = 0.0
        p.delay_frames = 0.0; p.block_w = 8.0; p.block_h = 8.0
    elseif kind == "spectral_damage" then
        s.mode = "sector_gain"; s.window = "hann"
        p.band_low = 0.10; p.band_high = 0.65; p.sector_angle_deg = 0.0; p.sector_width_deg = 35.0
        p.band_gain = 0.25; p.phase_scramble = 0.0; p.notch_freq = 0.0; p.coverage = 1.0
    elseif kind == "display_failure" then
        s.mask_type = "aperture"; s.stage_space = "display_space"
        p.grid_pitch = 3.0; p.mask_depth = 0.35; p.rolling_shutter = 0.0; p.curvature = 0.0
        p.column_repeat_cov = 0.0; p.column_width = 2.0; p.rgb_col_mute = 0.0
        p.display_gain = 1.0; p.jitter_px = 0.0
    elseif kind == "glyph_damage" then
        s.alphabet = "0123456789ABCDEF#@/%*"; s.sub_mode = "scramble"
        s.layout_mode = "preserve_layout"; s.source_text = ""
        p.cluster_prob = 0.18; p.cadence_frames = 2.0; p.dup_prob = 0.15; p.dup_dx = 6.0; p.dup_dy = 1.0
        p.frag_size = 8.0; p.outline_dx = 0.0; p.outline_dy = 0.0; p.reveal_progress = 1.0; p.stagger_frames = 0.0
    elseif kind == "diagnostics" then
        s.component = "angular_brackets"; s.label = "SYS::SIGNAL_SYNC"
        p.pos_x = 0.5; p.pos_y = 0.5; p.size = 0.35; p.stroke_px = 2.0; p.spacing = 12.0
        p.progress = 0.65; p.emission_gain = 1.2; p.grid_cols = 8.0; p.grid_rows = 4.0
        pal = json.array({ "#FF3B4E", "#24DDEB" })
    elseif kind == "fragment_reveal" then
        s.layout = "horizontal_blocks"; s.order = "edge_first"; s.hidden_fill = "transparent"
        p.progress = 0.5; p.min_size = 6.0; p.max_size = 40.0; p.softness = 0.03; p.settle_frames = 6.0
        p.init_dx = 24.0; p.init_dy = 4.0; p.dup_prob = 0.22; p.dup_copies = 2.0
        p.temp_color_mix = 0.80; p.emission_gain = 1.8; p.preserve_final = 1.0
        pal = json.array({ "#D9381E", "#FF8A2B", "#24DDEB" })
    elseif kind == "transition" then
        s.transition_type = "digital_breakdown"; s.handle_policy = "freeze"
        p.progress = 0.5; p.direction_deg = 0.0; p.severity = 0.65; p.preserve_endpoints = 1.0
        pal = json.array({ "#24DDEB" })
    elseif kind == "codec_experiment" then
        s.codec = "mpeg4"; s.corrupt_mode = "drop_p_frames"; s.source_path = ""
        p.corrupt_rate = 0.15; p.max_seconds = 10.0
    end
    return p, s, pal
end

local function alloc_unique_id(prefix, list)
    local used = {}
    for _, item in ipairs(list or {}) do
        if type(item) == "table" and item.id then
            used[tostring(item.id)] = true
        end
    end
    local idx = 1
    while idx < 9999 do
        local cand = string.format("%s_%02d", prefix, idx)
        if not used[cand] then return cand end
        idx = idx + 1
    end
    GlitchInspector._id_seq = GlitchInspector._id_seq + 1
    return prefix .. "_" .. tostring(GlitchInspector._id_seq)
end

function GlitchInspector.make_default_module(kind, existing_modules, explicit_id)
    local p, s, pal = populate_module_defaults(kind)
    local id = explicit_id or alloc_unique_id("mod_" .. tostring(kind or "fx"), existing_modules)
    return {
        id = id,
        kind = kind or "signal_inject",
        version = 1,
        name = MODULE_LABELS[kind] or tostring(kind),
        enabled = (kind ~= "unknown"),
        solo = false,
        seed_offset = 0,
        params = p,
        string_params = s,
        palette_srgb = pal,
        event_binding = nil,
        fields = json.array({}),
    }
end

function GlitchInspector.make_default_group()
    return {
        version = 1,
        preset_id = "cybernetic_interference",
        master_mix = 1.0,
        seed = 4287,
        clock = "source",
        timing_mode = "manual",
        reference_extent = json.array({ 1920, 1080 }),
        output_view = "combined",
        preview_flash_attenuate = false,
        preview_flash_cap = 1.5,
        preview_ref_frame = 0,
        loop_period_frames = 0,
        sequence_reverse = false,
        sequence_start_frame = 0,
        sequence_time_scale = 1.0,
        modules = json.array({
            GlitchInspector.make_default_module("fragment", nil, "mod_frag_01"),
            GlitchInspector.make_default_module("signal_inject", nil, "mod_inject_01"),
            GlitchInspector.make_default_module("channel_desync", nil, "mod_desync_01"),
        }),
        event_tracks = json.array({}),
        failure_stages = json.array({}),
        macros = json.array({}),
        shared_glare_enabled = false,
        shared_glare_strength = 0.28,
        shared_glare_threshold = 0.70,
        shared_glare_knee = 0.20,
        shared_glare_near_px = 2.5,
        shared_glare_med_px = 8.0,
        shared_glare_wide_px = 22.0,
    }
end

-- ---------------------------------------------------------------------------
-- Mode-Aware Per-Module Parameter Specs (Essential vs Advanced)
-- Each entry: { t="num"|"str"|"bool"|"text", k=key, l=label, min, max, def, int, suffix, opts, adv=bool }
-- ---------------------------------------------------------------------------

local MODULE_SPECS = {
    legacy_slice = {
        { t = "num",  k = "intensity", l = "Intensity",    min = 0, max = 1,   def = 0.45 },
        { t = "num",  k = "slices",    l = "Slice Count",  min = 1, max = 128, def = 18, int = true },
        { t = "num",  k = "rgb_split", l = "RGB Split",    min = 0, max = 64,  def = 6,  suffix = " px" },
        { t = "str",  k = "direction", l = "Direction",    def = "horizontal", opts = { { value = "horizontal", label = "Horiz" }, { value = "vertical", label = "Vert" } } },
        { t = "str",  k = "slice_op",  l = "Slice Op",     def = "shift", opts = { { value = "shift", label = "Shift" }, { value = "swap", label = "Swap" }, { value = "duplicate", label = "Dup" } }, adv = true },
        { t = "bool", k = "lock_seed", l = "Lock Seed",    def = 0.0, adv = true },
    },
    fragment = {
        { t = "str",  k = "layout",        l = "Layout",         def = "horizontal", opts = REGION_LAYOUT_OPTS },
        { t = "num",  k = "amount",        l = "Amount",         min = 0, max = 1,    def = 1.0 },
        { t = "num",  k = "coverage",      l = "Coverage",       min = 0, max = 1,    def = 0.20 },
        { t = "num",  k = "severity",      l = "Severity",       min = 0, max = 2,    def = 0.35 },
        { t = "num",  k = "dx",            l = "Shift X",        min = -240, max = 240, def = 24.0, suffix = " px" },
        { t = "num",  k = "dy",            l = "Shift Y",        min = -240, max = 240, def = 2.0,  suffix = " px" },
        { t = "num",  k = "count",         l = "Count",          min = 1, max = 128,  def = 20, int = true, adv = true },
        { t = "num",  k = "min_thickness", l = "Min Thickness",  min = 1, max = 256,  def = 3,  suffix = " px", adv = true },
        { t = "num",  k = "max_thickness", l = "Max Thickness",  min = 1, max = 512,  def = 22, suffix = " px", adv = true },
        { t = "num",  k = "block_w",       l = "Block Width",    min = 2, max = 512,  def = 32, int = true, suffix = " px", adv = true },
        { t = "num",  k = "block_h",       l = "Block Height",   min = 2, max = 512,  def = 16, int = true, suffix = " px", adv = true },
        { t = "num",  k = "clustering",    l = "Clustering",     min = 0, max = 1,    def = 0.35, adv = true },
        { t = "num",  k = "variation",     l = "Variation",      min = 0, max = 1,    def = 0.70, adv = true },
        { t = "num",  k = "angle_deg",     l = "Angle",          min = -180, max = 180, def = 0, suffix = "°", adv = true },
        { t = "num",  k = "rotation_deg",  l = "Frag Rotation",  min = -180, max = 180, def = 0, suffix = "°", adv = true },
        { t = "num",  k = "scale_x",       l = "Scale X",        min = 0.25, max = 3, def = 1.0, adv = true },
        { t = "num",  k = "scale_y",       l = "Scale Y",        min = 0.25, max = 3, def = 1.0, adv = true },
        { t = "num",  k = "dup_prob",      l = "Duplicate Prob", min = 0, max = 1,    def = 0.0, adv = true },
        { t = "num",  k = "flip_prob",     l = "Flip Prob",      min = 0, max = 1,    def = 0.0, adv = true },
        { t = "str",  k = "fill_mode",     l = "Fill Mode",      def = "source", opts = { { value = "source", label = "Source" }, { value = "black", label = "Black" }, { value = "transparent", label = "Transp" }, { value = "generated", label = "Field" } }, adv = true },
        { t = "bool", k = "exact_area_budget", l = "Exact Area Budget", def = 0.0, adv = true },
    },
    block_damage = {
        { t = "num", k = "amount",       l = "Amount",       min = 0, max = 1,   def = 1.0 },
        { t = "num", k = "coverage",     l = "Coverage",     min = 0, max = 1,   def = 0.18 },
        { t = "num", k = "severity",     l = "Severity",     min = 0, max = 2,   def = 0.50 },
        { t = "num", k = "block_w",      l = "Block Width",  min = 2, max = 256, def = 32, int = true, suffix = " px" },
        { t = "num", k = "block_h",      l = "Block Height", min = 2, max = 256, def = 16, int = true, suffix = " px" },
        { t = "num", k = "shift_px",     l = "Shift Range",  min = 0, max = 240, def = 32, suffix = " px" },
        { t = "num", k = "subblock_size", l = "Subblock",    min = 0, max = 64,  def = 0,  int = true, suffix = " px", adv = true },
        { t = "num", k = "clustering",   l = "Clustering",   min = 0, max = 1,   def = 0.55, adv = true },
        { t = "num", k = "w_displace",   l = "W: Displace",  min = 0, max = 1,   def = 0.35, adv = true },
        { t = "num", k = "w_duplicate",  l = "W: Duplicate", min = 0, max = 1,   def = 0.25, adv = true },
        { t = "num", k = "w_dropout",    l = "W: Dropout",   min = 0, max = 1,   def = 0.20, adv = true },
        { t = "num", k = "w_chroma",     l = "W: Chroma",    min = 0, max = 1,   def = 0.20, adv = true },
        { t = "num", k = "w_freeze",     l = "W: Freeze",    min = 0, max = 1,   def = 0.0,  adv = true },
        { t = "num", k = "w_invert",     l = "W: Invert",    min = 0, max = 1,   def = 0.0,  adv = true },
        { t = "num", k = "w_quantize",   l = "W: Quantize",  min = 0, max = 1,   def = 0.0,  adv = true },
        { t = "num", k = "w_dct",        l = "W: DCT",       min = 0, max = 1,   def = 0.0,  adv = true },
        { t = "num", k = "quant_levels", l = "Quant Levels", min = 2, max = 32,  def = 6, int = true, adv = true },
        { t = "str", k = "layout",       l = "Layout",       def = "rect_grid", opts = REGION_LAYOUT_OPTS, adv = true },
        { t = "str", k = "dropout_fill", l = "Dropout Fill", def = "black", opts = { { value = "black", label = "Black" }, { value = "transparent", label = "Transp" }, { value = "source", label = "Source" } }, adv = true },
    },
    signal_inject = {
        { t = "num", k = "amount",               l = "Amount",           min = 0,   max = 1,    def = 1.0 },
        { t = "num", k = "band_count",           l = "Band Count",       min = 1,   max = 64,   def = 2, int = true },
        { t = "num", k = "min_thickness",        l = "Min Thickness",    min = 0.5, max = 256,  def = 12, suffix = " px" },
        { t = "num", k = "max_thickness",        l = "Max Thickness",    min = 1,   max = 512,  def = 64, suffix = " px" },
        { t = "num", k = "detail_scale",         l = "Coarseness",       min = 0.1, max = 4.0,  def = 1.0 },
        { t = "num", k = "coarse_hole_coverage", l = "Coarse Holes",     min = 0,   max = 0.95, def = 0.18 },
        { t = "num", k = "fine_dropout",         l = "Fine Dropout",     min = 0,   max = 0.95, def = 0.12 },
        { t = "num", k = "emission_gain",        l = "HDR Emission",     min = 0,   max = 10,   def = 2.5 },
        { t = "str", k = "orientation",          l = "Orientation",      def = "horizontal", opts = { { value = "horizontal", label = "Horiz" }, { value = "vertical", label = "Vert" }, { value = "diagonal", label = "Diag" }, { value = "radial", label = "Radial" } } },
        { t = "str", k = "size_units",           l = "Size Units",       def = "reference_px", opts = SIZE_UNITS_OPTS, adv = true },
        { t = "num", k = "hole_w",               l = "Hole Length",      min = 1,   max = 256,  def = 40.0, suffix = " px", adv = true },
        { t = "num", k = "hole_h",               l = "Hole Thickness",   min = 1,   max = 128,  def = 8.0,  suffix = " px", adv = true },
        { t = "num", k = "fine_cell_size",       l = "Fine Grain Size",  min = 0.5, max = 32,   def = 3.0,  suffix = " px", adv = true },
        { t = "num", k = "edge_jitter",          l = "Edge Jitter",      min = 0,   max = 32,   def = 3.0,  suffix = " px", adv = true },
        { t = "num", k = "center_y",             l = "Band Position",    min = 0,   max = 1,    def = 0.36, adv = true },
        { t = "num", k = "center_jitter",        l = "Position Jitter",  min = 0,   max = 0.5,  def = 0.15, adv = true },
        { t = "num", k = "length_frac",          l = "Length",           min = 0.05, max = 1,   def = 1.0,  adv = true },
        { t = "str", k = "waveform",             l = "Waveform",         def = "pulse", opts = { { value = "pulse", label = "Pulse" }, { value = "sine", label = "Sine" }, { value = "raster", label = "Raster" }, { value = "binary_noise", label = "Binary" }, { value = "constant", label = "Flat" }, { value = "saw", label = "Saw" } }, adv = true },
        { t = "str", k = "distribution",         l = "Distribution",     def = "clustered", opts = { { value = "clustered", label = "Cluster" }, { value = "random", label = "Random" }, { value = "even", label = "Even" }, { value = "fixed", label = "Fixed" } }, adv = true },
        { t = "str", k = "hole_policy",          l = "Hole Policy",      def = "reveal_source", opts = { { value = "reveal_source", label = "Source" }, { value = "reveal_lower", label = "Lower" }, { value = "black", label = "Black" }, { value = "transparent", label = "Transp" } }, adv = true },
        { t = "str", k = "alpha_policy",         l = "Alpha Policy",     def = "generate_coverage", opts = { { value = "generate_coverage", label = "Gen Cov" }, { value = "respect_source_alpha", label = "Src Alpha" }, { value = "separate_emission", label = "Emission" } }, adv = true },
        { t = "str", k = "blend",                l = "Inject Blend",     def = "replace", opts = { { value = "replace", label = "Replace" }, { value = "add_emission", label = "Add HDR" }, { value = "screen", label = "Screen" }, { value = "over", label = "Over" }, { value = "subtract", label = "Sub" } }, adv = true },
        { t = "num", k = "detached_count",       l = "Detached Frags",   min = 0,   max = 240,  def = 18, int = true, adv = true },
        { t = "num", k = "detached_min_thick",   l = "Frag Min Thick",   min = 0.5, max = 32,   def = 1.0,  suffix = " px", adv = true },
        { t = "num", k = "detached_max_thick",   l = "Frag Max Thick",   min = 0.5, max = 64,   def = 5.0,  suffix = " px", adv = true },
        { t = "num", k = "detached_min_len",     l = "Frag Min Len",     min = 1,   max = 1024, def = 8.0,  suffix = " px", adv = true },
        { t = "num", k = "detached_max_len",     l = "Frag Max Len",     min = 1,   max = 1024, def = 60.0, suffix = " px", adv = true },
        { t = "num", k = "detached_spread",      l = "Frag Spread",      min = 0,   max = 1,    def = 0.20, adv = true },
        { t = "num", k = "vline_count",          l = "Cross Lines",      min = 0,   max = 64,   def = 0, int = true, adv = true },
        { t = "num", k = "vline_width",          l = "Cross Line Width", min = 0.5, max = 16,   def = 1.5,  suffix = " px", adv = true },
        { t = "num", k = "vline_length",         l = "Cross Line Len",   min = 0.05, max = 1.5, def = 0.60, adv = true },
        { t = "num", k = "carrier_freq",         l = "Carrier Freq",     min = 4,   max = 400,  def = 90,   adv = true },
        { t = "num", k = "carrier_contrast",     l = "Carrier Contrast", min = 0,   max = 1,    def = 0.25, adv = true },
        { t = "num", k = "static_amount",        l = "Static Mix",       min = 0,   max = 1,    def = 0.25, adv = true },
        { t = "num", k = "white_core",           l = "White Core",       min = 0,   max = 1,    def = 0.25, adv = true },
        { t = "num", k = "source_attenuation",   l = "Src Atten",        min = 0,   max = 1,    def = 0.0,  adv = true },
    },
    channel_desync = {
        { t = "str",  k = "color_domain", l = "Color Domain", def = "rgb", opts = { { value = "rgb", label = "RGB" }, { value = "ycbcr", label = "YCbCr" } } },
        { t = "num",  k = "amount",       l = "Amount",       min = 0, max = 1,     def = 1.0 },
        { t = "num",  k = "r_dx",         l = "Red / Y Shift X", min = -80, max = 80, def = -2.0, suffix = " px" },
        { t = "num",  k = "b_dx",         l = "Blue / Cr Shift X", min = -80, max = 80, def = 2.0, suffix = " px" },
        { t = "bool", k = "region_only",  l = "Damaged Regions Only", def = 0.0 },
        { t = "num",  k = "g_dx",         l = "Green / Cb Shift X", min = -80, max = 80, def = 0.0, suffix = " px", adv = true },
        { t = "num",  k = "r_dy",         l = "Red Shift Y",  min = -80, max = 80, def = 0.0, suffix = " px", adv = true },
        { t = "num",  k = "g_dy",         l = "Green Shift Y", min = -80, max = 80, def = 0.0, suffix = " px", adv = true },
        { t = "num",  k = "b_dy",         l = "Blue Shift Y", min = -80, max = 80, def = 0.0, suffix = " px", adv = true },
        { t = "num",  k = "r_delay",      l = "R Frame Delay", min = 0, max = 24,  def = 0, int = true, suffix = " f", adv = true },
        { t = "num",  k = "g_delay",      l = "G Frame Delay", min = 0, max = 24,  def = 0, int = true, suffix = " f", adv = true },
        { t = "num",  k = "b_delay",      l = "B Frame Delay", min = 0, max = 24,  def = 0, int = true, suffix = " f", adv = true },
        { t = "num",  k = "r_gain",       l = "Red Gain",     min = 0, max = 3,    def = 1.0, adv = true },
        { t = "num",  k = "g_gain",       l = "Green Gain",   min = 0, max = 3,    def = 1.0, adv = true },
        { t = "num",  k = "b_gain",       l = "Blue Gain",    min = 0, max = 3,    def = 1.0, adv = true },
        { t = "num",  k = "quant_bits",   l = "Quant Bits",   min = 0, max = 8,    def = 0, int = true, adv = true },
        { t = "str",  k = "alpha_policy", l = "Alpha Policy", def = "follow_source", opts = { { value = "follow_source", label = "Follow" }, { value = "union_shifted", label = "Union" }, { value = "independent", label = "Indep" } }, adv = true },
        { t = "bool", k = "r_mute",       l = "Mute R",       def = 0.0, adv = true },
        { t = "bool", k = "g_mute",       l = "Mute G",       def = 0.0, adv = true },
        { t = "bool", k = "b_mute",       l = "Mute B",       def = 0.0, adv = true },
    },
    pixel_stream = {
        { t = "str", k = "direction",        l = "Direction",   def = "vertical", opts = { { value = "vertical", label = "Vert" }, { value = "horizontal", label = "Horiz" }, { value = "angle", label = "Angle" } } },
        { t = "str", k = "variant",          l = "Variant",     def = "single_sample", opts = { { value = "single_sample", label = "Sample" }, { value = "strip_stretch", label = "Stretch" }, { value = "repeat", label = "Repeat" }, { value = "step", label = "Step" } } },
        { t = "num", k = "amount",           l = "Amount",      min = 0, max = 1,   def = 1.0 },
        { t = "num", k = "coverage",         l = "Coverage",    min = 0, max = 1,   def = 0.30 },
        { t = "num", k = "collapse",         l = "Collapse",    min = 0, max = 1,   def = 0.50 },
        { t = "num", k = "source_pos",       l = "Source Pos",  min = 0, max = 1,   def = 0.50 },
        { t = "str", k = "source_select",    l = "Source Pick", def = "manual", opts = { { value = "manual", label = "Manual" }, { value = "random", label = "Random" }, { value = "bright_edge", label = "Edge" }, { value = "motion", label = "Motion" } }, adv = true },
        { t = "num", k = "strip_width",      l = "Strip Width", min = 1, max = 64,  def = 2.0, suffix = " px", adv = true },
        { t = "num", k = "stream_width",     l = "Stream Width", min = 1, max = 160, def = 8.0, suffix = " px", adv = true },
        { t = "num", k = "stream_length",    l = "Stream Len",  min = 0.05, max = 1, def = 0.80, adv = true },
        { t = "num", k = "address_jitter",   l = "Addr Jitter", min = 0, max = 24,  def = 1.0, suffix = " px", adv = true },
        { t = "num", k = "decay",            l = "Decay",       min = 0, max = 1,   def = 0.30, adv = true },
        { t = "num", k = "angle_deg",        l = "Angle",       min = -180, max = 180, def = 90.0, suffix = "°", adv = true },
        { t = "num", k = "emission_boost",   l = "Emission",    min = 0, max = 4,   def = 0.0, adv = true },
    },
    static = {
        { t = "str",  k = "mode",            l = "Static Mode",   def = "clustered_speckle", opts = { { value = "clustered_speckle", label = "Clustered Speckle" }, { value = "white", label = "White" }, { value = "impulse", label = "Impulse" }, { value = "scanline", label = "Scanline" }, { value = "vertical_column", label = "Vertical Column" }, { value = "block", label = "Block" }, { value = "band_limited", label = "Band-Limited" }, { value = "raster_interference", label = "Raster Interference" }, { value = "residual_electronic", label = "Residual Electronic" } } },
        { t = "str",  k = "placement",       l = "Placement",     def = "overlay", opts = { { value = "overlay", label = "Overlay" }, { value = "separate_emission", label = "Emission" }, { value = "replace", label = "Replace" } } },
        { t = "num",  k = "amount",          l = "Amount",        min = 0, max = 1,   def = 1.0 },
        { t = "num",  k = "density",         l = "Density",       min = 0, max = 1,   def = 0.10 },
        { t = "num",  k = "amplitude",       l = "Amplitude",     min = 0, max = 2,   def = 0.20 },
        { t = "bool", k = "use_damage_mask", l = "Damage Mask Only", def = 0.0 },
        { t = "num",  k = "coarse_scale",    l = "Coarse Scale",  min = 1, max = 128, def = 32.0, suffix = " px", adv = true },
        { t = "num",  k = "fine_scale",      l = "Fine Scale",    min = 1, max = 16,  def = 1.0,  suffix = " px", adv = true },
        { t = "num",  k = "anisotropy",      l = "Anisotropy",    min = 0, max = 1,   def = 0.70, adv = true },
        { t = "num",  k = "correlation",     l = "Correlation",   min = 0, max = 1,   def = 0.60, adv = true },
        { t = "num",  k = "channel_corr",    l = "Ch Correlation", min = 0, max = 1,  def = 0.80, adv = true },
        { t = "num",  k = "direction_deg",   l = "Direction",     min = 0, max = 180, def = 90.0, suffix = "°", adv = true },
    },
    overload = {
        { t = "str", k = "target",             l = "Target",        def = "injected", opts = { { value = "injected", label = "Injected" }, { value = "source", label = "Source" }, { value = "combined", label = "Combined" }, { value = "field", label = "Field" } } },
        { t = "str", k = "shaper",             l = "Shaper",        def = "soft_clip", opts = { { value = "soft_clip", label = "Soft" }, { value = "hard_clip", label = "Hard" }, { value = "fold", label = "Fold" }, { value = "none", label = "Linear" } } },
        { t = "num", k = "amount",             l = "Amount",        min = 0, max = 1,  def = 1.0 },
        { t = "num", k = "gain",               l = "Drive Gain",    min = 0.2, max = 10, def = 3.0 },
        { t = "num", k = "rail",               l = "HDR Rail",      min = 0.5, max = 12, def = 4.0 },
        { t = "num", k = "white_core",         l = "White Core",    min = 0, max = 1,  def = 0.35 },
        { t = "num", k = "chroma_gain",        l = "Chroma Gain",   min = 0, max = 3,  def = 1.2, adv = true },
        { t = "num", k = "source_attenuation", l = "Src Atten",     min = 0, max = 1,  def = 0.25, adv = true },
        { t = "num", k = "coverage",           l = "Coverage",      min = 0, max = 1,  def = 0.50, adv = true },
        { t = "num", k = "emission_mix",       l = "Emission Mix",  min = 0, max = 1,  def = 1.0, adv = true },
        { t = "num", k = "bias",               l = "Bias",          min = -1, max = 1, def = 0.0, adv = true },
        { t = "num", k = "luma_floor",         l = "Luma Floor",    min = 0, max = 1,  def = 0.0, adv = true },
    },
    source_gate = {
        { t = "num",  k = "visibility",     l = "Source Visibility", min = 0, max = 1, def = 1.0 },
        { t = "str",  k = "blackout_mode",  l = "Blackout Mode", def = "opaque_black", opts = { { value = "opaque_black", label = "Black" }, { value = "transparent", label = "Transp" }, { value = "preserve_alpha", label = "Keep A" } } },
        { t = "bool", k = "gate_generated", l = "Gate Injected Signal", def = 0.0 },
        { t = "bool", k = "gate_emission",  l = "Gate HDR Emission",    def = 0.0 },
        { t = "bool", k = "blackout_all",   l = "Full Blackout",        def = 0.0 },
    },
    disintegrate = {
        { t = "str", k = "layout",          l = "Layout",         def = "hybrid", opts = { { value = "hybrid", label = "Hybrid" }, { value = "bands", label = "Bands" }, { value = "columns", label = "Cols" }, { value = "blocks", label = "Blocks" } } },
        { t = "str", k = "survival_order",  l = "Survival Order", def = "random", opts = { { value = "random", label = "Random" }, { value = "luminance", label = "Luma" }, { value = "edge", label = "Edge" }, { value = "directional", label = "Dir" }, { value = "field", label = "Field" } } },
        { t = "num", k = "progress",        l = "Progress",       min = 0, max = 1, def = 0.0 },
        { t = "num", k = "emission_gain",   l = "Emission Gain",  min = 0, max = 6, def = 1.8 },
        { t = "num", k = "line_conv_point", l = "Line->Point",    min = 0, max = 1, def = 0.55 },
        { t = "str", k = "alpha_mode",      l = "Alpha Mode",     def = "opaque_black", opts = { { value = "opaque_black", label = "Black" }, { value = "transparent", label = "Transp" }, { value = "preserve_alpha", label = "Keep A" } }, adv = true },
        { t = "num", k = "min_size",        l = "Min Size",       min = 1, max = 64,  def = 4.0,  suffix = " px", adv = true },
        { t = "num", k = "max_size",        l = "Max Size",       min = 2, max = 256, def = 48.0, suffix = " px", adv = true },
        { t = "num", k = "line_width",      l = "Line Width",     min = 0.5, max = 16, def = 2.0, suffix = " px", adv = true },
        { t = "num", k = "point_size",      l = "Point Size",     min = 0.5, max = 16, def = 2.0, suffix = " px", adv = true },
        { t = "num", k = "source_color_mix", l = "Src Color Mix", min = 0, max = 1,   def = 0.50, adv = true },
        { t = "num", k = "softness",        l = "Softness",       min = 0, max = 0.3, def = 0.04, adv = true },
        { t = "num", k = "collapse_angle_deg", l = "Collapse Angle", min = -180, max = 180, def = 90.0, suffix = "°", adv = true },
    },
    residual = {
        { t = "num", k = "amount",          l = "Amount",        min = 0, max = 1,   def = 1.0 },
        { t = "num", k = "count",           l = "Burst Count",   min = 1, max = 128, def = 12, int = true },
        { t = "num", k = "coverage",        l = "Coverage",      min = 0, max = 0.5, def = 0.01 },
        { t = "num", k = "hdr_gain",        l = "HDR Gain",      min = 0, max = 4,   def = 0.30 },
        { t = "str", k = "quiet_mode",      l = "Quiet Mode",    def = "true", opts = { { value = "true", label = "On" }, { value = "false", label = "Off" } } },
        { t = "num", k = "hv_mix",          l = "H/V Mix",       min = 0, max = 1,   def = 0.50, adv = true },
        { t = "num", k = "burst_duration",  l = "Burst Dur",     min = 1, max = 16,  def = 2, int = true, suffix = " f", adv = true },
        { t = "num", k = "decay",           l = "Decay",         min = 0, max = 1,   def = 0.45, adv = true },
        { t = "num", k = "min_length",      l = "Min Length",    min = 1, max = 120, def = 2, suffix = " px", adv = true },
        { t = "num", k = "max_length",      l = "Max Length",    min = 2, max = 300, def = 60, suffix = " px", adv = true },
        { t = "num", k = "cluster_strength", l = "Clustering",   min = 0, max = 1,   def = 0.40, adv = true },
        { t = "num", k = "quiet_interval",  l = "Quiet Gap",     min = 1, max = 60,  def = 6, int = true, suffix = " f", adv = true },
    },
    event_driver = {
        { t = "str", k = "trigger",     l = "Trigger",  def = "one_shot", opts = TRIGGER_MODE_OPTS },
        { t = "str", k = "overlap",     l = "Overlap",  def = "max", opts = OVERLAP_OPTS },
        { t = "num", k = "start_frame", l = "Start",    min = 0, max = 600, def = 0, int = true, suffix = " f" },
        { t = "num", k = "duration",    l = "Duration", min = 1, max = 120, def = 6, int = true, suffix = " f" },
        { t = "num", k = "peak",        l = "Peak",     min = 0, max = 2,   def = 1.0 },
        { t = "num", k = "attack",      l = "Attack",   min = 0, max = 60,  def = 1, int = true, suffix = " f", adv = true },
        { t = "num", k = "release",     l = "Release",  min = 0, max = 60,  def = 2, int = true, suffix = " f", adv = true },
        { t = "num", k = "period",      l = "Period",   min = 1, max = 240, def = 30, int = true, suffix = " f", adv = true },
        { t = "num", k = "probability", l = "Prob",     min = 0, max = 1,   def = 0.25, adv = true },
    },
    failure_sequence = {
        { t = "num",  k = "time_scale", l = "Time Scale", min = 0.1, max = 4.0, def = 1.0 },
        { t = "bool", k = "reverse",    l = "Reverse Sequence", def = 0.0 },
    },
    pixel_sort = {
        { t = "str", k = "direction",     l = "Direction",   def = "horizontal", opts = { { value = "horizontal", label = "Horiz" }, { value = "vertical", label = "Vert" }, { value = "diagonal", label = "Diag" } } },
        { t = "str", k = "sort_key",      l = "Sort Key",    def = "luma", opts = { { value = "luma", label = "Luma" }, { value = "hue", label = "Hue" }, { value = "saturation", label = "Sat" }, { value = "red", label = "R" }, { value = "green", label = "G" }, { value = "blue", label = "B" }, { value = "flow", label = "Flow" } } },
        { t = "str", k = "order",         l = "Order",       def = "ascending", opts = { { value = "ascending", label = "Asc" }, { value = "descending", label = "Desc" }, { value = "reverse", label = "Rev" } } },
        { t = "num", k = "amount",        l = "Amount",      min = 0, max = 1, def = 1.0 },
        { t = "num", k = "threshold_min", l = "Thresh Min",  min = 0, max = 1, def = 0.25 },
        { t = "num", k = "threshold_max", l = "Thresh Max",  min = 0, max = 1, def = 0.85 },
        { t = "str", k = "mode",          l = "Mode",        def = "sort", opts = { { value = "sort", label = "Sort" }, { value = "smear", label = "Smear" } }, adv = true },
        { t = "num", k = "min_run",       l = "Min Run",     min = 2, max = 128, def = 4,   int = true, suffix = " px", adv = true },
        { t = "num", k = "max_run",       l = "Max Run",     min = 4, max = 512, def = 128, int = true, suffix = " px", adv = true },
        { t = "num", k = "tail_decay",    l = "Tail Decay",  min = 0, max = 1,   def = 0.25, adv = true },
        { t = "num", k = "angle_deg",     l = "Angle",       min = -180, max = 180, def = 0, suffix = "°", adv = true },
    },
    time_fragments = {
        { t = "str", k = "mode",            l = "Delay Mode",  def = "fixed_delay", opts = { { value = "fixed_delay", label = "Fixed" }, { value = "freeze", label = "Freeze" }, { value = "stepped", label = "Stepped" }, { value = "cyclic", label = "Cyclic" } } },
        { t = "num", k = "amount",          l = "Amount",      min = 0, max = 1,   def = 1.0 },
        { t = "num", k = "coverage",        l = "Coverage",    min = 0, max = 1,   def = 0.20 },
        { t = "num", k = "delay_min",       l = "Delay Min",   min = 0, max = 60,  def = 1, int = true, suffix = " f" },
        { t = "num", k = "delay_max",       l = "Delay Max",   min = 1, max = 120, def = 6, int = true, suffix = " f" },
        { t = "num", k = "block_w",         l = "Block Width", min = 4, max = 256, def = 40, int = true, suffix = " px", adv = true },
        { t = "num", k = "block_h",         l = "Block Height", min = 4, max = 256, def = 24, int = true, suffix = " px", adv = true },
        { t = "num", k = "hold_duration",   l = "Hold Dur",    min = 1, max = 60,  def = 4, int = true, suffix = " f", adv = true },
        { t = "num", k = "feedback_mix",    l = "Feedback",    min = 0, max = 0.95, def = 0.0, adv = true },
        { t = "str", k = "layout",          l = "Layout",      def = "rect_grid", opts = REGION_LAYOUT_OPTS, adv = true },
        { t = "str", k = "boundary",        l = "Boundary",    def = "hold", opts = { { value = "hold", label = "Hold" }, { value = "clamp", label = "Clamp" }, { value = "bypass", label = "Bypass" }, { value = "transparent", label = "Transp" } }, adv = true },
        { t = "str", k = "temporal_interp", l = "Interp",      def = "nearest", opts = { { value = "nearest", label = "Nearest" }, { value = "linear", label = "Linear" } }, adv = true },
    },
    packet_loss = {
        { t = "num", k = "amount",          l = "Amount",       min = 0, max = 1,   def = 1.0 },
        { t = "num", k = "coverage",        l = "Drop Rate",    min = 0, max = 1,   def = 0.12 },
        { t = "num", k = "prop_prob",       l = "Propagate",    min = 0, max = 1,   def = 0.18 },
        { t = "num", k = "block_w",         l = "Packet W",     min = 4, max = 256, def = 32, int = true, suffix = " px" },
        { t = "num", k = "block_h",         l = "Packet H",     min = 4, max = 256, def = 16, int = true, suffix = " px" },
        { t = "str", k = "conceal_mode",    l = "Conceal",      def = "previous_valid", opts = { { value = "previous_valid", label = "Prev Valid" }, { value = "nearest_neighbor", label = "Neighbor" }, { value = "none", label = "None" } } },
        { t = "str", k = "topology",        l = "Topology",     def = "four_neighbor", opts = { { value = "four_neighbor", label = "4-Nbr" }, { value = "eight_neighbor", label = "8-Nbr" }, { value = "horizontal", label = "Horiz" } }, adv = true },
        { t = "num", k = "ttl_min",         l = "TTL Min",      min = 1, max = 60,  def = 2, int = true, suffix = " f", adv = true },
        { t = "num", k = "ttl_max",         l = "TTL Max",      min = 1, max = 120, def = 8, int = true, suffix = " f", adv = true },
        { t = "num", k = "decay",           l = "Decay",        min = 0, max = 1,   def = 0.75, adv = true },
        { t = "num", k = "max_coverage",    l = "Max Coverage", min = 0.05, max = 1, def = 0.60, adv = true },
        { t = "num", k = "resync_interval", l = "Resync Every", min = 0, max = 120, def = 0, int = true, suffix = " f", adv = true },
    },
    motion_damage = {
        { t = "str",  k = "mode",           l = "Vector Mode",   def = "artistic", opts = { { value = "artistic", label = "Artistic" }, { value = "motion_vector", label = "Optical Flow" } } },
        { t = "str",  k = "cross_cut",      l = "On Scene Cut",  def = "reset", opts = { { value = "reset", label = "Reset" }, { value = "continue", label = "Continue Smear" } } },
        { t = "num",  k = "amount",         l = "Amount",        min = 0, max = 1,   def = 1.0 },
        { t = "num",  k = "coverage",       l = "Coverage",      min = 0, max = 1,   def = 0.18 },
        { t = "num",  k = "vector_gain",    l = "Vector Gain",   min = 0, max = 6,   def = 1.4, show_when = { k = "mode", v = "motion_vector" } },
        { t = "num",  k = "vector_jitter",  l = "Vector Jitter", min = 0, max = 64,  def = 8.0, suffix = " px", show_when = { k = "mode", v = "artistic" } },
        { t = "num",  k = "retention",      l = "Retention",     min = 0, max = 0.99, def = 0.75 },
        { t = "num",  k = "block_w",        l = "Macroblock W",  min = 4, max = 128, def = 32, int = true, suffix = " px", adv = true },
        { t = "num",  k = "block_h",        l = "Macroblock H",  min = 4, max = 128, def = 16, int = true, suffix = " px", adv = true },
        { t = "num",  k = "vector_angle_deg", l = "Flow Angle",  min = -180, max = 180, def = 0, suffix = "°", adv = true, show_when = { k = "mode", v = "motion_vector" } },
        { t = "num",  k = "vector_jitter",  l = "Vector Jitter", min = 0, max = 64,  def = 8.0, suffix = " px", adv = true, show_when = { k = "mode", v = "motion_vector" } },
        { t = "num",  k = "residual_gain",  l = "Residual Gain", min = 0, max = 2,   def = 0.35, adv = true },
        { t = "num",  k = "confidence_thresh", l = "Confidence", min = 0, max = 1,   def = 0.30, adv = true, show_when = { k = "mode", v = "motion_vector" } },
        { t = "num",  k = "resync_interval", l = "I-Frame Resync", min = 0, max = 120, def = 0, int = true, suffix = " f", adv = true },
        { t = "bool", k = "freeze_vectors", l = "Freeze Vectors", def = 0.0, adv = true },
    },
    raster_damage = {
        { t = "num",  k = "amount",          l = "Amount",         min = 0, max = 1,   def = 1.0 },
        { t = "num",  k = "hsync_amp",       l = "H-Sync Amp",     min = 0, max = 120, def = 8.0, suffix = " px" },
        { t = "num",  k = "hsync_tear",      l = "H-Sync Tear",    min = 0, max = 1,   def = 0.20 },
        { t = "num",  k = "line_jitter",     l = "Line Jitter",    min = 0, max = 64,  def = 0.0, suffix = " px" },
        { t = "num",  k = "vertical_roll",   l = "Vertical Roll",  min = -1, max = 1,  def = 0.0 },
        { t = "num",  k = "hsync_freq",      l = "H-Sync Freq",    min = 0.5, max = 32, def = 4.0, adv = true },
        { t = "num",  k = "line_offset",     l = "Line Offset",    min = -128, max = 128, def = 0.0, suffix = " px", adv = true },
        { t = "num",  k = "scanline_repeat", l = "Line Repeat",    min = 0, max = 1,   def = 0.0, adv = true },
        { t = "num",  k = "raster_skip",     l = "Raster Skip",    min = 0, max = 1,   def = 0.0, adv = true },
        { t = "num",  k = "clock_jitter",    l = "Clock Jitter",   min = 0, max = 1,   def = 0.0, adv = true },
        { t = "num",  k = "chroma_phase_deg", l = "Chroma Phase",  min = -180, max = 180, def = 0.0, suffix = "°", adv = true },
        { t = "num",  k = "crosstalk",       l = "Crosstalk",      min = 0, max = 1,   def = 0.0, adv = true },
        { t = "num",  k = "ringing",         l = "Edge Ringing",   min = 0, max = 1,   def = 0.0, adv = true },
        { t = "num",  k = "dropout_cov",     l = "Dropout Cov",    min = 0, max = 1,   def = 0.0, adv = true },
        { t = "bool", k = "interlace_enable", l = "Interlace",     def = 0.0, adv = true },
        { t = "str",  k = "field_order",     l = "Field Order",    def = "top_first", opts = { { value = "top_first", label = "Top First" }, { value = "bottom_first", label = "Bot First" } }, adv = true },
    },
    compression = {
        { t = "str", k = "mode",               l = "Codec Mode",   def = "dct_blocks", opts = { { value = "dct_blocks", label = "DCT Blocks" }, { value = "dpcm_left", label = "DPCM Left" }, { value = "dpcm_up", label = "DPCM Up" }, { value = "dpcm_paeth", label = "DPCM Paeth" } } },
        { t = "num", k = "amount",             l = "Amount",       min = 0, max = 1,  def = 1.0 },
        { t = "num", k = "coverage",           l = "Coverage",     min = 0, max = 1,  def = 0.15 },
        { t = "num", k = "ac_drop_prob",       l = "AC Drop Prob", min = 0, max = 1,  def = 0.30, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "quant_step",         l = "Quant Step",   min = 0, max = 2.0, def = 0.0, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "dpcm_residual_gain", l = "DPCM Gain",    min = 0, max = 3,  def = 1.0, show_when = { k = "mode", v_not = "dct_blocks" } },
        { t = "num", k = "dpcm_quant",         l = "DPCM Quant",   min = 0, max = 1.0, def = 0.0, show_when = { k = "mode", v_not = "dct_blocks" } },
        { t = "num", k = "block_size",         l = "Block Size",   min = 4, max = 32, def = 8, int = true, suffix = " px", adv = true, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "dc_gain",            l = "DC Gain",      min = 0, max = 3,  def = 1.0, adv = true, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "ac_low_gain",        l = "AC Low Gain",  min = 0, max = 3,  def = 1.0, adv = true, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "ac_mid_gain",        l = "AC Mid Gain",  min = 0, max = 3,  def = 1.0, adv = true, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "ac_high_gain",       l = "AC High Gain", min = 0, max = 3,  def = 1.0, adv = true, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "sign_flip_prob",     l = "Sign Flip",    min = 0, max = 1,  def = 0.0, adv = true, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "scramble",           l = "Scramble",     min = 0, max = 1,  def = 0.0, adv = true, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "num", k = "block_swap",         l = "Block Swap",   min = 0, max = 1,  def = 0.0, adv = true, show_when = { k = "mode", v = "dct_blocks" } },
        { t = "str", k = "chroma_mode",        l = "Chroma Sub",   def = "444", opts = { { value = "444", label = "4:4:4" }, { value = "422", label = "4:2:2" }, { value = "420", label = "4:2:0" } }, adv = true, show_when = { k = "mode", v = "dct_blocks" } },
    },
    bit_damage = {
        { t = "str", k = "op",           l = "Bit Op",       def = "xor", opts = { { value = "xor", label = "XOR" }, { value = "and", label = "AND" }, { value = "or", label = "OR" }, { value = "invert", label = "Invert" }, { value = "mask", label = "Mask" }, { value = "extract", label = "Extract" }, { value = "rotate", label = "Rotate" }, { value = "shift", label = "Shift" }, { value = "swap", label = "Swap" }, { value = "displace", label = "Displace" } } },
        { t = "num", k = "amount",       l = "Amount",       min = 0, max = 1,   def = 1.0 },
        { t = "num", k = "coverage",     l = "Coverage",     min = 0, max = 1,   def = 0.25 },
        { t = "num", k = "plane_mask",   l = "Plane Mask",   min = 1, max = 255, def = 15, int = true },
        { t = "num", k = "operand",      l = "Operand",      min = 0, max = 255, def = 85, int = true },
        { t = "num", k = "bit_depth",    l = "Bit Depth",    min = 4, max = 12,  def = 8,  int = true, adv = true },
        { t = "num", k = "channel_mask", l = "Ch Mask (RGB)", min = 1, max = 7,  def = 7,  int = true, adv = true },
        { t = "num", k = "shift_bits",   l = "Shift Bits",   min = -7, max = 7,  def = 0,  int = true, adv = true },
        { t = "num", k = "displace_x",   l = "Bit Shift X",  min = -64, max = 64, def = 0, suffix = " px", adv = true },
        { t = "num", k = "displace_y",   l = "Bit Shift Y",  min = -64, max = 64, def = 0, suffix = " px", adv = true },
        { t = "num", k = "delay_frames", l = "Plane Delay",  min = 0, max = 24,  def = 0, int = true, suffix = " f", adv = true },
        { t = "str", k = "hdr_mode",     l = "HDR Mode",     def = "preserve_residual", opts = { { value = "preserve_residual", label = "Preserve HDR" }, { value = "scale_peak", label = "Scale Peak" }, { value = "clamp_code_range", label = "Clamp" } }, adv = true },
    },
    spectral_damage = {
        { t = "str", k = "mode",             l = "Spectral Mode", def = "sector_gain", opts = { { value = "sector_gain", label = "Sector" }, { value = "band_gain", label = "Band" }, { value = "notch", label = "Notch" }, { value = "phase_scramble", label = "Phase" } } },
        { t = "num", k = "amount",           l = "Amount",        min = 0, max = 1,   def = 1.0 },
        { t = "num", k = "band_low",         l = "Freq Low",      min = 0, max = 1,   def = 0.10 },
        { t = "num", k = "band_high",        l = "Freq High",     min = 0, max = 1,   def = 0.65 },
        { t = "num", k = "band_gain",        l = "Band Gain",     min = 0, max = 4,   def = 0.25 },
        { t = "num", k = "phase_scramble",   l = "Phase Scramble", min = 0, max = 1,  def = 0.0 },
        { t = "num", k = "sector_angle_deg", l = "Sector Angle",  min = 0, max = 180, def = 0,  suffix = "°", adv = true },
        { t = "num", k = "sector_width_deg", l = "Sector Width",  min = 5, max = 180, def = 35, suffix = "°", adv = true },
        { t = "num", k = "notch_freq",       l = "Notch Freq",    min = 0, max = 1,   def = 0.0, adv = true },
        { t = "num", k = "coverage",         l = "Coverage",      min = 0, max = 1,   def = 1.0, adv = true },
    },
    display_failure = {
        { t = "str", k = "mask_type",         l = "Mask Type",     def = "aperture", opts = { { value = "aperture", label = "Aperture" }, { value = "slot", label = "Slot" }, { value = "shadow", label = "Shadow" } } },
        { t = "num", k = "amount",            l = "Amount",        min = 0, max = 1,   def = 1.0 },
        { t = "num", k = "grid_pitch",        l = "Subpixel Pitch", min = 1, max = 16, def = 3.0, suffix = " px" },
        { t = "num", k = "mask_depth",        l = "Mask Depth",    min = 0, max = 1,   def = 0.35 },
        { t = "num", k = "column_repeat_cov", l = "Stuck Columns", min = 0, max = 1,   def = 0.0 },
        { t = "num", k = "rgb_col_mute",      l = "Dead Subpixels", min = 0, max = 1,  def = 0.0 },
        { t = "num", k = "column_width",      l = "Column Width",  min = 1, max = 32,  def = 2, int = true, suffix = " px", adv = true },
        { t = "num", k = "rolling_shutter",   l = "Roll Shutter",  min = -1, max = 1,  def = 0.0, adv = true },
        { t = "num", k = "curvature",         l = "Curvature",     min = 0, max = 1,   def = 0.0, adv = true },
        { t = "num", k = "display_gain",      l = "Display Gain",  min = 0, max = 4,   def = 1.0, adv = true },
        { t = "num", k = "jitter_px",         l = "Jitter",        min = 0, max = 32,  def = 0.0, suffix = " px", adv = true },
    },
    glyph_damage = {
        { t = "str",  k = "sub_mode",        l = "Glyph Mode",  def = "scramble", opts = { { value = "scramble", label = "Scramble" }, { value = "hex", label = "Hex" }, { value = "binary", label = "Binary" }, { value = "reveal", label = "Reveal" } } },
        { t = "num",  k = "amount",          l = "Amount",      min = 0, max = 1,  def = 1.0 },
        { t = "num",  k = "cluster_prob",    l = "Corrupt Prob", min = 0, max = 1, def = 0.18, show_when = { k = "sub_mode", v_not = "reveal" } },
        { t = "num",  k = "reveal_progress", l = "Reveal Prog", min = 0, max = 1,  def = 1.0, show_when = { k = "sub_mode", v = "reveal" } },
        { t = "text", k = "source_text",     l = "Source Text", def = "", ph = "Optional override HUD text…" },
        { t = "text", k = "alphabet",        l = "Glyph Alphabet", def = "0123456789ABCDEF#@/%*", ph = "0123456789ABCDEF#@/%*", adv = true },
        { t = "num",  k = "cadence_frames",  l = "Cadence",     min = 1, max = 30, def = 2, int = true, suffix = " f", adv = true },
        { t = "num",  k = "dup_prob",        l = "Echo Prob",   min = 0, max = 1,  def = 0.15, adv = true },
        { t = "num",  k = "dup_dx",          l = "Echo X",      min = -64, max = 64, def = 6, suffix = " px", adv = true },
        { t = "num",  k = "dup_dy",          l = "Echo Y",      min = -64, max = 64, def = 1, suffix = " px", adv = true },
        { t = "num",  k = "frag_size",       l = "Cell Size",   min = 4, max = 64, def = 8, int = true, suffix = " px", adv = true },
    },
    diagnostics = {
        { t = "str",  k = "component",     l = "HUD Component", def = "angular_brackets", opts = {
            { value = "angular_brackets",    label = "Angular Brackets" },
            { value = "crosshair",           label = "Crosshair" },
            { value = "segmented_ring",      label = "Segmented Ring" },
            { value = "data_grid",           label = "Data Grid" },
            { value = "progress_bar_h",      label = "Progress Bar (H)" },
            { value = "progress_bar_v",      label = "Progress Bar (V)" },
            { value = "segmented_meter",     label = "Segmented Meter" },
            { value = "line_graph",          label = "Line Graph" },
            { value = "numeric_readout",     label = "Numeric Readout" },
            { value = "binary_stream",       label = "Binary Stream" },
            { value = "warning_label",       label = "Warning Label" },
            { value = "status_list",         label = "Status List" },
            { value = "coord_display",       label = "Coord Display" },
            { value = "scrolling_fragments", label = "Scrolling Frags" },
            { value = "corner_markers",      label = "Corner Markers" },
            { value = "tracking_rect",       label = "Tracking Rect" },
            { value = "hud_bundle",          label = "Full HUD Bundle" },
        } },
        { t = "text", k = "label",         l = "HUD Label",     def = "SYS::SIGNAL_SYNC", ph = "SYS::SIGNAL_SYNC" },
        { t = "num",  k = "amount",        l = "Amount",        min = 0, max = 1, def = 1.0 },
        { t = "num",  k = "progress",      l = "Progress",      min = 0, max = 1, def = 0.65 },
        { t = "num",  k = "size",          l = "Size",          min = 0.05, max = 1.0, def = 0.35 },
        { t = "num",  k = "emission_gain", l = "Emission Gain", min = 0, max = 5, def = 1.2 },
        { t = "num",  k = "pos_x",         l = "Position X",    min = 0, max = 1, def = 0.5, adv = true },
        { t = "num",  k = "pos_y",         l = "Position Y",    min = 0, max = 1, def = 0.5, adv = true },
        { t = "num",  k = "stroke_px",     l = "Stroke Width",  min = 1, max = 12, def = 2, suffix = " px", adv = true },
        { t = "num",  k = "spacing",       l = "Spacing",       min = 2, max = 48, def = 12, suffix = " px", adv = true },
        { t = "num",  k = "grid_cols",     l = "Grid Cols",     min = 1, max = 32, def = 8, int = true, adv = true },
        { t = "num",  k = "grid_rows",     l = "Grid Rows",     min = 1, max = 32, def = 4, int = true, adv = true },
    },
    fragment_reveal = {
        { t = "str",  k = "order",          l = "Reveal Order",  def = "edge_first", opts = { { value = "edge_first", label = "Edge First" }, { value = "center_out", label = "Center Out" }, { value = "directional", label = "Directional" }, { value = "luminance", label = "Luminance" }, { value = "glyph_order", label = "Glyph Order" } } },
        { t = "num",  k = "progress",       l = "Progress",      min = 0, max = 1, def = 0.5 },
        { t = "num",  k = "temp_color_mix", l = "Temp Color Mix", min = 0, max = 1, def = 0.80 },
        { t = "num",  k = "emission_gain",  l = "Emission Gain", min = 0, max = 6, def = 1.8 },
        { t = "bool", k = "preserve_final", l = "Exact Clean Final", def = 1.0 },
        { t = "str",  k = "layout",         l = "Layout",        def = "horizontal_blocks", opts = REGION_LAYOUT_OPTS, adv = true },
        { t = "str",  k = "hidden_fill",    l = "Hidden Fill",   def = "transparent", opts = { { value = "transparent", label = "Transp" }, { value = "black", label = "Black" } }, adv = true },
        { t = "num",  k = "min_size",       l = "Min Size",      min = 2, max = 64,  def = 6,  suffix = " px", adv = true },
        { t = "num",  k = "max_size",       l = "Max Size",      min = 4, max = 160, def = 40, suffix = " px", adv = true },
        { t = "num",  k = "settle_frames",  l = "Settle Frames", min = 1, max = 30,  def = 6,  int = true, suffix = " f", adv = true },
        { t = "num",  k = "init_dx",        l = "Initial Offset X", min = -160, max = 160, def = 24, suffix = " px", adv = true },
        { t = "num",  k = "init_dy",        l = "Initial Offset Y", min = -160, max = 160, def = 4,  suffix = " px", adv = true },
        { t = "num",  k = "dup_prob",       l = "Echo Prob",     min = 0, max = 1,   def = 0.22, adv = true },
        { t = "num",  k = "dup_copies",     l = "Echo Copies",   min = 1, max = 6,   def = 2, int = true, adv = true },
    },
    transition = {
        { t = "str",  k = "transition_type",    l = "Transition Type", def = "digital_breakdown", opts = TRANSITION_TYPE_OPTS },
        { t = "num",  k = "progress",           l = "Progress",        min = 0, max = 1,     def = 0.5 },
        { t = "num",  k = "severity",           l = "Severity",        min = 0, max = 2,     def = 0.65 },
        { t = "num",  k = "direction_deg",      l = "Direction",       min = -180, max = 180, def = 0, suffix = "°", show_when = { k = "transition_type", v_in = { "packet_loss", "raster_collapse", "pixel_streaming", "frequency_dissolve" } } },
        { t = "str",  k = "handle_policy",      l = "Handle Policy",   def = "freeze", opts = { { value = "freeze", label = "Freeze" }, { value = "shorten", label = "Shorten" }, { value = "fade", label = "Fade" } }, adv = true },
        { t = "bool", k = "preserve_endpoints", l = "Exact Endpoints", def = 1.0, adv = true },
    },
    codec_experiment = {
        { t = "str",  k = "codec",        l = "Codec",        def = "mpeg4", opts = { { value = "mpeg4", label = "MPEG-4" }, { value = "mjpeg", label = "MJPEG" }, { value = "mpeg2video", label = "MPEG-2" } } },
        { t = "str",  k = "corrupt_mode", l = "Corrupt Mode", def = "drop_p_frames", opts = { { value = "drop_p_frames", label = "Drop P-Frames" }, { value = "packet_zero", label = "Packet Zero" }, { value = "bit_flip_payload", label = "Bit Flip" } } },
        { t = "num",  k = "corrupt_rate", l = "Corrupt Rate", min = 0.01, max = 0.85, def = 0.15 },
        { t = "num",  k = "max_seconds",  l = "Max Duration", min = 1, max = 30, def = 10, int = true, suffix = " s" },
        { t = "text", k = "source_path",  l = "Source Media Path", def = "", ph = "Path to clip (never overwritten)…" },
    },
}

-- ---------------------------------------------------------------------------
-- Catalog Fetch & Hex Color Helpers
-- ---------------------------------------------------------------------------

local function ensure_catalog(state)
    if GlitchInspector._catalog then
        return GlitchInspector._catalog
    end
    local cat = nil
    if state and state.bridge and state.bridge.glitch_command and not GlitchInspector._catalog_tried then
        GlitchInspector._catalog_tried = true
        local res = state.bridge:glitch_command({ op = "catalog" })
        if type(res) == "table" and (res.ok ~= false) and (res.presets or res.modules) then
            cat = res
        end
    end
    if not cat then
        local gpu_info = (state and state.bridge and state.bridge.get_gpu_info) and state.bridge:get_gpu_info() or {}
        cat = {
            presets = FALLBACK_PRESETS,
            modules = {},
            gpu_active = gpu_info.active == true or gpu_info.available == true,
            gpu_adapter = gpu_info.adapter or gpu_info.name or gpu_info.backend or "CPU",
        }
    end
    if not cat.presets or #cat.presets == 0 then
        cat.presets = FALLBACK_PRESETS
    end
    if GlitchInspector._catalog_tried then
        GlitchInspector._catalog = cat
    end
    return cat
end

local function hex_to_rgb(hex)
    local s = tostring(hex or "#24DDEB"):gsub("^#", "")
    if #s == 6 then
        local r = tonumber(s:sub(1, 2), 16) or 36
        local g = tonumber(s:sub(3, 4), 16) or 221
        local b = tonumber(s:sub(5, 6), 16) or 235
        return { r, g, b }
    end
    return { 36, 221, 235 }
end

local function rgb_to_hex(rgb)
    local r = math.max(0, math.min(255, math.floor((rgb[1] or 0) + 0.5)))
    local g = math.max(0, math.min(255, math.floor((rgb[2] or 0) + 0.5)))
    local b = math.max(0, math.min(255, math.floor((rgb[3] or 0) + 0.5)))
    return string.format("#%02X%02X%02X", r, g, b)
end

local function collect_field_source_opts(state, fx_ctx)
    local src_opts = { { value = 0, label = "Self Input (Current Buffer)" } }
    local comp_id = fx_ctx and fx_ctx.comp_id
    local owner_id = fx_ctx and fx_ctx.owner_id
    local owner_doc = nil
    if comp_id and comp_id ~= "" and state and state.nle and type(state.nle.compositions) == "table" then
        for _, c in ipairs(state.nle.compositions) do
            if c.comp_id == comp_id then owner_doc = c; break end
        end
    end
    owner_doc = owner_doc or (state and state.nle and state.nle.image_doc)
    local function walk(list)
        for _, ly in ipairs(list or {}) do
            if ly.id and ly.id ~= owner_id then
                local tag = ly.field_only and "[FLD] " or ""
                src_opts[#src_opts + 1] = {
                    value = ly.id,
                    label = tag .. tostring(ly.name or ("Layer " .. tostring(ly.id))) .. " (#" .. tostring(ly.id) .. ")",
                }
            end
            if ly.content and ly.content.type == "group" and type(ly.content.children) == "table" then
                walk(ly.content.children)
            end
        end
    end
    walk(owner_doc and owner_doc.layers or {})
    return src_opts
end

-- ---------------------------------------------------------------------------
-- Text Input Support (wired from main.lua love.textinput / love.keypressed)
-- ---------------------------------------------------------------------------

local function register_text_input(id, getter, setter)
    GlitchInspector._text_inputs[id] = { get = getter, set = setter }
end

function GlitchInspector.handle_text(t)
    local fid = UI.focused_input_id
    local entry = fid and GlitchInspector._text_inputs[fid]
    if not entry then return false end
    local cur = tostring(entry.get() or "")
    local nxt = UI.text_edit_insert(fid, cur, t)
    if nxt ~= cur then
        entry.set(nxt)
        return true, true
    end
    return true, false
end

function GlitchInspector.handle_key(key)
    local fid = UI.focused_input_id
    local entry = fid and GlitchInspector._text_inputs[fid]
    if not entry then return false end
    local cur = tostring(entry.get() or "")
    local nxt, handled, submitted, cancelled = UI.text_edit_key(fid, cur, key)
    local mutated = false
    if nxt ~= cur then
        entry.set(nxt)
        mutated = true
    end
    if submitted or cancelled then
        UI.focused_input_id = nil
        return true, mutated
    end
    return handled or true, mutated
end

-- ---------------------------------------------------------------------------
-- Sub-Renderers: Palette Swatches, Spatial Fields, Module Body
-- ---------------------------------------------------------------------------

local function draw_module_palette(m, fid, x, cy, w)
    if not PALETTE_KINDS[m.kind] then return cy, false end
    local dirty = false
    m.palette_srgb = m.palette_srgb or json.array({})
    local pkey = tostring(fid) .. ":" .. tostring(m.id)
    local uid = "glp_" .. tostring(fid) .. "_" .. tostring(m.id) .. "_"
    local sel = GlitchInspector._pal_sel[pkey]
    if sel and sel > #m.palette_srgb then sel = #m.palette_srgb; GlitchInspector._pal_sel[pkey] = sel end

    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print(UI.truncate(UI.fonts.xs, "Signal Palette (" .. tostring(#m.palette_srgb) .. "):", w), x, cy + 2)
    cy = cy + 16

    -- Swatch row + quick Add/Del
    local sw_x = x
    local sw_sz = 20
    for i = 1, math.min(8, #m.palette_srgb) do
        local rgb = hex_to_rgb(m.palette_srgb[i])
        if UI.color_swatch(uid .. "sw_" .. i, rgb, sw_x, cy, sw_sz, 18, sel == i, {
            tooltip = tostring(m.palette_srgb[i]) .. " — click to edit RGB",
        }) then
            GlitchInspector._pal_sel[pkey] = (sel == i) and nil or i
            sel = GlitchInspector._pal_sel[pkey]
        end
        sw_x = sw_x + sw_sz + 3
    end
    if UI.button(uid .. "add", "+", sw_x, cy, 20, 18, { ghost = true, disabled = #m.palette_srgb >= 8, font = UI.fonts.xs, align = "center", tooltip = "Add palette swatch" }) then
        m.palette_srgb[#m.palette_srgb + 1] = "#24DDEB"
        GlitchInspector._pal_sel[pkey] = #m.palette_srgb
        sel = #m.palette_srgb
        dirty = true
    end
    if sel and #m.palette_srgb > 1 then
        if UI.button(uid .. "del", "-", sw_x + 23, cy, 20, 18, { danger = true, font = UI.fonts.xs, align = "center", tooltip = "Remove selected swatch" }) then
            table.remove(m.palette_srgb, sel)
            GlitchInspector._pal_sel[pkey] = math.min(sel, #m.palette_srgb)
            sel = GlitchInspector._pal_sel[pkey]
            dirty = true
        end
    end
    cy = cy + 22

    -- Quick cyber palette chips (wrap 2x2 on narrow panels so labels never truncate)
    local q_cols = 4
    for _, rec in ipairs(QUICK_PALETTE_RECIPES) do
        if UI.button_width(rec.label, UI.fonts.xs, 8) > math.floor((w - 9) / 4) then
            q_cols = 2
            break
        end
    end
    local qw = math.floor((w - (q_cols - 1) * 3) / q_cols)
    for qi, rec in ipairs(QUICK_PALETTE_RECIPES) do
        local qcol = (qi - 1) % q_cols
        local qrow = math.floor((qi - 1) / q_cols)
        local qx = x + qcol * (qw + 3)
        local qy = cy + qrow * 21
        if UI.button(uid .. "q_" .. qi, rec.label, qx, qy, qw, 18, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Apply " .. rec.label .. " palette" }) then
            local cp = json.array({})
            for _, hex in ipairs(rec.colors) do cp[#cp + 1] = hex end
            m.palette_srgb = cp
            GlitchInspector._pal_sel[pkey] = nil
            sel = nil
            dirty = true
        end
    end
    cy = cy + math.ceil(#QUICK_PALETTE_RECIPES / q_cols) * 21 + 1

    -- Inline RGB editor when a swatch is clicked
    if sel and m.palette_srgb[sel] then
        local rgb = hex_to_rgb(m.palette_srgb[sel])
        local sl_h = UI.compact_spacing and 34 or 40
        local bh = 20 + sl_h * 3 + 4
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", x, cy, w, bh)
        UI.solid_rect_outline(x, cy, w, bh, UI.theme.accent or UI.theme.border_solid)
        local ex, ew, ey = x + 6, w - 12, cy + 4
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text)
        love.graphics.print("Swatch #" .. tostring(sel) .. "  " .. tostring(m.palette_srgb[sel]), ex, ey)
        ey = ey + 16
        local rv, rch, rh = UI.slider(uid .. "r", "Red", rgb[1], 0, 255, ex, ey, ew, { int = true })
        if rch then rgb[1] = rv; m.palette_srgb[sel] = rgb_to_hex(rgb); dirty = true end
        ey = ey + rh
        local gv, gch, gh = UI.slider(uid .. "g", "Green", rgb[2], 0, 255, ex, ey, ew, { int = true })
        if gch then rgb[2] = gv; m.palette_srgb[sel] = rgb_to_hex(rgb); dirty = true end
        ey = ey + gh
        local bv, bch, _ = UI.slider(uid .. "b", "Blue", rgb[3], 0, 255, ex, ey, ew, { int = true })
        if bch then rgb[3] = bv; m.palette_srgb[sel] = rgb_to_hex(rgb); dirty = true end
        cy = cy + bh + 4
    end

    return cy, dirty
end

local function draw_module_fields(m, fid, x, cy, w, state, fx_ctx)
    local dirty = false
    m.fields = m.fields or json.array({})
    local uid = "glf_" .. tostring(fid) .. "_" .. tostring(m.id) .. "_"
    local add_w = 64
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(#m.fields > 0 and (UI.theme.accent or UI.theme.text) or UI.theme.text_muted)
    love.graphics.print(UI.truncate(UI.fonts.xs, "Corruption Maps (" .. tostring(#m.fields) .. ")", math.max(20, w - add_w - 4)), x, cy + 2)
    if UI.button(uid .. "add", "+ Map", x + w - add_w, cy, add_w, 18, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Bind a spatial corruption map to this module" }) then
        m.fields[#m.fields + 1] = {
            param_id = "mask",
            source_layer_id = 0,
            channel = "luma",
            in_min = 0.0,
            in_max = 1.0,
            out_min = 0.0,
            out_max = 1.0,
            invert = false,
            strength = 1.0,
            combine = "multiply",
            address = "clamp",
            enabled = true,
        }
        dirty = true
    end
    cy = cy + 22

    if #m.fields == 0 then
        return cy, dirty
    end

    local src_opts = collect_field_source_opts(state, fx_ctx)
    for fi, fb in ipairs(m.fields) do
        local fuid = uid .. tostring(fi) .. "_"
        local en = (fb.enabled ~= false)
        if UI.button(fuid .. "en", en and "ON" or "OFF", x, cy, 32, 18, { active = en, ghost = not en, font = UI.fonts.xs, align = "center" }) then
            fb.enabled = not en
            dirty = true
        end
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, "-> " .. tostring(fb.param_id or "mask"), math.max(20, w - 62)), x + 36, cy + 2)
        if UI.button(fuid .. "rm", "×", x + w - 20, cy, 20, 18, { danger = true, font = UI.fonts.xs, align = "center" }) then
            table.remove(m.fields, fi)
            dirty = true
            break
        end
        cy = cy + 21

        local tp, tpch, tph = UI.select_list(fuid .. "tp", "Target", FIELD_TARGET_OPTS, fb.param_id or "mask", x, cy, w)
        if tpch then fb.param_id = tp; dirty = true end
        cy = cy + tph

        local sr, srch, srh = UI.select_list(fuid .. "sr", "Source Layer", src_opts, fb.source_layer_id or 0, x, cy, w)
        if srch then fb.source_layer_id = sr; dirty = true end
        cy = cy + srh

        -- Explicit missing-source warning!
        local src_id = tonumber(fb.source_layer_id) or 0
        if src_id > 0 then
            local found = false
            for _, opt in ipairs(src_opts) do
                if opt.value == src_id then found = true; break end
            end
            if not found then
                UI.set_color(UI.theme.warn_bg)
                love.graphics.rectangle("fill", x, cy, w, 22)
                UI.solid_rect_outline(x, cy, w, 22, UI.theme.warn)
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.warn)
                love.graphics.print(UI.truncate(UI.fonts.xs, "Missing source #" .. tostring(src_id), math.max(20, w - 68)), x + 4, cy + 4)
                if UI.button(fuid .. "fix", "Use Self", x + w - 62, cy + 2, 60, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    fb.source_layer_id = 0
                    dirty = true
                end
                cy = cy + 25
            end
        end

        local ch, chch, chh = UI.select_list(fuid .. "ch", "Channel", FIELD_CHAN_OPTS, fb.channel or "luma", x, cy, w)
        if chch then fb.channel = ch; dirty = true end
        cy = cy + chh

        local cm, cmch, cmh = UI.switcher(fuid .. "cm", "Combine", FIELD_COMBINE_OPTS, fb.combine or "multiply", x, cy, w)
        if cmch then fb.combine = cm; dirty = true end
        cy = cy + cmh

        local stv, stch, sth = UI.slider(fuid .. "st", "Strength", fb.strength ~= nil and fb.strength or 1.0, 0.0, 2.0, x, cy, w, { default = 1.0 })
        if stch then fb.strength = stv; dirty = true end
        cy = cy + sth

        local inv, invch, invh = UI.toggle(fuid .. "inv", "Invert Map", fb.invert == true, x, cy, w)
        if invch then fb.invert = inv; dirty = true end
        cy = cy + invh + 3
    end

    return cy, dirty
end

local function spec_visible(spec, m)
    local sw = spec and spec.show_when
    if not sw then return true end
    local cur = (m.string_params and m.string_params[sw.k]) or ""
    if cur == "" then
        local specs = MODULE_SPECS[m.kind] or {}
        for _, sp in ipairs(specs) do
            if sp.k == sw.k and sp.def then cur = sp.def; break end
        end
    end
    if sw.v ~= nil then return cur == sw.v end
    if sw.v_not ~= nil then return cur ~= sw.v_not end
    if type(sw.v_in) == "table" then
        for _, av in ipairs(sw.v_in) do
            if cur == av then return true end
        end
        return false
    end
    return true
end

-- Mirror pure control modules (`event_driver`, `failure_sequence`) directly onto the authoritative
-- `GlitchGroup` timing fields (`g.event_tracks`, `g.sequence_time_scale`, `g.sequence_reverse`)
-- so their Inspector controls are 100% live with zero dead sliders (`GLT-070`).
function GlitchInspector.sync_control_module(m, g)
    if type(m) ~= "table" or type(g) ~= "table" then return end
    m.params = m.params or json.object({})
    m.string_params = m.string_params or json.object({})
    if m.kind == "failure_sequence" then
        g.sequence_time_scale = tonumber(m.params.time_scale) or g.sequence_time_scale or 1.0
        g.sequence_reverse = ((tonumber(m.params.reverse) or 0) >= 0.5)
    elseif m.kind == "event_driver" then
        g.event_tracks = g.event_tracks or json.array({})
        local tid = "drv_" .. tostring(m.id or "evt")
        local tr = nil
        for _, t in ipairs(g.event_tracks) do
            if t.id == tid then tr = t; break end
        end
        if not tr then
            tr = {
                id = tid,
                name = tostring(m.name or "Glitch Events"),
                mode = "authored",
                enabled = true,
                solo = false,
                muted = false,
                overlap = "max",
                add_cap = 1.0,
                seed = ((g.seed or 4287) + (tonumber(m.seed_offset) or 0)) % 65535,
                interval_frames = 30,
                phase_frames = 0,
                probability = 0.25,
                min_duration = 1,
                max_duration = 6,
                default_attack = 1,
                default_release = 2,
                default_peak = 1.0,
                easing = "linear",
                cluster_children = 3,
                cluster_spread_frames = 8,
                bpm = 120.0,
                beats_per_trigger = 1.0,
                threshold = 0.45,
                hysteresis = 0.12,
                cooldown_frames = 4,
                events = json.array({}),
                bindings = json.array({}),
            }
            g.event_tracks[#g.event_tracks + 1] = tr
        end
        local trig = tostring(m.string_params.trigger or "one_shot")
        tr.mode = (trig == "one_shot") and "authored" or trig
        tr.overlap = tostring(m.string_params.overlap or "max")
        tr.interval_frames = math.max(1, math.floor((tonumber(m.params.period) or 30) + 0.5))
        tr.probability = tonumber(m.params.probability) or 0.25
        tr.default_attack = math.max(0, math.floor((tonumber(m.params.attack) or 1) + 0.5))
        tr.default_release = math.max(0, math.floor((tonumber(m.params.release) or 2) + 0.5))
        tr.default_peak = tonumber(m.params.peak) or 1.0
        local sf = math.max(0, math.floor((tonumber(m.params.start_frame) or 0) + 0.5))
        local du = math.max(1, math.floor((tonumber(m.params.duration) or 6) + 0.5))
        tr.min_duration = du
        tr.max_duration = du
        tr.events = tr.events or json.array({})
        if trig == "one_shot" or trig == "authored" then
            local ev = tr.events[1]
            if not ev then
                ev = {
                    id = tid .. "_ev1",
                    name = "Driver Burst",
                    start_frame = sf,
                    duration = du,
                    attack = math.min(tr.default_attack, math.max(0, du - 1)),
                    release = math.min(tr.default_release, math.max(0, du - 1)),
                    peak = tr.default_peak,
                    easing = "linear",
                    seed = tr.seed or 101,
                    muted = false,
                    color = json.array({ 36, 221, 235 }),
                    overrides = json.object({}),
                }
                tr.events[1] = ev
            else
                ev.start_frame = sf
                ev.duration = du
                ev.attack = math.min(tr.default_attack, math.max(0, du - 1))
                ev.release = math.min(tr.default_release, math.max(0, du - 1 - ev.attack))
                ev.peak = tr.default_peak
            end
        end
        tr.bindings = tr.bindings or json.array({})
        if #tr.bindings == 0 then
            for _, sm in ipairs(g.modules or {}) do
                if sm.id ~= m.id and sm.kind ~= "event_driver" and sm.kind ~= "failure_sequence" then
                    if not sm.event_binding or sm.event_binding == "" then
                        sm.event_binding = tid
                    end
                    if sm.event_binding == tid then
                        tr.bindings[#tr.bindings + 1] = {
                            module_id = sm.id,
                            property = "amount",
                            source = "energy",
                            combine = "replace",
                            out_min = 0.0,
                            out_max = 1.0,
                            weight = 1.0,
                            inactive_value = 0.0,
                        }
                    end
                end
            end
        end
    end
end

local function draw_spec_control(spec, m, g, fx, fid, x, cy, w, anim_slider)
    local dirty = false
    local mid = tostring(m.id)
    local uid = "glm_" .. tostring(fid) .. "_" .. mid .. "_" .. spec.k
    local path = "mod." .. mid .. "." .. spec.k
    if spec.t == "num" then
        local cur = m.params[spec.k]
        if cur == nil then cur = spec.def or 0.0 end
        local nv, ch, hh = anim_slider(uid, spec.l, path, cur, spec.min, spec.max, x, cy, w, {
            default = spec.def,
            int = spec.int == true,
            suffix = spec.suffix,
        })
        if ch then
            local val = spec.int and math.floor(nv + 0.5) or nv
            m.params[spec.k] = val
            -- Keep full-weight group macros in sync so direct module edits never fight a macro!
            if type(g) == "table" and type(g.macros) == "table" then
                for _, mac in ipairs(g.macros) do
                    if type(mac.targets) == "table" then
                        for _, t in ipairs(mac.targets) do
                            if t.module_id == m.id and t.param_id == spec.k and (tonumber(t.weight) or 1.0) >= 0.99 then
                                local lo, hi = tonumber(t.min_val) or 0.0, tonumber(t.max_val) or 1.0
                                if math.abs(hi - lo) > 1e-6 then
                                    local norm = math.max(0.0, math.min(1.0, (val - lo) / (hi - lo)))
                                    mac.value = norm
                                    if fx and fx.params then fx.params["macro_" .. tostring(mac.id)] = norm end
                                    for _, sib in ipairs(mac.targets) do
                                        if sib.module_id ~= m.id and (tonumber(sib.weight) or 1.0) >= 0.99 then
                                            local slo, shi = tonumber(sib.min_val) or 0.0, tonumber(sib.max_val) or 1.0
                                            local smap = slo + (shi - slo) * norm
                                            for _, tm in ipairs(g.modules or {}) do
                                                if tm.id == sib.module_id then
                                                    tm.params = tm.params or json.object({})
                                                    tm.params[sib.param_id] = smap
                                                    break
                                                end
                                            end
                                        end
                                    end
                                end
                            end
                        end
                    end
                end
            end
            dirty = true
        end
        cy = cy + hh
    elseif spec.t == "bool" then
        local cur_num = m.params[spec.k]
        if cur_num == nil then cur_num = spec.def or 0.0 end
        local bv, ch, hh = UI.toggle(uid, spec.l, cur_num >= 0.5, x, cy, w)
        if ch then
            m.params[spec.k] = bv and 1.0 or 0.0
            dirty = true
        end
        cy = cy + hh
    elseif spec.t == "str" then
        local cur = m.string_params[spec.k]
        if cur == nil or cur == "" then cur = spec.def or "" end
        local opts = spec.opts or {}
        if #opts <= 4 then
            local nv, ch, hh = UI.switcher(uid, spec.l, opts, cur, x, cy, w)
            if ch then m.string_params[spec.k] = nv; dirty = true end
            cy = cy + hh
        else
            local nv, ch, hh = UI.select_list(uid, spec.l, opts, cur, x, cy, w)
            if ch then m.string_params[spec.k] = nv; dirty = true end
            cy = cy + hh
        end
    elseif spec.t == "text" then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, spec.l, w), x, cy + 1)
        cy = cy + 15
        local cur = tostring(m.string_params[spec.k] or spec.def or "")
        register_text_input(uid, function() return m.string_params[spec.k] or "" end, function(nv) m.string_params[spec.k] = nv end)
        local _, cleared = UI.text_box(uid, cur, spec.ph or "", x, cy, w, 24, {
            font = UI.fonts.xs,
            on_change = function(nv)
                m.string_params[spec.k] = nv
                dirty = true
            end,
        })
        if cleared then
            m.string_params[spec.k] = ""
            dirty = true
        end
        cy = cy + 28
    end
    return cy, dirty
end

local function draw_module_body(m, g, fx, fx_ctx, x, cy, w, state, dispatch, anim_slider)
    local dirty = false
    local fid = fx.id
    local mid = tostring(m.id)
    local mkey = tostring(fid) .. ":" .. mid
    local uid = "glmb_" .. tostring(fid) .. "_" .. mid .. "_"

    m.params = m.params or json.object({})
    m.string_params = m.string_params or json.object({})

    -- Explicit Unknown Module Diagnostic Banner (`GLT-063`)
    if m.kind == "unknown" then
        local rk = tostring(m.unknown_kind_raw or "unknown")
        local msg = "Unsupported module '" .. rk .. "' (v" .. tostring(m.version or 1)
            .. ") preserved intact as disabled placeholder (GLT-063). Do not remove if round-tripping to newer Undithered builds."
        love.graphics.setFont(UI.fonts.xs)
        local _, lines = UI.fonts.xs:getWrap(msg, math.max(40, w - 12))
        local bh = math.max(32, #lines * (UI.fonts.xs:getHeight() + 2) + 12)
        UI.set_color(UI.theme.warn_bg)
        love.graphics.rectangle("fill", x, cy, w, bh)
        UI.solid_rect_outline(x, cy, w, bh, UI.theme.warn)
        UI.set_color(UI.theme.warn)
        love.graphics.printf(msg, x + 6, cy + 6, math.max(40, w - 12), "left")
        return cy + bh + 6, false
    end

    -- Keep pure control modules visually in sync with group timing fields
    if m.kind == "failure_sequence" then
        m.params.time_scale = g.sequence_time_scale or m.params.time_scale or 1.0
        m.params.reverse = g.sequence_reverse and 1.0 or 0.0
    end

    -- Essential mode-aware controls first
    local specs = MODULE_SPECS[m.kind] or {}
    local adv_count = 0
    local spec_dirty = false
    for _, sp in ipairs(specs) do
        if spec_visible(sp, m) then
            if sp.adv then
                adv_count = adv_count + 1
            else
                local ny, ch = draw_spec_control(sp, m, g, fx, fid, x, cy, w, anim_slider)
                cy = ny
                if ch then dirty = true; spec_dirty = true end
            end
        end
    end
    if spec_dirty and (m.kind == "event_driver" or m.kind == "failure_sequence") then
        GlitchInspector.sync_control_module(m, g)
    end

    -- Palette hex swatches for signal/emission modules
    local py, pch = draw_module_palette(m, fid, x, cy, w)
    cy = py
    if pch then dirty = true end

    -- Event Track binding selector
    local trk_opts = { { value = "", label = "None (Always / Manual)" } }
    local trk_exists = {}
    for _, tr in ipairs(g.event_tracks or {}) do
        trk_exists[tostring(tr.id)] = true
        trk_opts[#trk_opts + 1] = { value = tostring(tr.id), label = tostring(tr.name or tr.id) }
    end
    local cur_eb = tostring(m.event_binding or "")
    local neb, ebch, ebh = UI.select_list(uid .. "eb", "Event Track Binding", trk_opts, cur_eb, x, cy, w)
    if ebch then
        m.event_binding = (neb ~= "") and neb or nil
        dirty = true
    end
    cy = cy + ebh
    if cur_eb ~= "" and not trk_exists[cur_eb] then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.warn)
        love.graphics.print(UI.truncate(UI.fonts.xs, "! Missing track '" .. cur_eb .. "'", math.max(20, w - 54)), x, cy + 2)
        if UI.button(uid .. "eb_clr", "Clear", x + w - 48, cy, 48, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            m.event_binding = nil
            dirty = true
        end
        cy = cy + 21
    end

    -- Spatial corruption maps (`m.fields`)
    local fy, fch = draw_module_fields(m, fid, x, cy, w, state, fx_ctx)
    cy = fy
    if fch then dirty = true end

    -- Codec Lab offline run action directly inside `codec_experiment` module
    if m.kind == "codec_experiment" then
        if UI.button(uid .. "run_codec", "Run Offline Codec Lab Experiment", x, cy + 2, w, 24, {
            primary = true, font = UI.fonts.xs, align = "center",
            tooltip = "Runs bounded offline bitstream corruption on a temp copy (original source is never modified)",
        }) then
            dispatch("glitch.command", {
                op = "codec_experiment",
                comp_id = fx_ctx.comp_id,
                clip_id = fx_ctx.clip_id,
                scope = fx_ctx.scope,
                owner_id = fx_ctx.owner_id or 0,
                effect_id = fx.id,
                module_id = m.id,
                codec = m.string_params.codec or "mpeg4",
                corrupt_mode = m.string_params.corrupt_mode or "drop_p_frames",
                source_path = m.string_params.source_path or "",
                corrupt_rate = m.params.corrupt_rate or 0.15,
                max_seconds = m.params.max_seconds or 10.0,
            })
        end
        cy = cy + 30
    end

    -- Per-module collapsible Advanced controls (+ common hold_frames/feather/random_mode/sampling/edge/seed_offset)
    local total_adv = adv_count + 6
    local show_adv = GlitchInspector._mod_advanced[mkey] == true
    local adv_lbl = (show_adv and "▾ Hide Advanced" or ("▸ Advanced (+" .. tostring(total_adv) .. ")"))
    if UI.button(uid .. "adv_tog", adv_lbl, x, cy + 2, w, 20, { ghost = true, active = show_adv, font = UI.fonts.xs, align = "center" }) then
        GlitchInspector._mod_advanced[mkey] = not show_adv
        show_adv = not show_adv
    end
    cy = cy + 25

    if show_adv then
        local adv_spec_dirty = false
        for _, sp in ipairs(specs) do
            if sp.adv and spec_visible(sp, m) then
                local ny, ch = draw_spec_control(sp, m, g, fx, fid, x, cy, w, anim_slider)
                cy = ny
                if ch then dirty = true; adv_spec_dirty = true end
            end
        end
        if adv_spec_dirty and (m.kind == "event_driver" or m.kind == "failure_sequence") then
            GlitchInspector.sync_control_module(m, g)
        end

        -- Common module execution parameters (§2.3)
        UI.dotted_hline(x, cy + 1, w)
        cy = cy + 6
        local rm, rmch, rmh = UI.switcher(uid .. "rmode", "Random Cadence", RANDOM_MODE_OPTS, m.string_params.random_mode or "event", x, cy, w)
        if rmch then m.string_params.random_mode = rm; dirty = true end
        cy = cy + rmh

        local hf, hfch, hfh = anim_slider(uid .. "hold", "Hold Frames", "mod." .. mid .. ".hold_frames", m.params.hold_frames or 2.0, 1, 60, x, cy, w, { int = true, default = 2, suffix = " f" })
        if hfch then m.params.hold_frames = math.floor(hf + 0.5); dirty = true end
        cy = cy + hfh

        local fe, fech, feh = anim_slider(uid .. "feath", "Edge Feather", "mod." .. mid .. ".feather", m.params.feather or 0.0, 0, 32, x, cy, w, { default = 0.0, suffix = " px" })
        if fech then m.params.feather = fe; dirty = true end
        cy = cy + feh

        local spc, spch, sph = UI.switcher(uid .. "spc", "Coord Space", SPACE_OPTS, m.string_params.space or "layer", x, cy, w)
        if spch then m.string_params.space = spc; dirty = true end
        cy = cy + sph

        local smp, smpch, smph = UI.switcher(uid .. "smp", "Sampling", SAMPLING_OPTS, m.string_params.sampling or "nearest", x, cy, w)
        if smpch then m.string_params.sampling = smp; dirty = true end
        cy = cy + smph

        local edg, edgch, edgh = UI.switcher(uid .. "edg", "Edge Policy", EDGE_MODE_OPTS, m.string_params.edge_mode or "clamp", x, cy, w)
        if edgch then m.string_params.edge_mode = edg; dirty = true end
        cy = cy + edgh

        local so, soch, soh = UI.slider(uid .. "soff", "Seed Offset", m.seed_offset or 0, 0, 9999, x, cy, w, { int = true, default = 0 })
        if soch then m.seed_offset = math.floor(so + 0.5); dirty = true end
        cy = cy + soh
    end

    return cy, dirty
end

-- ---------------------------------------------------------------------------
-- Sub-Renderers: Event Tracks & Failure Sequence
-- ---------------------------------------------------------------------------

local function draw_event_tracks_section(g, fx, fx_ctx, x, cy, w, state, dispatch)
    local dirty = false
    local fid = fx.id
    g.event_tracks = g.event_tracks or json.array({})
    local skey = tostring(fid) .. ":events"
    if GlitchInspector._sections[skey] == nil then
        GlitchInspector._sections[skey] = (#g.event_tracks > 0)
    end
    local exp, hh = UI.group_header("gl_sec_evt_" .. tostring(fid), "Event Timing (" .. tostring(#g.event_tracks) .. ")", GlitchInspector._sections[skey], x, cy, w)
    GlitchInspector._sections[skey] = exp
    cy = cy + hh
    if not exp then return cy, false end

    local uid = "gle_" .. tostring(fid) .. "_"
    if UI.button(uid .. "add_tr", "+ Add Event Track", x, cy, w, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        local tid = alloc_unique_id("track", g.event_tracks)
        local ntr = {
            id = tid,
            name = "Track " .. tostring(#g.event_tracks + 1),
            mode = "authored",
            enabled = true,
            solo = false,
            muted = false,
            overlap = "max",
            add_cap = 1.0,
            seed = ((g.seed or 4287) + #g.event_tracks * 37) % 65535,
            interval_frames = 24,
            phase_frames = 0,
            probability = 0.35,
            min_duration = 1,
            max_duration = 6,
            default_attack = 1,
            default_release = 2,
            default_peak = 1.0,
            easing = "linear",
            cluster_children = 3,
            cluster_spread_frames = 8,
            bpm = 120.0,
            beats_per_trigger = 1.0,
            threshold = 0.45,
            hysteresis = 0.12,
            cooldown_frames = 4,
            events = json.array({}),
            bindings = json.array({}),
        }
        g.event_tracks[#g.event_tracks + 1] = ntr
        GlitchInspector._trk_expanded[tostring(fid) .. ":" .. tid] = true
        dirty = true
    end
    cy = cy + 26

    local cur_f = (state and state.status and state.status.current_frame) or (g.preview_ref_frame or 0)
    local total_f = (state and state.status and (state.status.nle_total_frames or state.status.active_comp_frames)) or 150

    for ti, tr in ipairs(g.event_tracks) do
        tr.events = tr.events or json.array({})
        tr.bindings = tr.bindings or json.array({})
        local tkey = tostring(fid) .. ":" .. tostring(tr.id or ti)
        local tuid = uid .. tostring(ti) .. "_"
        local texp = GlitchInspector._trk_expanded[tkey] == true

        -- Track header row
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", x, cy, w, 24)
        UI.dotted_rect(x, cy, w, 24)

        local rm_w, m_w, s_w, on_w = 18, 18, 18, 28
        local right_x = x + w - 3
        local rm_x = right_x - rm_w
        local m_x  = rm_x - m_w - 2
        local s_x  = m_x - s_w - 2
        local on_x = s_x - on_w - 2

        local hov_hdr = UI.in_rect(x, cy, math.max(20, on_x - x - 2), 24) and UI.active_id == nil
        if hov_hdr and UI.pressed then
            GlitchInspector._trk_expanded[tkey] = not texp
            texp = not texp
        end
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(tr.enabled ~= false and UI.theme.text or UI.theme.text_muted)
        local tlbl = (texp and "▾ " or "▸ ") .. tostring(tr.name or tr.id) .. " [" .. tostring(tr.mode or "authored") .. " · " .. tostring(#tr.events) .. "]"
        love.graphics.print(UI.truncate(UI.fonts.xs, tlbl, math.max(20, on_x - x - 6)), x + 4, cy + 5)

        if UI.button(tuid .. "en", tr.enabled ~= false and "ON" or "OFF", on_x, cy + 3, on_w, 18, { active = tr.enabled ~= false, ghost = tr.enabled == false, font = UI.fonts.xs, align = "center" }) then
            tr.enabled = not (tr.enabled ~= false); dirty = true
        end
        if UI.button(tuid .. "s", "S", s_x, cy + 3, s_w, 18, { active = tr.solo == true, ghost = not tr.solo, font = UI.fonts.xs, align = "center", tooltip = "Solo track" }) then
            tr.solo = not (tr.solo == true); dirty = true
        end
        if UI.button(tuid .. "m", "M", m_x, cy + 3, m_w, 18, { danger = tr.muted == true, ghost = not tr.muted, font = UI.fonts.xs, align = "center", tooltip = "Mute track" }) then
            tr.muted = not (tr.muted == true); dirty = true
        end
        if UI.button(tuid .. "rm", "×", rm_x, cy + 3, rm_w, 18, { danger = true, font = UI.fonts.xs, align = "center", tooltip = "Remove event track" }) then
            table.remove(g.event_tracks, ti)
            dirty = true
            break
        end
        cy = cy + 27

        if texp then
            local ix, iw = x + 6, math.max(40, w - 6)
            local nmd, mdch, mdh = UI.select_list(tuid .. "mode", "Trigger Mode", TRIGGER_MODE_OPTS, tr.mode or "authored", ix, cy, iw)
            if mdch then tr.mode = nmd; dirty = true end
            cy = cy + mdh

            local ov, ovch, ovh = UI.switcher(tuid .. "ov", "Overlap", OVERLAP_OPTS, tr.overlap or "max", ix, cy, iw)
            if ovch then tr.overlap = ov; dirty = true end
            cy = cy + ovh

            -- Mode-specific procedural controls
            local md = tr.mode or "authored"
            if md == "periodic" or md == "random" or md == "cluster" then
                local iv, ivch, ivh = UI.slider(tuid .. "iv", "Interval", tr.interval_frames or 24, 1, 240, ix, cy, iw, { int = true, default = 24, suffix = " f" })
                if ivch then tr.interval_frames = math.floor(iv + 0.5); dirty = true end
                cy = cy + ivh
                local ph, phch, phh = UI.slider(tuid .. "ph", "Phase Offset", tr.phase_frames or 0, -120, 120, ix, cy, iw, { int = true, default = 0, suffix = " f" })
                if phch then tr.phase_frames = math.floor(ph + 0.5); dirty = true end
                cy = cy + phh
            end
            if md == "random" or md == "cluster" then
                local pr, prch, prh = UI.slider(tuid .. "pr", "Probability", tr.probability or 0.35, 0, 1, ix, cy, iw, { default = 0.35 })
                if prch then tr.probability = pr; dirty = true end
                cy = cy + prh
                local md1, md1ch, md1h = UI.slider(tuid .. "d1", "Min Dur", tr.min_duration or 1, 1, 60, ix, cy, iw, { int = true, default = 1, suffix = " f" })
                if md1ch then tr.min_duration = math.floor(md1 + 0.5); tr.max_duration = math.max(tr.min_duration, tr.max_duration or 6); dirty = true end
                cy = cy + md1h
                local md2, md2ch, md2h = UI.slider(tuid .. "d2", "Max Dur", tr.max_duration or 6, 1, 120, ix, cy, iw, { int = true, default = 6, suffix = " f" })
                if md2ch then tr.max_duration = math.max(tr.min_duration or 1, math.floor(md2 + 0.5)); dirty = true end
                cy = cy + md2h
            end
            if md == "cluster" then
                local cc, ccch, cch = UI.slider(tuid .. "cc", "Cluster Children", tr.cluster_children or 3, 1, 16, ix, cy, iw, { int = true, default = 3 })
                if ccch then tr.cluster_children = math.floor(cc + 0.5); dirty = true end
                cy = cy + cch
                local cs, csch, csh = UI.slider(tuid .. "cs", "Cluster Spread", tr.cluster_spread_frames or 8, 1, 60, ix, cy, iw, { int = true, default = 8, suffix = " f" })
                if csch then tr.cluster_spread_frames = math.floor(cs + 0.5); dirty = true end
                cy = cy + csh
            elseif md == "bpm_beat" then
                local bp, bpch, bph = UI.slider(tuid .. "bp", "BPM", tr.bpm or 120, 20, 240, ix, cy, iw, { default = 120 })
                if bpch then tr.bpm = bp; dirty = true end
                cy = cy + bph
                local bt, btch, bth = UI.slider(tuid .. "bt", "Beats / Trigger", tr.beats_per_trigger or 1.0, 0.25, 8.0, ix, cy, iw, { default = 1.0 })
                if btch then tr.beats_per_trigger = bt; dirty = true end
                cy = cy + bth
            elseif md == "audio_transient" or md == "threshold_motion" then
                local th, thch, thh = UI.slider(tuid .. "th", "Threshold", tr.threshold or 0.45, 0.05, 1.0, ix, cy, iw, { default = 0.45 })
                if thch then tr.threshold = th; dirty = true end
                cy = cy + thh
                local hy, hych, hyh = UI.slider(tuid .. "hy", "Hysteresis", tr.hysteresis or 0.12, 0.0, 0.5, ix, cy, iw, { default = 0.12 })
                if hych then tr.hysteresis = hy; dirty = true end
                cy = cy + hyh
                local cd, cdch, cdh = UI.slider(tuid .. "cd", "Cooldown", tr.cooldown_frames or 4, 1, 60, ix, cy, iw, { int = true, default = 4, suffix = " f" })
                if cdch then tr.cooldown_frames = math.floor(cd + 0.5); dirty = true end
                cy = cy + cdh
            end

            -- Bake Procedural -> Authored button + Add Event button
            local half_w = math.floor((iw - 4) * 0.5)
            if UI.button(tuid .. "add_ev", "+ Add Event", ix, cy, half_w, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                local eid = alloc_unique_id("evt", tr.events)
                tr.events[#tr.events + 1] = {
                    id = eid,
                    name = "Burst @" .. tostring(math.floor(cur_f)),
                    start_frame = math.floor(cur_f),
                    duration = 6,
                    attack = 1,
                    release = 2,
                    peak = 1.0,
                    easing = tr.easing or "linear",
                    seed = ((tr.seed or 101) + #tr.events * 17) % 65535,
                    muted = false,
                    color = json.array({ 36, 221, 235 }),
                    overrides = json.object({}),
                }
                GlitchInspector._evt_expanded[tkey .. ":" .. eid] = true
                dirty = true
            end
            local bake_lbl = UI.fit_label(UI.fonts.xs, iw - half_w - 8, "Bake -> Authored", "Bake Authored", "Bake")
            if UI.button(tuid .. "bake", bake_lbl, ix + half_w + 4, cy, iw - half_w - 4, 22, {
                ghost = (md == "authored"), active = (md ~= "authored"), font = UI.fonts.xs, align = "center",
                tooltip = "Bake procedural / beat / audio triggers into explicit editable Authored events",
            }) then
                dispatch("glitch.bake_events", {
                    comp_id = fx_ctx.comp_id,
                    clip_id = fx_ctx.clip_id,
                    scope = fx_ctx.scope,
                    owner_id = fx_ctx.owner_id or 0,
                    effect_id = fx.id,
                    track_id = tr.id,
                    start_frame = 0,
                    end_frame = math.max(30, math.floor(total_f)),
                })
            end
            cy = cy + 26

            -- Per-event list & inline editors
            for ei, ev in ipairs(tr.events) do
                local ekey = tkey .. ":" .. tostring(ev.id or ei)
                local euid = tuid .. "ev" .. tostring(ei) .. "_"
                local eexp = GlitchInspector._evt_expanded[ekey] == true

                UI.set_color(UI.theme.surface)
                love.graphics.rectangle("fill", ix, cy, iw, 20)
                UI.dotted_rect(ix, cy, iw, 20)
                local ehov = UI.in_rect(ix, cy, math.max(16, iw - 42), 20) and UI.active_id == nil
                if ehov and UI.pressed then
                    GlitchInspector._evt_expanded[ekey] = not eexp
                    eexp = not eexp
                end
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(ev.muted and UI.theme.text_muted or UI.theme.text)
                local elbl = string.format("%sf%d (%df · %.2f) %s", eexp and "▾ " or "▸ ", math.floor(ev.start_frame or 0), math.floor(ev.duration or 1), ev.peak or 1.0, tostring(ev.name or ev.id))
                love.graphics.print(UI.truncate(UI.fonts.xs, elbl, math.max(20, iw - 46)), ix + 4, cy + 3)

                if UI.button(euid .. "m", "M", ix + iw - 38, cy + 1, 18, 18, { danger = ev.muted == true, ghost = not ev.muted, font = UI.fonts.xs, align = "center" }) then
                    ev.muted = not (ev.muted == true); dirty = true
                end
                if UI.button(euid .. "rm", "×", ix + iw - 18, cy + 1, 18, 18, { danger = true, font = UI.fonts.xs, align = "center" }) then
                    table.remove(tr.events, ei)
                    dirty = true
                    break
                end
                cy = cy + 22

                if eexp then
                    local ex, ew = ix + 4, math.max(36, iw - 4)
                    local sf, sfch, sfh = UI.slider(euid .. "sf", "Start Frame", ev.start_frame or 0, 0, math.max(300, total_f), ex, cy, ew, { int = true, default = 0, suffix = " f" })
                    if sfch then ev.start_frame = math.floor(sf + 0.5); dirty = true end
                    cy = cy + sfh

                    local du, duch, duh = UI.slider(euid .. "du", "Duration", math.max(1, ev.duration or 1), 1, 120, ex, cy, ew, { int = true, default = 6, suffix = " f" })
                    if duch then
                        ev.duration = math.max(1, math.floor(du + 0.5))
                        local max_ar = math.max(0, ev.duration - 1)
                        if (ev.attack or 0) > max_ar then ev.attack = max_ar end
                        if (ev.release or 0) > max_ar - (ev.attack or 0) then ev.release = math.max(0, max_ar - (ev.attack or 0)) end
                        dirty = true
                    end
                    cy = cy + duh

                    local max_ar = math.max(0, (ev.duration or 1) - 1)
                    if max_ar > 0 then
                        local at, atch, ath = UI.slider(euid .. "at", "Attack", ev.attack or 0, 0, max_ar, ex, cy, ew, { int = true, default = 0, suffix = " f" })
                        if atch then ev.attack = math.floor(at + 0.5); dirty = true end
                        cy = cy + ath
                        local rl, rlch, rlh = UI.slider(euid .. "rl", "Release", ev.release or 0, 0, max_ar, ex, cy, ew, { int = true, default = 0, suffix = " f" })
                        if rlch then ev.release = math.floor(rl + 0.5); dirty = true end
                        cy = cy + rlh
                    end

                    local pk, pkch, pkh = UI.slider(euid .. "pk", "Peak", ev.peak or 1.0, 0.0, 2.0, ex, cy, ew, { default = 1.0 })
                    if pkch then ev.peak = pk; dirty = true end
                    cy = cy + pkh

                    local ea, each, eah = UI.switcher(euid .. "ea", "Easing", EASING_OPTS, ev.easing or "linear", ex, cy, ew)
                    if each then ev.easing = ea; dirty = true end
                    cy = cy + eah + 2
                end
            end
            cy = cy + 4
        end
    end

    return cy, dirty
end

local function draw_failure_sequence_section(g, fx, x, cy, w)
    local dirty = false
    local fid = fx.id
    g.failure_stages = g.failure_stages or json.array({})
    local skey = tostring(fid) .. ":sequence"
    if GlitchInspector._sections[skey] == nil then
        GlitchInspector._sections[skey] = (#g.failure_stages > 0 or g.timing_mode == "sequence")
    end
    local exp, hh = UI.group_header("gl_sec_seq_" .. tostring(fid), "Failure Sequence (" .. tostring(#g.failure_stages) .. ")", GlitchInspector._sections[skey], x, cy, w)
    GlitchInspector._sections[skey] = exp
    cy = cy + hh
    if not exp then return cy, false end

    local uid = "gls_" .. tostring(fid) .. "_"
    local rv, rvch, rvh = UI.toggle(uid .. "rev", "Reverse Sequence", g.sequence_reverse == true, x, cy, w)
    if rvch then g.sequence_reverse = rv; dirty = true end
    cy = cy + rvh

    local ts, tsch, tsh = UI.slider(uid .. "ts", "Time Scale", g.sequence_time_scale or 1.0, 0.1, 4.0, x, cy, w, { default = 1.0, suffix = "x" })
    if tsch then g.sequence_time_scale = ts; dirty = true end
    cy = cy + tsh

    local sf, sfch, sfh = UI.slider(uid .. "sf", "Sequence Start", g.sequence_start_frame or 0, 0, 300, x, cy, w, { int = true, default = 0, suffix = " f" })
    if sfch then g.sequence_start_frame = math.floor(sf + 0.5); dirty = true end
    cy = cy + sfh

    local lp, lpch, lph = UI.slider(uid .. "lp", "Loop Period (0=Off)", g.loop_period_frames or 0, 0, 600, x, cy, w, { int = true, default = 0, suffix = " f" })
    if lpch then g.loop_period_frames = math.floor(lp + 0.5); dirty = true end
    cy = cy + lph

    if UI.button(uid .. "add", "+ Add Failure Stage", x, cy, w, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        local sid = alloc_unique_id("stage", g.failure_stages)
        g.failure_stages[#g.failure_stages + 1] = {
            id = sid,
            name = "Stage " .. tostring(#g.failure_stages + 1),
            duration_frames = 6,
            source_visibility_start = 1.0,
            source_visibility_end = 1.0,
            injected_gain_start = 0.0,
            injected_gain_end = 0.8,
            coverage_start = 0.0,
            coverage_end = 0.6,
            stream_collapse_start = 0.0,
            stream_collapse_end = 0.0,
            dropout_start = 0.0,
            dropout_end = 0.0,
            residual_gain_start = 0.0,
            residual_gain_end = 0.0,
            hud_visibility = 1.0,
            glare_gain = 0.25,
            reset_temporal = false,
            curve = "linear",
        }
        GlitchInspector._stg_expanded[tostring(fid) .. ":" .. sid] = true
        dirty = true
    end
    cy = cy + 26

    for si, stg in ipairs(g.failure_stages) do
        local stkey = tostring(fid) .. ":" .. tostring(stg.id or si)
        local suid = uid .. tostring(si) .. "_"
        local sexp = GlitchInspector._stg_expanded[stkey] == true

        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", x, cy, w, 22)
        UI.dotted_rect(x, cy, w, 22)
        local shov = UI.in_rect(x, cy, math.max(16, w - 60), 22) and UI.active_id == nil
        if shov and UI.pressed then
            GlitchInspector._stg_expanded[stkey] = not sexp
            sexp = not sexp
        end
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text)
        local slbl = string.format("%s#%d %s (%df)", sexp and "▾ " or "▸ ", si, tostring(stg.name or stg.id), math.floor(stg.duration_frames or 1))
        love.graphics.print(UI.truncate(UI.fonts.xs, slbl, math.max(20, w - 62)), x + 4, cy + 4)

        if UI.button(suid .. "up", "↑", x + w - 58, cy + 2, 18, 18, { ghost = true, disabled = si <= 1, font = UI.fonts.xs, align = "center" }) and si > 1 then
            g.failure_stages[si], g.failure_stages[si - 1] = g.failure_stages[si - 1], g.failure_stages[si]
            dirty = true
        end
        if UI.button(suid .. "dn", "↓", x + w - 38, cy + 2, 18, 18, { ghost = true, disabled = si >= #g.failure_stages, font = UI.fonts.xs, align = "center" }) and si < #g.failure_stages then
            g.failure_stages[si], g.failure_stages[si + 1] = g.failure_stages[si + 1], g.failure_stages[si]
            dirty = true
        end
        if UI.button(suid .. "rm", "×", x + w - 18, cy + 2, 18, 18, { danger = true, font = UI.fonts.xs, align = "center" }) then
            table.remove(g.failure_stages, si)
            dirty = true
            break
        end
        cy = cy + 24

        if sexp then
            local ix, iw = x + 6, math.max(36, w - 6)
            local du, duch, duh = UI.slider(suid .. "du", "Duration", math.max(1, stg.duration_frames or 1), 1, 120, ix, cy, iw, { int = true, default = 6, suffix = " f" })
            if duch then stg.duration_frames = math.max(1, math.floor(du + 0.5)); dirty = true end
            cy = cy + duh

            local cv, cvch, cvh = UI.switcher(suid .. "cv", "Curve", STAGE_CURVE_OPTS, stg.curve or "linear", ix, cy, iw)
            if cvch then stg.curve = cv; dirty = true end
            cy = cy + cvh

            local fields_se = {
                { "source_visibility", "Source Vis" },
                { "injected_gain",     "Inject Gain" },
                { "coverage",          "Coverage" },
                { "stream_collapse",   "Collapse" },
                { "dropout",           "Dropout" },
                { "residual_gain",     "Residual" },
            }
            local half_w = math.floor((iw - 4) * 0.5)
            for _, pair in ipairs(fields_se) do
                local k0 = pair[1] .. "_start"
                local k1 = pair[1] .. "_end"
                local v0, c0, h0 = UI.slider(suid .. k0, pair[2] .. " 0", stg[k0] or 0.0, 0.0, 1.0, ix, cy, half_w, {})
                if c0 then stg[k0] = v0; dirty = true end
                local v1, c1, h1 = UI.slider(suid .. k1, "-> 1", stg[k1] or 0.0, 0.0, 1.0, ix + half_w + 4, cy, iw - half_w - 4, {})
                if c1 then stg[k1] = v1; dirty = true end
                cy = cy + math.max(h0, h1)
            end
            local rt, rtch, rth = UI.toggle(suid .. "rst", "Reset Temporal History", stg.reset_temporal == true, ix, cy, iw)
            if rtch then stg.reset_temporal = rt; dirty = true end
            cy = cy + rth + 4
        end
    end

    return cy, dirty
end

-- ---------------------------------------------------------------------------
-- Main Entry: GlitchInspector.draw(...)
-- ---------------------------------------------------------------------------

function GlitchInspector.draw(fx, fx_ctx, x, cy, w, state, dispatch, anim_slider, open_prop_driver)
    local dirty = false
    local fid = fx.id
    local uid = "gl_" .. tostring(fid) .. "_"
    local cat = ensure_catalog(state)

    if type(fx.glitch_group) ~= "table" then
        fx.glitch_group = GlitchInspector.make_default_group()
        dirty = true
    end
    local g = fx.glitch_group
    g.modules = g.modules or json.array({})
    g.event_tracks = g.event_tracks or json.array({})
    g.failure_stages = g.failure_stages or json.array({})
    g.macros = g.macros or json.array({})
    fx.params = fx.params or json.object({})

    -- 1. HEADER: Preset Selector (all 28 presets), Master Mix, Seed, Clock, Timing, Preview Flash Cap, Image Frame Scrubber
    local preset_opts = {}
    local active_preset_meta = nil
    for _, pr in ipairs(cat.presets or FALLBACK_PRESETS) do
        local sub = pr.flash_warning and "[FLASH]" or (pr.category or "")
        preset_opts[#preset_opts + 1] = { value = pr.id, label = pr.name or pr.id, sub = sub }
        if pr.id == g.preset_id then
            active_preset_meta = pr
        end
    end
    local np, pch, ph = UI.select_list(uid .. "preset", "Glitch Preset (28 Built-In)", preset_opts, g.preset_id or "cybernetic_interference", x, cy, w)
    if pch then
        local picked_name = np
        for _, opt in ipairs(preset_opts) do
            if opt.value == np then picked_name = opt.label; break end
        end
        local res = dispatch("glitch.apply_preset", {
            comp_id = fx_ctx.comp_id,
            clip_id = fx_ctx.clip_id,
            scope = fx_ctx.scope,
            owner_id = fx_ctx.owner_id or 0,
            effect_id = fx.id,
            preset_id = np,
            preset_name = picked_name,
        })
        if not (type(res) == "table" and res.ok == true) then
            g.preset_id = np
            dirty = true
        end
    end
    cy = cy + ph + 2
    if g.preset_id and g.preset_id ~= "" and #(g.event_tracks or {}) == 0 and #(g.failure_stages or {}) == 0 then
        if UI.button(uid .. "load_tim", "Load Preset Burst / Failure Timing", x, cy, w, 20, {
            ghost = true, font = UI.fonts.xs, align = "center",
            tooltip = "Optionally load this preset's built-in burst events & failure sequence (off by default so effects stay continuous)",
        }) then
            dispatch("glitch.apply_preset", {
                comp_id = fx_ctx.comp_id,
                clip_id = fx_ctx.clip_id,
                scope = fx_ctx.scope,
                owner_id = fx_ctx.owner_id or 0,
                effect_id = fx.id,
                preset_id = g.preset_id,
                preset_name = (active_preset_meta and active_preset_meta.name) or g.preset_id,
                keep_timing = true,
            })
        end
        cy = cy + 24
    end

    -- Master Mix (animatable with [◇]/[f] targeting "master_mix")
    local mm, mmch, mmh = anim_slider(uid .. "mmix", "Master Mix", "master_mix", g.master_mix ~= nil and g.master_mix or 1.0, 0.0, 1.0, x, cy, w, { default = 1.0 })
    if mmch then
        g.master_mix = mm
        fx.params.master_mix = mm
        dirty = true
    end
    cy = cy + mmh

    -- Seed row: label + [-1] [+1] [Reseed]
    local seed_v = math.floor(tonumber(g.seed) or 4287)
    local btn_re = 52
    local btn_st = 26
    local sx_r = x + w
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print(UI.truncate(UI.fonts.xs, "Seed: " .. tostring(seed_v), math.max(32, w - btn_re - btn_st * 2 - 10)), x, cy + 4)
    if UI.button(uid .. "sd_dec", "-1", sx_r - btn_re - btn_st * 2 - 6, cy, btn_st, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Decrement seed by 1" }) then
        g.seed = math.max(0, seed_v - 1); fx.params.seed = g.seed; dirty = true
    end
    if UI.button(uid .. "sd_inc", "+1", sx_r - btn_re - btn_st - 3, cy, btn_st, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Increment seed by 1" }) then
        g.seed = (seed_v + 1) % 1000000; fx.params.seed = g.seed; dirty = true
    end
    if UI.button(uid .. "sd_rnd", "Reseed", sx_r - btn_re, cy, btn_re, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Deterministic new seed" }) then
        g.seed = ((seed_v * 1103515245 + 12345) % 999983) + 1
        fx.params.seed = g.seed
        dirty = true
    end
    cy = cy + 25

    -- Clock & Timing mode switchers
    local ck, ckch, ckh = UI.switcher(uid .. "clk", "Clock", CLOCK_OPTS, g.clock or "source", x, cy, w)
    if ckch then g.clock = ck; dirty = true end
    cy = cy + ckh

    local tm, tmch, tmh = UI.switcher(uid .. "tmd", "Timing", TIMING_OPTS, g.timing_mode or "manual", x, cy, w)
    if tmch then g.timing_mode = tm; dirty = true end
    cy = cy + tmh

    -- Preview Flash Cap toggle (never alters final export!)
    local pfa, pfach, pfah = UI.toggle(uid .. "pfa", "Preview Flash Cap (Safe View)", g.preview_flash_attenuate == true, x, cy, w, {
        tooltip = "Attenuates peak luminance in interactive preview ONLY — NEVER alters final export!",
    })
    if pfach then g.preview_flash_attenuate = pfa; dirty = true end
    cy = cy + pfah
    if g.preview_flash_attenuate then
        local pfc, pfcch, pfch = UI.slider(uid .. "pfc", "Preview Cap (HDR)", g.preview_flash_cap or 1.5, 0.5, 4.0, x, cy, w, { default = 1.5 })
        if pfcch then g.preview_flash_cap = pfc; dirty = true end
        cy = cy + pfch
    end

    -- Image-mode Preview Frame Scrubber (-1..125) so clean pre-event (-1) & timed presets can be inspected cleanly
    if state and state.workspace_tab ~= "video" then
        local prf, prfch, prfh = UI.slider(uid .. "prf", "Preview Frame (Image)", g.preview_ref_frame or 0, -1, 125, x, cy, w, {
            int = true, default = 0, suffix = " f",
            tooltip = "Scrub timed glitch presets (Events/Sequence) inside Image workspace (-1 = clean pre-event)",
        })
        if prfch then g.preview_ref_frame = math.floor(prf + 0.5); dirty = true end
        cy = cy + prfh

        local pframes = active_preset_meta and active_preset_meta.preview_frames
        if type(pframes) == "table" and #pframes >= 3 then
            local bw3 = math.floor((w - 6) / 3)
            local labels = { "Clean", "Peak", "Recov" }
            for bi = 1, 3 do
                local fval = math.max(-1, math.floor(tonumber(pframes[bi]) or 0))
                local bx = x + (bi - 1) * (bw3 + 3)
                local bw = (bi == 3) and (w - (bw3 + 3) * 2) or bw3
                if UI.button(uid .. "pf_" .. bi, labels[bi] .. " f" .. tostring(fval), bx, cy, bw, 18, {
                    ghost = (g.preview_ref_frame ~= fval), active = (g.preview_ref_frame == fval),
                    font = UI.fonts.xs, align = "center",
                }) then
                    g.preview_ref_frame = fval
                    dirty = true
                end
            end
            cy = cy + 22
        end
    end

    -- 2. MACROS Collapsible Section (animatable via "macro." .. mac.id)
    if #g.macros > 0 then
        local mkey = tostring(fid) .. ":macros"
        if GlitchInspector._sections[mkey] == nil then GlitchInspector._sections[mkey] = true end
        local mexp, mhh = UI.group_header(uid .. "sec_mac", "Macros (" .. tostring(#g.macros) .. ")", GlitchInspector._sections[mkey], x, cy, w)
        GlitchInspector._sections[mkey] = mexp
        cy = cy + mhh
        if mexp then
            for _, mac in ipairs(g.macros) do
                local mac_id = tostring(mac.id or "macro")
                local mv, mvch, mvh = anim_slider(
                    uid .. "mac_" .. mac_id,
                    mac.label or mac_id,
                    "macro." .. mac_id,
                    mac.value ~= nil and mac.value or (mac.default_value or 0.5),
                    0.0, 1.0, x, cy, w,
                    { default = mac.default_value or 0.5 }
                )
                if mvch then
                    mac.value = mv
                    fx.params["macro_" .. mac_id] = mv
                    -- Mirror full-weight macro targets into module params so inspector stays in sync
                    if type(mac.targets) == "table" and type(g.modules) == "table" then
                        for _, t in ipairs(mac.targets) do
                            if (tonumber(t.weight) or 1.0) >= 0.99 and t.module_id and t.param_id then
                                local lo, hi = tonumber(t.min_val) or 0.0, tonumber(t.max_val) or 1.0
                                local mapped = lo + (hi - lo) * mv
                                for _, tm in ipairs(g.modules) do
                                    if tm.id == t.module_id then
                                        tm.params = tm.params or json.object({})
                                        tm.params[t.param_id] = mapped
                                        break
                                    end
                                end
                            end
                        end
                    end
                    dirty = true
                end
                cy = cy + mvh
            end
        end
    end

    -- 3. MODULES (+ Add) Section
    UI.dotted_hline(x, cy + 2, w)
    cy = cy + 8
    local add_btn_w = 56
    local pick_open = GlitchInspector._picker_open[fid] == true
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, "MODULES (" .. tostring(#g.modules) .. ")", math.max(30, w - add_btn_w - 6)), x, cy + 3)
    if UI.button(uid .. "mod_add_btn", pick_open and "Close" or "+ Add", x + w - add_btn_w, cy, add_btn_w, 20, {
        primary = not pick_open, active = pick_open, font = UI.fonts.xs, align = "center",
        tooltip = "Add any of the 26 core glitch modules or offline Codec Lab",
    }) then
        GlitchInspector._picker_open[fid] = not pick_open
        pick_open = not pick_open
    end
    cy = cy + 25

    -- Inline grouped module picker across all 26+1 module kinds
    if pick_open then
        local px0, pw0 = x, w
        local py0 = cy
        local py = py0 + 6
        local two_col_w = math.floor((pw0 - 16) * 0.5)
        local p_cols = 2
        for _, grp in ipairs(MODULE_PICKER_GROUPS) do
            for _, it in ipairs(grp.items) do
                if UI.button_width(it.label, UI.fonts.xs, 10) > two_col_w then
                    p_cols = 1
                    break
                end
            end
            if p_cols == 1 then break end
        end
        local col_w = (p_cols == 2) and two_col_w or (pw0 - 12)
        -- First measure or draw inside bordered box using two-pass-free direct layout
        UI.set_color(UI.theme.bg)
        -- Estimate height cleanly
        local est_h = 8
        for _, grp in ipairs(MODULE_PICKER_GROUPS) do
            est_h = est_h + 16 + math.ceil(#grp.items / p_cols) * 23 + 4
        end
        love.graphics.rectangle("fill", px0, py0, pw0, est_h)
        UI.solid_rect_outline(px0, py0, pw0, est_h, UI.theme.accent or UI.theme.border_solid)

        for gi, grp in ipairs(MODULE_PICKER_GROUPS) do
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, grp.title:upper(), pw0 - 12), px0 + 6, py)
            py = py + 16
            for ii, it in ipairs(grp.items) do
                local col = (p_cols == 2) and ((ii - 1) % 2) or 0
                local bx = px0 + 6 + col * (col_w + 4)
                local bw = (p_cols == 2 and col == 1) and (pw0 - 12 - col_w - 4) or col_w
                if UI.button(uid .. "pk_" .. gi .. "_" .. it.kind, it.label, bx, py, bw, 20, {
                    ghost = true, font = UI.fonts.xs, tooltip = "Add " .. it.label .. " (" .. it.kind .. ")",
                }) then
                    local nm = GlitchInspector.make_default_module(it.kind, g.modules)
                    g.modules[#g.modules + 1] = nm
                    GlitchInspector._mod_expanded[tostring(fid) .. ":" .. tostring(nm.id)] = true
                    GlitchInspector._picker_open[fid] = false
                    dirty = true
                end
                if p_cols == 1 or col == 1 or ii == #grp.items then
                    py = py + 23
                end
            end
            py = py + 4
        end
        cy = py0 + est_h + 6
    end

    -- Module stack rows
    if #g.modules == 0 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print("No modules (clean bypass). Click + Add above.", x, cy + 2)
        cy = cy + 20
    else
        local any_solo = false
        for _, m in ipairs(g.modules) do
            if m.solo then any_solo = true; break end
        end

        for idx, m in ipairs(g.modules) do
            local mid = tostring(m.id or ("mod_" .. tostring(idx)))
            local mkey = tostring(fid) .. ":" .. mid
            local muid = uid .. "m" .. tostring(idx) .. "_" .. mid .. "_"
            local is_exp = GlitchInspector._mod_expanded[mkey] == true
            local is_unknown = (m.kind == "unknown")
            local en = (m.enabled ~= false) and (not is_unknown)
            local solo = (m.solo == true)
            local muted_by_solo = any_solo and (not solo)

            local card_h = 44
            UI.set_color(is_exp and UI.theme.surface_active or UI.theme.bg)
            love.graphics.rectangle("fill", x, cy, w, card_h)
            if is_unknown then
                UI.solid_rect_outline(x, cy, w, card_h, UI.theme.warn)
            elseif solo then
                UI.solid_rect_outline(x, cy, w, card_h, UI.theme.accent or UI.theme.border_solid)
            elseif is_exp then
                UI.solid_rect_outline(x, cy, w, card_h, UI.theme.border_solid)
            else
                UI.dotted_rect(x, cy, w, card_h)
            end

            -- Line 1: Expand chevron + Name + compact badges
            local l1_hov = UI.in_rect(x, cy, w, 21) and UI.active_id == nil
            if l1_hov and UI.pressed then
                GlitchInspector._mod_expanded[mkey] = not is_exp
                is_exp = not is_exp
            end
            love.graphics.setFont(UI.fonts.xs)
            local badge_str = ""
            if is_unknown then badge_str = "[UNKNOWN]"
            elseif STATEFUL_KINDS[m.kind] then badge_str = "[STATE]"
            elseif m.event_binding and m.event_binding ~= "" then badge_str = "[EVT]"
            elseif m.fields and #m.fields > 0 then badge_str = "[MAP]" end
            local bw_tag = (badge_str ~= "") and (UI.fonts.xs:getWidth(badge_str) + 6) or 0
            if bw_tag > 0 then
                UI.set_color(is_unknown and UI.theme.warn or UI.theme.text_muted)
                love.graphics.print(badge_str, x + w - bw_tag - 2, cy + 4)
            end
            UI.set_color(is_unknown and UI.theme.warn or ((en and not muted_by_solo) and UI.theme.text or UI.theme.text_muted))
            local title = (is_exp and "▾ " or "▸ ") .. tostring(m.name or MODULE_LABELS[m.kind] or m.kind)
            love.graphics.print(UI.truncate(UI.fonts.xs, title, math.max(24, w - bw_tag - 12)), x + 5, cy + 4)

            -- Line 2: [S] [ON/OFF] [Dup] [Rst]   [↑] [↓] [×]
            local ay, ah = cy + 22, 18
            local narrow = (w < 215)
            local gap = narrow and 2 or 3
            local w_s   = 18
            local w_on  = narrow and 24 or 28
            local w_dup = narrow and 22 or 28
            local w_rst = narrow and 22 or 28
            local w_mv  = 18
            local w_rm  = 18
            local bx = x + 5

            if UI.button(muid .. "solo", "S", bx, ay, w_s, ah, {
                active = solo, ghost = not solo, disabled = is_unknown, font = UI.fonts.xs, align = "center", tooltip = "Solo this module",
            }) then
                m.solo = not solo
                dirty = true
            end
            bx = bx + w_s + gap

            if UI.button(muid .. "en", en and "ON" or "OFF", bx, ay, w_on, ah, {
                active = en, ghost = not en, disabled = is_unknown, font = UI.fonts.xs, align = "center", tooltip = "Toggle module On/Off",
            }) then
                m.enabled = not en
                dirty = true
            end
            bx = bx + w_on + gap

            if UI.button(muid .. "dup", narrow and "D" or "Dup", bx, ay, w_dup, ah, {
                ghost = true, disabled = is_unknown, font = UI.fonts.xs, align = "center", tooltip = "Duplicate module (new stable ID)",
            }) then
                local cp = json.deep_copy(m)
                cp.id = alloc_unique_id("mod_" .. tostring(m.kind or "fx"), g.modules)
                cp.name = tostring(m.name or MODULE_LABELS[m.kind] or m.kind) .. " Copy"
                cp.seed_offset = (tonumber(m.seed_offset) or 0) + 1
                cp.solo = false
                table.insert(g.modules, idx + 1, cp)
                GlitchInspector._mod_expanded[tostring(fid) .. ":" .. tostring(cp.id)] = true
                dirty = true
                break
            end
            bx = bx + w_dup + gap

            if UI.button(muid .. "rst", narrow and "R" or "Rst", bx, ay, w_rst, ah, {
                ghost = true, disabled = is_unknown, font = UI.fonts.xs, align = "center", tooltip = "Reset module parameters to defaults",
            }) then
                local dp, ds, dpal = populate_module_defaults(m.kind)
                m.params = dp
                m.string_params = ds
                m.palette_srgb = dpal
                dirty = true
            end

            -- Right-aligned Reorder (NEVER changes m.id or m.seed_offset!) & Remove
            local rm_x = x + w - w_rm - 4
            local dn_x = rm_x - w_mv - gap
            local up_x = dn_x - w_mv - gap
            if UI.button(muid .. "up", "↑", up_x, ay, w_mv, ah, {
                ghost = true, disabled = (idx <= 1), font = UI.fonts.xs, align = "center", tooltip = "Move module up (preserves stable ID & seed)",
            }) and idx > 1 then
                g.modules[idx], g.modules[idx - 1] = g.modules[idx - 1], g.modules[idx]
                dirty = true
                break
            end
            if UI.button(muid .. "dn", "↓", dn_x, ay, w_mv, ah, {
                ghost = true, disabled = (idx >= #g.modules), font = UI.fonts.xs, align = "center", tooltip = "Move module down (preserves stable ID & seed)",
            }) and idx < #g.modules then
                g.modules[idx], g.modules[idx + 1] = g.modules[idx + 1], g.modules[idx]
                dirty = true
                break
            end
            if UI.button(muid .. "rm", "×", rm_x, ay, w_rm, ah, {
                danger = true, font = UI.fonts.xs, align = "center", tooltip = "Remove module",
            }) then
                table.remove(g.modules, idx)
                dirty = true
                break
            end

            cy = cy + card_h + 3

            -- Expanded module controls
            if is_exp then
                local ny, bch = draw_module_body(m, g, fx, fx_ctx, x + 6, cy, math.max(40, w - 6), state, dispatch, anim_slider)
                cy = ny + 4
                if bch then dirty = true end
            end
        end
    end

    -- 4. Collapsible Event Timing / Envelopes
    local ey, ech = draw_event_tracks_section(g, fx, fx_ctx, x, cy + 2, w, state, dispatch)
    cy = ey
    if ech then dirty = true end

    -- 5. Collapsible Failure Sequence
    local sy, sch = draw_failure_sequence_section(g, fx, x, cy + 2, w)
    cy = sy
    if sch then dirty = true end

    -- 6. Collapsible Shared Glare & Compositing
    local gkey = tostring(fid) .. ":glare"
    if GlitchInspector._sections[gkey] == nil then
        GlitchInspector._sections[gkey] = (g.shared_glare_enabled == true)
    end
    local gexp, ghh = UI.group_header(uid .. "sec_glare", "Shared Glare & Compositing", GlitchInspector._sections[gkey], x, cy + 2, w)
    GlitchInspector._sections[gkey] = gexp
    cy = cy + ghh + 2
    if gexp then
        local ge, gech, geh = UI.toggle(uid .. "gl_en", "Shared HDR Glare", g.shared_glare_enabled == true, x, cy, w)
        if gech then g.shared_glare_enabled = ge; dirty = true end
        cy = cy + geh
        local gs, gsch, gsh = UI.slider(uid .. "gl_st", "Glare Strength", g.shared_glare_strength or 0.28, 0.0, 2.0, x, cy, w, { default = 0.28 })
        if gsch then g.shared_glare_strength = gs; dirty = true end
        cy = cy + gsh
        local gt, gtch, gth = UI.slider(uid .. "gl_th", "Glare Threshold", g.shared_glare_threshold or 0.70, 0.0, 2.0, x, cy, w, { default = 0.70 })
        if gtch then g.shared_glare_threshold = gt; dirty = true end
        cy = cy + gth
        local gk, gkch, gkh = UI.slider(uid .. "gl_kn", "Glare Knee", g.shared_glare_knee or 0.20, 0.0, 1.0, x, cy, w, { default = 0.20 })
        if gkch then g.shared_glare_knee = gk; dirty = true end
        cy = cy + gkh
        local gm, gmch, gmh = UI.slider(uid .. "gl_md", "Glare Radius (Med)", g.shared_glare_med_px or 8.0, 1.0, 64.0, x, cy, w, { default = 8.0, suffix = " px" })
        if gmch then g.shared_glare_med_px = gm; dirty = true end
        cy = cy + gmh
    end

    -- 7. Collapsible Diagnostics & Output View
    local dkey = tostring(fid) .. ":diag"
    if GlitchInspector._sections[dkey] == nil then
        GlitchInspector._sections[dkey] = (g.output_view ~= nil and g.output_view ~= "combined")
    end
    local dexp, dhh = UI.group_header(uid .. "sec_diag", "Diagnostics & Output View", GlitchInspector._sections[dkey], x, cy + 2, w)
    GlitchInspector._sections[dkey] = dexp
    cy = cy + dhh + 2
    if dexp then
        local ov, ovch, ovh = UI.switcher(uid .. "oview", "Output View", OUTPUT_VIEW_OPTS, g.output_view or "combined", x, cy, w)
        if ovch then g.output_view = ov; dirty = true end
        cy = cy + ovh + 2

        -- Active GPU status badge from catalog
        local gpu_on = (cat.gpu_active == true)
        local gpu_lbl = gpu_on and ("GPU: " .. tostring(cat.gpu_adapter or "Active")) or "Backend: CPU (Deterministic)"
        UI.set_color(gpu_on and UI.theme.accent_bg or UI.theme.bg)
        love.graphics.rectangle("fill", x, cy, w, 22)
        UI.solid_rect_outline(x, cy, w, 22, gpu_on and UI.theme.accent or UI.theme.border_dotted)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(gpu_on and (UI.theme.accent or UI.theme.text) or UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, gpu_lbl, math.max(20, w - 10)), x + 6, cy + 4)
        cy = cy + 26

        -- Check if a codec_experiment module is active
        local active_codec_mod = nil
        for _, m in ipairs(g.modules) do
            if m.kind == "codec_experiment" and m.enabled ~= false then
                active_codec_mod = m
                break
            end
        end
        if active_codec_mod then
            if UI.button(uid .. "diag_codec", "Codec Lab: Run Offline Bitstream Experiment", x, cy, w, 24, {
                primary = true, font = UI.fonts.xs, align = "center",
                tooltip = "Run offline Codec Lab experiment for active codec_experiment module",
            }) then
                dispatch("glitch.command", {
                    op = "codec_experiment",
                    comp_id = fx_ctx.comp_id,
                    clip_id = fx_ctx.clip_id,
                    scope = fx_ctx.scope,
                    owner_id = fx_ctx.owner_id or 0,
                    effect_id = fx.id,
                    module_id = active_codec_mod.id,
                    codec = (active_codec_mod.string_params and active_codec_mod.string_params.codec) or "mpeg4",
                    corrupt_mode = (active_codec_mod.string_params and active_codec_mod.string_params.corrupt_mode) or "drop_p_frames",
                    source_path = (active_codec_mod.string_params and active_codec_mod.string_params.source_path) or "",
                    corrupt_rate = (active_codec_mod.params and active_codec_mod.params.corrupt_rate) or 0.15,
                    max_seconds = (active_codec_mod.params and active_codec_mod.params.max_seconds) or 10.0,
                })
            end
            cy = cy + 28
        end
    end

    return cy, dirty
end

return GlitchInspector
