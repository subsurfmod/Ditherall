-- Authoritative Schema-Driven Inspector, Multi-Stop Gradient Editor & Layer Mask UI
-- Driven directly by `catalog.effect_schemas` exported by Rust (`registry.rs`) so
-- ranges, units, modes, and conditional visibility are NEVER duplicated in Lua.

local UI = require("lib.ui")
local json = require("lib.json")

local Inspector = {}

Inspector.state = {
    advanced_by_key = {},
    selected_stop = 1,
    mask_open = false,
    grad_open = true,
    group_open = {},
}

local FLORAL_STOPS = {
    { id = "stop_1", position = 0.00, srgb = { 255, 173, 36 } },
    { id = "stop_2", position = 0.18, srgb = { 255, 112, 32 } },
    { id = "stop_3", position = 0.34, srgb = { 255, 75, 25 } },
    { id = "stop_4", position = 0.48, srgb = { 255, 22, 141 } },
    { id = "stop_5", position = 0.64, srgb = { 186, 64, 255 } },
    { id = "stop_6", position = 0.82, srgb = { 80, 118, 255 } },
    { id = "stop_7", position = 1.00, srgb = { 238, 230, 255 } },
}

local PHOSPHOR_CHIPS = {
    { "amb", { 255, 173, 36 } },
    { "org", { 255, 102, 24 } },
    { "mag", { 255, 22, 141 } },
    { "vio", { 186, 64, 255 } },
    { "blu", { 80, 118, 255 } },
    { "cyn", { 64, 240, 220 } },
    { "grn", { 56, 236, 128 } },
    { "wht", { 244, 238, 255 } },
    { "blk", { 8, 4, 1 } },
}

local function extract_stop_num_id(stop, fallback_idx)
    if type(stop) == "table" and stop.id ~= nil then
        if type(stop.id) == "number" and stop.id >= 1 then
            return math.floor(stop.id)
        end
        local s = tostring(stop.id)
        local n = tonumber(s:match("(%d+)$"))
        if n and n >= 1 then return math.floor(n) end
    end
    return math.max(1, math.floor(tonumber(fallback_idx) or 1))
end

local function ensure_stop_ids(stops, existing_num_ids)
    if type(stops) ~= "table" then return end
    local used = {}
    -- First pass: record valid unique existing IDs
    for i, s in ipairs(stops) do
        if type(s) == "table" then
            if (s.id == nil or s.id == "") and type(existing_num_ids) == "table" and existing_num_ids[i] and existing_num_ids[i] >= 1 then
                s.id = "stop_" .. tostring(math.floor(existing_num_ids[i]))
            end
            if s.id ~= nil and s.id ~= "" then
                local sid = tostring(s.id)
                if not used[sid] then
                    s.id = sid
                    used[sid] = true
                else
                    s.id = nil -- duplicate; reassign below
                end
            end
        end
    end
    -- Second pass: assign deterministic unique "stop_<n>" to any stop lacking an ID
    local next_n = 1
    for i, s in ipairs(stops) do
        if type(s) == "table" and (s.id == nil or s.id == "") then
            local cand = "stop_" .. tostring(i)
            if not used[cand] then
                s.id = cand
                used[cand] = true
            else
                while used["stop_" .. tostring(next_n)] do
                    next_n = next_n + 1
                end
                s.id = "stop_" .. tostring(next_n)
                used[s.id] = true
                next_n = next_n + 1
            end
        end
    end
end

local function next_unique_stop_id(stops)
    local used = {}
    local max_n = 0
    for i, s in ipairs(stops or {}) do
        if type(s) == "table" and s.id ~= nil then
            used[tostring(s.id)] = true
            local n = extract_stop_num_id(s, i)
            if n > max_n then max_n = n end
        end
    end
    local n = math.max(max_n + 1, #(stops or {}) + 1)
    while used["stop_" .. tostring(n)] do
        n = n + 1
    end
    return "stop_" .. tostring(n)
end

function Inspector.sync_gradient_stop_ids(spec)
    if type(spec) ~= "table" or type(spec.gradient) ~= "table" then return end
    ensure_stop_ids(spec.gradient, spec.gradient_stop_ids)
    local ids = {}
    local used = {}
    local next_n = 1
    for i, s in ipairs(spec.gradient) do
        local n = extract_stop_num_id(s, i)
        if used[n] then
            while used[next_n] do next_n = next_n + 1 end
            n = next_n
            s.id = "stop_" .. tostring(n)
        end
        used[n] = true
        ids[i] = n
    end
    spec.gradient_stop_ids = json.array(ids)
end

local function copy_stops(src)
    local out = {}
    for i, s in ipairs(src) do
        out[#out + 1] = {
            id = (s.id ~= nil and s.id ~= "") and tostring(s.id) or ("stop_" .. tostring(i)),
            position = s.position,
            srgb = { s.srgb[1], s.srgb[2], s.srgb[3] },
        }
    end
    ensure_stop_ids(out)
    return out
end

function Inspector.default_floral_stops()
    return copy_stops(FLORAL_STOPS)
end

function Inspector.default_spectral_settings()
    return {
        renderer_version = 1,
        mode = "dual_carrier",
        diagnostic = "final",
        absolute_pixels = false,
        background_spacing_px = 64.0,
        highlight_spacing_px = 4.5,
        angle_deg = 0.0,
        phase_offset_rad = 0.0,
        fine_phase_offset_rad = 0.0,
        phase_amplitude_rad = 8.0,
        coarse_phase_amplitude_rad = 3.0,
        fine_phase_amplitude_rad = 8.0,
        density_gamma = 1.7,
        density_mix = 0.8,
        phase_memory = "continuous",
        fine_gate_low = 0.12,
        fine_gate_high = 0.50,
        line_width_px = 1.1,
        fine_width_px = 0.8,
        waveform = "crest",
        pulse_duty = 0.28,
        edge_softness_px = 0.5,
        rgb_phase_offsets = { 0.0, 2.0, 4.0 },
        guide = {
            source = "luma709",
            black = 0.04,
            white = 0.85,
            gamma = 1.0,
            blur_px = 0.8,
            invert = false,
            edge_mix = 0.0,
        },
        jitter_px = 0.45,
        jitter_scale_px = 1.8,
        wander_px = 1.2,
        wander_scale_px = 24.0,
        dropout = 0.16,
        dropout_scale_px = 2.0,
        stipple_amount = 0.35,
        stipple_density = 0.025,
        stipple_radius_px = 0.45,
        stipple_edge_mix = 0.30,
        ambient_dust = 0.0,
        seed = "42",
        color_mode = "gradient",
        gradient_interp = "linear_rgb",
        gradient = copy_stops(FLORAL_STOPS),
        gradient_stop_ids = json.array({ 1, 2, 3, 4, 5, 6, 7 }),
        background_rgb = { 8, 4, 1 },
        monochrome_rgb = { 255, 173, 36 },
        background_trace_gain = 0.65,
        emission_gain = 2.4,
        core_whitening = 0.35,
        color_gamma = 0.8,
        glow = {
            enabled = true,
            threshold_mode = "max_channel",
            threshold = 0.20,
            knee = 0.15,
            strength = 1.20,
            near_radius_px = 2.0,
            medium_radius_px = 6.0,
            wide_radius_px = 18.0,
            near_weight = 0.60,
            medium_weight = 0.30,
            wide_weight = 0.10,
            exposure_ev = 0.0,
            tonemap = "peak_preserving",
            tint = { 255, 255, 255 },
        },
        phase_speed_rad_s = 0.0,
        noise_motion = "locked",
        noise_speed_px_s = 0.0,
        alpha_policy = "opaque_canvas",
        sampling = "auto",
    }
end

local function format_unit_suffix(unit)
    if not unit or unit == "" then return "" end
    if unit == "deg" then return "°" end
    if unit == "px" or unit == "s" or unit == "x" or unit == "f" then return unit end
    return " " .. unit
end

local function check_condition(cond, get_str)
    if not cond or not cond.key then return true end
    local raw = get_str(cond.key)
    local cur
    if type(raw) == "boolean" then
        cur = raw and "true" or "false"
    else
        cur = tostring(raw or "")
    end
    local cur_lo = cur:lower()
    for _, v in ipairs(cond.values or {}) do
        local vs = tostring(v)
        if cur == vs or cur_lo == vs:lower() then return true end
    end
    return false
end

local function sample_stops_rgb(stops, t)
    if not stops or #stops == 0 then return 1, 0.68, 0.14 end
    if #stops == 1 or t <= stops[1].position then
        local c = stops[1].srgb
        return c[1] / 255, c[2] / 255, c[3] / 255
    end
    local last = stops[#stops]
    if t >= last.position then
        local c = last.srgb
        return c[1] / 255, c[2] / 255, c[3] / 255
    end
    for i = 1, #stops - 1 do
        local a, b = stops[i], stops[i + 1]
        if t >= a.position and t <= b.position then
            local span = math.max(1e-5, b.position - a.position)
            local f = (t - a.position) / span
            return (a.srgb[1] + (b.srgb[1] - a.srgb[1]) * f) / 255,
                   (a.srgb[2] + (b.srgb[2] - a.srgb[2]) * f) / 255,
                   (a.srgb[3] + (b.srgb[3] - a.srgb[3]) * f) / 255
        end
    end
    return 1, 1, 1
end

local function sort_stops(stops)
    table.sort(stops, function(a, b) return a.position < b.position end)
end

-- Interactive Multi-Stop Gradient Stop Editor (Modulation Spec §7.3 + Audit §8.10 + ENG-T22)
-- Preserves stable `stop.id` across reorders/insertions and exposes `[◇]` / `[f]` animation hooks.
function Inspector.draw_gradient_editor(id_prefix, stops, x, y, w, palette_colors, callbacks)
    local cy = y
    local changed = false
    callbacks = callbacks or {}
    if not stops or #stops == 0 then
        stops = copy_stops(FLORAL_STOPS)
        changed = true
    else
        ensure_stop_ids(stops, callbacks.existing_stop_ids)
    end
    Inspector.state.selected_stop = math.max(1, math.min(#stops, Inspector.state.selected_stop or 1))

    local grad_title = callbacks.title or ("gradient ramp (" .. #stops .. " stops)")
    local exp, gh = UI.group_header(id_prefix .. "_gh", grad_title, Inspector.state.grad_open, x, cy, w)
    Inspector.state.grad_open = exp
    cy = cy + gh
    if not exp then return stops, changed, cy - y end

    -- Live multi-stop ramp bar
    local bar_h = 20
    local segs = 48
    local seg_w = w / segs
    for i = 0, segs - 1 do
        local t = i / (segs - 1)
        local r, g, b = sample_stops_rgb(stops, t)
        love.graphics.setColor(r, g, b, 1)
        love.graphics.rectangle("fill", x + i * seg_w, cy, seg_w + 1, bar_h)
    end
    UI.dotted_rect(x, cy, w, bar_h)
    cy = cy + bar_h + 2

    -- Clickable stop markers under bar
    local pin_h = 16
    for i, st in ipairs(stops) do
        local px = math.floor(x + st.position * (w - 12))
        local is_sel = (Inspector.state.selected_stop == i)
        if UI.color_swatch(id_prefix .. "_st_" .. i, st.srgb, px, cy, 12, 12, is_sel) then
            Inspector.state.selected_stop = i
        end
    end
    cy = cy + pin_h + 4

    -- Stop action buttons
    local b4 = math.floor((w - 9) / 4)
    if UI.button(id_prefix .. "_add", "+ stop", x, cy, b4, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        local cur = stops[Inspector.state.selected_stop]
        local np = math.min(0.99, math.max(0.01, (cur.position + 0.5) * 0.5))
        local r, g, b = sample_stops_rgb(stops, np)
        local new_stop = {
            id = next_unique_stop_id(stops),
            position = np,
            srgb = { math.floor(r * 255), math.floor(g * 255), math.floor(b * 255) },
        }
        stops[#stops + 1] = new_stop
        sort_stops(stops)
        for i, s in ipairs(stops) do
            if s == new_stop then Inspector.state.selected_stop = i; break end
        end
        changed = true
    end
    if UI.button(id_prefix .. "_del", "- del", x + (b4 + 3), cy, b4, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) and #stops > 2 then
        table.remove(stops, Inspector.state.selected_stop)
        Inspector.state.selected_stop = math.max(1, math.min(#stops, Inspector.state.selected_stop))
        changed = true
    end
    if UI.button(id_prefix .. "_flr", "floral", x + (b4 + 3) * 2, cy, b4, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        stops = copy_stops(FLORAL_STOPS)
        Inspector.state.selected_stop = 1
        changed = true
    end
    if UI.button(id_prefix .. "_pal", "from pal", x + (b4 + 3) * 3, cy, w - (b4 + 3) * 3, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        if palette_colors and #palette_colors >= 2 then
            local ns = {}
            local n = math.min(#palette_colors, 12)
            for i = 1, n do
                local c = palette_colors[i]
                ns[#ns + 1] = {
                    id = "stop_" .. tostring(i),
                    position = (i - 1) / math.max(1, n - 1),
                    srgb = { c[1], c[2], c[3] },
                }
            end
            stops = ns
            Inspector.state.selected_stop = 1
            changed = true
        end
    end
    cy = cy + 28

    -- Selected stop position + RGB + quick chips (with optional [◇] keyframe & [f] driver triggers!)
    local sel_idx = Inspector.state.selected_stop
    local cur = stops[sel_idx]
    if cur then
        local stop_tok = (cur.id ~= nil and cur.id ~= "") and tostring(cur.id) or ("stop_" .. tostring(sel_idx))
        local gpref = callbacks.gradient_prefix or "gradient"
        local has_anim_cb = (callbacks.toggle_kf ~= nil) or (callbacks.open_driver ~= nil) or (callbacks.kf_state ~= nil)

        local function stop_slider(sub_id, lbl, comp, base_val, min_v, max_v, def_v, is_int)
            local path = gpref .. "." .. stop_tok .. "." .. comp
            local idx_path = gpref .. "." .. tostring(sel_idx - 1) .. "." .. (comp == "pos" and "position" or comp)
            local opts = {
                default = def_v,
                int = is_int,
                help = "Gradient " .. stop_tok .. " (" .. path .. ")",
            }
            local kf_val = base_val
            if has_anim_cb then
                if callbacks.kf_state then
                    opts.kf_state = callbacks.kf_state(path, idx_path)
                end
                if callbacks.drv_state then
                    opts.drv_state = callbacks.drv_state(path, idx_path)
                end
                if callbacks.eval_info then
                    local ev_txt, ev_num = callbacks.eval_info(path, base_val, is_int, idx_path)
                    if ev_txt then opts.eval_text = ev_txt end
                    if type(ev_num) == "number" then
                        opts.eval_value = ev_num
                        kf_val = ev_num
                    end
                end
            end
            local nv, chg, hh, kfc, drvc = UI.slider(id_prefix .. "_" .. sub_id, lbl, base_val, min_v, max_v, x, cy, w, opts)
            if drvc and callbacks.open_driver then
                callbacks.open_driver(path, lbl, min_v, max_v, def_v, { x = x + w - 22, y = cy, w = 22, h = 22 }, "")
                return base_val, false, hh
            elseif kfc and callbacks.toggle_kf then
                callbacks.toggle_kf(path, kf_val)
                if not callbacks.authoritative_kf then
                    changed = true
                end
                return base_val, false, hh
            end
            return nv, chg, hh
        end

        local np, cp, hp = stop_slider("pos", "stop #" .. sel_idx .. " pos", "pos", cur.position, 0.0, 1.0, cur.position, false)
        if cp then
            cur.position = np
            sort_stops(stops)
            for i, s in ipairs(stops) do
                if s == cur then Inspector.state.selected_stop = i; break end
            end
            changed = true
        end
        cy = cy + hp

        local sr, cr, hr = stop_slider("r", "stop red", "r", cur.srgb[1], 0, 255, cur.srgb[1], true)
        if cr then cur.srgb[1] = math.floor(sr + 0.5); changed = true end; cy = cy + hr
        local sg, cg, hg = stop_slider("g", "stop green", "g", cur.srgb[2], 0, 255, cur.srgb[2], true)
        if cg then cur.srgb[2] = math.floor(sg + 0.5); changed = true end; cy = cy + hg
        local sb, cb, hb = stop_slider("b", "stop blue", "b", cur.srgb[3], 0, 255, cur.srgb[3], true)
        if cb then cur.srgb[3] = math.floor(sb + 0.5); changed = true end; cy = cy + hb

        local cw = math.floor((w - (#PHOSPHOR_CHIPS - 1) * 3) / #PHOSPHOR_CHIPS)
        for i, ch in ipairs(PHOSPHOR_CHIPS) do
            if UI.color_swatch(id_prefix .. "_ch_" .. i, ch[2], x + (i - 1) * (cw + 3), cy, cw, 16, false) then
                cur.srgb[1], cur.srgb[2], cur.srgb[3] = ch[2][1], ch[2][2], ch[2][3]
                changed = true
            end
        end
        cy = cy + 22
    end

    return stops, changed, cy - y
end

-- Shared Per-Layer Mask Editor (Audit §3.2)
function Inspector.draw_mask_editor(layer, x, y, w)
    local cy = y
    local changed = false
    layer.mask = layer.mask or { mode = "none", invert = false, low = 0.15, high = 0.90, feather = 0.12, cx = 0.5, cy = 0.5, rx = 0.35, ry = 0.35 }
    local m = layer.mask

    local title = "layer mask (" .. (m.mode or "none") .. ")"
    local exp, gh = UI.group_header("msk_" .. layer.id, title, Inspector.state.mask_open, x, cy, w)
    Inspector.state.mask_open = exp
    cy = cy + gh
    if not exp then return changed, cy - y end

    local nm, cm, hm = UI.switcher("msk_m_" .. layer.id, "mask shape", {
        { label = "none", value = "none" },
        { label = "luma", value = "luma_range" },
        { label = "ellipse", value = "ellipse" },
        { label = "rect", value = "rectangle" },
    }, m.mode or "none", x, cy, w)
    if cm then m.mode = nm; changed = true end
    cy = cy + hm

    if m.mode ~= "none" then
        local inv, cinv, hinv = UI.toggle("msk_i_" .. layer.id, "invert mask", m.invert == true, x, cy, w)
        if cinv then m.invert = inv; changed = true end; cy = cy + hinv
        local ft, cft, hft = UI.slider("msk_f_" .. layer.id, "feather", m.feather or 0.12, 0.01, 0.45, x, cy, w, { default = 0.12 })
        if cft then m.feather = ft; changed = true end; cy = cy + hft

        if m.mode == "luma_range" then
            local lo, clo, hlo = UI.slider("msk_lo_" .. layer.id, "luma low", m.low or 0.15, 0.0, 0.98, x, cy, w, { default = 0.15 })
            if clo then m.low = lo; changed = true end; cy = cy + hlo
            local hi, chi, hhi = UI.slider("msk_hi_" .. layer.id, "luma high", m.high or 0.90, 0.02, 1.0, x, cy, w, { default = 0.90 })
            if chi then m.high = hi; changed = true end; cy = cy + hhi
        else
            local mx, cmx, hmx = UI.slider("msk_cx_" .. layer.id, "center x", m.cx or 0.5, 0.0, 1.0, x, cy, w, { default = 0.5 })
            if cmx then m.cx = mx; changed = true end; cy = cy + hmx
            local my, cmy, hmy = UI.slider("msk_cy_" .. layer.id, "center y", m.cy or 0.5, 0.0, 1.0, x, cy, w, { default = 0.5 })
            if cmy then m.cy = my; changed = true end; cy = cy + hmy
            local rx, crx, hrx = UI.slider("msk_rx_" .. layer.id, "radius x", m.rx or 0.35, 0.05, 1.2, x, cy, w, { default = 0.35 })
            if crx then m.rx = rx; changed = true end; cy = cy + hrx
            local ry, cry, hry = UI.slider("msk_ry_" .. layer.id, "radius y", m.ry or 0.35, 0.05, 1.2, x, cy, w, { default = 0.35 })
            if cry then m.ry = ry; changed = true end; cy = cy + hry
        end
    end

    return changed, cy - y
end

-- Render all parameters of an EffectLayer directly from its Rust EffectSchema!
-- QA-004: callbacks table and every individual callback are optional (static draft defaults)!
-- QA-012: boolean parameters use explicit nil check so stored 0.0 (false) NEVER reverts to default true!
function Inspector.draw_layer_params(layer, schema, x, y, w, callbacks)
    local cy = y
    local changed = false
    if not schema or not schema.params then return false, 0 end

    callbacks = callbacks or {}
    local eval_param = callbacks.eval_param or function(l, key, def)
        local v = l.params and l.params[key]
        if v == nil then return def end
        return v
    end
    local eval_info_fn = callbacks.eval_info
    local kf_state_fn = callbacks.kf_state or function() return nil end
    local toggle_kf_fn = callbacks.toggle_kf or function() end
    local drv_state_fn = callbacks.drv_state
    local open_drv_fn = callbacks.open_driver
    local on_param_drag_fn = callbacks.on_param_drag or function() end

    layer.params = json.object(layer.params or {})
    layer.string_params = json.object(layer.string_params or {})

    -- Appendix B / V1-012: Capability-driven gating for Dither schema params (`spread_mul`, `bias_add`)
    local function param_allowed(p)
        if layer.kind == "Dither" and callbacks.algo_info then
            local ai = callbacks.algo_info
            local caps = ai.capabilities or ai
            if p.id == "spread_mul" and not (ai.uses_spread or caps.uses_spread) then
                return false
            end
            if p.id == "bias_add" and not (ai.uses_threshold_bias or caps.uses_threshold_bias) then
                return false
            end
        end
        if callbacks.skip_param and callbacks.skip_param(p) then
            return false
        end
        return true
    end

    -- Index schema defaults so `show_when` evaluates accurately even before defaults are explicitly stored
    local default_strs = {}
    local adv_count = 0
    for _, p in ipairs(schema.params) do
        if p.default_str ~= nil then default_strs[p.id] = p.default_str end
        if p.advanced and param_allowed(p) and not (p.show_when and p.show_when.values and p.show_when.values[1] == "__legacy__") then
            adv_count = adv_count + 1
        end
    end

    local adv_key = "layer_" .. tostring(layer.id)
    local show_adv = Inspector.state.advanced_by_key[adv_key] == true

    if adv_count > 0 then
        local bw = math.floor((w - 6) * 0.44)
        if UI.button(adv_key .. "_bas", "Basic", x, cy, bw, 22, { active = not show_adv, ghost = show_adv, font = UI.fonts.xs, align = "center" }) then
            Inspector.state.advanced_by_key[adv_key] = false
            show_adv = false
        end
        if UI.button(adv_key .. "_adv", "Advanced (+" .. tostring(adv_count) .. ")", x + bw + 6, cy, w - bw - 6, 22, { active = show_adv, ghost = not show_adv, font = UI.fonts.xs, align = "center" }) then
            Inspector.state.advanced_by_key[adv_key] = true
            show_adv = true
        end
        cy = cy + 28
    end

    local function get_str(key)
        local v = layer.string_params[key]
        if v ~= nil and v ~= "" then return v end
        if default_strs[key] ~= nil then return default_strs[key] end
        if layer.params[key] ~= nil then return tostring(layer.params[key]) end
        return ""
    end

    local cur_group = nil
    for _, p in ipairs(schema.params) do
        if param_allowed(p) and (show_adv or not p.advanced) and check_condition(p.show_when, get_str) then
            if p.group and p.group ~= cur_group then
                cur_group = p.group
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print("-- " .. cur_group:upper(), x, cy + 2)
                cy = cy + 16
            end

            local uid = "sp_" .. tostring(layer.id) .. "_" .. p.id
            if p.kind == "choice" then
                local cur_v = layer.string_params[p.id] or p.default_str or (p.choices[1] and p.choices[1].value)
                local nv, c, h = UI.switcher(uid, p.label, p.choices or {}, cur_v, x, cy, w)
                if c then
                    layer.string_params[p.id] = nv
                    changed = true
                end
                cy = cy + h
            elseif p.kind == "bool" then
                local raw_v = layer.params[p.id]
                if raw_v == nil then raw_v = p.default_num or 0 end
                local cur_v = (raw_v == true) or (type(raw_v) == "number" and raw_v >= 0.5)
                local nv, c, h = UI.toggle(uid, p.label, cur_v, x, cy, w)
                if c then
                    layer.params[p.id] = nv and 1.0 or 0.0
                    changed = true
                end
                cy = cy + h
            elseif p.kind == "seed" then
                local cur_s = layer.string_params[p.id] or p.default_str or "42"
                love.graphics.setFont(UI.fonts.sm)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(UI.truncate(UI.fonts.sm, p.label .. ": " .. tostring(cur_s), w - 108), x, cy + 4)
                if UI.button(uid .. "_m", "-1", x + w - 102, cy, 28, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    local n = math.max(0, (tonumber(cur_s) or 42) - 1)
                    layer.string_params[p.id] = tostring(math.floor(n))
                    changed = true
                end
                if UI.button(uid .. "_p", "+1", x + w - 70, cy, 28, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    local n = (tonumber(cur_s) or 42) + 1
                    layer.string_params[p.id] = tostring(math.floor(n))
                    changed = true
                end
                if UI.button(uid .. "_r", "rnd", x + w - 38, cy, 38, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    layer.string_params[p.id] = tostring(math.random(1, 999999))
                    changed = true
                end
                cy = cy + 28
            else
                local def = p.default_num or 0.0
                local is_int = (p.kind == "int")
                local shown = eval_param(layer, p.id, def)
                local kstate = kf_state_fn(layer, p.id)
                local dstate = drv_state_fn and drv_state_fn(layer, p.id) or nil
                local ev_txt, ev_num = nil, nil
                if eval_info_fn then
                    ev_txt, ev_num = eval_info_fn(layer, p.id, shown, is_int)
                end
                local nv, c, h, kfc, drvc = UI.slider(uid, p.label, shown, p.min, p.max, x, cy, w, {
                    default = def,
                    int = is_int,
                    log = (p.scale == "log"),
                    suffix = format_unit_suffix(p.unit),
                    kf_state = kstate,
                    drv_state = dstate,
                    eval_text = ev_txt,
                    eval_value = ev_num,
                    help = p.help,
                })
                if drvc and open_drv_fn then
                    open_drv_fn(layer, p.id, p.label, p.min, p.max, def, { x = x + w - 22, y = cy, w = 22, h = 22 }, format_unit_suffix(p.unit))
                elseif kfc then
                    local kf_val = (type(ev_num) == "number") and ev_num or shown
                    toggle_kf_fn(layer, p.id, kf_val)
                    if not callbacks.authoritative_kf then
                        changed = true
                    end
                elseif c then
                    if callbacks.on_param_edit then
                        callbacks.on_param_edit(layer, p.id, nv, kstate)
                    else
                        layer.params[p.id] = nv
                        on_param_drag_fn(layer, p.id, nv, kstate)
                    end
                    changed = true
                end
                cy = cy + h
            end
        end
    end

    return changed, cy - y
end

-- Map flat Spectral Phosphor schema param IDs directly onto nested `dither.spectral` struct
-- so Dither Engine and Video FX Layer share 100% identical controls & UI!
local function read_spectral_field(spec, id, def_num, def_str)
    spec.guide = spec.guide or { source = "luma709", black = 0.04, white = 0.85, gamma = 1.0, blur_px = 0.8, invert = false, edge_mix = 0.0 }
    spec.glow = spec.glow or { enabled = true, threshold_mode = "max_channel", threshold = 0.20, knee = 0.15, strength = 1.20, near_radius_px = 2.0, medium_radius_px = 6.0, wide_radius_px = 18.0, near_weight = 0.60, medium_weight = 0.30, wide_weight = 0.10, exposure_ev = 0.0, tonemap = "peak_preserving", tint = { 255, 255, 255 } }
    local map_guide = {
        guide_source = "source", guide_black = "black", guide_white = "white",
        guide_gamma = "gamma", guide_blur_px = "blur_px", invert_guide = "invert", edge_mix = "edge_mix",
    }
    local map_glow = {
        glow_enabled = "enabled", threshold_mode = "threshold_mode", glow_threshold = "threshold",
        glow_knee = "knee", glow_strength = "strength", near_radius_px = "near_radius_px",
        medium_radius_px = "medium_radius_px", wide_radius_px = "wide_radius_px",
        near_weight = "near_weight", medium_weight = "medium_weight", wide_weight = "wide_weight",
        exposure_ev = "exposure_ev", tonemap = "tonemap",
    }
    if map_guide[id] then
        local v = spec.guide[map_guide[id]]
        if v ~= nil then return v end
    elseif map_glow[id] then
        local v = spec.glow[map_glow[id]]
        if v ~= nil then return v end
    elseif spec[id] ~= nil then
        return spec[id]
    end
    return def_str ~= nil and def_str or def_num
end

local function write_spectral_field(spec, id, val)
    spec.guide = spec.guide or {}
    spec.glow = spec.glow or {}
    local map_guide = {
        guide_source = "source", guide_black = "black", guide_white = "white",
        guide_gamma = "gamma", guide_blur_px = "blur_px", invert_guide = "invert", edge_mix = "edge_mix",
    }
    local map_glow = {
        glow_enabled = "enabled", threshold_mode = "threshold_mode", glow_threshold = "threshold",
        glow_knee = "knee", glow_strength = "strength", near_radius_px = "near_radius_px",
        medium_radius_px = "medium_radius_px", wide_radius_px = "wide_radius_px",
        near_weight = "near_weight", medium_weight = "medium_weight", wide_weight = "wide_weight",
        exposure_ev = "exposure_ev", tonemap = "tonemap",
    }
    if map_guide[id] then
        spec.guide[map_guide[id]] = val
    elseif map_glow[id] then
        spec.glow[map_glow[id]] = val
    else
        spec[id] = val
    end
end

function Inspector.draw_spectral_dither(spec, schema, x, y, w, palette_colors, callbacks)
    local cy = y
    local changed = false
    if not schema then return false, 0 end
    callbacks = callbacks or {}
    local id_tag = tostring(callbacks.id_prefix or "dsp")
    local kf_state_fn = callbacks.kf_state or function() return nil end
    local toggle_kf_fn = callbacks.toggle_kf or function() end
    local drv_state_fn = callbacks.drv_state
    local open_drv_fn = callbacks.open_driver
    local eval_sp_fn = callbacks.eval_param
    local eval_info_fn = callbacks.eval_info

    local default_strs = {}
    local adv_count = 0
    for _, p in ipairs(schema.params) do
        if p.default_str ~= nil then default_strs[p.id] = p.default_str end
        if p.advanced then adv_count = adv_count + 1 end
    end

    local adv_key = "dither_spectral_" .. id_tag
    local show_adv = Inspector.state.advanced_by_key[adv_key] == true
    local bw = math.floor((w - 6) * 0.44)
    if UI.button(id_tag .. "_bas", "Basic", x, cy, bw, 22, { active = not show_adv, ghost = show_adv, font = UI.fonts.xs, align = "center" }) then
        Inspector.state.advanced_by_key[adv_key] = false
        show_adv = false
    end
    if UI.button(id_tag .. "_adv", "Advanced (+" .. tostring(adv_count) .. ")", x + bw + 6, cy, w - bw - 6, 22, { active = show_adv, ghost = not show_adv, font = UI.fonts.xs, align = "center" }) then
        Inspector.state.advanced_by_key[adv_key] = true
        show_adv = true
    end
    cy = cy + 28

    local function get_str(k)
        local v = read_spectral_field(spec, k, nil, default_strs[k] or "")
        if v == nil or v == "" then return default_strs[k] or "" end
        return v
    end

    local cur_group = nil
    for _, p in ipairs(schema.params) do
        if (show_adv or not p.advanced) and check_condition(p.show_when, get_str) then
            if p.group and p.group ~= cur_group then
                cur_group = p.group
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print("-- " .. cur_group:upper(), x, cy + 2)
                cy = cy + 16
            end
            local uid = id_tag .. "_" .. p.id
            if p.kind == "choice" then
                local cur_v = read_spectral_field(spec, p.id, nil, p.default_str)
                local nv, c, h = UI.switcher(uid, p.label, p.choices or {}, cur_v, x, cy, w)
                if c then write_spectral_field(spec, p.id, nv); changed = true end
                cy = cy + h
            elseif p.kind == "bool" then
                local raw_v = read_spectral_field(spec, p.id, nil, nil)
                if raw_v == nil then raw_v = (p.default_num or 0) >= 0.5 end
                local cur_v = (raw_v == true) or (type(raw_v) == "number" and raw_v >= 0.5)
                local nv, c, h = UI.toggle(uid, p.label, cur_v, x, cy, w)
                if c then write_spectral_field(spec, p.id, nv); changed = true end
                cy = cy + h
            elseif p.kind == "seed" then
                local cur_s = tostring(read_spectral_field(spec, p.id, nil, "42"))
                love.graphics.setFont(UI.fonts.sm)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(UI.truncate(UI.fonts.sm, p.label .. ": " .. cur_s, w - 108), x, cy + 4)
                if UI.button(uid .. "_m", "-1", x + w - 102, cy, 28, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    write_spectral_field(spec, p.id, tostring(math.max(0, (tonumber(cur_s) or 42) - 1))); changed = true
                end
                if UI.button(uid .. "_p", "+1", x + w - 70, cy, 28, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    write_spectral_field(spec, p.id, tostring((tonumber(cur_s) or 42) + 1)); changed = true
                end
                if UI.button(uid .. "_r", "rnd", x + w - 38, cy, 38, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    write_spectral_field(spec, p.id, tostring(math.random(1, 999999))); changed = true
                end
                cy = cy + 28
            else
                local def = p.default_num or 0.0
                local is_int = (p.kind == "int")
                local base_v = tonumber(read_spectral_field(spec, p.id, def, nil)) or def
                local cur_v = eval_sp_fn and eval_sp_fn(p.id, base_v) or base_v
                local kstate = kf_state_fn(p.id)
                local dstate = drv_state_fn and drv_state_fn(p.id) or nil
                local ev_txt, ev_num = nil, nil
                if eval_info_fn then
                    ev_txt, ev_num = eval_info_fn(p.id, base_v, is_int)
                end
                local nv, c, h, kfc, drvc = UI.slider(uid, p.label, cur_v, p.min, p.max, x, cy, w, {
                    default = def,
                    int = is_int,
                    log = (p.scale == "log"),
                    suffix = format_unit_suffix(p.unit),
                    kf_state = kstate,
                    drv_state = dstate,
                    eval_text = ev_txt,
                    eval_value = ev_num,
                    help = p.help,
                })
                if drvc and open_drv_fn then
                    open_drv_fn(p.id, p.label, p.min, p.max, def, { x = x + w - 22, y = cy, w = 22, h = 22 }, format_unit_suffix(p.unit))
                elseif kfc then
                    local kf_val = (type(ev_num) == "number") and ev_num or cur_v
                    toggle_kf_fn(p.id, kf_val)
                    if not callbacks.authoritative_kf then
                        changed = true
                    end
                elseif c then
                    if callbacks.on_param_edit then
                        local handled = callbacks.on_param_edit(p.id, nv, kstate)
                        if not handled then write_spectral_field(spec, p.id, nv) end
                    else
                        write_spectral_field(spec, p.id, nv)
                    end
                    changed = true
                end
                cy = cy + h
            end
        end
    end

    -- Multi-stop emission gradient editor right inside Spectral Phosphor inspector (with stable stop IDs & [◇]/[f]!)
    local grad_cb = callbacks.gradient_callbacks
    if not grad_cb and (callbacks.toggle_kf or callbacks.open_driver) then
        grad_cb = {
            title = "emission gradient (" .. tostring(#(spec.gradient or {})) .. " stops)",
            gradient_prefix = "dither.spectral.gradient",
            existing_stop_ids = spec.gradient_stop_ids,
            authoritative_kf = callbacks.authoritative_kf,
            kf_state = callbacks.grad_kf_state,
            drv_state = callbacks.grad_drv_state,
            eval_info = callbacks.grad_eval_info,
            toggle_kf = callbacks.grad_toggle_kf,
            open_driver = callbacks.grad_open_driver,
        }
    else
        grad_cb = grad_cb or {
            title = "emission gradient (" .. tostring(#(spec.gradient or {})) .. " stops)",
            existing_stop_ids = spec.gradient_stop_ids,
        }
    end
    local new_stops, gchg, gh = Inspector.draw_gradient_editor(id_tag .. "_grad", spec.gradient, x, cy + 4, w, palette_colors, grad_cb)
    if gchg then
        spec.gradient = new_stops
        Inspector.sync_gradient_stop_ids(spec)
        changed = true
    end
    cy = cy + gh + 6

    return changed, cy - y
end

return Inspector
