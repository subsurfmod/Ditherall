-- Modulation Studio Contextual Inspector (CC-13..CC-17, CC-T33, CC-T35)
-- Programmable Multi-Carrier Signal Synthesis UI inside Ditherall's dark monospace inspector.
-- 3-Depth Tabs persisted per effect instance: Basic | Advanced | Expert.

local UI      = require("lib.ui")
local Dialogs = require("lib.dialogs")
local json    = require("lib.json")

local ModStudioInspector = {}

ModStudioInspector._depth_by_fx     = {} -- [fx_id] = "basic" | "advanced" | "expert"
ModStudioInspector._carrier_open    = {} -- [fx_id .. ":" .. cid] = bool
ModStudioInspector._pending_del     = {} -- [fx_id .. ":" .. cid] = dependent_names_str
ModStudioInspector._status_note     = {} -- [fx_id] = { text = "...", err = bool }

local PRESET_OPTS = {
    { value = "emissive_lattice",           label = "Emissive Lattice — Spectral Silhouette" },
    { value = "cross_carrier_weave",        label = "Cross-Carrier Weave" },
    { value = "clean_phosphor_lines",       label = "Clean Phosphor Lines" },
    { value = "granular_electric_surface",  label = "Granular Electric Surface" },
    { value = "adaptive_fm_engraving",      label = "Adaptive FM Engraving" },
    { value = "radial_signal_lattice",      label = "Radial Signal Lattice" },
    { value = "chromatic_interference",     label = "Chromatic Interference" },
    { value = "experimental_grid_mismatch", label = "Experimental Grid Mismatch" },
    { value = "tonal_pattern_study",        label = "Tonal Pattern Study" },
}

local GUIDE_SOURCE_OPTS = {
    { value = "input_luma",      label = "Input Linear Luma" },
    { value = "input_alpha",     label = "Input Alpha Silhouette" },
    { value = "input_max",       label = "Max RGB Channel" },
    { value = "edge_sobel",      label = "Sobel Edge Magnitude" },
    { value = "demo_silhouette", label = "Procedural Demo Silhouette" },
}

local DIAGNOSTIC_OPTS = {
    { value = "final",         label = "Final Composite" },
    { value = "raw_guide",     label = "Raw Guide Field" },
    { value = "phase",         label = "Primary Carrier Phase" },
    { value = "local_freq",    label = "Local Frequency / Gradient" },
    { value = "waveform",      label = "Carrier Waveform" },
    { value = "coverage",      label = "Combined Coverage" },
    { value = "threshold",     label = "Stochastic Threshold" },
    { value = "density",       label = "Granular Density" },
    { value = "dropout",       label = "Dropout Mask" },
    { value = "band_weights",  label = "Tonal Band Weights (RGB)" },
    { value = "emission",      label = "Pre-Glare HDR Emission" },
    { value = "glare",         label = "Optical Glare Only" },
    { value = "route_contrib", label = "Active Route Contribution" },
}

local GEOMETRY_OPTS = {
    { value = "lines",               label = "Lines" },
    { value = "dotted_lines",        label = "Dotted Lines" },
    { value = "diamond_lattice",     label = "Diamond Lattice" },
    { value = "crossed_lines",       label = "Crossed Lines" },
    { value = "rings",               label = "Concentric Rings" },
    { value = "spiral",              label = "Archimedean Spiral" },
    { value = "stochastic_granular", label = "Stochastic Granular" },
    { value = "solid_fill",          label = "Solid Fill" },
    { value = "hex_grid",            label = "Hex Grid" },
    { value = "truchet",             label = "Truchet Arcs" },
}

local WAVEFORM_OPTS = {
    { value = "sine",     label = "Sine" },
    { value = "triangle", label = "Tri" },
    { value = "saw",      label = "Saw" },
    { value = "pulse",    label = "Pulse" },
    { value = "crest",    label = "Crest" },
}

local MOD_MODE_OPTS = {
    { value = "none",       label = "None" },
    { value = "phase_mod",  label = "Phase Mod (PM)" },
    { value = "true_fm",    label = "True Integrated FM" },
    { value = "coord_warp", label = "Coord Warp" },
    { value = "amp_mod",    label = "Amp Mod (AM)" },
    { value = "pwm",        label = "Pulse Width (PWM)" },
}

local BLEND_OP_OPTS = {
    { value = "add",      label = "Add" },
    { value = "multiply", label = "Mul" },
    { value = "max",      label = "Max" },
    { value = "screen",   label = "Screen" },
    { value = "replace",  label = "Replace" },
}

local TONAL_MIX_OPTS = {
    { value = "normalized_partition", label = "Partition" },
    { value = "normalized_curves",    label = "Norm Curves" },
    { value = "additive_emission",    label = "Additive HDR" },
}

-- 11 Curated Editable Macros (synced with `fx.params` for native Image & Video keyframing/drivers!)
local MACRO_SPECS = {
    { id = "coarse_density",  label = "Coarse Density",  def = 1.0, min = 0.2,  max = 4.0,  suffix = "x" },
    { id = "lattice_density", label = "Lattice Density", def = 1.0, min = 0.25, max = 4.0,  suffix = "x" },
    { id = "lattice_angle",   label = "Lattice Angle",   def = 0.0, min = -90,  max = 90,   suffix = "°" },
    { id = "grain_structure", label = "Grain Structure", def = 1.0, min = 0.3,  max = 4.0,  suffix = "x" },
    { id = "solid_crossover", label = "Solid Crossover", def = 0.0, min = -0.4, max = 0.4,  suffix = ""  },
    { id = "color_temp",      label = "Color Temp",      def = 0.0, min = -1.0, max = 1.0,  suffix = ""  },
    { id = "phase_motion",    label = "Phase Motion",    def = 1.0, min = -3.0, max = 3.0,  suffix = "x" },
    { id = "pattern_warp",    label = "Pattern Warp",    def = 1.0, min = 0.0,  max = 3.0,  suffix = "x" },
    { id = "optical_spread",  label = "Optical Spread",  def = 1.0, min = 0.0,  max = 3.0,  suffix = "x" },
    { id = "emission_gain",   label = "Master Emission", def = 1.0, min = 0.0,  max = 3.0,  suffix = "x" },
    { id = "texture_balance", label = "Texture Balance", def = 0.5, min = 0.0,  max = 1.0,  suffix = ""  },
}

local function deep_copy(val)
    if type(val) ~= "table" then return val end
    local out = {}
    for k, v in pairs(val) do
        out[k] = deep_copy(v)
    end
    return out
end

local function make_carrier(overrides)
    local c = {
        id = "c_1",
        name = "Carrier",
        enabled = true,
        solo = false,
        geometry = "lines",
        waveform = "crest",
        period_x_px = 16.0,
        period_y_px = 16.0,
        angle_deg = 0.0,
        cross_angle_deg = 90.0,
        phase_turns = 0.0,
        phase_loop_rate = 0.0,
        line_width_px = 1.4,
        softness_px = 0.5,
        dot_pitch_px = 4.0,
        dot_duty = 0.35,
        mod_mode = "phase_mod",
        mod_depth = 0.4,
        decision_cell_px = 2.0,
        jitter_px = 0.15,
        dropout = 0.0,
        band_low = 0.0,
        band_high = 1.0,
        band_feather = 0.12,
        alpha_override = false,
        emission_gain = 1.5,
        blend_op = "add",
        source_carrier_id = "",
        color_srgb = json.array({ 255, 137, 104 }),
    }
    if type(overrides) == "table" then
        for k, v in pairs(overrides) do
            c[k] = v
        end
    end
    if type(c.color_srgb) == "table" then json.array(c.color_srgb) end
    return c
end

local function default_sampling()
    return {
        source_res_scale = 1.0,
        source_filter = "linear",
        guide_res_scale = 1.0,
        guide_smooth_px = 1.5,
        guide_edge_preserve = 0.0,
        coord_policy = "project_pixels",
        decision_cell_px = 1.0,
        decision_sample_hold = false,
        noise_corr_px = 4.0,
        raster_pitch_px = 1.0,
        optics_psf_scale = 1.0,
        experimental_mode = false,
        experimental_phase_snap = 0,
        pixel_center = 0.5,
    }
end

local function default_glare()
    return {
        enabled = true,
        threshold = 0.65,
        knee = 0.25,
        near_radius_px = 2.0,
        medium_radius_px = 8.0,
        wide_radius_px = 36.0,
        near_weight = 0.50,
        medium_weight = 0.32,
        wide_weight = 0.18,
        strength = 0.75,
        exposure_ev = 0.0,
    }
end

local function default_macros()
    local list = {}
    for _, m in ipairs(MACRO_SPECS) do
        list[#list + 1] = {
            id = m.id,
            label = m.label,
            unit = m.suffix,
            min = m.min,
            max = m.max,
            default = m.def,
            value = m.def,
            targets = json.array({}),
        }
    end
    return json.array(list)
end

-- Build authentic multi-carrier preset templates for Emissive Lattice + all 8 companions (§8)
local function build_preset_studio(preset_id)
    local pid = preset_id or "emissive_lattice"
    local ms = {
        version = 1,
        preset_id = pid,
        guide_source = "input_luma",
        diagnostic = "final",
        tonal_mix_mode = "normalized_partition",
        sampling = default_sampling(),
        glare = default_glare(),
        macros = default_macros(),
        carriers = json.array({}),
    }

    if pid == "cross_carrier_weave" then
        ms.carriers = json.array({
            make_carrier({ id = "c_a", name = "A: Primary Weave", geometry = "lines", angle_deg = 30.0, period_x_px = 14.0, period_y_px = 14.0, line_width_px = 1.6, phase_loop_rate = 1.0, mod_mode = "phase_mod", mod_depth = 0.55, band_low = 0.05, band_high = 0.85, emission_gain = 1.8, color_srgb = json.array({ 96, 224, 255 }) }),
            make_carrier({ id = "c_b", name = "B: Cross Modulator", geometry = "lines", angle_deg = -60.0, period_x_px = 18.0, period_y_px = 18.0, line_width_px = 1.4, phase_loop_rate = -1.0, mod_mode = "phase_mod", mod_depth = 0.65, source_carrier_id = "c_a", band_low = 0.15, band_high = 0.95, emission_gain = 2.0, blend_op = "multiply", color_srgb = json.array({ 255, 110, 180 }) }),
        })
    elseif pid == "clean_phosphor_lines" then
        ms.carriers = json.array({
            make_carrier({ id = "c_a", name = "A: Fine Phosphor", geometry = "lines", waveform = "crest", angle_deg = 0.0, period_x_px = 8.0, period_y_px = 8.0, line_width_px = 1.2, softness_px = 0.6, mod_mode = "phase_mod", mod_depth = 0.45, band_low = 0.02, band_high = 1.0, emission_gain = 2.2, color_srgb = json.array({ 255, 173, 46 }) }),
        })
        ms.glare.strength = 0.95
    elseif pid == "granular_electric_surface" then
        ms.carriers = json.array({
            make_carrier({ id = "c_a", name = "A: Coarse Base", geometry = "dotted_lines", angle_deg = 90.0, period_x_px = 42.0, period_y_px = 42.0, line_width_px = 1.1, dot_pitch_px = 5.0, dot_duty = 0.4, band_low = 0.0, band_high = 0.35, emission_gain = 1.2, color_srgb = json.array({ 84, 130, 255 }) }),
            make_carrier({ id = "c_c", name = "C: Electric Grain", geometry = "stochastic_granular", decision_cell_px = 2.2, jitter_px = 0.35, dropout = 0.18, band_low = 0.15, band_high = 0.95, band_feather = 0.14, emission_gain = 2.1, color_srgb = json.array({ 255, 108, 138 }) }),
        })
    elseif pid == "adaptive_fm_engraving" then
        ms.carriers = json.array({
            make_carrier({ id = "c_a", name = "A: Integrated FM Hatch", geometry = "lines", waveform = "crest", angle_deg = 22.0, period_x_px = 10.0, period_y_px = 10.0, line_width_px = 1.3, mod_mode = "true_fm", mod_depth = 0.85, band_low = 0.05, band_high = 0.92, emission_gain = 1.7, color_srgb = json.array({ 242, 232, 214 }) }),
            make_carrier({ id = "c_b", name = "B: Shadow Crosshatch", geometry = "crossed_lines", angle_deg = -45.0, cross_angle_deg = 90.0, period_x_px = 14.0, period_y_px = 14.0, line_width_px = 1.0, mod_mode = "true_fm", mod_depth = 0.45, band_low = 0.0, band_high = 0.48, emission_gain = 1.1, color_srgb = json.array({ 176, 164, 148 }) }),
        })
        ms.glare.enabled = false
        ms.glare.strength = 0.0
    elseif pid == "radial_signal_lattice" then
        ms.carriers = json.array({
            make_carrier({ id = "c_a", name = "A: Concentric Rings", geometry = "rings", period_x_px = 18.0, period_y_px = 18.0, line_width_px = 1.4, phase_loop_rate = 1.0, mod_mode = "phase_mod", mod_depth = 0.5, band_low = 0.04, band_high = 0.82, emission_gain = 1.9, color_srgb = json.array({ 72, 240, 214 }) }),
            make_carrier({ id = "c_b", name = "B: Spiral Harmonic", geometry = "spiral", period_x_px = 24.0, period_y_px = 24.0, line_width_px = 1.2, phase_loop_rate = -1.0, mod_mode = "amp_mod", mod_depth = 0.6, source_carrier_id = "c_a", band_low = 0.25, band_high = 0.98, emission_gain = 2.2, color_srgb = json.array({ 255, 212, 74 }) }),
        })
    elseif pid == "chromatic_interference" then
        ms.tonal_mix_mode = "additive_emission"
        ms.carriers = json.array({
            make_carrier({ id = "c_r", name = "R: Red Carrier", geometry = "lines", angle_deg = 12.0, period_x_px = 11.0, period_y_px = 11.0, phase_turns = 0.0, phase_loop_rate = 1.0, mod_mode = "phase_mod", mod_depth = 0.55, emission_gain = 1.8, color_srgb = json.array({ 255, 64, 92 }) }),
            make_carrier({ id = "c_g", name = "G: Green Carrier", geometry = "lines", angle_deg = 15.0, period_x_px = 12.0, period_y_px = 12.0, phase_turns = 0.33, phase_loop_rate = 1.0, mod_mode = "phase_mod", mod_depth = 0.60, emission_gain = 1.7, color_srgb = json.array({ 72, 255, 148 }) }),
            make_carrier({ id = "c_b", name = "B: Blue Carrier", geometry = "lines", angle_deg = 18.0, period_x_px = 13.0, period_y_px = 13.0, phase_turns = 0.66, phase_loop_rate = 1.0, mod_mode = "phase_mod", mod_depth = 0.65, emission_gain = 1.9, color_srgb = json.array({ 82, 140, 255 }) }),
        })
    elseif pid == "experimental_grid_mismatch" then
        ms.sampling.experimental_mode = true
        ms.sampling.source_filter = "nearest"
        ms.sampling.decision_sample_hold = true
        ms.sampling.experimental_phase_snap = 8
        ms.sampling.source_res_scale = 0.5
        ms.carriers = json.array({
            make_carrier({ id = "c_a", name = "A: Aliased Hex", geometry = "hex_grid", period_x_px = 9.5, period_y_px = 9.5, line_width_px = 1.8, softness_px = 0.0, decision_cell_px = 3.0, mod_mode = "coord_warp", mod_depth = 0.75, emission_gain = 2.0, color_srgb = json.array({ 255, 92, 64 }) }),
            make_carrier({ id = "c_b", name = "B: Snapped Truchet", geometry = "truchet", period_x_px = 13.0, period_y_px = 13.0, line_width_px = 1.5, softness_px = 0.0, decision_cell_px = 4.0, band_low = 0.35, band_high = 1.0, emission_gain = 2.3, color_srgb = json.array({ 237, 255, 121 }) }),
        })
    elseif pid == "tonal_pattern_study" then
        ms.carriers = json.array({
            make_carrier({ id = "c_a", name = "A: Shadows Lines", geometry = "lines", angle_deg = 0.0, period_x_px = 28.0, period_y_px = 28.0, line_width_px = 1.2, band_low = 0.0, band_high = 0.32, band_feather = 0.08, emission_gain = 1.2, color_srgb = json.array({ 124, 152, 255 }) }),
            make_carrier({ id = "c_b", name = "B: Midtone Hex", geometry = "hex_grid", angle_deg = 15.0, period_x_px = 14.0, period_y_px = 14.0, line_width_px = 1.3, band_low = 0.28, band_high = 0.68, band_feather = 0.10, emission_gain = 1.7, color_srgb = json.array({ 255, 138, 104 }) }),
            make_carrier({ id = "c_d", name = "D: Highlight Fill", geometry = "solid_fill", band_low = 0.66, band_high = 1.0, band_feather = 0.10, emission_gain = 2.4, color_srgb = json.array({ 237, 255, 121 }) }),
        })
    else
        -- Flagship: `emissive_lattice` — Emissive Lattice — Spectral Silhouette (§8)
        ms.carriers = json.array({
            make_carrier({
                id = "c_a", name = "A: Coarse Dotted Lines",
                geometry = "dotted_lines", waveform = "crest",
                angle_deg = 90.0, period_x_px = 100.0, period_y_px = 100.0,
                line_width_px = 1.2, softness_px = 0.45,
                dot_pitch_px = 4.0, dot_duty = 0.35,
                phase_turns = 0.0, phase_loop_rate = 1.0,
                mod_mode = "phase_mod", mod_depth = 0.15,
                jitter_px = 0.15, dropout = 0.0,
                band_low = 0.02, band_high = 0.45, band_feather = 0.14,
                emission_gain = 1.25, blend_op = "add",
                color_srgb = json.array({ 250, 69, 96 }), -- #FA4560
            }),
            make_carrier({
                id = "c_b", name = "B: Diamond Lattice",
                geometry = "diamond_lattice", waveform = "crest",
                angle_deg = 45.0, cross_angle_deg = -45.0,
                period_x_px = 12.0, period_y_px = 13.0,
                line_width_px = 1.5, softness_px = 0.45,
                phase_turns = 0.0, phase_loop_rate = 1.0,
                mod_mode = "phase_mod", mod_depth = 0.60,
                jitter_px = 0.45, dropout = 0.0,
                band_low = 0.12, band_high = 0.48, band_feather = 0.10,
                emission_gain = 2.0, blend_op = "multiply",
                color_srgb = json.array({ 255, 137, 104 }), -- #FF8968
            }),
            make_carrier({
                id = "c_c", name = "C: Stochastic Granular",
                geometry = "stochastic_granular", waveform = "sine",
                angle_deg = 0.0, period_x_px = 9.0, period_y_px = 9.0,
                line_width_px = 1.2, softness_px = 0.35,
                decision_cell_px = 2.5, jitter_px = 0.25, dropout = 0.22,
                mod_mode = "amp_mod", mod_depth = 0.35,
                band_low = 0.32, band_high = 0.88, band_feather = 0.12,
                emission_gain = 1.8, blend_op = "add",
                color_srgb = json.array({ 255, 101, 135 }), -- #FF6587
            }),
            make_carrier({
                id = "c_d", name = "D: Solid Highlight Fill",
                geometry = "solid_fill", waveform = "sine",
                angle_deg = 0.0, period_x_px = 16.0, period_y_px = 16.0,
                line_width_px = 1.0, softness_px = 0.0,
                mod_mode = "none", mod_depth = 0.0,
                band_low = 0.78, band_high = 0.92, band_feather = 0.08,
                alpha_override = true,
                emission_gain = 2.6, blend_op = "add",
                color_srgb = json.array({ 237, 255, 121 }), -- #EDFF79
            }),
        })
    end
    return ms
end

local function sync_preset_to_fx(fx, preset_id)
    local ms = build_preset_studio(preset_id)
    fx.modulation_studio = ms
    fx.params = json.object(fx.params or {})
    fx.string_params = json.object(fx.string_params or {})
    fx.string_params.preset_id = ms.preset_id
    fx.string_params.guide_source = ms.guide_source
    fx.string_params.diagnostic = ms.diagnostic
    fx.params.experimental_sampling = ms.sampling.experimental_mode and 1.0 or 0.0
    for _, m in ipairs(MACRO_SPECS) do
        fx.params[m.id] = m.def
    end
    return ms
end

local function ensure_studio_table(fx)
    fx.params = json.object(fx.params or {})
    fx.string_params = json.object(fx.string_params or {})
    if type(fx.modulation_studio) ~= "table" then
        local pid = fx.string_params.preset_id or "emissive_lattice"
        return sync_preset_to_fx(fx, pid)
    end
    local ms = fx.modulation_studio
    ms.preset_id = ms.preset_id or fx.string_params.preset_id or "emissive_lattice"
    ms.guide_source = ms.guide_source or fx.string_params.guide_source or "input_luma"
    ms.diagnostic = ms.diagnostic or fx.string_params.diagnostic or "final"
    ms.tonal_mix_mode = ms.tonal_mix_mode or "normalized_partition"
    if type(ms.sampling) ~= "table" then ms.sampling = default_sampling() end
    if type(ms.glare) ~= "table" then ms.glare = default_glare() end
    if type(ms.carriers) ~= "table" then
        ms.carriers = build_preset_studio(ms.preset_id).carriers
    else
        json.array(ms.carriers)
    end
    if type(ms.macros) ~= "table" or #ms.macros == 0 then
        ms.macros = default_macros()
    else
        json.array(ms.macros)
    end
    return ms
end

local function next_carrier_id(carriers)
    local used = {}
    local max_n = 0
    for _, c in ipairs(carriers or {}) do
        if type(c) == "table" and c.id then
            used[tostring(c.id)] = true
            local n = tonumber(tostring(c.id):match("(%d+)$"))
            if n and n > max_n then max_n = n end
        end
    end
    local idx = math.max(max_n + 1, #(carriers or {}) + 1)
    while used["c_" .. tostring(idx)] do
        idx = idx + 1
    end
    return "c_" .. tostring(idx)
end

local function find_carrier_dependents(carriers, cid)
    local deps = {}
    for _, c in ipairs(carriers or {}) do
        if type(c) == "table" and c.id ~= cid and c.source_carrier_id == cid then
            deps[#deps + 1] = tostring(c.name or c.id)
        end
    end
    return deps
end

local function update_macro_entry(ms, macro_id, val)
    for _, m in ipairs(ms.macros or {}) do
        if type(m) == "table" and m.id == macro_id then
            m.value = val
            return
        end
    end
end

local function draw_section_title(title, x, cy, w)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(UI.truncate(UI.fonts.xs, "-- " .. title, math.max(0, w)), x, cy + 2)
    return cy + 16
end

function ModStudioInspector.draw(fx, fx_ctx, x, cy, w, state, dispatch, anim_slider, open_prop_driver, open_modulation_for_param)
    local ms = ensure_studio_table(fx)
    local fid = fx.id or 0
    local uid = "ms_" .. tostring(fid) .. "_"
    local dirty = false
    local f_xs = UI.fonts.xs

    -- 3-Depth Segmented Bar persisted per fx.id: Basic | Advanced | Expert
    local depth = ModStudioInspector._depth_by_fx[fid] or "basic"
    local c_cnt = #(ms.carriers or {})
    local tab_w = math.floor((w - 8) / 3)
    local adv_lbl = (w < 245) and ("Adv(" .. c_cnt .. ")") or ("Advanced (" .. c_cnt .. ")")
    local tabs = {
        { id = "basic",    label = "Basic" },
        { id = "advanced", label = adv_lbl },
        { id = "expert",   label = "Expert" },
    }
    for i, t in ipairs(tabs) do
        local bx = x + (i - 1) * (tab_w + 4)
        local bw = (i == 3) and (w - (tab_w + 4) * 2) or tab_w
        if UI.button(uid .. "tab_" .. t.id, t.label, bx, cy, bw, 22, {
            active = (depth == t.id),
            ghost = (depth ~= t.id),
            font = f_xs,
            align = "center",
        }) then
            depth = t.id
            ModStudioInspector._depth_by_fx[fid] = t.id
        end
    end
    cy = cy + 27

    -- Helper for animatable slider (supports Image & Video keyframing + drivers + optional [~] modulation)
    local function draw_macro_row(m)
        local cur = fx.params[m.id]
        if cur == nil then cur = m.def end
        local opts = { default = m.def, suffix = m.suffix }
        local sw = w
        local mod_w = 0
        if open_modulation_for_param then
            mod_w = 24
            sw = math.max(80, w - mod_w - 3)
        end
        local nv, ch, h
        if anim_slider then
            nv, ch, h = anim_slider(uid .. "mac_" .. m.id, m.label, m.id, cur, m.min, m.max, x, cy, sw, opts)
        else
            nv, ch, h = UI.slider(uid .. "mac_" .. m.id, m.label, cur, m.min, m.max, x, cy, sw, opts)
        end
        if open_modulation_for_param then
            local mx = x + sw + 3
            local cnt = 0
            for _, fb in ipairs(fx.field_bindings or {}) do
                if type(fb) == "table" and fb.param_id == m.id and fb.enabled ~= false then
                    cnt = cnt + 1
                end
            end
            local mlbl = (cnt > 0) and ("~" .. tostring(cnt)) or "~"
            if UI.button(uid .. "mod_" .. m.id, mlbl, mx, cy, mod_w, 18, {
                active = (cnt > 0),
                ghost = (cnt == 0),
                font = f_xs,
                align = "center",
                tooltip = "Spatial modulation routes for " .. m.label,
            }) then
                open_modulation_for_param(m.id, m.label, m.min, m.max, m.def, m.suffix, { x = mx, y = cy, w = mod_w, h = 18 }, { field = "pointwise" })
            end
        end
        if ch then
            fx.params[m.id] = nv
            update_macro_entry(ms, m.id, nv)
            dirty = true
        end
        cy = cy + (h or 36)
    end

    -- =========================================================================
    -- TAB 1: BASIC (Preset Selector, Guide Source & 11 Editable Macros)
    -- =========================================================================
    if depth == "basic" then
        local pr_v, pr_ch, pr_h = UI.select_list(uid .. "preset", "Studio Preset", PRESET_OPTS, ms.preset_id or "emissive_lattice", x, cy, w)
        if pr_ch and pr_v ~= ms.preset_id then
            ms = sync_preset_to_fx(fx, pr_v)
            dirty = true
        end
        cy = cy + (pr_h or 24) + 2

        local gs_v, gs_ch, gs_h = UI.select_list(uid .. "guide", "Primary Guide Source", GUIDE_SOURCE_OPTS, ms.guide_source or "input_luma", x, cy, w)
        if gs_ch then
            ms.guide_source = gs_v
            fx.string_params.guide_source = gs_v
            dirty = true
        end
        cy = cy + (gs_h or 24) + 2

        -- Quick Reset Preset Strip
        local hw = math.floor((w - 6) * 0.5)
        if UI.button(uid .. "reset_mac", "Reset Macros", x, cy, hw, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Reset all 11 macros to neutral defaults without altering carriers" }) then
            for _, m in ipairs(MACRO_SPECS) do
                fx.params[m.id] = m.def
                update_macro_entry(ms, m.id, m.def)
            end
            dirty = true
        end
        if UI.button(uid .. "reset_all", "Reload Preset", x + hw + 6, cy, w - hw - 6, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Reload selected studio preset defaults into carriers & macros" }) then
            ms = sync_preset_to_fx(fx, ms.preset_id or "emissive_lattice")
            dirty = true
        end
        cy = cy + 25

        cy = draw_section_title("CURATED MACROS (KEYFRAMEABLE)", x, cy, w)
        for _, m in ipairs(MACRO_SPECS) do
            draw_macro_row(m)
        end

    -- =========================================================================
    -- TAB 2: ADVANCED (Independent Multi-Carrier Stack)
    -- =========================================================================
    elseif depth == "advanced" then
        local carriers = ms.carriers or {}
        json.array(carriers)

        local add_w = 104
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(f_xs, string.format("CARRIER STACK (%d / 8)", #carriers), math.max(30, w - add_w - 6)), x, cy + 4)
        if UI.button(uid .. "add_car", "+ Add Carrier", x + w - add_w, cy, add_w, 21, {
            primary = (#carriers == 0),
            ghost = (#carriers > 0),
            disabled = (#carriers >= 8),
            font = f_xs,
            align = "center",
            tooltip = (#carriers >= 8) and "Maximum 8 interactive carriers reached" or "Add a new independent carrier layer",
        }) then
            local nid = next_carrier_id(carriers)
            local nc = make_carrier({
                id = nid,
                name = "Carrier " .. tostring(#carriers + 1),
                geometry = "lines",
                angle_deg = ((#carriers) * 30) % 180,
                period_x_px = 16.0,
                period_y_px = 16.0,
            })
            carriers[#carriers + 1] = nc
            json.array(carriers)
            ModStudioInspector._carrier_open[tostring(fid) .. ":" .. nid] = true
            dirty = true
        end
        cy = cy + 26

        -- Build cross-carrier source options
        local mut_act = nil
        for ci, c in ipairs(carriers) do
            local ckey = tostring(fid) .. ":" .. tostring(c.id)
            local cid = uid .. "c_" .. tostring(c.id) .. "_"
            if ModStudioInspector._carrier_open[ckey] == nil then
                ModStudioInspector._carrier_open[ckey] = (ci == 1)
            end
            local is_open = (ModStudioInspector._carrier_open[ckey] == true)
            local is_solo = (c.solo == true)

            -- Carrier Header Row: [ON] [S] Name [↑] [↓] [Dup] [×]
            local hdr_h = 24
            UI.set_color(is_solo and (UI.theme.accent_bg or UI.theme.surface_hi) or UI.theme.surface_hi)
            love.graphics.rectangle("fill", x, cy, w, hdr_h)
            UI.solid_rect_outline(x, cy, w, hdr_h, is_solo and (UI.theme.accent or UI.theme.border_solid) or UI.theme.border_dotted)

            local en_w = 26
            local so_w = 20
            if UI.button(cid .. "en", c.enabled ~= false and "ON" or "OF", x + 2, cy + 2, en_w, 20, {
                active = (c.enabled ~= false), ghost = (c.enabled == false), font = f_xs, align = "center",
            }) then
                c.enabled = not (c.enabled ~= false)
                dirty = true
            end
            if UI.button(cid .. "solo", "S", x + 2 + en_w + 2, cy + 2, so_w, 20, {
                active = is_solo, ghost = not is_solo, font = f_xs, align = "center", tooltip = "Solo this carrier output",
            }) then
                c.solo = not is_solo
                dirty = true
            end

            local rx = x + w - 2
            local del_w = 20
            local dup_w = 26
            local arr_w = 17
            rx = rx - del_w
            if UI.button(cid .. "del", "×", rx, cy + 2, del_w, 20, { danger = true, disabled = (#carriers <= 1), font = f_xs, align = "center", tooltip = "Delete carrier" }) then
                if #carriers > 1 then
                    local deps = find_carrier_dependents(carriers, c.id)
                    if #deps > 0 then
                        ModStudioInspector._pending_del[ckey] = table.concat(deps, ", ")
                    else
                        mut_act = { kind = "delete", idx = ci }
                    end
                end
            end
            rx = rx - dup_w - 2
            if UI.button(cid .. "dup", "Dup", rx, cy + 2, dup_w, 20, { ghost = true, disabled = (#carriers >= 8), font = f_xs, align = "center", tooltip = "Duplicate carrier with new stable ID" }) then
                if #carriers < 8 then
                    mut_act = { kind = "dup", idx = ci }
                end
            end
            rx = rx - arr_w - 2
            if UI.button(cid .. "dn", "↓", rx, cy + 2, arr_w, 20, { ghost = true, disabled = (ci >= #carriers), font = f_xs, align = "center", tooltip = "Move carrier down" }) then
                if ci < #carriers then mut_act = { kind = "swap", a = ci, b = ci + 1 } end
            end
            rx = rx - arr_w - 2
            if UI.button(cid .. "up", "↑", rx, cy + 2, arr_w, 20, { ghost = true, disabled = (ci <= 1), font = f_xs, align = "center", tooltip = "Move carrier up" }) then
                if ci > 1 then mut_act = { kind = "swap", a = ci, b = ci - 1 } end
            end

            local lx = x + 2 + en_w + 2 + so_w + 5
            local lw = math.max(20, rx - lx - 3)
            local clbl = (is_open and "▾ " or "▸ ") .. tostring(c.name or c.id)
            if UI.in_rect(lx, cy, lw, hdr_h) and UI.active_id == nil and UI.pressed then
                ModStudioInspector._carrier_open[ckey] = not is_open
                is_open = not is_open
            end
            love.graphics.setFont(f_xs)
            UI.set_color(c.enabled ~= false and UI.theme.text or UI.theme.text_muted)
            love.graphics.print(UI.truncate(f_xs, clbl, lw), lx, cy + 5)
            cy = cy + hdr_h

            -- Dependency Warning Banner when deleting a carrier referenced by another carrier!
            if ModStudioInspector._pending_del[ckey] then
                local wmsg = "! Referenced by: " .. tostring(ModStudioInspector._pending_del[ckey]) .. ". Delete anyway?"
                local _, wlines = f_xs:getWrap(wmsg, math.max(40, w - 12))
                local wh = #wlines * (f_xs:getHeight() + 2) + 30
                UI.set_color(UI.theme.danger_bg)
                love.graphics.rectangle("fill", x, cy, w, wh)
                UI.solid_rect_outline(x, cy, w, wh, UI.theme.danger)
                UI.set_color(UI.theme.danger)
                love.graphics.printf(wmsg, x + 6, cy + 5, math.max(40, w - 12), "left")
                local bw2 = math.floor((w - 16) * 0.5)
                if UI.button(cid .. "cdel", "Confirm Delete", x + 6, cy + wh - 24, bw2, 20, { danger = true, font = f_xs, align = "center" }) then
                    ModStudioInspector._pending_del[ckey] = nil
                    mut_act = { kind = "delete", idx = ci, clear_refs = c.id }
                end
                if UI.button(cid .. "ccan", "Cancel", x + 10 + bw2, cy + wh - 24, w - 16 - bw2, 20, { ghost = true, font = f_xs, align = "center" }) then
                    ModStudioInspector._pending_del[ckey] = nil
                end
                cy = cy + wh + 2
            end

            -- Expanded Carrier Controls
            if is_open then
                local ix = x + 6
                local iw = math.max(80, w - 12)
                local body_y0 = cy
                cy = cy + 6

                local geo, geoc, geoh = UI.select_list(cid .. "geo", "Geometry", GEOMETRY_OPTS, c.geometry or "lines", ix, cy, iw)
                if geoc then c.geometry = geo; dirty = true end
                cy = cy + (geoh or 24)

                if c.geometry ~= "solid_fill" then
                    local wf, wfc, wfh = UI.switcher(cid .. "wf", "Waveform", WAVEFORM_OPTS, c.waveform or "crest", ix, cy, iw)
                    if wfc then c.waveform = wf; dirty = true end
                    cy = cy + (wfh or 24)

                    local pxv, pxc, pxh = UI.slider(cid .. "px", "Period X", c.period_x_px or 16.0, 2.0, 240.0, ix, cy, iw, { default = 16.0, suffix = "px" })
                    if pxc then c.period_x_px = pxv; dirty = true end
                    cy = cy + pxh

                    local pyv, pyc, pyh = UI.slider(cid .. "py", "Period Y", c.period_y_px or 16.0, 2.0, 240.0, ix, cy, iw, { default = 16.0, suffix = "px" })
                    if pyc then c.period_y_px = pyv; dirty = true end
                    cy = cy + pyh

                    local ang, angc, angh = UI.slider(cid .. "ang", "Angle", c.angle_deg or 0.0, -180.0, 180.0, ix, cy, iw, { default = 0.0, suffix = "°" })
                    if angc then c.angle_deg = ang; dirty = true end
                    cy = cy + angh

                    if c.geometry == "diamond_lattice" or c.geometry == "crossed_lines" then
                        local cang, cangc, cangh = UI.slider(cid .. "cang", "Cross Angle", c.cross_angle_deg or -45.0, -180.0, 180.0, ix, cy, iw, { default = -45.0, suffix = "°" })
                        if cangc then c.cross_angle_deg = cang; dirty = true end
                        cy = cy + cangh
                    end

                    -- Phase (turns) keyframeable via anim_slider!
                    local ph_path = "carriers." .. tostring(c.id) .. ".phase_turns"
                    local phv, phc, phh
                    if anim_slider then
                        phv, phc, phh = anim_slider(cid .. "ph", "Phase (turns)", ph_path, c.phase_turns or 0.0, -4.0, 4.0, ix, cy, iw, { default = 0.0, suffix = " t" })
                    else
                        phv, phc, phh = UI.slider(cid .. "ph", "Phase (turns)", c.phase_turns or 0.0, -4.0, 4.0, ix, cy, iw, { default = 0.0, suffix = " t" })
                    end
                    if phc then c.phase_turns = phv; dirty = true end
                    cy = cy + phh

                    local plr, plrc, plrh = UI.slider(cid .. "plr", "Phase Loop Rate", c.phase_loop_rate or 0.0, -8.0, 8.0, ix, cy, iw, { int = true, default = 0, suffix = " t/loop" })
                    if plrc then c.phase_loop_rate = math.floor(plr + 0.5); dirty = true end
                    cy = cy + plrh

                    local lwv, lwc, lwh = UI.slider(cid .. "lw", "Line Width", c.line_width_px or 1.4, 0.2, 24.0, ix, cy, iw, { default = 1.4, suffix = "px" })
                    if lwc then c.line_width_px = lwv; dirty = true end
                    cy = cy + lwh

                    local sfv, sfc, sfh = UI.slider(cid .. "sf", "Softness", c.softness_px or 0.5, 0.0, 6.0, ix, cy, iw, { default = 0.5, suffix = "px" })
                    if sfc then c.softness_px = sfv; dirty = true end
                    cy = cy + sfh

                    if c.geometry == "dotted_lines" then
                        local dp, dpc, dph = UI.slider(cid .. "dp", "Tangent Dot Pitch", c.dot_pitch_px or 4.0, 1.5, 48.0, ix, cy, iw, { default = 4.0, suffix = "px" })
                        if dpc then c.dot_pitch_px = dp; dirty = true end
                        cy = cy + dph

                        local dd, ddc, ddh = UI.slider(cid .. "dd", "Dot Duty Cycle", c.dot_duty or 0.35, 0.05, 0.95, ix, cy, iw, { default = 0.35 })
                        if ddc then c.dot_duty = dd; dirty = true end
                        cy = cy + ddh
                    end

                    local mm, mmc, mmh = UI.select_list(cid .. "mm", "Modulation Mode", MOD_MODE_OPTS, c.mod_mode or "phase_mod", ix, cy, iw)
                    if mmc then c.mod_mode = mm; dirty = true end
                    cy = cy + (mmh or 24)

                    if (c.mod_mode or "phase_mod") ~= "none" then
                        local md, mdc, mdh = UI.slider(cid .. "md", "Mod Depth", c.mod_depth or 0.4, -4.0, 4.0, ix, cy, iw, { default = 0.4 })
                        if mdc then c.mod_depth = md; dirty = true end
                        cy = cy + mdh
                    end

                    local dcell, dcc, dch = UI.slider(cid .. "dc", "Decision Cell", c.decision_cell_px or 2.0, 0.5, 32.0, ix, cy, iw, { default = 2.0, suffix = "px" })
                    if dcc then c.decision_cell_px = dcell; dirty = true end
                    cy = cy + dch

                    local jit, jitc, jith = UI.slider(cid .. "jit", "Jitter", c.jitter_px or 0.15, 0.0, 8.0, ix, cy, iw, { default = 0.15, suffix = "px" })
                    if jitc then c.jitter_px = jit; dirty = true end
                    cy = cy + jith

                    local drp, drpc, drph = UI.slider(cid .. "drp", "Dropout", c.dropout or 0.0, 0.0, 0.95, ix, cy, iw, { default = 0.0 })
                    if drpc then c.dropout = drp; dirty = true end
                    cy = cy + drph
                end

                -- Tonal Band (low, high, feather) + Alpha Override
                local blo, bloc, bloh = UI.slider(cid .. "blo", "Tonal Band Low", c.band_low or 0.0, 0.0, 1.0, ix, cy, iw, { default = 0.0 })
                if bloc then c.band_low = blo; dirty = true end
                cy = cy + bloh

                local bhi, bhic, bhih = UI.slider(cid .. "bhi", "Tonal Band High", c.band_high or 1.0, 0.0, 1.0, ix, cy, iw, { default = 1.0 })
                if bhic then c.band_high = bhi; dirty = true end
                cy = cy + bhih

                local bft, bftc, bfth = UI.slider(cid .. "bft", "Band Feather", c.band_feather or 0.12, 0.0, 0.5, ix, cy, iw, { default = 0.12 })
                if bftc then c.band_feather = bft; dirty = true end
                cy = cy + bfth

                local ao, aoc, aoh = UI.toggle(cid .. "ao", "Alpha Override (Subject Silhouette)", c.alpha_override == true, ix, cy, iw)
                if aoc then c.alpha_override = ao; dirty = true end
                cy = cy + (aoh or 20)

                -- Emission Gain (HDR) & Blend Op
                local eg, egc, egh = UI.slider(cid .. "eg", "Emission Gain (HDR)", c.emission_gain or 1.5, 0.0, 6.0, ix, cy, iw, { default = 1.5, suffix = "x" })
                if egc then c.emission_gain = eg; dirty = true end
                cy = cy + egh

                local bop, bopc, boph = UI.switcher(cid .. "bop", "Blend Op", BLEND_OP_OPTS, c.blend_op or "add", ix, cy, iw)
                if bopc then c.blend_op = bop; dirty = true end
                cy = cy + (boph or 24)

                -- Cross-Carrier Source Routing
                local x_opts = { { value = "", label = "Primary Guide (None)" } }
                for _, other in ipairs(carriers) do
                    if other.id ~= c.id then
                        x_opts[#x_opts + 1] = { value = other.id, label = "Carrier: " .. tostring(other.name or other.id) }
                    end
                end
                local xsrc, xsrcc, xsrch = UI.select_list(cid .. "xsrc", "Cross-Carrier Source", x_opts, c.source_carrier_id or "", ix, cy, iw)
                if xsrcc then c.source_carrier_id = xsrc; dirty = true end
                cy = cy + (xsrch or 24) + 4

                UI.solid_rect_outline(x, body_y0, w, cy - body_y0, UI.theme.border_dotted)
            end

            cy = cy + 6
        end

        if mut_act then
            if mut_act.kind == "delete" then
                if mut_act.clear_refs then
                    for _, other in ipairs(carriers) do
                        if other.source_carrier_id == mut_act.clear_refs then
                            other.source_carrier_id = ""
                        end
                    end
                end
                table.remove(carriers, mut_act.idx)
                json.array(carriers)
                dirty = true
            elseif mut_act.kind == "swap" then
                local tmp = carriers[mut_act.a]
                carriers[mut_act.a] = carriers[mut_act.b]
                carriers[mut_act.b] = tmp
                dirty = true
            elseif mut_act.kind == "dup" then
                local clone = deep_copy(carriers[mut_act.idx])
                clone.id = next_carrier_id(carriers)
                clone.name = tostring(clone.name or "Carrier") .. " Copy"
                clone.solo = false
                if type(clone.color_srgb) == "table" then json.array(clone.color_srgb) end
                table.insert(carriers, mut_act.idx + 1, clone)
                json.array(carriers)
                ModStudioInspector._carrier_open[tostring(fid) .. ":" .. clone.id] = true
                dirty = true
            end
        end

    -- =========================================================================
    -- TAB 3: EXPERT (Diagnostics, SamplingSettings, Tonal Mix, Glare, Package)
    -- =========================================================================
    else
        cy = draw_section_title("DIAGNOSTIC OUTPUT PORT (13 PORTS)", x, cy, w)
        local diag, diagc, diagh = UI.select_list(uid .. "diag", "Diagnostic View", DIAGNOSTIC_OPTS, ms.diagnostic or "final", x, cy, w)
        if diagc then
            ms.diagnostic = diag
            fx.string_params.diagnostic = diag
            dirty = true
        end
        cy = cy + (diagh or 24) + 4

        cy = draw_section_title("INDEPENDENT SAMPLING SETTINGS", x, cy, w)
        local sm = ms.sampling
        local exp_v, exp_c, exp_h = UI.switcher(uid .. "s_mode", "Sampling Policy", {
            { value = "clean",        label = "Clean (AA)" },
            { value = "experimental", label = "Experimental (Alias)" },
        }, sm.experimental_mode and "experimental" or "clean", x, cy, w)
        if exp_c then
            sm.experimental_mode = (exp_v == "experimental")
            fx.params.experimental_sampling = sm.experimental_mode and 1.0 or 0.0
            dirty = true
        end
        cy = cy + (exp_h or 24)

        local ss, ssc, ssh = UI.slider(uid .. "s_src", "Source Scale", sm.source_res_scale or 1.0, 0.125, 2.0, x, cy, w, { default = 1.0, suffix = "x" })
        if ssc then sm.source_res_scale = ss; dirty = true end
        cy = cy + ssh

        local gs, gsc, gsh = UI.slider(uid .. "s_gsm", "Guide Smooth", sm.guide_smooth_px or 1.5, 0.0, 32.0, x, cy, w, { default = 1.5, suffix = "px" })
        if gsc then sm.guide_smooth_px = gs; dirty = true end
        cy = cy + gsh

        local dsh, dshc, dshh = UI.toggle(uid .. "s_dsh", "Decision Sample-Hold", sm.decision_sample_hold == true, x, cy, w)
        if dshc then sm.decision_sample_hold = dsh; dirty = true end
        cy = cy + (dshh or 20)

        local psnap, psnapc, psnaph = UI.slider(uid .. "s_ps", "Phase Snap Steps (0 = Off)", sm.experimental_phase_snap or 0, 0, 64, x, cy, w, { int = true, default = 0 })
        if psnapc then sm.experimental_phase_snap = math.floor(psnap + 0.5); dirty = true end
        cy = cy + psnaph + 4

        cy = draw_section_title("TONAL MIX POLICY", x, cy, w)
        local tm, tmc, tmh = UI.switcher(uid .. "tmix", "Tonal Mix Mode", TONAL_MIX_OPTS, ms.tonal_mix_mode or "normalized_partition", x, cy, w)
        if tmc then ms.tonal_mix_mode = tm; dirty = true end
        cy = cy + (tmh or 24) + 4

        cy = draw_section_title("MULTISCALE OPTICAL GLARE (HDR)", x, cy, w)
        local gl = ms.glare
        local ge, gec, geh = UI.toggle(uid .. "g_en", "Enable Multiscale Glare", gl.enabled ~= false, x, cy, w)
        if gec then gl.enabled = ge; dirty = true end
        cy = cy + (geh or 20)

        if gl.enabled ~= false then
            local gth, gthc, gthh = UI.slider(uid .. "g_th", "Threshold (Linear)", gl.threshold or 0.65, 0.0, 4.0, x, cy, w, { default = 0.65 })
            if gthc then gl.threshold = gth; dirty = true end; cy = cy + gthh

            local gkn, gknc, gknh = UI.slider(uid .. "g_kn", "Soft Knee", gl.knee or 0.25, 0.0, 1.0, x, cy, w, { default = 0.25 })
            if gknc then gl.knee = gkn; dirty = true end; cy = cy + gknh

            local gnr, gnrc, gnrh = UI.slider(uid .. "g_nr", "Near Radius", gl.near_radius_px or 2.0, 0.5, 16.0, x, cy, w, { default = 2.0, suffix = "px" })
            if gnrc then gl.near_radius_px = gnr; dirty = true end; cy = cy + gnrh

            local gmr, gmrc, gmrh = UI.slider(uid .. "g_mr", "Medium Radius", gl.medium_radius_px or 8.0, 2.0, 48.0, x, cy, w, { default = 8.0, suffix = "px" })
            if gmrc then gl.medium_radius_px = gmr; dirty = true end; cy = cy + gmrh

            local gwr, gwrc, gwrh = UI.slider(uid .. "g_wr", "Wide Radius", gl.wide_radius_px or 36.0, 6.0, 128.0, x, cy, w, { default = 36.0, suffix = "px" })
            if gwrc then gl.wide_radius_px = gwr; dirty = true end; cy = cy + gwrh

            local gnw, gnwc, gnwh = UI.slider(uid .. "g_nw", "Near Weight", gl.near_weight or 0.50, 0.0, 1.0, x, cy, w, { default = 0.50 })
            if gnwc then gl.near_weight = gnw; dirty = true end; cy = cy + gnwh

            local gmw, gmwc, gmwh = UI.slider(uid .. "g_mw", "Medium Weight", gl.medium_weight or 0.32, 0.0, 1.0, x, cy, w, { default = 0.32 })
            if gmwc then gl.medium_weight = gmw; dirty = true end; cy = cy + gmwh

            local gww, gwwc, gwwh = UI.slider(uid .. "g_ww", "Wide Weight", gl.wide_weight or 0.18, 0.0, 1.0, x, cy, w, { default = 0.18 })
            if gwwc then gl.wide_weight = gww; dirty = true end; cy = cy + gwwh

            local gst, gstc, gsth = UI.slider(uid .. "g_st", "Glare Strength", gl.strength or 0.75, 0.0, 3.0, x, cy, w, { default = 0.75 })
            if gstc then gl.strength = gst; dirty = true end; cy = cy + gsth

            local gev, gevc, gevh = UI.slider(uid .. "g_ev", "Output Exposure", gl.exposure_ev or 0.0, -3.0, 3.0, x, cy, w, { default = 0.0, suffix = " EV" })
            if gevc then gl.exposure_ev = gev; dirty = true end; cy = cy + gevh
        end
        cy = cy + 4

        -- JSON Group Package Export / Import (CC-28, CC-T33)
        cy = draw_section_title("GROUP PACKAGE (JSON)", x, cy, w)
        local hw = math.floor((w - 6) * 0.5)
        if UI.button(uid .. "pkg_exp", "Export JSON…", x, cy, hw, 23, { ghost = true, font = f_xs, align = "center", tooltip = "Export validated Modulation Studio GroupPackage JSON" }) then
            local pkg = {
                format_version = 1,
                required_engine_version = "3.1.0",
                id = "pkg_" .. tostring(ms.preset_id or "custom"),
                name = tostring(fx.name or "Modulation Studio"),
                category = "Signal & Synthesis",
                description = "Modulation Studio editable multi-carrier package",
                required_capabilities = json.array({ "modulation_studio" }),
                macros = ms.macros or default_macros(),
                payload_json = ms,
            }
            local ok_e, encoded = pcall(json.encode, pkg)
            if ok_e and encoded then
                local stem = tostring(ms.preset_id or "modulation_studio"):gsub("[^%w%-%_]", "_")
                local outp, dlg_err = Dialogs.save_file("Export Group Package JSON", stem .. ".json", "JSON Package", "*.json")
                if dlg_err then
                    ModStudioInspector._status_note[fid] = { text = tostring(dlg_err), err = true }
                elseif outp then
                    local fh, ferr = io.open(outp, "wb")
                    if fh then
                        fh:write(encoded)
                        fh:close()
                        ModStudioInspector._status_note[fid] = { text = "Saved package -> " .. tostring(outp), err = false }
                        if dispatch then dispatch("ui.notify_ok", "Exported Group Package JSON") end
                    else
                        ModStudioInspector._status_note[fid] = { text = "Write error: " .. tostring(ferr), err = true }
                    end
                end
            else
                ModStudioInspector._status_note[fid] = { text = "Encode error: " .. tostring(encoded), err = true }
            end
        end
        if UI.button(uid .. "pkg_imp", "Import JSON…", x + hw + 6, cy, w - hw - 6, 23, { ghost = true, font = f_xs, align = "center", tooltip = "Import and validate a Modulation Studio GroupPackage JSON" }) then
            local inp, dlg_err = Dialogs.open_file("Import Group Package JSON", "JSON Package", "*.json")
            if dlg_err then
                ModStudioInspector._status_note[fid] = { text = tostring(dlg_err), err = true }
            elseif inp then
                local fh, ferr = io.open(inp, "rb")
                if not fh then
                    ModStudioInspector._status_note[fid] = { text = "Read error: " .. tostring(ferr), err = true }
                else
                    local raw = fh:read("*a")
                    fh:close()
                    if not raw or #raw == 0 or #raw > 2 * 1024 * 1024 then
                        ModStudioInspector._status_note[fid] = { text = "Invalid or oversized package (>2 MB)", err = true }
                    else
                        local ok_d, parsed = pcall(json.decode, raw)
                        if not ok_d or type(parsed) ~= "table" then
                            ModStudioInspector._status_note[fid] = { text = "Invalid JSON package format", err = true }
                        elseif type(parsed.payload_json) ~= "table" or type(parsed.payload_json.carriers) ~= "table" then
                            ModStudioInspector._status_note[fid] = { text = "Package missing valid Modulation Studio payload_json.carriers", err = true }
                        else
                            local loaded = parsed.payload_json
                            json.array(loaded.carriers)
                            if type(parsed.macros) == "table" then
                                json.array(parsed.macros)
                                loaded.macros = parsed.macros
                                for _, m in ipairs(parsed.macros) do
                                    if type(m) == "table" and m.id and type(m.value) == "number" then
                                        fx.params[m.id] = m.value
                                    end
                                end
                            end
                            fx.modulation_studio = loaded
                            fx.string_params.preset_id = loaded.preset_id or "emissive_lattice"
                            fx.string_params.guide_source = loaded.guide_source or "input_luma"
                            fx.string_params.diagnostic = loaded.diagnostic or "final"
                            ModStudioInspector._status_note[fid] = { text = "Imported '" .. tostring(parsed.name or inp) .. "'", err = false }
                            if dispatch then dispatch("ui.notify_ok", "Imported Group Package JSON") end
                            dirty = true
                        end
                    end
                end
            end
        end
        cy = cy + 28

        local note = ModStudioInspector._status_note[fid]
        if note and note.text then
            love.graphics.setFont(f_xs)
            UI.set_color(note.err and UI.theme.danger or (UI.theme.accent or UI.theme.text_dim))
            love.graphics.print(UI.truncate(f_xs, note.text, w), x, cy)
            cy = cy + 16
        end
    end

    return cy, dirty
end

return ModStudioInspector
