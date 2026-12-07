-- Approved 3-Pane Image Workspace (Studio Redesign Part I §5 & Part II §§1–6, IMG-01..04, UX-09..16, UX-45, FU-07)
-- Left resizable dock: Layers (scrollable 30+ layers, sticky Master FX & Add Layer picker) | Assets (searchable scrollable bin) | Effects
-- Center viewport: Scrollable Composition tabs + overflow dropdown, slim tool strip, checkerboard, cursor-anchored zoom,
--                  safe Select hit-testing + 3px threshold + selection & mask overlays, explicit Compare & Scopes
-- Right resizable dock: Universal Contextual Inspector (strict palette vs gradient separation!)
local UI = require("lib.ui")
local Library = require("widgets.library")
local Inspector = require("widgets.inspector")
local Popovers = require("widgets.popovers")

local ImageWS = {}

ImageWS.left_tab = "effects" -- "layers" | "assets" | "effects" (opens Effects by default!)
ImageWS.other_tabs_open = false -- Closed by default: cross-tab assets & videos dropdown under Project Bin
ImageWS.left_w = 256
ImageWS.right_w = 340
ImageWS.tool = "select" -- "select" | "hand" | "zoom" | "brush" | "eyedropper" | "text" | "crop"
ImageWS.selected_layer_id = nil -- nil (auto-pick top) | "none" (explicitly deselected) | "master" | numeric layer id
ImageWS.zoom = 1.0
ImageWS.fit_mode = true
ImageWS.pan_x = 0
ImageWS.pan_y = 0

-- Explicit Compare mode: "off" | "split" (Orig vs Proc) | "bypass" (Bypass FX)
-- Kept synchronized with legacy boolean `ImageWS.compare_mode` for main.lua `view.compare` shortcut!
ImageWS.compare_mode = false
ImageWS.compare_variant = "off" -- "off" | "split" | "bypass"
ImageWS._synced_compare_mode = false
ImageWS.compare_split = 0.5

ImageWS.show_scopes = false
ImageWS.scope_kind = 0 -- 0=Histogram, 1=Luma Wave, 2=RGB Parade, 3=Vectorscope

ImageWS.layer_scroll = 0
ImageWS._layer_max_scroll = 0
ImageWS.bin_query = ""
ImageWS.bin_scroll = 0
ImageWS._bin_max_scroll = 0

-- Open composition tab management (closing a tab NEVER deletes the composition from project/video!)
ImageWS.closed_comp_ids = {}
ImageWS.comp_overflow_open = false
ImageWS.comp_overflow_scroll = 0
ImageWS._comp_overflow_max_scroll = 0
ImageWS._comp_overflow_anchor = nil

ImageWS.picked_color = nil -- { r, g, b, a }
ImageWS.brush_parametric_mode = false -- Explicit toggle for parametric ellipse mask drag vs Corruption Map stroke brush
ImageWS.brush_mode = "effect" -- "effect" | "direction" | "density" | "erase"
ImageWS.brush_radius = 32
ImageWS.brush_hardness = 0.65
ImageWS.brush_opacity = 0.85
ImageWS._ref_scrub_drag = nil -- { start_mx, orig_frame, last_frame }
ImageWS._drag_mode = nil -- nil | "pan" | "split" | "transform" | "brush" | "labs_brush" | "crop" | "resize_l" | "resize_r"
ImageWS._drag_layer_id = nil
ImageWS._drag_mx = 0
ImageWS._drag_my = 0
ImageWS._drag_orig_x = 0
ImageWS._drag_orig_y = 0
ImageWS._drag_moved = false
ImageWS._drag_started = false
ImageWS._drag_orig_mask = nil
ImageWS._crop_rect = nil
ImageWS._mmb_panning = false
ImageWS._vp_rect = nil
ImageWS._img_w = 0
ImageWS._img_h = 0

-- Cached subtle dark checkerboard pattern for transparent artwork (UX-15)
local checker_img = nil
local checker_quad = nil
local function get_checkerboard()
    if checker_img then return checker_img, checker_quad end
    local tile = 16
    local half = 8
    local data = love.image.newImageData(tile, tile)
    for py = 0, tile - 1 do
        for px = 0, tile - 1 do
            local a = (math.floor(px / half) + math.floor(py / half)) % 2 == 0
            local v = a and 0.125 or 0.175
            data:setPixel(px, py, v, v, v + 0.012, 1.0)
        end
    end
    checker_img = love.graphics.newImage(data)
    checker_img:setWrap("repeat", "repeat")
    checker_img:setFilter("nearest", "nearest")
    checker_quad = love.graphics.newQuad(0, 0, tile, tile, tile, tile)
    return checker_img, checker_quad
end

local function clamp(v, lo, hi)
    if hi < lo then return lo end
    if v < lo then return lo end
    if v > hi then return hi end
    return v
end

local function matches_query(q, ...)
    if not q or q == "" then return true end
    local ql = tostring(q):lower()
    for i = 1, select("#", ...) do
        local s = select(i, ...)
        if s and tostring(s):lower():find(ql, 1, true) then return true end
    end
    return false
end

-- Keep legacy boolean `ImageWS.compare_mode` and explicit `ImageWS.compare_variant` synchronized
local function sync_compare_state()
    if ImageWS.compare_mode ~= ImageWS._synced_compare_mode then
        if ImageWS.compare_mode then
            if ImageWS.compare_variant == "off" then
                ImageWS.compare_variant = "split"
            end
        else
            ImageWS.compare_variant = "off"
        end
        ImageWS._synced_compare_mode = ImageWS.compare_mode
    end
end

local function set_compare_variant(v)
    ImageWS.compare_variant = v
    ImageWS.compare_mode = (v ~= "off")
    ImageWS._synced_compare_mode = ImageWS.compare_mode
end

-- Cursor-anchored zoom: keeps the image pixel under (ax, ay) stationary! (UX-15)
local function zoom_at_point(new_zoom, ax, ay)
    local vp = ImageWS._vp_rect
    local iw, ih = ImageWS._img_w or 0, ImageWS._img_h or 0
    local old_z = math.max(0.05, ImageWS.zoom or 1.0)
    local nz = clamp(new_zoom, 0.08, 16.0)
    if vp and iw > 0 and ih > 0 and ax and ay then
        local old_dx = vp.x + (vp.w - iw * old_z) * 0.5 + ImageWS.pan_x
        local old_dy = vp.y + (vp.h - ih * old_z) * 0.5 + ImageWS.pan_y
        local img_x = (ax - old_dx) / old_z
        local img_y = (ay - old_dy) / old_z
        ImageWS.fit_mode = false
        ImageWS.zoom = nz
        ImageWS.pan_x = ax - img_x * nz - (vp.x + (vp.w - iw * nz) * 0.5)
        ImageWS.pan_y = ay - img_y * nz - (vp.y + (vp.h - ih * nz) * 0.5)
    else
        ImageWS.fit_mode = false
        ImageWS.zoom = nz
    end
end

-- Crisp dashed rectangle & dashed ellipse helpers for Selection & Mask overlays (UX-13 / UX-14)
local function draw_dashed_segment(x1, y1, x2, y2, dash, gap)
    local dx, dy = x2 - x1, y2 - y1
    local len = math.sqrt(dx * dx + dy * dy)
    if len < 1 then return end
    local ux, uy = dx / len, dy / len
    local step = dash + gap
    local d = 0
    while d < len do
        local d2 = math.min(len, d + dash)
        love.graphics.line(x1 + ux * d, y1 + uy * d, x1 + ux * d2, y1 + uy * d2)
        d = d + step
    end
end

local function draw_dashed_rect(x, y, w, h, col, dash, gap)
    dash, gap = dash or 6, gap or 4
    local x1, y1 = math.floor(x) + 0.5, math.floor(y) + 0.5
    local x2, y2 = math.floor(x + w) - 0.5, math.floor(y + h) - 0.5
    if x2 <= x1 or y2 <= y1 then return end
    love.graphics.setLineWidth(1)
    -- Dark contrast halo under dashes so selection/mask is readable on bright & dark art
    love.graphics.setColor(0, 0, 0, 0.65)
    draw_dashed_segment(x1 + 1, y1 + 1, x2 + 1, y1 + 1, dash, gap)
    draw_dashed_segment(x2 + 1, y1 + 1, x2 + 1, y2 + 1, dash, gap)
    draw_dashed_segment(x2 + 1, y2 + 1, x1 + 1, y2 + 1, dash, gap)
    draw_dashed_segment(x1 + 1, y2 + 1, x1 + 1, y1 + 1, dash, gap)
    UI.set_color(col)
    draw_dashed_segment(x1, y1, x2, y1, dash, gap)
    draw_dashed_segment(x2, y1, x2, y2, dash, gap)
    draw_dashed_segment(x2, y2, x1, y2, dash, gap)
    draw_dashed_segment(x1, y2, x1, y1, dash, gap)
end

local function draw_dashed_ellipse(cx, cy, rx, ry, col)
    if rx < 2 or ry < 2 then return end
    local segs = math.max(24, math.min(96, math.floor((rx + ry) * 0.45)))
    if segs % 2 == 1 then segs = segs + 1 end
    love.graphics.setLineWidth(1.5)
    for pass = 1, 2 do
        if pass == 1 then
            love.graphics.setColor(0, 0, 0, 0.65)
        else
            UI.set_color(col)
        end
        local off = (pass == 1) and 1 or 0
        for i = 0, segs - 1, 2 do
            local a1 = (i / segs) * math.pi * 2
            local a2 = ((i + 1) / segs) * math.pi * 2
            love.graphics.line(
                cx + off + math.cos(a1) * rx, cy + off + math.sin(a1) * ry,
                cx + off + math.cos(a2) * rx, cy + off + math.sin(a2) * ry
            )
        end
    end
    love.graphics.setLineWidth(1)
end

-- Compute layer screen-space bounding box & anchor point from Transform2D + LayerContent (UX-13)
local function compute_layer_bounds(layer, dx, dy, dw, dh, iw, ih)
    local t = layer.transform or {}
    local px = tonumber(t.pos_x) or 0.0
    local py = tonumber(t.pos_y) or 0.0
    local sx = math.max(0.05, math.abs(tonumber(t.scale_x) or 1.0))
    local sy = math.max(0.05, math.abs(tonumber(t.scale_y) or 1.0))
    local ax = clamp(tonumber(t.anchor_x) or 0.5, 0.0, 1.0)
    local ay = clamp(tonumber(t.anchor_y) or 0.5, 0.0, 1.0)
    local rot_deg = tonumber(t.rotation_deg) or 0.0

    local bw_frac, bh_frac = 1.0, 1.0
    local c = layer.content
    local ctype = c and c.type or "primary_media"
    if ctype == "shape" then
        bw_frac = clamp(tonumber(c.width_frac) or 0.5, 0.04, 2.0)
        bh_frac = clamp(tonumber(c.height_frac) or 0.5, 0.04, 2.0)
    elseif ctype == "text" then
        local txt = tostring(c.text or "Text")
        local size_px = math.max(10, tonumber(c.size_px) or 42)
        local max_line_chars = 1
        local lines = 0
        for line in (txt .. "\n"):gmatch("([^\n]*)\n") do
            lines = lines + 1
            if #line > max_line_chars then max_line_chars = #line end
        end
        lines = math.max(1, lines)
        local est_w = math.max(size_px * 1.5, max_line_chars * size_px * 0.62)
        local est_h = math.max(size_px * 1.2, lines * size_px * (tonumber(c.line_spacing) or 1.25))
        bw_frac = clamp(est_w / math.max(1, iw), 0.12, 0.96)
        bh_frac = clamp(est_h / math.max(1, ih), 0.08, 0.90)
    elseif ctype == "null" then
        bw_frac = 0.14
        bh_frac = 0.14
    end

    local lw_px = math.max(18, dw * bw_frac * sx)
    local lh_px = math.max(18, dh * bh_frac * sy)
    local anchor_px_x = dx + dw * (ax + px)
    local anchor_px_y = dy + dh * (ay + py)
    local lx = anchor_px_x - lw_px * ax
    local ly = anchor_px_y - lh_px * ay

    return {
        x = lx,
        y = ly,
        w = lw_px,
        h = lh_px,
        anchor_x = anchor_px_x,
        anchor_y = anchor_px_y,
        rot_rad = math.rad(rot_deg),
        ctype = ctype,
    }
end

local function point_in_layer_bounds(mx, my, b)
    local px, py = mx, my
    if math.abs(b.rot_rad) > 1e-4 then
        local vx = mx - b.anchor_x
        local vy = my - b.anchor_y
        local cs = math.cos(-b.rot_rad)
        local sn = math.sin(-b.rot_rad)
        px = b.anchor_x + vx * cs - vy * sn
        py = b.anchor_y + vx * sn + vy * cs
    end
    return px >= b.x and px <= b.x + b.w and py >= b.y and py <= b.y + b.h
end

-- Recursive cycle-safe layer lookup (supports top-level layers AND children inside Group layers)
local function find_layer_rec(list, target_id, parent_group, depth)
    if type(list) ~= "table" or target_id == nil or (depth or 0) > 8 then return nil end
    for idx, l in ipairs(list) do
        if l.id == target_id then
            return l, list, idx, parent_group
        end
        if l.content and l.content.type == "group" and type(l.content.children) == "table" then
            local fl, plist, pidx, pg = find_layer_rec(l.content.children, target_id, l, (depth or 0) + 1)
            if fl then return fl, plist, pidx, pg end
        end
    end
    return nil
end

local function hit_test_layers(doc, mx, my, dx, dy, dw, dh, iw, ih)
    local hit_unlocked = nil
    local hit_locked = nil
    local function walk(list, parent_locked, depth)
        if type(list) ~= "table" or (depth or 0) > 8 then return end
        for idx = #list, 1, -1 do
            local l = list[idx]
            if l.visible ~= false and not l.field_only then
                local eff_locked = parent_locked or (l.locked == true)
                if l.content and l.content.type == "group" and type(l.content.children) == "table" and #l.content.children > 0 then
                    walk(l.content.children, eff_locked, (depth or 0) + 1)
                    if hit_unlocked then return end
                else
                    local b = compute_layer_bounds(l, dx, dy, dw, dh, iw, ih)
                    if point_in_layer_bounds(mx, my, b) then
                        if eff_locked then
                            if not hit_locked then hit_locked = l end
                        else
                            hit_unlocked = l
                            return
                        end
                    end
                end
            end
        end
    end
    walk((doc and doc.layers) or {}, false, 0)
    return hit_unlocked, hit_locked
end

function ImageWS.cancel_drag(state, dispatch)
    if ImageWS.comp_overflow_open then
        ImageWS.comp_overflow_open = false
        return true
    end
    if not ImageWS._drag_mode then return false end
    local mode = ImageWS._drag_mode
    local tgt = state and ImageWS.resolve_target(state)
    local drag_lyr = nil
    if state and state.nle and state.nle.image_doc and ImageWS._drag_layer_id then
        drag_lyr = find_layer_rec(state.nle.image_doc.layers, ImageWS._drag_layer_id)
    end
    drag_lyr = drag_lyr or (tgt and tgt.layer)
    if mode == "transform" and drag_lyr and drag_lyr.transform then
        drag_lyr.transform.pos_x = ImageWS._drag_orig_x
        drag_lyr.transform.pos_y = ImageWS._drag_orig_y
        if dispatch then dispatch("nle.preview_live") end
    elseif (mode == "brush" or mode == "crop") and drag_lyr and ImageWS._drag_orig_mask then
        drag_lyr.mask = ImageWS._drag_orig_mask
        if dispatch then dispatch("nle.preview_live") end
    elseif mode == "labs_brush" then
        ImageWS._labs_stroke_pts = nil
    end
    ImageWS._drag_mode = nil
    ImageWS._drag_layer_id = nil
    ImageWS._drag_moved = false
    ImageWS._drag_started = false
    ImageWS._drag_orig_mask = nil
    ImageWS._crop_rect = nil
    return true
end

function ImageWS.reset_view()
    ImageWS.fit_mode = true
    ImageWS.pan_x = 0
    ImageWS.pan_y = 0
end

function ImageWS.handle_text(t)
    if UI.focused_input_id == "img_bin_search" then
        ImageWS.bin_query = UI.text_edit_insert("img_bin_search", ImageWS.bin_query, t)
        ImageWS.bin_scroll = 0
        return true
    end
    return false
end

function ImageWS.handle_key(key)
    if UI.focused_input_id == "img_bin_search" then
        local nq, handled = UI.text_edit_key("img_bin_search", ImageWS.bin_query, key)
        if nq ~= ImageWS.bin_query then
            ImageWS.bin_query = nq
            ImageWS.bin_scroll = 0
        end
        if handled then return true end
    end
    if key == "escape" and ImageWS.comp_overflow_open then
        ImageWS.comp_overflow_open = false
        return true
    end
    if not UI.focused_input_id and ImageWS.tool == "brush" then
        if key == "[" then
            ImageWS.brush_radius = clamp((ImageWS.brush_radius or 32) - 4, 2, 256)
            return true
        elseif key == "]" then
            ImageWS.brush_radius = clamp((ImageWS.brush_radius or 32) + 4, 2, 256)
            return true
        end
    end
    return false
end

-- Collect AdvancedGlitch effects on the active Image composition (for unified Corruption Map brush & Preview Frame pill)
local function collect_comp_glitch_effects(state, target)
    local any_fx = nil
    local time_fxs = {}
    local primary_time = nil
    local sel_id = state and state.selected_fx_id
    local seen = {}

    local function consider(fx)
        if type(fx) ~= "table" or fx.kind ~= "AdvancedGlitch" then return end
        local key = fx.id or fx
        if seen[key] then return end
        seen[key] = true
        if not any_fx or (sel_id ~= nil and fx.id == sel_id) then
            any_fx = fx
        end
        local gg = fx.glitch_group
        if type(gg) == "table" then
            local has_time = (gg.timing_mode == "events")
                or (gg.timing_mode == "sequence")
                or (type(gg.event_tracks) == "table" and #gg.event_tracks > 0)
                or (type(gg.failure_stages) == "table" and #gg.failure_stages > 0)
            if has_time then
                time_fxs[#time_fxs + 1] = fx
                if not primary_time or (sel_id ~= nil and fx.id == sel_id) then
                    primary_time = fx
                end
            end
        end
    end

    if target and type(target.effects) == "table" then
        for _, fx in ipairs(target.effects) do consider(fx) end
    end
    local doc = state and state.nle and state.nle.image_doc
    if doc then
        local function walk(layers, depth)
            if type(layers) ~= "table" or depth > 8 then return end
            for _, l in ipairs(layers) do
                for _, fx in ipairs(l.effects or {}) do consider(fx) end
                if l.content and l.content.type == "group" and type(l.content.children) == "table" then
                    walk(l.content.children, depth + 1)
                end
            end
        end
        walk(doc.layers, 0)
        for _, fx in ipairs(doc.master_fx or {}) do consider(fx) end
    end
    if state and state.nle and type(state.nle.image_effect_layers) == "table" then
        for _, fx in ipairs(state.nle.image_effect_layers) do consider(fx) end
    end
    return any_fx, time_fxs, primary_time
end

local function get_brush_cfg(state)
    local lb = state and state.labs and state.labs.brush
    return {
        mode     = (lb and lb.mode) or ImageWS.brush_mode or "effect",
        radius   = (lb and lb.radius) or ImageWS.brush_radius or 32,
        hardness = (lb and lb.hardness) or ImageWS.brush_hardness or 0.65,
        opacity  = (lb and lb.opacity) or ImageWS.brush_opacity or 0.85,
    }
end

local function apply_brush_cfg_change(state, dispatch, patch)
    local cur = get_brush_cfg(state)
    for k, v in pairs(patch) do cur[k] = v end
    ImageWS.brush_mode = cur.mode
    ImageWS.brush_radius = cur.radius
    ImageWS.brush_hardness = cur.hardness
    ImageWS.brush_opacity = cur.opacity
    dispatch("labs.brush_config", {
        enabled = (state and state.labs and state.labs.brush and state.labs.brush.enabled == true) or (not ImageWS.brush_parametric_mode and ImageWS.tool == "brush"),
        mode = cur.mode,
        radius = cur.radius,
        hardness = cur.hardness,
        opacity = cur.opacity,
    })
end

local function is_stroke_brush_active(state, any_glitch_fx)
    if state and state.labs and state.labs.brush and state.labs.brush.enabled then
        return true
    end
    if ImageWS.tool == "brush" then
        if ImageWS.brush_parametric_mode then return false end
        if any_glitch_fx ~= nil or Inspector.tab == "mask" then
            return true
        end
    end
    return false
end

function ImageWS.resolve_target(state)
    local doc = state.nle and state.nle.image_doc
    if not doc or not state.nle.image_doc_enabled then
        -- Legacy fallback explicit stack
        return {
            valid = true,
            scope = "image_legacy",
            owner_id = 0,
            breadcrumb = "Image Stack (Global)",
            effects = (state.nle and state.nle.image_effect_layers) or {},
            layer = nil,
        }
    end
    local cname = doc.name or "Composition"
    if ImageWS.selected_layer_id == "master" or ImageWS.selected_layer_id == "none" then
        doc.master_fx = doc.master_fx or {}
        return {
            valid = true,
            scope = "image_master",
            owner_id = 0,
            breadcrumb = cname .. " > Master FX",
            effects = doc.master_fx,
            layer = nil,
        }
    end
    local layers = doc.layers or {}
    local sel = find_layer_rec(layers, ImageWS.selected_layer_id)
    if not sel and ImageWS.selected_layer_id == nil and layers[1] then
        sel = layers[#layers]
        ImageWS.selected_layer_id = sel.id
    end
    if sel then
        sel.effects = sel.effects or {}
        return {
            valid = true,
            scope = "image_layer",
            owner_id = sel.id,
            breadcrumb = cname .. " > Layer: " .. (sel.name or "Layer"),
            effects = sel.effects,
            layer = sel,
        }
    end
    doc.master_fx = doc.master_fx or {}
    return {
        valid = true,
        scope = "image_master",
        owner_id = 0,
        breadcrumb = cname .. " > Master FX",
        effects = doc.master_fx,
        layer = nil,
    }
end

-- UX-09 & UX-12 & UX-16: Scrollable Layers panel with sticky [+ Add Layer...] picker & [M] MASTER FX header
local function draw_layers_panel(x, y, w, h, state, dispatch)
    local pad = 8
    local ix = x + pad
    local iw = w - pad * 2
    local cy = y + pad

    -- UX-12: Unified [+ Add Layer…] button exposing ALL 9 layer types via Popovers.open_layer_picker
    local add_btn_h = 26
    local add_lbl = (iw < 160) and "+ Layer…" or "+ Add Layer…"
    if UI.button("img_add_layer_picker", add_lbl, ix, cy, iw, add_btn_h, {
        font = UI.fonts.xs,
        align = "center",
        tooltip = "Add Layer (Image, Text, Shape, Solid, Gradient, Generator, Adjustment, Group, Null)",
    }) then
        Popovers.open_layer_picker({ x = ix, y = cy, w = iw, h = add_btn_h }, state)
    end
    cy = cy + add_btn_h + 6
    UI.dotted_hline(x, cy, w)
    cy = cy + 6

    local doc = state.nle and state.nle.image_doc
    if not doc then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("Open an image or create a blank canvas to author non-destructive layers.", ix, cy + 8, iw, "left")
        return
    end

    -- Sticky [M] MASTER FX row at top of layer hierarchy
    local is_master = (ImageWS.selected_layer_id == "master")
    local mhov = UI.in_rect(ix, cy, iw, 28) and UI.active_id == nil
    UI.set_color(is_master and UI.theme.surface_active or (mhov and UI.theme.surface_hi or UI.theme.bg))
    love.graphics.rectangle("fill", ix, cy, iw, 28)
    if is_master then UI.solid_rect_outline(ix, cy, iw, 28, UI.theme.accent or UI.theme.border_solid) else UI.dotted_rect(ix, cy, iw, 28) end
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    local mcnt = doc.master_fx and #doc.master_fx or 0
    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("[M] MASTER FX  (%d)", mcnt), iw - 12), ix + 8, cy + 7)
    if mhov then
        UI.set_tooltip("Composition-wide post-processing effects applied after all layers")
        if UI.pressed then
            ImageWS.selected_layer_id = "master"
            state.selected_fx_id = nil
        end
    end
    cy = cy + 34

    -- UX-09: Scrollable collapsible layer tree (supports top-level layers + Group folders holding multiple child layers!)
    ImageWS._collapsed_groups = ImageWS._collapsed_groups or {}
    local layers = doc.layers or {}
    local flat_rows = {}
    local first_group = nil
    local selected_group = nil
    for _, l in ipairs(layers) do
        if l.content and l.content.type == "group" then
            if not first_group then first_group = l end
            if l.id == ImageWS.selected_layer_id then selected_group = l end
        end
    end
    local target_group = selected_group or first_group

    local function flatten_layers(list, depth, parent_grp)
        if type(list) ~= "table" or depth > 6 then return end
        for idx = #list, 1, -1 do
            local l = list[idx]
            flat_rows[#flat_rows + 1] = {
                layer = l,
                list = list,
                idx = idx,
                depth = depth,
                parent_grp = parent_grp,
            }
            if l.content and l.content.type == "group" and type(l.content.children) == "table" and not ImageWS._collapsed_groups[l.id] then
                flatten_layers(l.content.children, depth + 1, l)
            end
        end
    end
    flatten_layers(layers, 0, nil)

    local list_y = cy
    local footer_h = 38
    local list_h = math.max(60, (y + h) - list_y - footer_h)
    local row_h = 36
    local row_gap = 4
    local content_h = #flat_rows * (row_h + row_gap)
    ImageWS._layer_max_scroll = math.max(0, content_h - list_h)
    ImageWS.layer_scroll = clamp(ImageWS.layer_scroll or 0, 0, ImageWS._layer_max_scroll)

    -- Register visible scroll region (z = 10 > viewport z = 1 so wheel over Layers NEVER zooms canvas!)
    UI.register_scroll_region("img_layers", x, list_y, w, list_h, 10, function(dy)
        ImageWS.layer_scroll = clamp((ImageWS.layer_scroll or 0) - dy * 38, 0, ImageWS._layer_max_scroll)
        return true
    end)

    local sb_reserve = (ImageWS._layer_max_scroll > 1) and 9 or 0
    local row_w = math.max(40, iw - sb_reserve)

    UI.push_clip(x, list_y, math.max(1, w - sb_reserve), list_h)
    local ly = list_y - ImageWS.layer_scroll
    local changed = false
    for _, row in ipairs(flat_rows) do
        local l = row.layer
        local list = row.list
        local idx = row.idx
        local depth = row.depth
        local parent_grp = row.parent_grp
        local is_group = (l.content and l.content.type == "group")
        local is_sel = (ImageWS.selected_layer_id == l.id)
        if ly + row_h >= list_y and ly <= list_y + list_h then
            local indent = math.min(28, depth * 12)
            local rx_l = ix + indent
            local rw_l = math.max(40, row_w - indent)
            local compact_l = (rw_l < 196)
            local btn_w = compact_l and 16 or 18
            local has_grp_btn = (not is_group and parent_grp ~= nil)
                or (not is_group and parent_grp == nil and target_group ~= nil)
                or (is_group and type(l.content.children) == "table" and #l.content.children > 0)
            local grp_btn_w = has_grp_btn and (compact_l and 22 or 26) or 0
            local row_hov = UI.in_rect(rx_l, ly, rw_l, row_h)
            local show_reorder = (not compact_l) or is_sel or row_hov
            local r_btns = (show_reorder and (btn_w * 4 + 10) or (btn_w * 2 + 6)) + (has_grp_btn and (grp_btn_w + 2) or 0)
            local left_pad = is_group and 42 or 24
            local hov = UI.in_rect(rx_l + left_pad, ly, math.max(16, rw_l - left_pad - r_btns), row_h) and UI.active_id == nil
            if hov then UI.set_cursor("hand", 1) end

            if depth > 0 then
                UI.set_color(UI.theme.border_solid)
                love.graphics.line(rx_l - 6, ly, rx_l - 6, ly + row_h * 0.5, rx_l, ly + row_h * 0.5)
            end

            UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", rx_l, ly, rw_l, row_h)
            if is_sel then
                UI.solid_rect_outline(rx_l, ly, rw_l, row_h, l.locked and UI.theme.warn or (UI.theme.accent or UI.theme.border_solid))
            else
                UI.dotted_rect(rx_l, ly, rw_l, row_h)
            end

            -- Eye toggle
            if UI.button("ly_vis_" .. tostring(l.id), l.visible ~= false and "V" or "-", rx_l + 3, ly + 7, 18, 22, { active = l.visible ~= false, ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Toggle layer visibility" }) then
                l.visible = not (l.visible ~= false)
                changed = true
            end
            -- Collapse/expand chevron for Group folders
            if is_group then
                local col_g = ImageWS._collapsed_groups[l.id] == true
                if UI.button("ly_fold_" .. tostring(l.id), col_g and ">" or "v", rx_l + 22, ly + 7, 17, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = col_g and "Expand group folder" or "Collapse group folder" }) then
                    ImageWS._collapsed_groups[l.id] = not col_g
                end
            end

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(l.locked and UI.theme.warn or (l.visible ~= false and UI.theme.text or UI.theme.text_muted))
            local kind_tag = (l.content and l.content.type) or "layer"
            local fx_n = (l.effects and #l.effects) or 0
            local lbl_max = math.max(14, rw_l - left_pad - r_btns - 4)
            local name_prefix = (l.locked and "[L] " or "") .. (l.field_only and "[FLD] " or "") .. (is_group and "[G] " or "")
            love.graphics.print(UI.truncate(UI.fonts.xs, name_prefix .. (l.name or "Layer"), lbl_max), rx_l + left_pad, ly + 3)
            UI.set_color(UI.theme.text_muted)
            local mask_tag = (l.mask and l.mask.shape and l.mask.shape ~= "none") and (" · MASK") or ""
            local child_tag = is_group and (" · " .. tostring(type(l.content.children) == "table" and #l.content.children or 0) .. "L") or ""
            local meta = kind_tag .. child_tag .. (fx_n > 0 and (" · " .. fx_n .. " FX") or "") .. mask_tag .. (l.field_only and " · FIELD" or "") .. (l.guide_layer and " · GUIDE" or "")
            love.graphics.print(UI.truncate(UI.fonts.xs, meta, lbl_max), rx_l + left_pad, ly + 19)

            if hov and UI.pressed then
                ImageWS.selected_layer_id = l.id
                state.selected_fx_id = nil
            end

            -- Group Membership ([>G] / [Out] / [Ung]), Lock, Reorder & Delete buttons
            local bx = rx_l + rw_l - r_btns + 2
            if has_grp_btn then
                if is_group then
                    if UI.button("ly_ung_" .. tostring(l.id), compact_l and "U" or "Ung", bx, ly + 7, grp_btn_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Ungroup children back to top level" }) then
                        local ch_list = l.content.children or {}
                        for ci = 1, #ch_list do
                            table.insert(list, idx + ci, ch_list[ci])
                        end
                        table.remove(list, idx)
                        if ImageWS.selected_layer_id == l.id then ImageWS.selected_layer_id = nil end
                        changed = true
                        break
                    end
                elseif parent_grp then
                    if UI.button("ly_out_" .. tostring(l.id), compact_l and "<" or "Out", bx, ly + 7, grp_btn_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Move layer out of group to top level" }) then
                        local moved = table.remove(list, idx)
                        if moved then
                            doc.layers[#doc.layers + 1] = moved
                            changed = true
                            break
                        end
                    end
                elseif target_group then
                    if UI.button("ly_ing_" .. tostring(l.id), ">G", bx, ly + 7, grp_btn_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Move layer inside '" .. tostring(target_group.name or "Group") .. "'" }) then
                        local moved = table.remove(list, idx)
                        if moved then
                            target_group.content.children = target_group.content.children or {}
                            target_group.content.children[#target_group.content.children + 1] = moved
                            ImageWS._collapsed_groups[target_group.id] = false
                            changed = true
                            break
                        end
                    end
                end
                bx = bx + grp_btn_w + 2
            end

            if UI.button("ly_lk_" .. tostring(l.id), "L", bx, ly + 7, btn_w, 22, { active = l.locked == true, danger = l.locked == true, ghost = not l.locked, font = UI.fonts.xs, align = "center", tooltip = l.locked and "Unlock layer" or "Lock layer to prevent edits/movement" }) then
                l.locked = not (l.locked == true)
                changed = true
            end
            bx = bx + btn_w + 2
            if show_reorder then
                if UI.button("ly_up_" .. tostring(l.id), "↑", bx, ly + 7, btn_w, 22, { ghost = true, disabled = (idx >= #list), font = UI.fonts.xs, align = "center", tooltip = "Move layer up" }) and idx < #list then
                    list[idx], list[idx + 1] = list[idx + 1], list[idx]
                    changed = true
                    break
                end
                bx = bx + btn_w + 2
                if UI.button("ly_dn_" .. tostring(l.id), "↓", bx, ly + 7, btn_w, 22, { ghost = true, disabled = (idx <= 1), font = UI.fonts.xs, align = "center", tooltip = "Move layer down" }) and idx > 1 then
                    list[idx], list[idx - 1] = list[idx - 1], list[idx]
                    changed = true
                    break
                end
                bx = bx + btn_w + 2
            end
            if UI.button("ly_rm_" .. tostring(l.id), "×", bx, ly + 7, btn_w + 1, 22, { danger = true, disabled = l.locked == true, font = UI.fonts.xs, align = "center", tooltip = l.locked and "Unlock layer before deleting" or "Delete layer" }) then
                dispatch("layer.delete", l.id)
                break
            end
        end
        ly = ly + row_h + row_gap
    end
    UI.pop_clip()

    local ns_l, _ = UI.draw_scrollbar("img_layers_sb", x, list_y, w, list_h, ImageWS.layer_scroll, content_h)
    ImageWS.layer_scroll = ns_l

    -- UX-16 / FU-07: Bottom handoff button opens Handoff Dialog (shows mode, track, duration, actual sequence FPS)
    local by = y + h - 32
    local send_lbl = UI.fit_label(UI.fonts.xs, iw - 10, "Send Editable Artwork -> Video", "Send to Video", "To Video")
    if UI.button("img_send_vid", send_lbl, ix, by, iw, 26, {
        primary = true,
        font = UI.fonts.xs,
        align = "center",
        tooltip = "Configure mode, destination track, duration & sequence FPS before sending to Video",
    }) then
        Popovers.open_handoff_dialog("send", state)
    end

    if changed then dispatch("nle.commit_live") end
end

-- UX-10: Scrollable & Searchable Assets + Compositions Bin (supports 50+ Assets & 20+ Comps, zero truncating breaks!)
local function draw_assets_panel(x, y, w, h, state, dispatch)
    local pad = 8
    local ix = x + pad
    local iw = w - pad * 2
    local cy = y + pad

    local imp_lbl = UI.fit_label(UI.fonts.xs, iw - 10, "+ Import Media to Bin", "+ Import Media", "+ Import")
    if UI.button("bin_imp", imp_lbl, ix, cy, iw, 26, { primary = true, font = UI.fonts.xs, align = "center", tooltip = "Import image, video, or audio into shared Project Bin" }) then
        dispatch("media.import_bin")
    end
    cy = cy + 31

    -- Search box "img_bin_search"
    UI.text_box("img_bin_search", ImageWS.bin_query, "Search comps & assets…", ix, cy, iw, 24, {
        font = UI.fonts.xs,
        tooltip = "Filter compositions and media assets by name or type",
        on_change = function(v)
            ImageWS.bin_query = v
            ImageWS.bin_scroll = 0
        end,
    })
    cy = cy + 30
    UI.dotted_hline(x, cy, w)
    cy = cy + 6

    local all_comps = (state.nle and state.nle.compositions) or {}
    local all_assets = (state.nle and state.nle.assets) or {}
    local active_comp_id = (state.status and state.status.active_comp_id) or (state.nle and state.nle.active_comp_id) or ""

    -- Separate assets from OTHER tabs/projects into a dedicated closed-by-default dropdown!
    local cur_asset_paths = {}
    for _, a in ipairs(all_assets) do
        if a.path and a.path ~= "" then cur_asset_paths[a.path] = true end
    end
    local other_tab_items = {}
    for _, item in ipairs(state.cross_tab_assets or {}) do
        if item.source_comp_id ~= active_comp_id and item.path and item.path ~= "" then
            if matches_query(ImageWS.bin_query, item.name, item.kind, item.path, item.source_tab) then
                other_tab_items[#other_tab_items + 1] = item
            end
        end
    end
    -- Also expose other compositions' media layers not yet in current assets
    for _, c in ipairs(all_comps) do
        if c.comp_id ~= active_comp_id then
            for _, cl in ipairs(c.layers or {}) do
                local p = cl.content and cl.content.path
                if p and p ~= "" and not cur_asset_paths[p] then
                    cur_asset_paths[p] = true
                    local nm = p:match("([^/\\]+)$") or cl.name or "Media"
                    if matches_query(ImageWS.bin_query, nm, c.name, p) then
                        other_tab_items[#other_tab_items + 1] = {
                            name = nm, path = p, kind = "image",
                            source_tab = c.name or c.comp_id, source_comp_id = c.comp_id,
                        }
                    end
                end
            end
        end
    end

    local comps = {}
    for _, c in ipairs(all_comps) do
        if matches_query(ImageWS.bin_query, c.name, c.comp_id) then
            comps[#comps + 1] = c
        end
    end
    local assets = {}
    for _, a in ipairs(all_assets) do
        if matches_query(ImageWS.bin_query, a.name, a.kind, a.path) then
            assets[#assets + 1] = a
        end
    end

    local list_y = cy
    local list_h = math.max(60, (y + h) - list_y - 4)
    local row_h = 34
    local row_step = 38

    -- Precompute exact content height for scrollbar + scroll bounds (NO `break` dropping items!)
    local content_h = 16 -- COMPOSITIONS header
    if #comps == 0 then
        content_h = content_h + 22
    else
        content_h = content_h + #comps * row_step
    end
    content_h = content_h + 6 + 16 -- gap + ASSETS header
    if #assets == 0 then
        content_h = content_h + 24
    else
        content_h = content_h + #assets * row_step
    end
    -- Collapsible "Assets from Other Tabs" dropdown (closed by default!)
    content_h = content_h + 8 + 26
    if ImageWS.other_tabs_open then
        if #other_tab_items == 0 then
            content_h = content_h + 24
        else
            content_h = content_h + #other_tab_items * row_step
        end
    end
    content_h = content_h + 6

    ImageWS._bin_max_scroll = math.max(0, content_h - list_h)
    ImageWS.bin_scroll = clamp(ImageWS.bin_scroll or 0, 0, ImageWS._bin_max_scroll)

    UI.register_scroll_region("img_bin", x, list_y, w, list_h, 10, function(dy)
        ImageWS.bin_scroll = clamp((ImageWS.bin_scroll or 0) - dy * 38, 0, ImageWS._bin_max_scroll)
        return true
    end)

    local sb_reserve = (ImageWS._bin_max_scroll > 1) and 9 or 0
    local row_w = math.max(40, iw - sb_reserve)

    UI.push_clip(x, list_y, math.max(1, w - sb_reserve), list_h)
    local ly = list_y - ImageWS.bin_scroll

    -- Shared Editable Compositions
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    if ly + 16 >= list_y and ly <= list_y + list_h then
        love.graphics.print(UI.truncate(UI.fonts.xs, string.format("COMPOSITIONS (%d/%d)", #comps, #all_comps), row_w), ix, ly)
    end
    ly = ly + 16
    if #comps == 0 then
        if ly + 22 >= list_y and ly <= list_y + list_h then
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, ImageWS.bin_query ~= "" and "No matching compositions." or "No compositions yet.", row_w), ix, ly + 2)
        end
        ly = ly + 22
    else
        for _, c in ipairs(comps) do
            if ly + row_h >= list_y and ly <= list_y + list_h then
                local act = (state.status and state.status.active_comp_id == c.comp_id)
                UI.set_color(act and UI.theme.surface_active or UI.theme.surface)
                love.graphics.rectangle("fill", ix, ly, row_w, row_h)
                UI.dotted_rect(ix, ly, row_w, row_h)
                UI.set_color(UI.theme.text)
                love.graphics.print(UI.truncate(UI.fonts.xs, c.name or c.comp_id, math.max(0, row_w - 64)), ix + 6, ly + 4)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, string.format("%dx%d · %dL", c.canvas_width or 0, c.canvas_height or 0, c.layers and #c.layers or 0), math.max(0, row_w - 64)), ix + 6, ly + 18)
                if UI.button("bin_op_c_" .. tostring(c.comp_id), "Open", ix + row_w - 56, ly + 6, 50, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Open composition in Image workspace" }) then
                    ImageWS.closed_comp_ids[c.comp_id] = nil
                    dispatch("comp.select", c.comp_id)
                end
            end
            ly = ly + row_step
        end
    end

    ly = ly + 6
    if ly + 16 >= list_y and ly <= list_y + list_h then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, string.format("MEDIA ASSETS (%d/%d)", #assets, #all_assets), row_w), ix, ly)
    end
    ly = ly + 16
    if #assets == 0 then
        if ly + 24 >= list_y and ly <= list_y + list_h then
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, ImageWS.bin_query ~= "" and "No matching media assets." or "No media assets registered yet.", row_w), ix, ly + 4)
        end
        ly = ly + 24
    else
        for _, a in ipairs(assets) do
            if ly + row_h >= list_y and ly <= list_y + list_h then
                UI.set_color(UI.theme.surface)
                love.graphics.rectangle("fill", ix, ly, row_w, row_h)
                UI.dotted_rect(ix, ly, row_w, row_h)
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(a.offline and UI.theme.danger or UI.theme.text)
                love.graphics.print(UI.truncate(UI.fonts.xs, (a.offline and "[OFF] " or "") .. (a.name or "Asset"), math.max(20, row_w - 64)), ix + 6, ly + 4)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, string.format("%s · %dx%d", tostring(a.kind or "media"), a.width or 0, a.height or 0), math.max(20, row_w - 64)), ix + 6, ly + 18)
                if UI.button("bin_use_a_" .. tostring(a.id), "+Layer", ix + row_w - 56, ly + 6, 50, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Add asset as new layer in active composition" }) then
                    dispatch("layer.add_media_path", a.path)
                end
            end
            ly = ly + row_step
        end
    end

    -- Collapsible "From Other Tabs" cross-import dropdown (closed by default!)
    ly = ly + 8
    local ot_pfx = ImageWS.other_tabs_open and "v " or "> "
    local ot_hdr = UI.fit_label(UI.fonts.xs, row_w - 10, ot_pfx .. string.format("From Other Tabs (%d)", #other_tab_items), ot_pfx .. string.format("Other Tabs (%d)", #other_tab_items))
    if ly + 24 >= list_y and ly <= list_y + list_h then
        if UI.button("img_bin_ot_tog", ot_hdr, ix, ly, row_w, 22, { active = ImageWS.other_tabs_open, ghost = not ImageWS.other_tabs_open, font = UI.fonts.xs, align = "left", tooltip = "Assets & videos from other open/recent project tabs (closed by default)" }) then
            ImageWS.other_tabs_open = not ImageWS.other_tabs_open
        end
    end
    ly = ly + 26
    if ImageWS.other_tabs_open then
        if #other_tab_items == 0 then
            if ly + 22 >= list_y and ly <= list_y + list_h then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, "No assets from other tabs yet.", math.max(20, row_w - 8)), ix + 4, ly + 4)
            end
            ly = ly + 24
        else
            local ot_compact = (row_w < 170)
            local ot_bw = ot_compact and 44 or 58
            local ot_lbl = ot_compact and "+Add" or "+Import"
            for oi, ot in ipairs(other_tab_items) do
                if ly + row_h >= list_y and ly <= list_y + list_h then
                    UI.set_color(UI.theme.bg)
                    love.graphics.rectangle("fill", ix + 4, ly, math.max(30, row_w - 4), row_h)
                    UI.dotted_rect(ix + 4, ly, math.max(30, row_w - 4), row_h)
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, ot.name or "Media", math.max(20, row_w - ot_bw - 18)), ix + 10, ly + 4)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("%s · %s", tostring(ot.kind or "media"), tostring(ot.source_tab or "Other Tab")), math.max(20, row_w - ot_bw - 18)), ix + 10, ly + 18)
                    if UI.button("img_ot_imp_" .. tostring(oi), ot_lbl, ix + row_w - ot_bw - 4, ly + 6, ot_bw, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Cross-import asset from '" .. tostring(ot.source_tab or "Other Tab") .. "' into this tab" }) then
                        dispatch("media.cross_import", { path = ot.path, target = "image" })
                    end
                end
                ly = ly + row_step
            end
        end
    end

    UI.pop_clip()
    local ns_b, _ = UI.draw_scrollbar("img_bin_sb", x, list_y, w, list_h, ImageWS.bin_scroll, content_h)
    ImageWS.bin_scroll = ns_b
end

-- Helper to build visible open composition tabs (every tab is individually closable!) (UX-11)
local function collect_open_comps(state)
    local all_comps = (state.nle and state.nle.compositions) or {}
    local active_id = (state.status and state.status.active_comp_id) or (state.nle and state.nle.active_comp_id)
    local open_list = {}
    local closed_list = {}
    for _, c in ipairs(all_comps) do
        if ImageWS.closed_comp_ids[c.comp_id] then
            closed_list[#closed_list + 1] = c
        else
            open_list[#open_list + 1] = c
        end
    end
    return open_list, closed_list, active_id
end

-- Draw floating Composition Overflow Dropdown (`[▾ N]`) cleanly on top (UX-11)
local function draw_comp_overflow_dropdown(open_comps, closed_comps, active_id, dispatch)
    if not ImageWS.comp_overflow_open or not ImageWS._comp_overflow_anchor then return end
    local W, H = UI.logical_dimensions()
    local anc = ImageWS._comp_overflow_anchor
    local pw = math.min(280, math.max(190, W - 24))
    local row_h = 28
    local total_rows = #open_comps + (#closed_comps > 0 and (#closed_comps + 1) or 0)
    local content_h = math.max(row_h, total_rows * (row_h + 3) + 6)
    local max_body_h = math.min(300, math.max(84, H - (anc.y + anc.h) - 24))
    local body_h = math.min(max_body_h, content_h)
    local ph = body_h + 28
    local px = math.floor(clamp(anc.x + anc.w - pw, 8, W - pw - 8))
    local py = math.floor(clamp(anc.y + anc.h + 2, 8, H - ph - 8))

    -- Dismiss on Escape or click outside
    if UI._esc_pressed or (UI.pressed and not UI.in_rect(px, py, pw, ph) and not UI.in_rect(anc.x, anc.y, anc.w, anc.h)) then
        ImageWS.comp_overflow_open = false
        return
    end

    -- Shadow & shell
    love.graphics.setColor(0, 0, 0, 0.45)
    love.graphics.rectangle("fill", px + 4, py + 4, pw, ph)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", px, py, pw, ph)
    UI.solid_rect_outline(px, py, pw, ph, UI.theme.border_solid)

    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text_dim)
    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("OPEN COMPOSITIONS (%d)", #open_comps), pw - 16), px + 8, py + 6)
    UI.dotted_hline(px + 1, py + 22, pw - 2)

    local list_x = px + 6
    local list_y = py + 25
    local list_w = pw - 12
    ImageWS._comp_overflow_max_scroll = math.max(0, content_h - body_h)
    ImageWS.comp_overflow_scroll = clamp(ImageWS.comp_overflow_scroll or 0, 0, ImageWS._comp_overflow_max_scroll)

    UI.register_scroll_region("img_comp_overflow", px, py, pw, ph, 160, function(dy)
        ImageWS.comp_overflow_scroll = clamp((ImageWS.comp_overflow_scroll or 0) - dy * 34, 0, ImageWS._comp_overflow_max_scroll)
        return true
    end)

    local sb_w = (ImageWS._comp_overflow_max_scroll > 1) and 9 or 0
    local rw = list_w - sb_w

    UI.push_clip(list_x, list_y, rw, body_h)
    local ry = list_y - ImageWS.comp_overflow_scroll
    local close_after = false

    for _, comp in ipairs(open_comps) do
        if ry + row_h >= list_y and ry <= list_y + body_h then
            local act = (active_id == comp.comp_id)
            local close_w = 22
            local hov = UI.in_rect(list_x, ry, rw - close_w, row_h) and UI.active_id == nil
            UI.set_color(act and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", list_x, ry, rw, row_h)
            if act then
                UI.solid_rect_outline(list_x, ry, rw, row_h, UI.theme.accent or UI.theme.border_solid)
            else
                UI.dotted_rect(list_x, ry, rw, row_h)
            end
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(act and (UI.theme.accent or UI.theme.text) or UI.theme.text)
            local full_name = comp.name or comp.comp_id
            local meta = string.format(" (%dL)", comp.layers and #comp.layers or 0)
            love.graphics.print(UI.truncate(UI.fonts.xs, full_name .. meta, math.max(24, rw - close_w - 10)), list_x + 6, ry + 7)
            if hov and UI.pressed then
                dispatch("comp.select", comp.comp_id)
                close_after = true
            end
            if UI.button("cov_x_" .. tostring(comp.comp_id), "×", list_x + rw - close_w, ry + 3, 20, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = (#open_comps <= 1) and "Close project (prompts to save unsaved changes)" or "Close tab (keeps composition in Bin & Video)" }) then
                if #open_comps <= 1 then
                    close_after = true
                    dispatch("project.close")
                else
                    ImageWS.closed_comp_ids[comp.comp_id] = true
                    if act then
                        for _, other in ipairs(open_comps) do
                            if other.comp_id ~= comp.comp_id then
                                dispatch("comp.select", other.comp_id)
                                break
                            end
                        end
                    end
                end
            end
        end
        ry = ry + row_h + 3
    end

    if #closed_comps > 0 then
        if ry + 20 >= list_y and ry <= list_y + body_h then
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, string.format("CLOSED TABS (%d — click to reopen)", #closed_comps), math.max(20, rw - 4)), list_x + 2, ry + 4)
        end
        ry = ry + 22
        for _, comp in ipairs(closed_comps) do
            if ry + row_h >= list_y and ry <= list_y + body_h then
                local hov = UI.in_rect(list_x, ry, rw, row_h) and UI.active_id == nil
                UI.set_color(hov and UI.theme.surface_hi or UI.theme.bg)
                love.graphics.rectangle("fill", list_x, ry, rw, row_h)
                UI.dotted_rect(list_x, ry, rw, row_h)
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(UI.truncate(UI.fonts.xs, "+ " .. (comp.name or comp.comp_id), math.max(24, rw - 10)), list_x + 6, ry + 7)
                if hov and UI.pressed then
                    ImageWS.closed_comp_ids[comp.comp_id] = nil
                    dispatch("comp.select", comp.comp_id)
                    close_after = true
                end
            end
            ry = ry + row_h + 3
        end
    end

    UI.pop_clip()
    local ns, _ = UI.draw_scrollbar("img_comp_ov_sb", list_x, list_y, list_w, body_h, ImageWS.comp_overflow_scroll, content_h)
    ImageWS.comp_overflow_scroll = ns

    if close_after then
        ImageWS.comp_overflow_open = false
    end
end

function ImageWS.draw(x, y, w, h, state, dispatch)
    sync_compare_state()

    -- Strictly clamp dock widths for ANY logical viewport (125%, 150%, 200% scale — V1-011 / S04-014)!
    local min_cw = math.min(200, math.floor(w * 0.36))
    local lw = math.max(136, math.min(math.floor(w * 0.26), ImageWS.left_w))
    local rw = math.max(176, math.min(math.floor(w * 0.33), ImageWS.right_w))
    if lw + rw + min_cw > w then
        local avail_side = math.max(0, w - min_cw)
        lw = math.floor(avail_side * 0.44)
        rw = avail_side - lw
    end
    local cx = x + lw
    local cw = math.max(0, w - lw - rw)
    local rx = cx + cw

    -- 1. Left Resizable Dock: Layers | Assets | Effects
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, lw, h)
    UI.dotted_vline(cx - 1, y, h)

    local tab_w = math.max(36, math.floor((lw - 16) / 3))
    local short_lt = (tab_w < 62)
    for i, t in ipairs({
        { "layers",  short_lt and "Lyr" or "Layers" },
        { "assets",  short_lt and "Bin" or "Assets" },
        { "effects", short_lt and "FX"  or "Effects" },
    }) do
        if UI.button("img_ltab_" .. t[1], t[2], x + 6 + (i - 1) * (tab_w + 2), y + 6, tab_w, 24, { active = ImageWS.left_tab == t[1], font = UI.fonts.xs, align = "center" }) then
            ImageWS.left_tab = t[1]
        end
    end
    UI.dotted_hline(x, y + 34, lw)
    if ImageWS.left_tab == "layers" then
        draw_layers_panel(x, y + 36, lw - 1, h - 36, state, dispatch)
    elseif ImageWS.left_tab == "assets" then
        draw_assets_panel(x, y + 36, lw - 1, h - 36, state, dispatch)
    else
        Library.draw(x, y + 36, lw - 1, h - 36, state, dispatch)
    end

    -- 2. Center Viewport (Composition strip + Canvas + Bottom Viewport Toolbar)
    local top_strip_h = 30
    local bot_strip_h = 32
    local vx, vy, vw, vh = cx, y + top_strip_h, cw, math.max(40, h - top_strip_h - bot_strip_h)

    -- Top tool + scrollable composition tab strip (UX-11)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", cx, y, cw, top_strip_h)
    UI.dotted_hline(cx, y + top_strip_h - 1, cw)
    local tx = cx + 6
    local open_comps, closed_comps, active_comp_id = collect_open_comps(state)
    local ultra_tools = (cw < 340 and #open_comps > 0)
    local compact_tools = (cw < 580)
    local tool_defs = {
        { id = "select",     lbl = ultra_tools and "V" or (compact_tools and "Sel" or "Select"), tip = "Select & Move Layer [V]" },
        { id = "hand",       lbl = ultra_tools and "H" or (compact_tools and "Hnd" or "Hand"),   tip = "Pan Canvas (or hold Space / Middle-Mouse)" },
        { id = "zoom",       lbl = ultra_tools and "Z" or (compact_tools and "Zm"  or "Zoom"),   tip = "Click to Zoom In at Cursor (Alt/Shift+Click to Zoom Out)" },
        { id = "brush",      lbl = ultra_tools and "B" or (compact_tools and "Br"  or "Brush"),  tip = "Paint Non-Destructive Layer Mask" },
        { id = "eyedropper", lbl = ultra_tools and "I" or (compact_tools and "Eye" or "Pick"),   tip = "Sample Canvas Pixel Color" },
        { id = "text",       lbl = ultra_tools and "T" or (compact_tools and "Txt" or "Text"),   tip = "Edit or Place Text Layer" },
        { id = "crop",       lbl = ultra_tools and "C" or (compact_tools and "Crp" or "Crop"),   tip = "Drag Rectangular Crop Mask on Layer" },
    }
    -- Reserve room for at least the active composition tab + overflow button
    local tool_limit = cx + cw - ((#open_comps > 0) and math.min(140, math.floor(cw * 0.34)) or 6)
    local tool_gap = ultra_tools and 2 or 3
    for _, tool in ipairs(tool_defs) do
        local bw = UI.fonts.xs:getWidth(tool.lbl) + (ultra_tools and 7 or (compact_tools and 9 or 13))
        if tx + bw > tool_limit then break end
        if UI.button("itool_" .. tool.id, tool.lbl, tx, y + 4, bw, 22, { active = ImageWS.tool == tool.id, font = UI.fonts.xs, align = "center", tooltip = tool.tip }) then
            ImageWS.tool = tool.id
        end
        tx = tx + bw + tool_gap
    end

    -- UX-11: Dynamically-sized, individually closable composition/project tabs (closing last tab returns to Home!)
    if #open_comps > 0 then
        UI.dotted_vline(tx, y + 4, top_strip_h - 8)
        tx = tx + 5
        local close_btn_w = 18

        local avail_tabs_w = math.max(60, (cx + cw - 6) - tx)
        local dyn_max_w = clamp(math.floor((avail_tabs_w - (#open_comps * 4)) / math.max(1, #open_comps)), 76, 224)
        local dyn_min_w = math.min(dyn_max_w, (#open_comps <= 2) and 136 or 76)

        local tab_widths = {}
        local total_tabs_w = 0
        local active_idx = 1
        for i, comp in ipairs(open_comps) do
            if comp.comp_id == active_comp_id then active_idx = i end
            local natural_w = UI.fonts.xs:getWidth(comp.name or comp.comp_id) + 18 + close_btn_w
            local tw = clamp(natural_w, dyn_min_w, dyn_max_w)
            tab_widths[i] = tw
            total_tabs_w = total_tabs_w + tw + 4
        end

        local has_overflow = (total_tabs_w > avail_tabs_w) or (#closed_comps > 0)
        local ov_lbl = "▾ " .. tostring(#open_comps)
        local ov_w = has_overflow and math.max(36, UI.fonts.xs:getWidth(ov_lbl) + 12) or 0
        local tabs_end_x = (cx + cw - 6) - (has_overflow and (ov_w + 4) or 0)
        local tabs_budget = math.max(0, tabs_end_x - tx)

        -- Build ordered visible slice guaranteed to include `active_idx`!
        local vis_indices = {}
        if #open_comps > 0 and tabs_budget >= 52 then
            local used = 0
            local act_w = math.min(tabs_budget, tab_widths[active_idx])
            used = act_w + 4
            local lo, hi = active_idx, active_idx
            while true do
                local added = false
                if hi + 1 <= #open_comps and (used + tab_widths[hi + 1] + 4) <= tabs_budget then
                    hi = hi + 1
                    used = used + tab_widths[hi] + 4
                    added = true
                end
                if lo - 1 >= 1 and (used + tab_widths[lo - 1] + 4) <= tabs_budget then
                    lo = lo - 1
                    used = used + tab_widths[lo] + 4
                    added = true
                end
                if not added then break end
            end
            for i = lo, hi do vis_indices[#vis_indices + 1] = i end
        end

        local tab_x = tx
        for _, idx in ipairs(vis_indices) do
            local comp = open_comps[idx]
            local act = (active_comp_id == comp.comp_id)
            local tw = math.min(tab_widths[idx], math.max(46, tabs_end_x - tab_x))
            local main_w = math.max(26, tw - close_btn_w)
            local cname = comp.name or comp.comp_id
            if UI.button("ctab_" .. tostring(comp.comp_id), cname, tab_x, y + 4, main_w, 22, {
                active = act,
                ghost = not act,
                font = UI.fonts.xs,
                align = "center",
                allow_truncate = true,
                tooltip = cname,
            }) then
                dispatch("comp.select", comp.comp_id)
            end
            if UI.button("ctab_x_" .. tostring(comp.comp_id), "×", tab_x + main_w, y + 4, close_btn_w, 22, {
                active = act,
                ghost = true,
                font = UI.fonts.xs,
                align = "center",
                tooltip = (#open_comps <= 1) and "Close project (prompts to save unsaved changes)" or "Close tab (keeps composition in Project Bin)",
            }) then
                if #open_comps <= 1 then
                    dispatch("project.close")
                else
                    ImageWS.closed_comp_ids[comp.comp_id] = true
                    if act then
                        local nxt = open_comps[idx + 1] or open_comps[idx - 1]
                        if nxt then dispatch("comp.select", nxt.comp_id) end
                    end
                end
            end
            tab_x = tab_x + tw + 4
        end

        if has_overflow and ov_w > 0 then
            local ov_x = cx + cw - ov_w - 6
            ImageWS._comp_overflow_anchor = { x = ov_x, y = y + 4, w = ov_w, h = 22 }
            if UI.button("ctab_overflow", ov_lbl, ov_x, y + 4, ov_w, 22, {
                active = ImageWS.comp_overflow_open,
                ghost = not ImageWS.comp_overflow_open,
                font = UI.fonts.xs,
                align = "center",
                tooltip = "Show all open compositions (" .. tostring(#open_comps) .. " open)",
            }) then
                ImageWS.comp_overflow_open = not ImageWS.comp_overflow_open
                ImageWS.comp_overflow_scroll = 0
            end
        else
            ImageWS.comp_overflow_open = false
            ImageWS._comp_overflow_anchor = nil
        end
    else
        ImageWS.comp_overflow_open = false
        ImageWS._comp_overflow_anchor = nil
    end

    -- Canvas Viewport Background
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", vx, vy, vw, vh)

    local st = state.status or {}
    local target = ImageWS.resolve_target(state)
    local any_glitch_fx, time_glitch_fxs, primary_time_fx = collect_comp_glitch_effects(state, target)
    local stroke_brush_on = is_stroke_brush_active(state, any_glitch_fx)
    local show_brush_hud = stroke_brush_on or (ImageWS.tool == "brush")

    ImageWS._vp_rect = { x = vx, y = vy, w = vw, h = vh }

    -- UX-45: Register active viewport wheel zoom (z = 1, lower than docks z = 10 & popovers z = 200!)
    UI.register_scroll_region("img_viewport", vx, vy, vw, vh, 1, function(dy)
        if not st.has_user_media then return false end
        local fac = dy > 0 and 1.15 or (1 / 1.15)
        zoom_at_point((ImageWS.zoom or 1.0) * fac, UI.mx, UI.my)
        return true
    end)

    if not st.has_user_media then
        -- Clean Empty Canvas State (HOME-01: zero hidden demo sphere! Responsive at 200% scale)
        local card_w = math.min(340, math.max(180, vw - 16))
        local empty_sub = "Drop an image onto the window or pick an action:"
        local _, sub_lines = UI.fonts.xs:getWrap(empty_sub, math.max(40, card_w - 20))
        local sub_h = math.max(1, #sub_lines) * UI.fonts.xs:getHeight()
        local btn_y_off = math.max(76, 38 + sub_h + 12)
        local card_h = btn_y_off + 28 + 16
        local bx, by = math.floor(vx + (vw - card_w) * 0.5), math.floor(vy + (vh - card_h) * 0.5)
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", bx, by, card_w, card_h)
        UI.dotted_rect(bx, by, card_w, card_h)
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.text)
        love.graphics.printf("No Image Loaded", bx, by + 16, card_w, "center")
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.printf(empty_sub, bx + 10, by + 38, card_w - 20, "center")
        local b3w = math.max(50, math.floor((card_w - 28) / 3))
        if UI.button("emp_open", "Open", bx + 8, by + btn_y_off, b3w, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("media.open_image")
        end
        if UI.button("emp_new", "New", bx + 14 + b3w, by + btn_y_off, b3w, 28, { font = UI.fonts.xs, align = "center" }) then
            dispatch("project.create_template", { template = "blank" })
        end
        if UI.button("emp_smp", "Sample", bx + 20 + b3w * 2, by + btn_y_off, card_w - 28 - b3w * 2, 28, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("help.load_sample")
        end
    else
        local out_img = state.bridge and state.bridge.out_img
        local orig_img = (ImageWS.compare_mode and state.bridge and state.bridge.ensure_orig_texture)
            and state.bridge:ensure_orig_texture() or nil
        if out_img then
            local doc_ref = state.nle and state.nle.image_doc
            local out_w, out_h = out_img:getWidth(), out_img:getHeight()
            -- Keep logical canvas geometry stable during fast interactive proxy drags on high-res images
            local iw = (doc_ref and doc_ref.canvas_width and doc_ref.canvas_width > 0 and doc_ref.canvas_width)
                or (state.status and state.status.src_w and state.status.src_w > 0 and state.status.src_w)
                or out_w
            local ih = (doc_ref and doc_ref.canvas_height and doc_ref.canvas_height > 0 and doc_ref.canvas_height)
                or (state.status and state.status.src_h and state.status.src_h > 0 and state.status.src_h)
                or out_h
            ImageWS._img_w, ImageWS._img_h = iw, ih
            if ImageWS.fit_mode then
                ImageWS.zoom = math.max(0.05, math.min((vw - 24) / math.max(1, iw), (vh - 24) / math.max(1, ih)))
            end
            local dw = iw * ImageWS.zoom
            local dh = ih * ImageWS.zoom
            local out_sx = dw / math.max(1, out_w)
            local out_sy = dh / math.max(1, out_h)
            local orig_sx = orig_img and (dw / math.max(1, orig_img:getWidth())) or out_sx
            local orig_sy = orig_img and (dh / math.max(1, orig_img:getHeight())) or out_sy
            local dx = math.floor(vx + (vw - dw) * 0.5 + ImageWS.pan_x)
            local dy = math.floor(vy + (vh - dh) * 0.5 + ImageWS.pan_y)

            UI.push_clip(vx, vy, vw, vh)

            -- UX-15: Real alternating subtle dark checkerboard behind transparent artwork!
            local cb_img, cb_quad = get_checkerboard()
            cb_quad:setViewport(0, 0, math.max(1, dw), math.max(1, dh))
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(cb_img, cb_quad, dx, dy)

            if ImageWS.compare_variant == "split" and orig_img then
                local sx = math.floor(dx + dw * ImageWS.compare_split)
                UI.push_clip(vx, vy, math.max(0, sx - vx), vh)
                love.graphics.draw(orig_img, dx, dy, 0, orig_sx, orig_sy)
                UI.pop_clip()
                UI.push_clip(sx, vy, math.max(0, (vx + vw) - sx), vh)
                love.graphics.draw(out_img, dx, dy, 0, out_sx, out_sy)
                UI.pop_clip()
                UI.set_color(UI.theme.accent or UI.theme.border_solid)
                love.graphics.rectangle("fill", sx - 1, dy, 2, dh)
                UI.pill("ORIG", dx + 8, dy + 8, UI.theme.bg, UI.theme.text)
                UI.pill("PROC", sx + 8, dy + 8, UI.theme.bg, UI.theme.accent or UI.theme.text)
            elseif ImageWS.compare_variant == "bypass" and orig_img then
                love.graphics.draw(orig_img, dx, dy, 0, orig_sx, orig_sy)
                UI.pill("BYPASS FX (ORIGINAL)", dx + 8, dy + 8, UI.theme.warn_bg, UI.theme.warn)
            else
                love.graphics.draw(out_img, dx, dy, 0, out_sx, out_sy)
            end
            UI.dotted_rect(dx, dy, dw, dh)

            -- UX-13 & UX-14: Draw Selection Bounding Box + Corner/Anchor Markers & Mask Overlay!
            local doc = state.nle and state.nle.image_doc
            if target and target.layer and target.layer.visible ~= false then
                local b = compute_layer_bounds(target.layer, dx, dy, dw, dh, iw, ih)
                local sel_col = target.layer.locked and UI.theme.warn or (UI.theme.accent or UI.theme.border_solid)
                draw_dashed_rect(b.x, b.y, b.w, b.h, sel_col, 6, 4)

                -- Corner handle squares (6x6)
                local hs = 6
                local corners = {
                    { b.x, b.y },
                    { b.x + b.w, b.y },
                    { b.x + b.w, b.y + b.h },
                    { b.x, b.y + b.h },
                }
                for _, pt in ipairs(corners) do
                    local hx, hy = math.floor(pt[1] - hs * 0.5), math.floor(pt[2] - hs * 0.5)
                    UI.set_color(UI.theme.bg)
                    love.graphics.rectangle("fill", hx, hy, hs, hs)
                    UI.solid_rect_outline(hx, hy, hs, hs, sel_col)
                end

                -- Anchor point crosshair + diamond marker
                local axp, ayp = math.floor(b.anchor_x), math.floor(b.anchor_y)
                UI.set_color(sel_col)
                love.graphics.line(axp - 7, ayp, axp + 7, ayp)
                love.graphics.line(axp, ayp - 7, axp, ayp + 7)
                UI.diamond(axp, ayp, 4, false, sel_col)

                -- UX-14: Visible dashed Rectangle / Ellipse overlay when layer has a rect/ellipse mask!
                local mask = target.layer.mask
                if mask and (mask.shape == "rect" or mask.shape == "ellipse") then
                    local mcx = dx + dw * (tonumber(mask.x) or 0.5)
                    local mcy = dy + dh * (tonumber(mask.y) or 0.5)
                    local mw = math.max(8, dw * (tonumber(mask.width) or 0.6))
                    local mh = math.max(8, dh * (tonumber(mask.height) or 0.6))
                    local mcol = UI.theme.kf_active or UI.theme.warn
                    if mask.shape == "rect" then
                        draw_dashed_rect(mcx - mw * 0.5, mcy - mh * 0.5, mw, mh, mcol, 5, 4)
                    else
                        draw_dashed_ellipse(mcx, mcy, mw * 0.5, mh * 0.5, mcol)
                    end
                    local mtag = (mask.shape == "rect" and "MASK: RECT" or "MASK: ELLIPSE") .. (mask.invert and " [INV]" or "")
                    UI.pill(mtag, clamp(mcx - mw * 0.5 + 4, vx + 4, vx + vw - 110), clamp(mcy - mh * 0.5 + 4, vy + 4, vy + vh - 22), UI.theme.bg, mcol, UI.fonts.xs)
                end
            end

            -- Middle-mouse pan works in ANY tool
            local in_vp = UI.in_rect(vx, vy, vw, vh) and not ImageWS.comp_overflow_open
            local in_brush_hud = false

            -- Unified Corruption Map Brush HUD + Vector/Time Legend Badge (non-intrusive viewport overlay)
            if show_brush_hud and vw >= 200 and vh >= 90 then
                local bcfg = get_brush_cfg(state)
                local hud_x = vx + 8
                local hud_y = vy + ((ImageWS.compare_variant ~= "off") and 34 or 8)
                local hud_w = math.min(vw - 16, stroke_brush_on and 356 or 262)
                local hud_h = stroke_brush_on and 50 or 26
                in_brush_hud = UI.in_rect(hud_x, hud_y, hud_w, hud_h)

                UI.set_color(UI.theme.bg, 0.88)
                love.graphics.rectangle("fill", hud_x, hud_y, hud_w, hud_h)
                local hud_border = stroke_brush_on and (UI.theme.accent or UI.theme.border_solid) or UI.theme.kf_active
                UI.solid_rect_outline(hud_x, hud_y, hud_w, hud_h, hud_border)

                love.graphics.setFont(UI.fonts.xs)
                if stroke_brush_on then
                    local strokes_n = (state.labs and state.labs.brush_strokes) or 0
                    local legend
                    if bcfg.mode == "direction" then
                        legend = string.format("VECTOR FLOW · R:%dpx · Drag direction = warp/smear (%d)", math.floor(bcfg.radius or 32), strokes_n)
                    elseif bcfg.mode == "density" then
                        legend = string.format("TIME / DENSITY · R:%dpx · Intensity/time map (%d)", math.floor(bcfg.radius or 32), strokes_n)
                    elseif bcfg.mode == "erase" then
                        legend = string.format("ERASE MAP · R:%dpx · Clear painted strokes (%d)", math.floor(bcfg.radius or 32), strokes_n)
                    else
                        legend = string.format("CORRUPTION MAP · R:%dpx · Paint glitch mask (%d)", math.floor(bcfg.radius or 32), strokes_n)
                    end
                    UI.set_color(bcfg.mode == "direction" and UI.theme.warn or (bcfg.mode == "erase" and UI.theme.danger or (UI.theme.accent or UI.theme.text)))
                    love.graphics.print(UI.truncate(UI.fonts.xs, legend, hud_w - 12), hud_x + 6, hud_y + 4)

                    local px_b = hud_x + 6
                    local py_b = hud_y + 22
                    local mode_chips = {
                        { id = "effect",    lbl = "Map",   tip = "Paint non-destructive Corruption / Effect Map" },
                        { id = "direction", lbl = "Vec",   tip = "Paint Vector Flow direction strokes" },
                        { id = "density",   lbl = "Time",  tip = "Paint Time / Density intensity map" },
                        { id = "erase",     lbl = "Erase", tip = "Erase painted brush mask strokes" },
                    }
                    for _, mc in ipairs(mode_chips) do
                        local mw_b = UI.fonts.xs:getWidth(mc.lbl) + 12
                        if px_b + mw_b <= hud_x + hud_w - 6 then
                            if UI.button("vp_bmode_" .. mc.id, mc.lbl, px_b, py_b, mw_b, 20, {
                                active = (bcfg.mode == mc.id),
                                ghost = (bcfg.mode ~= mc.id),
                                font = UI.fonts.xs,
                                align = "center",
                                tooltip = mc.tip,
                            }) then
                                ImageWS.brush_parametric_mode = false
                                apply_brush_cfg_change(state, dispatch, { mode = mc.id })
                            end
                            px_b = px_b + mw_b + 3
                        end
                    end
                    -- Explicit switch to Parametric Ellipse Mask mode
                    local ell_w = UI.fonts.xs:getWidth("Ellipse") + 10
                    if px_b + ell_w <= hud_x + hud_w - 6 then
                        if UI.button("vp_bmode_ell", "Ellipse", px_b, py_b, ell_w, 20, {
                            ghost = true, font = UI.fonts.xs, align = "center",
                            tooltip = "Switch to Parametric Ellipse Layer Mask drag mode",
                        }) then
                            ImageWS.brush_parametric_mode = true
                            if state.labs and state.labs.brush then state.labs.brush.enabled = false end
                        end
                        px_b = px_b + ell_w + 4
                    end
                    if strokes_n > 0 then
                        if px_b + 38 <= hud_x + hud_w - 6 then
                            if UI.button("vp_br_u", "Undo", px_b, py_b, 38, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Undo last painted corruption stroke" }) then
                                dispatch("labs.brush_undo", {})
                            end
                            px_b = px_b + 41
                        end
                        if px_b + 36 <= hud_x + hud_w - 6 then
                            if UI.button("vp_br_c", "Clr", px_b, py_b, 36, 20, { danger = true, font = UI.fonts.xs, align = "center", tooltip = "Clear painted corruption strokes" }) then
                                dispatch("labs.brush_clear", { mode = bcfg.mode })
                            end
                        end
                    end
                else
                    UI.set_color(UI.theme.kf_active)
                    local ell_txt = "PARAMETRIC ELLIPSE MASK"
                    local sw_w = 104
                    love.graphics.print(UI.truncate(UI.fonts.xs, ell_txt, math.max(24, hud_w - sw_w - 14)), hud_x + 6, hud_y + 6)
                    if UI.button("vp_bmode_stroke", "Corruption Map", hud_x + hud_w - sw_w - 4, hud_y + 3, sw_w, 20, {
                        ghost = true, font = UI.fonts.xs, align = "center",
                        tooltip = "Switch to non-destructive Corruption Map stroke painting",
                    }) then
                        ImageWS.brush_parametric_mode = false
                        apply_brush_cfg_change(state, dispatch, { mode = bcfg.mode })
                    end
                end
            end

            local mmb_down = love.mouse.isDown(3)
            if mmb_down and not ImageWS._mmb_panning and in_vp then
                ImageWS._mmb_panning = true
                ImageWS._drag_mode = "pan"
                ImageWS._drag_mx, ImageWS._drag_my = UI.mx, UI.my
                ImageWS._drag_orig_x, ImageWS._drag_orig_y = ImageWS.pan_x, ImageWS.pan_y
            elseif (not mmb_down) and ImageWS._mmb_panning then
                ImageWS._mmb_panning = false
                if ImageWS._drag_mode == "pan" then ImageWS._drag_mode = nil end
            end

            -- Helper to clone mask for clean single-undo commit
            local function copy_mask(m)
                if type(m) ~= "table" then return nil end
                local o = {}
                for k, v in pairs(m) do o[k] = v end
                return o
            end

            -- Native OS cursors on stage (arrow/sizeall/ibeam/sizewe/crosshair/no)
            if in_vp and not in_brush_hud and UI.active_id == nil then
                local split_x_cur = dx + dw * ImageWS.compare_split
                if ImageWS._drag_mode == "split" or (ImageWS.compare_variant == "split" and math.abs(UI.mx - split_x_cur) < 12) then
                    UI.set_cursor("sizewe", 5)
                elseif ImageWS._drag_mode == "pan" or ImageWS._drag_mode == "transform" then
                    UI.set_cursor("sizeall", 6)
                elseif ImageWS.tool == "hand" or love.keyboard.isDown("space") then
                    UI.set_cursor("hand", 4)
                elseif ImageWS.tool == "text" then
                    UI.set_cursor("ibeam", 4)
                elseif stroke_brush_on or ImageWS.tool == "crop" or ImageWS.tool == "brush" or ImageWS.tool == "eyedropper" then
                    UI.set_cursor("crosshair", 4)
                elseif ImageWS.tool == "select" and doc then
                    local hu, hl = hit_test_layers(doc, UI.mx, UI.my, dx, dy, dw, dh, iw, ih)
                    if hu then
                        UI.set_cursor("sizeall", 3)
                    elseif hl then
                        UI.set_cursor("no", 3)
                    end
                end
            end

            -- Viewport pointer interactions: compare divider, pan, safe Select hit-test/drag, cursor-anchored Zoom, Brush, Eyedropper, Text, Crop!
            if in_vp and not in_brush_hud and UI.pressed and UI.active_id == nil and not mmb_down then
                local split_x = dx + dw * ImageWS.compare_split
                if ImageWS.compare_variant == "split" and math.abs(UI.mx - split_x) < 12 then
                    ImageWS._drag_mode = "split"
                elseif ImageWS.tool == "hand" or love.keyboard.isDown("space") then
                    ImageWS._drag_mode = "pan"
                    ImageWS._drag_mx, ImageWS._drag_my = UI.mx, UI.my
                    ImageWS._drag_orig_x, ImageWS._drag_orig_y = ImageWS.pan_x, ImageWS.pan_y
                elseif ImageWS.tool == "zoom" then
                    local out_mod = love.keyboard.isDown("lalt") or love.keyboard.isDown("ralt")
                        or love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")
                    local fac = out_mod and (1 / 1.25) or 1.25
                    zoom_at_point((ImageWS.zoom or 1.0) * fac, UI.mx, UI.my)
                elseif ImageWS.tool == "eyedropper" then
                    if state.bridge and state.bridge.out_data and dw > 0 and dh > 0 then
                        local px = math.max(0, math.min(iw - 1, math.floor((UI.mx - dx) / ImageWS.zoom)))
                        local py = math.max(0, math.min(ih - 1, math.floor((UI.my - dy) / ImageWS.zoom)))
                        local r, g, b, a = state.bridge.out_data:getPixel(px, py)
                        local r8, g8, b8 = math.floor(r * 255 + 0.5), math.floor(g * 255 + 0.5), math.floor(b * 255 + 0.5)
                        ImageWS.picked_color = { r8, g8, b8, math.floor(a * 255 + 0.5) }
                        dispatch("ui.notify", string.format("Sampled #%02X%02X%02X (%d, %d, %d) @ %d,%d", r8, g8, b8, r8, g8, b8, px, py))
                    end
                elseif ImageWS.tool == "text" then
                    if target and target.layer and target.layer.content and target.layer.content.type == "text" then
                        if target.layer.locked then
                            dispatch("ui.notify_err", "Text layer '" .. tostring(target.layer.name or "Text") .. "' is locked")
                        else
                            Inspector.tab = "props"
                            UI.focused_input_id = "layer_text_edit"
                        end
                    else
                        dispatch("layer.add_kind", "text")
                        Inspector.tab = "props"
                        UI.focused_input_id = "layer_text_edit"
                    end
                elseif stroke_brush_on and dw > 0 and dh > 0 then
                    ImageWS._drag_mode = "labs_brush"
                    local nx = clamp((UI.mx - dx) / math.max(1, dw), 0, 1)
                    local ny = clamp((UI.my - dy) / math.max(1, dh), 0, 1)
                    ImageWS._labs_stroke_pts = { { x = nx, y = ny, pressure = 1.0 } }
                    ImageWS._drag_moved = true
                elseif ImageWS.tool == "brush" and target and target.layer then
                    if target.layer.locked then
                        dispatch("ui.notify_err", "Selected layer is locked — unlock it to paint mask")
                    else
                        ImageWS._drag_orig_mask = copy_mask(target.layer.mask) or { shape = "none", x = 0.5, y = 0.5, width = 0.6, height = 0.6, feather = 0.05, invert = false }
                        target.layer.mask = copy_mask(ImageWS._drag_orig_mask)
                        target.layer.mask.shape = "ellipse"
                        target.layer.mask.x = clamp((UI.mx - dx) / math.max(1, dw), 0, 1)
                        target.layer.mask.y = clamp((UI.my - dy) / math.max(1, dh), 0, 1)
                        target.layer.mask.width = target.layer.mask.width or 0.35
                        target.layer.mask.height = target.layer.mask.height or 0.35
                        ImageWS._drag_mode = "brush"
                        ImageWS._drag_layer_id = target.layer.id
                        ImageWS._drag_moved = true
                        dispatch("nle.preview_live")
                    end
                elseif ImageWS.tool == "crop" and target and target.layer then
                    if target.layer.locked then
                        dispatch("ui.notify_err", "Selected layer is locked — unlock it to crop")
                    else
                        ImageWS._drag_orig_mask = copy_mask(target.layer.mask) or { shape = "none", x = 0.5, y = 0.5, width = 0.6, height = 0.6, feather = 0.05, invert = false }
                        ImageWS._drag_mode = "crop"
                        ImageWS._drag_layer_id = target.layer.id
                        ImageWS._drag_mx, ImageWS._drag_my = UI.mx, UI.my
                        ImageWS._drag_moved = false
                        ImageWS._crop_rect = { x1 = UI.mx, y1 = UI.my, x2 = UI.mx, y2 = UI.my }
                    end
                elseif ImageWS.tool == "select" and doc then
                    -- UX-13: Safe Select hit-testing!
                    -- Hit topmost visible unlocked layer; never drag previously selected layer or move on empty-space click!
                    local hit_unlocked, hit_locked = hit_test_layers(doc, UI.mx, UI.my, dx, dy, dw, dh, iw, ih)
                    if hit_unlocked then
                        if hit_unlocked.id ~= ImageWS.selected_layer_id then
                            -- Select the newly clicked unlocked layer (do NOT drag the previous layer!)
                            ImageWS.selected_layer_id = hit_unlocked.id
                            state.selected_fx_id = nil
                        end
                        hit_unlocked.transform = hit_unlocked.transform or { pos_x = 0, pos_y = 0, scale_x = 1, scale_y = 1, rotation_deg = 0 }
                        ImageWS._drag_mode = "transform"
                        ImageWS._drag_layer_id = hit_unlocked.id
                        ImageWS._drag_mx, ImageWS._drag_my = UI.mx, UI.my
                        ImageWS._drag_orig_x = hit_unlocked.transform.pos_x or 0
                        ImageWS._drag_orig_y = hit_unlocked.transform.pos_y or 0
                        ImageWS._drag_moved = false
                        ImageWS._drag_started = false -- requires >= 3px drag threshold!
                    elseif hit_locked then
                        dispatch("ui.notify_err", "Layer '" .. tostring(hit_locked.name or "Layer") .. "' is locked")
                    else
                        -- Empty space outside all layer bounds: deselect cleanly, do NOT move any layer!
                        ImageWS.selected_layer_id = "none"
                        state.selected_fx_id = nil
                    end
                end
            end

            -- Resolve exact dragged layer recursively (supports Group children) and never drag locked layers!
            local drag_layer = nil
            if doc and ImageWS._drag_layer_id then
                drag_layer = find_layer_rec(doc.layers, ImageWS._drag_layer_id)
            end
            drag_layer = drag_layer or (target and target.layer)
            if drag_layer and drag_layer.locked then drag_layer = nil end

            if ImageWS._drag_mode and (UI.down or ImageWS._mmb_panning) then
                if ImageWS._drag_mode == "split" then
                    ImageWS.compare_split = clamp((UI.mx - dx) / math.max(1, dw), 0.05, 0.95)
                elseif ImageWS._drag_mode == "pan" then
                    ImageWS.fit_mode = false
                    ImageWS.pan_x = ImageWS._drag_orig_x + (UI.mx - ImageWS._drag_mx)
                    ImageWS.pan_y = ImageWS._drag_orig_y + (UI.my - ImageWS._drag_my)
                elseif ImageWS._drag_mode == "transform" and drag_layer and drag_layer.transform then
                    -- UX-13: Require 3px drag threshold before starting move!
                    local dpx = UI.mx - ImageWS._drag_mx
                    local dpy = UI.my - ImageWS._drag_my
                    if not ImageWS._drag_started and (math.abs(dpx) >= 3 or math.abs(dpy) >= 3) then
                        ImageWS._drag_started = true
                    end
                    if ImageWS._drag_started then
                        local nx = ImageWS._drag_orig_x + dpx / math.max(1, dw)
                        local ny = ImageWS._drag_orig_y + dpy / math.max(1, dh)
                        if math.abs(nx - (drag_layer.transform.pos_x or 0)) > 1e-5 or math.abs(ny - (drag_layer.transform.pos_y or 0)) > 1e-5 then
                            drag_layer.transform.pos_x = nx
                            drag_layer.transform.pos_y = ny
                            ImageWS._drag_moved = true
                            dispatch("nle.preview_live")
                        end
                        UI.pill(string.format("Move: %.3f, %.3f", drag_layer.transform.pos_x or 0, drag_layer.transform.pos_y or 0), vx + 8, vy + 8, UI.theme.surface_active, UI.theme.accent or UI.theme.text)
                    end
                elseif ImageWS._drag_mode == "brush" and drag_layer and drag_layer.mask then
                    local mx_n = clamp((UI.mx - dx) / math.max(1, dw), 0, 1)
                    local my_n = clamp((UI.my - dy) / math.max(1, dh), 0, 1)
                    if math.abs(mx_n - (drag_layer.mask.x or 0.5)) > 1e-4 or math.abs(my_n - (drag_layer.mask.y or 0.5)) > 1e-4 then
                        drag_layer.mask.x = mx_n
                        drag_layer.mask.y = my_n
                        ImageWS._drag_moved = true
                        dispatch("nle.preview_live")
                    end
                elseif ImageWS._drag_mode == "labs_brush" and ImageWS._labs_stroke_pts then
                    local nx = clamp((UI.mx - dx) / math.max(1, dw), 0, 1)
                    local ny = clamp((UI.my - dy) / math.max(1, dh), 0, 1)
                    local last = ImageWS._labs_stroke_pts[#ImageWS._labs_stroke_pts]
                    if not last or math.abs(nx - last.x) * dw + math.abs(ny - last.y) * dh >= 2.0 then
                        ImageWS._labs_stroke_pts[#ImageWS._labs_stroke_pts + 1] = { x = nx, y = ny, pressure = 1.0 }
                    end
                    local bcfg = get_brush_cfg(state)
                    local bcol = (bcfg.mode == "direction" and UI.theme.warn)
                        or (bcfg.mode == "erase" and UI.theme.danger)
                        or (bcfg.mode == "density" and { 0.85, 0.48, 1.0, 0.95 })
                        or (UI.theme.accent or { 0.25, 0.90, 0.95, 0.95 })
                    if #ImageWS._labs_stroke_pts >= 2 then
                        local poly = {}
                        for _, pt in ipairs(ImageWS._labs_stroke_pts) do
                            poly[#poly + 1] = dx + pt.x * dw
                            poly[#poly + 1] = dy + pt.y * dh
                        end
                        love.graphics.setColor(0, 0, 0, 0.55)
                        love.graphics.setLineWidth(3.0)
                        love.graphics.line(poly)
                        UI.set_color(bcol, 0.90)
                        love.graphics.setLineWidth(1.5)
                        love.graphics.line(poly)
                        love.graphics.setLineWidth(1)
                        -- Vector flow arrowhead when painting direction strokes
                        if bcfg.mode == "direction" then
                            local n = #poly
                            local x1, y1, x2, y2 = poly[n - 3], poly[n - 2], poly[n - 1], poly[n]
                            local ang = math.atan2(y2 - y1, x2 - x1)
                            local al = 10
                            love.graphics.line(x2, y2, x2 - math.cos(ang - 0.5) * al, y2 - math.sin(ang - 0.5) * al)
                            love.graphics.line(x2, y2, x2 - math.cos(ang + 0.5) * al, y2 - math.sin(ang + 0.5) * al)
                        end
                    end
                elseif ImageWS._drag_mode == "crop" and ImageWS._crop_rect then
                    ImageWS._crop_rect.x2 = UI.mx
                    ImageWS._crop_rect.y2 = UI.my
                    if math.abs(UI.mx - ImageWS._drag_mx) > 4 and math.abs(UI.my - ImageWS._drag_my) > 4 then
                        ImageWS._drag_moved = true
                    end
                    local rx1 = math.min(ImageWS._crop_rect.x1, ImageWS._crop_rect.x2)
                    local ry1 = math.min(ImageWS._crop_rect.y1, ImageWS._crop_rect.y2)
                    local rw_c = math.abs(ImageWS._crop_rect.x2 - ImageWS._crop_rect.x1)
                    local rh_c = math.abs(ImageWS._crop_rect.y2 - ImageWS._crop_rect.y1)
                    UI.solid_rect_outline(rx1, ry1, math.max(2, rw_c), math.max(2, rh_c), UI.theme.accent or UI.theme.border_solid)
                end
            elseif ImageWS._drag_mode and not UI.down and not ImageWS._mmb_panning then
                if ImageWS._drag_mode == "transform" and ImageWS._drag_moved and drag_layer and drag_layer.transform then
                    dispatch("nle.commit_transform_drag", {
                        layer_id = drag_layer.id,
                        orig_x = ImageWS._drag_orig_x,
                        orig_y = ImageWS._drag_orig_y,
                        final_x = drag_layer.transform.pos_x,
                        final_y = drag_layer.transform.pos_y,
                        label = "Move Layer",
                    })
                elseif ImageWS._drag_mode == "brush" and ImageWS._drag_moved and drag_layer and drag_layer.mask then
                    dispatch("nle.commit_mask_drag", {
                        layer_id = drag_layer.id,
                        orig_mask = ImageWS._drag_orig_mask,
                        final_mask = copy_mask(drag_layer.mask),
                        label = "Paint Layer Mask",
                    })
                elseif ImageWS._drag_mode == "labs_brush" and ImageWS._labs_stroke_pts and #ImageWS._labs_stroke_pts > 0 then
                    local b = get_brush_cfg(state)
                    dispatch("labs.brush_add_stroke", {
                        mode = b.mode or "effect",
                        radius = b.radius or 32,
                        hardness = b.hardness or 0.65,
                        opacity = b.opacity or 0.85,
                        value = 1.0,
                        points = ImageWS._labs_stroke_pts,
                    })
                    ImageWS._labs_stroke_pts = nil
                elseif ImageWS._drag_mode == "crop" and ImageWS._drag_moved and ImageWS._crop_rect and drag_layer and dw > 0 and dh > 0 then
                    local rx1 = math.min(ImageWS._crop_rect.x1, ImageWS._crop_rect.x2)
                    local ry1 = math.min(ImageWS._crop_rect.y1, ImageWS._crop_rect.y2)
                    local rx2 = math.max(ImageWS._crop_rect.x1, ImageWS._crop_rect.x2)
                    local ry2 = math.max(ImageWS._crop_rect.y1, ImageWS._crop_rect.y2)
                    local u1 = clamp((rx1 - dx) / dw, 0, 1)
                    local v1 = clamp((ry1 - dy) / dh, 0, 1)
                    local u2 = clamp((rx2 - dx) / dw, 0, 1)
                    local v2 = clamp((ry2 - dy) / dh, 0, 1)
                    if (u2 - u1) >= 0.02 and (v2 - v1) >= 0.02 then
                        local final_mask = {
                            shape = "rect",
                            x = (u1 + u2) * 0.5,
                            y = (v1 + v2) * 0.5,
                            width = u2 - u1,
                            height = v2 - v1,
                            feather = 0.0,
                            invert = false,
                        }
                        dispatch("nle.commit_mask_drag", {
                            layer_id = drag_layer.id,
                            orig_mask = ImageWS._drag_orig_mask,
                            final_mask = final_mask,
                            label = "Crop Layer Mask",
                        })
                    end
                end
                ImageWS._drag_mode = nil
                ImageWS._drag_layer_id = nil
                ImageWS._drag_moved = false
                ImageWS._drag_started = false
                ImageWS._drag_orig_mask = nil
                ImageWS._crop_rect = nil
            end

            -- Visual Brush Cursor ring when stroke brush is active and hovering viewport
            if stroke_brush_on and in_vp and not in_brush_hud then
                local bcfg = get_brush_cfg(state)
                local r_sc = math.max(4, (bcfg.radius or 32) * (ImageWS.zoom or 1.0))
                local r_hard = math.max(2, r_sc * clamp(bcfg.hardness or 0.65, 0.05, 0.98))
                local bcol = (bcfg.mode == "direction" and UI.theme.warn)
                    or (bcfg.mode == "erase" and UI.theme.danger)
                    or (bcfg.mode == "density" and { 0.85, 0.48, 1.0, 0.95 })
                    or (UI.theme.accent or { 0.25, 0.90, 0.95, 0.95 })
                love.graphics.setColor(0, 0, 0, 0.65)
                love.graphics.setLineWidth(2.0)
                love.graphics.circle("line", UI.mx, UI.my, r_sc + 0.5)
                UI.set_color(bcol, 0.92)
                love.graphics.setLineWidth(1.2)
                love.graphics.circle("line", UI.mx, UI.my, r_sc)
                UI.set_color(bcol, 0.35)
                love.graphics.setLineWidth(1.0)
                love.graphics.circle("line", UI.mx, UI.my, r_hard)
                UI.set_color(bcol, 0.85)
                love.graphics.line(UI.mx - 4, UI.my, UI.mx + 4, UI.my)
                love.graphics.line(UI.mx, UI.my - 4, UI.mx, UI.my + 4)
            end

            -- Optional Live Video/Image Scopes HUD (cached by rendered_revision!)
            if ImageWS.show_scopes and state.bridge then
                local sc_img = state.bridge:render_scope(ImageWS.scope_kind, 220, 110, st.rendered_revision or 0)
                if sc_img then
                    local sx_o, sy_o = vx + vw - 232, vy + vh - 134
                    UI.set_color(UI.theme.bg, 0.90)
                    love.graphics.rectangle("fill", sx_o - 4, sy_o - 22, 228, 136)
                    UI.solid_rect_outline(sx_o - 4, sy_o - 22, 228, 136, UI.theme.border_dotted)
                    local names = { "Histogram", "Luma Wave", "RGB Parade", "Vectorscope" }
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text_dim)
                    love.graphics.print(names[ImageWS.scope_kind + 1] or "Scope", sx_o, sy_o - 18)
                    if UI.button("img_sc_next", "Next", sx_o + 178, sy_o - 20, 42, 16, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Cycle Histogram / Luma Wave / RGB Parade / Vectorscope" }) then
                        ImageWS.scope_kind = (ImageWS.scope_kind + 1) % 4
                    end
                    love.graphics.setColor(1, 1, 1, 1)
                    love.graphics.draw(sc_img, sx_o, sy_o)
                end
            end
            UI.pop_clip()
        end
    end

    -- Viewport Bottom Bar: Fit | 1:1 | Explicit Compare selector | Explicit Scopes selector | Info | Animate Artwork… (UX-15 / UX-16)
    local by = vy + vh
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", cx, by, cw, bot_strip_h)
    UI.dotted_hline(cx, by, cw)
    local ultra_vp = (cw < 360)
    local compact_vp = (cw < 540)
    local anim_lbl = ultra_vp and "Anim…" or (compact_vp and "Animate…" or "Animate Artwork…")
    local anim_w = ultra_vp and math.max(50, UI.fonts.xs:getWidth(anim_lbl) + 10) or (compact_vp and 82 or 126)
    local right_limit = cx + cw - anim_w - 10
    local bx = cx + 6

    if UI.button("vp_fit", "Fit", bx, by + 5, 32, 22, { active = ImageWS.fit_mode, font = UI.fonts.xs, align = "center", tooltip = "Fit artwork to viewport [0]" }) then
        ImageWS.reset_view()
    end
    bx = bx + (ultra_vp and 34 or 36)
    if UI.button("vp_100", "1:1", bx, by + 5, 32, 22, { active = (not ImageWS.fit_mode and math.abs(ImageWS.zoom - 1.0) < 0.02), font = UI.fonts.xs, align = "center", tooltip = "Zoom to 100% pixel-accurate view [1]" }) then
        ImageWS.fit_mode = false; ImageWS.zoom = 1.0; ImageWS.pan_x = 0; ImageWS.pan_y = 0
    end
    bx = bx + (ultra_vp and 34 or 36)

    -- UX-15: Explicit Compare mode selector (Off | Orig vs Proc | Bypass FX)
    local cmp_labels = { off = "Compare: Off", split = "Orig vs Proc", bypass = "Bypass FX" }
    local cmp_short  = { off = "Cmp:Off", split = "Orig/Proc", bypass = "Bypass" }
    local cmp_ultra  = { off = "Cmp", split = "Cmp:S", bypass = "Cmp:B" }
    local cmp_lbl = ultra_vp and (cmp_ultra[ImageWS.compare_variant] or "Cmp")
        or (compact_vp and (cmp_short[ImageWS.compare_variant] or "Cmp:Off") or (cmp_labels[ImageWS.compare_variant] or "Compare: Off"))
    local cmp_w = math.max(ultra_vp and 36 or (compact_vp and 66 or 96), UI.fonts.xs:getWidth(cmp_lbl) + (ultra_vp and 8 or 12))
    if bx + cmp_w <= right_limit then
        if UI.button("vp_cmp", cmp_lbl, bx, by + 5, cmp_w, 22, {
            active = (ImageWS.compare_variant ~= "off"),
            font = UI.fonts.xs,
            align = "center",
            tooltip = "Compare Mode [\\]: click to cycle Off | Orig vs Proc (split wipe) | Bypass FX (original image)",
        }) then
            if ImageWS.compare_variant == "off" then
                set_compare_variant("split")
            elseif ImageWS.compare_variant == "split" then
                set_compare_variant("bypass")
            else
                set_compare_variant("off")
            end
        end
        bx = bx + cmp_w + (ultra_vp and 3 or 4)
    end

    -- UX-15: Explicit Scopes selector (Off | Hist | Wave | Vec)
    local scp_state_lbl
    if ultra_vp then
        if not ImageWS.show_scopes then
            scp_state_lbl = "Scp"
        elseif ImageWS.scope_kind == 0 then
            scp_state_lbl = "Scp:H"
        elseif ImageWS.scope_kind == 1 then
            scp_state_lbl = "Scp:W"
        elseif ImageWS.scope_kind == 2 then
            scp_state_lbl = "Scp:P"
        else
            scp_state_lbl = "Scp:V"
        end
    elseif not ImageWS.show_scopes then
        scp_state_lbl = compact_vp and "Scp:Off" or "Scopes: Off"
    elseif ImageWS.scope_kind == 0 then
        scp_state_lbl = compact_vp and "Scp:Hist" or "Scopes: Hist"
    elseif ImageWS.scope_kind == 1 then
        scp_state_lbl = compact_vp and "Scp:Wave" or "Scopes: Wave"
    elseif ImageWS.scope_kind == 2 then
        scp_state_lbl = compact_vp and "Scp:Prde" or "Scopes: Parade"
    else
        scp_state_lbl = compact_vp and "Scp:Vec" or "Scopes: Vec"
    end
    local scp_w = math.max(ultra_vp and 36 or (compact_vp and 62 or 90), UI.fonts.xs:getWidth(scp_state_lbl) + (ultra_vp and 8 or 12))
    if bx + scp_w <= right_limit then
        if UI.button("vp_scp", scp_state_lbl, bx, by + 5, scp_w, 22, {
            active = ImageWS.show_scopes,
            font = UI.fonts.xs,
            align = "center",
            tooltip = "Image Scopes: click to cycle Off | Hist (Histogram) | Wave (Luma Waveform) | Vec (Vectorscope)",
        }) then
            if not ImageWS.show_scopes then
                ImageWS.show_scopes = true
                ImageWS.scope_kind = 0
            elseif ImageWS.scope_kind == 0 then
                ImageWS.scope_kind = 1
            elseif ImageWS.scope_kind == 1 then
                ImageWS.scope_kind = 3
            else
                ImageWS.show_scopes = false
            end
        end
        bx = bx + scp_w + 6
    end

    -- Optional Image Reference Preview Frame pill (`f: 0 [-][+]`) when composition has AdvancedGlitch events/sequence (§4.5, §17.4 — zero wall-clock timer!)
    if primary_time_fx and primary_time_fx.glitch_group then
        local ref_f = math.floor(tonumber(primary_time_fx.glitch_group.preview_ref_frame) or 0)
        local function apply_ref_frame(new_f, commit)
            local nf = clamp(math.floor(new_f + 0.5), -10, 9999)
            local changed = false
            for _, gfx in ipairs(time_glitch_fxs) do
                if gfx.glitch_group and (tonumber(gfx.glitch_group.preview_ref_frame) or 0) ~= nf then
                    gfx.glitch_group.preview_ref_frame = nf
                    changed = true
                end
            end
            if changed then
                dispatch(commit and "nle.commit_live" or "nle.preview_live")
            end
        end

        local f_lbl = "f: " .. tostring(ref_f)
        local lbl_w = math.max(38, UI.fonts.xs:getWidth(f_lbl) + 10)
        local step_w = 18
        local pill_total_w = lbl_w + step_w * 2 + 4
        if bx + pill_total_w <= right_limit then
            local hov_pf = UI.in_rect(bx, by + 5, lbl_w, 22) and (UI.active_id == nil or UI.active_id == "vp_ref_f")
            if hov_pf then
                UI.set_cursor("sizewe", 4)
                UI.set_tooltip("Preview Reference Frame (drag left/right to scrub Image glitch time, manual only — no wall-clock timer)")
                if UI.pressed then
                    UI.active_id = "vp_ref_f"
                    ImageWS._ref_scrub_drag = { start_mx = UI.mx, orig_frame = ref_f, last_frame = ref_f }
                end
            end
            if UI.active_id == "vp_ref_f" and ImageWS._ref_scrub_drag then
                if UI.down then
                    local df = math.floor((UI.mx - ImageWS._ref_scrub_drag.start_mx) / 4 + 0.5)
                    local nf = clamp(ImageWS._ref_scrub_drag.orig_frame + df, -10, 9999)
                    if nf ~= ImageWS._ref_scrub_drag.last_frame then
                        ImageWS._ref_scrub_drag.last_frame = nf
                        apply_ref_frame(nf, false)
                    end
                    ref_f = nf
                    f_lbl = "f: " .. tostring(ref_f)
                else
                    if ImageWS._ref_scrub_drag.last_frame ~= ImageWS._ref_scrub_drag.orig_frame then
                        apply_ref_frame(ImageWS._ref_scrub_drag.last_frame, true)
                    end
                    ImageWS._ref_scrub_drag = nil
                end
            end

            UI.set_color((UI.active_id == "vp_ref_f") and UI.theme.surface_active or (hov_pf and UI.theme.surface_hi or UI.theme.bg))
            love.graphics.rectangle("fill", bx, by + 5, lbl_w, 22)
            UI.dotted_rect(bx, by + 5, lbl_w, 22, UI.theme.accent or UI.theme.border_solid)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, f_lbl, lbl_w - 6), bx + 5, by + 9)

            local step_amt = (love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")) and 5 or 1
            if UI.button("vp_ref_dec", "-", bx + lbl_w + 2, by + 5, step_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Previous preview reference frame (Shift: -5)" }) then
                apply_ref_frame(ref_f - step_amt, true)
            end
            if UI.button("vp_ref_inc", "+", bx + lbl_w + step_w + 4, by + 5, step_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Next preview reference frame (Shift: +5)" }) then
                apply_ref_frame(ref_f + step_amt, true)
            end
            bx = bx + pill_total_w + 6
        end
    end

    local info_avail = right_limit - bx
    if ImageWS.picked_color and info_avail > 26 then
        UI.color_swatch("vp_picked", ImageWS.picked_color, bx, by + 7, 18, 18, false, { tooltip = "Last sampled pixel color" })
        bx = bx + 22
        info_avail = info_avail - 22
    end
    if info_avail > 52 then
        local stg_doc = state.nle and state.nle.image_doc
        local stg_w = (stg_doc and stg_doc.canvas_width and stg_doc.canvas_width > 0 and stg_doc.canvas_width) or st.out_w or 0
        local stg_h = (stg_doc and stg_doc.canvas_height and stg_doc.canvas_height > 0 and stg_doc.canvas_height) or st.out_h or 0
        local stg_lbl = string.format("%dx%d", stg_w, stg_h)
        local stg_bw = UI.button_width(stg_lbl, UI.fonts.xs, 12)
        if bx + stg_bw <= right_limit then
            if UI.button("vp_stage_sz", stg_lbl, bx, by + 5, stg_bw, 22, {
                ghost = true,
                font = UI.fonts.xs,
                align = "center",
                tooltip = "Click to resize Stage / Canvas Size (with 1:1 Keep Media Size option)",
            }) then
                dispatch("stage.open_dialog")
            end
            bx = bx + stg_bw + 6
            info_avail = right_limit - bx
        end
        if info_avail > 40 then
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            local info_s = string.format("%.0f%% · %.1fms", ImageWS.zoom * 100, st.last_render_ms or 0)
            love.graphics.print(UI.truncate(UI.fonts.xs, info_s, info_avail), bx, by + 9)
        end
    end

    -- UX-16 / FU-07: Route Animate Artwork through Popovers.open_handoff_dialog("animate", state)!
    if cw >= anim_w + 12 then
        if UI.button("vp_anim_art", anim_lbl, cx + cw - anim_w - 6, by + 5, anim_w, 22, {
            primary = true,
            font = UI.fonts.xs,
            align = "center",
            tooltip = "Animate this artwork in Video timeline (choose mode, track, duration & sequence FPS)",
        }) then
            Popovers.open_handoff_dialog("animate", state)
        end
    end

    -- 3. Right Resizable Dock: Universal Contextual Inspector
    Inspector.draw(rx, y, rw, h, target, state, dispatch)

    -- Dock splitter handles (resize left & right docks smoothly)
    local l_split_hov = UI.in_rect(cx - 4, y, 8, h) and UI.active_id == nil and not ImageWS.comp_overflow_open
    local r_split_hov = UI.in_rect(rx - 4, y, 8, h) and UI.active_id == nil and not ImageWS.comp_overflow_open
    if l_split_hov and UI.pressed then ImageWS._drag_mode = "resize_l" end
    if r_split_hov and UI.pressed then ImageWS._drag_mode = "resize_r" end
    if ImageWS._drag_mode == "resize_l" and UI.down then
        ImageWS.left_w = math.max(210, math.min(420, UI.mx - x))
    elseif ImageWS._drag_mode == "resize_r" and UI.down then
        ImageWS.right_w = math.max(280, math.min(520, (x + w) - UI.mx))
    end

    -- Draw floating Composition Overflow Dropdown last so it renders cleanly above viewport & docks
    draw_comp_overflow_dropdown(open_comps, closed_comps, active_comp_id, dispatch)
end

-- UX-45: Strictly visible scroll routing! Never forward wheel to hidden Library tab!
function ImageWS.on_wheel(wx, wy)
    if UI.dispatch_wheel and UI.dispatch_wheel(wx, wy) then
        return true
    end
    if ImageWS.left_tab == "effects" and Library.on_wheel(wy) then
        return true
    end
    if Inspector.on_wheel(wy) then
        return true
    end
    if ImageWS._vp_rect and UI.in_rect(ImageWS._vp_rect.x, ImageWS._vp_rect.y, ImageWS._vp_rect.w, ImageWS._vp_rect.h) then
        local f = wy > 0 and 1.15 or (1 / 1.15)
        zoom_at_point((ImageWS.zoom or 1.0) * f, UI.mx, UI.my)
        return true
    end
    return false
end

return ImageWS
