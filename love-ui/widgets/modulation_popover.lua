-- Contextual Multi-Route Spatial Modulation Popover & Interactive Response Curve Editor
-- Implements CC-06 (ordered multi-route stack), CC-07 (interactive curve editor matching CPU/GPU math),
-- and CC-10 (contextual anchored modulation UI without mandatory node graph).
-- Styled identically to `widgets/popovers.lua` (dark monochrome monospace, z=199/200 scroll isolation).

local UI       = require("lib.ui")
local json     = require("lib.json")
local Popovers = require("widgets.popovers")

local ModulationPopover = {}

ModulationPopover.active = nil

-- Per-property temporary Solo Base cache: [solo_key] = { active = true, prev_enabled = { [route_id] = bool } }
ModulationPopover._solo_base = {}
-- Expanded route card state: [fx_id .. ":" .. route_id] = bool
ModulationPopover._expanded_routes = {}
-- Expanded curve editor state: [fx_id .. ":" .. route_id] = bool
ModulationPopover._curve_open = {}
-- Selected knot ID per route: [fx_id .. ":" .. route_id] = knot_id
ModulationPopover._selected_knot = {}
-- Active curve knot drag state
ModulationPopover._knot_drag = nil

local CAPABILITY_LABELS = {
    pointwise        = "Pointwise",
    coordinate_field = "CoordField",
    kernel_field     = "KernelField",
    history_field    = "HistoryField",
    variant_blend    = "VariantBlend",
    none             = "Uniform",
}

local CHANNEL_OPTS = {
    { value = "luma",        label = "Luma [0..1]" },
    { value = "linear_luma", label = "Linear Luma" },
    { value = "signed_luma", label = "Signed Luma [-1..1]" },
    { value = "red",         label = "Red" },
    { value = "green",       label = "Green" },
    { value = "blue",        label = "Blue" },
    { value = "alpha",       label = "Alpha" },
}

local COMBINE_OPTS = {
    { value = "add",         label = "Add" },
    { value = "multiply",    label = "Multiply" },
    { value = "replace",     label = "Replace" },
    { value = "min",         label = "Min" },
    { value = "max",         label = "Max" },
    { value = "subtract",    label = "Subtract" },
    { value = "difference",  label = "Difference" },
    { value = "divide_safe", label = "Divide (Safe)" },
}

local COORD_SPACE_OPTS = {
    { value = "project",       label = "Project Px" },
    { value = "layer_local",   label = "Layer Local" },
    { value = "source_uv",     label = "Source UV" },
    { value = "carrier_local", label = "Carrier Local" },
    { value = "output_px",     label = "Output Px" },
}

local FILTER_OPTS = {
    { value = "linear",  label = "Linear" },
    { value = "nearest", label = "Nearest" },
}

local ADDRESS_OPTS = {
    { value = "clamp",  label = "Clamp" },
    { value = "repeat", label = "Repeat" },
    { value = "mirror", label = "Mirror" },
    { value = "zero",   label = "Zero" },
}

local OUT_OF_RANGE_OPTS = {
    { value = "clamp",       label = "Clamp" },
    { value = "extrapolate", label = "Extrap" },
    { value = "wrap",        label = "Wrap" },
    { value = "mirror",      label = "Mirror" },
}

local REDUCTION_OPTS = {
    { value = "none",          label = "None (Spatial)" },
    { value = "mean",          label = "Mean (Uniform)" },
    { value = "percentile90",  label = "P90 (Uniform)" },
    { value = "max",           label = "Max (Uniform)" },
    { value = "centroid",      label = "Centroid" },
    { value = "motion_energy", label = "Motion Energy" },
}

local CURVE_INTERP_OPTS = {
    { value = "linear",         label = "Linear" },
    { value = "hold",           label = "Hold" },
    { value = "monotone_cubic", label = "Smooth" },
    { value = "bezier",         label = "Bezier" },
}

local SOURCE_PORT_OPTS = {
    { value = "",                    label = "Default (Source Buffer)" },
    { value = "input_luma",          label = "Input Luma" },
    { value = "edge_sobel",          label = "Edge Sobel" },
    { value = "carrier:c_a:waveform", label = "Carrier A Waveform" },
    { value = "carrier:c_b:waveform", label = "Carrier B Waveform" },
    { value = "carrier:c_c:coverage", label = "Carrier C Coverage" },
}

local function clamp(v, lo, hi)
    if hi < lo then return lo end
    if v < lo then return lo end
    if v > hi then return hi end
    return v
end

local function finite_or(v, fb)
    local n = tonumber(v)
    if type(n) == "number" and n == n and n ~= math.huge and n ~= -math.huge then
        return n
    end
    return fb
end

local function push_clip(x, y, w, h)
    if UI.push_clip then UI.push_clip(x, y, w, h) else UI.set_clip(x, y, w, h) end
end

local function pop_clip()
    if UI.pop_clip then UI.pop_clip() else UI.set_clip() end
end

local function register_scroll(id, x, y, w, h, z, on_wheel)
    if UI.register_scroll_region then
        UI.register_scroll_region(id, x, y, w, h, z, on_wheel)
    end
end

local function draw_scrollbar(id, x, y, w, h, scroll, content_h)
    if UI.draw_scrollbar then
        local ns = UI.draw_scrollbar(id, x, y, w, h, scroll, content_h)
        return ns ~= nil and ns or (scroll or 0)
    end
    return scroll or 0
end

local function deep_copy(val)
    if type(val) ~= "table" then return val end
    local out = {}
    for k, v in pairs(val) do
        out[k] = deep_copy(v)
    end
    return out
end

local function clone_anchor(anchor)
    if type(anchor) ~= "table" then return nil end
    return {
        x = tonumber(anchor.x) or 0,
        y = tonumber(anchor.y) or 0,
        w = tonumber(anchor.w) or 0,
        h = tonumber(anchor.h) or 0,
        centered = anchor.centered == true,
    }
end

-- ---------------------------------------------------------------------------
-- Response Curve Math (Mirrors Rust `creative_control.rs::ResponseCurve`)
-- ---------------------------------------------------------------------------

local function make_default_curve(preset)
    if preset == "s_curve" then
        return {
            interpolation = "monotone_cubic",
            out_of_range = "clamp",
            knots = json.array({
                { id = "k0", x = 0.00, y = 0.00, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
                { id = "k1", x = 0.25, y = 0.12, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
                { id = "k2", x = 0.75, y = 0.88, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
                { id = "k3", x = 1.00, y = 1.00, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
            }),
        }
    elseif preset == "bell" then
        return {
            interpolation = "monotone_cubic",
            out_of_range = "clamp",
            knots = json.array({
                { id = "k0", x = 0.0, y = 0.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
                { id = "k1", x = 0.5, y = 1.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
                { id = "k2", x = 1.0, y = 0.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
            }),
        }
    elseif preset == "invert" then
        return {
            interpolation = "linear",
            out_of_range = "clamp",
            knots = json.array({
                { id = "k0", x = 0.0, y = 1.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
                { id = "k1", x = 1.0, y = 0.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
            }),
        }
    end
    return {
        interpolation = "linear",
        out_of_range = "clamp",
        knots = json.array({
            { id = "k0", x = 0.0, y = 0.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
            { id = "k1", x = 1.0, y = 1.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
        }),
    }
end

local function ensure_route_curve(fb)
    if type(fb.response_curve) ~= "table" then
        fb.response_curve = make_default_curve("linear")
    end
    local rc = fb.response_curve
    rc.interpolation = rc.interpolation or "linear"
    rc.out_of_range = rc.out_of_range or "clamp"
    if type(rc.knots) ~= "table" or #rc.knots < 2 then
        rc.knots = json.array({
            { id = "k0", x = 0.0, y = 0.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
            { id = "k1", x = 1.0, y = 1.0, in_tx = -0.1, in_ty = 0.0, out_tx = 0.1, out_ty = 0.0 },
        })
    else
        json.array(rc.knots)
        for i, k in ipairs(rc.knots) do
            if not k.id or k.id == "" then k.id = "k" .. tostring(i - 1) end
            k.x = finite_or(k.x, (i - 1) / math.max(1, #rc.knots - 1))
            k.y = finite_or(k.y, k.x)
            k.in_tx = finite_or(k.in_tx, -0.1)
            k.in_ty = finite_or(k.in_ty, 0.0)
            k.out_tx = finite_or(k.out_tx, 0.1)
            k.out_ty = finite_or(k.out_ty, 0.0)
        end
    end
    return rc
end

local function sort_knots(knots)
    table.sort(knots, function(a, b)
        return (a.x or 0) < (b.x or 0)
    end)
    json.array(knots)
end

local function next_knot_id(knots)
    local used = {}
    for _, k in ipairs(knots or {}) do
        if k.id then used[tostring(k.id)] = true end
    end
    local idx = #(knots or {})
    while used["k" .. tostring(idx)] do
        idx = idx + 1
    end
    return "k" .. tostring(idx)
end

function ModulationPopover.evaluate_curve(curve, raw_x)
    if type(curve) ~= "table" or type(curve.knots) ~= "table" or #curve.knots == 0 then
        return finite_or(raw_x, 0.0)
    end
    if #curve.knots == 1 then
        return finite_or(curve.knots[1].y, 0.0)
    end

    local sorted = {}
    for i = 1, #curve.knots do sorted[i] = curve.knots[i] end
    table.sort(sorted, function(a, b) return (a.x or 0) < (b.x or 0) end)

    local n = #sorted
    local x0 = sorted[1].x or 0.0
    local x1 = sorted[n].x or 1.0
    local span = x1 - x0
    local oor = curve.out_of_range or "clamp"
    local x = finite_or(raw_x, x0)

    if math.abs(span) > 1e-6 then
        if oor == "clamp" then
            x = clamp(x, x0, x1)
        elseif oor == "wrap" then
            local rem = (x - x0) % span
            x = x0 + rem
        elseif oor == "mirror" then
            local p = (x - x0) % (span * 2.0)
            if p > span then x = x0 + (span * 2.0 - p) else x = x0 + p end
        end
    else
        return finite_or(sorted[1].y, 0.0)
    end

    if oor == "extrapolate" then
        if x < x0 then
            local dx = (sorted[2].x or 0) - x0
            local slope = (math.abs(dx) > 1e-6) and (((sorted[2].y or 0) - (sorted[1].y or 0)) / dx) or 0.0
            return finite_or((sorted[1].y or 0) + slope * (x - x0), sorted[1].y or 0)
        end
        if x > x1 then
            local dx = x1 - (sorted[n - 1].x or 0)
            local slope = (math.abs(dx) > 1e-6) and (((sorted[n].y or 0) - (sorted[n - 1].y or 0)) / dx) or 0.0
            return finite_or((sorted[n].y or 0) + slope * (x - x1), sorted[n].y or 0)
        end
    end

    if x <= x0 then return finite_or(sorted[1].y, 0.0) end
    if x >= x1 then return finite_or(sorted[n].y, 0.0) end

    local seg = 1
    while seg < (n - 1) and x > (sorted[seg + 1].x or 0) do
        seg = seg + 1
    end
    local k0 = sorted[seg]
    local k1 = sorted[seg + 1]
    local h = (k1.x or 0) - (k0.x or 0)
    if math.abs(h) <= 1e-6 then
        return finite_or(k1.y, k0.y or 0.0)
    end
    local t = clamp((x - (k0.x or 0)) / h, 0.0, 1.0)
    local interp = curve.interpolation or "linear"

    if interp == "hold" then
        return finite_or(k0.y, 0.0)
    elseif interp == "bezier" then
        local p0 = k0.y or 0.0
        local p1 = p0 + (k0.out_ty or 0.0)
        local p2 = (k1.y or 0.0) + (k1.in_ty or 0.0)
        local p3 = k1.y or 0.0
        local u = 1.0 - t
        local y = u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
        return finite_or(y, p0)
    elseif interp == "monotone_cubic" then
        local d = {}
        for j = 1, n - 1 do
            local dx = (sorted[j + 1].x or 0) - (sorted[j].x or 0)
            d[j] = (math.abs(dx) > 1e-6) and (((sorted[j + 1].y or 0) - (sorted[j].y or 0)) / dx) or 0.0
        end
        local m = {}
        m[1] = d[1]
        m[n] = d[n - 1]
        for j = 2, n - 1 do
            if d[j - 1] * d[j] <= 0.0 then
                m[j] = 0.0
            else
                m[j] = 0.5 * (d[j - 1] + d[j])
            end
        end
        for j = 1, n - 1 do
            if math.abs(d[j]) <= 1e-6 then
                m[j] = 0.0
                m[j + 1] = 0.0
            else
                local alpha = m[j] / d[j]
                local beta = m[j + 1] / d[j]
                local r = math.sqrt(alpha * alpha + beta * beta)
                if r > 3.0 then
                    local tau = 3.0 / r
                    m[j] = tau * alpha * d[j]
                    m[j + 1] = tau * beta * d[j]
                end
            end
        end
        local t2 = t * t
        local t3 = t2 * t
        local h00 = 2.0 * t3 - 3.0 * t2 + 1.0
        local h10 = t3 - 2.0 * t2 + t
        local h01 = -2.0 * t3 + 3.0 * t2
        local h11 = t3 - t2
        local y = h00 * (k0.y or 0) + h10 * h * m[seg] + h01 * (k1.y or 0) + h11 * h * m[seg + 1]
        return finite_or(y, k0.y or 0)
    end

    return finite_or((k0.y or 0) + ((k1.y or 0) - (k0.y or 0)) * t, k0.y or 0)
end

-- ---------------------------------------------------------------------------
-- Composition Layer Resolution & Route Statistics
-- ---------------------------------------------------------------------------

local function resolve_owner_doc(state, comp_id)
    local nle = state and state.nle
    if not nle then return nil end
    if comp_id and comp_id ~= "" and type(nle.compositions) == "table" then
        for _, c in ipairs(nle.compositions) do
            if type(c) == "table" and c.comp_id == comp_id then
                return c
            end
        end
    end
    return nle.image_doc
end

local function collect_comp_layers(state, comp_id, owner_id)
    local doc = resolve_owner_doc(state, comp_id)
    local list = {}
    local by_id = {}
    local function walk(layers, depth)
        if type(layers) ~= "table" or (depth or 0) > 32 then return end
        for _, ly in ipairs(layers) do
            if type(ly) == "table" and ly.id then
                by_id[ly.id] = ly
                if ly.id ~= owner_id then
                    local tags = {}
                    if ly.field_only then tags[#tags + 1] = "FLD" end
                    if ly.content and ly.content.type == "generator" then tags[#tags + 1] = "GEN" end
                    local prefix = (#tags > 0) and ("[" .. table.concat(tags, "/") .. "] ") or ""
                    list[#list + 1] = {
                        value = ly.id,
                        label = prefix .. tostring(ly.name or ("Layer " .. tostring(ly.id))) .. " (#" .. tostring(ly.id) .. ")",
                        is_field = (ly.field_only == true) or (ly.content and ly.content.type == "generator"),
                    }
                end
                if ly.content and ly.content.type == "group" and type(ly.content.children) == "table" then
                    walk(ly.content.children, (depth or 0) + 1)
                end
            end
        end
    end
    if doc and doc.layers then
        walk(doc.layers, 0)
    end
    return list, by_id
end

-- Public helper used by `widgets/inspector.lua` & `lib/inspector.lua` to render accurate `[~N]` / `[~!]` badges
function ModulationPopover.route_stats(fx, param_id, state, comp_id, owner_id)
    if type(fx) ~= "table" or type(fx.field_bindings) ~= "table" or not param_id then
        return 0, false, 0
    end
    local active_cnt = 0
    local total_cnt = 0
    local has_broken = false
    local layer_map = nil
    for _, fb in ipairs(fx.field_bindings) do
        if type(fb) == "table" and fb.param_id == param_id then
            total_cnt = total_cnt + 1
            if fb.enabled ~= false then
                active_cnt = active_cnt + 1
            end
            local sid = tonumber(fb.source_layer_id) or 0
            if sid > 0 then
                if layer_map == nil then
                    local _, by_id = collect_comp_layers(state, comp_id, owner_id)
                    layer_map = by_id or {}
                end
                if not layer_map[sid] then
                    has_broken = true
                end
            end
        end
    end
    return active_cnt, has_broken, total_cnt
end

local function find_effect_in_doc(doc, scope, owner_id, effect_id)
    if type(doc) ~= "table" then return nil end
    if scope == "image_master" or scope == "comp_master" then
        for _, fx in ipairs(doc.master_fx or {}) do
            if fx.id == effect_id then return fx end
        end
    end
    local function scan_layers(layers, depth)
        if type(layers) ~= "table" or (depth or 0) > 32 then return nil end
        for _, ly in ipairs(layers) do
            if type(ly) == "table" then
                if (not owner_id or owner_id == 0 or ly.id == owner_id) then
                    for _, fx in ipairs(ly.effects or {}) do
                        if fx.id == effect_id then return fx end
                    end
                end
                if ly.content and ly.content.type == "group" and type(ly.content.children) == "table" then
                    local f = scan_layers(ly.content.children, (depth or 0) + 1)
                    if f then return f end
                end
            end
        end
        return nil
    end
    local found = scan_layers(doc.layers, 0)
    if found then return found end
    for _, fx in ipairs(doc.master_fx or {}) do
        if fx.id == effect_id then return fx end
    end
    return nil
end

local function resolve_live_effect(state, p)
    local nle = state and state.nle
    if not nle or not p or not p.effect_id then
        return p and p.fx or nil
    end
    local eid = p.effect_id
    local oid = p.owner_id or p.clip_id
    local sc = p.scope
    if sc == "master" or sc == "sequence_master" then
        for _, fx in ipairs(nle.effect_layers or {}) do
            if fx.id == eid then return fx end
        end
    elseif sc == "clip" or sc == "video_clip" then
        for _, tr in ipairs(nle.tracks or {}) do
            for _, cl in ipairs(tr.clips or {}) do
                if (not oid or oid == 0 or cl.id == oid) then
                    for _, fx in ipairs(cl.effects or {}) do
                        if fx.id == eid then return fx end
                    end
                end
            end
        end
    else
        local doc = resolve_owner_doc(state, p.comp_id)
        local f = find_effect_in_doc(doc, sc, oid, eid)
        if f then return f end
    end
    -- Fallback scan
    local f = find_effect_in_doc(nle.image_doc, nil, nil, eid)
    if f then return f end
    for _, fx in ipairs(nle.effect_layers or {}) do
        if fx.id == eid then return fx end
    end
    for _, fx in ipairs(nle.image_effect_layers or {}) do
        if fx.id == eid then return fx end
    end
    for _, tr in ipairs(nle.tracks or {}) do
        for _, cl in ipairs(tr.clips or {}) do
            for _, fx in ipairs(cl.effects or {}) do
                if fx.id == eid then return fx end
            end
        end
    end
    return p.fx
end

local function next_route_id(bindings)
    local used = {}
    local max_n = 0
    for _, b in ipairs(bindings or {}) do
        if type(b) == "table" and b.id then
            used[tostring(b.id)] = true
            local n = tonumber(tostring(b.id):match("(%d+)$"))
            if n and n > max_n then max_n = n end
        end
    end
    local idx = math.max(max_n + 1, #(bindings or {}) + 1)
    while used["route_" .. tostring(idx)] do
        idx = idx + 1
    end
    return "route_" .. tostring(idx)
end

local function ensure_route_defaults(fb, idx)
    if not fb.id or fb.id == "" then
        fb.id = "route_" .. tostring(idx or 1)
    end
    if fb.source_layer_id == nil then fb.source_layer_id = 0 end
    if fb.source_port == nil then fb.source_port = "" end
    if not fb.channel or fb.channel == "" then fb.channel = "luma" end
    if not fb.coord_space or fb.coord_space == "" then fb.coord_space = "project" end
    if not fb.filter or fb.filter == "" then fb.filter = "linear" end
    if fb.in_min == nil then fb.in_min = 0.0 end
    if fb.in_max == nil then fb.in_max = 1.0 end
    if fb.out_min == nil then fb.out_min = -0.5 end
    if fb.out_max == nil then fb.out_max = 0.5 end
    if not fb.out_of_range or fb.out_of_range == "" then fb.out_of_range = "clamp" end
    if fb.gain == nil then fb.gain = 1.0 end
    if fb.offset == nil then fb.offset = 0.0 end
    if fb.invert == nil then fb.invert = false end
    if fb.strength == nil then fb.strength = 0.5 end
    if not fb.combine or fb.combine == "" then fb.combine = "add" end
    if not fb.address or fb.address == "" then fb.address = "clamp" end
    if fb.mask_source_id == nil then fb.mask_source_id = 0 end
    if not fb.time_domain or fb.time_domain == "" then fb.time_domain = "composition" end
    if fb.delay_frames == nil then fb.delay_frames = 0 end
    if not fb.reduction or fb.reduction == "" then fb.reduction = "none" end
    if fb.debug_name == nil then fb.debug_name = "" end
    if fb.enabled == nil then fb.enabled = true end
end

local function make_new_route(bindings, param_id, p_min, p_max, is_luma_shortcut)
    local span = math.abs((tonumber(p_max) or 1.0) - (tonumber(p_min) or 0.0))
    if span < 1e-4 then span = 1.0 end
    local half = math.min(2.0, math.max(0.25, span * 0.25))
    return {
        id = next_route_id(bindings),
        param_id = tostring(param_id),
        source_layer_id = 0,
        source_port = "",
        channel = "luma",
        coord_space = "project",
        filter = "linear",
        in_min = 0.0,
        in_max = 1.0,
        out_min = is_luma_shortcut and 0.0 or (-half),
        out_max = half,
        out_of_range = "clamp",
        response_curve = make_default_curve("linear"),
        gain = 1.0,
        offset = 0.0,
        invert = false,
        strength = is_luma_shortcut and 0.75 or 0.5,
        combine = "add",
        address = "clamp",
        mask_source_id = 0,
        time_domain = "composition",
        delay_frames = 0,
        reduction = "none",
        debug_name = "",
        enabled = true,
    }
end

-- ---------------------------------------------------------------------------
-- Public Lifecycle API
-- ---------------------------------------------------------------------------

function ModulationPopover.is_open()
    return ModulationPopover.active ~= nil
end

function ModulationPopover.close()
    local p = ModulationPopover.active
    if p and UI.focused_input_id == p.search_input_id then
        UI.focused_input_id = nil
    end
    ModulationPopover._knot_drag = nil
    ModulationPopover.active = nil
end

function ModulationPopover.open(anchor, spec, state)
    spec = spec or {}
    -- Close generic Popovers so only one anchored popover is open at a time
    if Popovers and Popovers.is_open and Popovers.is_open() then
        Popovers.close()
    end
    local cap_field = "pointwise"
    if type(spec.capabilities) == "table" and spec.capabilities.field then
        cap_field = tostring(spec.capabilities.field)
    end
    ModulationPopover._knot_drag = nil
    ModulationPopover.active = {
        anchor = clone_anchor(anchor),
        comp_id = spec.comp_id,
        clip_id = spec.clip_id,
        scope = spec.scope,
        owner_id = spec.owner_id or 0,
        effect_id = spec.effect_id or (spec.fx and spec.fx.id) or 0,
        effect_name = tostring(spec.effect_name or (spec.fx and (spec.fx.name or spec.fx.kind)) or "Effect"),
        param_id = tostring(spec.param_id or "intensity"),
        param_label = tostring(spec.param_label or spec.param_id or "Parameter"),
        unit = tostring(spec.unit or ""),
        min = finite_or(spec.min, 0.0),
        max = finite_or(spec.max, 1.0),
        default = finite_or(spec.default, 0.0),
        base_value = spec.base_value,
        eval_value = spec.eval_value,
        cap_field = cap_field,
        fx = spec.fx,
        scroll = 0,
        _max_scroll = 0,
        query = "",
        search_input_id = "modpop_search",
        _opened_with_mouse = (UI.pressed == true) or (UI.released == true),
    }
end

-- ---------------------------------------------------------------------------
-- Interactive 2D Response Curve Canvas Widget
-- ---------------------------------------------------------------------------

local function draw_response_curve_editor(uid, route_key, fb, x, y, w, dispatch)
    local rc = ensure_route_curve(fb)
    local knots = rc.knots
    local cy = y
    local dirty = false
    local f_xs = UI.fonts.xs

    -- Quick Curve Presets row: Linear | S-Curve | Bell | Invert
    local presets = {
        { id = "linear",  label = "Linear" },
        { id = "s_curve", label = "S-Curve" },
        { id = "bell",    label = "Bell" },
        { id = "invert",  label = "Invert" },
    }
    local pb_w = math.floor((w - 9) / 4)
    for i, pr in ipairs(presets) do
        local bx = x + (i - 1) * (pb_w + 3)
        local bw = (i == 4) and (w - (pb_w + 3) * 3) or pb_w
        if UI.button(uid .. "_pr_" .. pr.id, pr.label, bx, cy, bw, 19, { ghost = true, font = f_xs, align = "center" }) then
            fb.response_curve = make_default_curve(pr.id)
            rc = fb.response_curve
            knots = rc.knots
            ModulationPopover._selected_knot[route_key] = knots[1] and knots[1].id or nil
            dirty = true
        end
    end
    cy = cy + 23

    -- 2D Interactive Plot Area (x in [0..1], y in [0..1])
    local plot_h = 122
    local pad_l = 22
    local pad_r = 6
    local pad_t = 6
    local pad_b = 16
    local gx = x + pad_l
    local gy = cy + pad_t
    local gw = math.max(60, w - pad_l - pad_r)
    local gh = math.max(50, plot_h - pad_t - pad_b)

    UI.set_color(UI.theme.bg_elev or UI.theme.surface)
    love.graphics.rectangle("fill", x, cy, w, plot_h)
    UI.solid_rect_outline(x, cy, w, plot_h, UI.theme.border_dotted)

    -- Grid lines at 0.25, 0.5, 0.75
    UI.set_color(UI.theme.border_dotted, 0.45)
    for _, t in ipairs({ 0.25, 0.5, 0.75 }) do
        local lx = math.floor(gx + t * gw) + 0.5
        local ly = math.floor(gy + (1.0 - t) * gh) + 0.5
        love.graphics.line(lx, gy, lx, gy + gh)
        love.graphics.line(gx, ly, gx + gw, ly)
    end
    -- Plot border & diagonal identity reference
    UI.set_color(UI.theme.border_dotted, 0.75)
    love.graphics.rectangle("line", math.floor(gx) + 0.5, math.floor(gy) + 0.5, gw, gh)
    UI.set_color(UI.theme.text_muted, 0.32)
    love.graphics.line(gx, gy + gh, gx + gw, gy)

    -- Axis labels
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print("1", x + 5, gy - 2)
    love.graphics.print("0", x + 5, gy + gh - 10)
    love.graphics.print("0", gx, gy + gh + 2)
    love.graphics.print("in", gx + math.floor(gw * 0.5) - 6, gy + gh + 2)
    love.graphics.print("1", gx + gw - 7, gy + gh + 2)

    -- Evaluated curve polyline (56 segments)
    local samples = 56
    local pts = {}
    for i = 0, samples do
        local ux = i / samples
        local uy = clamp(ModulationPopover.evaluate_curve(rc, ux), 0.0, 1.0)
        pts[#pts + 1] = gx + ux * gw
        pts[#pts + 1] = gy + (1.0 - uy) * gh
    end
    if #pts >= 4 then
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.setLineWidth(1.8)
        love.graphics.line(pts)
        love.graphics.setLineWidth(1.0)
    end

    -- Knot hit-testing, dragging, right-click delete & click-to-add
    local sel_kid = ModulationPopover._selected_knot[route_key]
    local drag = ModulationPopover._knot_drag
    local hit_knot_idx = nil
    local hit_radius = 8

    for idx, k in ipairs(knots) do
        local kx = gx + clamp(k.x or 0, 0, 1) * gw
        local ky = gy + (1.0 - clamp(k.y or 0, 0, 1)) * gh
        if math.abs(UI.mx - kx) <= hit_radius and math.abs(UI.my - ky) <= hit_radius then
            hit_knot_idx = idx
            break
        end
    end

    local in_plot = UI.in_rect(gx - 6, gy - 6, gw + 12, gh + 12)

    -- Start drag or add knot on left press
    if in_plot and UI.pressed and UI.active_id == nil and drag == nil then
        if hit_knot_idx then
            local k = knots[hit_knot_idx]
            ModulationPopover._selected_knot[route_key] = k.id
            sel_kid = k.id
            ModulationPopover._knot_drag = { route_key = route_key, knot_id = k.id }
            drag = ModulationPopover._knot_drag
        else
            local nx = clamp((UI.mx - gx) / math.max(1, gw), 0.0, 1.0)
            local ny = clamp(1.0 - (UI.my - gy) / math.max(1, gh), 0.0, 1.0)
            local nid = next_knot_id(knots)
            knots[#knots + 1] = {
                id = nid,
                x = nx,
                y = ny,
                in_tx = -0.1,
                in_ty = 0.0,
                out_tx = 0.1,
                out_ty = 0.0,
            }
            sort_knots(knots)
            ModulationPopover._selected_knot[route_key] = nid
            sel_kid = nid
            ModulationPopover._knot_drag = { route_key = route_key, knot_id = nid }
            drag = ModulationPopover._knot_drag
            dirty = true
        end
    end

    -- Right-click knot deletes it (strictly preserving >= 2 knots)
    if hit_knot_idx and UI.r_pressed and #knots > 2 then
        local rem = knots[hit_knot_idx]
        table.remove(knots, hit_knot_idx)
        json.array(knots)
        if sel_kid == rem.id then
            ModulationPopover._selected_knot[route_key] = knots[1] and knots[1].id or nil
            sel_kid = ModulationPopover._selected_knot[route_key]
        end
        dirty = true
    end

    -- Continue active knot drag
    if drag and drag.route_key == route_key then
        if UI.down then
            local nx = clamp((UI.mx - gx) / math.max(1, gw), 0.0, 1.0)
            local ny = clamp(1.0 - (UI.my - gy) / math.max(1, gh), 0.0, 1.0)
            for _, k in ipairs(knots) do
                if k.id == drag.knot_id then
                    if math.abs((k.x or 0) - nx) > 1e-4 or math.abs((k.y or 0) - ny) > 1e-4 then
                        k.x = nx
                        k.y = ny
                        sort_knots(knots)
                        dirty = true
                    end
                    break
                end
            end
        else
            ModulationPopover._knot_drag = nil
            dirty = true
        end
    end

    -- Render knot handles
    local sel_knot = nil
    local sel_idx = nil
    for idx, k in ipairs(knots) do
        local is_sel = (k.id == sel_kid)
        if is_sel then
            sel_knot = k
            sel_idx = idx
        end
        local kx = math.floor(gx + clamp(k.x or 0, 0, 1) * gw)
        local ky = math.floor(gy + (1.0 - clamp(k.y or 0, 0, 1)) * gh)
        local r = is_sel and 5 or 4
        UI.set_color(is_sel and (UI.theme.accent or UI.theme.text) or UI.theme.bg)
        love.graphics.rectangle("fill", kx - r, ky - r, r * 2, r * 2)
        UI.solid_rect_outline(kx - r, ky - r, r * 2, r * 2, is_sel and UI.theme.text or (UI.theme.accent or UI.theme.border_solid))
    end
    if not sel_knot and knots[1] then
        sel_knot = knots[1]
        sel_idx = 1
        ModulationPopover._selected_knot[route_key] = sel_knot.id
    end

    cy = cy + plot_h + 4

    -- Selected knot readout + [Del Knot] button
    if sel_knot then
        local del_w = 66
        local info_txt = string.format("Knot %s  x=%.2f  y=%.2f  (click=add, r-click=del)",
            tostring(sel_knot.id), sel_knot.x or 0, sel_knot.y or 0)
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(f_xs, info_txt, math.max(20, w - del_w - 6)), x, cy + 3)
        if UI.button(uid .. "_delk", "Del Knot", x + w - del_w, cy, del_w, 19, {
            danger = (#knots > 2),
            disabled = (#knots <= 2),
            ghost = (#knots <= 2),
            font = f_xs,
            align = "center",
            tooltip = (#knots > 2) and "Delete selected knot" or "At least 2 knots are required",
        }) then
            if sel_idx and #knots > 2 then
                table.remove(knots, sel_idx)
                json.array(knots)
                ModulationPopover._selected_knot[route_key] = knots[math.min(sel_idx, #knots)].id
                dirty = true
            end
        end
        cy = cy + 23
    end

    -- Interpolation & Out-of-Range switchers
    local ni, ic, ih = UI.switcher(uid .. "_ci", "Interpolation", CURVE_INTERP_OPTS, rc.interpolation or "linear", x, cy, w)
    if ic then rc.interpolation = ni; dirty = true end
    cy = cy + (ih or 24)

    local no, oc, oh = UI.switcher(uid .. "_co", "Curve Out-of-Range", OUT_OF_RANGE_OPTS, rc.out_of_range or "clamp", x, cy, w)
    if oc then rc.out_of_range = no; dirty = true end
    cy = cy + (oh or 24)

    if rc.interpolation == "bezier" and sel_knot then
        local ity, ityc, ityh = UI.slider(uid .. "_ity", "Bezier In Tangent Y", sel_knot.in_ty or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
        if ityc then sel_knot.in_ty = ity; dirty = true end
        cy = cy + ityh
        local oty, otyc, otyh = UI.slider(uid .. "_oty", "Bezier Out Tangent Y", sel_knot.out_ty or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
        if otyc then sel_knot.out_ty = oty; dirty = true end
        cy = cy + otyh
    end

    return cy - y, dirty
end

-- ---------------------------------------------------------------------------
-- Main Popover Draw & Event Handlers
-- ---------------------------------------------------------------------------

local function place_rect(anchor, pw, ph, W, H)
    if Popovers and Popovers.place_rect then
        return Popovers.place_rect(anchor, pw, ph, W, H)
    end
    local M = 8
    local w = math.floor(math.min(pw, math.max(180, W - M * 2)))
    local h = math.floor(math.min(ph, math.max(140, H - M * 2)))
    local x = math.floor(clamp((W - w) * 0.5, M, W - w - M))
    local y = math.floor(clamp((H - h) * 0.5, M, H - h - M))
    return x, y, w, h
end

function ModulationPopover.draw(W, H, state, dispatch)
    local p = ModulationPopover.active
    if not p then return false end

    local fx = resolve_live_effect(state, p)
    if not fx then
        ModulationPopover.close()
        return false
    end
    fx.field_bindings = fx.field_bindings or {}
    json.array(fx.field_bindings)

    local dw = math.min(436, math.max(280, W - 24))
    local dh = math.min(540, math.max(260, H - 24))
    local px, py, pw, ph = place_rect(p.anchor, dw, dh, W, H)
    p._rect = { x = px, y = py, w = pw, h = ph }

    -- Opening-frame guard so the opening click never immediately dismisses or triggers inside
    local saved_p, saved_d, saved_r
    if p._opened_with_mouse then
        p._opened_with_mouse = false
        saved_p, saved_d, saved_r = UI.pressed, UI.down, UI.released
        UI.pressed, UI.down, UI.released = false, false, false
    end

    -- Crisp shadow + dark monochrome panel shell
    love.graphics.setColor(0, 0, 0, 0.44)
    love.graphics.rectangle("fill", px + 5, py + 6, pw, ph)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", px, py, pw, ph)
    UI.solid_rect_outline(px, py, pw, ph, UI.theme.border_solid)

    -- High-z scroll isolation (z=199 shell catch-all)
    register_scroll("modpop_shell", px, py, pw, ph, 199, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
        return true
    end)

    -- Click outside dismisses cleanly without mutating document
    if UI.pressed and not UI.in_rect(px, py, pw, ph) and ModulationPopover._knot_drag == nil then
        ModulationPopover.close()
        UI.pressed = false
        UI.down = false
        UI.released = false
        UI.active_id = nil
        return true
    end

    local pad = 10
    local iy = py + pad
    local iw = pw - pad * 2
    local f_xs = UI.fonts.xs
    local f_sm = UI.fonts.sm
    local dirty = false

    -- 1. Header: <effect_name> · <param_label> + Capability Badge + Close [X]
    local cap_lbl = CAPABILITY_LABELS[p.cap_field] or "Pointwise"
    love.graphics.setFont(f_xs)
    local cap_w = f_xs:getWidth(cap_lbl) + 10
    local close_w = 22
    local title_max_w = math.max(40, iw - cap_w - close_w - 10)
    love.graphics.setFont(f_sm)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(f_sm, tostring(p.effect_name) .. " · " .. tostring(p.param_label), title_max_w), px + pad, iy + 1)

    -- Capability Badge
    local cap_x = px + pw - pad - close_w - cap_w - 4
    UI.set_color(UI.theme.accent_bg or UI.theme.surface_hi)
    love.graphics.rectangle("fill", cap_x, iy, cap_w, 18)
    UI.solid_rect_outline(cap_x, iy, cap_w, 18, UI.theme.accent or UI.theme.border_dotted)
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(cap_lbl, cap_x + 5, iy + 2)

    if UI.button("modpop_close", "X", px + pw - pad - close_w, iy - 1, close_w, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Close (Esc)" }) then
        ModulationPopover.close()
        if saved_p ~= nil then UI.pressed, UI.down, UI.released = saved_p, saved_d, saved_r end
        return true
    end
    iy = iy + 23

    -- Collect ordered matching routes for this param_id
    local matching_indices = {}
    for bi, fb in ipairs(fx.field_bindings) do
        if type(fb) == "table" and fb.param_id == p.param_id then
            ensure_route_defaults(fb, bi)
            matching_indices[#matching_indices + 1] = bi
        end
    end

    -- 2. Base vs Evaluated Readout + Solo Base toggle
    local base_v = (fx.params and fx.params[p.param_id] ~= nil) and tonumber(fx.params[p.param_id]) or finite_or(p.base_value, p.default)
    local eval_v = (type(p.eval_value) == "number") and p.eval_value or base_v
    local solo_key = tostring(fx.id) .. ":" .. tostring(p.param_id)
    local solo_rec = ModulationPopover._solo_base[solo_key]
    local is_solo = (solo_rec ~= nil and solo_rec.active == true)

    local solo_w = 78
    local readout_txt = string.format("Base: %.3g%s  |  Eval: %.3g%s", base_v, p.unit, eval_v, p.unit)
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", px + pad, iy, iw - solo_w - 4, 22)
    UI.dotted_rect(px + pad, iy, iw - solo_w - 4, 22)
    love.graphics.setFont(f_xs)
    UI.set_color(is_solo and UI.theme.warn or UI.theme.text_dim)
    love.graphics.print(UI.truncate(f_xs, is_solo and (readout_txt .. " [SOLO]") or readout_txt, math.max(20, iw - solo_w - 14)), px + pad + 6, iy + 4)

    if UI.button("modpop_solo_base", is_solo and "Solo Base*" or "Solo Base", px + pad + iw - solo_w, iy, solo_w, 22, {
        active = is_solo,
        ghost = not is_solo,
        font = f_xs,
        align = "center",
        tooltip = "Temporarily bypass all spatial routes on this parameter to audition base value",
    }) then
        if not is_solo then
            local prev = {}
            for _, bi in ipairs(matching_indices) do
                local fb = fx.field_bindings[bi]
                prev[fb.id] = (fb.enabled ~= false)
                fb.enabled = false
            end
            ModulationPopover._solo_base[solo_key] = { active = true, prev_enabled = prev }
            dirty = true
        else
            local prev = solo_rec.prev_enabled or {}
            for _, bi in ipairs(matching_indices) do
                local fb = fx.field_bindings[bi]
                if prev[fb.id] ~= nil then
                    fb.enabled = prev[fb.id]
                else
                    fb.enabled = true
                end
            end
            ModulationPopover._solo_base[solo_key] = nil
            dirty = true
        end
    end
    iy = iy + 27

    -- 3. Action bar: [+ Add Luma Route] 1-click shortcut + [+ Add Route]
    local half_w = math.floor((iw - 6) * 0.5)
    if UI.button("modpop_add_luma", "+ Add Luma Route", px + pad, iy, half_w, 23, {
        primary = (#matching_indices == 0),
        ghost = (#matching_indices > 0),
        font = f_xs,
        align = "center",
        tooltip = "1-click Luma -> " .. tostring(p.param_label) .. " spatial route",
    }) then
        local nr = make_new_route(fx.field_bindings, p.param_id, p.min, p.max, true)
        fx.field_bindings[#fx.field_bindings + 1] = nr
        ModulationPopover._expanded_routes[tostring(fx.id) .. ":" .. nr.id] = true
        ModulationPopover._solo_base[solo_key] = nil
        dirty = true
    end
    if UI.button("modpop_add_route", "+ Add Route", px + pad + half_w + 6, iy, iw - half_w - 6, 23, {
        ghost = true,
        font = f_xs,
        align = "center",
        tooltip = "Add a new configurable modulation route in evaluation order",
    }) then
        local nr = make_new_route(fx.field_bindings, p.param_id, p.min, p.max, false)
        fx.field_bindings[#fx.field_bindings + 1] = nr
        ModulationPopover._expanded_routes[tostring(fx.id) .. ":" .. nr.id] = true
        ModulationPopover._solo_base[solo_key] = nil
        dirty = true
    end
    iy = iy + 28

    UI.dotted_hline(px + pad, iy, iw)
    iy = iy + 6

    -- 4. Scrollable Route Stack Body (z=200)
    local body_x = px + pad
    local body_y = iy
    local body_w = iw
    local body_h = math.max(60, (py + ph - pad) - body_y)

    register_scroll("modpop_body", body_x, body_y, body_w, body_h, 200, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
        return true
    end)

    -- Build grouped source options + mask options once per frame
    local comp_layers, layer_by_id = collect_comp_layers(state, p.comp_id, p.owner_id)
    local src_opts = {
        { value = 0, label = "Current Input (0)" },
    }
    local mask_opts = {
        { value = 0, label = "None (Unmasked)" },
    }
    -- Field-only / Generator layers grouped first for fast routing, then standard layers
    for _, ly in ipairs(comp_layers) do
        if ly.is_field then
            src_opts[#src_opts + 1] = { value = ly.value, label = ly.label }
            mask_opts[#mask_opts + 1] = { value = ly.value, label = ly.label }
        end
    end
    for _, ly in ipairs(comp_layers) do
        if not ly.is_field then
            src_opts[#src_opts + 1] = { value = ly.value, label = ly.label }
            mask_opts[#mask_opts + 1] = { value = ly.value, label = ly.label }
        end
    end

    -- Refresh matching indices after possible add
    matching_indices = {}
    for bi, fb in ipairs(fx.field_bindings) do
        if type(fb) == "table" and fb.param_id == p.param_id then
            ensure_route_defaults(fb, bi)
            matching_indices[#matching_indices + 1] = bi
        end
    end

    push_clip(body_x, body_y, body_w, body_h)
    local cw = math.max(120, body_w - 8)
    local cy = body_y - (p.scroll or 0)
    local start_cy = cy

    if #matching_indices == 0 then
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_muted)
        local msg = "No spatial modulation routes on '" .. tostring(p.param_label) .. "' yet.\n\nClick [+ Add Luma Route] for instant luminance modulation, or [+ Add Route] to route any layer, field-only generator, channel, or custom response curve."
        local _, lines = f_xs:getWrap(msg, cw - 8)
        love.graphics.printf(msg, body_x + 4, cy + 8, cw - 8, "left")
        cy = cy + math.max(54, #lines * (f_xs:getHeight() + 3) + 20)
    else
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(UI.truncate(f_xs, string.format("EVALUATION ORDER (%d route%s — top to bottom)", #matching_indices, #matching_indices == 1 and "" or "s"), cw), body_x, cy)
        cy = cy + 16

        local mut_action = nil

        for order_i, fb_idx in ipairs(matching_indices) do
            local fb = fx.field_bindings[fb_idx]
            local rkey = tostring(fx.id) .. ":" .. tostring(fb.id)
            local rid = "mp_r_" .. tostring(fx.id) .. "_" .. tostring(fb.id)
            if ModulationPopover._expanded_routes[rkey] == nil then
                ModulationPopover._expanded_routes[rkey] = (order_i == 1)
            end
            local is_exp = (ModulationPopover._expanded_routes[rkey] == true)
            local src_id = tonumber(fb.source_layer_id) or 0
            local is_broken = (src_id > 0) and (layer_by_id[src_id] == nil)

            -- Route Card Header Bar
            local card_x = body_x
            local card_y = cy
            local hdr_h = 24
            UI.set_color(is_broken and UI.theme.danger_bg or UI.theme.surface_hi)
            love.graphics.rectangle("fill", card_x, card_y, cw, hdr_h)
            UI.solid_rect_outline(card_x, card_y, cw, hdr_h, is_broken and UI.theme.danger or UI.theme.border_dotted)

            -- [ON/OFF]
            local en_w = 30
            if UI.button(rid .. "_en", fb.enabled ~= false and "ON" or "OFF", card_x + 2, card_y + 2, en_w, 20, {
                active = (fb.enabled ~= false),
                ghost = (fb.enabled == false),
                font = f_xs,
                align = "center",
            }) then
                fb.enabled = not (fb.enabled ~= false)
                dirty = true
            end

            -- Right-side action cluster: [↑] [↓] [Dup] [Rev] [×]
            local b_del_w = 20
            local b_rev_w = 28
            local b_dup_w = 28
            local b_arr_w = 18
            local rx = card_x + cw - 2

            rx = rx - b_del_w
            if UI.button(rid .. "_del", "×", rx, card_y + 2, b_del_w, 20, { danger = true, font = f_xs, align = "center", tooltip = "Delete route" }) then
                mut_action = { kind = "delete", fb_idx = fb_idx }
            end
            rx = rx - b_rev_w - 2
            if UI.button(rid .. "_rev", "Rev", rx, card_y + 2, b_rev_w, 20, { active = fb.invert == true, ghost = fb.invert ~= true, font = f_xs, align = "center", tooltip = "Reverse input range / invert route" }) then
                mut_action = { kind = "reverse", fb_idx = fb_idx }
            end
            rx = rx - b_dup_w - 2
            if UI.button(rid .. "_dup", "Dup", rx, card_y + 2, b_dup_w, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Duplicate route" }) then
                mut_action = { kind = "dup", fb_idx = fb_idx }
            end
            rx = rx - b_arr_w - 2
            if UI.button(rid .. "_dn", "↓", rx, card_y + 2, b_arr_w, 20, { ghost = true, disabled = (order_i >= #matching_indices), font = f_xs, align = "center", tooltip = "Move route down (evaluate later)" }) then
                if order_i < #matching_indices then
                    mut_action = { kind = "swap", a = fb_idx, b = matching_indices[order_i + 1] }
                end
            end
            rx = rx - b_arr_w - 2
            if UI.button(rid .. "_up", "↑", rx, card_y + 2, b_arr_w, 20, { ghost = true, disabled = (order_i <= 1), font = f_xs, align = "center", tooltip = "Move route up (evaluate earlier)" }) then
                if order_i > 1 then
                    mut_action = { kind = "swap", a = fb_idx, b = matching_indices[order_i - 1] }
                end
            end

            -- Clickable foldout label area between [ON] and [↑]
            local lbl_x = card_x + en_w + 5
            local lbl_w = math.max(24, rx - lbl_x - 3)
            local src_short = (src_id == 0) and "Input" or (layer_by_id[src_id] and tostring(layer_by_id[src_id].name or ("#" .. src_id)) or ("MISSING #" .. src_id))
            local hdr_txt = (is_exp and "▾ " or "▸ ") .. "#" .. tostring(order_i) .. " " .. src_short .. "." .. tostring(fb.channel) .. " (" .. tostring(fb.combine) .. ")"
            if UI.in_rect(lbl_x, card_y, lbl_w, hdr_h) and UI.active_id == nil and UI.pressed then
                ModulationPopover._expanded_routes[rkey] = not is_exp
                is_exp = not is_exp
            end
            love.graphics.setFont(f_xs)
            UI.set_color(is_broken and UI.theme.danger or (fb.enabled ~= false and UI.theme.text or UI.theme.text_muted))
            love.graphics.print(UI.truncate(f_xs, hdr_txt, lbl_w), lbl_x, card_y + 5)
            cy = cy + hdr_h

            -- Broken-Link Warning Badge
            if is_broken then
                local warn_h = 24
                UI.set_color(UI.theme.danger_bg)
                love.graphics.rectangle("fill", card_x, cy, cw, warn_h)
                UI.solid_rect_outline(card_x, cy, cw, warn_h, UI.theme.danger)
                local fix_w = 64
                love.graphics.setFont(f_xs)
                UI.set_color(UI.theme.danger)
                love.graphics.print(UI.truncate(f_xs, "! BROKEN LINK: Source Layer #" .. tostring(src_id) .. " missing", math.max(30, cw - fix_w - 12)), card_x + 6, cy + 5)
                if UI.button(rid .. "_fix", "Use Input", card_x + cw - fix_w - 3, cy + 2, fix_w, 20, { ghost = true, font = f_xs, align = "center" }) then
                    fb.source_layer_id = 0
                    dirty = true
                end
                cy = cy + warn_h
            end

            -- Expanded Route Controls
            if is_exp then
                local bx = card_x + 6
                local bw = math.max(80, cw - 12)
                local body_start_y = cy
                cy = cy + 6

                local ns, nsc, nsh = UI.select_list(rid .. "_src", "Source Layer / Field", src_opts, src_id, bx, cy, bw)
                if nsc then fb.source_layer_id = ns; dirty = true end
                cy = cy + (nsh or 24)

                local np, npc, nph = UI.select_list(rid .. "_port", "Named Source Port", SOURCE_PORT_OPTS, fb.source_port or "", bx, cy, bw)
                if npc then fb.source_port = np; dirty = true end
                cy = cy + (nph or 24)

                local nch, nchc, nchh = UI.select_list(rid .. "_ch", "Channel", CHANNEL_OPTS, fb.channel or "luma", bx, cy, bw)
                if nchc then fb.channel = nch; dirty = true end
                cy = cy + (nchh or 24)

                local ncb, ncbc, ncbh = UI.select_list(rid .. "_cb", "Operation (Combine)", COMBINE_OPTS, fb.combine or "add", bx, cy, bw)
                if ncbc then fb.combine = ncb; dirty = true end
                cy = cy + (ncbh or 24)

                local nst, nstc, nsth = UI.slider(rid .. "_str", "Strength (0 = Identity)", fb.strength ~= nil and fb.strength or 0.5, 0.0, 2.0, bx, cy, bw, { default = 0.5 })
                if nstc then fb.strength = nst; dirty = true end
                cy = cy + nsth

                local hw = math.floor((bw - 6) * 0.5)
                local i0, i0c, i0h = UI.slider(rid .. "_in0", "In Min", fb.in_min ~= nil and fb.in_min or 0.0, -2.0, 2.0, bx, cy, hw, { default = 0.0 })
                if i0c then fb.in_min = i0; dirty = true end
                local i1, i1c, i1h = UI.slider(rid .. "_in1", "In Max", fb.in_max ~= nil and fb.in_max or 1.0, -2.0, 2.0, bx + hw + 6, cy, bw - hw - 6, { default = 1.0 })
                if i1c then fb.in_max = i1; dirty = true end
                cy = cy + math.max(i0h, i1h)

                local out_lo = math.min(-4.0, (p.min or 0) - math.abs((p.max or 1) - (p.min or 0)))
                local out_hi = math.max(4.0, (p.max or 1) + math.abs((p.max or 1) - (p.min or 0)))
                local o0, o0c, o0h = UI.slider(rid .. "_out0", "Out Min", fb.out_min ~= nil and fb.out_min or -0.5, out_lo, out_hi, bx, cy, hw, { default = -0.5 })
                if o0c then fb.out_min = o0; dirty = true end
                local o1, o1c, o1h = UI.slider(rid .. "_out1", "Out Max", fb.out_max ~= nil and fb.out_max or 0.5, out_lo, out_hi, bx + hw + 6, cy, bw - hw - 6, { default = 0.5 })
                if o1c then fb.out_max = o1; dirty = true end
                cy = cy + math.max(o0h, o1h)

                -- Expandable Interactive Response Curve Editor
                local c_open = (ModulationPopover._curve_open[rkey] == true)
                local c_interp = (type(fb.response_curve) == "table" and fb.response_curve.interpolation) or "linear"
                local c_lbl = (c_open and "▾ " or "▸ ") .. "Response Curve (" .. tostring(c_interp) .. ")"
                if UI.button(rid .. "_ctog", c_lbl, bx, cy, bw, 21, { active = c_open, ghost = not c_open, font = f_xs }) then
                    ModulationPopover._curve_open[rkey] = not c_open
                    c_open = not c_open
                    if c_open then ensure_route_curve(fb) end
                end
                cy = cy + 25
                if c_open then
                    local ch_h, ch_dirty = draw_response_curve_editor(rid .. "_rc", rkey, fb, bx, cy, bw, dispatch)
                    cy = cy + ch_h + 4
                    if ch_dirty then dirty = true end
                end

                local ncs, ncsc, ncsh = UI.select_list(rid .. "_cs", "Coordinate Space", COORD_SPACE_OPTS, fb.coord_space or "project", bx, cy, bw)
                if ncsc then fb.coord_space = ncs; dirty = true end
                cy = cy + (ncsh or 24)

                local nfl, nflc, nflh = UI.switcher(rid .. "_flt", "Filter", FILTER_OPTS, fb.filter or "linear", bx, cy, bw)
                if nflc then fb.filter = nfl; dirty = true end
                cy = cy + (nflh or 24)

                local noor, noorc, noorh = UI.switcher(rid .. "_oor", "Out-of-Range", OUT_OF_RANGE_OPTS, fb.out_of_range or "clamp", bx, cy, bw)
                if noorc then fb.out_of_range = noor; dirty = true end
                cy = cy + (noorh or 24)

                local nad, nadc, nadh = UI.switcher(rid .. "_addr", "Address Mode", ADDRESS_OPTS, fb.address or "clamp", bx, cy, bw)
                if nadc then fb.address = nad; dirty = true end
                cy = cy + (nadh or 24)

                local nred, nredc, nredh = UI.select_list(rid .. "_red", "Reduction (Spatial->Uniform)", REDUCTION_OPTS, fb.reduction or "none", bx, cy, bw)
                if nredc then fb.reduction = nred; dirty = true end
                cy = cy + (nredh or 24)

                local nmsk, nmskc, nmskh = UI.select_list(rid .. "_msk", "Route Mask Layer", mask_opts, tonumber(fb.mask_source_id) or 0, bx, cy, bw)
                if nmskc then fb.mask_source_id = nmsk; dirty = true end
                cy = cy + (nmskh or 24)

                local ninv, ninvc, ninvh = UI.toggle(rid .. "_inv", "Invert Route", fb.invert == true, bx, cy, bw)
                if ninvc then fb.invert = ninv; dirty = true end
                cy = cy + (ninvh or 20) + 4

                UI.solid_rect_outline(card_x, body_start_y, cw, cy - body_start_y, UI.theme.border_dotted)
            end

            cy = cy + 6
        end

        -- Apply deferred structural route stack mutations cleanly outside loop
        if mut_action then
            if mut_action.kind == "delete" then
                table.remove(fx.field_bindings, mut_action.fb_idx)
                dirty = true
            elseif mut_action.kind == "swap" then
                local tmp = fx.field_bindings[mut_action.a]
                fx.field_bindings[mut_action.a] = fx.field_bindings[mut_action.b]
                fx.field_bindings[mut_action.b] = tmp
                dirty = true
            elseif mut_action.kind == "dup" then
                local src = fx.field_bindings[mut_action.fb_idx]
                local clone = deep_copy(src)
                clone.id = next_route_id(fx.field_bindings)
                if type(clone.response_curve) == "table" and type(clone.response_curve.knots) == "table" then
                    json.array(clone.response_curve.knots)
                end
                table.insert(fx.field_bindings, mut_action.fb_idx + 1, clone)
                ModulationPopover._expanded_routes[tostring(fx.id) .. ":" .. clone.id] = true
                dirty = true
            elseif mut_action.kind == "reverse" then
                local fb = fx.field_bindings[mut_action.fb_idx]
                if fb then
                    if math.abs((fb.in_min or 0) - (fb.in_max or 1)) > 1e-5 then
                        local tmp = fb.in_min
                        fb.in_min = fb.in_max
                        fb.in_max = tmp
                    else
                        fb.invert = not (fb.invert == true)
                    end
                    dirty = true
                end
            end
        end
    end

    local content_h = (cy - start_cy) + 8
    pop_clip()

    p._max_scroll = math.max(0, content_h - body_h)
    p.scroll = clamp(p.scroll or 0, 0, p._max_scroll)
    if p._max_scroll > 0 then
        p.scroll = clamp(draw_scrollbar("modpop_body_sb", body_x, body_y, body_w, body_h, p.scroll, content_h), 0, p._max_scroll)
    end

    if dirty and dispatch then
        json.array(fx.field_bindings)
        dispatch("nle.commit_live")
    end

    if saved_p ~= nil then
        UI.pressed, UI.down, UI.released = saved_p, saved_d, saved_r
    end

    return true
end

function ModulationPopover.on_wheel(dy)
    local p = ModulationPopover.active
    if not p then return false end
    p.scroll = clamp((p.scroll or 0) - (tonumber(dy) or 0) * 36, 0, p._max_scroll or 0)
    return true
end

function ModulationPopover.handle_text(t)
    if not ModulationPopover.active then return false end
    -- Consume text input while popover is open so background shortcuts never trigger
    return true
end

function ModulationPopover.handle_key(key)
    local p = ModulationPopover.active
    if not p then return false end
    if key == "escape" then
        ModulationPopover.close()
        return true
    end
    return true
end

return ModulationPopover
