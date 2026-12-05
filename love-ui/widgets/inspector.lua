-- Universal Contextual Inspector (Shared across IMAGE, VIDEO & MOTION workspaces)
-- Enforces:
--   * Explicit Owner Breadcrumb (zero silent fallback to Master FX! QA-032)
--   * Strict Discrete Palette vs Emission Gradient vs No-Color separation (UX-007/008, IMG-02/03)
--   * Authoritative Rust Schema-driven FX controls (with show_when, keyframe diamond, driver `f`)
--   * Owner-scoped Effect Removal (`composition_command("remove_effect")`)
--   * Quick Motion & Seamless Loop validation
local UI = require("lib.ui")
local SchemaInsp = require("lib.inspector")
local Popovers = require("widgets.popovers")
local GlitchInspector = require("widgets.glitch_inspector")
local json = require("lib.json")

local Inspector = {}

Inspector.tab = "fx" -- "props" | "fx" | "mask" | "motion"
Inspector.scroll = 0
Inspector.source_expanded = true
Inspector.comp_master_expanded = true
Inspector.clip_fx_expanded = true
Inspector.transition_expanded = true
Inspector._layer_expanded = {}
Inspector._scale_linked = {}
Inspector._eval_cache = { key = nil, values = {}, base_values = {}, domain_frames = {}, mapped_source_frame = nil }
Inspector._speed_drag = nil
Inspector._tr_drag = nil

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
        if al.id == algo_id or al.name == algo_id then return al end
    end
    return nil
end

local function algo_cap(algo_info, key, fallback)
    if not algo_info then return fallback == true end
    if algo_info[key] ~= nil then return algo_info[key] == true end
    if algo_info.capabilities and algo_info.capabilities[key] ~= nil then
        return algo_info.capabilities[key] == true
    end
    return fallback == true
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

local function count_dither_advanced(algo_info, consumer, d)
    local n = 15 -- 13 numeric Pre-Dither Adjust sliders + Grayscale + Invert (always real in Rust!)
    if consumer == "discrete_palette" then n = n + 1 end
    if algo_info then
        if algo_info.supports_krita_mode then n = n + 1 end
        if algo_info.supports_exact_quant then n = n + 1 end
        if algo_cap(algo_info, "uses_error_strength", algo_info.supports_error_strength) then n = n + 1 end
        if algo_cap(algo_info, "uses_error_clamp", algo_info.supports_serpentine) then n = n + 1 end
        if algo_info.supports_serpentine then n = n + 3 end
        if algo_cap(algo_info, "uses_halftone", algo_info.supports_halftone) then n = n + 6 end
        if algo_cap(algo_info, "uses_cmyk", algo_info.supports_cmyk) then n = n + 3 end
        if algo_info.supports_ascii then n = n + 3 end
        if algo_cap(algo_info, "uses_pattern_offset", algo_info.supports_pattern) then n = n + 3 end
        if algo_info.supports_pattern then n = n + 2 end
        if algo_cap(algo_info, "uses_riemersma", algo_info.supports_riemersma) then n = n + 2 end
        if algo_cap(algo_info, "uses_jitter", false) then n = n + 1 end
        if algo_cap(algo_info, "uses_temporal", algo_info.supports_temporal) then
            n = n + 1
            if d and (d.temporal_mode or "Locked") ~= "Locked" then n = n + 1 end
        end
        if algo_info.supports_alpha_mode then
            n = n + 1
            local am = d and (d.alpha_mode or "Preserve") or "Preserve"
            if am == "Clip" or am == "Threshold" then n = n + 1 end
        end
    end
    return n
end

local function draw_dither_advanced(fx, dc, algo_info, consumer, x, cy, w, anim_slider)
    local d = dc.dither
    local adj = dc.adjust
    local dirty = false
    local uid = "da_" .. tostring(fx.id) .. "_"

    local function hdr(title)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(UI.truncate(UI.fonts.xs, "-- " .. title, w), x, cy + 2)
        cy = cy + 16
    end

    local u_err_s = algo_cap(algo_info, "uses_error_strength", algo_info and algo_info.supports_error_strength)
    local u_err_c = algo_cap(algo_info, "uses_error_clamp", algo_info and algo_info.supports_serpentine)
    local u_half  = algo_cap(algo_info, "uses_halftone", algo_info and algo_info.supports_halftone)
    local u_cmyk  = algo_cap(algo_info, "uses_cmyk", algo_info and algo_info.supports_cmyk)
    local u_pat_o = algo_cap(algo_info, "uses_pattern_offset", algo_info and algo_info.supports_pattern)
    local u_riem  = algo_cap(algo_info, "uses_riemersma", algo_info and algo_info.supports_riemersma)
    local u_jit   = algo_cap(algo_info, "uses_jitter", false)
    local u_temp  = algo_cap(algo_info, "uses_temporal", algo_info and algo_info.supports_temporal)
    local s_serp  = algo_info and algo_info.supports_serpentine == true
    local s_pat   = algo_info and algo_info.supports_pattern == true
    local s_ascii = algo_info and algo_info.supports_ascii == true
    local s_alpha = algo_info and algo_info.supports_alpha_mode == true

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

    -- Error Diffusion controls (strictly gated on uses_error_strength / uses_error_clamp / supports_serpentine)
    if u_err_s or u_err_c or s_serp then
        hdr("ERROR DIFFUSION")
        if u_err_s then
            local es, ch, hh = anim_slider(uid .. "es", "Error Strength", "dither.error_strength", d.error_strength ~= nil and d.error_strength or 1.0, 0.0, 1.5, x, cy, w, { default = 1.0 })
            if ch then d.error_strength = es; dirty = true end; cy = cy + hh
        end
        if u_err_c then
            local el, ch2, hh2 = anim_slider(uid .. "el", "Error Limit", "dither.error_limit", d.error_limit ~= nil and d.error_limit or 1.5, 0.2, 4.0, x, cy, w, { default = 1.5 })
            if ch2 then d.error_limit = el; dirty = true end; cy = cy + hh2
        end
        if s_serp then
            local sp, ch, hh = UI.toggle(uid .. "serp", "Serpentine Scan", d.serpentine ~= false, x, cy, w)
            if ch then d.serpentine = sp; dirty = true end; cy = cy + hh
            local so, ch2, hh2 = UI.switcher(uid .. "so", "Scan Order", SCAN_ORDERS, d.scan_order or "Serpentine", x, cy, w)
            if ch2 then d.scan_order = so; dirty = true end; cy = cy + hh2
            local bp, ch3, hh3 = UI.switcher(uid .. "bp", "Border Policy", BORDER_POLICIES, d.border_policy or "Discard", x, cy, w)
            if ch3 then d.border_policy = bp; dirty = true end; cy = cy + hh3
        end
    end

    -- Halftone Screen controls (strictly gated on uses_halftone)
    if u_half then
        hdr("HALFTONE SCREEN")
        local hc, ch, hh = anim_slider(uid .. "hc", "Cell Size", "dither.halftone_cell", d.halftone_cell or 6.0, 2.0, 64.0, x, cy, w, { default = 6.0, suffix = " px" })
        if ch then d.halftone_cell = hc; dirty = true end; cy = cy + hh
        local ha, ch2, hh2 = anim_slider(uid .. "ha", "Screen Angle", "dither.halftone_angle", d.halftone_angle or 45.0, 0.0, 360.0, x, cy, w, { default = 45.0, suffix = "°" })
        if ch2 then d.halftone_angle = ha; dirty = true end; cy = cy + hh2
        local hs, ch3, hh3 = UI.switcher(uid .. "hs", "Dot Shape", HALFTONE_SHAPES, d.halftone_shape or "Circle", x, cy, w)
        if ch3 then d.halftone_shape = hs; dirty = true end; cy = cy + hh3
        local hsf, ch4, hh4 = anim_slider(uid .. "hsf", "Dot Softness", "dither.halftone_softness", d.halftone_softness or 0.0, 0.0, 1.0, x, cy, w, { default = 0.0 })
        if ch4 then d.halftone_softness = hsf; dirty = true end; cy = cy + hh4
        local hdg, ch5, hh5 = anim_slider(uid .. "hdg", "Dot Gain", "dither.halftone_dot_gain", d.halftone_dot_gain or 0.0, -0.5, 0.5, x, cy, w, { default = 0.0 })
        if ch5 then d.halftone_dot_gain = hdg; dirty = true end; cy = cy + hh5
        local has, ch6, hh6 = anim_slider(uid .. "has", "Dot Aspect", "dither.halftone_aspect", d.halftone_aspect or 1.0, 0.25, 4.0, x, cy, w, { default = 1.0 })
        if ch6 then d.halftone_aspect = has; dirty = true end; cy = cy + hh6
    end

    -- CMYK 4-Plate controls (strictly gated on uses_cmyk)
    if u_cmyk then
        hdr("CMYK 4-PLATE")
        local cp, ch, hh = UI.switcher(uid .. "cp", "Plate Preview", CMYK_PREVIEWS, d.cmyk_plate_preview or "Composite", x, cy, w)
        if ch then d.cmyk_plate_preview = cp; dirty = true end; cy = cy + hh
        local cg, ch2, hh2 = anim_slider(uid .. "cg", "GCR (Black Gen)", "dither.cmyk_gcr", d.cmyk_gcr ~= nil and d.cmyk_gcr or 0.75, 0.0, 1.0, x, cy, w, { default = 0.75 })
        if ch2 then d.cmyk_gcr = cg; dirty = true end; cy = cy + hh2
        local ci, ch3, hh3 = anim_slider(uid .. "ci", "Total Ink Limit", "dither.cmyk_ink_limit", d.cmyk_ink_limit or 3.0, 1.5, 4.0, x, cy, w, { default = 3.0 })
        if ch3 then d.cmyk_ink_limit = ci; dirty = true end; cy = cy + hh3
    end

    -- ASCII Mosaic controls (strictly gated on supports_ascii)
    if s_ascii then
        hdr("ASCII MOSAIC")
        local ac, ch, hh = UI.switcher(uid .. "ac", "Charset", ASCII_CHARSETS, d.ascii_charset or "Classic10", x, cy, w)
        if ch then d.ascii_charset = ac; dirty = true end; cy = cy + hh
        local asz, ch2, hh2 = anim_slider(uid .. "asz", "Cell Size", "dither.ascii_cell_size", d.ascii_cell_size or 8, 4, 24, x, cy, w, { int = true, default = 8, suffix = " px" })
        if ch2 then d.ascii_cell_size = math.floor(asz); dirty = true end; cy = cy + hh2
        local am, ch3, hh3 = UI.switcher(uid .. "am", "Color Mode", ASCII_COLORS, d.ascii_color_mode or "Palette", x, cy, w)
        if ch3 then d.ascii_color_mode = am; dirty = true end; cy = cy + hh3
    end

    -- Pattern & Riemersma controls (strictly gated on uses_pattern_offset / supports_pattern / uses_riemersma)
    if u_pat_o or s_pat then
        hdr("ORDERED PATTERN")
        if u_pat_o then
            local psc, ch, hh = anim_slider(uid .. "psc", "Pattern Scale", "dither.pattern_scale", d.pattern_scale or 1, 1, 8, x, cy, w, { int = true, default = 1, suffix = "x" })
            if ch then d.pattern_scale = math.floor(psc); dirty = true end; cy = cy + hh
            local pox, ch_ox, h_ox = anim_slider(uid .. "pox", "Pattern Origin X", "dither.pattern_offset_x", d.pattern_offset_x or 0, -64, 64, x, cy, w, { int = true, default = 0, suffix = " px" })
            if ch_ox then d.pattern_offset_x = math.floor(pox); dirty = true end; cy = cy + h_ox
            local poy, ch_oy, h_oy = anim_slider(uid .. "poy", "Pattern Origin Y", "dither.pattern_offset_y", d.pattern_offset_y or 0, -64, 64, x, cy, w, { int = true, default = 0, suffix = " px" })
            if ch_oy then d.pattern_offset_y = math.floor(poy); dirty = true end; cy = cy + h_oy
        end
        if s_pat then
            local pinv, ch2, hh2 = UI.toggle(uid .. "pinv", "Invert Pattern", d.pattern_invert == true, x, cy, w)
            if ch2 then d.pattern_invert = pinv; dirty = true end; cy = cy + hh2
            local pdec, ch3, hh3 = UI.toggle(uid .. "pdec", "Decorrelate RGB", d.channel_decorrelate == true, x, cy, w)
            if ch3 then d.channel_decorrelate = pdec; dirty = true end; cy = cy + hh3
        end
    end
    if u_riem then
        hdr("RIEMERSMA CURVE")
        local rq, ch, hh = anim_slider(uid .. "rq", "Queue Size", "dither.riemersma_queue", d.riemersma_queue or 16, 2, 128, x, cy, w, { int = true, default = 16 })
        if ch then d.riemersma_queue = math.floor(rq); dirty = true end; cy = cy + hh
        local rr, ch2, hh2 = anim_slider(uid .. "rr", "Decay Ratio", "dither.riemersma_ratio", d.riemersma_ratio or 0.125, 0.01, 0.99, x, cy, w, { default = 0.125 })
        if ch2 then d.riemersma_ratio = rr; dirty = true end; cy = cy + hh2
    end

    -- Noise, Temporal & Alpha (strictly capability- & mode-gated!)
    if u_jit or u_temp or s_alpha then
        hdr("NOISE, TEMPORAL & ALPHA")
        if u_jit then
            local nj, nj_ch, nj_h = anim_slider(uid .. "nj", "Noise Jitter", "dither.noise_jitter", d.noise_jitter or 0.0, 0.0, 0.5, x, cy, w, { default = 0.0 })
            if nj_ch then d.noise_jitter = nj; dirty = true end; cy = cy + nj_h
        end
        if u_temp then
            local tm, ch, hh = UI.switcher(uid .. "tm", "Temporal Mode", TEMPORAL_MODES, d.temporal_mode or "Locked", x, cy, w)
            if ch then d.temporal_mode = tm; dirty = true end; cy = cy + hh
            if (d.temporal_mode or "Locked") ~= "Locked" then
                local ts, ch2, hh2 = anim_slider(uid .. "ts", "Temporal Stability", "dither.temporal_stability", d.temporal_stability or 0.0, 0.0, 0.8, x, cy, w, { default = 0.0 })
                if ch2 then d.temporal_stability = ts; dirty = true end; cy = cy + hh2
            end
        end
        if s_alpha then
            local am, ch, hh = UI.switcher(uid .. "alm", "Alpha Mode", ALPHA_MODES, d.alpha_mode or "Preserve", x, cy, w)
            if ch then d.alpha_mode = am; dirty = true end; cy = cy + hh
            local cur_am = d.alpha_mode or "Preserve"
            if cur_am == "Clip" or cur_am == "Threshold" then
                local ac, ch2, hh2 = anim_slider(uid .. "alc", "Alpha Clip", "dither.alpha_clip", d.alpha_clip ~= nil and d.alpha_clip or 0.5, 0.0, 1.0, x, cy, w, { default = 0.5 })
                if ch2 then d.alpha_clip = ac; dirty = true end; cy = cy + hh2
            end
        end
    end

    -- Pre-Dither Adjustments (executed by `preprocess_image_only` in Rust on ALL algorithms!)
    hdr("PRE-DITHER ADJUSTMENTS")
    local ex, chex, hex = anim_slider(uid .. "ex", "Exposure", "dither.adjust.exposure", adj.exposure or 0.0, -3.0, 3.0, x, cy, w, { default = 0.0, suffix = " ev" })
    if chex then adj.exposure = ex; dirty = true end; cy = cy + hex
    local ct, ch1, h1 = anim_slider(uid .. "ct", "Contrast", "dither.adjust.contrast", adj.contrast or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
    if ch1 then adj.contrast = ct; dirty = true end; cy = cy + h1
    local br, ch2, h2 = anim_slider(uid .. "br", "Brightness", "dither.adjust.brightness", adj.brightness or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
    if ch2 then adj.brightness = br; dirty = true end; cy = cy + h2
    local gm, ch3, h3 = anim_slider(uid .. "gm", "Gamma", "dither.adjust.gamma", adj.gamma or 1.0, 0.2, 3.0, x, cy, w, { default = 1.0 })
    if ch3 then adj.gamma = gm; dirty = true end; cy = cy + h3
    local hl, chhl, hhl = anim_slider(uid .. "hl", "Highlights", "dither.adjust.highlights", adj.highlights or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
    if chhl then adj.highlights = hl; dirty = true end; cy = cy + hhl
    local sd, chsd, hsd = anim_slider(uid .. "sd", "Shadows", "dither.adjust.shadows", adj.shadows or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
    if chsd then adj.shadows = sd; dirty = true end; cy = cy + hsd
    local sa, ch4, h4 = anim_slider(uid .. "sa", "Saturation", "dither.adjust.saturation", adj.saturation or 0.0, -1.0, 2.0, x, cy, w, { default = 0.0 })
    if ch4 then adj.saturation = sa; dirty = true end; cy = cy + h4
    local hu, chhu, hhu = anim_slider(uid .. "hu", "Hue Shift", "dither.adjust.hue_shift", adj.hue_shift or 0.0, -180.0, 180.0, x, cy, w, { default = 0.0, suffix = "°" })
    if chhu then adj.hue_shift = hu; dirty = true end; cy = cy + hhu
    local tp, chtp, htp = anim_slider(uid .. "tp", "Temperature", "dither.adjust.temperature", adj.temperature or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
    if chtp then adj.temperature = tp; dirty = true end; cy = cy + htp
    local tn, chtn, htn = anim_slider(uid .. "tn", "Tint", "dither.adjust.tint", adj.tint or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
    if chtn then adj.tint = tn; dirty = true end; cy = cy + htn
    local gs, ch5, h5 = UI.switcher(uid .. "gs", "Grayscale", GRAYSCALE_MODES, adj.grayscale or "None", x, cy, w)
    if ch5 then adj.grayscale = gs; dirty = true end; cy = cy + h5
    local inv, ch6, h6 = UI.toggle(uid .. "inv", "Invert Source", adj.invert == true, x, cy, w)
    if ch6 then adj.invert = inv; dirty = true end; cy = cy + h6
    local sh, ch7, h7 = anim_slider(uid .. "sh", "Pre-Sharpen", "dither.adjust.sharpen", adj.sharpen or 0.0, 0.0, 2.0, x, cy, w, { default = 0.0 })
    if ch7 then adj.sharpen = sh; dirty = true end; cy = cy + h7
    local bl, ch8, h8 = anim_slider(uid .. "bl", "Pre-Blur", "dither.adjust.blur", adj.blur or 0.0, 0.0, 8.0, x, cy, w, { default = 0.0, suffix = " px" })
    if ch8 then adj.blur = bl; dirty = true end; cy = cy + h8
    local sb, ch9, h9 = anim_slider(uid .. "sb", "Sobel Ink Edge", "dither.adjust.sobel_edge_mix", adj.sobel_edge_mix or 0.0, 0.0, 1.0, x, cy, w, { default = 0.0 })
    if ch9 then adj.sobel_edge_mix = sb; dirty = true end; cy = cy + h9

    return cy, dirty
end

local function path_matches(ch_path, path, alt_path)
    if not ch_path then return false end
    if ch_path == path or (alt_path and ch_path == alt_path) then return true end
    -- Handle `.pos` <-> `.position` gradient aliases seamlessly
    if path and path:sub(-4) == ".pos" and ch_path == (path:sub(1, -5) .. ".position") then return true end
    if path and path:sub(-9) == ".position" and ch_path == (path:sub(1, -10) .. ".pos") then return true end
    return false
end

local function find_channel(fx, path, alt_path)
    if not fx or not fx.animated_channels then return nil end
    for _, ch in ipairs(fx.animated_channels) do
        if path_matches(ch.path, path, alt_path) then return ch end
    end
    return nil
end

local function format_eval_text(ev, is_int)
    if type(ev) ~= "number" or ev ~= ev then return nil end
    if math.abs(ev) < 1e-9 then ev = 0 end
    if is_int then
        return string.format("eval %d", math.floor(ev + 0.5))
    end
    return string.format("eval %.3g", ev)
end

-- Cache authoritative Rust `eval_effect_channels` at most once per (rev, frame, comp_id, clip_id, scope, owner_id, effect_id) (V1-005 / ENG-T10 / FU-02)
local function get_effect_eval_cache(state, fx_ctx, fx, cur_f)
    local has_ch = fx and fx.animated_channels and #fx.animated_channels > 0
    if not fx or (not has_ch and not (fx_ctx and fx_ctx.is_source)) then
        return { values = {}, base_values = {}, domain_frames = {}, mapped_source_frame = nil }
    end
    local owner_scope = fx_ctx and fx_ctx.scope or ""
    local owner_id = (fx_ctx and fx_ctx.owner_id) or 0
    local comp_id = fx_ctx and fx_ctx.comp_id or nil
    local clip_id = fx_ctx and fx_ctx.clip_id or nil
    local rev_a = (state and state.nle_state_rev) or 0
    local rev_b = (state and state.status and state.status.state_revision) or 0
    local key = string.format("%s:%s|%s|%s|%s|%s|%s|%s",
        tostring(rev_a), tostring(rev_b), tostring(cur_f),
        tostring(comp_id or ""), tostring(clip_id or 0),
        tostring(owner_scope), tostring(owner_id), tostring(fx.id))
    local c = Inspector._eval_cache
    if c and c.key == key then
        return c
    end
    local entry = { key = key, values = {}, base_values = {}, domain_frames = {}, mapped_source_frame = nil }
    if state and state.bridge and state.bridge.animation_command then
        local res = state.bridge:animation_command({
            op = "eval_effect_channels",
            comp_id = comp_id,
            clip_id = clip_id,
            scope = owner_scope,
            owner_id = owner_id,
            effect_id = fx.id,
            frame = cur_f,
        })
        if res and res.ok then
            entry.values = res.values or {}
            entry.base_values = res.base_values or {}
            entry.domain_frames = res.domain_frames or {}
            entry.mapped_source_frame = res.mapped_source_frame
        end
    end
    Inspector._eval_cache = entry
    return entry
end

local function format_source_frame(f)
    if type(f) ~= "number" or f ~= f then return "--" end
    if math.abs(f - math.floor(f + 0.5)) < 1e-3 then
        return string.format("%d", math.floor(f + 0.5))
    end
    return string.format("%.2f", f)
end

local function kf_state_for(fx, path, frame, eval_cache, alt_path)
    local ch = find_channel(fx, path, alt_path)
    if not ch or ch.orphan_reason ~= nil then return "none", false, nil end
    local has_drv = (ch.driver ~= nil) or (ch.modifiers and #ch.modifiers > 0)
    local cmp_f = (eval_cache and eval_cache.domain_frames and eval_cache.domain_frames[ch.path]) or frame
    if ch.keys and #ch.keys > 0 then
        for _, k in ipairs(ch.keys) do
            if math.abs((k.frame or 0) - cmp_f) < 0.5 then
                return "key", has_drv, ch
            end
        end
        return "track", has_drv, ch
    end
    return has_drv and "track" or "none", has_drv, ch
end

local function eval_info_for(fx, path, is_int, eval_cache, alt_path)
    local ch = find_channel(fx, path, alt_path)
    if not ch or ch.enabled == false or ch.orphan_reason ~= nil then
        return nil, nil
    end
    local vals = eval_cache and eval_cache.values
    if not vals then return nil, nil end
    local ev = vals[ch.path]
    if ev == nil then ev = vals[path] end
    if ev == nil and alt_path then ev = vals[alt_path] end
    if type(ev) == "number" and ev == ev then
        return format_eval_text(ev, is_int), ev
    end
    return nil, nil
end

-- Draw schema-driven controls + STRICT contextual color consumer UI for a selected EffectLayer
-- `fx_ctx` = { comp_id, clip_id, scope, owner_id, owner_label, breadcrumb, is_source, fx_list }
local function draw_effect_detail(fx, fx_ctx, x, y, w, state, dispatch)
    local cy = y
    local catalog = state.catalog
    local sc = find_schema(catalog, fx.kind)
    local cur_f = (state.status and state.status.current_frame) or 0
    local dirty_fx = false
    local owner_scope = fx_ctx.scope
    local owner_id = fx_ctx.owner_id or 0
    local comp_id = fx_ctx.comp_id
    local clip_id = fx_ctx.clip_id
    local eval_cache = get_effect_eval_cache(state, fx_ctx, fx, cur_f)

    local frozen_fx_target = {
        comp_id = comp_id,
        clip_id = clip_id,
        scope = owner_scope,
        owner_id = owner_id,
        effect_id = fx.id,
        breadcrumb = tostring(fx_ctx.breadcrumb or fx_ctx.owner_label or "Effect") .. " > " .. tostring(fx.name or fx.kind),
    }

    -- Header bar for selected effect
    local fx_locked = (fx.locked == true)
    UI.set_color(UI.theme.surface_hi)
    love.graphics.rectangle("fill", x, cy, w, 28)
    if fx_locked then
        UI.solid_rect_outline(x, cy, w, 28, UI.theme.warn or UI.theme.danger)
    elseif fx_ctx.is_source then
        UI.solid_rect_outline(x, cy, w, 28, UI.theme.accent or UI.theme.border_solid)
    else
        UI.dotted_rect(x, cy, w, 28)
    end
    love.graphics.setFont(UI.fonts.xs)
    local compact_hdr = (w < 240)
    local rm_w = compact_hdr and 28 or 58
    local en_w = compact_hdr and 30 or 38
    local lk_w = compact_hdr and 22 or 38
    local gap_h = compact_hdr and 3 or 4
    local rm_x = x + w - rm_w - 4
    local en_x = rm_x - en_w - gap_h
    local lock_x = en_x - lk_w - gap_h
    local lk_lbl = compact_hdr and "L" or (fx_locked and "Unlk" or "Lock")
    local rm_lbl = compact_hdr and "Del" or "Remove"
    UI.set_color(fx_locked and UI.theme.warn or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, (fx_locked and "[LOCKED] " or "") .. (sc and sc.label or fx.kind), math.max(0, lock_x - (x + 8) - 4)), x + 8, cy + 7)
    if UI.button("fx_lk_" .. tostring(fx.id), lk_lbl, lock_x, cy + 4, lk_w, 20, { active = fx_locked, danger = fx_locked, ghost = not fx_locked, font = UI.fonts.xs, align = "center", tooltip = fx_locked and "Unlock effect layer" or "Lock effect layer to prevent accidental edits" }) then
        fx.locked = not fx_locked
        dirty_fx = true
        return cy + 32, true
    end
    if UI.button("fx_en_" .. tostring(fx.id), fx.enabled ~= false and "ON" or "OFF", en_x, cy + 4, en_w, 20, { active = fx.enabled ~= false, disabled = fx_locked, font = UI.fonts.xs, align = "center" }) then
        fx.enabled = not (fx.enabled ~= false)
        dirty_fx = true
    end
    if UI.button("fx_rm_" .. tostring(fx.id), rm_lbl, rm_x, cy + 4, rm_w, 20, { danger = true, disabled = fx_locked, font = UI.fonts.xs, align = "center" }) then
        if (owner_scope == "comp_layer" or owner_scope == "comp_master") and fx_ctx.fx_list then
            for i = #fx_ctx.fx_list, 1, -1 do
                if fx_ctx.fx_list[i].id == fx.id then
                    table.remove(fx_ctx.fx_list, i)
                    break
                end
            end
            if state.selected_fx_id == fx.id then state.selected_fx_id = nil end
            if state.selected_fx_ref and state.selected_fx_ref.effect_id == fx.id then state.selected_fx_ref = nil end
            return cy + 32, true
        end
        dispatch("fx.remove", { comp_id = comp_id, clip_id = clip_id, scope = owner_scope, owner_id = owner_id, effect_id = fx.id })
        return cy + 32, false
    end
    cy = cy + 31

    if fx_locked then
        local lmsg = "Effect '" .. tostring(fx.name or fx.kind) .. "' is locked and cannot be edited. Unlock it to change parameters."
        love.graphics.setFont(UI.fonts.xs)
        local _, wrapped = UI.fonts.xs:getWrap(lmsg, math.max(60, w - 16))
        local bh = math.max(42, #wrapped * (UI.fonts.xs:getHeight() + 3) + 14)
        UI.set_color(UI.theme.warn_bg)
        love.graphics.rectangle("fill", x, cy + 2, w, bh)
        UI.solid_rect_outline(x, cy + 2, w, bh, UI.theme.warn)
        UI.set_color(UI.theme.warn)
        love.graphics.printf(lmsg, x + 8, cy + 9, math.max(60, w - 16), "left")
        cy = cy + bh + 8
        if UI.button("fx_unlk_banner_" .. tostring(fx.id), "Unlock Effect Layer", x, cy, w, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
            fx.locked = false
            return cy + 32, true
        end
        return cy + 34, false
    end

    -- Explicit Source Artwork time-mapping status banner when inspecting a linked comp effect inside Video (FU-02)
    if fx_ctx.is_source then
        UI.set_color(UI.theme.accent_bg)
        love.graphics.rectangle("fill", x, cy, w, 20)
        UI.dotted_rect(x, cy, w, 20, UI.theme.accent)
        love.graphics.setFont(UI.fonts.xs)
        local f_str = format_source_frame(eval_cache.mapped_source_frame)
        local src_f_txt = (w < 250) and ("f=" .. f_str) or ("Source f=" .. f_str)
        local sf_w = UI.fonts.xs:getWidth(src_f_txt) + 8
        local right_x = x + w - sf_w + 2
        local left_x = x + 6
        local src_prefix = (w < 250) and "[Src] " or "[Source] "
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, src_prefix .. tostring(fx_ctx.owner_label or "Artwork"), math.max(0, right_x - left_x - 4)), left_x, cy + 3)
        love.graphics.print(src_f_txt, right_x, cy + 3)
        cy = cy + 24
    else
        cy = cy + 3
    end

    -- UX-28 / FU-02: Local anchored [f] property driver popover directly beside the slider (never hijacks workspace!)
    local function open_prop_driver(path, label, min_v, max_v, def_v, anchor, unit)
        local a = anchor or { x = x + w - 22, y = cy, w = 22, h = 22 }
        Popovers.open_prop_driver(a, {
            comp_id = comp_id,
            clip_id = clip_id,
            scope = owner_scope,
            owner_id = owner_id,
            effect_id = fx.id,
            effect_name = fx.name or fx.kind,
            owner_label = fx_ctx.owner_label or fx_ctx.breadcrumb or "",
            path = path,
            label = label or path,
            min = min_v,
            max = max_v,
            default = def_v,
            unit = unit or "",
        }, state)
    end

    local function toggle_kf_authoritative(path, val)
        dispatch("anim.toggle_keyframe", {
            comp_id = comp_id,
            clip_id = clip_id,
            scope = owner_scope,
            owner_id = owner_id,
            effect_id = fx.id,
            path = path,
            value = val,
            frame = cur_f,
        })
    end

    local function set_kf_authoritative(path, val)
        local drag_key = tostring(fx.id) .. ":" .. tostring(path) .. ":" .. tostring(cur_f)
        local is_cont = (UI.active_id ~= nil) and (Inspector._kf_drag_key == drag_key)
        if UI.active_id ~= nil then
            Inspector._kf_drag_key = drag_key
        else
            Inspector._kf_drag_key = nil
        end
        dispatch("anim.set_keyframe_at", {
            comp_id = comp_id,
            clip_id = clip_id,
            scope = owner_scope,
            owner_id = owner_id,
            effect_id = fx.id,
            path = path,
            value = val,
            frame = cur_f,
            skip_undo = is_cont,
        })
    end

    -- Unified animatable slider helper (V1-001, V1-002, V1-005, UX-28, BUG-004):
    -- Renders base value + authoritative Rust `[eval X]` badge + `[◇]` authoritative keyframe toggle + `[f]` local driver popover!
    -- Dragging an already-animated channel updates/inserts a keyframe at `cur_f` so edits take immediate effect.
    local function anim_slider(uid, label, path, base_v, min_v, max_v, sx, sy, sw, opts)
        opts = opts or {}
        local kf_st, has_drv, ch = kf_state_for(fx, path, cur_f, eval_cache)
        local has_keys = (ch ~= nil and ch.keys ~= nil and #ch.keys > 0)
        local ev_txt, ev_num = eval_info_for(fx, path, opts.int, eval_cache)
        local s_opts = {}
        for k, v in pairs(opts) do s_opts[k] = v end
        s_opts.kf_state = kf_st
        s_opts.drv_state = has_drv and "active" or "none"
        if ev_txt then s_opts.eval_text = ev_txt end
        if type(ev_num) == "number" then s_opts.eval_value = ev_num end

        local shown_v = (has_keys and type(ev_num) == "number") and ev_num or base_v
        local nv, chg, h, kfc, drvc = UI.slider(uid, label, shown_v, min_v, max_v, sx, sy, sw, s_opts)
        if drvc then
            open_prop_driver(path, label, min_v, max_v, opts.default, { x = sx + sw - 22, y = sy, w = 22, h = 22 }, opts.suffix or opts.unit or "")
            return base_v, false, h
        elseif kfc then
            local kf_val = (has_keys or has_drv) and ((type(ev_num) == "number") and ev_num or shown_v) or base_v
            toggle_kf_authoritative(path, kf_val)
            return base_v, false, h
        elseif chg then
            if opts.int then nv = math.floor(nv + 0.5) end
            if has_keys then
                set_kf_authoritative(path, nv)
                return nv, false, h
            end
            return nv, true, h
        end
        return base_v, false, h
    end

    -- Common Mix & Blend Mode (with ◇ keyframe + f driver + live eval readout!)
    local op_v, op_ch, op_h = anim_slider("fx_op_" .. tostring(fx.id), "Mix / Opacity", "opacity", fx.opacity or 1.0, 0.0, 1.0, x, cy, w, {
        default = 1.0,
    })
    if op_ch then
        fx.opacity = op_v
        dirty_fx = true
    end
    cy = cy + op_h

    local bm, bm_ch, bm_h = UI.switcher("fx_bm_" .. tostring(fx.id), "Blend Mode", BLEND_MODES, fx.blend_mode or "Normal", x, cy, w)
    if bm_ch then fx.blend_mode = bm; dirty_fx = true end
    cy = cy + bm_h + 4

    -- Special Dither Engine Inspector + Strict Palette vs Gradient Separation (UX-007/008, IMG-02/03, V1-012, FU-05, UX-35!)
    local is_spectral_dither = false
    local dither_algo_info = nil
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
        dither_algo_info = algo_info
        local consumer = (algo_info and algo_info.color_consumer) or "discrete_palette"
        is_spectral_dither = (algo_id == "SpectralPhosphor" or consumer == "emission_gradient")

        -- FU-05 / FU-T09: Algorithm header + explicit [Change Algorithm…] button opening in-place Popover (ZERO duplicate pass!)
        love.graphics.setFont(UI.fonts.xs)
        local chg_lbl = (w < 260) and "Change…" or "Change Algorithm…"
        local chg_w = math.min(math.floor(w * 0.56), UI.fonts.xs:getWidth(chg_lbl) + 14)
        local chg_x = x + w - chg_w
        local alg_prefix = (w < 260) and "ALGO: " or "ALGORITHM: "
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, alg_prefix .. (algo_info and algo_info.name or algo_id), math.max(0, w - chg_w - 6)), x, cy + 4)
        if UI.button("d_chg_alg_" .. tostring(fx.id), chg_lbl, chg_x, cy, chg_w, 22, {
            primary = false,
            font = UI.fonts.xs,
            align = "center",
            tooltip = "Switch Dither Algorithm in-place (all 53 algorithms, no duplicate pass)",
        }) then
            Popovers.open_algo_picker({ x = chg_x, y = cy, w = chg_w, h = 22 }, frozen_fx_target, algo_id)
        end
        cy = cy + 26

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
        local qs_lbl = (w < 290) and "Quick Switch" or "Quick Switch (all 53 via Change Algorithm…)"
        local na, ach, ah = UI.switcher("d_alg_" .. tostring(fx.id), qs_lbl, quick_algos, algo_id, x, cy, w)
        if ach then
            dispatch("fx.change_algo", { target = frozen_fx_target, algorithm = na })
        end
        cy = cy + ah + 4

        local ps, ps_ch, ps_h = anim_slider("d_ps_" .. tostring(fx.id), "Pixel Scale", "dither.adjust.pixel_scale", dc.adjust.pixel_scale or 1, 1, 12, x, cy, w, {
            int = true, default = 1, suffix = "x",
        })
        if ps_ch then dc.adjust.pixel_scale = math.floor(ps); dirty_fx = true end
        cy = cy + ps_h

        -- Appendix B / V1-012: Dither Spread strictly gated on `algo_info.uses_spread`
        if not is_spectral_dither and algo_cap(algo_info, "uses_spread", false) then
            local sp, sp_ch, sp_h = anim_slider("d_sp_" .. tostring(fx.id), "Dither Spread", "dither.spread", dc.dither.spread or 1.0, 0.0, 2.5, x, cy, w, {
                default = 1.0,
            })
            if sp_ch then
                dc.dither.spread = sp
                dirty_fx = true
            end
            cy = cy + sp_h
        end

        -- Manual & Animatable Carrier / Scanline Phase strictly gated on `algo_info.uses_wave_phase` (V1-008 / V1-012!)
        if algo_cap(algo_info, "uses_wave_phase", false) then
            local pt, pt_ch, pt_h = anim_slider("d_pt_" .. tostring(fx.id), "Wave / Scan Phase", "dither.phase_turns", dc.dither.phase_turns or 0.0, -2.0, 2.0, x, cy, w, {
                default = 0.0, suffix = " turns",
            })
            if pt_ch then
                dc.dither.phase_turns = pt
                -- V1-008: Explicit manual phase override so `phase_turns = 0.0` holds phase 0 instead of auto-drifting!
                dc.dither.phase_override = true
                dirty_fx = true
            end
            cy = cy + pt_h
        end

        -- CONTEXTUAL COLOR SECTION: Strictly driven by `algo_info.color_consumer`! (UX-35)
        if consumer == "discrete_palette" then
            UI.dotted_hline(x, cy + 2, w)
            cy = cy + 8
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, "QUANTIZATION PALETTE (Discrete Colors)", w), x, cy)
            cy = cy + 18

            local p_opts = {}
            for _, pid in ipairs(QUICK_PALETTES) do p_opts[#p_opts + 1] = { value = pid, label = pid } end
            local active_pal_val = (dc.palette.source == "Custom") and "__custom__" or (dc.palette.preset_id or "pico8")
            local pal_hdr = (dc.palette.source == "Custom")
                and ((w < 240) and "Palettes (Custom)" or "Built-in Palettes (Custom Active)")
                or ((w < 240) and "Palettes" or "Built-in Palettes")
            local np, pch, ph = UI.switcher("d_pal_" .. tostring(fx.id), pal_hdr, p_opts, active_pal_val, x, cy, w)
            if pch then
                dc.palette.source = "Preset"
                dc.palette.preset_id = np
                dirty_fx = true
            end
            cy = cy + ph + 2

            -- Scoped Extract Palette (UX-007: writes ONLY into THIS Dither effect, NEVER global config!)
            local ext_lbl = UI.truncate(UI.fonts.xs, "Extract 8 Colors from Frame -> This Effect", math.max(40, w - 16))
            if UI.button("d_ext_pal_" .. tostring(fx.id), ext_lbl, x, cy, w, 24, { font = UI.fonts.xs, align = "center" }) then
                dispatch("palette.extract_to_effect", { fx = fx, count = 8 })
                dirty_fx = true
            end
            cy = cy + 28

            -- Resolve active swatches & allow clicking ANY swatch to customize colors live!
            local swatches = nil
            if dc.palette.source == "Custom" and dc.palette.custom_colors and #dc.palette.custom_colors > 0 then
                swatches = dc.palette.custom_colors
            elseif catalog and catalog.palettes then
                for _, p in ipairs(catalog.palettes) do
                    if p.id == dc.palette.preset_id then swatches = p.colors; break end
                end
            end
            local function ensure_custom_palette()
                if dc.palette.source ~= "Custom" or not dc.palette.custom_colors or #dc.palette.custom_colors == 0 then
                    local copied = {}
                    for _, c in ipairs(swatches or { { 0, 0, 0 }, { 255, 255, 255 } }) do
                        copied[#copied + 1] = { c[1] or 0, c[2] or 0, c[3] or 0 }
                    end
                    dc.palette.custom_colors = copied
                    dc.palette.source = "Custom"
                end
                swatches = dc.palette.custom_colors
            end

            Inspector._pal_sel = Inspector._pal_sel or {}
            local sel_ci = Inspector._pal_sel[fx.id]
            if swatches and #swatches > 0 then
                if sel_ci and sel_ci > #swatches then sel_ci = #swatches; Inspector._pal_sel[fx.id] = sel_ci end
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, "Palette Colors (click to edit):", math.max(0, w)), x, cy)
                cy = cy + 15

                local cols_per_row = math.max(4, math.min(8, math.floor((w + 3) / 25)))
                local sw_sz = math.max(16, math.min(26, math.floor((w - (cols_per_row - 1) * 3) / cols_per_row)))
                local count = math.min(32, #swatches)
                for i = 1, count do
                    local c = swatches[i]
                    if type(c) == "table" and #c >= 3 then
                        local col_i = (i - 1) % cols_per_row
                        local row_i = math.floor((i - 1) / cols_per_row)
                        local sx = x + col_i * (sw_sz + 3)
                        local sy = cy + row_i * (20 + 3)
                        if UI.color_swatch("d_sw_" .. tostring(fx.id) .. "_" .. tostring(i), c, sx, sy, sw_sz, 20, sel_ci == i, {
                            tooltip = string.format("Color #%d (%d, %d, %d) — click to edit", i, c[1] or 0, c[2] or 0, c[3] or 0),
                        }) then
                            Inspector._pal_sel[fx.id] = (sel_ci == i) and nil or i
                            sel_ci = Inspector._pal_sel[fx.id]
                        end
                    end
                end
                local rows_used = math.max(1, math.ceil(count / cols_per_row))
                cy = cy + rows_used * 23 + 3

                -- [+ Add Color] / [- Remove Color] row
                local half_w = math.floor((w - 4) * 0.5)
                if UI.button("d_sw_add_" .. tostring(fx.id), "+ Add Color", x, cy, half_w, 22, { ghost = true, disabled = count >= 32, font = UI.fonts.xs, align = "center", tooltip = "Add a new custom color swatch" }) then
                    ensure_custom_palette()
                    local base = (sel_ci and swatches[sel_ci]) or { 80, 235, 195 }
                    swatches[#swatches + 1] = { math.min(255, (base[1] or 0) + 24), math.min(255, (base[2] or 0) + 24), math.min(255, (base[3] or 0) + 24) }
                    Inspector._pal_sel[fx.id] = #swatches
                    sel_ci = #swatches
                    dirty_fx = true
                end
                if UI.button("d_sw_del_" .. tostring(fx.id), "- Remove", x + half_w + 4, cy, w - half_w - 4, 22, { danger = true, disabled = (not sel_ci) or (#swatches <= 2), font = UI.fonts.xs, align = "center", tooltip = "Remove selected palette color (minimum 2)" }) then
                    ensure_custom_palette()
                    if sel_ci and #swatches > 2 then
                        table.remove(swatches, sel_ci)
                        Inspector._pal_sel[fx.id] = math.min(sel_ci, #swatches)
                        sel_ci = Inspector._pal_sel[fx.id]
                        dirty_fx = true
                    end
                end
                cy = cy + 26

                -- Inline RGB Color Editor for selected swatch
                if sel_ci and swatches[sel_ci] then
                    local sc_col = swatches[sel_ci]
                    local sl_h = UI.compact_spacing and 34 or 40
                    local box_h = 24 + sl_h * 3 + 4
                    UI.set_color(UI.theme.bg)
                    love.graphics.rectangle("fill", x, cy, w, box_h)
                    UI.solid_rect_outline(x, cy, w, box_h, UI.theme.accent or UI.theme.border_solid)
                    local ex, ew, ey = x + 6, w - 12, cy + 5
                    love.graphics.setColor((sc_col[1] or 0) / 255, (sc_col[2] or 0) / 255, (sc_col[3] or 0) / 255, 1)
                    love.graphics.rectangle("fill", ex, ey, 18, 14)
                    UI.solid_rect_outline(ex, ey, 18, 14, UI.theme.border_solid)
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("Edit Color #%d  #%02X%02X%02X", sel_ci, sc_col[1] or 0, sc_col[2] or 0, sc_col[3] or 0), math.max(0, ew - 24)), ex + 24, ey)
                    ey = ey + 18

                    local rv, rch, rh = UI.slider("d_c_r_" .. tostring(fx.id), "Red", sc_col[1] or 0, 0, 255, ex, ey, ew, { int = true })
                    if rch then ensure_custom_palette(); swatches[sel_ci][1] = math.floor(rv + 0.5); dirty_fx = true end
                    ey = ey + rh
                    local gv, gch, gh = UI.slider("d_c_g_" .. tostring(fx.id), "Green", sc_col[2] or 0, 0, 255, ex, ey, ew, { int = true })
                    if gch then ensure_custom_palette(); swatches[sel_ci][2] = math.floor(gv + 0.5); dirty_fx = true end
                    ey = ey + gh
                    local bv, bch, bh = UI.slider("d_c_b_" .. tostring(fx.id), "Blue", sc_col[3] or 0, 0, 255, ex, ey, ew, { int = true })
                    if bch then ensure_custom_palette(); swatches[sel_ci][3] = math.floor(bv + 0.5); dirty_fx = true end
                    cy = cy + box_h + 6
                end
            end

        elseif is_spectral_dither then
            UI.dotted_hline(x, cy + 2, w)
            cy = cy + 8
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, "EMISSION GRADIENT (Continuous Phosphor)", w), x, cy)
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

            local loop_lbl = UI.truncate(UI.fonts.xs, "+ Attach Seamless Traveling Phosphor Loop", math.max(40, w - 16))
            if UI.button("sp_loop_1click_" .. tostring(fx.id), loop_lbl, x, cy, w, 24, { primary = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("motion.apply_preset_by_id", { id = "traveling_phosphor", fx = fx })
            end
            cy = cy + 30

            -- Reuse authoritative 48-parameter Spectral Phosphor schema + Gradient Editor with ◇, f, and live Rust eval!
            local sp_sc = find_schema(catalog, "SpectralPhosphor")
            local sp_path = function(pid)
                local glow_map = {
                    glow_strength = "glow.strength",
                    glow_threshold = "glow.threshold",
                    glow_knee = "glow.knee",
                    exposure_ev = "glow.exposure_ev",
                }
                return "dither.spectral." .. (glow_map[pid] or pid)
            end
            local sp_alt_path = function(pid)
                return "dither.spectral." .. tostring(pid)
            end
            local sp_ch, sp_h = SchemaInsp.draw_spectral_dither(dc.dither.spectral, sp_sc, x, cy, w, nil, {
                id_prefix = "dsp_" .. tostring(fx.id),
                authoritative_kf = true,
                eval_param = function(pid, base_v)
                    local _, _, ch = kf_state_for(fx, sp_path(pid), cur_f, eval_cache, sp_alt_path(pid))
                    if ch and ch.keys and #ch.keys > 0 then
                        local _, ev_num = eval_info_for(fx, sp_path(pid), false, eval_cache, sp_alt_path(pid))
                        if type(ev_num) == "number" then return ev_num end
                    end
                    return base_v
                end,
                eval_info = function(pid, _, is_int)
                    return eval_info_for(fx, sp_path(pid), is_int, eval_cache, sp_alt_path(pid))
                end,
                kf_state = function(pid)
                    local st_kf = kf_state_for(fx, sp_path(pid), cur_f, eval_cache, sp_alt_path(pid))
                    return st_kf
                end,
                drv_state = function(pid)
                    local _, has_d = kf_state_for(fx, sp_path(pid), cur_f, eval_cache, sp_alt_path(pid))
                    return has_d and "active" or "none"
                end,
                toggle_kf = function(pid, cur_v)
                    toggle_kf_authoritative(sp_path(pid), cur_v)
                end,
                on_param_edit = function(pid, nv)
                    local _, _, ch = kf_state_for(fx, sp_path(pid), cur_f, eval_cache, sp_alt_path(pid))
                    if ch and ch.keys and #ch.keys > 0 then
                        set_kf_authoritative(sp_path(pid), nv)
                        return true
                    end
                    return false
                end,
                open_driver = function(pid, lbl, mn, mx, def, anchor, unit)
                    open_prop_driver(sp_path(pid), lbl, mn, mx, def, anchor, unit)
                end,
                grad_kf_state = function(gpath, idx_path)
                    local st_kf = kf_state_for(fx, gpath, cur_f, eval_cache, idx_path)
                    return st_kf
                end,
                grad_drv_state = function(gpath, idx_path)
                    local _, has_d = kf_state_for(fx, gpath, cur_f, eval_cache, idx_path)
                    return has_d and "active" or "none"
                end,
                grad_eval_info = function(gpath, _, is_int, idx_path)
                    return eval_info_for(fx, gpath, is_int, eval_cache, idx_path)
                end,
                grad_toggle_kf = function(gpath, cur_v)
                    toggle_kf_authoritative(gpath, cur_v)
                end,
                grad_open_driver = function(gpath, lbl, mn, mx, def, anchor, unit)
                    open_prop_driver(gpath, lbl, mn, mx, def, anchor, unit)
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
                if UI.button("fgbg_" .. tostring(fx.id) .. "_" .. idx, UI.truncate(UI.fonts.xs, pr.label, math.max(20, pw - 6)), px, cy, pw, 22, { font = UI.fonts.xs, align = "center" }) then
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
            local adv_n = count_dither_advanced(algo_info, consumer, dc.dither)
            local bw = math.floor((w - 6) * 0.44)
            local adv_w = w - bw - 6
            local adv_lbl = (w < 190 or adv_w < 110) and ("Adv (+" .. tostring(adv_n) .. ")") or ("Advanced (+" .. tostring(adv_n) .. ")")
            if UI.button(adv_key .. "_bas", "Basic", x, cy, bw, 22, { active = not show_adv, ghost = show_adv, font = UI.fonts.xs, align = "center" }) then
                SchemaInsp.state.advanced_by_key[adv_key] = false
                show_adv = false
            end
            if UI.button(adv_key .. "_adv", adv_lbl, x + bw + 6, cy, adv_w, 22, { active = show_adv, ghost = not show_adv, font = UI.fonts.xs, align = "center" }) then
                SchemaInsp.state.advanced_by_key[adv_key] = true
                show_adv = true
            end
            cy = cy + 28
            if show_adv then
                local ny, d_ch = draw_dither_advanced(fx, dc, algo_info, consumer, x, cy, w, anim_slider)
                cy = ny
                if d_ch then dirty_fx = true end
            end
        end
    elseif fx.kind == "AdvancedGlitch" then
        local ny, g_ch = GlitchInspector.draw(fx, fx_ctx, x, cy, w, state, dispatch, anim_slider, open_prop_driver)
        cy = ny
        if g_ch then dirty_fx = true end
    end

    -- Authoritative Schema-Driven Parameters for ALL Effects (reuses `lib/inspector.lua` — Basic|Advanced, show_when, ◇, f & live eval!)
    if sc and sc.params and #sc.params > 0 and not is_spectral_dither and fx.kind ~= "AdvancedGlitch" then
        local schema_path = function(pid)
            if fx.kind == "Dither" and (pid == "spread_mul" or pid == "bias_add") then
                return "dither." .. pid
            end
            return pid
        end
        local p_ch, p_h = SchemaInsp.draw_layer_params(fx, sc, x, cy, w, {
            algo_info = dither_algo_info,
            authoritative_kf = true,
            eval_param = function(layer, pid, def)
                local _, _, ch = kf_state_for(fx, schema_path(pid), cur_f, eval_cache, pid)
                if ch and ch.keys and #ch.keys > 0 then
                    local _, ev_num = eval_info_for(fx, schema_path(pid), false, eval_cache, pid)
                    if type(ev_num) == "number" then return ev_num end
                end
                local base_v = (layer.params and layer.params[pid])
                if base_v == nil then base_v = def end
                return base_v
            end,
            eval_info = function(_, pid, _, is_int)
                return eval_info_for(fx, schema_path(pid), is_int, eval_cache, pid)
            end,
            kf_state = function(_, pid)
                local st_kf = kf_state_for(fx, schema_path(pid), cur_f, eval_cache, pid)
                return st_kf
            end,
            drv_state = function(_, pid)
                local _, has_d = kf_state_for(fx, schema_path(pid), cur_f, eval_cache, pid)
                return has_d and "active" or "none"
            end,
            toggle_kf = function(_, pid, cur_v)
                toggle_kf_authoritative(schema_path(pid), cur_v)
            end,
            open_driver = function(_, pid, lbl, mn, mx, def, anchor, unit)
                open_prop_driver(schema_path(pid), lbl, mn, mx, def, anchor, unit)
            end,
            on_param_edit = function(layer, pid, nv)
                local _, _, ch = kf_state_for(fx, schema_path(pid), cur_f, eval_cache, pid)
                if ch and ch.keys and #ch.keys > 0 then
                    set_kf_authoritative(schema_path(pid), nv)
                    return true
                end
                layer.params[pid] = nv
                return false
            end,
        })
        if p_ch then dirty_fx = true end
        cy = cy + p_h
    end

    -- Explicit non-destructive Legacy GlitchSlice -> AdvancedGlitch upgrade banner (`GLT-062`)
    if fx.kind == "GlitchSlice" then
        UI.dotted_hline(x, cy + 2, w)
        cy = cy + 8
        local up_msg = "Legacy Glitch Slice stays intact unless upgraded. Convert in-place to modular Advanced Glitch (26 modules, events, macros)."
        love.graphics.setFont(UI.fonts.xs)
        local _, up_lines = UI.fonts.xs:getWrap(up_msg, math.max(40, w - 12))
        local bh = #up_lines * (UI.fonts.xs:getHeight() + 2) + 38
        UI.set_color(UI.theme.accent_bg)
        love.graphics.rectangle("fill", x, cy, w, bh)
        UI.solid_rect_outline(x, cy, w, bh, UI.theme.accent or UI.theme.border_solid)
        UI.set_color(UI.theme.text)
        love.graphics.printf(up_msg, x + 6, cy + 6, math.max(40, w - 12), "left")
        if UI.button("fx_upg_gl_" .. tostring(fx.id), "Upgrade to Advanced Glitch", x + 6, cy + bh - 28, w - 12, 22, {
            primary = true, font = UI.fonts.xs, align = "center",
            tooltip = "Convert this legacy GlitchSlice into AdvancedGlitch preserving exact settings & keyframes (GLT-062)",
        }) then
            dispatch("fx.upgrade_glitch_slice", {
                comp_id = comp_id,
                clip_id = clip_id,
                scope = owner_scope,
                owner_id = owner_id,
                effect_id = fx.id,
            })
        end
        cy = cy + bh + 6
    end

    -- Contextual Interactive Multi-Stop Gradient Editor ONLY if schema declares `supports_gradient` (NEVER shown on FilmGrain!)
    if sc and sc.supports_gradient and fx.kind ~= "Dither" then
        UI.dotted_hline(x, cy + 2, w)
        cy = cy + 8
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        local g_hdr = (fx.kind == "SpectralPhosphor")
            and "EMISSION GRADIENT (Continuous Phosphor)"
            or "EMISSION GRADIENT (Continuous Color Map)"
        love.graphics.print(UI.truncate(UI.fonts.xs, g_hdr, w), x, cy)
        cy = cy + 16
        local new_stops, g_ch, g_h = SchemaInsp.draw_gradient_editor("fx_grad_" .. tostring(fx.id), fx.gradient, x, cy, w, nil, {
            title = "emission gradient (" .. tostring(#(fx.gradient or {})) .. " stops)",
            gradient_prefix = "gradient",
            authoritative_kf = true,
            kf_state = function(gpath, idx_path)
                local st_kf = kf_state_for(fx, gpath, cur_f, eval_cache, idx_path)
                return st_kf
            end,
            drv_state = function(gpath, idx_path)
                local _, has_d = kf_state_for(fx, gpath, cur_f, eval_cache, idx_path)
                return has_d and "active" or "none"
            end,
            eval_info = function(gpath, _, is_int, idx_path)
                return eval_info_for(fx, gpath, is_int, eval_cache, idx_path)
            end,
            toggle_kf = function(gpath, cur_v)
                toggle_kf_authoritative(gpath, cur_v)
            end,
            open_driver = function(gpath, lbl, mn, mx, def, anchor, unit)
                open_prop_driver(gpath, lbl, mn, mx, def, anchor, unit)
            end,
        })
        if g_ch then
            fx.gradient = new_stops
            dirty_fx = true
        end
        cy = cy + g_h
    end

    -- Contextual Custom DSP Authoring Editors (`IMP-019` / `A39` / `A40`: CustomKernel CSV, MathExpression formula, TransferFunction curve)
    if fx.kind == "CustomKernel" or fx.kind == "MathExpression" or fx.kind == "TransferFunction" then
        fx.string_params = fx.string_params or {}
        local edit_key, edit_lbl, placeholder
        if fx.kind == "CustomKernel" and (fx.string_params.preset == "custom" or fx.string_params.preset == "custom_csv") then
            edit_key, edit_lbl, placeholder = "kernel_csv", "CUSTOM KERNEL CSV (3x3 / 5x5)", "0,-1,0,-1,5,-1,0,-1,0"
        elseif fx.kind == "MathExpression" and (fx.string_params.preset == "custom") then
            edit_key, edit_lbl, placeholder = "formula", "CUSTOM MATH EXPRESSION (u,v,l,m,p1..p3)", "0.5 + 0.5 * sin(tau * (u * p1 + l * p3))"
        elseif fx.kind == "TransferFunction" and (fx.string_params.mode == "custom_curve") then
            edit_key, edit_lbl, placeholder = "curve_points", "CUSTOM CURVE POINTS (CSV or x:y)", "0.0,0.15,0.85,1.0"
        end
        if edit_key then
            UI.dotted_hline(x, cy + 2, w)
            cy = cy + 8
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, edit_lbl, w), x, cy)
            cy = cy + 16
            local cur_str = tostring(fx.string_params[edit_key] or "")
            Inspector._active_str_edit = { fx = fx, key = edit_key }
            UI.text_box("fx_str_edit", cur_str, placeholder, x, cy, w, 24, {
                font = UI.fonts.xs,
                on_change = function(nv)
                    fx.string_params[edit_key] = nv
                    dirty_fx = true
                end,
            })
            cy = cy + 28
        end
    end

    -- Spatial Field Routing (SYN-003 / IMP-018 / A30 / A31): bind any layer/generator/self field to supported effect parameters
    local FIELD_TARGETS_BY_KIND = {
        Dither = {
            { value = "spread", label = "Dither Spread" },
            { value = "threshold_bias", label = "Threshold Bias" },
        },
        SignalOscillator = {
            { value = "phase_turns", label = "Phase Offset (turns)" },
            { value = "mod_depth", label = "Mod Depth" },
            { value = "guide", label = "Modulator Guide" },
        },
        Wavefolder = {
            { value = "gain", label = "Fold Drive / Gain" },
            { value = "bias", label = "Symmetry Bias" },
        },
        SignalColorEncoder = {
            { value = "hue_offset", label = "Hue / Ramp Shift" },
            { value = "luma_gain", label = "Luma Gain" },
        },
        SignalMixer = {
            { value = "input_b", label = "Secondary Input B" },
        },
        Bloom = {
            { value = "intensity", label = "Bloom Intensity" },
        },
        AnalogFilter = {
            { value = "ringing", label = "Edge Ringing" },
        },
        AnalogCircuitBend = {
            { value = "rail_burn", label = "Rail Burn" },
            { value = "sync_jitter", label = "H-Sync Tear" },
        },
        GeometricWarp = {
            { value = "disp_x", label = "Displace X" },
            { value = "disp_y", label = "Displace Y" },
        },
        TimeDisplacement = {
            { value = "time_map", label = "Spatial Time Map" },
        },
        BitPlaneProcessor = {
            { value = "source_b", label = "Cross-Source Bits B" },
        },
        MathExpression = {
            { value = "guide", label = "Formula Guide (m)" },
        },
        SignalCompare = {
            { value = "source_b", label = "Compare Source B" },
        },
        SpatialSwitch = {
            { value = "selector", label = "Spatial Selector Field" },
            { value = "source_b", label = "Switch Slot B" },
        },
        AdvancedGlitch = {
            { value = "mask", label = "Group Damage Mask" },
            { value = "coverage", label = "Corruption Coverage" },
            { value = "displacement_x", label = "Displacement X" },
            { value = "displacement_y", label = "Displacement Y" },
            { value = "temporal_delay", label = "Temporal Delay" },
            { value = "emission_mask", label = "Emission Mask" },
        },
    }
    local ftargets = FIELD_TARGETS_BY_KIND[fx.kind]
    if ftargets then
        UI.dotted_hline(x, cy + 2, w)
        cy = cy + 8
        fx.field_bindings = fx.field_bindings or {}
        local fb_count = #fx.field_bindings
        love.graphics.setFont(UI.fonts.xs)
        local bind_lbl = (w < 220) and "+ Bind" or "+ Bind Field"
        local bind_w = UI.fonts.xs:getWidth(bind_lbl) + 14
        UI.set_color(fb_count > 0 and (UI.theme.accent or UI.theme.text) or UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, "SPATIAL FIELD MAP (" .. tostring(fb_count) .. ")", math.max(0, w - bind_w - 6)), x, cy + 3)
        if UI.button("fb_add_" .. tostring(fx.id), bind_lbl, x + w - bind_w, cy, bind_w, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Route a layer or procedural generator field to modulate a parameter spatially" }) then
            local def_p = ftargets[1].value
            local is_mask_p = (def_p == "mask" or def_p == "coverage" or def_p == "emission_mask")
            local def_out_min = is_mask_p and 0.0 or ((def_p == "input_b" or def_p == "guide") and -1.0 or -0.5)
            local def_out_max = is_mask_p and 1.0 or ((def_p == "input_b" or def_p == "guide") and 1.0 or 0.5)
            local def_ch = (def_p == "input_b" or def_p == "guide") and "signed_luma" or "luma"
            fx.field_bindings[#fx.field_bindings + 1] = {
                param_id = def_p,
                source_layer_id = 0,
                channel = def_ch,
                in_min = 0.0,
                in_max = 1.0,
                out_min = def_out_min,
                out_max = def_out_max,
                invert = false,
                strength = is_mask_p and 1.0 or 0.5,
                combine = (is_mask_p or def_p == "input_b" or def_p == "guide") and "replace" or "add",
                address = "clamp",
                enabled = true,
            }
            dirty_fx = true
        end
        cy = cy + 25

        if fb_count > 0 then
            local src_opts = { { value = 0, label = "Self Input (Current Buffer)" } }
            -- IMP-018 / A31: Resolve field source layers from the ACTUAL owner composition (`comp_id`) first!
            local owner_doc = nil
            if comp_id and comp_id ~= "" and state.nle and type(state.nle.compositions) == "table" then
                for _, c in ipairs(state.nle.compositions) do
                    if c.comp_id == comp_id then owner_doc = c; break end
                end
            end
            owner_doc = owner_doc or (state.nle and state.nle.image_doc)
            local doc_l = (owner_doc and owner_doc.layers) or {}
            local function collect_field_layers(list)
                for _, ly in ipairs(list or {}) do
                    if ly.id and ly.id ~= owner_id then
                        local tag = ly.field_only and "[FLD] " or ""
                        src_opts[#src_opts + 1] = { value = ly.id, label = tag .. tostring(ly.name or ("Layer " .. tostring(ly.id))) .. " (#" .. tostring(ly.id) .. ")" }
                    end
                    if ly.content and ly.content.type == "group" and type(ly.content.children) == "table" then
                        collect_field_layers(ly.content.children)
                    end
                end
            end
            collect_field_layers(doc_l)

            local chan_opts = {
                { value = "luma", label = "Luma [0..1]" },
                { value = "signed_luma", label = "Signed Luma [-1..1]" },
                { value = "red", label = "Red" },
                { value = "green", label = "Green" },
                { value = "blue", label = "Blue" },
                { value = "alpha", label = "Alpha" },
            }
            local comb_opts = {
                { value = "add", label = "Add" },
                { value = "multiply", label = "Multiply" },
                { value = "replace", label = "Replace" },
                { value = "min", label = "Min" },
                { value = "max", label = "Max" },
            }
            local addr_opts = {
                { value = "clamp", label = "Clamp Edge" },
                { value = "repeat", label = "Tile / Repeat" },
                { value = "mirror", label = "Mirror" },
                { value = "zero", label = "Zero Outside" },
            }

            for bi, fb in ipairs(fx.field_bindings) do
                local bid = "fb_" .. tostring(fx.id) .. "_" .. tostring(bi)
                local en_lbl = (fb.enabled ~= false) and "ON" or "OFF"
                if UI.button(bid .. "_en", en_lbl, x, cy, 34, 18, { active = fb.enabled ~= false, ghost = fb.enabled == false, font = UI.fonts.xs, align = "center" }) then
                    fb.enabled = not (fb.enabled ~= false)
                    dirty_fx = true
                end
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print(UI.truncate(UI.fonts.xs, "Map #" .. tostring(bi) .. " -> " .. tostring(fb.param_id or "spread"), math.max(30, w - 66)), x + 40, cy + 3)
                if UI.button(bid .. "_rm", "×", x + w - 22, cy, 22, 18, { danger = true, font = UI.fonts.xs, align = "center", tooltip = "Remove spatial field binding" }) then
                    table.remove(fx.field_bindings, bi)
                    dirty_fx = true
                    break
                end
                cy = cy + 22

                local np, npch, nph = UI.select_list(bid .. "_p", "Target Param", ftargets, fb.param_id or ftargets[1].value, x, cy, w)
                if npch then fb.param_id = np; dirty_fx = true end
                cy = cy + nph

                local ns, nsch, nsh = UI.select_list(bid .. "_s", "Field Source", src_opts, fb.source_layer_id or 0, x, cy, w)
                if nsch then fb.source_layer_id = ns; dirty_fx = true end
                cy = cy + nsh
                local src_id = tonumber(fb.source_layer_id) or 0
                if src_id > 0 then
                    local src_found = false
                    for _, opt in ipairs(src_opts) do
                        if opt.value == src_id then src_found = true; break end
                    end
                    if not src_found then
                        love.graphics.setFont(UI.fonts.xs)
                        UI.set_color(UI.theme.danger or UI.theme.warn)
                        love.graphics.print(UI.truncate(UI.fonts.xs, "Missing source layer #" .. tostring(src_id), math.max(30, w - 70)), x, cy + 3)
                        if UI.button(bid .. "_fix", "Use Self", x + w - 66, cy, 66, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                            fb.source_layer_id = 0
                            dirty_fx = true
                        end
                        cy = cy + 22
                    end
                end

                local nc, ncch, nch = UI.select_list(bid .. "_c", "Channel", chan_opts, fb.channel or "luma", x, cy, w)
                if ncch then fb.channel = nc; dirty_fx = true end
                cy = cy + nch

                local ncm, ncmch, ncmh = UI.select_list(bid .. "_m", "Combine", comb_opts, fb.combine or "add", x, cy, w)
                if ncmch then fb.combine = ncm; dirty_fx = true end
                cy = cy + ncmh

                local stv, stch, sth = UI.slider(bid .. "_st", "Field Strength (0 = Off)", fb.strength ~= nil and fb.strength or 0.5, 0.0, 2.0, x, cy, w, { default = 0.5 })
                if stch then fb.strength = stv; dirty_fx = true end
                cy = cy + sth

                local nad, nadch, nadh = UI.select_list(bid .. "_ad", "Address Mode", addr_opts, fb.address or "clamp", x, cy, w)
                if nadch then fb.address = nad; dirty_fx = true end
                cy = cy + nadh

                local imn, imnch, imnh = UI.slider(bid .. "_in0", "Input Range Min", fb.in_min ~= nil and fb.in_min or 0.0, -1.0, 1.0, x, cy, w, { default = 0.0 })
                if imnch then fb.in_min = imn; dirty_fx = true end
                cy = cy + imnh
                local imx, imxch, imxh = UI.slider(bid .. "_in1", "Input Range Max", fb.in_max ~= nil and fb.in_max or 1.0, -1.0, 2.0, x, cy, w, { default = 1.0 })
                if imxch then fb.in_max = imx; dirty_fx = true end
                cy = cy + imxh
                local omn, omnch, omnh = UI.slider(bid .. "_out0", "Output Range Min", fb.out_min ~= nil and fb.out_min or -0.5, -4.0, 4.0, x, cy, w, { default = -0.5 })
                if omnch then fb.out_min = omn; dirty_fx = true end
                cy = cy + omnh
                local omx, omxch, omxh = UI.slider(bid .. "_out1", "Output Range Max", fb.out_max ~= nil and fb.out_max or 0.5, -4.0, 4.0, x, cy, w, { default = 0.5 })
                if omxch then fb.out_max = omx; dirty_fx = true end
                cy = cy + omxh

                local inv, invch, invh = UI.toggle(bid .. "_inv", "Invert Field", fb.invert == true, x, cy, w)
                if invch then fb.invert = inv; dirty_fx = true end
                cy = cy + invh + 4
            end
        end
    end

    -- Show active animation channels on this effect
    if fx.animated_channels and #fx.animated_channels > 0 then
        UI.dotted_hline(x, cy + 2, w)
        cy = cy + 8
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.kf_active)
        love.graphics.print(UI.truncate(UI.fonts.xs, "ACTIVE MOTION CHANNELS (" .. tostring(#fx.animated_channels) .. ")", w), x, cy)
        cy = cy + 18
        for idx, ch in ipairs(fx.animated_channels) do
            local mod_cnt = (ch.modifiers and #ch.modifiers or 0)
            local dkind = (ch.driver and ch.driver.kind)
                or (mod_cnt > 0 and (mod_cnt .. " mod") or ((ch.keys and #ch.keys > 0) and (#ch.keys .. " keys") or "manual"))
            local row_lbl = "f() " .. tostring(ch.path) .. " [" .. tostring(dkind) .. "]"
            if UI.button("ed_ch_" .. tostring(fx.id) .. "_" .. idx, UI.truncate(UI.fonts.xs, row_lbl, math.max(0, w - 42)), x, cy, w - 28, 20, { ghost = true, font = UI.fonts.xs }) then
                open_prop_driver(ch.path, ch.path, nil, nil, nil, { x = x, y = cy, w = w - 28, h = 20 }, "")
            end
            if UI.button("rm_ch_" .. tostring(fx.id) .. "_" .. idx, "×", x + w - 24, cy, 22, 20, { danger = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("anim.remove_channel", {
                    comp_id = comp_id,
                    clip_id = clip_id,
                    scope = owner_scope,
                    owner_id = owner_id,
                    effect_id = fx.id,
                    path = ch.path,
                })
                break
            end
            cy = cy + 23
        end
    end

    return cy, dirty_fx
end

local function resolve_clip_track_id(target, state, clip_id)
    if target and target.track_id and target.track_id > 0 then
        return target.track_id
    end
    local tracks = state and state.nle and state.nle.tracks
    if tracks then
        if target and target.track_idx ~= nil then
            local tr = tracks[target.track_idx + 1]
            if tr and tr.id then return tr.id end
        end
        for _, tr in ipairs(tracks) do
            for _, cl in ipairs(tr.clips or {}) do
                if cl.id == clip_id then return tr.id end
            end
        end
    end
    return 0
end

local function find_comp_by_id(state, comp_id)
    if not state or not state.nle or not comp_id or comp_id == "" then return nil end
    for _, c in ipairs(state.nle.compositions or {}) do
        if c.comp_id == comp_id then return c end
    end
    local d = state.nle.image_doc
    if d and (d.comp_id == comp_id or comp_id == "comp-main") then return d end
    return nil
end

local function count_linked_clips_for_comp(state, comp_id)
    if not state or not state.nle or not comp_id or comp_id == "" then return 0 end
    local n = 0
    for _, tr in ipairs(state.nle.tracks or {}) do
        for _, cl in ipairs(tr.clips or {}) do
            if cl.clip_kind == "composition" and cl.source_comp_id == comp_id then
                n = n + 1
            end
        end
    end
    return n
end

local function resolve_source_comp_info(target, state)
    if not target then return nil, 0, false end
    local comp = target.source_comp
    if not comp and target.clip and target.clip.clip_kind == "composition" and target.clip.source_comp_id then
        comp = find_comp_by_id(state, target.clip.source_comp_id)
    end
    if comp then
        local cnt = math.max(1, count_linked_clips_for_comp(state, comp.comp_id))
        return comp, cnt, false
    end
    if target.is_original_or_snapshot ~= nil then
        return nil, 0, target.is_original_or_snapshot == true
    end
    if target.clip ~= nil then
        return nil, 0, true
    end
    return nil, 0, false
end

-- Cycle-safe recursive layer walk including `Group` children (FU-01 / FU-03)
local function collect_comp_layers_flat(layers, depth, visited, out)
    depth = depth or 0
    visited = visited or {}
    out = out or {}
    if type(layers) ~= "table" or depth > 32 then return out end
    for _, l in ipairs(layers) do
        if type(l) == "table" and not visited[l] then
            local id_key = (l.id ~= nil) and ("id:" .. tostring(l.id)) or nil
            if not (id_key and visited[id_key]) then
                visited[l] = true
                if id_key then visited[id_key] = true end
                local is_group = (l.content and l.content.type == "group" and type(l.content.children) == "table")
                out[#out + 1] = { layer = l, depth = depth, is_group = is_group }
                if is_group then
                    collect_comp_layers_flat(l.content.children, depth + 1, visited, out)
                end
            end
        end
    end
    return out
end

-- Scan all effects across `state.nle` to allocate a strictly unique fresh effect ID for `Dup` (UX-08)
local function next_unique_fx_id(state)
    local nle = state and state.nle
    local max_id = (nle and tonumber(nle.next_id)) or 100
    local function scan_fx(list)
        for _, fx in ipairs(list or {}) do
            local fid = tonumber(fx and fx.id)
            if fid and fid > max_id then max_id = fid end
        end
    end
    local function scan_layers(layers, vis, depth)
        if type(layers) ~= "table" or (depth or 0) > 32 then return end
        vis = vis or {}
        for _, l in ipairs(layers) do
            if type(l) == "table" and not vis[l] then
                vis[l] = true
                scan_fx(l.effects)
                if l.content and l.content.type == "group" then
                    scan_layers(l.content.children, vis, (depth or 0) + 1)
                end
            end
        end
    end
    if nle then
        scan_fx(nle.effect_layers)
        scan_fx(nle.image_effect_layers)
        for _, tr in ipairs(nle.tracks or {}) do
            scan_fx(tr.effects)
            for _, cl in ipairs(tr.clips or {}) do
                scan_fx(cl.effects)
            end
        end
        if nle.image_doc then
            scan_layers(nle.image_doc.layers)
            scan_fx(nle.image_doc.master_fx)
        end
        for _, comp in ipairs(nle.compositions or {}) do
            scan_layers(comp.layers)
            scan_fx(comp.master_fx)
        end
        local new_id = math.floor(max_id) + 1
        nle.next_id = new_id + 1
        return new_id
    end
    return math.floor(max_id) + math.random(1, 999)
end

-- Reset effect parameters to schema/engine defaults while preserving algorithm & effect ID (UX-08)
local function reset_effect_to_defaults(fx, catalog)
    if not fx then return end
    fx.opacity = 1.0
    fx.blend_mode = "Normal"
    fx.params = json.object({})
    fx.string_params = json.object({})
    local sc = find_schema(catalog, fx.kind)
    if sc and sc.params then
        for _, p in ipairs(sc.params) do
            if p.default_num ~= nil then fx.params[p.id] = p.default_num end
            if p.default_str ~= nil then fx.string_params[p.id] = p.default_str end
        end
    end
    if fx.kind == "Dither" then
        local algo = (fx.dither_config and fx.dither_config.dither and fx.dither_config.dither.algorithm) or "Bayer4"
        fx.dither_config = {
            dither = {
                algorithm = algo,
                spread = 1.0,
                threshold_bias = 0.0,
                phase_turns = 0.0,
                phase_override = false,
                error_strength = 1.0,
                error_limit = 1.5,
                serpentine = true,
                scan_order = "Serpentine",
                border_policy = "Discard",
                color_space = "OkLab",
                halftone_cell = 6.0,
                halftone_angle = 45.0,
                halftone_shape = "Circle",
                halftone_softness = 0.0,
                halftone_dot_gain = 0.0,
                halftone_aspect = 1.0,
                cmyk_plate_preview = "Composite",
                cmyk_gcr = 0.75,
                cmyk_ink_limit = 3.0,
                ascii_charset = "Classic10",
                ascii_cell_size = 8,
                ascii_color_mode = "Palette",
                pattern_scale = 1,
                pattern_offset_x = 0,
                pattern_offset_y = 0,
                pattern_invert = false,
                channel_decorrelate = false,
                riemersma_queue = 16,
                riemersma_ratio = 0.125,
                noise_jitter = 0.0,
                temporal_mode = "Locked",
                temporal_stability = 0.0,
                alpha_mode = "Preserve",
                alpha_clip = 0.5,
            },
            palette = (fx.dither_config and fx.dither_config.palette) or { source = "Preset", preset_id = "pico8", custom_colors = {} },
            adjust = {
                pixel_scale = 1, exposure = 0.0, contrast = 0.0, brightness = 0.0,
                gamma = 1.0, highlights = 0.0, shadows = 0.0, saturation = 0.0,
                hue_shift = 0.0, temperature = 0.0, tint = 0.0, grayscale = "None",
                invert = false, sharpen = 0.0, blur = 0.0, sobel_edge_mix = 0.0,
            },
        }
        if algo == "SpectralPhosphor" then
            fx.dither_config.dither.spectral = SchemaInsp.default_spectral_settings()
        end
    elseif fx.kind == "AdvancedGlitch" then
        fx.glitch_group = GlitchInspector.make_default_group()
        fx.params.master_mix = fx.glitch_group.master_mix
        fx.params.seed = fx.glitch_group.seed
    end
end

local function make_fx_ref(fx, fx_ctx)
    return {
        comp_id = fx_ctx.comp_id,
        clip_id = fx_ctx.clip_id,
        scope = fx_ctx.scope,
        owner_id = fx_ctx.owner_id or 0,
        effect_id = fx.id,
        owner_label = fx_ctx.owner_label or fx_ctx.breadcrumb or "",
        effect_name = fx.name or fx.kind,
        is_source = fx_ctx.is_source == true,
    }
end

local function fx_matches_ref(fx, fx_ctx, ref)
    if not fx or not ref or ref.effect_id ~= fx.id then return false end
    if ref.scope and fx_ctx.scope and ref.scope ~= fx_ctx.scope then return false end
    if (ref.owner_id or 0) ~= (fx_ctx.owner_id or 0) then return false end
    if (ref.comp_id or "") ~= (fx_ctx.comp_id or "") then return false end
    return true
end

local function split_breadcrumb(bc)
    local raw = tostring(bc or "No Selection")
    local parts = {}
    for seg in raw:gmatch("[^>]+") do
        local trimmed = seg:match("^%s*(.-)%s*$")
        if trimmed and trimmed ~= "" then
            parts[#parts + 1] = trimmed
        end
    end
    if #parts <= 1 then
        return nil, raw
    end
    local last = parts[#parts]
    table.remove(parts)
    return table.concat(parts, " > "), last
end

-- Check track lock and linked audio sync status for Clip Speed & Reverse consequence note (UX-23)
local function check_clip_speed_status(target, state)
    local out = { locked = false, lock_reason = nil, has_linked_audio = false }
    local nle = state and state.nle
    local c = target and target.clip
    if not nle or not c then return out end
    for _, tr in ipairs(nle.tracks or {}) do
        for _, cl in ipairs(tr.clips or {}) do
            if cl.id == c.id then
                if tr.locked then
                    out.locked = true
                    out.lock_reason = "Track " .. tostring(tr.name or "V1") .. " is locked; unlock before changing speed or reverse."
                end
                break
            end
        end
    end
    if c.sync_group ~= nil then
        for _, atr in ipairs(nle.audio_tracks or {}) do
            for _, acl in ipairs(atr.clips or {}) do
                if acl.sync_group == c.sync_group then
                    out.has_linked_audio = true
                    if atr.locked and not out.locked then
                        out.locked = true
                        out.lock_reason = "Linked audio track " .. tostring(atr.name or "A1") .. " is locked; unlock before changing speed or reverse."
                    end
                end
            end
        end
    end
    return out
end

local function layer_kind_tag(layer)
    local ct = layer and layer.content and layer.content.type
    if ct == "group" then return "GRP"
    elseif ct == "text" then return "TXT"
    elseif ct == "shape" then return "SHP"
    elseif ct == "solid" then return "SOL"
    elseif ct == "gradient" then return "GRD"
    elseif ct == "generator" then return "GEN"
    elseif ct == "adjustment" then return "ADJ"
    elseif ct == "null" then return "NUL"
    elseif ct == "composition" then return "CMP"
    else return "IMG" end
end

-- Per-effect compact 2-line card row with ON/OFF, L (Lock), Dup, Rst, ↑, ↓, × (UX-08) — full card clickable!
-- Returns: row_advance_h, selected_now, mutated_nle, removed_from_list
local function draw_fx_row(fx, idx, list, fx_ctx, rx, ry, rw, is_sel, uid_prefix, state, dispatch)
    local row_h = 44
    local uid = uid_prefix .. "_" .. tostring(fx.id) .. "_" .. tostring(idx)
    local card_hov = UI.in_rect(rx, ry, rw, row_h) and UI.active_id == nil
    local enabled = (fx.enabled ~= false)
    local locked = (fx.locked == true)

    if card_hov then
        UI.set_cursor("hand", 1)
    end

    UI.set_color(is_sel and UI.theme.surface_active or (card_hov and UI.theme.surface_hi or UI.theme.bg))
    love.graphics.rectangle("fill", rx, ry, rw, row_h)
    if is_sel then
        UI.solid_rect_outline(rx, ry, rw, row_h, locked and UI.theme.warn or (UI.theme.accent or UI.theme.border_solid))
    else
        UI.dotted_rect(rx, ry, rw, row_h)
    end

    -- Line 1: Effect Title + Algorithm + optional animation badge
    love.graphics.setFont(UI.fonts.xs)
    local right_x = rx + rw - 6
    local ch_count = (fx.animated_channels and #fx.animated_channels) or 0
    if ch_count > 0 then
        local badge = "f·" .. tostring(ch_count)
        local bw = UI.fonts.xs:getWidth(badge) + 8
        local bx = right_x - bw
        UI.set_color(UI.theme.accent_bg)
        love.graphics.rectangle("fill", bx, ry + 3, bw, 15)
        UI.solid_rect_outline(bx, ry + 3, bw, 15, UI.theme.kf_active)
        UI.set_color(UI.theme.kf_active)
        love.graphics.print(badge, bx + 4, ry + 3)
        right_x = bx - 4
    end

    local lbl = (locked and "[L] " or (enabled and "[*] " or "[ ] ")) .. tostring(fx.name or fx.kind)
    if fx.kind == "Dither" and fx.dither_config and fx.dither_config.dither then
        local al_id = tostring(fx.dither_config.dither.algorithm or "Bayer4")
        local al_info = find_algo_info(state.catalog, al_id)
        local al_name = (al_info and al_info.name) or al_id
        if not lbl:lower():find(al_name:lower(), 1, true) and not lbl:lower():find(al_id:lower(), 1, true) then
            lbl = lbl .. " · " .. al_name
        end
    end
    UI.set_color(locked and UI.theme.warn or (enabled and UI.theme.text or UI.theme.text_muted))
    love.graphics.print(UI.truncate(UI.fonts.xs, lbl, math.max(24, right_x - (rx + 6))), rx + 6, ry + 4)

    -- Line 2: Row actions [ON/OFF] [L] [Dup] [Rst]  [↑] [↓] [×]
    local ay = ry + 22
    local ah = 18
    local ultra_compact = (rw < 185)
    local compact_row = (rw < 218)
    local gap = ultra_compact and 2 or 3
    local w_on  = ultra_compact and 18 or (compact_row and 24 or 28)
    local w_lk  = 18
    local w_dup = ultra_compact and 18 or (compact_row and 24 or 28)
    local w_rst = ultra_compact and 18 or (compact_row and 24 or 28)
    local w_mv  = 18
    local w_rm  = 18
    local bx = rx + 6

    local selected_now = false
    local mutated = false
    local removed = false

    local en_lbl = ultra_compact and (enabled and "*" or "-") or (enabled and "ON" or "OFF")
    if UI.button(uid .. "_en", en_lbl, bx, ay, w_on, ah, {
        ghost = not enabled, active = enabled, disabled = locked, font = UI.fonts.xs, align = "center", tooltip = locked and "Locked (unlock to toggle)" or "Toggle Effect On/Off",
    }) then
        fx.enabled = not enabled
        mutated = true
    end
    bx = bx + w_on + gap

    if UI.button(uid .. "_lk", "L", bx, ay, w_lk, ah, {
        active = locked, danger = locked, ghost = not locked, font = UI.fonts.xs, align = "center", tooltip = locked and "Unlock Effect Layer" or "Lock Effect Layer (prevent edits)",
    }) then
        fx.locked = not locked
        mutated = true
    end
    bx = bx + w_lk + gap

    if UI.button(uid .. "_dup", ultra_compact and "D" or "Dup", bx, ay, w_dup, ah, {
        ghost = true, disabled = locked, font = UI.fonts.xs, align = "center", tooltip = "Duplicate Effect (fresh unique ID)",
    }) then
        local copy = json.deep_copy(fx)
        copy.id = next_unique_fx_id(state)
        copy.name = tostring(fx.name or fx.kind) .. " Copy"
        copy.locked = false
        table.insert(list, idx + 1, copy)
        state.selected_fx_id = copy.id
        state.selected_fx_ref = make_fx_ref(copy, fx_ctx)
        selected_now = true
        mutated = true
    end
    bx = bx + w_dup + gap

    if UI.button(uid .. "_rst", ultra_compact and "R" or "Rst", bx, ay, w_rst, ah, {
        ghost = true, disabled = locked, font = UI.fonts.xs, align = "center", tooltip = "Reset Effect Parameters to Defaults",
    }) then
        reset_effect_to_defaults(fx, state.catalog)
        mutated = true
    end

    -- Right-aligned reorder & delete controls: [↑] [↓] [×]
    local rm_x = rx + rw - w_rm - 5
    local dn_x = rm_x - w_mv - gap
    local up_x = dn_x - w_mv - gap

    if UI.button(uid .. "_up", "↑", up_x, ay, w_mv, ah, {
        ghost = true, disabled = locked or (idx <= 1), font = UI.fonts.xs, align = "center", tooltip = "Move Effect Up",
    }) and not locked and idx > 1 then
        list[idx], list[idx - 1] = list[idx - 1], list[idx]
        mutated = true
    end
    if UI.button(uid .. "_dn", "↓", dn_x, ay, w_mv, ah, {
        ghost = true, disabled = locked or (idx >= #list), font = UI.fonts.xs, align = "center", tooltip = "Move Effect Down",
    }) and not locked and idx < #list then
        list[idx], list[idx + 1] = list[idx + 1], list[idx]
        mutated = true
    end
    if UI.button(uid .. "_rm", "×", rm_x, ay, w_rm, ah, {
        danger = true, disabled = locked, font = UI.fonts.xs, align = "center", tooltip = "Remove Effect",
    }) then
        if fx_ctx.scope == "comp_layer" or fx_ctx.scope == "comp_master" then
            table.remove(list, idx)
            if state.selected_fx_id == fx.id then state.selected_fx_id = nil end
            if state.selected_fx_ref and state.selected_fx_ref.effect_id == fx.id then state.selected_fx_ref = nil end
            mutated = true
            removed = true
        else
            dispatch("fx.remove", {
                comp_id = fx_ctx.comp_id,
                clip_id = fx_ctx.clip_id,
                scope = fx_ctx.scope,
                owner_id = fx_ctx.owner_id or 0,
                effect_id = fx.id,
            })
            removed = true
        end
    end

    -- Entire card rectangle (excluding Line 2 action buttons) selects this effect cleanly!
    local over_action_btn = (UI.press_id ~= nil) or (UI.hot_id ~= nil and tostring(UI.hot_id):sub(1, #uid) == uid)
    if card_hov and not over_action_btn and UI.pressed and not removed then
        state.selected_fx_id = fx.id
        state.selected_fx_ref = make_fx_ref(fx, fx_ctx)
        selected_now = true
    end

    return row_h + 3, selected_now, mutated, removed
end

local TRANSITION_IN_OPTS = {
    { value = "none",                    label = "None (Hard Cut)" },
    { value = "cross_dissolve",          label = "Cross Dissolve",              sub = "Built-In" },
    { value = "dip_to_color",            label = "Dip to Color",                sub = "Built-In" },
    { value = "wipe",                    label = "Directional Wipe",            sub = "Built-In" },
    { value = "ordered_dissolve",        label = "Ordered Bayer Dissolve",      sub = "Built-In" },
    { value = "palette_morph",           label = "Palette Morph",               sub = "Built-In" },
    { value = "pixel_dissolve",          label = "Pixel Dissolve",              sub = "Built-In" },
    { value = "signal_tear",             label = "Signal Tear",                 sub = "Built-In" },
    { value = "datamosh_bridge",         label = "Datamosh Bridge",             sub = "Built-In" },
    { value = "halftone_wipe",           label = "Halftone Wipe",               sub = "Built-In" },
    { value = "crt_power_cycle",         label = "CRT Power Cycle",             sub = "Built-In" },
    { value = "digital_breakdown",       label = "Digital Breakdown",           sub = "Glitch" },
    { value = "packet_loss",             label = "Packet Loss",                 sub = "Glitch" },
    { value = "channel_swap",            label = "Channel Swap",                sub = "Glitch" },
    { value = "datamosh_cut",            label = "Datamosh Cut",                sub = "Glitch" },
    { value = "signal_reboot",           label = "Signal Reboot",               sub = "Glitch" },
    { value = "raster_collapse",         label = "Raster Collapse",             sub = "Glitch" },
    { value = "pixel_streaming",         label = "Pixel Streaming",             sub = "Glitch" },
    { value = "frequency_dissolve",      label = "Frequency Dissolve",          sub = "Glitch" },
    { value = "bit_plane_transition",    label = "Bit-Plane Transition",        sub = "Glitch" },
    { value = "fragment_reconstruction", label = "Fragment Reconstruction",     sub = "Glitch" },
    { value = "interface_hack",          label = "Interface Hack",              sub = "Glitch" },
}

local HANDLE_POLICY_OPTS = {
    { value = "freeze",  label = "Freeze" },
    { value = "shorten", label = "Shorten" },
    { value = "fade",    label = "Fade" },
}

local CORRUPTION_BRUSH_MODES = {
    { value = "effect",    label = "Scalar Coverage" },
    { value = "direction", label = "Vector XY" },
    { value = "density",   label = "Temporal Delay" },
    { value = "erase",     label = "Erase" },
}

local function draw_clip_transition_section(c, clip_tid, locked, ix, dy, iw, dispatch)
    local tr = (type(c.transition_in) == "table") and c.transition_in or nil
    local hdr_lbl = tr and ("Transition In · " .. tostring(tr.kind or "cross_dissolve")) or "Transition In"
    local exp, hh = UI.group_header("cp_tr_in_hdr", hdr_lbl, Inspector.transition_expanded, ix, dy, iw)
    Inspector.transition_expanded = exp
    dy = dy + hh
    if not exp then return dy end

    local drag = Inspector._tr_drag
    if drag and drag.clip_id ~= c.id then
        Inspector._tr_drag = nil
        drag = nil
    end
    local cur = drag and drag.tr or tr

    local function clone_tr(src, kind_override)
        local k = kind_override or (src and src.kind) or "cross_dissolve"
        return {
            kind = k,
            duration_frames = math.max(1, math.min(120, math.floor((src and src.duration_frames) or 15))),
            alignment = (src and src.alignment) or "center",
            angle_deg = (src and (src.angle_deg or src.direction_deg)) or 0.0,
            direction_deg = (src and (src.direction_deg or src.angle_deg)) or 0.0,
            severity = (src and src.severity ~= nil) and src.severity or 0.65,
            cell_size = (src and src.cell_size) or 4.0,
            softness = (src and src.softness) or 0.04,
            seed = math.floor((src and src.seed) or 42),
            handle_policy = (src and src.handle_policy) or "freeze",
            color = (src and type(src.color) == "table") and { src.color[1] or 0, src.color[2] or 0, src.color[3] or 0 } or { 0, 0, 0 },
            audio_crossfade = (not src) or (src.audio_crossfade ~= false),
        }
    end

    local function commit_tr(t)
        Inspector._tr_drag = nil
        dispatch("nle.command", {
            op = "set_transition",
            track_id = clip_tid,
            clip_id = c.id,
            kind = t.kind,
            duration_frames = t.duration_frames,
            severity = t.severity,
            angle_deg = t.angle_deg,
            direction_deg = t.direction_deg,
            seed = t.seed,
            handle_policy = t.handle_policy,
            transition = t,
        })
    end

    local cur_kind = (cur and cur.kind) or "none"
    local nk, nkch, nkh = UI.select_list("cp_tr_kind", "Transition Type", TRANSITION_IN_OPTS, cur_kind, ix, dy, iw, { disabled = locked })
    if nkch then
        if nk == "none" then
            Inspector._tr_drag = nil
            dispatch("nle.command", { op = "remove_transition", track_id = clip_tid, clip_id = c.id })
        else
            commit_tr(clone_tr(cur, nk))
        end
    end
    dy = dy + nkh + 2

    if cur and cur.kind and cur.kind ~= "none" then
        local function slider_tr(sid, lbl, field, val, lo, hi, opts)
            local nv, ch, sh = UI.slider(sid, lbl, val, lo, hi, ix, dy, iw, opts)
            if ch then
                local nxt = clone_tr(cur)
                nxt[field] = opts.int and math.floor(nv + 0.5) or nv
                if field == "direction_deg" then nxt.angle_deg = nxt.direction_deg end
                if UI.active_id == sid and UI.down and not UI.released then
                    Inspector._tr_drag = { clip_id = c.id, track_id = clip_tid, sid = sid, tr = nxt }
                    cur = nxt
                else
                    commit_tr(nxt)
                end
            elseif Inspector._tr_drag and Inspector._tr_drag.sid == sid and (UI.released or (not UI.down and UI.active_id ~= sid)) then
                commit_tr(Inspector._tr_drag.tr)
            end
            dy = dy + sh
        end

        slider_tr("cp_tr_dur", "Duration", "duration_frames", cur.duration_frames or 15, 1, 120, { int = true, default = 15, suffix = " f", disabled = locked })
        slider_tr("cp_tr_sev", "Severity", "severity", cur.severity ~= nil and cur.severity or 0.65, 0.0, 1.0, { default = 0.65, disabled = locked })
        slider_tr("cp_tr_dir", "Direction", "direction_deg", cur.direction_deg or cur.angle_deg or 0.0, -180.0, 180.0, { default = 0.0, suffix = "°", disabled = locked })
        slider_tr("cp_tr_sd",  "Seed", "seed", cur.seed or 42, 0, 9999, { int = true, default = 42, disabled = locked })

        local hp, hpch, hph = UI.switcher("cp_tr_hp", "Handle Policy", HANDLE_POLICY_OPTS, cur.handle_policy or "freeze", ix, dy, iw)
        if hpch and not locked then
            local nxt = clone_tr(cur)
            nxt.handle_policy = hp
            commit_tr(nxt)
        end
        dy = dy + hph + 2

        if UI.button("cp_tr_rm", "Remove Transition", ix, dy, iw, 24, { danger = true, disabled = locked, font = UI.fonts.xs, align = "center" }) then
            Inspector._tr_drag = nil
            dispatch("nle.command", { op = "remove_transition", track_id = clip_tid, clip_id = c.id })
        end
        dy = dy + 30
    end
    return dy
end

local function draw_corruption_brush_section(ix, dy, iw, state, dispatch)
    UI.dotted_hline(ix, dy + 4, iw)
    dy = dy + 10
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, "CORRUPTION MAP BRUSH", iw), ix, dy)
    dy = dy + 17

    state.labs = state.labs or {}
    if type(state.labs.brush) ~= "table" then
        state.labs.brush = { enabled = false, mode = "effect", radius = 32, hardness = 0.65, opacity = 0.85 }
    end
    local b = state.labs.brush

    local function sync_brush(mode_changed)
        local cfg = {
            enabled = b.enabled == true,
            mode = b.mode or "effect",
            radius = b.radius or 32,
            hardness = b.hardness or 0.65,
            opacity = b.opacity or 0.85,
        }
        state.labs.brush = cfg
        dispatch("labs.brush_config", cfg)
        if mode_changed then
            dispatch("labs.brush_set_mode", {
                mode = cfg.mode,
                enabled = cfg.enabled,
                radius = cfg.radius,
                opacity = cfg.opacity,
            })
        end
    end

    local en, ech, eh = UI.toggle("mk_cb_en", "Paint Corruption Map on Viewport", b.enabled == true, ix, dy, iw, {
        tooltip = "Toggle viewport brush painting directly into the non-destructive corruption map",
    })
    if ech then
        b.enabled = en
        sync_brush(true)
    end
    dy = dy + eh + 2

    local bm, bmch, bmh = UI.switcher("mk_cb_mode", "Channel Mode", CORRUPTION_BRUSH_MODES, b.mode or "effect", ix, dy, iw)
    if bmch then
        b.mode = bm
        sync_brush(true)
    end
    dy = dy + bmh + 2

    local rv, rch, rh = UI.slider("mk_cb_rad", "Brush Radius", b.radius or 32, 2, 256, ix, dy, iw, { int = true, default = 32, suffix = " px" })
    if rch then b.radius = math.floor(rv + 0.5); sync_brush(false) end
    dy = dy + rh

    local ov, och, oh = UI.slider("mk_cb_op", "Brush Opacity", b.opacity ~= nil and b.opacity or 0.85, 0.0, 1.0, ix, dy, iw, { default = 0.85 })
    if och then b.opacity = ov; sync_brush(false) end
    dy = dy + oh + 4

    local half_w = math.floor((iw - 4) * 0.5)
    if UI.button("mk_cb_undo", "Undo Stroke", ix, dy, half_w, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("labs.brush_undo", {})
    end
    if UI.button("mk_cb_clr", "Clear Strokes", ix + half_w + 4, dy, iw - half_w - 4, 24, { danger = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("labs.brush_clear", { mode = b.mode or "effect" })
    end
    dy = dy + 28

    local cnt = (state.labs and state.labs.brush_strokes) or 0
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("Brush: %s · %d stroke(s)", b.enabled and "ACTIVE" or "OFF", cnt), iw), ix, dy)
    return dy + 18
end

-- Draw full contextual inspector inside `(x, y, w, h)`.
-- `target` = { scope, owner_id, breadcrumb, effects, layer, clip, audio_clip, source_comp, is_original_or_snapshot, valid, warning }
function Inspector.draw(x, y, w, h, target, state, dispatch)
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, h)
    UI.dotted_vline(x, y, h)

    local pad = 10
    local ix = x + pad
    local iw = math.max(60, w - pad * 2 - 6) -- leave 6px gutter for visible scrollbar
    local cy = y + 8

    -- Explicit Owner Breadcrumb: prominent last segment + full breadcrumb tooltip (QA-032 / UX-36!)
    local bc = (target and target.breadcrumb) or "No Selection"
    local parent_bc, last_bc = split_breadcrumb(bc)
    local bc_start_y = cy
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    if parent_bc then
        love.graphics.print(UI.truncate(UI.fonts.xs, "INSPECTING · " .. parent_bc .. " >", iw), ix, cy)
    else
        love.graphics.print("INSPECTING", ix, cy)
    end
    cy = cy + 14
    love.graphics.setFont(UI.fonts.sm)
    UI.set_color((target and target.valid) and (UI.theme.accent or UI.theme.text) or UI.theme.warn)
    love.graphics.print(UI.truncate(UI.fonts.sm, last_bc, iw), ix, cy)
    cy = cy + 19
    if UI.in_rect(ix, bc_start_y, iw, cy - bc_start_y) then
        UI.set_tooltip(bc)
    end
    UI.dotted_hline(x, cy, w)
    cy = cy + 6

    -- Tabs (UX-25: Image Inspector has Props | FX Stack | Mask ONLY — no duplicate Motion tab!)
    local narrow_insp = iw < 220
    local is_video_ws = (state.workspace_tab == "video")
    if is_video_ws and Inspector.tab == "mask" then
        Inspector.tab = "fx"
    elseif (not is_video_ws) and Inspector.tab == "motion" then
        Inspector.tab = "fx"
    end

    local tabs = is_video_ws
        and {
            { id = "props", label = "Clip" },
            { id = "fx", label = narrow_insp and "FX" or "FX Stack" },
            { id = "motion", label = narrow_insp and "Mot" or "Motion" },
        }
        or  {
            { id = "props", label = narrow_insp and "Prp" or "Props" },
            { id = "fx", label = narrow_insp and "FX" or "FX Stack" },
            { id = "mask", label = narrow_insp and "Msk" or "Mask" },
        }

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

    -- UX-45: Register visible scroll region for inspector body (z=10; popovers use z=200)
    UI.register_scroll_region("inspector_body", x, body_y, w, body_h, 10, function(wdy)
        Inspector.scroll = math.max(0, math.min(Inspector._max_scroll or 0, (Inspector.scroll or 0) - wdy * 36))
        return true
    end)

    UI.push_clip(x, body_y, w, body_h)
    local y0 = body_y - Inspector.scroll
    local dy = y0
    local changed = false

    -- Guard when target is invalid (e.g. Clip Scope with no clip selected -> dynamic wrapped amber banner!)
    if not target or not target.valid then
        local msg = (target and target.warning) or "Select a layer, clip, or Master FX to inspect its properties and effect stack."
        love.graphics.setFont(UI.fonts.xs)
        local _, wrapped = UI.fonts.xs:getWrap(msg, math.max(60, iw - 16))
        local bh = math.max(44, #wrapped * (UI.fonts.xs:getHeight() + 3) + 16)
        UI.set_color(UI.theme.warn_bg)
        love.graphics.rectangle("fill", ix, dy, iw, bh)
        UI.solid_rect_outline(ix, dy, iw, bh, UI.theme.warn)
        UI.set_color(UI.theme.warn)
        love.graphics.printf(msg, ix + 8, dy + 8, math.max(60, iw - 16), "left")
        dy = dy + bh + 10
        if target and target.offer_master then
            if UI.button("insp_sw_master", "Switch to Master FX Scope", ix, dy, iw, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("scope.select_master")
            end
            dy = dy + 34
        end

    elseif target.layer and target.layer.locked == true then
        local l = target.layer
        local msg = "Layer '" .. tostring(l.name or "Layer") .. "' is locked and cannot be edited or moved on the stage."
        love.graphics.setFont(UI.fonts.xs)
        local _, wrapped = UI.fonts.xs:getWrap(msg, math.max(60, iw - 16))
        local bh = math.max(48, #wrapped * (UI.fonts.xs:getHeight() + 3) + 16)
        UI.set_color(UI.theme.warn_bg)
        love.graphics.rectangle("fill", ix, dy, iw, bh)
        UI.solid_rect_outline(ix, dy, iw, bh, UI.theme.warn)
        UI.set_color(UI.theme.warn)
        love.graphics.printf(msg, ix + 8, dy + 8, math.max(60, iw - 16), "left")
        dy = dy + bh + 10
        if UI.button("insp_unlock_layer_" .. tostring(l.id), "Unlock Layer", ix, dy, iw, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            l.locked = false
            changed = true
        end
        dy = dy + 34

    elseif Inspector.tab == "props" then
        if target.layer then
            local l = target.layer
            l.transform = l.transform or { pos_x = 0, pos_y = 0, scale_x = 1, scale_y = 1, rotation_deg = 0, flip_h = false, flip_v = false }
            local tf = l.transform

            local ov, och, oh = UI.slider("lp_op", "Layer Opacity", (l.opacity or 1.0) * 100.0, 0.0, 100.0, ix, dy, iw, { default = 100.0, suffix = "%" })
            if och then l.opacity = ov / 100.0; changed = true end
            dy = dy + oh

            local bm, bmch, bmh = UI.switcher("lp_bm", "Layer Blend Mode", BLEND_MODES, l.blend_mode or "Normal", ix, dy, iw)
            if bmch then l.blend_mode = bm; changed = true end
            dy = dy + bmh + 4

            -- UX-14: Layer Transform section with Link Scale X/Y toggle, explicit units (%, °), and [Reset Transform]
            UI.dotted_hline(ix, dy, iw); dy = dy + 6
            if Inspector._scale_linked[l.id] == nil then
                Inspector._scale_linked[l.id] = math.abs((tf.scale_x or 1.0) - (tf.scale_y or 1.0)) < 1e-4
            end
            local is_linked = Inspector._scale_linked[l.id] == true

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print("TRANSFORM", ix, dy + 4)
            local lnk_lbl = is_linked and "[Linked]" or "[Free]"
            local lnk_w = math.max(58, UI.fonts.xs:getWidth(lnk_lbl) + 12)
            if UI.button("lp_scl_lnk_" .. tostring(l.id), lnk_lbl, ix + iw - lnk_w, dy, lnk_w, 20, {
                active = is_linked, ghost = not is_linked, font = UI.fonts.xs, align = "center",
                tooltip = is_linked and "Scale X/Y Linked (click for independent X & Y)" or "Scale X/Y Unlinked (click to lock uniform scale)",
            }) then
                is_linked = not is_linked
                Inspector._scale_linked[l.id] = is_linked
                if is_linked then
                    tf.scale_y = tf.scale_x or 1.0
                    changed = true
                end
            end
            dy = dy + 24

            local px, pxch, pxh = UI.slider("lp_px", "Position X", (tf.pos_x or 0) * 100.0, -100.0, 100.0, ix, dy, iw, { default = 0.0, suffix = "%" })
            if pxch then tf.pos_x = px / 100.0; changed = true end
            dy = dy + pxh
            local py, pych, pyh = UI.slider("lp_py", "Position Y", (tf.pos_y or 0) * 100.0, -100.0, 100.0, ix, dy, iw, { default = 0.0, suffix = "%" })
            if pych then tf.pos_y = py / 100.0; changed = true end
            dy = dy + pyh

            if is_linked then
                local sx, sxch, sxh = UI.slider("lp_sx", "Scale (X/Y Linked)", (tf.scale_x or 1.0) * 100.0, 5.0, 400.0, ix, dy, iw, { default = 100.0, suffix = "%" })
                if sxch then
                    tf.scale_x = sx / 100.0
                    tf.scale_y = sx / 100.0
                    changed = true
                end
                dy = dy + sxh
            else
                local sx, sxch, sxh = UI.slider("lp_sx", "Scale X", (tf.scale_x or 1.0) * 100.0, 5.0, 400.0, ix, dy, iw, { default = 100.0, suffix = "%" })
                if sxch then tf.scale_x = sx / 100.0; changed = true end
                dy = dy + sxh
                local sy, sych, syh = UI.slider("lp_sy", "Scale Y", (tf.scale_y or 1.0) * 100.0, 5.0, 400.0, ix, dy, iw, { default = 100.0, suffix = "%" })
                if sych then tf.scale_y = sy / 100.0; changed = true end
                dy = dy + syh
            end

            local rt, rtch, rth = UI.slider("lp_rt", "Rotation", tf.rotation_deg or 0.0, -180.0, 180.0, ix, dy, iw, { default = 0.0, suffix = "°" })
            if rtch then tf.rotation_deg = rt; changed = true end
            dy = dy + rth

            if UI.button("lp_rst_tf_" .. tostring(l.id), "Reset Transform", ix, dy, iw, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Reset Position (0%), Scale (100%), Rotation (0°) and Flips" }) then
                tf.pos_x = 0.0
                tf.pos_y = 0.0
                tf.scale_x = 1.0
                tf.scale_y = 1.0
                tf.rotation_deg = 0.0
                tf.flip_h = false
                tf.flip_v = false
                Inspector._scale_linked[l.id] = true
                changed = true
            end
            dy = dy + 28

            local gl, glch, glh = UI.toggle("lp_guide", "Guide Layer (Omit on Export)", l.guide_layer == true, ix, dy, iw)
            if glch then l.guide_layer = gl; changed = true end
            dy = dy + glh

            local fo, foch, foh = UI.toggle("lp_field_only", "Field Only (Hide Visual)", l.field_only == true, ix, dy, iw)
            if foch then l.field_only = fo; changed = true end
            dy = dy + foh

            -- Procedural Generator controls (all 14 GeneratorKinds + Scale + Seed)
            if l.content and l.content.type == "generator" then
                UI.dotted_hline(ix, dy + 2, iw); dy = dy + 8
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.accent or UI.theme.text)
                love.graphics.print("PROCEDURAL GENERATOR", ix, dy)
                dy = dy + 17

                local gen_opts = {
                    { value = "wave",          label = "Wave Field (Sine)" },
                    { value = "signal_ramp",   label = "Signal Ramp (Linear)" },
                    { value = "smooth_noise",  label = "Smooth Value Noise" },
                    { value = "fractal_noise", label = "Fractal fBm Noise" },
                    { value = "voronoi",       label = "Voronoi Cellular" },
                    { value = "plasma",        label = "Interference Plasma" },
                    { value = "spiral",        label = "Logarithmic Spiral" },
                    { value = "truchet",       label = "Truchet Arc Tiles" },
                    { value = "interference",  label = "3-Carrier Interference" },
                    { value = "optical_test_card", label = "Optical Showcase Test Card" },
                    { value = "radial_edge",   label = "Radial Falloff" },
                    { value = "luma_ramp",     label = "Luma Ramp" },
                    { value = "checker",       label = "Checkerboard" },
                    { value = "noise",         label = "White Hash Noise" },
                    { value = "color_bars",    label = "SMPTE Color Bars" },
                }
                local gk, gkch, gkh = UI.select_list("lp_gk_" .. tostring(l.id), "Generator Pattern", gen_opts, l.content.kind or "radial_edge", ix, dy, iw)
                if gkch then l.content.kind = gk; changed = true end
                dy = dy + gkh + 2

                local gkind = l.content.kind or "radial_edge"
                local uses_scale = not (gkind == "optical_test_card" or gkind == "color_bars" or gkind == "luma_ramp" or gkind == "radial_edge" or gkind == "noise")
                local uses_seed = (gkind == "signal_ramp" or gkind == "smooth_noise" or gkind == "fractal_noise" or gkind == "voronoi" or gkind == "truchet" or gkind == "noise")
                local uses_phase = (gkind == "wave" or gkind == "signal_ramp" or gkind == "smooth_noise" or gkind == "fractal_noise" or gkind == "voronoi" or gkind == "plasma" or gkind == "spiral" or gkind == "interference")

                if uses_scale then
                    local gsc, gscch, gsch = UI.slider("lp_gsc_" .. tostring(l.id), "Scale / Density", l.content.scale or 16.0, 2.0, 128.0, ix, dy, iw, { default = 16.0 })
                    if gscch then l.content.scale = gsc; changed = true end
                    dy = dy + gsch
                end
                if uses_seed then
                    local gsd, gsdch, gsdh = UI.slider("lp_gsd_" .. tostring(l.id), "Seed", l.content.seed or 42, 0, 9999, ix, dy, iw, { int = true, default = 42 })
                    if gsdch then l.content.seed = math.floor(gsd + 0.5); changed = true end
                    dy = dy + gsdh
                end
                if uses_phase then
                    local gph, gphch, gphh = UI.slider("lp_gph_" .. tostring(l.id), "Phase (turns)", l.content.phase_turns or 0.0, -4.0, 4.0, ix, dy, iw, { default = 0.0 })
                    if gphch then l.content.phase_turns = gph; changed = true end
                    dy = dy + gphh

                    local gsp, gspch, gsph = UI.slider("lp_gsp_" .. tostring(l.id), "Auto-Speed (Hz)", l.content.speed_hz or 0.0, -4.0, 4.0, ix, dy, iw, { default = 0.0 })
                    if gspch then l.content.speed_hz = gsp; changed = true end
                    dy = dy + gsph
                end
            end

            -- Procedural Shape controls (all 7 SDF shapes + fill/stroke colors + size + corner radius)
            if l.content and l.content.type == "shape" then
                UI.dotted_hline(ix, dy + 2, iw); dy = dy + 8
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.accent or UI.theme.text)
                love.graphics.print("PROCEDURAL SHAPE", ix, dy)
                dy = dy + 17

                local shape_opts = {
                    { value = "rect",         label = "Rectangle" },
                    { value = "rounded_rect", label = "Rounded Rectangle" },
                    { value = "ellipse",      label = "Circle / Ellipse" },
                    { value = "triangle",     label = "Triangle" },
                    { value = "diamond",      label = "Diamond / Rhombus" },
                    { value = "star",         label = "5-Point Star" },
                    { value = "ring",         label = "Hollow Ring" },
                }
                local sk, skch, skh = UI.select_list("lp_sk_" .. tostring(l.id), "Shape Type", shape_opts, l.content.shape or "rect", ix, dy, iw)
                if skch then l.content.shape = sk; changed = true end
                dy = dy + skh + 2

                local wf, wfch, wfh = UI.slider("lp_swf", "Shape Width", (l.content.width_frac or 0.45) * 100.0, 2.0, 100.0, ix, dy, iw, { default = 45.0, suffix = "%" })
                if wfch then l.content.width_frac = wf / 100.0; changed = true end
                dy = dy + wfh
                local hf, hfch, hfh = UI.slider("lp_shf", "Shape Height", (l.content.height_frac or 0.45) * 100.0, 2.0, 100.0, ix, dy, iw, { default = 45.0, suffix = "%" })
                if hfch then l.content.height_frac = hf / 100.0; changed = true end
                dy = dy + hfh

                if (l.content.shape or "rect") == "rounded_rect" then
                    local cr_val = tonumber(l.content.corner_radius) or 0.14
                    if cr_val > 1.0 then cr_val = math.min(1.0, cr_val / 200.0) end
                    local cr, crch, crh = UI.slider("lp_scr", "Corner Radius", cr_val * 100.0, 0.0, 100.0, ix, dy, iw, { default = 14.0, suffix = "%" })
                    if crch then l.content.corner_radius = cr / 100.0; changed = true end
                    dy = dy + crh
                end

                l.content.fill = l.content.fill or { 240, 240, 250, 255 }
                local fc = l.content.fill
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print("Fill Color:", ix, dy)
                dy = dy + 16
                local sw = math.max(12, math.min(20, math.floor((iw - 15) / 6)))
                local fx_sw = ix
                for ci, qc in ipairs({ { 245, 245, 250 }, { 18, 20, 26 }, { 40, 230, 200 }, { 255, 78, 108 }, { 250, 204, 65 }, { 108, 130, 255 } }) do
                    if UI.color_swatch("lp_sfill_" .. ci, qc, fx_sw, dy, sw, 16, fc[1] == qc[1] and fc[2] == qc[2] and fc[3] == qc[3]) then
                        fc[1], fc[2], fc[3] = qc[1], qc[2], qc[3]; changed = true
                    end
                    fx_sw = fx_sw + sw + 3
                end
                dy = dy + 22
                local fr, frch, frh = UI.slider("lp_sfr", "Fill R", fc[1] or 240, 0, 255, ix, dy, iw, { int = true })
                if frch then fc[1] = math.floor(fr + 0.5); changed = true end
                dy = dy + frh
                local fg, fgch, fgh = UI.slider("lp_sfg", "Fill G", fc[2] or 240, 0, 255, ix, dy, iw, { int = true })
                if fgch then fc[2] = math.floor(fg + 0.5); changed = true end
                dy = dy + fgh
                local fb, fbch, fbh = UI.slider("lp_sfb", "Fill B", fc[3] or 250, 0, 255, ix, dy, iw, { int = true })
                if fbch then fc[3] = math.floor(fb + 0.5); changed = true end
                dy = dy + fbh
                local fa, fach, fah = UI.slider("lp_sfa", "Fill Alpha", (fc[4] or 255) / 2.55, 0, 100, ix, dy, iw, { int = true, default = 100, suffix = "%" })
                if fach then fc[4] = math.floor(fa * 2.55 + 0.5); changed = true end
                dy = dy + fah

                local spx, spxch, spxh = UI.slider("lp_sstk", "Stroke Width", l.content.stroke_px or 0.0, 0.0, 80.0, ix, dy, iw, { default = 0.0, suffix = " px" })
                if spxch then l.content.stroke_px = spx; changed = true end
                dy = dy + spxh
                if (l.content.stroke_px or 0) > 0.1 then
                    l.content.stroke = l.content.stroke or { 40, 230, 200, 255 }
                    local sc = l.content.stroke
                    sc[4] = 255
                    local sr, srch, srh = UI.slider("lp_ssr", "Stroke R", sc[1] or 40, 0, 255, ix, dy, iw, { int = true })
                    if srch then sc[1] = math.floor(sr + 0.5); changed = true end
                    dy = dy + srh
                    local sg, sgch, sgh = UI.slider("lp_ssg", "Stroke G", sc[2] or 230, 0, 255, ix, dy, iw, { int = true })
                    if sgch then sc[2] = math.floor(sg + 0.5); changed = true end
                    dy = dy + sgh
                    local sb, sbch, sbh = UI.slider("lp_ssb", "Stroke B", sc[3] or 200, 0, 255, ix, dy, iw, { int = true })
                    if sbch then sc[3] = math.floor(sb + 0.5); changed = true end
                    dy = dy + sbh
                end
            end

            -- Text layer full controls (content, size up to 800px, align, tracking, color, outline, shadow, bg matte)
            if l.content and l.content.type == "text" then
                UI.dotted_hline(ix, dy + 2, iw); dy = dy + 8
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.accent or UI.theme.text)
                love.graphics.print("TEXT CONTENT & STYLE", ix, dy)
                dy = dy + 17
                UI.text_box("layer_text_edit", l.content.text or "", "Type title text…", ix, dy, iw, 26, {
                    on_change = function(nv)
                        l.content.text = nv
                        changed = true
                    end,
                })
                dy = dy + 32
                local sz, szch, szh = UI.slider("lp_tsz", "Font Size", l.content.size_px or 96, 16, 800, ix, dy, iw, { int = true, default = 96, suffix = " px" })
                if szch then l.content.size_px = sz; changed = true end
                dy = dy + szh

                local al, alch, alh = UI.switcher("lp_tal", "Alignment", {
                    { value = "left", label = "Left" },
                    { value = "center", label = "Center" },
                    { value = "right", label = "Right" },
                }, l.content.align or "center", ix, dy, iw)
                if alch then l.content.align = al; changed = true end
                dy = dy + alh + 2

                local trk, trkch, trkh = UI.slider("lp_ttrk", "Letter Tracking", l.content.tracking_px or 2.0, -4.0, 48.0, ix, dy, iw, { int = true, default = 2, suffix = " px" })
                if trkch then l.content.tracking_px = trk; changed = true end
                dy = dy + trkh

                local outp, outch, outh = UI.slider("lp_tout", "Outline", l.content.outline_px or 0.0, 0.0, 16.0, ix, dy, iw, { int = true, default = 3, suffix = " px" })
                if outch then l.content.outline_px = outp; changed = true end
                dy = dy + outh

                local shdp, shdch, shdh = UI.slider("lp_tshd", "Drop Shadow", l.content.shadow_px or 0.0, 0.0, 48.0, ix, dy, iw, { int = true, default = 4, suffix = " px" })
                if shdch then l.content.shadow_px = shdp; changed = true end
                dy = dy + shdh

                l.content.color = l.content.color or { 245, 245, 250, 255 }
                local tc = l.content.color
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print("Text Color:", ix, dy)
                dy = dy + 16
                local sw = math.max(12, math.min(20, math.floor((iw - 15) / 6)))
                local tx_sw = ix
                for ci, qc in ipairs({ { 245, 245, 250 }, { 15, 17, 22 }, { 40, 230, 200 }, { 255, 78, 108 }, { 250, 204, 65 }, { 112, 255, 140 } }) do
                    if UI.color_swatch("lp_tcol_" .. ci, qc, tx_sw, dy, sw, 16, tc[1] == qc[1] and tc[2] == qc[2] and tc[3] == qc[3]) then
                        tc[1], tc[2], tc[3], tc[4] = qc[1], qc[2], qc[3], 255; changed = true
                    end
                    tx_sw = tx_sw + sw + 3
                end
                dy = dy + 22
                local tr, trch, trh = UI.slider("lp_tcr", "Text R", tc[1] or 245, 0, 255, ix, dy, iw, { int = true })
                if trch then tc[1] = math.floor(tr + 0.5); changed = true end
                dy = dy + trh
                local tg, tgch, tgh = UI.slider("lp_tcg", "Text G", tc[2] or 245, 0, 255, ix, dy, iw, { int = true })
                if tgch then tc[2] = math.floor(tg + 0.5); changed = true end
                dy = dy + tgh
                local tb, tbch, tbh = UI.slider("lp_tcb", "Text B", tc[3] or 250, 0, 255, ix, dy, iw, { int = true })
                if tbch then tc[3] = math.floor(tb + 0.5); changed = true end
                dy = dy + tbh

                l.content.bg_color = l.content.bg_color or { 0, 0, 0, 0 }
                local has_bg = (l.content.bg_color[4] or 0) > 0
                local bgv, bgch, bgh = UI.toggle("lp_tbg", "Text Background Box", has_bg, ix, dy, iw)
                if bgch then
                    l.content.bg_color = bgv and { 12, 14, 20, 210 } or { 0, 0, 0, 0 }
                    changed = true
                end
                dy = dy + bgh
            end
        elseif target.clip then
            local c = target.clip
            local clip_tid = resolve_clip_track_id(target, state, c.id)
            local speed_st = check_clip_speed_status(target, state)

            local ov, och, oh = UI.slider("cp_op", "Clip Opacity", c.opacity or 1.0, 0.0, 1.0, ix, dy, iw, { default = 1.0 })
            if och then c.opacity = ov; changed = true end
            dy = dy + oh

            -- Custom Timeline Clip Color picker (8 studio colors + Auto reset)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            local auto_w = 42
            love.graphics.print(UI.truncate(UI.fonts.xs, "Timeline Color:", math.max(0, iw - auto_w - 6)), ix, dy + 3)
            if UI.button("cp_col_auto", "Auto", ix + iw - auto_w, dy, auto_w, 18, { ghost = true, active = (c.color == nil), font = UI.fonts.xs, align = "center", tooltip = "Use automatic distinct color per clip" }) then
                c.color = nil
                changed = true
            end
            dy = dy + 21
            local clip_colors = {
                { 36, 178, 152 }, { 66, 135, 245 }, { 156, 98, 240 }, { 230, 76, 118 },
                { 238, 168, 48 }, { 82, 198, 108 }, { 236, 112, 70 }, { 118, 134, 158 },
            }
            local sw_gap = 3
            local sw_w = math.max(12, math.min(24, math.floor((iw - (#clip_colors - 1) * sw_gap) / #clip_colors)))
            local cl_sw_x = ix
            for ci, rgb in ipairs(clip_colors) do
                local is_cur = c.color and c.color[1] == rgb[1] and c.color[2] == rgb[2] and c.color[3] == rgb[3]
                if UI.color_swatch("cp_col_" .. ci, rgb, cl_sw_x, dy, sw_w, 18, is_cur, { tooltip = "Set custom timeline clip color" }) then
                    c.color = { rgb[1], rgb[2], rgb[3] }
                    changed = true
                end
                cl_sw_x = cl_sw_x + sw_w + sw_gap
            end
            dy = dy + 24

            -- V1-010: Route Playback Speed & Reverse through authoritative Rust NLE commands (syncs linked audio + checks locks!)
            local drag = Inspector._speed_drag
            if drag and drag.clip_id ~= c.id then
                Inspector._speed_drag = nil
                drag = nil
            end
            local shown_sp = (drag and drag.value) or (c.speed or 1.0)
            local sp, spch, sph = UI.slider("cp_sp", "Playback Speed", shown_sp, 0.25, 4.0, ix, dy, iw, { default = 1.0, suffix = "x", disabled = speed_st.locked })
            if spch then
                if UI.active_id == "cp_sp" and UI.down and not UI.released then
                    Inspector._speed_drag = { clip_id = c.id, track_id = clip_tid, value = sp }
                else
                    Inspector._speed_drag = nil
                    dispatch("nle.command", {
                        op = "set_clip_speed",
                        track_id = clip_tid,
                        clip_id = c.id,
                        speed = sp,
                    })
                end
            elseif Inspector._speed_drag and Inspector._speed_drag.clip_id == c.id and (UI.released or (not UI.down and UI.active_id ~= "cp_sp")) then
                local final_sp = Inspector._speed_drag.value
                local final_tid = Inspector._speed_drag.track_id
                Inspector._speed_drag = nil
                if math.abs(final_sp - (c.speed or 1.0)) > 1e-4 then
                    dispatch("nle.command", {
                        op = "set_clip_speed",
                        track_id = final_tid,
                        clip_id = c.id,
                        speed = final_sp,
                    })
                end
            end
            dy = dy + sph

            local rv, rvch, rvh = UI.toggle("cp_rev", "Reverse Clip", c.reverse == true, ix, dy, iw, { disabled = speed_st.locked })
            if rvch then
                dispatch("nle.command", {
                    op = "set_clip_reverse",
                    track_id = clip_tid,
                    clip_id = c.id,
                    reverse = rv,
                })
            end
            dy = dy + rvh + 2

            -- UX-23: Explicit status / consequence note for Playback Speed & Reverse
            local sp_note = speed_st.locked and speed_st.lock_reason
                or (speed_st.has_linked_audio
                    and "Linked audio synced atomically; timeline duration scales inversely with speed."
                    or "Timeline duration scales inversely with speed; linked audio syncs atomically when present.")
            love.graphics.setFont(UI.fonts.xs)
            local _, sp_lines = UI.fonts.xs:getWrap(sp_note, iw - 10)
            local sp_nh = math.max(20, #sp_lines * (UI.fonts.xs:getHeight() + 2) + 8)
            UI.set_color(speed_st.locked and UI.theme.warn_bg or UI.theme.bg)
            love.graphics.rectangle("fill", ix, dy, iw, sp_nh)
            if speed_st.locked then
                UI.solid_rect_outline(ix, dy, iw, sp_nh, UI.theme.warn)
            else
                UI.dotted_rect(ix, dy, iw, sp_nh)
            end
            UI.set_color(speed_st.locked and UI.theme.warn or UI.theme.text_muted)
            love.graphics.printf(sp_note, ix + 5, dy + 4, iw - 10, "left")
            dy = dy + sp_nh + 8

            if c.clip_kind == "composition" and c.source_comp_id then
                if UI.button("cp_edit_src", UI.truncate(UI.fonts.xs, "Edit Source Composition in Image…", math.max(0, iw - 12)), ix, dy, iw, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
                    dispatch("comp.edit_source", c.source_comp_id)
                end
                dy = dy + 32
                if UI.button("cp_make_uniq", UI.truncate(UI.fonts.xs, "Make Unique Composition Copy", math.max(0, iw - 12)), ix, dy, iw, 26, { font = UI.fonts.xs, align = "center" }) then
                    dispatch("comp.make_unique", { track_idx = target.track_idx or 0, clip_id = c.id })
                end
                dy = dy + 32
            end

            -- Collapsible Transition In section (all built-in + 11 Glitch Transitions)
            dy = draw_clip_transition_section(c, clip_tid, speed_st.locked, ix, dy + 4, iw, dispatch)
        else
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            local msg = "Master / Track scope applies post-effects across the full composite. Switch to FX Stack to edit or add effects."
            local _, mlines = UI.fonts.xs:getWrap(msg, math.max(40, iw))
            love.graphics.printf(msg, ix, dy + 6, iw, "left")
            dy = dy + 6 + math.max(1, #mlines) * (UI.fonts.xs:getHeight() + 2) + 8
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
            local msg = "Select a layer to author Rect/Ellipse/Luma/Chroma masks."
            local _, mlines = UI.fonts.xs:getWrap(msg, math.max(40, iw))
            love.graphics.printf(msg, ix, dy + 6, iw, "left")
            dy = dy + 6 + math.max(1, #mlines) * (UI.fonts.xs:getHeight() + 2) + 8
        end

        -- Inline Corruption Map Brush controls (Scalar Coverage | Vector XY | Temporal Delay | Erase)
        dy = draw_corruption_brush_section(ix, dy, iw, state, dispatch)

    elseif Inspector.tab == "motion" then
        -- Quick Motion & Seamless Loop Panel (Video Workspace only — UX-25)
        local st = state.status or {}
        local dur = st.active_comp_frames or 150
        local fps = st.active_comp_fps or 30
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text)
        local loop_hdr = string.format("LOOP: %df @ %.2ffps (%.2fs)", dur, fps, dur / math.max(1, fps))
        love.graphics.print(UI.truncate(UI.fonts.xs, loop_hdr, math.max(0, iw)), ix, dy)
        dy = dy + 22

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, "1-Click Exact Seamless Loop Presets:", math.max(0, iw)), ix, dy)
        dy = dy + 18
        for _, mp in ipairs({
            { id = "traveling_phosphor", label = "Traveling Phosphor Waves" },
            { id = "rutt_etra_travel",   label = "Rutt/Etra Scanline Travel" },
            { id = "crt_roll",           label = "CRT Scanline Roll" },
            { id = "ink_hatch_sweep",    label = "Engraving Hatch Sweep" },
            { id = "rgb_phase_dance",    label = "RGB Chromatic Orbit" },
        }) do
            if UI.button("qm_mp_" .. mp.id, UI.truncate(UI.fonts.xs, "+ " .. mp.label, math.max(0, iw - 12)), ix, dy, iw, 24, { font = UI.fonts.xs }) then
                dispatch("motion.apply_preset_by_id", { id = mp.id })
            end
            dy = dy + 28
        end

        dy = dy + 4
        if UI.button("qm_open_motion", UI.truncate(UI.fonts.xs, "Open Video Animation & Curves →", math.max(0, iw - 12)), ix, dy, iw, 26, { font = UI.fonts.xs, align = "center" }) then
            dispatch("workspace.video_anim")
        end
        dy = dy + 32

        if UI.button("qm_validate", UI.truncate(UI.fonts.xs, "Validate Seamless Loop Seam", math.max(0, iw - 12)), ix, dy, iw, 26, { font = UI.fonts.xs, align = "center" }) then
            dispatch("motion.validate_loop")
        end
        dy = dy + 32

        local rep = state.loop_validation
        if rep then
            local ok_s = (rep.certification == "exact_seamless")
            local note = (rep.notes and rep.notes[1]) or ""
            love.graphics.setFont(UI.fonts.xs)
            local _, wr = UI.fonts.xs:getWrap(note, math.max(40, iw - 14))
            local rh = 24 + #wr * (UI.fonts.xs:getHeight() + 2) + 8
            UI.set_color(ok_s and UI.theme.accent_bg or UI.theme.warn_bg)
            love.graphics.rectangle("fill", ix, dy, iw, rh)
            UI.solid_rect_outline(ix, dy, iw, rh, ok_s and UI.theme.accent or UI.theme.warn)
            UI.set_color(ok_s and UI.theme.accent or UI.theme.warn)
            love.graphics.print(UI.truncate(UI.fonts.xs, "CERT: " .. tostring(rep.certification):upper(), math.max(0, iw - 14)), ix + 7, dy + 6)
            UI.set_color(UI.theme.text)
            love.graphics.printf(note, ix + 7, dy + 22, math.max(40, iw - 14), "left")
            dy = dy + rh + 8
        end

    else -- "fx" (Default Effect Stack Tab)
        local source_comp, linked_count, is_orig_or_snap = nil, 0, false
        if is_video_ws then
            source_comp, linked_count, is_orig_or_snap = resolve_source_comp_info(target, state)
        end

        -- =====================================================================
        -- FU-01 / FU-02 / FU-03 / FU-07: Linked Source Artwork Hierarchy in Video!
        -- =====================================================================
        if is_video_ws and source_comp then
            local clip_id = target.clip_id or (target.clip and target.clip.id) or target.owner_id or 0
            local comp_name = source_comp.name or source_comp.comp_id or "Artwork"
            source_comp.layers = source_comp.layers or {}
            source_comp.master_fx = source_comp.master_fx or {}
            local clip_list = target.effects or {}
            local flat_layers = collect_comp_layers_flat(source_comp.layers, 0, {}, {})

            local active_fx = nil
            local active_ctx = nil
            local first_fx, first_ctx = nil, nil

            local function consider_candidate(fx, ctx)
                if not first_fx then
                    first_fx, first_ctx = fx, ctx
                end
                if state.selected_fx_ref and fx_matches_ref(fx, ctx, state.selected_fx_ref) then
                    active_fx, active_ctx = fx, ctx
                elseif (not active_fx) and state.selected_fx_id and fx.id == state.selected_fx_id then
                    active_fx, active_ctx = fx, ctx
                end
            end

            -- Pre-scan so active_fx is deterministic even if a section is collapsed
            for _, item in ipairs(flat_layers) do
                local l = item.layer
                l.effects = l.effects or {}
                local lctx = {
                    comp_id = source_comp.comp_id,
                    clip_id = clip_id,
                    scope = "comp_layer",
                    owner_id = l.id,
                    owner_label = l.name or "Layer",
                    breadcrumb = comp_name .. " > " .. (l.name or "Layer"),
                    is_source = true,
                    fx_list = l.effects,
                }
                for _, fx in ipairs(l.effects) do consider_candidate(fx, lctx) end
            end
            local mctx = {
                comp_id = source_comp.comp_id,
                clip_id = clip_id,
                scope = "comp_master",
                owner_id = 0,
                owner_label = "Comp Master FX",
                breadcrumb = comp_name .. " > Master FX",
                is_source = true,
                fx_list = source_comp.master_fx,
            }
            for _, fx in ipairs(source_comp.master_fx) do consider_candidate(fx, mctx) end

            local cctx = {
                comp_id = nil,
                clip_id = clip_id,
                scope = "clip",
                owner_id = clip_id,
                owner_label = (target.clip and target.clip.name) or "Clip",
                breadcrumb = target.breadcrumb or "Clip",
                is_source = false,
                fx_list = clip_list,
            }
            for _, fx in ipairs(clip_list) do consider_candidate(fx, cctx) end

            if not active_fx and first_fx then
                active_fx, active_ctx = first_fx, first_ctx
                state.selected_fx_id = first_fx.id
                state.selected_fx_ref = make_fx_ref(first_fx, first_ctx)
            end

            -- SECTION 1: SOURCE ARTWORK · <comp.name> [linked: N clip(s)]
            local link_badge = (iw < 250)
                and string.format("[%d clip%s]", linked_count, linked_count == 1 and "" or "s")
                or string.format("[linked: %d clip%s]", linked_count, linked_count == 1 and "" or "s")
            local hdr_h = 26
            UI.set_color(UI.theme.accent_bg)
            love.graphics.rectangle("fill", ix, dy, iw, hdr_h)
            UI.solid_rect_outline(ix, dy, iw, hdr_h, UI.theme.accent or UI.theme.border_solid)
            local src_hov = UI.in_rect(ix, dy, iw, hdr_h) and UI.active_id == nil
            if src_hov then
                UI.set_tooltip("Linked Source Artwork (" .. comp_name .. "). Edits here mutate the canonical composition and sync across all " .. tostring(linked_count) .. " linked clip(s).")
            end
            if src_hov and UI.pressed then
                Inspector.source_expanded = not Inspector.source_expanded
            end
            love.graphics.setFont(UI.fonts.xs)
            local lb_w = UI.fonts.xs:getWidth(link_badge) + 8
            local right_x = ix + iw - lb_w + 2
            local left_x = ix + 6
            UI.set_color(UI.theme.text_dim)
            love.graphics.print(link_badge, right_x, dy + 6)
            UI.set_color(UI.theme.accent or UI.theme.text)
            local src_prefix = Inspector.source_expanded and "[-] " or "[+] "
            local src_lbl = (iw < 250) and (src_prefix .. "SRC · " .. comp_name) or (src_prefix .. "SOURCE ARTWORK · " .. comp_name)
            love.graphics.print(UI.truncate(UI.fonts.xs, src_lbl, math.max(0, right_x - left_x - 4)), left_x, dy + 6)
            dy = dy + hdr_h + 5

            if Inspector.source_expanded then
                -- Every layer recursively (including Group children, cycle-safe!)
                for li, item in ipairs(flat_layers) do
                    local l = item.layer
                    l.effects = l.effects or {}
                    local indent = math.min(36, item.depth * 10)
                    local lx = ix + indent
                    local lw = math.max(80, iw - indent)
                    local lkey = tostring(source_comp.comp_id) .. ":" .. tostring(l.id or li)
                    if Inspector._layer_expanded[lkey] == nil then
                        Inspector._layer_expanded[lkey] = true
                    end
                    local lexp = Inspector._layer_expanded[lkey]

                    local add_lbl = (lw < 210) and "+ FX…" or "+ Add Effect…"
                    local add_w = math.min(math.floor(lw * 0.48), UI.fonts.xs:getWidth(add_lbl) + 12)
                    local lhdr_h = 22

                    UI.set_color(UI.theme.surface_hi)
                    love.graphics.rectangle("fill", lx, dy, lw, lhdr_h)
                    UI.dotted_rect(lx, dy, lw, lhdr_h)

                    local lhov = UI.in_rect(lx, dy, lw - add_w - 4, lhdr_h) and UI.active_id == nil
                    if lhov and UI.pressed then
                        Inspector._layer_expanded[lkey] = not lexp
                        lexp = not lexp
                    end

                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(l.visible ~= false and UI.theme.text or UI.theme.text_muted)
                    local l_title = string.format("%s[%s] %s (%d)", lexp and "▾ " or "▸ ", layer_kind_tag(l), tostring(l.name or "Layer"), #l.effects)
                    love.graphics.print(UI.truncate(UI.fonts.xs, l_title, math.max(24, lw - add_w - 10)), lx + 5, dy + 4)

                    local add_x = lx + lw - add_w - 2
                    if UI.button("src_addl_" .. lkey, add_lbl, add_x, dy + 2, add_w, 18, {
                        ghost = true, font = UI.fonts.xs, align = "center",
                        tooltip = "Add Effect or Dither Algorithm to source layer '" .. tostring(l.name or "Layer") .. "'",
                    }) then
                        local frozen_layer_target = {
                            comp_id = source_comp.comp_id,
                            clip_id = clip_id,
                            scope = "comp_layer",
                            owner_id = l.id,
                            breadcrumb = comp_name .. " > Layer: " .. tostring(l.name or "Layer"),
                        }
                        Popovers.open_effect_picker({ x = add_x, y = dy + 2, w = add_w, h = 18 }, frozen_layer_target, state)
                    end
                    dy = dy + lhdr_h + 3

                    if lexp then
                        local lctx = {
                            comp_id = source_comp.comp_id,
                            clip_id = clip_id,
                            scope = "comp_layer",
                            owner_id = l.id,
                            owner_label = l.name or "Layer",
                            breadcrumb = comp_name .. " > Layer: " .. tostring(l.name or "Layer"),
                            is_source = true,
                            fx_list = l.effects,
                        }
                        if #l.effects == 0 then
                            love.graphics.setFont(UI.fonts.xs)
                            UI.set_color(UI.theme.text_muted)
                            love.graphics.print(UI.truncate(UI.fonts.xs, "  (no effects on this layer)", math.max(0, lw - 8)), lx + 6, dy + 1)
                            dy = dy + 17
                        else
                            for eidx, fx in ipairs(l.effects) do
                                local is_sel = (active_fx == fx) and (active_ctx and active_ctx.scope == "comp_layer" and active_ctx.owner_id == l.id)
                                local rh, sel_now, mut, rem = draw_fx_row(fx, eidx, l.effects, lctx, lx + 4, dy, lw - 4, is_sel, "sfx_" .. tostring(l.id), state, dispatch)
                                if sel_now then
                                    active_fx = (l.effects[eidx] and state.selected_fx_id == l.effects[eidx].id) and l.effects[eidx] or l.effects[eidx + 1] or fx
                                    active_ctx = lctx
                                end
                                if mut then changed = true end
                                dy = dy + rh
                                if rem then break end
                            end
                        end
                    end
                end

                -- Composition Master FX (N) (expandable, with its own [+ Add Effect…])
                local cm_add_lbl = (iw < 210) and "+ FX…" or "+ Add Effect…"
                local cm_add_w = math.min(math.floor(iw * 0.48), UI.fonts.xs:getWidth(cm_add_lbl) + 12)
                local cm_h = 22
                UI.set_color(UI.theme.surface_hi)
                love.graphics.rectangle("fill", ix, dy, iw, cm_h)
                UI.dotted_rect(ix, dy, iw, cm_h)
                local cm_hov = UI.in_rect(ix, dy, iw - cm_add_w - 4, cm_h) and UI.active_id == nil
                if cm_hov and UI.pressed then
                    Inspector.comp_master_expanded = not Inspector.comp_master_expanded
                end
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text)
                local cm_title = string.format("%sComposition Master FX (%d)", Inspector.comp_master_expanded and "▾ " or "▸ ", #source_comp.master_fx)
                love.graphics.print(UI.truncate(UI.fonts.xs, cm_title, math.max(24, iw - cm_add_w - 10)), ix + 5, dy + 4)
                local cm_add_x = ix + iw - cm_add_w - 2
                if UI.button("src_add_cm_" .. tostring(source_comp.comp_id), cm_add_lbl, cm_add_x, dy + 2, cm_add_w, 18, {
                    ghost = true, font = UI.fonts.xs, align = "center",
                    tooltip = "Add Effect to Composition Master FX (" .. comp_name .. ")",
                }) then
                    local frozen_master_target = {
                        comp_id = source_comp.comp_id,
                        clip_id = clip_id,
                        scope = "comp_master",
                        owner_id = 0,
                        breadcrumb = comp_name .. " > Master FX",
                    }
                    Popovers.open_effect_picker({ x = cm_add_x, y = dy + 2, w = cm_add_w, h = 18 }, frozen_master_target, state)
                end
                dy = dy + cm_h + 3

                if Inspector.comp_master_expanded then
                    if #source_comp.master_fx == 0 then
                        love.graphics.setFont(UI.fonts.xs)
                        UI.set_color(UI.theme.text_muted)
                        love.graphics.print(UI.truncate(UI.fonts.xs, "  (no Composition Master FX)", math.max(0, iw - 8)), ix + 6, dy + 1)
                        dy = dy + 17
                    else
                        for eidx, fx in ipairs(source_comp.master_fx) do
                            local is_sel = (active_fx == fx) and (active_ctx and active_ctx.scope == "comp_master")
                            local rh, sel_now, mut, rem = draw_fx_row(fx, eidx, source_comp.master_fx, mctx, ix + 4, dy, iw - 4, is_sel, "cmfx", state, dispatch)
                            if sel_now then
                                active_fx = (source_comp.master_fx[eidx] and state.selected_fx_id == source_comp.master_fx[eidx].id) and source_comp.master_fx[eidx] or source_comp.master_fx[eidx + 1] or fx
                                active_ctx = mctx
                            end
                            if mut then changed = true end
                            dy = dy + rh
                            if rem then break end
                        end
                    end
                end
            end

            -- Dotted separation rule between Source Artwork & Clip FX
            dy = dy + 4
            UI.dotted_hline(ix, dy, iw)
            dy = dy + 8

            -- SECTION 2: CLIP FX (N) — additional processing after source
            local cf_hdr_h = 24
            UI.set_color(UI.theme.surface_hi)
            love.graphics.rectangle("fill", ix, dy, iw, cf_hdr_h)
            UI.dotted_rect(ix, dy, iw, cf_hdr_h)
            local cf_hov = UI.in_rect(ix, dy, iw, cf_hdr_h) and UI.active_id == nil
            if cf_hov and UI.pressed then
                Inspector.clip_fx_expanded = not Inspector.clip_fx_expanded
            end
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text)
            local cf_prefix = Inspector.clip_fx_expanded and "[-] " or "[+] "
            local cf_title = cf_prefix .. string.format("CLIP FX (%d) — additional processing after source", #clip_list)
            love.graphics.print(UI.truncate(UI.fonts.xs, cf_title, iw - 10), ix + 6, dy + 5)
            dy = dy + cf_hdr_h + 5

            if Inspector.clip_fx_expanded then
                if UI.button("insp_add_clip_fx", "+ Add Effect… (to clip)", ix, dy, iw, 26, { primary = true, font = UI.fonts.xs, align = "center", tooltip = "Add an additional effect on top of the source composition for this clip only" }) then
                    local frozen_clip_target = {
                        comp_id = nil,
                        clip_id = clip_id,
                        scope = "clip",
                        owner_id = clip_id,
                        breadcrumb = target.breadcrumb or "Clip",
                    }
                    Popovers.open_effect_picker({ x = ix, y = dy, w = iw, h = 26 }, frozen_clip_target, state)
                end
                dy = dy + 31

                if #clip_list == 0 then
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.printf("No additional Clip FX. Source artwork effects above already render live.", ix + 2, dy, iw - 4, "left")
                    local _, cl_w = UI.fonts.xs:getWrap("No additional Clip FX. Source artwork effects above already render live.", iw - 4)
                    dy = dy + #cl_w * (UI.fonts.xs:getHeight() + 2) + 6
                else
                    for eidx, fx in ipairs(clip_list) do
                        local is_sel = (active_fx == fx) and (active_ctx and active_ctx.scope == "clip")
                        local rh, sel_now, mut, rem = draw_fx_row(fx, eidx, clip_list, cctx, ix, dy, iw, is_sel, "cfx", state, dispatch)
                        if sel_now then
                            active_fx = (clip_list[eidx] and state.selected_fx_id == clip_list[eidx].id) and clip_list[eidx] or clip_list[eidx + 1] or fx
                            active_ctx = cctx
                        end
                        if mut then changed = true end
                        dy = dy + rh
                        if rem then break end
                    end
                end
            end

            -- Shared FULL Effect Detail card for whichever Source or Clip effect is selected!
            if active_fx and active_ctx then
                dy = dy + 4
                UI.dotted_hline(ix, dy, iw)
                dy = dy + 8
                local next_y, fx_ch = draw_effect_detail(active_fx, active_ctx, ix, dy, iw, state, dispatch)
                dy = next_y
                if fx_ch then changed = true end
            end

        else
            -- =================================================================
            -- Standard FX Stack (Image Workspace, Video Original/Snapshot Clip, Track, Master)
            -- =================================================================
            local list = target.effects or {}
            local comp_id_std = (not is_video_ws) and state.nle and state.nle.active_comp_id or nil
            if target.scope == "image_legacy" then comp_id_std = nil end
            local clip_id_std = (target.scope == "clip") and (target.clip_id or target.owner_id) or nil
            local std_ctx = {
                comp_id = comp_id_std,
                clip_id = clip_id_std,
                scope = target.scope,
                owner_id = target.owner_id or 0,
                owner_label = (target.layer and target.layer.name)
                    or (target.clip and target.clip.name)
                    or target.breadcrumb
                    or "Target",
                breadcrumb = target.breadcrumb or "Target",
                is_source = false,
                fx_list = list,
            }

            -- FU-T16: Clear 1-line note when a Video media clip has no linked editable artwork (Original / Snapshot)
            if is_video_ws and is_orig_or_snap then
                local note_txt = "No linked editable artwork (Original / Snapshot clip). Clip FX below apply on top of media."
                love.graphics.setFont(UI.fonts.xs)
                local _, nw = UI.fonts.xs:getWrap(note_txt, iw - 12)
                local nh = math.max(22, #nw * (UI.fonts.xs:getHeight() + 2) + 8)
                UI.set_color(UI.theme.bg)
                love.graphics.rectangle("fill", ix, dy, iw, nh)
                UI.dotted_rect(ix, dy, iw, nh)
                UI.set_color(UI.theme.text_muted)
                love.graphics.printf(note_txt, ix + 6, dy + 4, iw - 12, "left")
                dy = dy + nh + 6
            end

            -- UX-01 / FU-17: ONE local primary [+ Add Effect…] button opening anchored Popover (NEVER hijacks left dock!)
            if UI.button("insp_add_fx", "+ Add Effect…", ix, dy, iw, 26, {
                primary = true, font = UI.fonts.xs, align = "center",
                tooltip = "Browse & search all 31 Effects and 53 Dither Algorithms (anchored beside Inspector)",
            }) then
                local frozen_target = {
                    comp_id = comp_id_std,
                    clip_id = clip_id_std,
                    scope = target.scope,
                    owner_id = target.owner_id or 0,
                    breadcrumb = target.breadcrumb or "Active Target",
                }
                Popovers.open_effect_picker({ x = ix, y = dy, w = iw, h = 26 }, frozen_target, state)
            end
            dy = dy + 32

            if #list == 0 then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                local empty_msg = "Effect stack is empty (exact identity).\nClick + Add Effect… above to add any Dither algorithm or post-processing effect."
                local _, elines = UI.fonts.xs:getWrap(empty_msg, math.max(40, iw))
                love.graphics.printf(empty_msg, ix, dy + 4, iw, "left")
                dy = dy + 4 + math.max(1, #elines) * (UI.fonts.xs:getHeight() + 2) + 10
            else
                local active_fx = nil
                for _, fx in ipairs(list) do
                    if state.selected_fx_ref and fx_matches_ref(fx, std_ctx, state.selected_fx_ref) then
                        active_fx = fx
                        break
                    end
                end
                if not active_fx and state.selected_fx_id then
                    for _, fx in ipairs(list) do
                        if fx.id == state.selected_fx_id then
                            active_fx = fx
                            state.selected_fx_ref = make_fx_ref(fx, std_ctx)
                            break
                        end
                    end
                end
                if not active_fx and list[1] then
                    active_fx = list[1]
                    state.selected_fx_id = active_fx.id
                    state.selected_fx_ref = make_fx_ref(active_fx, std_ctx)
                end

                for idx, fx in ipairs(list) do
                    local is_sel = (active_fx == fx)
                    local rh, sel_now, mut, rem = draw_fx_row(fx, idx, list, std_ctx, ix, dy, iw, is_sel, "stdfx", state, dispatch)
                    if sel_now then
                        active_fx = (list[idx] and state.selected_fx_id == list[idx].id) and list[idx] or list[idx + 1] or fx
                    end
                    if mut then changed = true end
                    dy = dy + rh
                    if rem then break end
                end

                if active_fx then
                    dy = dy + 6
                    local next_y, fx_ch = draw_effect_detail(active_fx, std_ctx, ix, dy, iw, state, dispatch)
                    dy = next_y
                    if fx_ch then changed = true end
                end
            end
        end
    end

    UI.pop_clip()
    local total_h = (dy - y0) + 24
    Inspector._max_scroll = math.max(0, total_h - body_h)
    Inspector.scroll = math.max(0, math.min(Inspector._max_scroll, Inspector.scroll))
    Inspector._rect = { x = x, y = body_y, w = w, h = body_h }

    -- UX-45: Interactive monochrome scrollbar
    local ns, sb_chg = UI.draw_scrollbar("inspector_body_sb", x, body_y, w, body_h, Inspector.scroll, total_h)
    if sb_chg then
        Inspector.scroll = ns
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
