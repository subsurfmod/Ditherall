-- Universal Contextual Inspector (Shared across IMAGE, VIDEO & MOTION workspaces)
-- Enforces:
--   * Explicit Owner Breadcrumb (zero silent fallback to Master FX! QA-032)
--   * Strict Discrete Palette vs Emission Gradient vs No-Color separation (UX-007/008, IMG-02/03)
--   * Authoritative Rust Schema-driven FX controls (with show_when, keyframe diamond, driver `f`)
--   * Owner-scoped Effect Removal (`composition_command("remove_effect")`)
--   * Quick Motion & Seamless Loop validation
local UI = require("lib.ui")
local SchemaInsp = require("lib.inspector")

local Inspector = {}

Inspector.tab = "fx" -- "props" | "fx" | "mask" | "motion"
Inspector.scroll = 0

local BLEND_MODES = {
    { value = "Normal",     label = "Normal" },
    { value = "Add",        label = "Add" },
    { value = "Screen",     label = "Screen" },
    { value = "Multiply",   label = "Multiply" },
    { value = "Overlay",    label = "Overlay" },
    { value = "SoftLight",  label = "SoftLt" },
    { value = "HardLight",  label = "HardLt" },
    { value = "Lighten",    label = "Lighten" },
    { value = "Darken",     label = "Darken" },
    { value = "Difference", label = "Diff" },
    { value = "Subtract",   label = "Sub" },
    { value = "ColorDodge", label = "Dodge" },
    { value = "ColorBurn",  label = "Burn" },
}

local MASK_SHAPES = {
    { value = "none",        label = "None" },
    { value = "rect",        label = "Rect" },
    { value = "ellipse",     label = "Ellipse" },
    { value = "luma_key",    label = "Luma Key" },
    { value = "chroma_key",  label = "Chroma Key" },
}

local QUICK_PALETTES = {
    "pico8", "gameboy", "cga", "c64", "nord", "gruvbox", "cyberpunk", "mono_bw", "sepia_ink", "risograph"
}

local function find_schema(catalog, kind)
    if not catalog or not catalog.effect_schemas then return nil end
    for _, sc in ipairs(catalog.effect_schemas) do
        if sc.kind == kind then return sc end
    end
    return nil
end

local function find_algo_info(catalog, algo_id)
    if not catalog or not catalog.algorithms then return nil end
    for _, al in ipairs(catalog.algorithms) do
        if al.id == algo_id then return al end
    end
    return nil
end

local COLOR_SPACES = {
    { value = "OkLab",     label = "OkLab" },
    { value = "CieLab",    label = "CieLab" },
    { value = "LinearRgb", label = "LinRGB" },
    { value = "Srgb",      label = "sRGB" },
    { value = "Redmean",   label = "Redmean" },
}
local KRITA_MODES = {
    { value = "PerChannelOffset", label = "Per-Ch" },
    { value = "NearestTwo",       label = "Nearest-2" },
    { value = "UnbiasedDepth",    label = "Unbiased" },
}
local SCAN_ORDERS = {
    { value = "Serpentine",  label = "Serp" },
    { value = "LeftToRight", label = "L->R" },
    { value = "RightToLeft", label = "R->L" },
    { value = "Column",      label = "Col" },
}
local BORDER_POLICIES = {
    { value = "Discard",     label = "Discard" },
    { value = "Renormalize", label = "Renorm" },
}
local HALFTONE_SHAPES = {
    { value = "Circle",  label = "Circle" },
    { value = "Diamond", label = "Diamond" },
    { value = "Line",    label = "Line" },
    { value = "Cross",   label = "Cross" },
    { value = "Ellipse", label = "Ellipse" },
}
local CMYK_PREVIEWS = {
    { value = "Composite", label = "Comp" },
    { value = "Cyan",      label = "C" },
    { value = "Magenta",   label = "M" },
    { value = "Yellow",    label = "Y" },
    { value = "Black",     label = "K" },
    { value = "TotalInk",  label = "Ink" },
}
local ASCII_CHARSETS = {
    { value = "Classic10", label = "Classic" },
    { value = "Dense16",   label = "Dense" },
    { value = "Blocks",    label = "Blocks" },
    { value = "Minimal",   label = "Minimal" },
}
local ASCII_COLORS = {
    { value = "Palette",    label = "Palette" },
    { value = "SourceRgb",  label = "Source" },
    { value = "Monochrome", label = "Mono" },
}
local TEMPORAL_MODES = {
    { value = "Locked",        label = "Locked" },
    { value = "GoldenRatio",   label = "Golden R2" },
    { value = "AnimatedNoise", label = "Animated" },
}
local ALPHA_MODES = {
    { value = "Preserve", label = "Preserve" },
    { value = "Clip",     label = "Clip" },
    { value = "Dither",   label = "Dither" },
    { value = "OpaqueBg", label = "Opaque" },
}
local GRAYSCALE_MODES = {
    { value = "None",       label = "Off" },
    { value = "Rec709",     label = "Rec709" },
    { value = "Desaturate", label = "Desat" },
}

local function count_dither_advanced(algo_info, consumer)
    local n = 10 -- Noise Jitter + 9 Pre-Dither Adjust controls (always real in Rust!)
    if consumer == "discrete_palette" then n = n + 1 end
    if algo_info then
        if algo_info.supports_krita_mode then n = n + 1 end
        if algo_info.supports_exact_quant then n = n + 1 end
        if algo_info.supports_error_strength then n = n + 2 end
        if algo_info.supports_serpentine then n = n + 3 end
        if algo_info.supports_halftone then n = n + 6 end
        if algo_info.supports_cmyk then n = n + 3 end
        if algo_info.supports_ascii then n = n + 3 end
        if algo_info.supports_pattern then n = n + 5 end
        if algo_info.supports_riemersma then n = n + 2 end
        if algo_info.supports_temporal then n = n + 2 end
        if algo_info.supports_alpha_mode then n = n + 2 end
    end
    return n
end

local function draw_dither_advanced(fx, dc, algo_info, consumer, x, cy, w)
    local d = dc.dither
    local adj = dc.adjust
    local dirty = false
    local uid = "da_" .. tostring(fx.id) .. "_"

    local function hdr(title)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print("-- " .. title, x, cy + 2)
        cy = cy + 16
    end

    -- Quantization & Color Space
    if consumer == "discrete_palette" or (algo_info and (algo_info.supports_krita_mode or algo_info.supports_exact_quant)) then
        hdr("QUANTIZATION")
        if consumer == "discrete_palette" then
            local cs, ch, hh = UI.switcher(uid .. "cs", "Color Space", COLOR_SPACES, d.color_space or "OkLab", x, cy, w)
            if ch then d.color_space = cs; dirty = true end; cy = cy + hh
        end
        if algo_info and algo_info.supports_krita_mode then
            local km, ch, hh = UI.switcher(uid .. "km", "Ordered Color Mode", KRITA_MODES, d.krita_color_mode or "PerChannelOffset", x, cy, w)
            if ch then d.krita_color_mode = km; dirty = true end; cy = cy + hh
        end
        if algo_info and algo_info.supports_exact_quant then
            local eq, ch, hh = UI.toggle(uid .. "eq", "Exact Palette Distance", d.exact_quant == true, x, cy, w)
            if ch then d.exact_quant = eq; dirty = true end; cy = cy + hh
        end
    end

    -- Error Diffusion controls
    if algo_info and (algo_info.supports_error_strength or algo_info.supports_serpentine) then
        hdr("ERROR DIFFUSION")
        if algo_info.supports_error_strength then
            local es, ch, hh = UI.slider(uid .. "es", "Error Strength", d.error_strength ~= nil and d.error_strength or 1.0, 0.0, 1.5, x, cy, w, { default = 1.0 })
            if ch then d.error_strength = es; dirty = true end; cy = cy + hh
            local el, ch2, hh2 = UI.slider(uid .. "el", "Error Limit", d.error_limit ~= nil and d.error_limit or 1.5, 0.2, 4.0, x, cy, w, { default = 1.5 })
            if ch2 then d.error_limit = el; dirty = true end; cy = cy + hh2
        end
        if algo_info.supports_serpentine then
            local sp, ch, hh = UI.toggle(uid .. "serp", "Serpentine Scan", d.serpentine ~= false, x, cy, w)
            if ch then d.serpentine = sp; dirty = true end; cy = cy + hh
            local so, ch2, hh2 = UI.switcher(uid .. "so", "Scan Order", SCAN_ORDERS, d.scan_order or "Serpentine", x, cy, w)
            if ch2 then d.scan_order = so; dirty = true end; cy = cy + hh2
            local bp, ch3, hh3 = UI.switcher(uid .. "bp", "Border Policy", BORDER_POLICIES, d.border_policy or "Discard", x, cy, w)
            if ch3 then d.border_policy = bp; dirty = true end; cy = cy + hh3
        end
    end

    -- Halftone Screen controls
    if algo_info and algo_info.supports_halftone then
        hdr("HALFTONE SCREEN")
        local hc, ch, hh = UI.slider(uid .. "hc", "Cell Size", d.halftone_cell or 6.0, 2.0, 64.0, x, cy, w, { default = 6.0, suffix = " px" })
        if ch then d.halftone_cell = hc; dirty = true end; cy = cy + hh
        local ha, ch2, hh2 = UI.slider(uid .. "ha", "Screen Angle", d.halftone_angle or 45.0, 0.0, 360.0, x, cy, w, { default = 45.0, suffix = "°" })
        if ch2 then d.halftone_angle = ha; dirty = true end; cy = cy + hh2
        local hs, ch3, hh3 = UI.switcher(uid .. "hs", "Dot Shape", HALFTONE_SHAPES, d.halftone_shape or "Circle", x, cy, w)
        if ch3 then d.halftone_shape = hs; dirty = true end; cy = cy + hh3
        local hsf, ch4, hh4 = UI.slider(uid .. "hsf", "Dot Softness", d.halftone_softness or 0.0, 0.0, 1.0, x, cy, w, { default = 0.0 })
        if ch4 then d.halftone_softness = hsf; dirty = true end; cy = cy + hh4
        local hdg, ch5, hh5 = UI.slider(uid .. "hdg", "Dot Gain", d.halftone_dot_gain or 0.0, -0.5, 0.5, x, cy, w, { default = 0.0 })
        if ch5 then d.halftone_dot_gain = hdg; dirty = true end; cy = cy + hh5
        local has, ch6, hh6 = UI.slider(uid .. "has", "Dot Aspect", d.halftone_aspect or 1.0, 0.25, 4.0, x, cy, w, { default = 1.0 })
        if ch6 then d.halftone_aspect = has; dirty = true end; cy = cy + hh6
    end

    -- CMYK 4-Plate controls
    if algo_info and algo_info.supports_cmyk then
        hdr("CMYK 4-PLATE")
        local cp, ch, hh = UI.switcher(uid .. "cp", "Plate Preview", CMYK_PREVIEWS, d.cmyk_plate_preview or "Composite", x, cy, w)
        if ch then d.cmyk_plate_preview = cp; dirty = true end; cy = cy + hh
        local cg, ch2, hh2 = UI.slider(uid .. "cg", "GCR (Black Gen)", d.cmyk_gcr ~= nil and d.cmyk_gcr or 0.75, 0.0, 1.0, x, cy, w, { default = 0.75 })
        if ch2 then d.cmyk_gcr = cg; dirty = true end; cy = cy + hh2
        local ci, ch3, hh3 = UI.slider(uid .. "ci", "Total Ink Limit", d.cmyk_ink_limit or 3.0, 1.5, 4.0, x, cy, w, { default = 3.0 })
        if ch3 then d.cmyk_ink_limit = ci; dirty = true end; cy = cy + hh3
    end

    -- ASCII Mosaic controls
    if algo_info and algo_info.supports_ascii then
        hdr("ASCII MOSAIC")
        local ac, ch, hh = UI.switcher(uid .. "ac", "Charset", ASCII_CHARSETS, d.ascii_charset or "Classic10", x, cy, w)
        if ch then d.ascii_charset = ac; dirty = true end; cy = cy + hh
        local asz, ch2, hh2 = UI.slider(uid .. "asz", "Cell Size", d.ascii_cell_size or 8, 4, 24, x, cy, w, { int = true, default = 8, suffix = " px" })
        if ch2 then d.ascii_cell_size = math.floor(asz); dirty = true end; cy = cy + hh2
        local am, ch3, hh3 = UI.switcher(uid .. "am", "Color Mode", ASCII_COLORS, d.ascii_color_mode or "Palette", x, cy, w)
        if ch3 then d.ascii_color_mode = am; dirty = true end; cy = cy + hh3
    end

    -- Pattern & Riemersma controls
    if algo_info and algo_info.supports_pattern then
        hdr("ORDERED PATTERN")
        local psc, ch, hh = UI.slider(uid .. "psc", "Pattern Scale", d.pattern_scale or 1, 1, 8, x, cy, w, { int = true, default = 1, suffix = "x" })
        if ch then d.pattern_scale = math.floor(psc); dirty = true end; cy = cy + hh
        local pox, ch_ox, h_ox = UI.slider(uid .. "pox", "Pattern Origin X", d.pattern_offset_x or 0, -64, 64, x, cy, w, { int = true, default = 0, suffix = " px" })
        if ch_ox then d.pattern_offset_x = math.floor(pox); dirty = true end; cy = cy + h_ox
        local poy, ch_oy, h_oy = UI.slider(uid .. "poy", "Pattern Origin Y", d.pattern_offset_y or 0, -64, 64, x, cy, w, { int = true, default = 0, suffix = " px" })
        if ch_oy then d.pattern_offset_y = math.floor(poy); dirty = true end; cy = cy + h_oy
        local pinv, ch2, hh2 = UI.toggle(uid .. "pinv", "Invert Pattern", d.pattern_invert == true, x, cy, w)
        if ch2 then d.pattern_invert = pinv; dirty = true end; cy = cy + hh2
        local pdec, ch3, hh3 = UI.toggle(uid .. "pdec", "Decorrelate RGB", d.channel_decorrelate == true, x, cy, w)
        if ch3 then d.channel_decorrelate = pdec; dirty = true end; cy = cy + hh3
    end
    if algo_info and algo_info.supports_riemersma then
        hdr("RIEMERSMA CURVE")
        local rq, ch, hh = UI.slider(uid .. "rq", "Queue Size", d.riemersma_queue or 16, 2, 128, x, cy, w, { int = true, default = 16 })
        if ch then d.riemersma_queue = math.floor(rq); dirty = true end; cy = cy + hh
        local rr, ch2, hh2 = UI.slider(uid .. "rr", "Decay Ratio", d.riemersma_ratio or 0.125, 0.01, 0.99, x, cy, w, { default = 0.125 })
        if ch2 then d.riemersma_ratio = rr; dirty = true end; cy = cy + hh2
    end

    -- Noise, Temporal & Alpha
    hdr("NOISE, TEMPORAL & ALPHA")
    local nj, nj_ch, nj_h = UI.slider(uid .. "nj", "Noise Jitter", d.noise_jitter or 0.0, 0.0, 0.5, x, cy, w, { default = 0.0 })
    if nj_ch then d.noise_jitter = nj; dirty = true end; cy = cy + nj_h
    if algo_info and algo_info.supports_temporal then
        local tm, ch, hh = UI.switcher(uid .. "tm", "Temporal Mode", TEMPORAL_MODES, d.temporal_mode or "Locked", x, cy, w)
        if ch then d.temporal_mode = tm; dirty = true end; cy = cy + hh
        local ts, ch2, hh2 = UI.slider(uid .. "ts", "Temporal Stability", d.temporal_stability or 0.0, 0.0, 0.8, x, cy, w, { default = 0.0 })
        if ch2 then d.temporal_stability = ts; dirty = true end; cy = cy + hh2
    end
    if algo_info and algo_info.supports_alpha_mode then
        local am, ch, hh = UI.switcher(uid .. "alm", "Alpha Mode", ALPHA_MODES, d.alpha_mode or "Preserve", x, cy, w)
        if ch then d.alpha_mode = am; dirty = true end; cy = cy + hh
        local ac, ch2, hh2 = UI.slider(uid .. "alc", "Alpha Clip", d.alpha_clip ~= nil and d.alpha_clip or 0.5, 0.0, 1.0, x, cy, w, { default = 0.5 })
        if ch2 then d.alpha_clip = ac; dirty = true end; cy = cy + hh2
    end

    -- Pre-Dither Adjustments (executed by `preprocess_image_only` in Rust on ALL algorithms!)
    hdr("PRE-DITHER ADJUSTMENTS")
    local ct, ch1, h1 = UI.slider(uid .. "ct", "Contrast", adj.contrast or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
    if ch1 then adj.contrast = ct; dirty = true end; cy = cy + h1
    local br, ch2, h2 = UI.slider(uid .. "br", "Brightness", adj.brightness or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
    if ch2 then adj.brightness = br; dirty = true end; cy = cy + h2
    local gm, ch3, h3 = UI.slider(uid .. "gm", "Gamma", adj.gamma or 1.0, 0.2, 3.0, x, cy, w, { default = 1.0 })
    if ch3 then adj.gamma = gm; dirty = true end; cy = cy + h3
    local sa, ch4, h4 = UI.slider(uid .. "sa", "Saturation", adj.saturation or 0.0, -1.0, 2.0, x, cy, w, { default = 0.0 })
    if ch4 then adj.saturation = sa; dirty = true end; cy = cy + h4
    local gs, ch5, h5 = UI.switcher(uid .. "gs", "Grayscale", GRAYSCALE_MODES, adj.grayscale or "None", x, cy, w)
    if ch5 then adj.grayscale = gs; dirty = true end; cy = cy + h5
    local inv, ch6, h6 = UI.toggle(uid .. "inv", "Invert Source", adj.invert == true, x, cy, w)
    if ch6 then adj.invert = inv; dirty = true end; cy = cy + h6
    local sh, ch7, h7 = UI.slider(uid .. "sh", "Pre-Sharpen", adj.sharpen or 0.0, 0.0, 2.0, x, cy, w, { default = 0.0 })
    if ch7 then adj.sharpen = sh; dirty = true end; cy = cy + h7
    local bl, ch8, h8 = UI.slider(uid .. "bl", "Pre-Blur", adj.blur or 0.0, 0.0, 8.0, x, cy, w, { default = 0.0, suffix = " px" })
    if ch8 then adj.blur = bl; dirty = true end; cy = cy + h8
    local sb, ch9, h9 = UI.slider(uid .. "sb", "Sobel Ink Edge", adj.sobel_edge_mix or 0.0, 0.0, 1.0, x, cy, w, { default = 0.0 })
    if ch9 then adj.sobel_edge_mix = sb; dirty = true end; cy = cy + h9

    return cy, dirty
end

local function find_channel(fx, path)
    if not fx or not fx.animated_channels then return nil end
    for _, ch in ipairs(fx.animated_channels) do
        if ch.path == path then return ch end
    end
    return nil
end

local function kf_state_for(fx, path, frame)
    local ch = find_channel(fx, path)
    if not ch then return "none", false end
    local has_drv = (ch.driver ~= nil) or (ch.modifiers and #ch.modifiers > 0)
    if ch.keys and #ch.keys > 0 then
        for _, k in ipairs(ch.keys) do
            if math.abs((k.frame or 0) - frame) < 0.5 then
                return "key", has_drv
            end
        end
        return "track", has_drv
    end
    return has_drv and "track" or "none", has_drv
end

-- Live preview value of a channel at `frame` so sliders reflect the resolved playhead value (ANI-09 / A08!)
local function eval_channel_at_frame(fx, path, base_v, frame)
    local ch = find_channel(fx, path)
    if not ch or ch.enabled == false then return base_v end
    local keys = ch.keys
    if keys and #keys > 0 then
        if #keys == 1 then return keys[1].value or base_v end
        local f0, f1 = keys[1].frame or 0, keys[#keys].frame or 1
        local span = math.max(1e-4, f1 - f0)
        local rep = ch["repeat"] or ch.repeat_mode or "none"
        local eff, off = frame, 0
        if frame < f0 or frame > f1 then
            if rep == "cycle" then eff = f0 + ((frame - f0) % span)
            elseif rep == "cycle_offset" then
                local cyc = math.floor((frame - f0) / span)
                eff = f0 + ((frame - f0) - cyc * span)
                off = cyc * ((keys[#keys].value or 0) - (keys[1].value or 0))
            elseif rep == "ping_pong" then
                local r = (frame - f0) % (2 * span)
                eff = (r <= span) and (f0 + r) or (f0 + (2 * span - r))
            else eff = math.max(f0, math.min(f1, frame)) end
        end
        if eff <= f0 then return (keys[1].value or base_v) + off end
        if eff >= f1 then return (keys[#keys].value or base_v) + off end
        for i = 1, #keys - 1 do
            local a, b = keys[i], keys[i + 1]
            if eff >= (a.frame or 0) and eff <= (b.frame or 0) then
                local dt = math.max(1e-6, (b.frame or 0) - (a.frame or 0))
                local u = (eff - (a.frame or 0)) / dt
                local e = (a.interp == "hold") and 0 or ((a.interp == "ease_in_out" or a.interp == "bezier") and (u * u * (3 - 2 * u)) or u)
                return (a.value or 0) + ((b.value or 0) - (a.value or 0)) * e + off
            end
        end
    end
    return base_v
end

-- When dragging a slider that has an existing keyframe at playhead (or active key track),
-- update/insert the keyframe at playhead without clobbering earlier keys (ANI-09 / A08!).
local function update_key_if_animated(fx, path, frame, nv)
    local ch = find_channel(fx, path)
    if not ch or not ch.keys or #ch.keys == 0 then return false end
    for _, k in ipairs(ch.keys) do
        if math.abs((k.frame or 0) - frame) < 0.5 then
            k.value = nv
            return true
        end
    end
    ch.keys[#ch.keys + 1] = {
        frame = frame, value = nv, interp = "ease_in_out",
        out_tx = 0.42, out_ty = 0.0, in_tx = 0.58, in_ty = 1.0,
    }
    table.sort(ch.keys, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
    return true
end

local function toggle_keyframe_on(fx, path, frame, val)
    fx.animated_channels = fx.animated_channels or {}
    local ch = find_channel(fx, path)
    if not ch then
        ch = { path = path, enabled = true, combine = "replace", ["repeat"] = "none", keys = {}, modifiers = {} }
        fx.animated_channels[#fx.animated_channels + 1] = ch
    end
    ch.keys = ch.keys or {}
    for i, k in ipairs(ch.keys) do
        if math.abs((k.frame or 0) - frame) < 0.5 then
            table.remove(ch.keys, i)
            return
        end
    end
    ch.keys[#ch.keys + 1] = {
        frame = frame,
        value = val,
        interp = "ease_in_out",
        out_tx = 0.42, out_ty = 0.0,
        in_tx = 0.58, in_ty = 1.0,
    }
    table.sort(ch.keys, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
end

-- Draw schema-driven controls + STRICT contextual color consumer UI for a selected EffectLayer
local function draw_effect_detail(fx, owner_scope, owner_id, x, y, w, state, dispatch)
    local cy = y
    local catalog = state.catalog
    local sc = find_schema(catalog, fx.kind)
    local cur_f = (state.status and state.status.current_frame) or 0
    local dirty_fx = false

    -- Header bar for selected effect
    UI.set_color(UI.theme.surface_hi)
    love.graphics.rectangle("fill", x, cy, w, 28)
    UI.dotted_rect(x, cy, w, 28)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, (sc and sc.label or fx.kind), w - 122), x + 8, cy + 7)
    if UI.button("fx_en_" .. tostring(fx.id), fx.enabled ~= false and "ON" or "OFF", x + w - 114, cy + 4, 42, 20, { active = fx.enabled ~= false, font = UI.fonts.xs, align = "center" }) then
        fx.enabled = not (fx.enabled ~= false)
        dirty_fx = true
    end
    if UI.button("fx_rm_" .. tostring(fx.id), "Remove", x + w - 68, cy + 4, 64, 20, { danger = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("fx.remove", { scope = owner_scope, owner_id = owner_id, effect_id = fx.id })
        return cy + 32, false
    end
    cy = cy + 34

    local function open_prop_driver(path, label, min_v, max_v, def_v)
        dispatch("motion.select_property", {
            scope = owner_scope,
            owner_id = owner_id,
            effect_id = fx.id,
            effect_name = fx.name or fx.kind,
            path = path,
            label = label,
            min = min_v,
            max = max_v,
            default = def_v,
        })
    end

    -- Common Mix & Blend Mode (with ◇ keyframe + f driver!)
    local mix_kf, mix_drv = kf_state_for(fx, "opacity", cur_f)
    local mix_shown = eval_channel_at_frame(fx, "opacity", fx.opacity or 1.0, cur_f)
    local op_v, op_ch, op_h, op_kfc, op_drvc = UI.slider("fx_op_" .. tostring(fx.id), "Mix / Opacity", mix_shown, 0.0, 1.0, x, cy, w, {
        default = 1.0, kf_state = mix_kf, drv_state = mix_drv and "active" or "none",
    })
    if op_drvc then open_prop_driver("opacity", "Mix / Opacity", 0.0, 1.0, 1.0)
    elseif op_kfc then toggle_keyframe_on(fx, "opacity", cur_f, mix_shown); dirty_fx = true
    elseif op_ch then
        if not update_key_if_animated(fx, "opacity", cur_f, op_v) then fx.opacity = op_v end
        dirty_fx = true
    end
    cy = cy + op_h

    local bm, bm_ch, bm_h = UI.switcher("fx_bm_" .. tostring(fx.id), "Blend Mode", BLEND_MODES, fx.blend_mode or "Normal", x, cy, w)
    if bm_ch then fx.blend_mode = bm; dirty_fx = true end
    cy = cy + bm_h + 4

    -- Special Dither Engine Inspector + Strict Palette vs Gradient Separation (UX-007/008, IMG-02/03!)
    local is_spectral_dither = false
    if fx.kind == "Dither" then
        fx.dither_config = fx.dither_config or {
            dither = { algorithm = "Bayer4", spread = 1.0, error_strength = 1.0, color_space = "OkLab", halftone_cell = 6.0, halftone_angle = 45.0 },
            palette = { source = "Preset", preset_id = "pico8", custom_colors = {} },
            adjust = { pixel_scale = 1, contrast = 0.0, brightness = 0.0, saturation = 0.0, gamma = 1.0, hue_shift = 0.0 },
        }
        local dc = fx.dither_config
        dc.dither = dc.dither or { algorithm = "Bayer4", spread = 1.0 }
        dc.palette = dc.palette or { source = "Preset", preset_id = "pico8", custom_colors = {} }
        dc.adjust = dc.adjust or { pixel_scale = 1 }

        local algo_id = dc.dither.algorithm or "Bayer4"
        local algo_info = find_algo_info(catalog, algo_id)
        local consumer = (algo_info and algo_info.color_consumer) or "discrete_palette"
        is_spectral_dither = (algo_id == "SpectralPhosphor" or consumer == "emission_gradient")

        -- Algorithm header + quick switch
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, "ALGORITHM: " .. (algo_info and algo_info.name or algo_id), w), x, cy)
        cy = cy + 18

        local quick_algos = {
            { value = "Bayer4", label = "Bayer4" },
            { value = "FloydSteinberg", label = "Floyd" },
            { value = "Atkinson", label = "Atkinson" },
            { value = "KritaBlueNoise64", label = "BlueNoise" },
            { value = "SpectralPhosphor", label = "Spectral" },
            { value = "HalftoneDot", label = "Halftone" },
            { value = "RuttEtraScanline", label = "Rutt/Etra" },
            { value = "LineEngraving", label = "Engrave" },
        }
        local na, ach, ah = UI.switcher("d_alg_" .. tostring(fx.id), "Quick Switch (all 53 in Effects)", quick_algos, algo_id, x, cy, w)
        if ach then
            dc.dither.algorithm = na
            if na == "SpectralPhosphor" and not dc.dither.spectral then
                dc.dither.spectral = SchemaInsp.default_spectral_settings()
            end
            algo_id = na
            algo_info = find_algo_info(catalog, algo_id)
            consumer = (algo_info and algo_info.color_consumer) or "discrete_palette"
            is_spectral_dither = (algo_id == "SpectralPhosphor" or consumer == "emission_gradient")
            dirty_fx = true
        end
        cy = cy + ah + 4

        local ps_kf, ps_drv = kf_state_for(fx, "dither.adjust.pixel_scale", cur_f)
        local ps, ps_ch, ps_h, ps_kfc, ps_drvc = UI.slider("d_ps_" .. tostring(fx.id), "Pixel Scale", dc.adjust.pixel_scale or 1, 1, 12, x, cy, w, {
            int = true, default = 1, suffix = "x", kf_state = ps_kf, drv_state = ps_drv and "active" or "none",
        })
        if ps_drvc then open_prop_driver("dither.adjust.pixel_scale", "Pixel Scale", 1, 12, 1)
        elseif ps_kfc then toggle_keyframe_on(fx, "dither.adjust.pixel_scale", cur_f, dc.adjust.pixel_scale or 1); dirty_fx = true
        elseif ps_ch then dc.adjust.pixel_scale = math.floor(ps); dirty_fx = true end
        cy = cy + ps_h

        if not is_spectral_dither and algo_id ~= "Bypass" and algo_id ~= "None" then
            local sp_kf, sp_drv = kf_state_for(fx, "dither.spread", cur_f)
            local sp_shown = eval_channel_at_frame(fx, "dither.spread", dc.dither.spread or 1.0, cur_f)
            local sp, sp_ch, sp_h, sp_kfc, sp_drvc = UI.slider("d_sp_" .. tostring(fx.id), "Dither Spread", sp_shown, 0.0, 2.5, x, cy, w, {
                default = 1.0, kf_state = sp_kf, drv_state = sp_drv and "active" or "none",
            })
            if sp_drvc then open_prop_driver("dither.spread", "Dither Spread", 0.0, 2.5, 1.0)
            elseif sp_kfc then toggle_keyframe_on(fx, "dither.spread", cur_f, sp_shown); dirty_fx = true
            elseif sp_ch then
                if not update_key_if_animated(fx, "dither.spread", cur_f, sp) then dc.dither.spread = sp end
                dirty_fx = true
            end
            cy = cy + sp_h
        end

        -- Manual & Animatable Carrier / Scanline Phase for Signal Dither Engine algorithms (A01/A04/A05!)
        if algo_id == "RuttEtraScanline" or algo_id == "LineEngraving" or algo_id == "FmAmWaveform" or algo_id == "ModulationWave" then
            local pt_kf, pt_drv = kf_state_for(fx, "dither.phase_turns", cur_f)
            local pt_shown = eval_channel_at_frame(fx, "dither.phase_turns", dc.dither.phase_turns or 0.0, cur_f)
            local pt, pt_ch, pt_h, pt_kfc, pt_drvc = UI.slider("d_pt_" .. tostring(fx.id), "Wave / Scan Phase", pt_shown, -2.0, 2.0, x, cy, w, {
                default = 0.0, suffix = " turns", kf_state = pt_kf, drv_state = pt_drv and "active" or "none",
            })
            if pt_drvc then open_prop_driver("dither.phase_turns", "Wave / Scan Phase", -2.0, 2.0, 0.0)
            elseif pt_kfc then toggle_keyframe_on(fx, "dither.phase_turns", cur_f, pt_shown); dirty_fx = true
            elseif pt_ch then
                if not update_key_if_animated(fx, "dither.phase_turns", cur_f, pt) then dc.dither.phase_turns = pt end
                dirty_fx = true
            end
            cy = cy + pt_h
        end

        -- CONTEXTUAL COLOR SECTION: Strictly driven by `algo_info.color_consumer`!
        if consumer == "discrete_palette" then
            UI.dotted_hline(x, cy + 2, w)
            cy = cy + 8
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, "DISCRETE PALETTE (" .. (algo_info and algo_info.name or algo_id) .. ")", w), x, cy)
            cy = cy + 18

            local p_opts = {}
            for _, pid in ipairs(QUICK_PALETTES) do p_opts[#p_opts + 1] = { value = pid, label = pid } end
            local np, pch, ph = UI.switcher("d_pal_" .. tostring(fx.id), "Built-in Palettes", p_opts, dc.palette.preset_id or "pico8", x, cy, w)
            if pch then
                dc.palette.source = "Preset"
                dc.palette.preset_id = np
                dirty_fx = true
            end
            cy = cy + ph + 2

            -- Scoped Extract Palette (UX-007: writes ONLY into THIS Dither effect, NEVER global config!)
            if UI.button("d_ext_pal_" .. tostring(fx.id), "Extract 8 Colors from Frame -> This Effect", x, cy, w, 24, { font = UI.fonts.xs, align = "center" }) then
                dispatch("palette.extract_to_effect", { fx = fx, count = 8 })
                dirty_fx = true
            end
            cy = cy + 30

            -- Render swatches of active custom or preset palette
            local swatches = nil
            if dc.palette.source == "Custom" and dc.palette.custom_colors and #dc.palette.custom_colors > 0 then
                swatches = dc.palette.custom_colors
            elseif catalog and catalog.palettes then
                for _, p in ipairs(catalog.palettes) do
                    if p.id == dc.palette.preset_id then swatches = p.colors; break end
                end
            end
            if swatches and #swatches > 0 then
                local sx = x
                local sw_sz = math.min(20, math.floor((w - 8) / math.min(16, #swatches)) - 2)
                for i = 1, math.min(16, #swatches) do
                    local c = swatches[i]
                    if type(c) == "table" and #c >= 3 then
                        love.graphics.setColor(c[1] / 255, c[2] / 255, c[3] / 255, 1)
                        love.graphics.rectangle("fill", sx, cy, sw_sz, 16)
                        sx = sx + sw_sz + 2
                    end
                end
                cy = cy + 22
            end

        elseif is_spectral_dither then
            UI.dotted_hline(x, cy + 2, w)
            cy = cy + 8
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, "SPECTRAL EMISSION (Continuous Gradient)", w), x, cy)
            cy = cy + 18

            if not dc.dither.spectral or not dc.dither.spectral.glow then
                local base = SchemaInsp.default_spectral_settings()
                if dc.dither.spectral then
                    for k, v in pairs(dc.dither.spectral) do
                        if k == "glow_strength" then base.glow.strength = v
                        elseif k ~= "carrier_mode" then base[k] = v end
                    end
                end
                dc.dither.spectral = base
            end

            if UI.button("sp_loop_1click_" .. tostring(fx.id), "+ Attach Seamless Traveling Phosphor Loop", x, cy, w, 24, { primary = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("motion.apply_preset_by_id", { id = "traveling_phosphor", fx = fx })
            end
            cy = cy + 30

            -- Reuse authoritative 19 Basic + 45 Advanced Spectral Phosphor schema + Gradient Editor with ◇ & f!
            local sp_sc = find_schema(catalog, "SpectralPhosphor")
            local sp_path = function(pid)
                local glow_map = { glow_strength = "glow.strength", glow_threshold = "glow.threshold", glow_knee = "glow.knee", exposure_ev = "glow.exposure_ev" }
                return "dither.spectral." .. (glow_map[pid] or pid)
            end
            local sp_ch, sp_h = SchemaInsp.draw_spectral_dither(dc.dither.spectral, sp_sc, x, cy, w, nil, {
                id_prefix = "dsp_" .. tostring(fx.id),
                eval_param = function(pid, base_v)
                    return eval_channel_at_frame(fx, sp_path(pid), base_v, cur_f)
                end,
                kf_state = function(pid)
                    local st_kf = kf_state_for(fx, sp_path(pid), cur_f)
                    return st_kf
                end,
                drv_state = function(pid)
                    local _, has_d = kf_state_for(fx, sp_path(pid), cur_f)
                    return has_d and "active" or "none"
                end,
                toggle_kf = function(pid, cur_v)
                    toggle_keyframe_on(fx, sp_path(pid), cur_f, cur_v)
                end,
                open_driver = function(pid, lbl, mn, mx, def)
                    open_prop_driver(sp_path(pid), lbl, mn, mx, def)
                end,
                on_param_edit = function(pid, nv)
                    return update_key_if_animated(fx, sp_path(pid), cur_f, nv)
                end,
            })
            if sp_ch then dirty_fx = true end
            cy = cy + sp_h

        elseif consumer == "foreground_background" then
            UI.dotted_hline(x, cy + 2, w)
            cy = cy + 8
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print(UI.truncate(UI.fonts.xs, "INK / BACKGROUND (" .. (algo_info and algo_info.name or algo_id) .. ")", w), x, cy)
            cy = cy + 18
            local pairs_list = {
                { label = "Phosphor", bg = { 6, 10, 11 }, fg = { 164, 255, 236 } },
                { label = "Print",    bg = { 244, 238, 224 }, fg = { 22, 20, 24 } },
                { label = "Amber",    bg = { 14, 10, 6 }, fg = { 255, 196, 78 } },
                { label = "Crimson",  bg = { 12, 10, 14 }, fg = { 242, 72, 92 } },
            }
            local px = x
            local pw = math.floor((w - 9) / 4)
            for idx, pr in ipairs(pairs_list) do
                if UI.button("fgbg_" .. tostring(fx.id) .. "_" .. idx, pr.label, px, cy, pw, 22, { font = UI.fonts.xs, align = "center" }) then
                    dc.palette.source = "Custom"
                    dc.palette.custom_colors = { pr.bg, pr.fg }
                    dirty_fx = true
                end
                px = px + pw + 3
            end
            cy = cy + 28
        end

        -- Basic | Advanced (+N) for ALL non-Spectral Dither algorithms (algorithm-gated real Rust controls!)
        if not is_spectral_dither then
            UI.dotted_hline(x, cy + 2, w)
            cy = cy + 8
            local adv_key = "dither_adv_" .. tostring(fx.id)
            local show_adv = SchemaInsp.state.advanced_by_key[adv_key] == true
            local adv_n = count_dither_advanced(algo_info, consumer)
            local bw = math.floor((w - 6) * 0.44)
            if UI.button(adv_key .. "_bas", "Basic", x, cy, bw, 22, { active = not show_adv, ghost = show_adv, font = UI.fonts.xs, align = "center" }) then
                SchemaInsp.state.advanced_by_key[adv_key] = false
                show_adv = false
            end
            if UI.button(adv_key .. "_adv", "Advanced (+" .. tostring(adv_n) .. ")", x + bw + 6, cy, w - bw - 6, 22, { active = show_adv, ghost = not show_adv, font = UI.fonts.xs, align = "center" }) then
                SchemaInsp.state.advanced_by_key[adv_key] = true
                show_adv = true
            end
            cy = cy + 28
            if show_adv then
                local ny, d_ch = draw_dither_advanced(fx, dc, algo_info, consumer, x, cy, w)
                cy = ny
                if d_ch then dirty_fx = true end
            end
        end
    end

    -- Authoritative Schema-Driven Parameters for ALL Effects (reuses `lib/inspector.lua` — Basic|Advanced at top, seed, ◇ & f!)
    if sc and sc.params and #sc.params > 0 and not is_spectral_dither then
        local p_ch, p_h = SchemaInsp.draw_layer_params(fx, sc, x, cy, w, {
            eval_param = function(layer, pid, def)
                local base_v = (layer.params and layer.params[pid])
                if base_v == nil then base_v = def end
                return eval_channel_at_frame(layer, pid, base_v, cur_f)
            end,
            kf_state = function(layer, pid)
                local st_kf = kf_state_for(layer, pid, cur_f)
                return st_kf
            end,
            drv_state = function(layer, pid)
                local _, has_d = kf_state_for(layer, pid, cur_f)
                return has_d and "active" or "none"
            end,
            toggle_kf = function(layer, pid, cur_v)
                toggle_keyframe_on(layer, pid, cur_f, cur_v)
            end,
            open_driver = function(layer, pid, lbl, mn, mx, def)
                open_prop_driver(pid, lbl, mn, mx, def)
            end,
            on_param_edit = function(layer, pid, nv)
                if not update_key_if_animated(layer, pid, cur_f, nv) then
                    layer.params[pid] = nv
                end
            end,
        })
        if p_ch then dirty_fx = true end
        cy = cy + p_h
    end

    -- Contextual Interactive Multi-Stop Gradient Editor ONLY if schema declares `supports_gradient` (NEVER shown on FilmGrain!)
    if sc and sc.supports_gradient and fx.kind ~= "Dither" then
        UI.dotted_hline(x, cy + 2, w)
        cy = cy + 8
        local new_stops, g_ch, g_h = SchemaInsp.draw_gradient_editor("fx_grad_" .. tostring(fx.id), fx.gradient, x, cy, w)
        if g_ch then
            fx.gradient = new_stops
            dirty_fx = true
        end
        cy = cy + g_h
    end

    -- Show active animation channels on this effect
    if fx.animated_channels and #fx.animated_channels > 0 then
        UI.dotted_hline(x, cy + 2, w)
        cy = cy + 8
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.kf_active)
        love.graphics.print("ACTIVE MOTION CHANNELS (" .. tostring(#fx.animated_channels) .. ")", x, cy)
        cy = cy + 18
        for idx, ch in ipairs(fx.animated_channels) do
            local mod_cnt = (ch.modifiers and #ch.modifiers or 0)
            local dkind = (ch.driver and ch.driver.kind)
                or (mod_cnt > 0 and (mod_cnt .. " mod") or ((ch.keys and #ch.keys > 0) and (#ch.keys .. " keys") or "manual"))
            local row_lbl = "f() " .. tostring(ch.path) .. " [" .. tostring(dkind) .. "]"
            if UI.button("ed_ch_" .. tostring(fx.id) .. "_" .. idx, UI.truncate(UI.fonts.xs, row_lbl, w - 36), x, cy, w - 28, 20, { ghost = true, font = UI.fonts.xs }) then
                open_prop_driver(ch.path, ch.path, nil, nil, nil)
            end
            if UI.button("rm_ch_" .. tostring(fx.id) .. "_" .. idx, "×", x + w - 24, cy, 22, 20, { danger = true, font = UI.fonts.xs, align = "center" }) then
                table.remove(fx.animated_channels, idx)
                dirty_fx = true
                break
            end
            cy = cy + 23
        end
    end

    return cy, dirty_fx
end

-- Draw full contextual inspector inside `(x, y, w, h)`.
-- `target` = { scope, owner_id, breadcrumb, effects, layer, clip, audio_clip, valid, warning }
function Inspector.draw(x, y, w, h, target, state, dispatch)
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, h)
    UI.dotted_vline(x, y, h)

    local pad = 10
    local ix = x + pad
    local iw = w - pad * 2
    local cy = y + 8

    -- Explicit Owner Breadcrumb (QA-032: never ambiguous, never silent fallback!)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print("INSPECTING", ix, cy)
    cy = cy + 15
    UI.set_color((target and target.valid) and (UI.theme.accent or UI.theme.text) or UI.theme.warn)
    local bc = (target and target.breadcrumb) or "No Selection"
    love.graphics.print(UI.truncate(UI.fonts.xs, bc, iw), ix, cy)
    cy = cy + 18
    UI.dotted_hline(x, cy, w)
    cy = cy + 6

    -- Tabs
    local tabs = (state.workspace_tab == "video")
        and { { id = "props", label = "Clip" }, { id = "fx", label = "FX Stack" }, { id = "motion", label = "Motion" } }
        or  { { id = "props", label = "Props" }, { id = "fx", label = "FX Stack" }, { id = "mask", label = "Mask" }, { id = "motion", label = "Motion" } }

    local tw = math.floor((iw - (#tabs - 1) * 3) / #tabs)
    for i, t in ipairs(tabs) do
        local bx = ix + (i - 1) * (tw + 3)
        if UI.button("insp_tab_" .. t.id, t.label, bx, cy, tw, 24, { active = Inspector.tab == t.id, font = UI.fonts.xs, align = "center" }) then
            Inspector.tab = t.id
            Inspector.scroll = 0
        end
    end
    cy = cy + 30

    local body_y = cy
    local body_h = math.max(60, (y + h) - body_y - 4)
    UI.set_clip(x, body_y, w, body_h)
    local y0 = body_y - Inspector.scroll
    local dy = y0
    local changed = false

    -- Guard when target is invalid (e.g. Clip Scope with no clip selected -> dynamic wrapped amber banner!)
    if not target or not target.valid then
        local msg = (target and target.warning) or "Select a layer, clip, or Master FX to inspect its properties and effect stack."
        local _, wrapped = UI.fonts.xs:getWrap(msg, iw - 16)
        local bh = math.max(44, #wrapped * (UI.fonts.xs:getHeight() + 3) + 16)
        UI.set_color(UI.theme.warn_bg)
        love.graphics.rectangle("fill", ix, dy, iw, bh)
        UI.solid_rect_outline(ix, dy, iw, bh, UI.theme.warn)
        UI.set_color(UI.theme.warn)
        love.graphics.printf(msg, ix + 8, dy + 8, iw - 16, "left")
        dy = dy + bh + 10
        if target and target.offer_master then
            if UI.button("insp_sw_master", "Switch to Master FX Scope", ix, dy, iw, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("scope.select_master")
            end
            dy = dy + 34
        end

    elseif Inspector.tab == "props" then
        if target.layer then
            local l = target.layer
            l.transform = l.transform or { pos_x = 0, pos_y = 0, scale_x = 1, scale_y = 1, rotation_deg = 0, flip_h = false, flip_v = false }
            local tf = l.transform

            local ov, och, oh = UI.slider("lp_op", "Layer Opacity", l.opacity or 1.0, 0.0, 1.0, ix, dy, iw, { default = 1.0 })
            if och then l.opacity = ov; changed = true end
            dy = dy + oh

            local bm, bmch, bmh = UI.switcher("lp_bm", "Layer Blend Mode", BLEND_MODES, l.blend_mode or "Normal", ix, dy, iw)
            if bmch then l.blend_mode = bm; changed = true end
            dy = dy + bmh + 4

            local px, pxch, pxh = UI.slider("lp_px", "Position X", tf.pos_x or 0, -1.0, 1.0, ix, dy, iw, { default = 0.0 })
            if pxch then tf.pos_x = px; changed = true end
            dy = dy + pxh
            local py, pych, pyh = UI.slider("lp_py", "Position Y", tf.pos_y or 0, -1.0, 1.0, ix, dy, iw, { default = 0.0 })
            if pych then tf.pos_y = py; changed = true end
            dy = dy + pyh
            local sx, sxch, sxh = UI.slider("lp_sx", "Scale", tf.scale_x or 1.0, 0.05, 4.0, ix, dy, iw, { default = 1.0, suffix = "x" })
            if sxch then tf.scale_x = sx; tf.scale_y = sx; changed = true end
            dy = dy + sxh
            local rt, rtch, rth = UI.slider("lp_rt", "Rotation", tf.rotation_deg or 0.0, -180.0, 180.0, ix, dy, iw, { default = 0.0, suffix = "°" })
            if rtch then tf.rotation_deg = rt; changed = true end
            dy = dy + rth

            local gl, glch, glh = UI.toggle("lp_guide", "Guide Layer (Omit on Export)", l.guide_layer == true, ix, dy, iw)
            if glch then l.guide_layer = gl; changed = true end
            dy = dy + glh

            -- Text layer inline content editing
            if l.content and l.content.type == "text" then
                UI.dotted_hline(ix, dy + 2, iw); dy = dy + 8
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print("Text Content:", ix, dy)
                dy = dy + 16
                UI.text_box("layer_text_edit", l.content.text or "", "Enter text…", ix, dy, iw, 26)
                dy = dy + 32
                local sz, szch, szh = UI.slider("lp_tsz", "Font Size", l.content.size_px or 48, 12, 220, ix, dy, iw, { int = true, default = 48, suffix = " px" })
                if szch then l.content.size_px = sz; changed = true end
                dy = dy + szh
            end
        elseif target.clip then
            local c = target.clip
            local ov, och, oh = UI.slider("cp_op", "Clip Opacity", c.opacity or 1.0, 0.0, 1.0, ix, dy, iw, { default = 1.0 })
            if och then c.opacity = ov; changed = true end
            dy = dy + oh
            local sp, spch, sph = UI.slider("cp_sp", "Playback Speed", c.speed or 1.0, 0.25, 4.0, ix, dy, iw, { default = 1.0, suffix = "x" })
            if spch then c.speed = sp; changed = true end
            dy = dy + sph
            local rv, rvch, rvh = UI.toggle("cp_rev", "Reverse Clip", c.reverse == true, ix, dy, iw)
            if rvch then c.reverse = rv; changed = true end
            dy = dy + rvh + 6
            if c.clip_kind == "composition" and c.source_comp_id then
                if UI.button("cp_edit_src", "Edit Source Composition in Image…", ix, dy, iw, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
                    dispatch("comp.edit_source", c.source_comp_id)
                end
                dy = dy + 32
                if UI.button("cp_make_uniq", "Make Unique Composition Copy", ix, dy, iw, 26, { font = UI.fonts.xs, align = "center" }) then
                    dispatch("comp.make_unique", { track_idx = target.track_idx or 0, clip_id = c.id })
                end
                dy = dy + 32
            end
        else
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.printf("Master / Track scope applies post-effects across the full composite. Switch to FX Stack to edit or add effects.", ix, dy + 6, iw, "left")
            dy = dy + 48
        end

    elseif Inspector.tab == "mask" then
        local mask_owner = target.layer
        if mask_owner then
            mask_owner.mask = mask_owner.mask or { shape = "none", x = 0.5, y = 0.5, width = 0.6, height = 0.6, feather = 0.05, invert = false }
            local m = mask_owner.mask
            local ms, msch, msh = UI.switcher("mk_sh", "Layer Mask Mode", MASK_SHAPES, m.shape or "none", ix, dy, iw)
            if msch then m.shape = ms; changed = true end
            dy = dy + msh + 4
            if m.shape and m.shape ~= "none" then
                local mx, mxch, mxh = UI.slider("mk_x", "Center X", m.x or 0.5, 0.0, 1.0, ix, dy, iw, { default = 0.5 })
                if mxch then m.x = mx; changed = true end
                dy = dy + mxh
                local my, mych, myh = UI.slider("mk_y", "Center Y", m.y or 0.5, 0.0, 1.0, ix, dy, iw, { default = 0.5 })
                if mych then m.y = my; changed = true end
                dy = dy + myh
                local mw, mwch, mwh = UI.slider("mk_w", "Width / Radius", m.width or 0.6, 0.02, 1.5, ix, dy, iw, { default = 0.6 })
                if mwch then m.width = mw; changed = true end
                dy = dy + mwh
                local mh, mhch, mhh = UI.slider("mk_h", "Height", m.height or 0.6, 0.02, 1.5, ix, dy, iw, { default = 0.6 })
                if mhch then m.height = mh; changed = true end
                dy = dy + mhh
                local mf, mfch, mfh = UI.slider("mk_f", "Feather", m.feather or 0.05, 0.0, 0.5, ix, dy, iw, { default = 0.05 })
                if mfch then m.feather = mf; changed = true end
                dy = dy + mfh
                local mi, mich, mih = UI.toggle("mk_inv", "Invert Mask", m.invert == true, ix, dy, iw)
                if mich then m.invert = mi; changed = true end
                dy = dy + mih
            end
        else
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.printf("Select a layer to author Rect/Ellipse/Luma/Chroma masks.", ix, dy + 6, iw, "left")
            dy = dy + 36
        end

    elseif Inspector.tab == "motion" then
        -- Quick Motion & Seamless Loop Panel (ST-18, MOT-01..06!)
        local st = state.status or {}
        local dur = st.active_comp_frames or 150
        local fps = st.active_comp_fps or 30
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text)
        love.graphics.print(string.format("LOOP TIMELINE: %d frames @ %.2f fps (%.2fs)", dur, fps, dur / math.max(1, fps)), ix, dy)
        dy = dy + 22

        if UI.button("qm_animate", "Enable 5s @ 30fps Motion Timeline", ix, dy, iw, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("comp.animate_artwork")
        end
        dy = dy + 34

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("1-Click Exact Seamless Loop Presets:", ix, dy)
        dy = dy + 18
        for _, mp in ipairs({
            { id = "traveling_phosphor", label = "Traveling Phosphor Waves" },
            { id = "rutt_etra_travel",   label = "Rutt/Etra Scanline Travel" },
            { id = "crt_roll",           label = "CRT Scanline Roll" },
            { id = "ink_hatch_sweep",    label = "Engraving Hatch Sweep" },
            { id = "rgb_phase_dance",    label = "RGB Chromatic Orbit" },
        }) do
            if UI.button("qm_mp_" .. mp.id, "+ " .. mp.label, ix, dy, iw, 24, { font = UI.fonts.xs }) then
                dispatch("motion.apply_preset_by_id", { id = mp.id })
            end
            dy = dy + 28
        end

        dy = dy + 4
        if UI.button("qm_open_motion", "Open Video Animation & Curves →", ix, dy, iw, 26, { font = UI.fonts.xs, align = "center" }) then
            dispatch("workspace.video_anim")
        end
        dy = dy + 32

        if UI.button("qm_validate", "Validate Seamless Loop Seam", ix, dy, iw, 26, { font = UI.fonts.xs, align = "center" }) then
            dispatch("motion.validate_loop")
        end
        dy = dy + 32

        local rep = state.loop_validation
        if rep then
            local ok_s = (rep.certification == "exact_seamless")
            local note = (rep.notes and rep.notes[1]) or ""
            local _, wr = UI.fonts.xs:getWrap(note, iw - 14)
            local rh = 24 + #wr * (UI.fonts.xs:getHeight() + 2) + 8
            UI.set_color(ok_s and UI.theme.accent_bg or UI.theme.warn_bg)
            love.graphics.rectangle("fill", ix, dy, iw, rh)
            UI.solid_rect_outline(ix, dy, iw, rh, ok_s and UI.theme.accent or UI.theme.warn)
            UI.set_color(ok_s and UI.theme.accent or UI.theme.warn)
            love.graphics.print("CERT: " .. tostring(rep.certification):upper(), ix + 7, dy + 6)
            UI.set_color(UI.theme.text)
            love.graphics.printf(note, ix + 7, dy + 22, iw - 14, "left")
            dy = dy + rh + 8
        end

    else -- "fx" (Default Effect Stack Tab)
        local list = target.effects or {}
        -- Quick Add Row
        local qbw = math.floor((iw - 6) / 3)
        if UI.button("insp_add_dith", "+ Dither", ix, dy, qbw, 24, { primary = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("fx.add_kind", "Dither")
        end
        if UI.button("insp_add_sp", "+ Spectral", ix + qbw + 3, dy, qbw, 24, { font = UI.fonts.xs, align = "center" }) then
            dispatch("fx.add_spectral")
        end
        if UI.button("insp_add_more", "+ More…", ix + (qbw + 3) * 2, dy, iw - (qbw + 3) * 2, 24, { font = UI.fonts.xs, align = "center" }) then
            dispatch("ui.open_effects_tab")
        end
        dy = dy + 30

        if #list == 0 then
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.printf("Effect stack is empty (exact identity).\nAdd a Dither pass, Spectral Phosphor, or any of the 31 effects from the Effects library.", ix, dy + 6, iw, "left")
            dy = dy + 54
        else
            -- Compact Effect Stack list with reorder + select
            state.selected_fx_id = state.selected_fx_id or list[1].id
            local active_fx = nil
            for idx, fx in ipairs(list) do
                local is_sel = (fx.id == state.selected_fx_id)
                if is_sel then active_fx = fx end
                local row_h = 26
                local hov = UI.in_rect(ix, dy, iw - 54, row_h) and UI.active_id == nil
                UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.bg))
                love.graphics.rectangle("fill", ix, dy, iw, row_h)
                if is_sel then UI.solid_rect_outline(ix, dy, iw, row_h, UI.theme.accent or UI.theme.border_solid) else UI.dotted_rect(ix, dy, iw, row_h) end

                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(fx.enabled ~= false and UI.theme.text or UI.theme.text_muted)
                local lbl = (fx.enabled ~= false and "[*] " or "[ ] ") .. (fx.name or fx.kind)
                if fx.kind == "Dither" and fx.dither_config and fx.dither_config.dither then
                    lbl = lbl .. " (" .. tostring(fx.dither_config.dither.algorithm) .. ")"
                end
                love.graphics.print(UI.truncate(UI.fonts.xs, lbl, iw - 60), ix + 6, dy + 6)
                if hov and UI.pressed then
                    if state.selected_fx_id ~= fx.id then Inspector.scroll = 0 end
                    state.selected_fx_id = fx.id
                    active_fx = fx
                end
                if UI.button("fx_up_" .. tostring(fx.id), "↑", ix + iw - 50, dy + 3, 22, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and idx > 1 then
                    list[idx], list[idx - 1] = list[idx - 1], list[idx]
                    changed = true
                end
                if UI.button("fx_dn_" .. tostring(fx.id), "↓", ix + iw - 25, dy + 3, 22, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and idx < #list then
                    list[idx], list[idx + 1] = list[idx + 1], list[idx]
                    changed = true
                end
                dy = dy + row_h + 3
            end
            if not active_fx and list[1] then
                state.selected_fx_id = list[1].id
                active_fx = list[1]
            end
            dy = dy + 6
            if active_fx then
                local next_y, fx_ch = draw_effect_detail(active_fx, target.scope, target.owner_id or 0, ix, dy, iw, state, dispatch)
                dy = next_y
                if fx_ch then changed = true end
            end
        end
    end

    UI.set_clip()
    local total_h = (dy - y0) + 24
    Inspector._max_scroll = math.max(0, total_h - body_h)
    Inspector.scroll = math.max(0, math.min(Inspector._max_scroll, Inspector.scroll))
    Inspector._rect = { x = x, y = body_y, w = w, h = body_h }

    -- Subtle vertical scrollbar thumb whenever content overflows the inspector viewport
    if Inspector._max_scroll > 0 then
        local track_x = math.floor(x + w - 5)
        local thumb_h = math.max(24, math.floor(body_h * (body_h / math.max(body_h, total_h))))
        local frac = Inspector.scroll / math.max(1, Inspector._max_scroll)
        local thumb_y = math.floor(body_y + frac * (body_h - thumb_h))
        UI.set_color(UI.theme.border_dotted, 0.35)
        love.graphics.rectangle("fill", track_x, body_y, 3, body_h)
        UI.set_color(UI.theme.text_dim, 0.85)
        love.graphics.rectangle("fill", track_x, thumb_y, 3, thumb_h)
    end

    if changed then
        dispatch("nle.commit_live")
    end
end

function Inspector.on_wheel(dy)
    if Inspector._rect and UI.in_rect(Inspector._rect.x, Inspector._rect.y, Inspector._rect.w, Inspector._rect.h) then
        Inspector.scroll = math.max(0, math.min(Inspector._max_scroll or 0, Inspector.scroll - dy * 36))
        return true
    end
    return false
end

return Inspector
