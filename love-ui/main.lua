-- Undithered — Image & Multi-Track Video Dithering Studio
-- Dark-mode architectural UI with decoupled Image/Video Dither Engine, Layered FX, Keyframes & Multi-Track Timeline

local Bridge    = require("lib.ffi_bridge")
local UI        = require("lib.ui")
local Dialogs   = require("lib.dialogs")
local Timeline  = require("lib.timeline")
local Inspector = require("lib.inspector")
local PresetLab = require("lib.preset_lab")
local json      = require("lib.json")

local engine, catalog, config, eval_config, nle, status, histogram

-- Layout metrics
local DRAWER_W = 256
local PANEL_W  = 356
local FOOTER_H = 108
local UPLOAD_H = 72

-- Top-level separated Workspace Tabs: "image" | "video", plus full-canvas Gallery & Preset Lab!
local workspace_tab = "image"
local dither_gallery = false
local preset_lab_open = false
local selected_fx = { image = nil, video = nil } -- per-workspace isolated FX selection (Doc 3 §3.1)
local video_fx_scope = "master" -- "master" | "track" | "clip"
local image_fx_scope = "stack"  -- "stack" | "layer" | "master"
local selected_img_layer_id = nil
local scope_kind_idx = 0 -- 0=Histogram 1=LumaWaveform 2=RgbParade 3=Vectorscope
local audio_peaks_cache = {}
local export_profile_id = "web_h264"
local export_use_work_area = false
local export_queue_list = {}
local export_queue_poll_t = 0
local gallery = {
    scroll = 0,
    max_scroll = 0,
    thumbs = {},
    thumb_w = 180,
    thumb_h = 114,
}

-- Control panel active module
local active_panel = "dither" -- "dither" | "layers" | "palette" | "adjust" | "clip" | "project" | "new_proj" | "presets" | "export"
local active_preset_id = nil
local algo_category = "Ordered"
local panel_scroll = { dither = 0, layers = 0, palette = 0, adjust = 0, clip = 0, project = 0, new_proj = 0, presets = 0, export = 0 }
local panel_content_h = { dither = 900, layers = 900, palette = 900, adjust = 900, clip = 900, project = 900, new_proj = 900, presets = 900, export = 900 }
local algo_list_scroll = 0
local palette_list_scroll = 0
local default_dither_template = nil
local project_io = { path = nil }

local PROJECT_TEMPLATES = {
    { id = "hd_16_9",    name = "16:9 HD",        aspect = "16:9", w = 1920, h = 1080, fps = 30    },
    { id = "hd_720",     name = "16:9 720p",      aspect = "16:9", w = 1280, h = 720,  fps = 30    },
    { id = "vert_9_16",  name = "9:16 Vertical",  aspect = "9:16", w = 1080, h = 1920, fps = 30    },
    { id = "sq_1_1",     name = "1:1 Square",     aspect = "1:1",  w = 1080, h = 1080, fps = 30    },
    { id = "retro_4_3",  name = "4:3 Retro CRT",  aspect = "4:3",  w = 1440, h = 1080, fps = 29.97 },
    { id = "port_4_5",   name = "4:5 Social",     aspect = "4:5",  w = 1080, h = 1350, fps = 30    },
    { id = "cine_21_9",  name = "21:9 Cinema",    aspect = "21:9", w = 2560, h = 1080, fps = 24    },
    { id = "pixel_360",  name = "Pixel Canvas",   aspect = "16:9", w = 640,  h = 360,  fps = 24    },
}

local new_proj_ui = {
    template_idx = 1,
    width = 1920,
    height = 1080,
    fps = 30,
    mode = "video", -- "video" | "image"
    look = "clean", -- "clean" | "noir_statue_1bit" | "gameboy" | "vhs"
}

local groups = {
    quick_col   = true,
    algo_list   = true,
    krita_mode  = true,
    params      = true,
    alpha_video = false,
    fx_stack    = true,
    fx_add      = true,
    fx_edit     = true,
    pal_list    = true,
    pal_extract = true,
    pal_io      = true,
    adj_pixel   = true,
    adj_tone    = true,
    adj_color   = true,
    adj_filter  = true,
    clip_dur    = true,
    clip_xform  = true,
    clip_crop   = true,
    clip_time   = true,
    pr_styles   = true,
    pr_json     = true,
}

local dirty_render = false
local dirty_nle_sync = false
local dirty_histogram = true
local backend_error = nil

local view = {
    zoom = 1.0,
    pan_x = 0,
    pan_y = 0,
    dragging_pan = false,
    split_compare = false,
    split_pos = 0.5,
    dragging_split = false,
    show_histogram = false,
    fit_needed = true,
    backdrop = "checker", -- "checker" | "dark" | "black" | "white"
}

local pal_ui = {
    extract_count = 16,
    selected_swatch = 1,
    editing_inline = false,
}

local kf_ui = {
    auto_key = false,
    default_easing = "EaseInOut",
}

local video = {
    playing = false,
    accum = 0,
    export_opts = {
        format = "mp4_nvenc",
        crf = 18,
        keep_audio = true,
        scale_width = 0,
        export_width = 0,
        export_height = 0,
        export_fps = 0,
        start_frame = 0,
        end_frame = 0,
    },
    export_status = nil,
}

local toast = { text = "", timer = 0, is_err = false }
local checker_img = nil
local checker_quad = nil
local algo_box_rect = { x = 0, y = 0, w = 0, h = 0 }
local pal_box_rect  = { x = 0, y = 0, w = 0, h = 0 }

local QUICK_CHIPS = {
    { "blk", { 0, 0, 0 } },
    { "wht", { 255, 255, 255 } },
    { "red", { 236, 30, 50 } },
    { "blu", { 18, 42, 168 } },
    { "cyn", { 36, 212, 224 } },
    { "yel", { 250, 224, 52 } },
    { "grn", { 46, 204, 92 } },
    { "mag", { 232, 46, 178 } },
    { "org", { 244, 126, 34 } },
    { "ppr", { 238, 234, 222 } },
}

-- Authoritative Effect Schemas come straight from Rust `catalog.effect_schemas` (`registry.rs`)!
local function find_effect_schema(kind)
    local list = (catalog and catalog.effect_schemas) or {}
    for _, s in ipairs(list) do
        if s.kind == kind then return s end
    end
    return list[1] or { kind = kind, label = kind, params = {}, supports_mask = true }
end

local active_dither_cfg

local function active_palette_colors()
    local ac = active_dither_cfg and active_dither_cfg(false) or config
    if not ac or not ac.palette then return nil end
    if ac.palette.source == "Custom" and ac.palette.custom_colors and #ac.palette.custom_colors >= 2 then
        return ac.palette.custom_colors
    end
    if catalog and catalog.palettes then
        for _, p in ipairs(catalog.palettes) do
            if p.id == ac.palette.preset_id then return p.colors end
        end
    end
    return nil
end

local function notify(msg, is_err)
    toast.text = msg
    toast.timer = 3.2
    toast.is_err = is_err or false
end

local function make_checkerboard()
    local data = love.image.newImageData(16, 16)
    for y = 0, 15 do
        for x = 0, 15 do
            local dark = ((math.floor(x / 8) + math.floor(y / 8)) % 2) == 0
            local c = dark and 0.085 or 0.115
            data:setPixel(x, y, c, c, c, 1)
        end
    end
    local img = love.graphics.newImage(data)
    img:setWrap("repeat", "repeat")
    img:setFilter("nearest", "nearest")
    return img
end

local function cur_frame()
    return (status and status.current_frame) or 0
end

-- ---------------------------------------------------------------------------
-- Effect Layer Helpers (Evaluate, Keyframe, Add, Find)
-- ---------------------------------------------------------------------------

local function find_fx_layer(id)
    for i, l in ipairs(nle.effect_layers or {}) do
        if l.id == id then return l, i end
    end
    return nle.effect_layers and nle.effect_layers[1], 1
end

local function find_clip_by_id(track_idx, clip_id)
    local tr = nle.tracks and nle.tracks[track_idx or 1]
    if not tr then return nil, nil end
    for i, c in ipairs(tr.clips or {}) do
        if c.id == clip_id then return c, tr end
    end
    return tr.clips and tr.clips[1], tr
end

local function eval_kf_track(tr, frame)
    if not tr or not tr.keyframes or #tr.keyframes == 0 then return nil end
    local ks = tr.keyframes
    if frame <= ks[1].frame then return ks[1].value end
    if frame >= ks[#ks].frame then return ks[#ks].value end
    for i = 1, #ks - 1 do
        local a, b = ks[i], ks[i + 1]
        if frame >= a.frame and frame <= b.frame then
            if b.frame == a.frame then return b.value end
            local raw_t = (frame - a.frame) / (b.frame - a.frame)
            local t = raw_t
            if a.easing == "EaseIn" then t = raw_t * raw_t * raw_t
            elseif a.easing == "EaseOut" then local inv = 1 - raw_t; t = 1 - inv * inv * inv
            elseif a.easing == "EaseInOut" then
                if raw_t < 0.5 then t = 4 * raw_t * raw_t * raw_t
                else local inv = -2 * raw_t + 2; t = 1 - (inv * inv * inv) * 0.5 end
            elseif a.easing == "Step" then t = (frame >= b.frame) and 1 or 0 end
            return a.value + (b.value - a.value) * t
        end
    end
    return ks[#ks].value
end

local function fx_kf_state(layer, param)
    for _, tr in ipairs(layer.keyframes or {}) do
        if tr.param == param and #(tr.keyframes or {}) > 0 then
            local cf = cur_frame()
            for _, k in ipairs(tr.keyframes) do
                if k.frame == cf then return "key" end
            end
            return "track"
        end
    end
    return "none"
end

local function fx_eval_param(layer, param, def)
    for _, tr in ipairs(layer.keyframes or {}) do
        if tr.param == param then
            local v = eval_kf_track(tr, cur_frame())
            if v ~= nil then return v end
        end
    end
    if param == "opacity" then return layer.opacity or 1.0 end
    return (layer.params and layer.params[param]) or def or 0.0
end

local function fx_set_kf(layer, param, frame, value, easing)
    layer.keyframes = layer.keyframes or {}
    for _, tr in ipairs(layer.keyframes) do
        if tr.param == param then
            for _, k in ipairs(tr.keyframes) do
                if k.frame == frame then
                    k.value = value
                    if easing then k.easing = easing end
                    return
                end
            end
            tr.keyframes[#tr.keyframes + 1] = { frame = frame, value = value, easing = easing or kf_ui.default_easing }
            table.sort(tr.keyframes, function(a, b) return a.frame < b.frame end)
            return
        end
    end
    layer.keyframes[#layer.keyframes + 1] = {
        param = param,
        keyframes = { { frame = frame, value = value, easing = easing or kf_ui.default_easing } },
    }
end

local function fx_toggle_kf(layer, param, value)
    layer.keyframes = layer.keyframes or {}
    local cf = cur_frame()
    for ti, tr in ipairs(layer.keyframes) do
        if tr.param == param then
            for ki, k in ipairs(tr.keyframes) do
                if k.frame == cf then
                    table.remove(tr.keyframes, ki)
                    if #tr.keyframes == 0 then table.remove(layer.keyframes, ti) end
                    dirty_nle_sync = true
                    dirty_render = true
                    notify("removed keyframe " .. layer.name:lower() .. "." .. param .. " @" .. cf)
                    return
                end
            end
        end
    end
    fx_set_kf(layer, param, cf, value, kf_ui.default_easing)
    dirty_nle_sync = true
    dirty_render = true
    notify("keyframe " .. layer.name:lower() .. "." .. param .. " @" .. cf)
end

local function deep_copy(tbl)
    return json.deep_copy(tbl)
end

-- Authoritative backend commit helpers (QA-002 / QA-003 / QA-026):
-- NEVER ignore failed set_nle / set_config or report false success!
local function commit_nle_to_engine()
    local ok, err = engine:set_nle(nle)
    if not ok then
        backend_error = err or "Backend rejected NLE state"
        notify(backend_error, true)
        return false, backend_error
    end
    backend_error = nil
    dirty_nle_sync = false
    return true, nil
end

local function commit_config_to_engine()
    local ok, err = engine:set_config(config)
    if not ok then
        backend_error = err or "Backend rejected config"
        notify(backend_error, true)
        return false, backend_error
    end
    backend_error = nil
    return true, nil
end

local function fit_timeline_to_content()
    if not nle then return end
    local tf = (status and status.nle_total_frames) or 0
    if tf <= 0 then
        for _, tr in ipairs(nle.tracks or {}) do
            for _, c in ipairs(tr.clips or {}) do
                local dur = math.max(1, math.floor(((c.out_frame or 1) - (c.in_frame or 0)) / math.max(0.1, c.speed or 1.0)))
                tf = math.max(tf, (c.timeline_start or 0) + dur)
            end
        end
    end
    if tf > 0 then
        local ww = love.graphics.getWidth()
        local avail = math.max(320, ww - 180)
        Timeline.state.px_per_frame = math.max(0.5, math.min(24.0, (avail * 0.72) / tf))
        Timeline.state.scroll_x = 0
    end
end

local function fps_to_rational(fps)
    if math.abs(fps - 29.97) < 0.02 then return "30000/1001" end
    if math.abs(fps - 23.976) < 0.02 then return "24000/1001" end
    return tostring(math.max(1, math.floor(fps + 0.5))) .. "/1"
end

local function set_nle_resolution(nw, nh)
    nw = math.max(64, math.min(3840, math.floor(nw / 2) * 2))
    nh = math.max(64, math.min(2160, math.floor(nh / 2) * 2))
    nle.width = nw
    nle.height = nh
    nle.lock_canvas = true
    dirty_nle_sync = true
    dirty_render = true
    view.fit_needed = true
end

local function set_nle_fps(nfps)
    nfps = math.max(1, math.min(120, nfps))
    nle.fps = nfps
    nle.fps_rational = fps_to_rational(nfps)
    nle.lock_canvas = true
    dirty_nle_sync = true
    dirty_render = true
end

local function make_default_fx_layer(kind, custom_dither_cfg)
    local schema = find_effect_schema(kind)
    local id = (nle.next_id or 100) + 1
    nle.next_id = id + 1
    local params = json.object()
    local string_params = json.object()
    for _, ps in ipairs(schema.params or {}) do
        if ps.default_num ~= nil then params[ps.id] = ps.default_num end
        if ps.default_str ~= nil then string_params[ps.id] = ps.default_str end
    end
    local layer = json.object({
        id = id,
        name = schema.label or kind,
        kind = kind,
        enabled = true,
        opacity = 1.0,
        blend_mode = "Normal",
        renderer_version = schema.renderer_version or 2,
        start_frame = 0,
        end_frame = 0,
        params = params,
        string_params = string_params,
        keyframes = json.array(),
        color_a = json.array({ 18, 42, 168 }),
        color_b = json.array({ 236, 30, 50 }),
        gradient = schema.supports_gradient and json.array(Inspector.default_floral_stops()) or json.array(),
        mask = json.object({ mode = "none", invert = false, low = 0.15, high = 0.90, feather = 0.12, cx = 0.5, cy = 0.5, rx = 0.35, ry = 0.35 }),
    })
    if kind == "SpectralPhosphor" then
        layer.spectral_config = Inspector.default_spectral_settings()
    elseif kind == "Dither" then
        layer.dither_config = deep_copy(custom_dither_cfg or default_dither_template or config)
    end
    return layer
end

local function is_image_doc_active()
    return nle ~= nil and nle.image_doc ~= nil and nle.image_doc_enabled ~= false
end

-- Unified authoritative FX Stack selector (Doc 3 §3.1–§3.2, §7.5 — ZERO cross-workspace mutation!)
local function active_fx_stack()
    if workspace_tab == "video" then
        if video_fx_scope == "clip" then
            local ti = Timeline.state.selected_track_idx or 1
            local tr = nle and nle.tracks and nle.tracks[ti]
            if tr and Timeline.state.selected_clip_id then
                for _, c in ipairs(tr.clips or {}) do
                    if c.id == Timeline.state.selected_clip_id then
                        c.effects = c.effects or json.array()
                        return c.effects, "Clip FX: " .. (c.name or "clip")
                    end
                end
            end
        elseif video_fx_scope == "track" then
            local ti = Timeline.state.selected_track_idx or 1
            local tr = nle and nle.tracks and nle.tracks[ti]
            if tr then
                tr.effects = tr.effects or json.array()
                return tr.effects, "Track FX: " .. (tr.name or ("V" .. ti))
            end
        end
        nle.effect_layers = nle.effect_layers or json.array()
        return nle.effect_layers, "Video Master FX"
    else
        if is_image_doc_active() then
            if image_fx_scope == "master" then
                nle.image_doc.master_fx = nle.image_doc.master_fx or json.array()
                return nle.image_doc.master_fx, "Image Master FX"
            end
            for _, il in ipairs(nle.image_doc.layers or {}) do
                if il.id == selected_img_layer_id then
                    il.effects = il.effects or json.array()
                    return il.effects, "Layer FX: " .. (il.name or "Layer")
                end
            end
            if nle.image_doc.layers and nle.image_doc.layers[1] then
                selected_img_layer_id = nle.image_doc.layers[1].id
                nle.image_doc.layers[1].effects = nle.image_doc.layers[1].effects or json.array()
                return nle.image_doc.layers[1].effects, "Layer FX: " .. (nle.image_doc.layers[1].name or "Layer")
            end
        end
        nle.image_effect_layers = nle.image_effect_layers or json.array()
        return nle.image_effect_layers, "Image FX Stack"
    end
end

local function get_selected_fx_id()
    if workspace_tab == "video" then
        return Timeline.state.selected_fx_id or selected_fx.video
    end
    return selected_fx.image
end

local function set_selected_fx_id(id)
    selected_fx[workspace_tab] = id
    if workspace_tab == "video" then
        Timeline.state.selected_fx_id = id
    end
end

local function find_selected_fx_layer()
    local stack = active_fx_stack()
    local sid = get_selected_fx_id()
    for _, l in ipairs(stack) do
        if l.id == sid then return l end
    end
    return nil
end

local function add_new_fx_layer(kind, custom_dither_cfg, stay_panel)
    engine:push_undo("add " .. kind)
    -- Materialize legacy image pipeline as explicit Dither layer on first stack edit (Doc 3 §3.2)
    if workspace_tab == "image" and not is_image_doc_active() and #(nle.image_effect_layers or {}) == 0 and nle.image_stack_mode ~= "explicit_stack" then
        if kind ~= "Dither" then
            local base_d = make_default_fx_layer("Dither", config)
            base_d.name = "Dither: Base"
            nle.image_effect_layers = json.array({ base_d })
        end
        nle.image_stack_mode = "explicit_stack"
    end
    local layer = make_default_fx_layer(kind, custom_dither_cfg)
    local stack = active_fx_stack()
    stack[#stack + 1] = layer
    set_selected_fx_id(layer.id)
    local ok, err = commit_nle_to_engine()
    if not ok then
        engine:undo()
        nle = engine:get_nle()
        status = engine:get_status()
        notify("failed to add fx: " .. tostring(err), true)
        return nil
    end
    if not stay_panel then active_panel = "layers" end
    dirty_render = true
    notify("added fx layer: " .. (layer.name or kind):lower())
    return layer
end

-- Per-Instance Dither Config Ownership (Doc 3 §3.1–§3.2, P03 — ZERO global fan-out writes!)
local function find_active_dither_layer()
    local sel = find_selected_fx_layer()
    if sel and sel.kind == "Dither" then return sel end
    local stack = active_fx_stack()
    for i = #stack, 1, -1 do
        if stack[i].kind == "Dither" then return stack[i] end
    end
    return nil
end

local function ensure_video_dither_layer(initial_cfg)
    local l = find_active_dither_layer()
    if l then
        if not l.dither_config then
            l.dither_config = deep_copy(initial_cfg or default_dither_template or config)
        end
        set_selected_fx_id(l.id)
        return l
    end
    return add_new_fx_layer("Dither", initial_cfg or default_dither_template or config, true)
end

active_dither_cfg = function(create_if_missing)
    if workspace_tab == "video" then
        local l = find_active_dither_layer()
        if not l and create_if_missing then
            l = ensure_video_dither_layer()
        end
        if l then
            if not l.dither_config then
                l.dither_config = deep_copy(default_dither_template or config)
            end
            return l.dither_config, l
        end
        return default_dither_template or config, nil
    else
        -- In Image Mode: if an explicit FX stack or multi-layer ImageDocument is active,
        -- edit ONLY the selected Dither instance (never fan out to sibling Dither passes! P03!)
        local stack = active_fx_stack()
        if #stack > 0 or is_image_doc_active() or nle.image_stack_mode == "explicit_stack" then
            local l = find_active_dither_layer()
            if not l and create_if_missing then
                l = add_new_fx_layer("Dither", config, true)
            end
            if l then
                if not l.dither_config then l.dither_config = deep_copy(config) end
                return l.dither_config, l
            end
            return config, nil
        end
        return config, nil
    end
end

local function mark_dither_dirty()
    if workspace_tab == "video" then
        ensure_video_dither_layer()
        dirty_nle_sync = true
        dirty_render = true
    else
        local stack = active_fx_stack()
        if #stack > 0 or is_image_doc_active() or nle.image_stack_mode == "explicit_stack" then
            -- ONLY mark the selected layer dirty; NEVER overwrite sibling Dither layers!
            dirty_nle_sync = true
        end
        dirty_render = true
    end
end

local function all_fx_keyframe_frames()
    local seen, list = {}, {}
    for _, l in ipairs(nle.effect_layers or {}) do
        for _, tr in ipairs(l.keyframes or {}) do
            for _, k in ipairs(tr.keyframes or {}) do
                if not seen[k.frame] then
                    seen[k.frame] = true
                    list[#list + 1] = k.frame
                end
            end
        end
    end
    table.sort(list)
    return list
end

local function jump_keyframe(dir)
    if workspace_tab ~= "video" then return end
    local frames = all_fx_keyframe_frames()
    if #frames == 0 then notify("no keyframes yet — click ◇ on any fx layer slider"); return end
    local cf = cur_frame()
    local target = nil
    if dir < 0 then
        for i = #frames, 1, -1 do if frames[i] < cf then target = frames[i]; break end end
        target = target or frames[#frames]
    else
        for i = 1, #frames do if frames[i] > cf then target = frames[i]; break end end
        target = target or frames[1]
    end
    video.playing = false
    engine:seek_video_frame(target)
    status = engine:get_status()
    eval_config = engine:get_evaluated_config() or config
    dirty_histogram = true
end

-- ---------------------------------------------------------------------------
-- Color & Palette Helpers
-- ---------------------------------------------------------------------------

local function get_active_colors()
    local c = active_dither_cfg(false)
    local p = c.palette
    if p.source == "Custom" then
        return p.custom_colors
    elseif p.source == "Preset" then
        if p.use_custom_duotone then return { p.ink_color, p.paper_color } end
        for _, bp in ipairs(catalog.palettes) do
            if bp.id == p.preset_id then return bp.colors end
        end
    end
    return p.custom_colors
end

local function promote_to_custom_colors()
    local c = active_dither_cfg(true)
    local p = c.palette
    if p.source ~= "Custom" then
        local src = get_active_colors()
        p.custom_colors = {}
        for _, col in ipairs(src) do p.custom_colors[#p.custom_colors + 1] = { col[1], col[2], col[3] } end
        if #p.custom_colors < 2 then p.custom_colors = { { 0, 0, 0 }, { 255, 255, 255 } } end
        p.source = "Custom"
        p.use_custom_duotone = false
    end
    pal_ui.selected_swatch = math.max(1, math.min(pal_ui.selected_swatch, #p.custom_colors))
end

local function set_quick_colors(colors, label, force_gray)
    local c = active_dither_cfg(true)
    c.palette.source = "Custom"
    c.palette.use_custom_duotone = false
    c.palette.custom_colors = {}
    for _, col in ipairs(colors) do c.palette.custom_colors[#c.palette.custom_colors + 1] = { col[1], col[2], col[3] } end
    if force_gray ~= nil then c.adjust.grayscale = force_gray and "Rec709" or "None" end
    pal_ui.selected_swatch = 1
    active_preset_id = nil
    mark_dither_dirty()
    notify("colors: " .. label)
end

-- ---------------------------------------------------------------------------
-- Workspace & Rendering Helpers
-- ---------------------------------------------------------------------------

local function switch_workspace(tab)
    dither_gallery = false
    preset_lab_open = false
    if tab == workspace_tab then return end
    if not commit_nle_to_engine() then return end
    if not commit_config_to_engine() then return end
    workspace_tab = tab
    video.playing = false
    engine:set_workspace_mode(tab == "video")
    nle = engine:get_nle()
    status = engine:get_status()
    view.fit_needed = true
    dirty_histogram = true
    -- Preserve `layers` panel in BOTH Image & Video (Doc 3 §3.2, A4 FIXED!)
    if tab == "image" and (active_panel == "clip" or active_panel == "project") then
        active_panel = "dither"
    end
    notify("workspace: " .. tab .. " mode")
end

-- Apply any v2 PresetRecord cleanly via Rust macro evaluation & fresh monotonic IDs (QA-002/003/011!)
local function apply_preset_record_to_active(rec, mode)
    if not rec then return end
    local inst = engine:instantiate_preset_v2(rec)
    if not inst or not inst.ok or type(inst.layers) ~= "table" then
        local err = (inst and inst.error) or "failed to instantiate preset"
        backend_error = err
        notify("preset error: " .. tostring(err), true)
        return
    end
    local new_layers = inst.layers
    if inst.next_id then
        nle.next_id = math.max(nle.next_id or 100, inst.next_id)
    end
    engine:push_undo("apply preset " .. (rec.name or ""))
    local stack = active_fx_stack()
    if workspace_tab == "image" then
        nle.image_stack_mode = "explicit_stack"
    end
    if mode == "replace" then
        for i = #stack, 1, -1 do stack[i] = nil end
    end
    for _, l in ipairs(new_layers) do
        stack[#stack + 1] = l
    end
    if #new_layers > 0 then
        set_selected_fx_id(new_layers[#new_layers].id)
    end
    -- Commit IMMEDIATELY to Rust before claiming success (QA-003)!
    local ok, err = commit_nle_to_engine()
    if not ok then
        engine:undo()
        nle = engine:get_nle()
        status = engine:get_status()
        notify("preset apply rejected: " .. tostring(err), true)
        return
    end
    engine:render()
    nle = engine:get_nle()
    status = engine:get_status()
    dirty_histogram = true
    dirty_render = false
    active_preset_id = rec.preset_id
    preset_lab_open = false
    active_panel = "layers"
    notify((mode == "replace" and "replaced stack: " or "appended preset: ") .. (rec.name or "preset"):lower())
end

-- ---------------------------------------------------------------------------
-- Project Save / Load / New (.undither) — Validated Atomic Persistence (QA-026)
-- ---------------------------------------------------------------------------

local function save_project(save_as)
    -- Step 1: Validate & commit live edits to Rust BEFORE writing to disk!
    local ok_nle, err_nle = commit_nle_to_engine()
    if not ok_nle then
        notify("cannot save invalid project: " .. tostring(err_nle), true)
        return false
    end
    local ok_cfg, err_cfg = commit_config_to_engine()
    if not ok_cfg then
        notify("cannot save invalid config: " .. tostring(err_cfg), true)
        return false
    end

    local path, dlg_err = (not save_as) and project_io.path or nil, nil
    if not path then
        path, dlg_err = Dialogs.save_file("Save Undithered Project", "untitled.undither", "Undithered Project", "*.undither")
        if dlg_err then notify(dlg_err, true); return false end
    end
    if not path then return false end
    if not path:lower():match("%.undither$") then path = path .. ".undither" end

    -- Step 2: Read back canonical validated state directly from Rust!
    local canon_nle = engine:get_nle()
    local canon_cfg = engine:get_config()
    if not canon_nle or not canon_cfg then
        notify("save project failed: could not read canonical backend state", true)
        return false
    end

    local img_src = ""
    if status and status.source_path and status.source_path:sub(1, 1) ~= "<" and not Dialogs.is_video_path(status.source_path) then
        img_src = status.source_path
    end
    local payload = json.object({
        app = "Undithered",
        version = 2,
        workspace_tab = workspace_tab,
        image_source_path = img_src,
        image_config = canon_cfg,
        nle = canon_nle,
    })
    local enc_ok, encoded = pcall(json.encode, payload)
    if not enc_ok or not encoded then
        notify("save project encode failed: " .. tostring(encoded), true)
        return false
    end

    -- Step 3: Atomic write to sibling temp file, verify write, then rename into place!
    local tmp_path = path .. ".tmp." .. tostring(math.floor(os.clock() * 1000000))
    local f, err = io.open(tmp_path, "wb")
    if not f then
        notify("save project failed: " .. tostring(err), true)
        return false
    end
    local w_ok, w_err = f:write(encoded)
    f:flush()
    f:close()
    if not w_ok then
        pcall(os.remove, tmp_path)
        notify("save project write failed: " .. tostring(w_err), true)
        return false
    end
    local ren_ok, ren_err = os.rename(tmp_path, path)
    if not ren_ok then
        pcall(os.remove, tmp_path)
        notify("save project rename failed: " .. tostring(ren_err), true)
        return false
    end
    nle = canon_nle
    config = canon_cfg
    project_io.path = path
    notify("saved project: " .. (path:match("[^/]+$") or path))
    return true
end

local function load_project(path)
    local p, dlg_err = path, nil
    if not p then
        p, dlg_err = Dialogs.open_file("Open Undithered Project", "Undithered Project", "*.undither")
        if dlg_err then notify(dlg_err, true); return false end
    end
    if not p then return false end
    local f, ferr = io.open(p, "rb")
    if not f then notify("cannot read project file: " .. tostring(ferr), true); return false end
    local raw = f:read("*a"); f:close()
    local ok, data = pcall(json.decode, raw)
    if not ok or type(data) ~= "table" or type(data.nle) ~= "table" then
        notify("invalid .undither project file" .. (not ok and (": " .. tostring(data)) or ""), true)
        return false
    end

    -- Transactional load: snapshot live backend state BEFORE applying candidate so any failure leaves current document untouched!
    local prev_nle = engine:get_nle()
    local prev_cfg = engine:get_config()
    local prev_ws = workspace_tab
    local prev_path = project_io.path

    -- Validate candidate config & NLE against Rust BEFORE mutating Lua UI state!
    if data.image_config ~= nil then
        local cok, cerr = engine:set_config(data.image_config)
        if not cok then
            if prev_cfg then engine:set_config(prev_cfg) end
            backend_error = "Project config rejected: " .. tostring(cerr)
            notify(backend_error, true)
            return false
        end
    end
    local nok, nerr = engine:set_nle(data.nle)
    if not nok then
        if prev_cfg then engine:set_config(prev_cfg) end
        if prev_nle then engine:set_nle(prev_nle) end
        backend_error = "Project NLE rejected: " .. tostring(nerr)
        notify(backend_error, true)
        return false
    end

    -- Commit succeeded in Rust! Now stage media & workspace cleanly.
    video.playing = false
    backend_error = nil
    local missing_media_warn = nil
    if data.image_source_path and data.image_source_path ~= "" then
        if not engine:load_image(data.image_source_path) then
            missing_media_warn = "missing image: " .. (data.image_source_path:match("[^/]+$") or data.image_source_path)
        end
    end
    workspace_tab = (data.workspace_tab == "video") and "video" or "image"
    engine:set_workspace_mode(workspace_tab == "video")
    config = engine:get_config()
    nle = engine:get_nle()
    status = engine:get_status()
    eval_config = engine:get_evaluated_config() or config
    project_io.path = p
    Timeline.state.selected_track_idx = 1
    Timeline.state.selected_clip_id = (nle.tracks and nle.tracks[1] and nle.tracks[1].clips and nle.tracks[1].clips[1]) and nle.tracks[1].clips[1].id or nil
    Timeline.state.selected_fx_id = (nle.effect_layers and nle.effect_layers[1]) and nle.effect_layers[1].id or nil
    selected_fx.video = Timeline.state.selected_fx_id
    selected_fx.image = (nle.image_effect_layers and nle.image_effect_layers[1]) and nle.image_effect_layers[1].id or nil
    Timeline.state.scroll_x = 0
    if workspace_tab == "video" then fit_timeline_to_content() end
    view.fit_needed = true
    dirty_histogram = true
    dirty_nle_sync = false
    dirty_render = false
    if missing_media_warn then
        notify("opened (warn: " .. missing_media_warn .. ")", true)
    else
        notify("opened project: " .. (p:match("[^/]+$") or p))
    end
    return true
end

local function create_new_project()
    local np = new_proj_ui
    video.playing = false
    local is_vid = (np.mode == "video")
    engine:reset_project(np.width, np.height, np.fps, is_vid)
    workspace_tab = is_vid and "video" or "image"
    config = deep_copy(default_dither_template or engine:get_config())
    nle = engine:get_nle()
    project_io.path = nil
    Timeline.state.selected_track_idx = 1
    Timeline.state.selected_clip_id = nil
    Timeline.state.selected_fx_id = nil
    Timeline.state.scroll_x = 0

    -- Apply optional starter look cleanly
    local preset_cfg = nil
    if np.look == "noir_statue_1bit" or np.look == "gameboy" then
        local pid = (np.look == "noir_statue_1bit") and "noir_statue_1bit" or "gameboy_pocket"
        for _, pr in ipairs(catalog.presets) do
            if pr.id == pid then preset_cfg = deep_copy(pr.config); break end
        end
    end
    if is_vid then
        if preset_cfg then
            add_new_fx_layer("Dither", preset_cfg, true)
        elseif np.look == "vhs" then
            add_new_fx_layer("VhsWarp", nil, true)
            add_new_fx_layer("CrtScanlines", nil, true)
        end
        active_panel = "project"
    else
        if preset_cfg then config = preset_cfg end
        active_panel = "dither"
    end
    dirty_nle_sync = true
    dirty_render = true
    sync_and_render()
    view.fit_needed = true
    notify(string.format("new %s project (%dx%d @ %gfps)", workspace_tab, np.width, np.height, np.fps))
end

local function top_area_height()
    local _, wh = love.graphics.getDimensions()
    if workspace_tab == "video" then
        return math.max(260, wh - Timeline.HEIGHT)
    end
    return wh
end

local function canvas_rect()
    local ww, _ = love.graphics.getDimensions()
    local th = top_area_height()
    local x = DRAWER_W + PANEL_W
    return x, 0, math.max(120, ww - x), th
end

local function fit_view()
    if not engine or engine.w <= 0 or engine.h <= 0 then return end
    local _, _, vw, vh = canvas_rect()
    local pad = 42
    local zx = (vw - pad) / engine.w
    local zy = (vh - pad) / engine.h
    view.zoom = math.max(0.05, math.min(zx, zy, 4.0))
    view.pan_x = 0
    view.pan_y = 0
    view.fit_needed = false
end

local function sync_and_render()
    if dirty_nle_sync then
        local ok, err = commit_nle_to_engine()
        if not ok then
            dirty_nle_sync = false -- prevent infinite retry spam every frame; backend_error banner remains visible!
            dirty_render = false
            return false, err
        end
    end
    local ok_cfg, err_cfg = commit_config_to_engine()
    if ok_cfg then
        engine:render()
        status = engine:get_status()
        eval_config = engine:get_evaluated_config() or config
        dirty_histogram = true
        dirty_render = false
        return true, nil
    else
        status = engine:get_status()
        dirty_render = false
        return false, err_cfg
    end
end

local function add_clip_to_track(track_idx_1, path)
    local p, dlg_err = path, nil
    if not p then
        p, dlg_err = Dialogs.open_file("Add Video / Image Clip to Track", "Media Files", "*.mp4 *.mkv *.mov *.webm *.avi *.gif *.png *.jpg *.jpeg *.webp")
        if dlg_err then notify(dlg_err, true); return end
    end
    if not p then return end
    if not commit_nle_to_engine() then return end
    local start_f = cur_frame()
    local had_any_clips = false
    for _, t in ipairs(nle.tracks or {}) do
        if #(t.clips or {}) > 0 then had_any_clips = true; break end
    end
    -- If track is empty, start at 0; else place at playhead
    local tr = nle.tracks and nle.tracks[track_idx_1]
    if tr and #(tr.clips or {}) == 0 then start_f = 0 end
    local cid = engine:nle_add_clip((track_idx_1 or 1) - 1, p, start_f)
    if cid > 0 then
        workspace_tab = "video"
        nle = engine:get_nle()
        status = engine:get_status()
        Timeline.state.selected_track_idx = track_idx_1 or 1
        Timeline.state.selected_clip_id = cid
        if not had_any_clips then fit_timeline_to_content() end
        view.fit_needed = true
        dirty_histogram = true
        notify("added clip to V" .. (track_idx_1 or 1) .. ": " .. (p:match("[^/]+$") or p))
    else
        local err = (engine:get_status() and engine:get_status().last_error) or "failed to add clip"
        backend_error = err
        notify(err, true)
    end
end

local function open_path_auto(path)
    if not path or path == "" then return end
    if Dialogs.is_project_path(path) then
        load_project(path)
    elseif Dialogs.is_palette_path(path) then
        if engine:import_palette(path) then
            config = engine:get_config(); status = engine:get_status(); dirty_histogram = true
            notify("imported palette: " .. path:match("[^/]+$"))
        end
    elseif Dialogs.is_preset_path(path) then
        local f = io.open(path, "r")
        if f then
            local content = f:read("*a"); f:close()
            local parsed = engine:parse_preset_json(content)
            if parsed and parsed.ok and parsed.preset then
                -- Apply strictly to the active workspace without touching the other workspace! (Doc 3 §4.5, P05!)
                apply_preset_record_to_active(parsed.preset, "replace")
            else
                notify("invalid preset json: " .. tostring(parsed and parsed.error), true)
            end
        end
    elseif Dialogs.is_video_path(path) then
        video.playing = false
        if workspace_tab == "video" and nle and nle.tracks and #(nle.tracks[1].clips or {}) > 0 then
            -- Already in Video mode with clips: add onto selected track!
            add_clip_to_track(Timeline.state.selected_track_idx or 1, path)
        else
            if engine:load_video(path, 960) then
                workspace_tab = "video"
                nle = engine:get_nle()
                status = engine:get_status()
                if nle.tracks[1] and nle.tracks[1].clips[1] then
                    Timeline.state.selected_track_idx = 1
                    Timeline.state.selected_clip_id = nle.tracks[1].clips[1].id
                end
                fit_timeline_to_content()
                view.fit_needed = true
                dirty_histogram = true
                notify(string.format("loaded video %dx%d on V1", nle.width, nle.height))
            else
                notify(engine:get_status().last_error or "failed to load video", true)
            end
        end
    else
        if workspace_tab == "video" then
            add_clip_to_track(Timeline.state.selected_track_idx or 1, path)
        else
            video.playing = false
            if engine:load_image(path) then
                status = engine:get_status()
                view.fit_needed = true
                dirty_histogram = true
                notify(string.format("loaded image %dx%d", status.src_w, status.src_h))
            else
                notify(engine:get_status().last_error or "failed to load image", true)
            end
        end
    end
end

local function open_media_dialog()
    if workspace_tab == "video" then
        add_clip_to_track(Timeline.state.selected_track_idx or 1)
    else
        local p, dlg_err = Dialogs.open_file("Upload image", "Images", "*.png *.jpg *.jpeg *.webp *.bmp *.gif")
        if dlg_err then notify(dlg_err, true); return end
        if p then open_path_auto(p) end
    end
end

local function save_image_dialog()
    local p, dlg_err = Dialogs.save_file("Save image", "dithered.png", "Images", "*.png *.jpg *.webp")
    if dlg_err then notify(dlg_err, true); return end
    if p then
        if engine:save_image(p) then notify("saved: " .. (p:match("[^/]+$") or p))
        else notify((engine:get_status() and engine:get_status().last_error) or "save failed", true) end
    end
end

local function start_video_export_flow()
    local fmt = video.export_opts.format
    local out_path, dlg_err
    if fmt == "png_seq" then out_path, dlg_err = Dialogs.select_directory("Select folder for PNG sequence")
    elseif fmt == "gif" then out_path, dlg_err = Dialogs.save_file("Export GIF", "dithered.gif", "GIF", "*.gif")
    elseif fmt == "webp" then out_path, dlg_err = Dialogs.save_file("Export WebP", "dithered.webp", "WebP", "*.webp")
    else out_path, dlg_err = Dialogs.save_file("Export Multi-Track Video", "dithered_nle.mp4", "MP4 Video", "*.mp4") end
    if dlg_err then notify(dlg_err, true); return end
    if not out_path then return end

    if not commit_nle_to_engine() then return end
    if not commit_config_to_engine() then return end
    if engine:nle_start_export({
        output_path = out_path,
        format = fmt,
        crf = video.export_opts.crf,
        keep_audio = video.export_opts.keep_audio,
        scale_width = video.export_opts.scale_width,
        export_width = video.export_opts.export_width,
        export_height = video.export_opts.export_height,
        export_fps = video.export_opts.export_fps,
        start_frame = video.export_opts.start_frame,
        end_frame = video.export_opts.end_frame,
    }) then
        active_panel = "export"
        notify("rendering multi-track video (" .. fmt .. ")...")
    else
        notify((engine:get_status() and engine:get_status().last_error) or "export failed", true)
    end
end

local function find_algo_info(id)
    for _, a in ipairs(catalog.algorithms) do if a.id == id then return a end end
    return catalog.algorithms[1]
end

local function cycle_algorithm(delta)
    engine:push_undo("cycle algorithm")
    local target = active_dither_cfg(true)
    local cur = target.dither.algorithm
    local idx = 1
    for i, a in ipairs(catalog.algorithms) do if a.id == cur then idx = i break end end
    idx = ((idx - 1 + delta) % #catalog.algorithms) + 1
    target.dither.algorithm = catalog.algorithms[idx].id
    if target.dither.algorithm == "SpectralPhosphor" and not target.dither.spectral then
        target.dither.spectral = Inspector.default_spectral_settings()
    end
    active_preset_id = nil
    mark_dither_dirty()
    notify("algorithm: " .. catalog.algorithms[idx].name:lower())
end

local function do_undo()
    local lbl = engine:undo()
    if lbl ~= "" then
        config = engine:get_config()
        nle = engine:get_nle()
        status = engine:get_status()
        dirty_histogram = true
        notify("undo: " .. lbl)
    else
        notify("nothing to undo")
    end
end

local function do_redo()
    local lbl = engine:redo()
    if lbl ~= "" then
        config = engine:get_config()
        nle = engine:get_nle()
        status = engine:get_status()
        dirty_histogram = true
        notify("redo: " .. lbl)
    else
        notify("nothing to redo")
    end
end

-- ---------------------------------------------------------------------------
-- Love2D Lifecycle
-- ---------------------------------------------------------------------------

function love.load(args)
    UI.init()
    checker_img = make_checkerboard()
    checker_quad = love.graphics.newQuad(0, 0, 16, 16, 16, 16)
    engine = Bridge.new()
    catalog = engine:get_catalog()
    config = engine:get_config()
    default_dither_template = deep_copy(config)
    nle = engine:get_nle()
    eval_config = engine:get_evaluated_config() or config
    status = engine:get_status()
    histogram = engine:get_histogram()
    if nle.effect_layers and nle.effect_layers[1] then
        Timeline.state.selected_fx_id = nle.effect_layers[1].id
    end
    view.fit_needed = true

    if args and args[1] == "--gallery" then
        dither_gallery = true
        algo_category = "All"
    elseif args and args[1] == "--preset-lab" then
        preset_lab_open = true
        PresetLab.reload(engine)
    elseif args and args[1] == "--layers" then
        active_panel = "layers"
    elseif args and args[1] == "--video" then
        switch_workspace("video")
    elseif args and args[1] and args[1] ~= "" then
        open_path_auto(args[1])
    else
        notify("undithered ready · " .. #catalog.algorithms .. " algos · " .. #(catalog.effect_schemas or {}) .. " fx layers")
    end
end

function love.quit()
    if engine then engine:destroy() end
end

function love.filedropped(file)
    open_path_auto(file:getFilename())
end

function love.resize()
    view.fit_needed = true
end

function love.wheelmoved(wx, wy)
    local mx, my = love.mouse.getPosition()
    local ww, wh = love.graphics.getDimensions()
    local th = top_area_height()

    if preset_lab_open and mx >= DRAWER_W then
        PresetLab.on_wheel(wy)
        return
    end

    if dither_gallery and mx >= DRAWER_W then
        gallery.scroll = math.max(0, math.min(gallery.max_scroll, gallery.scroll - wy * 56))
        return
    end

    if workspace_tab == "video" and my >= th then
        Timeline.on_wheel(wx, wy, mx, my, 0, th, ww, wh - th)
        return
    end

    if mx >= DRAWER_W and mx <= DRAWER_W + PANEL_W and my < th then
        local ab = algo_box_rect
        local pb = pal_box_rect
        if active_panel == "dither" and groups.algo_list and mx >= ab.x and mx <= ab.x + ab.w and my >= ab.y and my <= ab.y + ab.h then
            algo_list_scroll = math.max(0, algo_list_scroll - wy * 30)
        elseif active_panel == "palette" and active_dither_cfg(false).palette.source == "Preset" and groups.pal_list and mx >= pb.x and mx <= pb.x + pb.w and my >= pb.y and my <= pb.y + pb.h then
            palette_list_scroll = math.max(0, palette_list_scroll - wy * 34)
        else
            local body_h = th - UPLOAD_H - FOOTER_H
            local max_s = math.max(0, (panel_content_h[active_panel] or 600) - body_h)
            panel_scroll[active_panel] = math.max(0, math.min(max_s, panel_scroll[active_panel] - wy * 38))
        end
    elseif mx > DRAWER_W + PANEL_W and my < th then
        local vx, vy, vw, vh = canvas_rect()
        local cx = vx + vw * 0.5 + view.pan_x
        local cy = vy + vh * 0.5 + view.pan_y
        local factor = wy > 0 and 1.15 or (1 / 1.15)
        local new_zoom = math.max(0.05, math.min(24.0, view.zoom * factor))
        local ratio = new_zoom / view.zoom
        view.pan_x = view.pan_x - (mx - cx) * (ratio - 1)
        view.pan_y = view.pan_y - (my - cy) * (ratio - 1)
        view.zoom = new_zoom
    end
end

function love.mousepressed(x, y, button)
    UI.on_mousepressed(x, y, button)
    local vx, vy, vw, vh = canvas_rect()
    if button == 2 or button == 3 or (button == 1 and love.keyboard.isDown("lalt")) then
        if x >= vx and y >= vy and y <= vy + vh then view.dragging_pan = true end
    elseif button == 1 and view.split_compare and x >= vx and y >= vy and y <= vy + vh then
        local split_x = vx + vw * view.split_pos
        if math.abs(x - split_x) < 16 then view.dragging_split = true end
    end
end

function love.mousereleased(x, y, button)
    UI.on_mousereleased(x, y, button)
    Timeline.on_mousereleased()
    if button == 1 then view.dragging_split = false end
    view.dragging_pan = false
end

function love.mousemoved(x, y, dx, dy)
    if view.dragging_pan then
        view.pan_x = view.pan_x + dx
        view.pan_y = view.pan_y + dy
    elseif view.dragging_split then
        local vx, _, vw, _ = canvas_rect()
        view.split_pos = math.max(0.02, math.min(0.98, (x - vx) / math.max(1, vw)))
    end
end

local function do_split_selected_clip()
    if workspace_tab ~= "video" then return end
    local ti = Timeline.state.selected_track_idx or 1
    local cid = Timeline.state.selected_clip_id
    if not cid and nle.tracks[ti] and nle.tracks[ti].clips[1] then
        cid = nle.tracks[ti].clips[1].id
    end
    if not cid then notify("select a clip to split", true); return end
    if not commit_nle_to_engine() then return end
    local nid = engine:nle_split_clip(ti - 1, cid, cur_frame())
    if nid > 0 then
        nle = engine:get_nle()
        Timeline.state.selected_clip_id = nid
        status = engine:get_status()
        notify("split clip at frame " .. cur_frame())
    else
        notify("move playhead inside selected clip to split", true)
    end
end

local function video_total_frames()
    return math.max(1, (status and status.nle_total_frames) or 150)
end

local function safe_seek(f)
    local target = math.max(0, math.min(video_total_frames() - 1, math.floor(f + 0.5)))
    if target == cur_frame() then return end
    if engine:seek_video_frame(target) then
        status = engine:get_status()
        dirty_histogram = true
    end
end

local function do_delete_track(ti)
    if workspace_tab ~= "video" then return end
    if not nle or not nle.tracks or #nle.tracks <= 1 then
        notify("cannot delete the last video track", true)
        return
    end
    local idx = math.max(1, math.min(#nle.tracks, ti or #nle.tracks))
    if not commit_nle_to_engine() then return end
    if engine:nle_delete_track(idx - 1) then
        nle = engine:get_nle()
        status = engine:get_status()
        Timeline.state.selected_track_idx = math.min(idx, #nle.tracks)
        Timeline.state.selected_clip_id = nil
        dirty_histogram = true
        notify("deleted video track V" .. idx)
    else
        notify("could not delete track", true)
    end
end

local function do_delete_selected_clip(ripple)
    if workspace_tab ~= "video" then return end
    local ti = Timeline.state.selected_track_idx or 1
    local cid = Timeline.state.selected_clip_id
    if not cid then notify("select a clip to delete", true); return end
    if not commit_nle_to_engine() then return end
    if engine:nle_delete_clip(ti - 1, cid, ripple) then
        nle = engine:get_nle()
        Timeline.state.selected_clip_id = nil
        status = engine:get_status()
        notify(ripple and "ripple-deleted clip" or "deleted clip")
    end
end

function love.keypressed(key)
    local ctrl = love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl")
    local shift = love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")
    if ctrl and key == "n" then active_panel = "new_proj"; panel_scroll.new_proj = 0
    elseif ctrl and shift and key == "z" then do_redo()
    elseif ctrl and key == "y" then do_redo()
    elseif ctrl and key == "z" then do_undo()
    elseif ctrl and shift and key == "o" then load_project()
    elseif ctrl and shift and key == "s" then save_project(true)
    elseif ctrl and key == "o" then open_media_dialog()
    elseif ctrl and key == "s" then
        if workspace_tab == "video" then save_project(false) else save_image_dialog() end
    elseif ctrl and key == "1" then switch_workspace("image")
    elseif ctrl and key == "2" then switch_workspace("video")
    elseif ctrl and key == "3" then dither_gallery = false; preset_lab_open = true; PresetLab.reload(engine)
    elseif key == "f" then fit_view()
    elseif key == "1" then view.zoom = 1.0; view.pan_x = 0; view.pan_y = 0; notify("zoom: 1:1 (100%)")
    elseif key == "b" then
        local order = { "checker", "dark", "black", "white" }
        for i, v in ipairs(order) do
            if view.backdrop == v then view.backdrop = order[(i % #order) + 1]; break end
        end
        notify("backdrop: " .. view.backdrop)
    elseif key == "c" then view.split_compare = not view.split_compare
    elseif key == "h" then view.show_histogram = not view.show_histogram; if view.show_histogram then dirty_histogram = true end
    elseif shift and key == "s" then
        scope_kind_idx = (scope_kind_idx + 1) % 4
        view.show_histogram = true
        dirty_histogram = true
        local snames = { [0] = "Histogram", [1] = "Luma Waveform", [2] = "RGB Parade", [3] = "Vectorscope" }
        notify("scope: " .. snames[scope_kind_idx])
    elseif key == "i" and workspace_tab == "video" then
        nle.work_in = cur_frame(); dirty_nle_sync = true; notify("work in = " .. cur_frame())
    elseif key == "o" and workspace_tab == "video" then
        nle.work_out = cur_frame() + 1; dirty_nle_sync = true; notify("work out = " .. (cur_frame() + 1))
    elseif key == "m" and workspace_tab == "video" then
        nle.markers = nle.markers or {}
        local mid = (nle.next_id or 100) + 1; nle.next_id = mid + 1
        nle.markers[#nle.markers + 1] = { id = mid, frame = cur_frame(), name = "M" .. #nle.markers + 1, color = { 235, 190, 50 }, duration = 0 }
        dirty_nle_sync = true; notify("added marker @" .. cur_frame())
    elseif key == "p" then preset_lab_open = false; active_panel = "presets"; panel_scroll.presets = 0
    elseif key == "l" then preset_lab_open = false; active_panel = "layers"; panel_scroll.layers = 0
    elseif key == "s" and workspace_tab == "video" then do_split_selected_clip()
    elseif (key == "delete" or key == "backspace") and workspace_tab == "video" then do_delete_selected_clip(false)
    elseif key == "[" then cycle_algorithm(-1)
    elseif key == "]" then cycle_algorithm(1)
    elseif key == "k" then kf_ui.auto_key = not kf_ui.auto_key; notify(kf_ui.auto_key and "auto-keyframe ON" or "auto-keyframe OFF")
    elseif key == "space" and workspace_tab == "video" then video.playing = not video.playing
    elseif key == "," and workspace_tab == "video" then
        video.playing = false
        safe_seek(cur_frame() - 1)
    elseif key == "." and workspace_tab == "video" then
        video.playing = false
        safe_seek(cur_frame() + 1)
    elseif key == "=" or key == "+" then view.zoom = math.min(24.0, view.zoom * 1.25)
    elseif key == "-" then view.zoom = math.max(0.05, view.zoom / 1.25)
    end
end

function love.update(dt)
    if toast.timer > 0 then toast.timer = math.max(0, toast.timer - dt) end
    if view.fit_needed then fit_view() end
    if dirty_render or dirty_nle_sync then sync_and_render() end
    if dirty_histogram and view.show_histogram then
        histogram = engine:get_histogram()
        engine:render_scope(scope_kind_idx, 224, 112)
        dirty_histogram = false
    end
    export_queue_poll_t = export_queue_poll_t + dt
    if export_queue_poll_t >= 0.25 and (active_panel == "export" or #export_queue_list > 0) then
        export_queue_poll_t = 0
        export_queue_list = engine:get_export_queue()
    end

    if video.playing and workspace_tab == "video" and status then
        local fps = math.max(1, status.nle_fps or 30)
        local total_f = video_total_frames()
        local loop_start = 0
        local loop_end = total_f
        if nle and nle.loop_work_area and nle.work_in ~= nil and nle.work_out ~= nil and nle.work_out > nle.work_in then
            loop_start = math.max(0, math.min(total_f - 1, nle.work_in))
            loop_end = math.max(loop_start + 1, math.min(total_f, nle.work_out))
        end
        local span = math.max(1, loop_end - loop_start)
        video.accum = video.accum + math.min(dt, 0.25)
        local step = 1.0 / fps
        if video.accum >= step then
            local adv = math.floor(video.accum / step)
            video.accum = video.accum - adv * step
            local cf = cur_frame()
            if cf < loop_start or cf >= loop_end then
                safe_seek(loop_start)
            else
                local next_f = loop_start + (((cf - loop_start) + adv) % span)
                safe_seek(next_f)
            end
        end
    end

    local prev_active = video.export_status and video.export_status.active
    video.export_status = engine:get_video_export_status()
    if prev_active and video.export_status and video.export_status.done then
        if video.export_status.error ~= "" then notify("export error: " .. video.export_status.error, true)
        elseif video.export_status.cancelled then notify("export cancelled")
        else notify("exported: " .. video.export_status.output_path:match("[^/]+$")) end
    end
end

-- ---------------------------------------------------------------------------
-- Reusable Inline Color Editor
-- ---------------------------------------------------------------------------

local function draw_rgb_and_chips(prefix, rgb, x, y, w)
    local cy = y
    local changed = false
    local hex_str = string.format("#%02X%02X%02X", rgb[1], rgb[2], rgb[3])
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text)
    love.graphics.print("edit " .. hex_str, x, cy + 3)
    love.graphics.setColor(rgb[1] / 255, rgb[2] / 255, rgb[3] / 255, 1)
    love.graphics.rectangle("fill", x + w - 46, cy, 46, 16)
    UI.dotted_rect(x + w - 46, cy, 46, 16)
    cy = cy + 20

    local chip_w = math.floor((w - 18) / 10)
    for i, ch in ipairs(QUICK_CHIPS) do
        if UI.color_swatch(prefix .. "_chip_" .. i, ch[2], x + (i - 1) * (chip_w + 2), cy, chip_w, 16, false) then
            rgb[1], rgb[2], rgb[3] = ch[2][1], ch[2][2], ch[2][3]
            changed = true
        end
    end
    cy = cy + 22

    local r, cr, hr = UI.slider(prefix .. "_r", "red", rgb[1], 0, 255, x, cy, w, { int = true })
    if cr then rgb[1] = r; changed = true end; cy = cy + hr
    local g, cg, hg = UI.slider(prefix .. "_g", "green", rgb[2], 0, 255, x, cy, w, { int = true })
    if cg then rgb[2] = g; changed = true end; cy = cy + hg
    local b, cb, hb = UI.slider(prefix .. "_b", "blue", rgb[3], 0, 255, x, cy, w, { int = true })
    if cb then rgb[3] = b; changed = true end; cy = cy + hb
    return changed, cy - y
end

local function draw_inline_dither_colors(x, y, w)
    local cy = y
    local colors = get_active_colors()

    local b4 = math.floor((w - 9) / 4)
    if UI.button("qc_bw", "B&W", x, cy, b4, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        set_quick_colors({ { 0, 0, 0 }, { 255, 255, 255 } }, "black & white (1-bit)", true)
    end
    if UI.button("qc_rb", "Red/Blu", x + (b4 + 3), cy, b4, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        set_quick_colors({ { 18, 42, 168 }, { 236, 30, 50 } }, "red & blue only", true)
    end
    if UI.button("qc_bwr", "B/W/Red", x + (b4 + 3) * 2, cy, b4, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        set_quick_colors({ { 8, 8, 10 }, { 218, 28, 52 }, { 248, 246, 240 } }, "black / white / red", false)
    end
    if UI.button("qc_pal", "More...", x + (b4 + 3) * 3, cy, w - (b4 + 3) * 3, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        active_panel = "palette"; panel_scroll.palette = 0
    end
    cy = cy + 30

    local count = math.min(#colors, 16)
    local cols = math.min(math.max(count, 2), 8)
    local gap = 4
    local sw = math.floor((w - gap * (cols - 1)) / cols)
    local sh = (count <= 4) and 22 or 17
    for i = 1, count do
        local r0 = math.floor((i - 1) / cols)
        local c0 = (i - 1) % cols
        local sel = (pal_ui.editing_inline and pal_ui.selected_swatch == i)
        if UI.color_swatch("qsw_" .. i, colors[i], x + c0 * (sw + gap), cy + r0 * (sh + gap), sw, sh, sel) then
            promote_to_custom_colors()
            if pal_ui.editing_inline and pal_ui.selected_swatch == i then pal_ui.editing_inline = false
            else pal_ui.selected_swatch = i; pal_ui.editing_inline = true end
        end
    end
    local rows = math.max(1, math.ceil(count / cols))
    cy = cy + rows * (sh + gap) + 6

    local b3 = math.floor((w - 8) / 3)
    if UI.button("qsw_add", "+ color", x, cy, b3, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        promote_to_custom_colors()
        local ac = active_dither_cfg(true)
        ac.palette.custom_colors[#ac.palette.custom_colors + 1] = { 236, 30, 50 }
        pal_ui.selected_swatch = #ac.palette.custom_colors
        pal_ui.editing_inline = true
        mark_dither_dirty()
    end
    if UI.button("qsw_del", "- color", x + b3 + 4, cy, b3, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        promote_to_custom_colors()
        local ac = active_dither_cfg(true)
        if #ac.palette.custom_colors > 2 then
            table.remove(ac.palette.custom_colors, math.min(pal_ui.selected_swatch, #ac.palette.custom_colors))
            pal_ui.selected_swatch = math.max(1, math.min(pal_ui.selected_swatch, #ac.palette.custom_colors))
            mark_dither_dirty()
        end
    end
    if UI.button("qsw_swap", "invert", x + (b3 + 4) * 2, cy, w - (b3 + 4) * 2, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        promote_to_custom_colors()
        local cc = active_dither_cfg(true).palette.custom_colors
        for i = 1, math.floor(#cc / 2) do cc[i], cc[#cc - i + 1] = cc[#cc - i + 1], cc[i] end
        mark_dither_dirty()
    end
    cy = cy + 28

    local ac_now = active_dither_cfg(false)
    if pal_ui.editing_inline and ac_now.palette.source == "Custom" and ac_now.palette.custom_colors[pal_ui.selected_swatch] then
        local chg, eh = draw_rgb_and_chips("qrgb", ac_now.palette.custom_colors[pal_ui.selected_swatch], x, cy, w)
        if chg then
            -- If user edited preview template in Video mode before a Dither layer existed, clone it into a new layer
            local target = active_dither_cfg(true)
            if target ~= ac_now then
                target.palette = deep_copy(ac_now.palette)
                default_dither_template = deep_copy(config)
            end
            active_preset_id = nil
            mark_dither_dirty()
        end
        cy = cy + eh
    end
    return cy - y
end

-- ---------------------------------------------------------------------------
-- Column 1: Left Navigation Drawer — Brand, New/Open/Save, DITHER on top of [IMAGE] | [VIDEO]
-- ---------------------------------------------------------------------------

local function draw_drawer(th)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", 0, 0, DRAWER_W, th)

    local x = 14
    local w = DRAWER_W - 28
    local cy = 12

    local _, h0 = UI.drawer_link("nav_home", "UNDITHERED", true, x, cy, w, { font = UI.fonts.title })
    cy = cy + h0 + 6

    -- File actions: New / Open / Save + Undo / Redo
    local fb3 = math.floor((w - 8) / 3)
    if UI.button("proj_new", "New", x, cy, fb3, 24, { active = active_panel == "new_proj", ghost = active_panel ~= "new_proj", align = "center", font = UI.fonts.xs }) then
        preset_lab_open = false; dither_gallery = false; active_panel = "new_proj"; panel_scroll.new_proj = 0
    end
    if UI.button("proj_open", "Open", x + fb3 + 4, cy, fb3, 24, { ghost = true, align = "center", font = UI.fonts.xs }) then
        load_project()
    end
    if UI.button("proj_save", "Save", x + (fb3 + 4) * 2, cy, w - (fb3 + 4) * 2, 24, { ghost = true, align = "center", font = UI.fonts.xs }) then
        save_project(false)
    end
    cy = cy + 28
    local u2 = math.floor((w - 4) * 0.5)
    if UI.button("proj_undo", "Undo", x, cy, u2, 22, { ghost = true, active = status and status.can_undo, align = "center", font = UI.fonts.xs }) then
        do_undo()
    end
    if UI.button("proj_redo", "Redo", x + u2 + 4, cy, w - u2 - 4, 22, { ghost = true, active = status and status.can_redo, align = "center", font = UI.fonts.xs }) then
        do_redo()
    end
    cy = cy + 28

    -- Separate DITHER tab on top of [ IMAGE ] | [ VIDEO ] | [ PRESET LAB ] | [ EXPORT Q ]
    local dither_lbl = (workspace_tab == "video")
        and (find_active_dither_layer() and "DITHER  [ON]" or "DITHER  [+LAYER]")
        or "DITHER GALLERY"
    if UI.button("ws_dither", dither_lbl, x, cy, w, 26, { primary = dither_gallery, align = "center", font = UI.fonts.sm }) then
        preset_lab_open = false
        dither_gallery = not dither_gallery
        if dither_gallery then
            algo_category = "All"
            gallery.scroll = 0
        else
            active_panel = "dither"
            panel_scroll.dither = 0
        end
    end
    cy = cy + 30

    local tab_w = math.floor((w - 4) * 0.5)
    if UI.button("ws_img", "IMAGE", x, cy, tab_w, 26, { primary = (not dither_gallery and not preset_lab_open and workspace_tab == "image"), align = "center", font = UI.fonts.xs }) then
        switch_workspace("image")
    end
    if UI.button("ws_vid", "VIDEO", x + tab_w + 4, cy, w - tab_w - 4, 26, { primary = (not dither_gallery and not preset_lab_open and workspace_tab == "video"), align = "center", font = UI.fonts.xs }) then
        switch_workspace("video")
    end
    cy = cy + 30
    if UI.button("ws_plab", "PRESET LAB", x, cy, tab_w, 24, { primary = preset_lab_open, ghost = not preset_lab_open, align = "center", font = UI.fonts.xs }) then
        dither_gallery = false
        preset_lab_open = not preset_lab_open
        if preset_lab_open then PresetLab.reload(engine) end
    end
    if UI.button("ws_expq", "EXPORT Q", x + tab_w + 4, cy, w - tab_w - 4, 24, { active = (not preset_lab_open and active_panel == "export"), ghost = (preset_lab_open or active_panel ~= "export"), align = "center", font = UI.fonts.xs }) then
        dither_gallery = false; preset_lab_open = false; active_panel = "export"; panel_scroll.export = 0
        export_queue_list = engine:get_export_queue()
    end
    cy = cy + 30
    UI.dotted_hline(x, cy - 3, w)

    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print("/DITHERING", x, cy)
    cy = cy + 19

    local counts = { All = 0, Ordered = 0, Diffusion = 0, Artistic = 0, Signal = 0 }
    for _, a in ipairs(catalog.algorithms or {}) do
        counts.All = counts.All + 1
        if counts[a.category] ~= nil then counts[a.category] = counts[a.category] + 1 end
    end
    for _, item in ipairs({
        { id = "Ordered",   label = "ordered & blue noise", count = tostring(counts.Ordered) },
        { id = "Diffusion", label = "error diffusion",      count = tostring(counts.Diffusion) },
        { id = "Artistic",  label = "halftone & print",     count = tostring(counts.Artistic) },
        { id = "Signal",    label = "signal & phosphor",    count = tostring(counts.Signal) },
        { id = "All",       label = "all algorithms",       count = tostring(counts.All) },
    }) do
        local is_act = ((active_panel == "dither" or dither_gallery) and algo_category == item.id)
        local clk, lh = UI.drawer_link("nav_eff_" .. item.id, item.label, is_act, x + 6, cy, w - 6, { font = UI.fonts.sm, h = 24, badge = item.count })
        if clk then
            active_panel = "dither"; algo_category = item.id; algo_list_scroll = 0; gallery.scroll = 0
        end
        cy = cy + lh
    end

    cy = cy + 10
    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print("/STUDIO", x, cy)
    cy = cy + 20

    local cur_stack = active_fx_stack()
    local fx_cnt = #(cur_stack or {})
    local studio_items = {}
    -- EXPOSE FX Layers & Masks in BOTH Image AND Video workspaces! (Doc 3 §3.2, A4 FIXED!)
    studio_items[#studio_items + 1] = {
        id = "layers",
        label = (workspace_tab == "video") and "fx layers & kf" or "layers & fx stack",
        badge = tostring(fx_cnt),
    }
    if workspace_tab == "video" then
        studio_items[#studio_items + 1] = { id = "clip",    label = "clip & transitions" }
        studio_items[#studio_items + 1] = { id = "project", label = "res & framerate",   badge = string.format("%gp", nle.height or 1080) }
    end
    studio_items[#studio_items + 1] = { id = "palette", label = "colors & palette" }
    studio_items[#studio_items + 1] = { id = "adjust",  label = "pre-adjust" }
    studio_items[#studio_items + 1] = { id = "presets", label = "presets",           badge = tostring(#catalog.presets) }
    studio_items[#studio_items + 1] = { id = "export",  label = "export & queue" }

    for _, item in ipairs(studio_items) do
        local is_act = (not dither_gallery and not preset_lab_open and active_panel == item.id)
        local clk, lh = UI.drawer_link("nav_mod_" .. item.id, item.label, is_act, x + 6, cy, w - 6, { font = UI.fonts.sm, h = 23, badge = item.badge })
        if clk then dither_gallery = false; preset_lab_open = false; active_panel = item.id; panel_scroll[item.id] = 0 end
        cy = cy + lh
    end

    -- Bottom `/VIEW` footer inside drawer
    local fy = th - 126
    if fy > cy + 8 then
        UI.dotted_hline(x, fy - 6, w)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print("/VIEW", x, fy)
        fy = fy + 16

        local c1, h1 = UI.drawer_link("ft_cmp", "split compare", view.split_compare, x, fy, w, { font = UI.fonts.xs, h = 21, badge = "C" })
        if c1 then view.split_compare = not view.split_compare end; fy = fy + h1
        local c2, h2 = UI.drawer_link("ft_hist", "histogram", view.show_histogram, x, fy, w, { font = UI.fonts.xs, h = 21, badge = "H" })
        if c2 then view.show_histogram = not view.show_histogram; if view.show_histogram then dirty_histogram = true end end; fy = fy + h2
        local c3, h3 = UI.drawer_link("ft_fit", "fit / 1:1 zoom", math.abs(view.zoom - 1.0) < 0.02, x, fy, w, { font = UI.fonts.xs, h = 21, badge = "1/F" })
        if c3 then
            if math.abs(view.zoom - 1.0) < 0.02 then fit_view() else view.zoom = 1.0; view.pan_x = 0; view.pan_y = 0 end
        end
        fy = fy + h3
        local c4, h4 = UI.drawer_link("ft_bg", "backdrop: " .. view.backdrop, view.backdrop ~= "checker", x, fy, w, { font = UI.fonts.xs, h = 21, badge = "B" })
        if c4 then
            local order = { "checker", "dark", "black", "white" }
            for i, v in ipairs(order) do
                if view.backdrop == v then view.backdrop = order[(i % #order) + 1]; break end
            end
        end
        fy = fy + h4 + 4
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print("UNDITHERED STUDIO", x, fy)
    end
end

-- ---------------------------------------------------------------------------
-- Column 2 Panels
-- ---------------------------------------------------------------------------

local function draw_dither_panel(x, y, w)
    local cy = y
    local ac, active_layer = active_dither_cfg(false)

    -- In Video Mode, make the Dither-as-Timeline-Layer link explicit & easy to manage!
    if workspace_tab == "video" then
        UI.set_color(UI.theme.surface)
        local bh = active_layer and 54 or 58
        love.graphics.rectangle("fill", x, cy, w, bh)
        UI.dotted_rect(x, cy, w, bh, active_layer and UI.theme.kf_active or UI.theme.border_dotted)
        love.graphics.setFont(UI.fonts.xs)
        if active_layer then
            UI.set_color(UI.theme.kf_active)
            love.graphics.print("VIDEO DITHER LAYER: " .. active_layer.name:upper(), x + 8, cy + 6)
            local bw = math.floor((w - 20) * 0.5)
            if UI.button("vd_new", "+ new dither layer", x + 8, cy + 25, bw, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                add_new_fx_layer("Dither", default_dither_template, true)
                ac, active_layer = active_dither_cfg(false)
            end
            if UI.button("vd_rem", "remove layer", x + 12 + bw, cy + 25, bw, 22, { ghost = true, danger = UI.in_rect(x + 12 + bw, cy + 25, bw, 22), font = UI.fonts.xs, align = "center" }) then
                for i, l in ipairs(nle.effect_layers or {}) do
                    if l.id == active_layer.id then table.remove(nle.effect_layers, i); break end
                end
                Timeline.state.selected_fx_id = nle.effect_layers[1] and nle.effect_layers[1].id or nil
                dirty_nle_sync = true; dirty_render = true
                notify("removed dither layer — video clean")
                return cy + bh + 12 - y
            end
        else
            UI.set_color(UI.theme.text_dim)
            love.graphics.print("video is undithered (no dither layer yet)", x + 8, cy + 6)
            if UI.button("vd_add", "+ add dither layer to timeline", x + 8, cy + 26, w - 16, 24, { primary = true, font = UI.fonts.xs, align = "center" }) then
                ensure_video_dither_layer()
                dirty_nle_sync = true; dirty_render = true
                ac, active_layer = active_dither_cfg(false)
            end
        end
        cy = cy + bh + 10
    end

    local d = ac.dither
    local algo_info = find_algo_info(d.algorithm)

    local exp0, gh0 = UI.group_header("grp_qcol", "dither colors", groups.quick_col, x, cy, w)
    groups.quick_col = exp0; cy = cy + gh0
    if groups.quick_col then cy = cy + draw_inline_dither_colors(x, cy, w) + 4 end

    local exp1, gh1 = UI.group_header("grp_algo", "algorithm (" .. algo_category .. ")", groups.algo_list, x, cy, w)
    groups.algo_list = exp1; cy = cy + gh1
    if groups.algo_list then
        local filtered = {}
        for _, a in ipairs(catalog.algorithms) do
            if algo_category == "All" or a.category == algo_category then filtered[#filtered + 1] = a end
        end
        local list_h = 192
        local item_h = 25
        local max_s = math.max(0, #filtered * item_h - list_h + 8)
        algo_list_scroll = math.max(0, math.min(max_s, algo_list_scroll))

        algo_box_rect = { x = x, y = cy, w = w, h = list_h }
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", x, cy, w, list_h)
        UI.dotted_rect(x, cy, w, list_h)

        local prev_c = UI.clip_rect
        UI.set_clip(x + 2, cy + 2, w - 4, list_h - 4)
        local iy = cy + 4 - algo_list_scroll
        for _, a in ipairs(filtered) do
            if iy + item_h >= cy and iy <= cy + list_h then
                local clk, _ = UI.drawer_link("alg_" .. a.id, a.name:lower(), d.algorithm == a.id, x + 8, iy, w - 18, { font = UI.fonts.sm, h = item_h })
                if clk then
                    -- NEVER clear unrelated passes (Bloom, Grain, etc.) when changing algorithm! (Doc 3 §3.2, A3/P04 FIXED!)
                    engine:push_undo("algorithm " .. a.id)
                    local target_d = active_dither_cfg(true).dither
                    target_d.algorithm = a.id
                    if a.id == "SpectralPhosphor" and not target_d.spectral then
                        target_d.spectral = Inspector.default_spectral_settings()
                    end
                    active_preset_id = nil
                    mark_dither_dirty()
                end
            end
            iy = iy + item_h
        end
        if prev_c then UI.set_clip(prev_c.x, prev_c.y, prev_c.w, prev_c.h) else UI.set_clip(nil) end
        cy = cy + list_h + 5
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf(algo_info.description:lower(), x, cy, w)
        cy = cy + 28
    end

    -- Spectral Phosphor uses its dedicated schema-driven inspector & multi-stop gradient editor!
    if algo_info.supports_spectral then
        local target_d = active_dither_cfg(false).dither
        if not target_d.spectral then
            active_dither_cfg(true).dither.spectral = Inspector.default_spectral_settings()
            target_d = active_dither_cfg(false).dither
        end
        local sp_schema = find_effect_schema("SpectralPhosphor")
        local schg, sh = Inspector.draw_spectral_dither(target_d.spectral, sp_schema, x, cy, w, active_palette_colors())
        if schg then
            local td = active_dither_cfg(true).dither
            td.spectral = target_d.spectral
            mark_dither_dirty()
        end
        return cy + sh - y + 24
    end

    if d.algorithm ~= "Bypass" then
        local exp2, gh2 = UI.group_header("grp_krita", "quantize & color space", groups.krita_mode, x, cy, w)
        groups.krita_mode = exp2; cy = cy + gh2
        if groups.krita_mode then
            local sp, ch, h = UI.switcher("cspace", "color space", {
                { label = "OkLab", value = "OkLab" }, { label = "CIELAB", value = "CieLab" },
                { label = "Linear", value = "LinearRgb" }, { label = "sRGB", value = "Srgb" }, { label = "Redmean", value = "Redmean" },
            }, d.color_space, x, cy, w)
            if ch then active_dither_cfg(true).dither.color_space = sp; mark_dither_dirty() end; cy = cy + h
            if algo_info.supports_krita_mode then
                local km, ch2, h2 = UI.switcher("kmode", "quantize mode", {
                    { label = "per-channel", value = "PerChannelOffset" },
                    { label = "nearest-2", value = "NearestTwo" },
                    { label = "unbiased", value = "UnbiasedDepth" },
                }, d.krita_color_mode, x, cy, w)
                if ch2 then active_dither_cfg(true).dither.krita_color_mode = km; mark_dither_dirty() end; cy = cy + h2
            end
            if algo_info.supports_exact_quant then
                local ex, cex, hex = UI.toggle("d_exactq", "exact search (bypass 555 lut)", d.exact_quant == true, x, cy, w)
                if cex then active_dither_cfg(true).dither.exact_quant = ex; mark_dither_dirty() end; cy = cy + hex
            end
        end

        local exp3, gh3 = UI.group_header("grp_params", "native parameters", groups.params, x, cy, w)
        groups.params = exp3; cy = cy + gh3
        if groups.params then
            if d.algorithm == "CustomPattern" then
                if UI.button("d_loadpat", "Load Pattern Tile Image...", x, cy, w, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
                    local pp, dlg_err = Dialogs.open_file("Load Pattern Tile", "Images", "*.png *.jpg *.jpeg *.webp *.bmp")
                    if dlg_err then notify(dlg_err, true)
                    elseif pp then
                        if engine:load_custom_pattern(pp) then
                            status = engine:get_status()
                            notify("loaded pattern tile")
                        end
                    end
                end
                cy = cy + 30
                local pv, cpv, hpv = UI.switcher("d_pval", "pattern channel", {
                    { label = "auto", value = "Auto" }, { label = "lightness", value = "Lightness" }, { label = "alpha", value = "Alpha" },
                }, d.pattern_value_mode or "Auto", x, cy, w)
                if cpv then active_dither_cfg(true).dither.pattern_value_mode = pv; mark_dither_dirty() end; cy = cy + hpv
            end

            if algo_info.supports_krita_mode then
                local v, c, h = UI.slider("d_spread", "spread", d.spread, 0.0, 1.5, x, cy, w, { default = 0.45 })
                if c then active_dither_cfg(true).dither.spread = v; mark_dither_dirty() end; cy = cy + h
            end
            if algo_info.supports_pattern then
                local ps, c2, h2 = UI.slider("d_pscale", "pattern scale", d.pattern_scale, 1, 8, x, cy, w, { int = true, default = 1, suffix = "x" })
                if c2 then active_dither_cfg(true).dither.pattern_scale = ps; mark_dither_dirty() end; cy = cy + h2
                local ox, cox, hox = UI.slider("d_pox", "pattern offset x", d.pattern_offset_x or 0, -32, 32, x, cy, w, { int = true, default = 0, suffix = "px" })
                if cox then active_dither_cfg(true).dither.pattern_offset_x = ox; mark_dither_dirty() end; cy = cy + hox
                local oy, coy, hoy = UI.slider("d_poy", "pattern offset y", d.pattern_offset_y or 0, -32, 32, x, cy, w, { int = true, default = 0, suffix = "px" })
                if coy then active_dither_cfg(true).dither.pattern_offset_y = oy; mark_dither_dirty() end; cy = cy + hoy
                local pi, cpi, hpi = UI.toggle("d_pinv", "invert threshold mask", d.pattern_invert == true, x, cy, w)
                if cpi then active_dither_cfg(true).dither.pattern_invert = pi; mark_dither_dirty() end; cy = cy + hpi
                local dc, cdc, hdc = UI.toggle("d_decor", "decorrelate rgb channels", d.channel_decorrelate == true, x, cy, w)
                if cdc then active_dither_cfg(true).dither.channel_decorrelate = dc; mark_dither_dirty() end; cy = cy + hdc
            end
            if algo_info.supports_error_strength then
                local v, c, h = UI.slider("d_err", "error strength", d.error_strength, 0.0, 1.8, x, cy, w, { default = 1.0 })
                if c then active_dither_cfg(true).dither.error_strength = v; mark_dither_dirty() end; cy = cy + h
                local el, cel, hel = UI.slider("d_elim", "error limiter", d.error_limit or 1.5, 0.3, 4.0, x, cy, w, { default = 1.5 })
                if cel then active_dither_cfg(true).dither.error_limit = el; mark_dither_dirty() end; cy = cy + hel
            end
            if algo_info.supports_serpentine then
                local so, cso, hso = UI.switcher("d_scan", "scan order", {
                    { label = "serpentine", value = "Serpentine" },
                    { label = "L->R", value = "LeftToRight" },
                    { label = "R->L", value = "RightToLeft" },
                    { label = "column", value = "Column" },
                }, d.scan_order or (d.serpentine and "Serpentine" or "LeftToRight"), x, cy, w)
                if cso then
                    local td = active_dither_cfg(true).dither
                    td.scan_order = so
                    td.serpentine = (so == "Serpentine")
                    mark_dither_dirty()
                end
                cy = cy + hso
                local bp, cbp, hbp = UI.switcher("d_bpol", "border taps", {
                    { label = "discard", value = "Discard" },
                    { label = "renormalize", value = "Renormalize" },
                }, d.border_policy or "Discard", x, cy, w)
                if cbp then active_dither_cfg(true).dither.border_policy = bp; mark_dither_dirty() end; cy = cy + hbp
            end
            if algo_info.supports_riemersma then
                local rq, crq, hrq = UI.slider("d_rque", "hilbert queue", d.riemersma_queue or 16, 2, 128, x, cy, w, { int = true, default = 16 })
                if crq then active_dither_cfg(true).dither.riemersma_queue = rq; mark_dither_dirty() end; cy = cy + hrq
                local rr, crr, hrr = UI.slider("d_rrat", "decay ratio", d.riemersma_ratio or 0.125, 0.01, 0.95, x, cy, w, { default = 0.125 })
                if crr then active_dither_cfg(true).dither.riemersma_ratio = rr; mark_dither_dirty() end; cy = cy + hrr
            end
            if algo_info.supports_halftone then
                local hs, chs, hhs = UI.switcher("d_hshp", "dot shape", {
                    { label = "circle", value = "Circle" }, { label = "diamond", value = "Diamond" },
                    { label = "line", value = "Line" }, { label = "cross", value = "Cross" }, { label = "ellipse", value = "Ellipse" },
                }, d.halftone_shape or "Circle", x, cy, w)
                if chs then active_dither_cfg(true).dither.halftone_shape = hs; mark_dither_dirty() end; cy = cy + hhs
                local c1v, c1, h1 = UI.slider("d_hcell", "screen pitch", d.halftone_cell, 2.0, 48.0, x, cy, w, { default = 6.0, log = true, suffix = "px" })
                if c1 then active_dither_cfg(true).dither.halftone_cell = c1v; mark_dither_dirty() end; cy = cy + h1
                local a1v, c2, h2 = UI.slider("d_hang", "screen angle", d.halftone_angle, 0.0, 360.0, x, cy, w, { default = 45.0, fmt = "%.0f", suffix = "°" })
                if c2 then active_dither_cfg(true).dither.halftone_angle = a1v; mark_dither_dirty() end; cy = cy + h2
                local sf, csf, hsf = UI.slider("d_hsoft", "aa softness", d.halftone_softness or 0.0, 0.0, 2.0, x, cy, w, { default = 0.0, suffix = "px" })
                if csf then active_dither_cfg(true).dither.halftone_softness = sf; mark_dither_dirty() end; cy = cy + hsf
                local dg, cdg, hdg = UI.slider("d_hgain", "dot gain", d.halftone_dot_gain or 0.0, -0.4, 0.4, x, cy, w, { default = 0.0 })
                if cdg then active_dither_cfg(true).dither.halftone_dot_gain = dg; mark_dither_dirty() end; cy = cy + hdg
            end
            if algo_info.supports_cmyk then
                local pp, cpp, hpp = UI.switcher("d_cprev", "plate preview", {
                    { label = "composite", value = "Composite" }, { label = "C", value = "Cyan" },
                    { label = "M", value = "Magenta" }, { label = "Y", value = "Yellow" },
                    { label = "K", value = "Black" }, { label = "ink", value = "TotalInk" },
                }, d.cmyk_plate_preview or "Composite", x, cy, w)
                if cpp then active_dither_cfg(true).dither.cmyk_plate_preview = pp; mark_dither_dirty() end; cy = cy + hpp
                local gc, cgc, hgc = UI.slider("d_cgcr", "black gen (gcr)", d.cmyk_gcr or 0.75, 0.0, 1.0, x, cy, w, { default = 0.75 })
                if cgc then active_dither_cfg(true).dither.cmyk_gcr = gc; mark_dither_dirty() end; cy = cy + hgc
                local il, cil, hil = UI.slider("d_cink", "total ink limit", d.cmyk_ink_limit or 3.0, 1.0, 4.0, x, cy, w, { default = 3.0 })
                if cil then active_dither_cfg(true).dither.cmyk_ink_limit = il; mark_dither_dirty() end; cy = cy + hil
                local ox, cox, hox = UI.slider("d_cox", "plate misreg x", d.cmyk_offset_x or 0.0, -16.0, 16.0, x, cy, w, { default = 0.0, suffix = "px" })
                if cox then active_dither_cfg(true).dither.cmyk_offset_x = ox; mark_dither_dirty() end; cy = cy + hox
                local oy, coy, hoy = UI.slider("d_coy", "plate misreg y", d.cmyk_offset_y or 0.0, -16.0, 16.0, x, cy, w, { default = 0.0, suffix = "px" })
                if coy then active_dither_cfg(true).dither.cmyk_offset_y = oy; mark_dither_dirty() end; cy = cy + hoy
            end
            if algo_info.supports_ascii then
                local acs, cacs, hacs = UI.switcher("d_achar", "charset", {
                    { label = "classic10", value = "Classic10" }, { label = "dense16", value = "Dense16" },
                    { label = "blocks", value = "Blocks" }, { label = "minimal", value = "Minimal" },
                }, d.ascii_charset or "Classic10", x, cy, w)
                if cacs then active_dither_cfg(true).dither.ascii_charset = acs; mark_dither_dirty() end; cy = cy + hacs
                local acz, cacz, hacz = UI.slider("d_acell", "glyph cell", d.ascii_cell_size or 8, 4, 24, x, cy, w, { int = true, default = 8, suffix = "px" })
                if cacz then active_dither_cfg(true).dither.ascii_cell_size = acz; mark_dither_dirty() end; cy = cy + hacz
                local acm, cacm, hacm = UI.switcher("d_acol", "glyph color", {
                    { label = "palette", value = "Palette" }, { label = "source rgb", value = "SourceRgb" }, { label = "mono", value = "Monochrome" },
                }, d.ascii_color_mode or "Palette", x, cy, w)
                if cacm then active_dither_cfg(true).dither.ascii_color_mode = acm; mark_dither_dirty() end; cy = cy + hacm
            end

            local tb, ctb, htb = UI.slider("d_bias", "threshold bias", d.threshold_bias, -0.4, 0.4, x, cy, w, { default = 0.0 })
            if ctb then active_dither_cfg(true).dither.threshold_bias = tb; mark_dither_dirty() end; cy = cy + htb
            if algo_info.supports_krita_mode or algo_info.supports_error_strength or algo_info.supports_riemersma then
                local nj, cnj, hnj = UI.slider("d_jitter", "noise jitter", d.noise_jitter, 0.0, 0.4, x, cy, w, { default = 0.0 })
                if cnj then active_dither_cfg(true).dither.noise_jitter = nj; mark_dither_dirty() end; cy = cy + hnj
            end
        end

        -- Alpha & Temporal Policy (Previously hidden Rust controls, now cleanly surfaced!)
        if algo_info.supports_alpha_mode or algo_info.supports_temporal then
            local exp4, gh4 = UI.group_header("grp_av", "alpha & temporal", groups.alpha_video, x, cy, w)
            groups.alpha_video = exp4; cy = cy + gh4
            if groups.alpha_video then
                if algo_info.supports_alpha_mode then
                    local am, cam, ham = UI.switcher("d_amode", "alpha mode", {
                        { label = "preserve", value = "Preserve" }, { label = "clip", value = "Clip" },
                        { label = "dither", value = "Dither" }, { label = "opaque", value = "OpaqueBg" },
                    }, d.alpha_mode or "Preserve", x, cy, w)
                    if cam then active_dither_cfg(true).dither.alpha_mode = am; mark_dither_dirty() end; cy = cy + ham
                end
                if algo_info.supports_temporal then
                    local tm, ctm, htm = UI.switcher("d_tmode", "video temporal", {
                        { label = "locked", value = "Locked" }, { label = "golden R2", value = "GoldenRatio" }, { label = "animated", value = "AnimatedNoise" },
                    }, d.temporal_mode or "Locked", x, cy, w)
                    if ctm then active_dither_cfg(true).dither.temporal_mode = tm; mark_dither_dirty() end; cy = cy + htm
                end
            end
        end
    end

    return cy - y + 24
end

-- Unified Non-Destructive Layers & Effect Stack Inspector (Works identically in Image & Video! Doc 3 §§3.2, 5.4, 7.5)
local function draw_layers_panel(x, y, w)
    local cy = y

    -- Scope header: Image Multi-Layer Composition vs Video Master/Track/Clip Scope
    if workspace_tab == "video" then
        local nsc, csc, hsc = UI.switcher("v_fxscope", "effect scope", {
            { label = "Master FX", value = "master" },
            { label = "Track FX", value = "track" },
            { label = "Clip FX", value = "clip" },
        }, video_fx_scope, x, cy, w)
        if csc then video_fx_scope = nsc end
        cy = cy + hsc
    else
        -- Non-destructive Image Composition Layers (QA-015 & QA-017: toggling OFF preserves `nle.image_doc`!)
        local doc_on = is_image_doc_active()
        local b2 = math.floor((w - 6) * 0.5)
        local tog_lbl = doc_on and "Image Layers: ON" or (nle.image_doc and "Image Layers: OFF" or "+ Enable Image Layers")
        if UI.button("img_comp_tog", tog_lbl, x, cy, b2, 24, { active = doc_on, ghost = not doc_on, align = "center", font = UI.fonts.xs }) then
            engine:push_undo("toggle image layers")
            if not doc_on then
                if not nle.image_doc then
                    local lid = (nle.next_id or 100) + 1; nle.next_id = lid + 1
                    local bg_fx = deep_copy(nle.image_effect_layers or json.array())
                    -- QA-015: preserve implicit legacy Dither when first enabling Image Layers!
                    if #bg_fx == 0 and nle.image_stack_mode ~= "explicit_stack" then
                        local base_d = make_default_fx_layer("Dither", config)
                        base_d.name = "Dither: Base"
                        bg_fx = json.array({ base_d })
                    end
                    nle.image_doc = json.object({
                        id = 1,
                        canvas_width = 0,
                        canvas_height = 0,
                        background_rgba = json.array({ 0, 0, 0, 0 }),
                        stack_mode = "explicit_stack",
                        layers = json.array({
                            json.object({
                                id = lid, name = "Background", visible = true, locked = false, solo = false,
                                opacity = 1.0, blend_mode = "Normal",
                                transform = json.object({ pos_x = 0, pos_y = 0, scale_x = 1, scale_y = 1, rotation_deg = 0, anchor_x = 0.5, anchor_y = 0.5, flip_h = false, flip_v = false, sampling = "bilinear" }),
                                mask = json.object({ mode = "none", invert = false, low = 0.15, high = 0.90, feather = 0.12, cx = 0.5, cy = 0.5, rx = 0.35, ry = 0.35 }),
                                effects = bg_fx,
                                content = json.object({ type = "primary_media" }),
                            }),
                        }),
                        master_fx = json.array(),
                        next_id = lid + 10,
                    })
                    selected_img_layer_id = lid
                end
                nle.image_doc_enabled = true
                image_fx_scope = "layer"
            else
                -- Non-destructive bypass: keep `nle.image_doc` completely intact!
                nle.image_doc_enabled = false
                image_fx_scope = "stack"
            end
            dirty_nle_sync = true; dirty_render = true
        end
        if UI.button("img_save_plab", "Save Stack to Lab", x + b2 + 6, cy, w - b2 - 6, 24, { ghost = true, align = "center", font = UI.fonts.xs }) then
            local st_now = active_fx_stack()
            PresetLab.create_draft_from_stack("My Custom Look", st_now)
            preset_lab_open = true
        end
        cy = cy + 30

        if is_image_doc_active() then
            local ilayers = nle.image_doc.layers or json.array()
            local b3 = math.floor((w - 8) / 3)
            local function add_img_layer(name, content)
                engine:push_undo("add image layer " .. name)
                local nid = (nle.next_id or 100) + 1; nle.next_id = nid + 1
                ilayers[#ilayers + 1] = json.object({
                    id = nid, name = name, visible = true, locked = false, solo = false,
                    opacity = 1.0, blend_mode = "Normal",
                    transform = json.object({ pos_x = 0, pos_y = 0, scale_x = 1, scale_y = 1, rotation_deg = 0, anchor_x = 0.5, anchor_y = 0.5, flip_h = false, flip_v = false, sampling = "bilinear" }),
                    mask = json.object({ mode = "none", invert = false, low = 0.15, high = 0.90, feather = 0.12, cx = 0.5, cy = 0.5, rx = 0.35, ry = 0.35 }),
                    effects = json.array(),
                    content = content,
                })
                nle.image_doc.layers = ilayers
                selected_img_layer_id = nid
                image_fx_scope = "layer"
                dirty_nle_sync = true; dirty_render = true
            end
            -- Row 1: Media, Text, Solid
            if UI.button("il_add_m", "+Media", x, cy, b3, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                local p, dlg_err = Dialogs.open_file("Add Image Layer", "Images", "*.png *.jpg *.jpeg *.webp")
                if dlg_err then notify(dlg_err, true)
                elseif p then add_img_layer(p:match("[^/]+$") or "Media", json.object({ type = "media", path = p })) end
            end
            if UI.button("il_add_t", "+Text", x + (b3 + 4), cy, b3, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                add_img_layer("Title", json.object({ type = "text", text = "UNDITHERED", size_px = 54, color = json.array({ 255, 255, 255, 255 }), align = "center", tracking_px = 2, line_spacing = 1.25, outline_px = 2, outline_color = json.array({ 0, 0, 0, 220 }), shadow_px = 3, bg_color = json.array({ 0, 0, 0, 0 }) }))
            end
            if UI.button("il_add_s", "+Solid", x + (b3 + 4) * 2, cy, w - (b3 + 4) * 2, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                add_img_layer("Solid", json.object({ type = "solid", color = json.array({ 28, 32, 48, 255 }) }))
            end
            cy = cy + 25
            -- Row 2: Gradient, Generator, Adjustment
            if UI.button("il_add_g", "+Grad", x, cy, b3, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                add_img_layer("Gradient", json.object({ type = "gradient", stops = json.array(Inspector.default_floral_stops()), angle_deg = 45, radial = false }))
            end
            if UI.button("il_add_gn", "+Gen", x + (b3 + 4), cy, b3, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                add_img_layer("Generator", json.object({ type = "generator", kind = "color_bars", seed = 42, scale = 16.0 }))
            end
            if UI.button("il_add_a", "+Adj", x + (b3 + 4) * 2, cy, w - (b3 + 4) * 2, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                add_img_layer("Adjustment", json.object({ type = "adjustment" }))
            end
            cy = cy + 28

            -- Image layer rows (top to bottom) + Master FX row
            local m_sel = (image_fx_scope == "master")
            if UI.button("il_master", "MASTER FX (" .. #(nle.image_doc.master_fx or {}) .. ")", x, cy, w, 24, { active = m_sel, ghost = not m_sel, font = UI.fonts.xs, align = "center" }) then
                image_fx_scope = "master"
            end
            cy = cy + 28

            local sel_img_layer = nil
            for i = #ilayers, 1, -1 do
                local il = ilayers[i]
                local is_sel = (image_fx_scope == "layer" and selected_img_layer_id == il.id)
                if is_sel then sel_img_layer = il end
                local rh = 26
                UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface)
                love.graphics.rectangle("fill", x, cy, w, rh)
                if is_sel then UI.solid_rect_outline(x, cy, w, rh, UI.theme.text) else UI.dotted_rect(x, cy, w, rh) end
                if UI.button("il_v_" .. il.id, il.visible and "*" or " ", x + 4, cy + 3, 18, 20, { ghost = true, active = il.visible, font = UI.fonts.xs, align = "center" }) then
                    engine:push_undo("toggle layer visibility")
                    il.visible = not il.visible; dirty_nle_sync = true; dirty_render = true
                end
                if UI.in_rect(x + 24, cy, w - 78, rh) and UI.pressed then
                    selected_img_layer_id = il.id; image_fx_scope = "layer"; sel_img_layer = il
                end
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(is_sel and UI.theme.text or UI.theme.text_dim)
                local lbl = (il.name or "layer"):lower() .. " [fx:" .. #(il.effects or {}) .. "]"
                love.graphics.print(lbl:sub(1, 26), x + 28, cy + 6)
                if UI.button("il_u_" .. il.id, "^", x + w - 52, cy + 3, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and i < #ilayers then
                    engine:push_undo("move layer up")
                    ilayers[i], ilayers[i + 1] = ilayers[i + 1], ilayers[i]; dirty_nle_sync = true; dirty_render = true
                end
                if UI.button("il_d_" .. il.id, "v", x + w - 35, cy + 3, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and i > 1 then
                    engine:push_undo("move layer down")
                    ilayers[i], ilayers[i - 1] = ilayers[i - 1], ilayers[i]; dirty_nle_sync = true; dirty_render = true
                end
                if UI.button("il_x_" .. il.id, "x", x + w - 18, cy + 3, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and #ilayers > 1 then
                    engine:push_undo("delete image layer")
                    table.remove(ilayers, i)
                    selected_img_layer_id = ilayers[1].id
                    dirty_nle_sync = true; dirty_render = true
                    break
                end
                cy = cy + rh + 3
            end

            -- Selected Image Layer Properties Inspector (QA-017: Opacity, Blend, Transform, Content & Mask!)
            if sel_img_layer and image_fx_scope == "layer" then
                cy = cy + 4
                UI.dotted_hline(x, cy, w); cy = cy + 6
                love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.kf_active)
                local ctype = (sel_img_layer.content and sel_img_layer.content.type) or "layer"
                love.graphics.print("LAYER: " .. (sel_img_layer.name or "Layer") .. " [" .. ctype .. "]", x, cy); cy = cy + 16
                local lop, clop, hlop = UI.slider("il_op_" .. sel_img_layer.id, "layer opacity", sel_img_layer.opacity or 1.0, 0.0, 1.0, x, cy, w, { default = 1.0 })
                if clop then sel_img_layer.opacity = lop; dirty_nle_sync = true; dirty_render = true end; cy = cy + hlop
                local bm_opts = {
                    { label = "norm", value = "Normal" }, { label = "scrn", value = "Screen" },
                    { label = "add", value = "Add" }, { label = "mult", value = "Multiply" },
                    { label = "ovly", value = "Overlay" }, { label = "lght", value = "Lighten" },
                    { label = "dark", value = "Darken" }, { label = "diff", value = "Difference" },
                }
                local lbm, clbm, hlbm = UI.switcher("il_bm_" .. sel_img_layer.id, "blend", bm_opts, sel_img_layer.blend_mode or "Normal", x, cy, w)
                if clbm then engine:push_undo("layer blend"); sel_img_layer.blend_mode = lbm; dirty_nle_sync = true; dirty_render = true end; cy = cy + hlbm

                sel_img_layer.transform = sel_img_layer.transform or json.object({ pos_x = 0, pos_y = 0, scale_x = 1, scale_y = 1, rotation_deg = 0, anchor_x = 0.5, anchor_y = 0.5, flip_h = false, flip_v = false, sampling = "bilinear" })
                local xf = sel_img_layer.transform
                local pxv, cpx, hpx = UI.slider("il_px_" .. sel_img_layer.id, "pos x", xf.pos_x or 0, -1.0, 1.0, x, cy, w, { default = 0.0 })
                if cpx then xf.pos_x = pxv; dirty_nle_sync = true; dirty_render = true end; cy = cy + hpx
                local pyv, cpy, hpy = UI.slider("il_py_" .. sel_img_layer.id, "pos y", xf.pos_y or 0, -1.0, 1.0, x, cy, w, { default = 0.0 })
                if cpy then xf.pos_y = pyv; dirty_nle_sync = true; dirty_render = true end; cy = cy + hpy
                local sxv, csx, hsx = UI.slider("il_sx_" .. sel_img_layer.id, "scale", xf.scale_x or 1.0, 0.1, 4.0, x, cy, w, { default = 1.0, suffix = "x" })
                if csx then xf.scale_x = sxv; xf.scale_y = sxv; dirty_nle_sync = true; dirty_render = true end; cy = cy + hsx
                local rtv, crt, hrt = UI.slider("il_rt_" .. sel_img_layer.id, "rotate", xf.rotation_deg or 0, -180, 180, x, cy, w, { default = 0, suffix = "°" })
                if crt then xf.rotation_deg = rtv; dirty_nle_sync = true; dirty_render = true end; cy = cy + hrt

                local ct = sel_img_layer.content
                if ct and ct.type == "text" then
                    local tsz, ctsz, htsz = UI.slider("il_tsz_" .. sel_img_layer.id, "text size", ct.size_px or 54, 12, 180, x, cy, w, { int = true, default = 54, suffix = "px" })
                    if ctsz then ct.size_px = tsz; dirty_nle_sync = true; dirty_render = true end; cy = cy + htsz
                    local tol, ctol, htol = UI.slider("il_tol_" .. sel_img_layer.id, "outline", ct.outline_px or 2, 0, 12, x, cy, w, { int = true, default = 2, suffix = "px" })
                    if ctol then ct.outline_px = tol; dirty_nle_sync = true; dirty_render = true end; cy = cy + htol
                elseif ct and ct.type == "solid" then
                    ct.color = ct.color or json.array({ 28, 32, 48, 255 })
                    local cchg, ch_h = draw_rgb_and_chips("il_sol_" .. sel_img_layer.id, ct.color, x, cy, w)
                    if cchg then dirty_nle_sync = true; dirty_render = true end; cy = cy + ch_h
                elseif ct and ct.type == "gradient" then
                    local ga, cga, hga = UI.slider("il_ga_" .. sel_img_layer.id, "angle", ct.angle_deg or 45, 0, 360, x, cy, w, { default = 45, suffix = "°" })
                    if cga then ct.angle_deg = ga; dirty_nle_sync = true; dirty_render = true end; cy = cy + hga
                    local gr, cgr, hgr = UI.toggle("il_gr_" .. sel_img_layer.id, "radial gradient", ct.radial == true, x, cy, w)
                    if cgr then ct.radial = gr; dirty_nle_sync = true; dirty_render = true end; cy = cy + hgr
                elseif ct and ct.type == "generator" then
                    local gk, cgk, hgk = UI.switcher("il_gk_" .. sel_img_layer.id, "generator", {
                        { label = "bars", value = "color_bars" }, { label = "check", value = "checker" },
                        { label = "noise", value = "noise" }, { label = "ramp", value = "luma_ramp" },
                        { label = "radial", value = "radial_edge" },
                    }, ct.kind or "color_bars", x, cy, w)
                    if cgk then ct.kind = gk; dirty_nle_sync = true; dirty_render = true end; cy = cy + hgk
                    local gs, cgs, hgs = UI.slider("il_gs_" .. sel_img_layer.id, "pattern scale", ct.scale or 16, 2, 128, x, cy, w, { default = 16, suffix = "px" })
                    if cgs then ct.scale = gs; dirty_nle_sync = true; dirty_render = true end; cy = cy + hgs
                end
                local mchg, mh = Inspector.draw_mask_editor(sel_img_layer, x, cy, w)
                if mchg then dirty_nle_sync = true; dirty_render = true end; cy = cy + mh
            end
            cy = cy + 6
        end
    end

    local layers, scope_title = active_fx_stack()

    -- 1. Ordered Effect Layer Stack (for active scope!)
    local e1, g1 = UI.group_header("grp_fxs", (scope_title or "effect stack"):lower() .. " (" .. #layers .. ")", groups.fx_stack, x, cy, w)
    groups.fx_stack = e1; cy = cy + g1
    if groups.fx_stack then
        local cur_sel_id = get_selected_fx_id()
        for i = #layers, 1, -1 do
            local l = layers[i]
            local is_sel = (cur_sel_id == l.id)
            local rh = 28
            UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface)
            love.graphics.rectangle("fill", x, cy, w, rh)
            if is_sel then UI.solid_rect_outline(x, cy, w, rh, UI.theme.kf_active) else UI.dotted_rect(x, cy, w, rh) end

            if UI.button("l_en_" .. l.id, l.enabled and "*" or " ", x + 4, cy + 4, 20, 20, { ghost = true, active = l.enabled, font = UI.fonts.xs, align = "center" }) then
                l.enabled = not l.enabled; dirty_nle_sync = true; dirty_render = true
            end
            if UI.in_rect(x + 26, cy, w - 82, rh) and UI.pressed then
                set_selected_fx_id(l.id)
            end
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(is_sel and UI.theme.kf_active or (l.enabled and UI.theme.text or UI.theme.text_muted))
            local kcnt = #(l.keyframes or {})
            local ktag = kcnt > 0 and (" ◆" .. kcnt) or ""
            love.graphics.print(l.name:lower() .. ktag, x + 30, cy + 6)

            if UI.button("l_up_" .. l.id, "^", x + w - 54, cy + 4, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and i < #layers then
                engine:push_undo("reorder layer")
                layers[i], layers[i + 1] = layers[i + 1], layers[i]; dirty_nle_sync = true; dirty_render = true
            end
            if UI.button("l_dn_" .. l.id, "v", x + w - 37, cy + 4, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and i > 1 then
                engine:push_undo("reorder layer")
                layers[i], layers[i - 1] = layers[i - 1], layers[i]; dirty_nle_sync = true; dirty_render = true
            end
            if UI.button("l_dl_" .. l.id, "x", x + w - 20, cy + 4, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                engine:push_undo("delete layer")
                table.remove(layers, i)
                -- Removing last effect in Image Mode switches to explicit identity stack (Doc 3 §3.2, P11!)
                if workspace_tab == "image" and not nle.image_doc and #layers == 0 then
                    nle.image_stack_mode = "explicit_stack"
                end
                set_selected_fx_id(layers[math.min(i, #layers)] and layers[math.min(i, #layers)].id or nil)
                dirty_nle_sync = true; dirty_render = true
                break
            end
            cy = cy + rh + 3
        end
        if #layers == 0 then
            love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_muted)
            love.graphics.print("(empty stack — identity / raw input)", x + 4, cy + 2)
            cy = cy + 20
        end
        cy = cy + 4
    end

    -- 2. Selected Effect Layer Inspector (Schema-Driven from Rust + Gradients + Masks + ◇/◆ Keyframes!)
    local sel = find_selected_fx_layer()
    if sel then
        local schema = find_effect_schema(sel.kind)
        local e2, g2 = UI.group_header("grp_fxe", "inspect: " .. sel.name .. " (◇=kf)", groups.fx_edit, x, cy, w)
        groups.fx_edit = e2; cy = cy + g2
        if groups.fx_edit then
            if sel.kind == "Dither" then
                if UI.button("fxl_ed_dith", "edit dither algo & colors ->", x, cy, w, 26, { primary = true, align = "center", font = UI.fonts.xs }) then
                    active_panel = "dither"; panel_scroll.dither = 0
                end
                cy = cy + 32
            end
            -- Opacity (keyframeable!)
            local op_shown = fx_eval_param(sel, "opacity", 1.0)
            local nop, cop, hop, kcop = UI.slider("fxl_op", "layer opacity", op_shown, 0.0, 1.0, x, cy, w, {
                default = 1.0, kf_state = fx_kf_state(sel, "opacity")
            })
            if kcop then fx_toggle_kf(sel, "opacity", op_shown)
            elseif cop then
                sel.opacity = nop
                if kf_ui.auto_key or fx_kf_state(sel, "opacity") ~= "none" then fx_set_kf(sel, "opacity", cur_frame(), nop) end
                dirty_nle_sync = true; dirty_render = true
            end
            cy = cy + hop

            local bm, cbm, hbm = UI.switcher("fxl_bm", "blend mode", {
                { label = "normal", value = "Normal" }, { label = "screen", value = "Screen" },
                { label = "add", value = "Add" }, { label = "mult", value = "Multiply" },
                { label = "overlay", value = "Overlay" }, { label = "diff", value = "Difference" },
            }, sel.blend_mode, x, cy, w)
            if cbm then sel.blend_mode = bm; dirty_nle_sync = true; dirty_render = true end; cy = cy + hbm

            if workspace_tab == "video" then
                local ease, ce, he = UI.switcher("fxl_ease", "keyframe easing", {
                    { label = "linear", value = "Linear" }, { label = "in", value = "EaseIn" },
                    { label = "out", value = "EaseOut" }, { label = "in-out", value = "EaseInOut" }, { label = "step", value = "Step" },
                }, kf_ui.default_easing, x, cy, w)
                if ce then kf_ui.default_easing = ease end; cy = cy + he
            end

            -- Authoritative schema-driven controls (Basic/Advanced, Units, Log sliders, Choices, Conditions, Seeds)
            local pchg, ph = Inspector.draw_layer_params(sel, schema, x, cy, w, {
                eval_param = fx_eval_param,
                kf_state = fx_kf_state,
                toggle_kf = fx_toggle_kf,
                on_param_drag = function(layer, key, nv, kstate)
                    if kf_ui.auto_key or kstate ~= "none" then
                        fx_set_kf(layer, key, cur_frame(), nv, kf_ui.default_easing)
                    end
                end,
            })
            if pchg then dirty_nle_sync = true; dirty_render = true end
            cy = cy + ph

            if sel.kind == "DuotoneMap" and (sel.params and (sel.params.use_gradient or 0) < 0.5) then
                local ch1, eh1 = draw_rgb_and_chips("dt_a", sel.color_a, x, cy, w)
                if ch1 then dirty_nle_sync = true; dirty_render = true end; cy = cy + eh1
                local ch2, eh2 = draw_rgb_and_chips("dt_b", sel.color_b, x, cy, w)
                if ch2 then dirty_nle_sync = true; dirty_render = true end; cy = cy + eh2
            end

            -- Multi-Stop Gradient Editor for gradient-enabled layers
            if schema.supports_gradient then
                local nstops, gchg, gh = Inspector.draw_gradient_editor("fxl_g_" .. sel.id, sel.gradient, x, cy, w, active_palette_colors())
                if gchg then
                    sel.gradient = nstops
                    dirty_nle_sync = true; dirty_render = true
                end
                cy = cy + gh + 4
            end

            -- Shared Per-Layer Mask Section (LumaRange / Ellipse / Rectangle)
            if schema.supports_mask then
                local mchg, mh = Inspector.draw_mask_editor(sel, x, cy, w)
                if mchg then dirty_nle_sync = true; dirty_render = true end
                cy = cy + mh + 4
            end

            if workspace_tab == "video" then
                local bw = (w - 6) * 0.5
                if UI.button("fxl_setin", "span start=now", x, cy, bw, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    sel.start_frame = cur_frame(); dirty_nle_sync = true; dirty_render = true
                end
                if UI.button("fxl_setout", "span end=now", x + bw + 6, cy, bw, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                    sel.end_frame = cur_frame() + 1; dirty_nle_sync = true; dirty_render = true
                end
                cy = cy + 30
                if #(sel.keyframes or {}) > 0 then
                    if UI.button("fxl_clrkf", "clear layer keyframes", x, cy, w, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                        sel.keyframes = {}; dirty_nle_sync = true; dirty_render = true
                    end
                    cy = cy + 30
                end
            end
        end
    end

    -- 3. Add New Effect Layer Palette (All 28 Rust-registered Effect Layers!)
    local schemas = (catalog and catalog.effect_schemas) or {}
    local e3, g3 = UI.group_header("grp_fxadd", "+ add effect layer (" .. #schemas .. ")", groups.fx_add, x, cy, w)
    groups.fx_add = e3; cy = cy + g3
    if groups.fx_add then
        local bw = math.floor((w - 6) * 0.5)
        for i, ec in ipairs(schemas) do
            local col = (i - 1) % 2
            local bx = x + col * (bw + 6)
            local lbl = ec.label:lower()
            if #lbl > 19 then lbl = lbl:sub(1, 17) .. ".." end
            if UI.button("addfx_" .. ec.kind, "+ " .. lbl, bx, cy, bw, 24, { ghost = true, font = UI.fonts.xs }) then
                add_new_fx_layer(ec.kind)
            end
            if col == 1 or i == #schemas then cy = cy + 28 end
        end
    end

    return cy - y + 24
end

-- Video Clip Inspector (Crop, Scale, Pos, Opacity, Blend, Speed, Reverse, Fades, Split/Cut!)
local function draw_clip_panel(x, y, w)
    local cy = y
    local ti = Timeline.state.selected_track_idx or 1
    local clip, track = find_clip_by_id(ti, Timeline.state.selected_clip_id)

    if not clip then
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.text_dim)
        love.graphics.printf("no video/image clip on track yet.\n\nclick '+ clip' on the bottom timeline or 'upload media' to add a video or image layer.", x, cy + 8, w)
        cy = cy + 90
        if UI.button("clp_add1", "+ add video / image clip", x, cy, w, 34, { primary = true, align = "center" }) then
            add_clip_to_track(1)
        end
        return cy + 44 - y
    end

    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text)
    love.graphics.print(track.name .. " · " .. clip.name, x, cy)
    cy = cy + 22

    local b3 = math.floor((w - 8) / 3)
    if UI.button("clp_sp", "split [S]", x, cy, b3, 26, { align = "center", font = UI.fonts.xs }) then do_split_selected_clip() end
    if UI.button("clp_dl", "delete", x + b3 + 4, cy, b3, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then do_delete_selected_clip(false) end
    if UI.button("clp_rd", "ripple", x + (b3 + 4) * 2, cy, w - (b3 + 4) * 2, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then do_delete_selected_clip(true) end
    cy = cy + 34

    -- Unlimited Image Clip Duration Controls (drag right edge OR set exact seconds/frames!)
    if clip.is_image then
        local ed, gd = UI.group_header("grp_cdur", "image clip duration", groups.clip_dur, x, cy, w)
        groups.clip_dur = ed; cy = cy + gd
        if groups.clip_dur then
            local fps = math.max(1, nle.fps or 30)
            local cur_frames = math.max(1, (clip.out_frame or 1) - (clip.in_frame or 0))
            local cur_sec = cur_frames / fps
            local function set_img_frames(nf)
                nf = math.max(1, math.min(10000000, math.floor(nf + 0.5)))
                clip.in_frame = 0
                clip.out_frame = nf
                clip.source_frames = math.max(10000000, nf)
                dirty_nle_sync = true; dirty_render = true
            end

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print(string.format("length: %.2fs (%d frames @ %gfps)", cur_sec, cur_frames, fps), x, cy)
            cy = cy + 18

            local b4 = math.floor((w - 9) / 4)
            if UI.button("img_p5", "+5s", x, cy, b4, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                set_img_frames(cur_frames + fps * 5)
            end
            if UI.button("img_p30", "+30s", x + (b4 + 3), cy, b4, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                set_img_frames(cur_frames + fps * 30)
            end
            if UI.button("img_p60", "+1m", x + (b4 + 3) * 2, cy, b4, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                set_img_frames(cur_frames + fps * 60)
            end
            if UI.button("img_end", "to end", x + (b4 + 3) * 3, cy, w - (b4 + 3) * 3, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                local target_end = math.max(video_total_frames(), (clip.timeline_start or 0) + cur_frames)
                set_img_frames(math.max(1, target_end - (clip.timeline_start or 0)))
            end
            cy = cy + 30

            local max_sec = math.max(120, math.ceil(cur_sec + 60))
            local ns, cs, hs = UI.slider("img_sec", "duration (sec)", cur_sec, 0.1, max_sec, x, cy, w, { default = 5.0, suffix = "s" })
            if cs then set_img_frames(ns * fps) end; cy = cy + hs

            if UI.button("img_m10", "-10f", x, cy, b4, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then set_img_frames(cur_frames - 10) end
            if UI.button("img_m1", "-1f", x + (b4 + 3), cy, b4, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then set_img_frames(cur_frames - 1) end
            if UI.button("img_a1", "+1f", x + (b4 + 3) * 2, cy, b4, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then set_img_frames(cur_frames + 1) end
            if UI.button("img_a10", "+10f", x + (b4 + 3) * 3, cy, w - (b4 + 3) * 3, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then set_img_frames(cur_frames + 10) end
            cy = cy + 28
        end
    end

    -- Transform & Compositing
    local e1, g1 = UI.group_header("grp_cx", "layer composite & transform", groups.clip_xform, x, cy, w)
    groups.clip_xform = e1; cy = cy + g1
    if groups.clip_xform then
        local op, c1, h1 = UI.slider("cl_op", "clip opacity", clip.opacity, 0.0, 1.0, x, cy, w, { default = 1.0 })
        if c1 then clip.opacity = op; dirty_nle_sync = true; dirty_render = true end; cy = cy + h1

        local bm, cbm, hbm = UI.switcher("cl_bm", "blend mode", {
            { label = "normal", value = "Normal" }, { label = "screen", value = "Screen" },
            { label = "add", value = "Add" }, { label = "mult", value = "Multiply" },
            { label = "overlay", value = "Overlay" }, { label = "diff", value = "Difference" },
        }, clip.blend_mode, x, cy, w)
        if cbm then clip.blend_mode = bm; dirty_nle_sync = true; dirty_render = true end; cy = cy + hbm

        local sc, c2, h2 = UI.slider("cl_sc", "scale", clip.scale, 0.1, 4.0, x, cy, w, { default = 1.0, suffix = "x" })
        if c2 then clip.scale = sc; dirty_nle_sync = true; dirty_render = true end; cy = cy + h2
        local pxv, c3, h3 = UI.slider("cl_px", "position x", clip.pos_x, -1.0, 1.0, x, cy, w, { default = 0.0 })
        if c3 then clip.pos_x = pxv; dirty_nle_sync = true; dirty_render = true end; cy = cy + h3
        local pyv, c4, h4 = UI.slider("cl_py", "position y", clip.pos_y, -1.0, 1.0, x, cy, w, { default = 0.0 })
        if c4 then clip.pos_y = pyv; dirty_nle_sync = true; dirty_render = true end; cy = cy + h4
    end

    -- Crop & Aspect
    local e2, g2 = UI.group_header("grp_cc", "clip crop", groups.clip_crop, x, cy, w)
    groups.clip_crop = e2; cy = cy + g2
    if groups.clip_crop then
        local b4 = math.floor((w - 9) / 4)
        for i, asp in ipairs({ { "full", 0 }, { "1:1", 1.0 }, { "16:9", 16 / 9 }, { "9:16", 9 / 16 } }) do
            if UI.button("casp_" .. i, asp[1], x + (i - 1) * (b4 + 3), cy, b4, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                if asp[2] == 0 then
                    clip.crop_left, clip.crop_right, clip.crop_top, clip.crop_bottom = 0, 0, 0, 0
                else
                    local sar = clip.source_width / math.max(1, clip.source_height)
                    if sar > asp[2] then
                        local m = math.min(0.45, (1 - asp[2] / sar) * 0.5)
                        clip.crop_left, clip.crop_right, clip.crop_top, clip.crop_bottom = m, m, 0, 0
                    else
                        local m = math.min(0.45, (1 - sar / asp[2]) * 0.5)
                        clip.crop_left, clip.crop_right, clip.crop_top, clip.crop_bottom = 0, 0, m, m
                    end
                end
                dirty_nle_sync = true; dirty_render = true
            end
        end
        cy = cy + 30
        local cl, c1, h1 = UI.slider("cl_l", "crop left", clip.crop_left, 0.0, 0.45, x, cy, w, { default = 0.0 })
        if c1 then clip.crop_left = cl; dirty_nle_sync = true; dirty_render = true end; cy = cy + h1
        local cr, c2, h2 = UI.slider("cl_r", "crop right", clip.crop_right, 0.0, 0.45, x, cy, w, { default = 0.0 })
        if c2 then clip.crop_right = cr; dirty_nle_sync = true; dirty_render = true end; cy = cy + h2
        local ct, c3, h3 = UI.slider("cl_t", "crop top", clip.crop_top, 0.0, 0.45, x, cy, w, { default = 0.0 })
        if c3 then clip.crop_top = ct; dirty_nle_sync = true; dirty_render = true end; cy = cy + h3
        local cb, c4, h4 = UI.slider("cl_b", "crop bottom", clip.crop_bottom, 0.0, 0.45, x, cy, w, { default = 0.0 })
        if c4 then clip.crop_bottom = cb; dirty_nle_sync = true; dirty_render = true end; cy = cy + h4
    end

    -- Speed, Reverse & Fades
    local e3, g3 = UI.group_header("grp_ct", "speed & fades", groups.clip_time, x, cy, w)
    groups.clip_time = e3; cy = cy + g3
    if groups.clip_time then
        local sp, c1, h1 = UI.slider("cl_spd", "speed", clip.speed, 0.25, 4.0, x, cy, w, { default = 1.0, step = 0.05, suffix = "x" })
        if c1 then clip.speed = sp; dirty_nle_sync = true; dirty_render = true end; cy = cy + h1
        local rv, c2, h2 = UI.toggle("cl_rev", "reverse clip", clip.reverse, x, cy, w)
        if c2 then clip.reverse = rv; dirty_nle_sync = true; dirty_render = true end; cy = cy + h2
        local fi, c3, h3 = UI.slider("cl_fi", "fade in (frames)", clip.fade_in, 0, 90, x, cy, w, { int = true, default = 0, suffix = "f" })
        if c3 then clip.fade_in = fi; dirty_nle_sync = true; dirty_render = true end; cy = cy + h3
        local fo, c4, h4 = UI.slider("cl_fo", "fade out (frames)", clip.fade_out, 0, 90, x, cy, w, { int = true, default = 0, suffix = "f" })
        if c4 then clip.fade_out = fo; dirty_nle_sync = true; dirty_render = true end; cy = cy + h4

        -- Authoritative Rust NLE Edit Tools: Slip / Slide / Freeze + Clip FX shortcut (Doc 3 §7.2, V05/V07/V08!)
        local b4 = math.floor((w - 9) / 4)
        local function run_clip_cmd(cmd)
            if not commit_nle_to_engine() then return end
            local res = engine:nle_command(cmd)
            if res and res.ok then
                nle = engine:get_nle(); status = engine:get_status()
                notify(res.message or cmd.op)
            else
                notify((res and res.message) or "edit blocked", true)
            end
        end
        if UI.button("cl_slm", "slip -5", x, cy, b4, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            run_clip_cmd({ op = "slip", track_id = track.id, clip_id = clip.id, delta = -5 })
        end
        if UI.button("cl_slp", "slip +5", x + (b4 + 3), cy, b4, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            run_clip_cmd({ op = "slip", track_id = track.id, clip_id = clip.id, delta = 5 })
        end
        if UI.button("cl_frz", clip.freeze_frame and "unfreeze" or "freeze", x + (b4 + 3) * 2, cy, b4, 22, { active = clip.freeze_frame ~= nil, ghost = clip.freeze_frame == nil, font = UI.fonts.xs, align = "center" }) then
            if clip.freeze_frame ~= nil then clip.freeze_frame = nil; dirty_nle_sync = true; dirty_render = true
            else run_clip_cmd({ op = "freeze", track_id = track.id, clip_id = clip.id, frame = cur_frame() }) end
        end
        if UI.button("cl_cfx", "Clip FX", x + (b4 + 3) * 3, cy, w - (b4 + 3) * 3, 22, { primary = true, font = UI.fonts.xs, align = "center" }) then
            video_fx_scope = "clip"; active_panel = "layers"; panel_scroll.layers = 0
        end
        cy = cy + 28
    end

    -- Clip-in Transitions (Doc 3 §7.6 — Dithering-Specific & Classic Two-Input Transitions!)
    love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_muted)
    love.graphics.print("TRANSITION IN", x, cy); cy = cy + 16
    local cur_tr = clip.transition_in and clip.transition_in.kind or "none"
    local tr_opts = {
        { "none", "None" }, { "cross_dissolve", "Dissolve" }, { "ordered_dissolve", "Bayer" },
        { "palette_morph", "PalMorph" }, { "pixel_dissolve", "Pixel" }, { "signal_tear", "SigTear" },
        { "datamosh_bridge", "MoshBrdg" }, { "halftone_wipe", "Halftone" }, { "crt_power_cycle", "CRT Off" },
    }
    local tb3 = math.floor((w - 8) / 3)
    for i, to in ipairs(tr_opts) do
        local col = (i - 1) % 3
        local act = (cur_tr == to[1])
        if UI.button("tr_k_" .. to[1], to[2], x + col * (tb3 + 4), cy, tb3, 22, { active = act, ghost = not act, font = UI.fonts.xs, align = "center" }) then
            if to[1] == "none" then
                clip.transition_in = nil
            else
                clip.transition_in = clip.transition_in or { duration_frames = 15, alignment = "center", angle_deg = 0, cell_size = 4, softness = 0.04, seed = 42, color = { 0, 0, 0 }, audio_crossfade = true }
                clip.transition_in.kind = to[1]
            end
            dirty_nle_sync = true; dirty_render = true
        end
        if col == 2 or i == #tr_opts then cy = cy + 25 end
    end
    if clip.transition_in then
        local td, ctd, htd = UI.slider("tr_dur", "transition duration", clip.transition_in.duration_frames or 15, 2, 90, x, cy, w, { int = true, default = 15, suffix = "f" })
        if ctd then clip.transition_in.duration_frames = td; dirty_nle_sync = true; dirty_render = true end; cy = cy + htd
    end

    return cy - y + 24
end

local function draw_palette_panel(x, y, w)
    local cy = y
    local ac = active_dither_cfg(false)
    local p = ac.palette

    local b3 = math.floor((w - 8) / 3)
    if UI.button("p_bw", "Black & White", x, cy, b3, 26, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        set_quick_colors({ { 0, 0, 0 }, { 255, 255, 255 } }, "black & white", true)
    end
    if UI.button("p_rb", "Red & Blue", x + b3 + 4, cy, b3, 26, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        set_quick_colors({ { 18, 42, 168 }, { 236, 30, 50 } }, "red & blue only", true)
    end
    if UI.button("p_bwr", "B / W / Red", x + (b3 + 4) * 2, cy, w - (b3 + 4) * 2, 26, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        set_quick_colors({ { 8, 8, 10 }, { 218, 28, 52 }, { 248, 246, 240 } }, "black / white / red", false)
    end
    cy = cy + 34

    local ns, ch, h = UI.switcher("pal_src", "palette mode", {
        { label = "custom", value = "Custom" },
        { label = "presets (" .. #catalog.palettes .. ")", value = "Preset" },
        { label = "uniform", value = "UniformLevels" },
    }, p.source, x, cy, w)
    if ch then
        local tp = active_dither_cfg(true).palette
        tp.source = ns; tp.use_custom_duotone = false; mark_dither_dirty()
    end
    cy = cy + h

    if p.source == "Custom" then
        local exp, gh = UI.group_header("grp_pext", "auto-extract", groups.pal_extract, x, cy, w)
        groups.pal_extract = exp; cy = cy + gh
        if groups.pal_extract then
            local ec, cec, hec = UI.slider("pal_ecnt", "color count", pal_ui.extract_count, 2, 64, x, cy, w, { int = true, default = 16 })
            if cec then pal_ui.extract_count = ec end; cy = cy + hec
            local bw = (w - 6) * 0.5
            if UI.button("pal_mc", "median cut", x, cy, bw, 28, { align = "center", font = UI.fonts.sm }) then
                engine:extract_palette(pal_ui.extract_count, false)
                local ext = engine:get_config()
                if workspace_tab == "video" then
                    active_dither_cfg(true).palette = deep_copy(ext.palette)
                    mark_dither_dirty()
                else
                    config = ext; status = engine:get_status(); dirty_histogram = true
                end
                notify("extracted " .. #ext.palette.custom_colors .. " colors")
            end
            if UI.button("pal_km", "k-means oklab", x + bw + 6, cy, bw, 28, { align = "center", font = UI.fonts.sm }) then
                engine:extract_palette(pal_ui.extract_count, true)
                local ext = engine:get_config()
                if workspace_tab == "video" then
                    active_dither_cfg(true).palette = deep_copy(ext.palette)
                    mark_dither_dirty()
                else
                    config = ext; status = engine:get_status(); dirty_histogram = true
                end
                notify("extracted " .. #ext.palette.custom_colors .. " colors (oklab)")
            end
            cy = cy + 36
        end

        local cols, gap = 8, 4
        local sz = math.floor((w - gap * (cols - 1)) / cols)
        for i, col in ipairs(p.custom_colors) do
            if UI.color_swatch("sw_" .. i, col, x + ((i - 1) % cols) * (sz + gap), cy + math.floor((i - 1) / cols) * (sz + gap), sz, sz, pal_ui.selected_swatch == i) then
                pal_ui.selected_swatch = i
            end
        end
        cy = cy + math.max(1, math.ceil(#p.custom_colors / cols)) * (sz + gap) + 10

        local bw3 = math.floor((w - 8) / 3)
        if UI.button("sw_add", "+ add", x, cy, bw3, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            local tp = active_dither_cfg(true).palette
            tp.custom_colors[#tp.custom_colors + 1] = { 236, 30, 50 }; pal_ui.selected_swatch = #tp.custom_colors; mark_dither_dirty()
        end
        if UI.button("sw_del", "- del", x + bw3 + 4, cy, bw3, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) and #p.custom_colors > 2 then
            local tp = active_dither_cfg(true).palette
            table.remove(tp.custom_colors, math.min(pal_ui.selected_swatch, #tp.custom_colors))
            pal_ui.selected_swatch = math.max(1, math.min(pal_ui.selected_swatch, #tp.custom_colors)); mark_dither_dirty()
        end
        if UI.button("sw_rev", "invert", x + (bw3 + 4) * 2, cy, w - (bw3 + 4) * 2, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            local tp = active_dither_cfg(true).palette
            for i = 1, math.floor(#tp.custom_colors / 2) do
                tp.custom_colors[i], tp.custom_colors[#tp.custom_colors - i + 1] = tp.custom_colors[#tp.custom_colors - i + 1], tp.custom_colors[i]
            end
            mark_dither_dirty()
        end
        cy = cy + 32

        if p.custom_colors[pal_ui.selected_swatch] then
            local chg, eh = draw_rgb_and_chips("sw_ed", p.custom_colors[pal_ui.selected_swatch], x, cy, w)
            if chg then
                local tp = active_dither_cfg(true).palette
                if tp ~= p then tp.custom_colors = deep_copy(p.custom_colors); tp.source = "Custom" end
                mark_dither_dirty()
            end
            cy = cy + eh
        end
    elseif p.source == "Preset" then
        local exp, gh = UI.group_header("grp_plist", "built-in palettes", groups.pal_list, x, cy, w)
        groups.pal_list = exp; cy = cy + gh
        if groups.pal_list then
            local list_h, item_h = 260, 34
            local max_s = math.max(0, #catalog.palettes * item_h - list_h + 6)
            palette_list_scroll = math.max(0, math.min(max_s, palette_list_scroll))
            pal_box_rect = { x = x, y = cy, w = w, h = list_h }
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", x, cy, w, list_h)
            UI.dotted_rect(x, cy, w, list_h)
            local prev_c = UI.clip_rect
            UI.set_clip(x + 2, cy + 2, w - 4, list_h - 4)
            local iy = cy + 4 - palette_list_scroll
            for _, pal in ipairs(catalog.palettes) do
                if iy + item_h >= cy and iy <= cy + list_h then
                    local sel = (p.preset_id == pal.id)
                    if UI.in_rect(x + 4, iy, w - 12, item_h - 2) and UI.pressed then
                        local tp = active_dither_cfg(true).palette
                        tp.source = "Preset"; tp.preset_id = pal.id; tp.use_custom_duotone = false; mark_dither_dirty()
                    end
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(sel and UI.theme.text or UI.theme.text_dim)
                    love.graphics.print((sel and "[*] " or "[ ] ") .. pal.name:lower(), x + 8, iy + 2)
                    local max_sw = math.min(#pal.colors, 24)
                    local sw_w = math.min(13, (w - 24) / math.max(1, max_sw))
                    for ci = 1, max_sw do
                        local c = pal.colors[ci]
                        love.graphics.setColor(c[1] / 255, c[2] / 255, c[3] / 255, 1)
                        love.graphics.rectangle("fill", x + 8 + (ci - 1) * sw_w, iy + 18, math.max(2, sw_w - 1), 9)
                    end
                end
                iy = iy + item_h
            end
            if prev_c then UI.set_clip(prev_c.x, prev_c.y, prev_c.w, prev_c.h) else UI.set_clip(nil) end
            cy = cy + list_h + 8
        end
        if UI.button("p_edit_this", "customize these colors...", x, cy, w, 28, { align = "center", font = UI.fonts.sm }) then
            promote_to_custom_colors(); mark_dither_dirty()
        end
        cy = cy + 36
    else
        local mo, cmo, hmo = UI.toggle("pal_mono", "monochrome ramp", p.uniform_monochrome, x, cy, w)
        if cmo then active_dither_cfg(true).palette.uniform_monochrome = mo; mark_dither_dirty() end; cy = cy + hmo
        local lr, cr, hr = UI.slider("pal_lr", p.uniform_monochrome and "shades" or "red levels", p.levels_r, 2, 16, x, cy, w, { int = true, default = 4 })
        if cr then active_dither_cfg(true).palette.levels_r = lr; mark_dither_dirty() end; cy = cy + hr
        if not p.uniform_monochrome then
            local lg, cg, hg = UI.slider("pal_lg", "green levels", p.levels_g, 2, 16, x, cy, w, { int = true, default = 4 })
            if cg then active_dither_cfg(true).palette.levels_g = lg; mark_dither_dirty() end; cy = cy + hg
            local lb, cb, hb = UI.slider("pal_lb", "blue levels", p.levels_b, 2, 16, x, cy, w, { int = true, default = 4 })
            if cb then active_dither_cfg(true).palette.levels_b = lb; mark_dither_dirty() end; cy = cy + hb
        end
    end

    local bw = (w - 6) * 0.5
    if UI.button("pal_imp", "import .gpl", x, cy, bw, 28, { ghost = true, align = "center", font = UI.fonts.sm }) then
        local path, dlg_err = Dialogs.open_file("Import Palette", "Palettes", "*.gpl *.hex *.pal")
        if dlg_err then notify(dlg_err, true)
        elseif path then open_path_auto(path) end
    end
    if UI.button("pal_exp", "export .gpl", x + bw + 6, cy, bw, 28, { ghost = true, align = "center", font = UI.fonts.sm }) then
        local path, dlg_err = Dialogs.save_file("Export Palette (.gpl)", "palette.gpl", "Palette", "*.gpl")
        if dlg_err then notify(dlg_err, true)
        elseif path and engine:export_palette_gpl(path, "Undithered") then notify("exported .gpl") end
    end
    return cy + 36 - y + 20
end

local function draw_adjust_panel(x, y, w)
    local cy = y
    local ac = active_dither_cfg(false)
    local a = ac.adjust

    local e1, g1 = UI.group_header("grp_apx", "pixelation & geometry", groups.adj_pixel, x, cy, w)
    groups.adj_pixel = e1; cy = cy + g1
    if groups.adj_pixel then
        local ps, c, h = UI.slider("a_ps", "pixel scale", a.pixel_scale, 1, 16, x, cy, w, { int = true, default = 1, suffix = "x" })
        if c then active_dither_cfg(true).adjust.pixel_scale = ps; mark_dither_dirty() end; cy = cy + h
        local up, cu, hu = UI.toggle("a_up", "crisp nearest upscale", a.upscale_output, x, cy, w)
        if cu then active_dither_cfg(true).adjust.upscale_output = up; mark_dither_dirty() end; cy = cy + hu
        local b3 = math.floor((w - 8) / 3)
        if UI.button("a_fh", "flip h", x, cy, b3, 26, { active = a.flip_h, align = "center", font = UI.fonts.xs }) then
            local ta = active_dither_cfg(true).adjust; ta.flip_h = not ta.flip_h; mark_dither_dirty()
        end
        if UI.button("a_fv", "flip v", x + b3 + 4, cy, b3, 26, { active = a.flip_v, align = "center", font = UI.fonts.xs }) then
            local ta = active_dither_cfg(true).adjust; ta.flip_v = not ta.flip_v; mark_dither_dirty()
        end
        if UI.button("a_rot", "rot 90°", x + (b3 + 4) * 2, cy, w - (b3 + 4) * 2, 26, { align = "center", font = UI.fonts.xs }) then
            local ta = active_dither_cfg(true).adjust; ta.rotate_90 = (ta.rotate_90 + 1) % 4; mark_dither_dirty(); view.fit_needed = true
        end
        cy = cy + 34
    end

    local e2, g2 = UI.group_header("grp_atone", "tone & color", groups.adj_tone, x, cy, w)
    groups.adj_tone = e2; cy = cy + g2
    if groups.adj_tone then
        for _, s in ipairs({
            { "a_exp", "exposure",    "exposure",   -2.0, 2.0, 0.0 },
            { "a_bri", "brightness",  "brightness", -0.6, 0.6, 0.0 },
            { "a_con", "contrast",    "contrast",   -0.8, 1.5, 0.0 },
            { "a_gam", "gamma",       "gamma",       0.25, 2.8, 1.0 },
            { "a_sat", "saturation",  "saturation", -1.0, 1.5, 0.0 },
            { "a_hue", "hue shift",   "hue_shift", -180, 180, 0.0 },
            { "a_sh",  "sharpen",     "sharpen",     0.0, 2.0, 0.0 },
            { "a_bl",  "blur",        "blur",        0.0, 8.0, 0.0 },
            { "a_ed",  "sobel edge",  "sobel_edge_mix", 0.0, 1.0, 0.0 },
        }) do
            local v, ch, sh = UI.slider(s[1], s[2], a[s[3]], s[4], s[5], x, cy, w, { default = s[6] })
            if ch then active_dither_cfg(true).adjust[s[3]] = v; mark_dither_dirty() end; cy = cy + sh
        end
        local gm, cgm, hgm = UI.switcher("a_gray", "grayscale", {
            { label = "off", value = "None" }, { label = "luma", value = "Rec709" },
            { label = "desat", value = "Desaturate" }, { label = "R", value = "RedChannel" },
            { label = "G", value = "GreenChannel" }, { label = "B", value = "BlueChannel" },
        }, a.grayscale, x, cy, w)
        if cgm then active_dither_cfg(true).adjust.grayscale = gm; mark_dither_dirty() end; cy = cy + hgm
        local inv, cinv, hinv = UI.toggle("a_inv", "invert colors", a.invert, x, cy, w)
        if cinv then active_dither_cfg(true).adjust.invert = inv; mark_dither_dirty() end; cy = cy + hinv
    end

    return cy - y + 24
end

local function draw_presets_panel(x, y, w)
    local cy = y
    if UI.button("pr_open_lab", "Open Editable Preset Lab...", x, cy, w, 30, { primary = true, align = "center", font = UI.fonts.sm }) then
        dither_gallery = false
        preset_lab_open = true
        PresetLab.reload(engine)
    end
    cy = cy + 36

    local e3, g3 = UI.group_header("grp_psty", "curated presets (" .. #catalog.presets .. ")", groups.pr_styles, x, cy, w)
    groups.pr_styles = e3; cy = cy + g3
    if groups.pr_styles then
        for _, pr in ipairs(catalog.presets) do
            local is_sel = (active_preset_id == pr.id)
            local clk, lh = UI.drawer_link("pre_" .. pr.id, pr.name:lower(), is_sel, x, cy, w, { font = UI.fonts.sm, h = 22 })
            if clk then
                -- Instantiate preset cleanly into ONLY the active workspace stack with fresh monotonic IDs! (Doc 3 §4.5, P01/P06!)
                engine:push_undo("preset " .. pr.name)
                local copied = deep_copy(pr.config)
                local has_chain = pr.effect_chain and #pr.effect_chain > 0
                local new_layers = {}
                if has_chain then
                    for _, l in ipairs(pr.effect_chain) do
                        local cl = deep_copy(l)
                        local nid = (nle.next_id or 100) + 1; nle.next_id = nid + 1
                        cl.id = nid
                        new_layers[#new_layers + 1] = cl
                    end
                else
                    local dl = make_default_fx_layer("Dither", copied)
                    dl.name = "Dither: " .. pr.name
                    new_layers = { dl }
                end
                local stack = active_fx_stack()
                for i = #stack, 1, -1 do stack[i] = nil end
                for _, nl in ipairs(new_layers) do stack[#stack + 1] = nl end
                if workspace_tab == "image" then
                    nle.image_stack_mode = "explicit_stack"
                    config = copied
                end
                set_selected_fx_id(new_layers[#new_layers].id)
                dirty_nle_sync = true; dirty_render = true
                active_preset_id = pr.id
                notify("preset: " .. pr.name:lower() .. " (" .. #new_layers .. " pass" .. (#new_layers == 1 and "" or "es") .. ")")
            end
            cy = cy + lh
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.printf(pr.description:lower(), x + 22, cy - 2, w - 22)
            cy = cy + 23
        end
    end

    local e2, g2 = UI.group_header("grp_pjson", "preset json (v2 / cli)", groups.pr_json, x, cy, w)
    groups.pr_json = e2; cy = cy + g2
    if groups.pr_json then
        local bw = (w - 6) * 0.5
        if UI.button("pr_save", "save .json", x, cy, bw, 28, { ghost = true, align = "center", font = UI.fonts.sm }) then
            local path, dlg_err = Dialogs.save_file("Save Preset JSON v2", "look.undither-preset.json", "Undithered Preset", "*.json")
            if dlg_err then notify(dlg_err, true)
            elseif path then
                -- Serialize ONLY the active workspace's actual stack as v2 undithered.preset! (Doc 3 §4.3, P05!)
                local stack = active_fx_stack()
                local stages = json.array()
                for i, l in ipairs(stack) do
                    stages[#stages + 1] = json.object({ local_id = "stage_" .. tostring(i), layer = deep_copy(l) })
                end
                if #stages == 0 then
                    stages[1] = json.object({ local_id = "dither_1", layer = make_default_fx_layer("Dither", active_dither_cfg(false)) })
                end
                local rec = json.object({
                    format = "undithered.preset",
                    schema_version = 2,
                    preset_id = "usr:exported_" .. tostring(os.time() % 100000),
                    revision = 1,
                    name = path:match("([^/]+)$") or "Saved Preset",
                    description = "Exported from " .. workspace_tab .. " workspace",
                    author = "User",
                    kind = (#stages > 1) and "effect_stack" or "effect",
                    builtin = false,
                    favorite = false,
                    tags = json.array({ workspace_tab }),
                    requires_temporal = false,
                    stages = stages,
                    macros = json.array(),
                })
                local f = io.open(path, "w")
                if f then f:write(json.encode(rec)); f:close(); notify("saved v2 preset (" .. workspace_tab .. " stack)") end
            end
        end
        if UI.button("pr_load", "load .json", x + bw + 6, cy, bw, 28, { ghost = true, align = "center", font = UI.fonts.sm }) then
            local path, dlg_err = Dialogs.open_file("Load Preset JSON", "JSON Preset", "*.json")
            if dlg_err then notify(dlg_err, true)
            elseif path then open_path_auto(path) end
        end
        cy = cy + 36
    end
    return cy - y + 24
end

-- Project Resolution & Framerate Settings (Editable Live Anytime!)
local function draw_project_panel(x, y, w)
    local cy = y
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print(string.format("canvas: %dx%d · %.2f fps", nle.width or 1920, nle.height or 1080, nle.fps or 30), x, cy)
    cy = cy + 22

    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print("ASPECT RATIO & RESOLUTION PRESETS", x, cy)
    cy = cy + 16

    local bw = math.floor((w - 6) * 0.5)
    for i, tpl in ipairs(PROJECT_TEMPLATES) do
        local col = (i - 1) % 2
        local is_cur = (nle.width == tpl.w and nle.height == tpl.h)
        local lbl = tpl.name .. " (" .. tpl.w .. "x" .. tpl.h .. ")"
        if #lbl > 21 then lbl = tpl.aspect .. " " .. tpl.w .. "x" .. tpl.h end
        if UI.button("pres_" .. tpl.id, lbl, x + col * (bw + 6), cy, bw, 25, { active = is_cur, ghost = not is_cur, font = UI.fonts.xs, align = "center" }) then
            set_nle_resolution(tpl.w, tpl.h)
            set_nle_fps(tpl.fps)
            notify(string.format("project: %dx%d @ %gfps", tpl.w, tpl.h, tpl.fps))
        end
        if col == 1 or i == #PROJECT_TEMPLATES then cy = cy + 29 end
    end
    cy = cy + 6

    local nw, cw_c, hw = UI.slider("pr_w", "width (px)", nle.width or 1920, 128, 3840, x, cy, w, { int = true, step = 2, default = 1920 })
    if cw_c then set_nle_resolution(nw, nle.height or 1080) end; cy = cy + hw
    local nh, ch_c, hh = UI.slider("pr_h", "height (px)", nle.height or 1080, 128, 2160, x, cy, w, { int = true, step = 2, default = 1080 })
    if ch_c then set_nle_resolution(nle.width or 1920, nh) end; cy = cy + hh

    local fp, cf, hf = UI.switcher("pr_fps_q", "framerate (fps)", {
        { label = "12", value = 12 }, { label = "15", value = 15 }, { label = "24", value = 24 },
        { label = "29.97", value = 29.97 }, { label = "30", value = 30 }, { label = "60", value = 60 },
    }, nle.fps or 30, x, cy, w)
    if cf then set_nle_fps(fp) end; cy = cy + hf

    local fsl, cf2, hf2 = UI.slider("pr_fps_c", "custom fps", nle.fps or 30, 1, 120, x, cy, w, { default = 30, fmt = "%.2f" })
    if cf2 then set_nle_fps(fsl) end; cy = cy + hf2

    local lk, clk, hlk = UI.toggle("pr_lock", "lock canvas size on media drop", nle.lock_canvas == true, x, cy, w)
    if clk then nle.lock_canvas = lk; dirty_nle_sync = true end; cy = cy + hlk

    return cy - y + 24
end

-- New Project Panel with Aspect Ratio & Resolution Templates
local function draw_new_project_panel(x, y, w)
    local cy = y
    local np = new_proj_ui
    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text)
    love.graphics.print("NEW PROJECT TEMPLATE", x, cy)
    cy = cy + 24

    local m, cm, hm = UI.switcher("np_mode", "workspace", {
        { label = "video timeline", value = "video" },
        { label = "image canvas", value = "image" },
    }, np.mode, x, cy, w)
    if cm then np.mode = m end; cy = cy + hm

    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print("ASPECT RATIO TEMPLATES", x, cy)
    cy = cy + 16

    local bw = math.floor((w - 6) * 0.5)
    for i, tpl in ipairs(PROJECT_TEMPLATES) do
        local col = (i - 1) % 2
        local sel = (np.template_idx == i)
        local lbl = tpl.aspect .. " " .. tpl.w .. "x" .. tpl.h
        if UI.button("npt_" .. i, lbl, x + col * (bw + 6), cy, bw, 26, { active = sel, ghost = not sel, font = UI.fonts.xs, align = "center" }) then
            np.template_idx = i
            np.width = tpl.w
            np.height = tpl.h
            np.fps = tpl.fps
        end
        if col == 1 or i == #PROJECT_TEMPLATES then cy = cy + 30 end
    end
    cy = cy + 6

    local nw, cw_c, hw = UI.slider("np_w", "width (px)", np.width, 128, 3840, x, cy, w, { int = true, step = 2, default = 1920 })
    if cw_c then np.width = nw; np.template_idx = 0 end; cy = cy + hw
    local nh, ch_c, hh = UI.slider("np_h", "height (px)", np.height, 128, 2160, x, cy, w, { int = true, step = 2, default = 1080 })
    if ch_c then np.height = nh; np.template_idx = 0 end; cy = cy + hh

    if np.mode == "video" then
        local fp, cf, hf = UI.switcher("np_fps", "framerate", {
            { label = "12", value = 12 }, { label = "24", value = 24 },
            { label = "29.97", value = 29.97 }, { label = "30", value = 30 }, { label = "60", value = 60 },
        }, np.fps, x, cy, w)
        if cf then np.fps = fp end; cy = cy + hf
    end

    local lk, clk, hlk = UI.switcher("np_look", "starter look", {
        { label = "clean", value = "clean" },
        { label = "1-bit noir", value = "noir_statue_1bit" },
        { label = "game boy", value = "gameboy" },
        { label = "vhs", value = "vhs" },
    }, np.look, x, cy, w)
    if clk then np.look = lk end; cy = cy + hlk + 6

    if UI.button("np_go", "Create New Project", x, cy, w, 34, { primary = true, align = "center" }) then
        create_new_project()
    end
    cy = cy + 42

    local b2 = math.floor((w - 6) * 0.5)
    if UI.button("np_open", "Open .undither...", x, cy, b2, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        load_project()
    end
    if UI.button("np_saveas", "Save As...", x + b2 + 6, cy, w - b2 - 6, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        save_project(true)
    end
    return cy + 36 - y + 20
end

local function draw_export_panel(x, y, w)
    local cy = y
    local eo = video.export_opts
    local nf, cf, hf = UI.switcher("v_fmt", "output format", {
        { label = "nvenc", value = "mp4_nvenc" }, { label = "x264", value = "mp4_x264" },
        { label = "gif", value = "gif" }, { label = "webp", value = "webp" }, { label = "png-seq", value = "png_seq" },
    }, eo.format, x, cy, w)
    if cf then eo.format = nf end; cy = cy + hf

    -- Export Resolution override
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    local res_lbl = (eo.export_width > 0 and eo.export_height > 0)
        and string.format("EXPORT RESOLUTION (%dx%d)", eo.export_width, eo.export_height)
        or string.format("EXPORT RESOLUTION (MATCH %dx%d)", nle.width or 1920, nle.height or 1080)
    love.graphics.print(res_lbl, x, cy)
    cy = cy + 16
    local b3 = math.floor((w - 8) / 3)
    local res_presets = {
        { "match", 0, 0 }, { "1080p", 1920, 1080 }, { "720p", 1280, 720 },
        { "9:16", 1080, 1920 }, { "1:1", 1080, 1080 }, { "480p", 720, 480 },
    }
    for i, rp in ipairs(res_presets) do
        local col = (i - 1) % 3
        local act = (eo.export_width == rp[2] and eo.export_height == rp[3])
        if UI.button("er_" .. i, rp[1], x + col * (b3 + 4), cy, b3, 22, { active = act, ghost = not act, font = UI.fonts.xs, align = "center" }) then
            eo.export_width, eo.export_height = rp[2], rp[3]
        end
        if col == 2 or i == #res_presets then cy = cy + 26 end
    end
    local ew, cew, hew = UI.slider("ex_w", "custom width (0=proj)", eo.export_width, 0, 3840, x, cy, w, { int = true, step = 2, default = 0 })
    if cew then eo.export_width = ew; if ew > 0 and eo.export_height == 0 then eo.export_height = nle.height or 1080 end end; cy = cy + hew
    local eh, ceh, heh = UI.slider("ex_h", "custom height (0=proj)", eo.export_height, 0, 2160, x, cy, w, { int = true, step = 2, default = 0 })
    if ceh then eo.export_height = eh; if eh > 0 and eo.export_width == 0 then eo.export_width = nle.width or 1920 end end; cy = cy + heh

    -- Export Framerate override
    local ef, cef, hef = UI.switcher("ex_fps", "export fps", {
        { label = "match", value = 0 }, { label = "12", value = 12 }, { label = "24", value = 24 },
        { label = "29.97", value = 29.97 }, { label = "30", value = 30 }, { label = "60", value = 60 },
    }, eo.export_fps, x, cy, w)
    if cef then eo.export_fps = ef end; cy = cy + hef

    local crf, ccrf, hcrf = UI.slider("v_crf", "quality (crf)", eo.crf, 12, 32, x, cy, w, { int = true, default = 18 })
    if ccrf then eo.crf = crf end; cy = cy + hcrf

    local ka, cka, hka = UI.toggle("v_aud", "keep V1 audio (when 1x)", eo.keep_audio, x, cy, w)
    if cka then eo.keep_audio = ka end; cy = cy + hka

    local es = video.export_status
    if es and es.active then
        local pct = es.current_frame / math.max(1, es.total_frames)
        UI.set_color(UI.theme.surface); love.graphics.rectangle("fill", x, cy, w, 26)
        UI.set_color(UI.theme.primary_bg); love.graphics.rectangle("fill", x, cy, w * pct, 26)
        UI.dotted_rect(x, cy, w, 26)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(pct > 0.45 and UI.theme.primary_text or UI.theme.text)
        love.graphics.printf(string.format("rendering %d/%d (%.1f fps)", es.current_frame, es.total_frames, es.fps), x, cy + 7, w, "center")
        cy = cy + 32
        if UI.button("v_cancel", "cancel render", x, cy, w, 30, { danger = true, align = "center" }) then
            engine:cancel_video_export()
        end
        cy = cy + 38
    else
        if UI.button("v_go", "Render Multi-Track Video...", x, cy, w, 34, { primary = true, align = "center" }) then
            start_video_export_flow()
        end
        cy = cy + 40
    end

    -- Snapshot-Based Export Queue & Delivery Profiles (Doc 3 §11.3, V16/V20!)
    UI.dotted_hline(x, cy, w); cy = cy + 8
    love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.kf_active)
    love.graphics.print("DELIVERY PROFILES & SNAPSHOT QUEUE", x, cy); cy = cy + 18

    local profs = (catalog and catalog.export_profiles) or {}
    local pb2 = math.floor((w - 6) * 0.5)
    for i, pr in ipairs(profs) do
        local col = (i - 1) % 2
        local act = (export_profile_id == pr.id)
        local short = pr.label:sub(1, 20)
        if UI.button("eq_p_" .. pr.id, short, x + col * (pb2 + 6), cy, pb2, 22, { active = act, ghost = not act, font = UI.fonts.xs, align = "center" }) then
            export_profile_id = pr.id
        end
        if col == 1 or i == #profs then cy = cy + 25 end
    end
    local uwa, cuwa, huwa = UI.toggle("eq_wa", "export work area [I..O] only", export_use_work_area, x, cy, w)
    if cuwa then export_use_work_area = uwa end; cy = cy + huwa

    local qbw = math.floor((w - 6) * 0.65)
    if UI.button("eq_add", "+ Add Snapshot to Queue", x, cy, qbw, 26, { align = "center", font = UI.fonts.xs }) then
        local ext = "mp4"
        for _, pr in ipairs(profs) do if pr.id == export_profile_id then ext = pr.extension end end
        local p, dlg_err = Dialogs.save_file("Queue Export Output", "undithered_export." .. ext, "Output", "*." .. ext)
        if dlg_err then notify(dlg_err, true)
        elseif p then
            if not commit_nle_to_engine() then return end
            if not commit_config_to_engine() then return end
            local sf = (export_use_work_area and nle.work_in) or 0
            local ef = (export_use_work_area and nle.work_out) or 0
            local jid = engine:enqueue_export({
                output_path = p,
                profile = export_profile_id,
                width = eo.export_width or 0,
                height = eo.export_height or 0,
                fps = eo.export_fps or 0,
                start_frame = sf,
                end_frame = ef,
                keep_audio = eo.keep_audio,
                crf = eo.crf,
            })
            export_queue_list = engine:get_export_queue()
            if jid and jid > 0 then notify("queued immutable export job #" .. tostring(jid))
            else notify("failed to queue export job", true) end
        end
    end
    if UI.button("eq_clr", "Clear Done", x + qbw + 6, cy, w - qbw - 6, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        engine:clear_finished_exports()
        export_queue_list = engine:get_export_queue()
    end
    cy = cy + 32

    for _, job in ipairs(export_queue_list or {}) do
        UI.set_color(UI.theme.surface); love.graphics.rectangle("fill", x, cy, w, 42)
        UI.dotted_rect(x, cy, w, 42)
        love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text)
        love.graphics.print(string.format("#%d %s [%s]", job.job_id, (job.label or ""):sub(1, 18), job.status or ""), x + 6, cy + 4)
        local detail = string.format("%dx%d · %d%%", job.width or 0, job.height or 0, math.floor((job.progress or 0) * 100))
        if job.verification and job.verification.verified then
            detail = string.format("OK %s %s %.1fs", job.verification.codec or "", job.verification.pix_fmt or "", job.verification.duration_sec or 0)
        elseif job.error then
            detail = "ERR: " .. tostring(job.error):sub(1, 28)
        end
        UI.set_color(job.error and UI.theme.danger or UI.theme.text_muted)
        love.graphics.print(detail, x + 6, cy + 22)
        if job.status == "running" or job.status == "queued" then
            if UI.button("eq_c_" .. job.job_id, "x", x + w - 22, cy + 10, 18, 20, { danger = true, font = UI.fonts.xs, align = "center" }) then
                engine:cancel_export_job(job.job_id)
                export_queue_list = engine:get_export_queue()
            end
        end
        cy = cy + 46
    end
    return cy - y + 24
end

-- ---------------------------------------------------------------------------
-- Column 2 Shell: `.control-panel`
-- ---------------------------------------------------------------------------

local function draw_control_panel(th)
    local px = DRAWER_W
    local pw = PANEL_W
    local pad = 14
    local cw = pw - pad * 2

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", px, 0, pw, th)
    UI.dotted_vline(px, 0, th)
    UI.dotted_vline(px + pw - 1, 0, th)

    local up_lbl = (workspace_tab == "video") and "Add video / image clip" or "Upload image"
    if UI.button("btn_upload", up_lbl, px + pad, 12, cw, 36, { shortcut = "Ctrl O" }) then
        open_media_dialog()
    end
    local fname = (status and status.source_path and (status.source_path:match("[^/]+$") or status.source_path)) or "none"
    if #fname > 36 then fname = fname:sub(1, 33) .. "..." end
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(fname, px + pad, 52)

    local body_y = UPLOAD_H
    local body_h = math.max(60, th - UPLOAD_H - FOOTER_H)
    local scroll = panel_scroll[active_panel] or 0

    UI.set_clip(px + 1, body_y, pw - 2, body_h)
    local drawn_h = 0
    if active_panel == "dither" then drawn_h = draw_dither_panel(px + pad, body_y + 4 - scroll, cw)
    elseif active_panel == "layers" then drawn_h = draw_layers_panel(px + pad, body_y + 4 - scroll, cw)
    elseif active_panel == "palette" then drawn_h = draw_palette_panel(px + pad, body_y + 4 - scroll, cw)
    elseif active_panel == "adjust" then drawn_h = draw_adjust_panel(px + pad, body_y + 4 - scroll, cw)
    elseif active_panel == "clip" then drawn_h = draw_clip_panel(px + pad, body_y + 4 - scroll, cw)
    elseif active_panel == "project" then drawn_h = draw_project_panel(px + pad, body_y + 4 - scroll, cw)
    elseif active_panel == "new_proj" then drawn_h = draw_new_project_panel(px + pad, body_y + 4 - scroll, cw)
    elseif active_panel == "presets" then drawn_h = draw_presets_panel(px + pad, body_y + 4 - scroll, cw)
    elseif active_panel == "export" then drawn_h = draw_export_panel(px + pad, body_y + 4 - scroll, cw) end
    panel_content_h[active_panel] = drawn_h
    UI.set_clip(nil)

    local max_s = math.max(0, drawn_h - body_h)
    if max_s > 0 then
        panel_scroll[active_panel] = math.min(panel_scroll[active_panel], max_s)
        local bh = math.max(20, body_h * (body_h / drawn_h))
        local by = body_y + (panel_scroll[active_panel] / max_s) * (body_h - bh)
        UI.set_color(UI.theme.border_dotted)
        love.graphics.rectangle("fill", px + pw - 4, by, 2, bh)
    else
        panel_scroll[active_panel] = 0
    end

    -- Sticky footer
    local fy = th - FOOTER_H
    for i = 0, 11 do
        UI.set_color(UI.theme.bg, (i / 11) * 0.92)
        love.graphics.rectangle("fill", px + 1, fy - 12 + i, pw - 2, 1)
    end
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", px + 1, fy, pw - 2, FOOTER_H)
    UI.dotted_hline(px + 1, fy, pw - 2)

    if workspace_tab == "video" then
        if UI.button("ft_save_v", "Export video", px + pad, fy + 10, cw, 36, { primary = true }) then
            start_video_export_flow()
        end
    else
        if UI.button("ft_save_i", "Save image", px + pad, fy + 10, cw, 36, { primary = true, shortcut = "Ctrl S" }) then
            save_image_dialog()
        end
    end

    local b3 = math.floor((cw - 8) / 3)
    if UI.button("ft_pre", "Presets", px + pad, fy + 52, b3, 24, { active = active_panel == "presets", ghost = active_panel ~= "presets", font = UI.fonts.xs, align = "center" }) then
        active_panel = "presets"; panel_scroll.presets = 0
    end
    -- FX Layers exposed cleanly in BOTH Image AND Video footer! (Doc 3 §3.2, A4 FIXED!)
    if UI.button("ft_fx", "FX Layers", px + pad + b3 + 4, fy + 52, b3, 24, { active = active_panel == "layers", ghost = active_panel ~= "layers", font = UI.fonts.xs, align = "center" }) then
        active_panel = "layers"; panel_scroll.layers = 0
    end
    if UI.button("ft_pal", workspace_tab == "video" and "Save PNG" or "Palette", px + pad + (b3 + 4) * 2, fy + 52, cw - (b3 + 4) * 2, 24, { active = (workspace_tab ~= "video" and active_panel == "palette"), ghost = true, font = UI.fonts.xs, align = "center" }) then
        if workspace_tab == "video" then save_image_dialog() else active_panel = "palette"; panel_scroll.palette = 0 end
    end

    if UI.tooltip and UI.tooltip ~= "" then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.kf_active)
        local tip = UI.tooltip
        if #tip > 46 then tip = tip:sub(1, 44) .. ".." end
        love.graphics.print(tip, px + pad, fy + 82)
    elseif status then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local meta = (workspace_tab == "video")
            and string.format("%dx%d · %gfps · %.1fms", nle.width or status.out_w, nle.height or status.out_h, nle.fps or 30, status.last_render_ms)
            or string.format("%dx%d · %.1fms · %d%%", status.out_w, status.out_h, status.last_render_ms, math.floor(view.zoom * 100 + 0.5))
        love.graphics.print(meta, px + pad, fy + 82)
    end
end

-- ---------------------------------------------------------------------------
-- Column 3: Pure Dark Canvas
-- ---------------------------------------------------------------------------

local function draw_canvas()
    local vx, vy, vw, vh = canvas_rect()
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", vx, vy, vw, vh)
    if not engine or not engine.out_img then return end

    local iw = engine.w * view.zoom
    local ih = engine.h * view.zoom
    local ix = math.floor(vx + vw * 0.5 + view.pan_x - iw * 0.5)
    local iy = math.floor(vy + vh * 0.5 + view.pan_y - ih * 0.5)

    love.graphics.setScissor(vx, vy, vw, vh)
    if view.backdrop == "white" then
        love.graphics.setColor(0.96, 0.96, 0.96, 1)
        love.graphics.rectangle("fill", ix, iy, iw, ih)
    elseif view.backdrop == "black" then
        love.graphics.setColor(0, 0, 0, 1)
        love.graphics.rectangle("fill", ix, iy, iw, ih)
    elseif view.backdrop == "dark" then
        love.graphics.setColor(0.08, 0.08, 0.09, 1)
        love.graphics.rectangle("fill", ix, iy, iw, ih)
    else
        checker_quad:setViewport(0, 0, iw, ih)
        love.graphics.setColor(1, 1, 1, 1)
        love.graphics.draw(checker_img, checker_quad, ix, iy)
    end

    local peek_orig = love.keyboard.isDown("tab") or love.keyboard.isDown("o")
    if peek_orig and engine.orig_img then
        love.graphics.draw(engine.orig_img, ix, iy, 0, view.zoom, view.zoom)
    elseif view.split_compare and engine.orig_img then
        local split_x = math.floor(vx + vw * view.split_pos)
        love.graphics.setScissor(vx, vy, math.max(0, split_x - vx), vh)
        love.graphics.draw(engine.orig_img, ix, iy, 0, view.zoom, view.zoom)
        love.graphics.setScissor(split_x, vy, math.max(0, vx + vw - split_x), vh)
        love.graphics.draw(engine.out_img, ix, iy, 0, view.zoom, view.zoom)
        love.graphics.setScissor(vx, vy, vw, vh)
        UI.set_color(UI.theme.text); love.graphics.rectangle("fill", split_x, vy, 1, vh)
    else
        love.graphics.draw(engine.out_img, ix, iy, 0, view.zoom, view.zoom)
    end

    UI.dotted_rect(ix - 1, iy - 1, iw + 2, ih + 2)

    -- Live Rust Scopes Overlay (Histogram / Luma Waveform / RGB Parade / Vectorscope — Doc 1 §8.1, Doc 3 §§5.4, 7.1)
    if view.show_histogram then
        local sw, sh = 232, 136
        local hx, hy = vx + vw - sw - 14, vy + vh - sh - 14
        UI.set_color(UI.theme.bg, 0.94); love.graphics.rectangle("fill", hx, hy, sw, sh)
        UI.dotted_rect(hx, hy, sw, sh)
        local sb4 = math.floor((sw - 14) / 4)
        for idx, sname in ipairs({ "HIST", "WAVE", "RGB", "VEC" }) do
            local act = (scope_kind_idx == idx - 1)
            if UI.button("sc_m_" .. idx, sname, hx + 4 + (idx - 1) * (sb4 + 2), hy + 3, sb4, 18, { active = act, ghost = not act, font = UI.fonts.xs, align = "center" }) then
                scope_kind_idx = idx - 1
                engine:render_scope(scope_kind_idx, 224, 112)
            end
        end
        if engine.scope_img then
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(engine.scope_img, hx + 4, hy + 22)
        end
    end

    -- Surface non-fatal Engine Warnings cleanly (missing CustomPattern, double bloom, RGB Spectral cost)
    if status and status.warnings and #status.warnings > 0 then
        love.graphics.setFont(UI.fonts.xs)
        local wy = vy + 10
        for _, wmsg in ipairs(status.warnings) do
            local ww = math.min(vw - 24, UI.fonts.xs:getWidth("WARN: " .. wmsg) + 18)
            UI.set_color(UI.theme.bg, 0.90)
            love.graphics.rectangle("fill", vx + 12, wy, ww, 22)
            UI.solid_rect_outline(vx + 12, wy, ww, 22, UI.theme.kf_active)
            UI.set_color(UI.theme.kf_active)
            love.graphics.print("WARN: " .. wmsg, vx + 20, wy + 4)
            wy = wy + 26
        end
    end

    -- Persistent Backend Error Banner (QA-003: failed commits MUST stay clearly visible!)
    if backend_error and backend_error ~= "" then
        love.graphics.setFont(UI.fonts.xs)
        local emsg = "BACKEND ERROR: " .. tostring(backend_error)
        local bw = math.min(vw - 24, UI.fonts.xs:getWidth(emsg) + 46)
        UI.set_color(UI.theme.danger, 0.94)
        love.graphics.rectangle("fill", vx + 12, vy + 42, bw, 26)
        UI.solid_rect_outline(vx + 12, vy + 42, bw, 26, UI.theme.text)
        UI.set_color(UI.theme.primary_text)
        love.graphics.print(emsg, vx + 20, vy + 48)
        if UI.button("dismiss_berr", "x", vx + 12 + bw - 22, vy + 45, 18, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            backend_error = nil
        end
    end

    if toast.timer > 0 and toast.text ~= "" then
        love.graphics.setFont(UI.fonts.sm)
        local tw = UI.fonts.sm:getWidth(toast.text) + 24
        local tx = math.floor(vx + (vw - tw) * 0.5)
        local a = math.min(1.0, toast.timer * 1.5)
        UI.set_color(toast.is_err and UI.theme.danger or UI.theme.primary_bg, a)
        love.graphics.rectangle("fill", tx, vy + 12, tw, 24)
        UI.set_color(UI.theme.primary_text, a)
        love.graphics.print(toast.text, tx + 12, vy + 17)
    end
    love.graphics.setScissor()
end

-- ---------------------------------------------------------------------------
-- Full-Canvas Visual Dither Effects Gallery (All 51 Effects Rendered Live on Default Image!)
-- ---------------------------------------------------------------------------

local function draw_dither_gallery(gx, gy, gw, gh)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", gx, gy, gw, gh)
    UI.dotted_vline(gx, gy, gh)

    local pad = 18
    local header_h = 56
    love.graphics.setFont(UI.fonts.title)
    UI.set_color(UI.theme.text)
    love.graphics.print("DITHER EFFECTS GALLERY", gx + pad, gy + 14)

    -- Category filter bar inside header (dynamic counts from Rust catalog)
    local gc = { All = 0, Ordered = 0, Diffusion = 0, Artistic = 0, Signal = 0 }
    for _, a in ipairs(catalog.algorithms or {}) do
        gc.All = gc.All + 1
        if gc[a.category] ~= nil then gc[a.category] = gc[a.category] + 1 end
    end
    local cats = {
        { id = "All",       lbl = "All (" .. gc.All .. ")" },
        { id = "Ordered",   lbl = "Ordered (" .. gc.Ordered .. ")" },
        { id = "Diffusion", lbl = "Diffusion (" .. gc.Diffusion .. ")" },
        { id = "Artistic",  lbl = "Halftone & Print (" .. gc.Artistic .. ")" },
        { id = "Signal",    lbl = "Signal & Phosphor (" .. gc.Signal .. ")" },
    }
    local fx = gx + pad + 240
    for _, c in ipairs(cats) do
        local bw = UI.fonts.xs:getWidth(c.lbl) + 18
        if fx + bw < gx + gw - 140 then
            local act = (algo_category == c.id)
            if UI.button("gcat_" .. c.id, c.lbl, fx, gy + 13, bw, 28, { active = act, ghost = not act, align = "center", font = UI.fonts.xs }) then
                algo_category = c.id
                gallery.scroll = 0
            end
            fx = fx + bw + 6
        end
    end

    if UI.button("gal_back", "<- Back", gx + gw - 104, gy + 13, 86, 28, { primary = true, align = "center", font = UI.fonts.xs }) then
        dither_gallery = false
        return
    end
    UI.dotted_hline(gx, gy + header_h, gw)

    -- Filter algorithms for current category
    local list = {}
    for _, a in ipairs(catalog.algorithms) do
        if algo_category == "All" or a.category == algo_category then
            list[#list + 1] = a
        end
    end

    local body_y = gy + header_h + 1
    local body_h = math.max(80, gh - header_h - 2)
    local gap = 14
    local cols = math.max(2, math.floor((gw - pad * 2 + gap) / (gallery.thumb_w + 26 + gap)))
    local card_w = math.floor((gw - pad * 2 - gap * (cols - 1)) / cols)
    local thumb_draw_w = card_w - 16
    local thumb_draw_h = math.floor(thumb_draw_w * (gallery.thumb_h / gallery.thumb_w))
    local card_h = thumb_draw_h + 52

    local rows = math.max(1, math.ceil(#list / cols))
    local total_h = pad + rows * (card_h + gap) + pad
    gallery.max_scroll = math.max(0, total_h - body_h)
    gallery.scroll = math.max(0, math.min(gallery.max_scroll, gallery.scroll))

    local cur_algo = active_dither_cfg(false).dither.algorithm
    local gen_budget = 4 -- generate up to 4 thumbnails per frame for zero UI stutter

    UI.set_clip(gx + 1, body_y, gw - 2, body_h)
    for i, a in ipairs(list) do
        local r0 = math.floor((i - 1) / cols)
        local c0 = (i - 1) % cols
        local cx = gx + pad + c0 * (card_w + gap)
        local cy = body_y + pad + r0 * (card_h + gap) - gallery.scroll

        if cy + card_h >= body_y - 40 and cy <= body_y + body_h + 40 then
            -- Lazily render real preview thumbnail of this algorithm on the default test image
            if not gallery.thumbs[a.id] and gen_budget > 0 then
                gallery.thumbs[a.id] = engine:render_algo_preview(a.id, gallery.thumb_w, gallery.thumb_h)
                gen_budget = gen_budget - 1
            end

            local is_cur = (cur_algo == a.id)
            local hov = UI.in_rect(cx, cy, card_w, card_h)
            if hov and UI.pressed then
                -- NEVER clear unrelated passes (Bloom, Grain, etc.) when picking from Gallery! (Doc 3 §3.2, A3/P04 FIXED!)
                engine:push_undo("gallery algorithm " .. a.id)
                local td = active_dither_cfg(true).dither
                td.algorithm = a.id
                if a.id == "SpectralPhosphor" and not td.spectral then
                    td.spectral = Inspector.default_spectral_settings()
                end
                active_preset_id = nil
                mark_dither_dirty()
                dither_gallery = false
                active_panel = "dither"
                notify("applied: " .. a.name:lower())
            end

            UI.set_color(is_cur and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", cx, cy, card_w, card_h)
            if is_cur or hov then
                UI.solid_rect_outline(cx, cy, card_w, card_h, is_cur and UI.theme.kf_active or UI.theme.border_solid)
            else
                UI.dotted_rect(cx, cy, card_w, card_h)
            end

            local thumb = gallery.thumbs[a.id]
            if thumb then
                love.graphics.setColor(1, 1, 1, 1)
                love.graphics.draw(thumb, cx + 8, cy + 8, 0, thumb_draw_w / gallery.thumb_w, thumb_draw_h / gallery.thumb_h)
            else
                UI.set_color(UI.theme.bg)
                love.graphics.rectangle("fill", cx + 8, cy + 8, thumb_draw_w, thumb_draw_h)
            end
            UI.dotted_rect(cx + 8, cy + 8, thumb_draw_w, thumb_draw_h)

            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(is_cur and UI.theme.kf_active or UI.theme.text)
            local nm = a.name:lower()
            local max_c = math.max(8, math.floor((card_w - 16) / 7.8))
            if #nm > max_c then nm = nm:sub(1, max_c - 2) .. ".." end
            love.graphics.print(nm, cx + 8, cy + thumb_draw_h + 14)

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(is_cur and "[*] active" or a.category:lower(), cx + 8, cy + thumb_draw_h + 33)
        end
    end
    UI.set_clip(nil)

    if gallery.max_scroll > 0 then
        local bh = math.max(24, body_h * (body_h / total_h))
        local by = body_y + (gallery.scroll / gallery.max_scroll) * (body_h - bh)
        UI.set_color(UI.theme.text_muted)
        love.graphics.rectangle("fill", gx + gw - 5, by, 3, bh)
    end
end

function love.draw()
    local ww, wh = love.graphics.getDimensions()
    local full_h_mode = dither_gallery or preset_lab_open
    local th = full_h_mode and wh or top_area_height()
    UI.begin_frame()

    if preset_lab_open then
        PresetLab.draw(DRAWER_W, 0, ww - DRAWER_W, wh, engine, catalog, {
            notify = notify,
            find_effect_schema = find_effect_schema,
            make_default_layer = function(k) return make_default_fx_layer(k) end,
            get_active_stack = function() return active_fx_stack() end,
            apply_preset_record = apply_preset_record_to_active,
        })
        draw_drawer(wh)
    elseif dither_gallery then
        draw_dither_gallery(DRAWER_W, 0, ww - DRAWER_W, wh)
        draw_drawer(wh)
    else
        draw_canvas()
        draw_control_panel(th)
        draw_drawer(th)
    end

    -- Shotcut-style Full-Width Bottom Multi-Track Timeline (Video Tab ONLY, hidden during Gallery/Preset Lab!)
    if workspace_tab == "video" and not full_h_mode then
        Timeline.draw(0, th, ww, wh - th, nle, cur_frame(), video.playing, kf_ui.auto_key, {
            smpte_tc = status and status.smpte_tc or nil,
            get_audio_peaks = function(path)
                if not path or path == "" then return nil end
                if audio_peaks_cache[path] == nil then
                    audio_peaks_cache[path] = engine:get_audio_peaks(path) or {}
                end
                return audio_peaks_cache[path]
            end,
            add_audio_clip = function()
                local p, dlg_err = Dialogs.open_file("Add Audio Track Clip", "Audio/Video", "*.wav *.mp3 *.flac *.ogg *.m4a *.mp4 *.mkv")
                if dlg_err then notify(dlg_err, true); return end
                if p then
                    local probe = engine:probe_audio(p)
                    if not probe or not probe.ok or not probe.has_audio or (probe.duration_sec or 0) <= 0 then
                        notify("audio probe failed: " .. tostring((probe and probe.error) or "no audio stream"), true)
                        return
                    end
                    local fps = math.max(1, nle.fps or 30)
                    local real_frames = math.max(1, math.floor(probe.duration_sec * fps + 0.5))
                    engine:push_undo("add audio clip")
                    nle.audio_tracks = nle.audio_tracks or json.array({ json.object({ id = 100, name = "A1", muted = false, solo = false, locked = false, targeted = true, gain_db = 0, pan = 0, clips = json.array() }) })
                    if #nle.audio_tracks == 0 then
                        nle.audio_tracks[1] = json.object({ id = 100, name = "A1", muted = false, solo = false, locked = false, targeted = true, gain_db = 0, pan = 0, clips = json.array() })
                    end
                    local aid = (nle.next_id or 100) + 1; nle.next_id = aid + 1
                    nle.audio_tracks[1].clips[#nle.audio_tracks[1].clips + 1] = json.object({
                        id = aid, name = p:match("[^/]+$") or "Audio", path = p,
                        timeline_start = cur_frame(), in_frame = 0, out_frame = real_frames,
                        source_fps = fps, source_frames = real_frames, speed = 1.0,
                        reverse = false, gain_db = 0.0, fade_in_frames = 0, fade_out_frames = 0, offline = false,
                    })
                    dirty_nle_sync = true; dirty_render = true
                    notify(string.format("added audio on A1 (%.2fs, %dHz)", probe.duration_sec, probe.sample_rate or 48000))
                end
            end,
            add_text_clip = function()
                engine:push_undo("add text clip")
                local ti = Timeline.state.selected_track_idx or 1
                local tr = nle.tracks[ti] or nle.tracks[1]
                local cid = (nle.next_id or 100) + 1; nle.next_id = cid + 1
                tr.clips[#tr.clips + 1] = {
                    id = cid, name = "Title", path = "", is_image = true,
                    clip_kind = "text", text = "UNDITHERED", text_size = 56, text_color = { 255, 255, 255, 255 },
                    source_width = nle.width or 1920, source_height = nle.height or 1080,
                    source_fps = nle.fps or 30, source_frames = 1000000,
                    timeline_start = cur_frame(), in_frame = 0, out_frame = math.floor((nle.fps or 30) * 4),
                    speed = 1.0, reverse = false, opacity = 1.0, blend_mode = "Normal",
                    scale = 1.0, scale_x = 1.0, scale_y = 1.0, pos_x = 0, pos_y = 0,
                }
                Timeline.state.selected_clip_id = cid
                dirty_nle_sync = true; dirty_render = true
                notify("added text clip")
            end,
            add_adj_clip = function()
                engine:push_undo("add adjustment clip")
                local ti = Timeline.state.selected_track_idx or 1
                local tr = nle.tracks[ti] or nle.tracks[1]
                local cid = (nle.next_id or 100) + 1; nle.next_id = cid + 1
                tr.clips[#tr.clips + 1] = {
                    id = cid, name = "Adjustment", path = "", is_image = true,
                    clip_kind = "adjustment",
                    source_width = nle.width or 1920, source_height = nle.height or 1080,
                    source_fps = nle.fps or 30, source_frames = 1000000,
                    timeline_start = cur_frame(), in_frame = 0, out_frame = math.floor((nle.fps or 30) * 5),
                    speed = 1.0, reverse = false, opacity = 1.0, blend_mode = "Normal",
                    effects = { make_default_fx_layer("Bloom") },
                }
                Timeline.state.selected_clip_id = cid
                video_fx_scope = "clip"; active_panel = "layers"
                dirty_nle_sync = true; dirty_render = true
                notify("added adjustment clip (edit Clip FX)")
            end,
            add_marker = function(f)
                nle.markers = nle.markers or {}
                local mid = (nle.next_id or 100) + 1; nle.next_id = mid + 1
                nle.markers[#nle.markers + 1] = { id = mid, frame = f, name = "M" .. (#nle.markers + 1), color = { 235, 190, 50 }, duration = 0 }
                dirty_nle_sync = true; notify("added marker @" .. f)
            end,
            seek = function(f)
                video.playing = false
                safe_seek(f)
            end,
            toggle_play = function() video.playing = not video.playing end,
            add_clip = function(ti) add_clip_to_track(ti) end,
            add_track = function()
                if not commit_nle_to_engine() then return end
                engine:nle_add_track()
                nle = engine:get_nle()
                Timeline.state.selected_track_idx = #nle.tracks
                notify("added video track V" .. #nle.tracks)
            end,
            delete_track = function(ti) do_delete_track(ti) end,
            split_clip = function(ti, cid)
                Timeline.state.selected_track_idx = ti or 1
                Timeline.state.selected_clip_id = cid
                do_split_selected_clip()
            end,
            delete_clip = function(ti, cid, ripple)
                Timeline.state.selected_track_idx = ti or 1
                Timeline.state.selected_clip_id = cid
                do_delete_selected_clip(ripple)
            end,
            add_fx_layer = function()
                active_panel = "layers"
                groups.fx_add = true
                panel_scroll.layers = 0
                notify("pick any fx layer in the panel to add it")
            end,
            select_clip = function(ti, cid)
                active_panel = "clip"
                panel_scroll.clip = 0
            end,
            select_fx = function(fx_id)
                active_panel = "layers"
                groups.fx_edit = true
                panel_scroll.layers = 0
            end,
            toggle_autokf = function()
                kf_ui.auto_key = not kf_ui.auto_key
                notify(kf_ui.auto_key and "auto-keyframe ON" or "auto-keyframe OFF")
            end,
            jump_kf = function(dir) jump_keyframe(dir) end,
            on_nle_changed = function()
                dirty_nle_sync = true
                dirty_render = true
            end,
            open_export = function()
                active_panel = "export"
                panel_scroll.export = 0
            end,
        })
    end

    UI.end_frame()
end
