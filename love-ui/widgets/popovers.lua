-- Anchored Popover & Compact Workflow Dialog Manager for Undithered Studio
-- Implements 6 anchored popovers / compact workflow dialogs in the exact dark monochrome monospace aesthetic:
--   1. Popovers.open_effect_picker(anchor, frozen_target, state)      -- Unified 31 Effects + 53 Dither Algorithms
--   2. Popovers.open_algo_picker(anchor, frozen_target, current_algo) -- In-place Dither algorithm switch
--   3. Popovers.open_layer_picker(anchor, state)                      -- All 9 Image composition layer kinds
--   4. Popovers.open_prop_driver(anchor, prop_spec, state)            -- In-place [f] property driver editor
--   5. Popovers.open_add_anim_prop(anchor, effect_list, state)        -- Authoritative animatable property browser
--   6. Popovers.open_handoff_dialog(initial_intent, state)            -- Image -> Video handoff modal

local UI   = require("lib.ui")
local json = require("lib.json")

local Popovers = {}

Popovers.active = nil
Popovers.favorites = {}   -- map: item_key -> true
Popovers.recent = {}      -- ordered array of up to 8 recent item_keys (MRU first)
Popovers.thumb_cache = {} -- lazy algorithm preview thumbnails (max 1 generated per frame)

local MAX_RECENT = 8

-- ---------------------------------------------------------------------------
-- Defensive Compatibility Wrappers (works with & without B1 lib/ui.lua upgrades)
-- ---------------------------------------------------------------------------

local function push_clip(x, y, w, h)
    if UI.push_clip then
        UI.push_clip(x, y, w, h)
    else
        UI.set_clip(x, y, w, h)
    end
end

local function pop_clip()
    if UI.pop_clip then
        UI.pop_clip()
    else
        UI.set_clip()
    end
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
    elseif content_h and content_h > h + 2 then
        local sb_w = 5
        local sx = math.floor(x + w - sb_w - 2)
        local ratio = math.max(0.08, math.min(1.0, h / math.max(1, content_h)))
        local thumb_h = math.max(18, math.floor(h * ratio))
        local max_s = math.max(1, content_h - h)
        local t = math.max(0, math.min(1, (scroll or 0) / max_s))
        local ty = math.floor(y + t * (h - thumb_h))
        UI.set_color(UI.theme.surface_hi)
        love.graphics.rectangle("fill", sx, math.floor(y), sb_w, math.floor(h))
        UI.set_color(UI.theme.border_solid, 0.72)
        love.graphics.rectangle("fill", sx, ty, sb_w, thumb_h)
    end
    return scroll or 0
end

local function text_insert(id, text, t)
    if UI.text_edit_insert then
        return UI.text_edit_insert(id, text or "", t)
    end
    return (text or "") .. (t or "")
end

local function text_key(id, text, key)
    if UI.text_edit_key then
        return UI.text_edit_key(id, text or "", key)
    end
    local cur = text or ""
    if key == "backspace" then
        return UI.utf8_pop(cur), true, false, false
    elseif key == "return" or key == "kpenter" then
        return cur, true, true, false
    elseif key == "escape" then
        return cur, true, false, true
    end
    return cur, false, false, false
end

local function is_finite(v)
    return type(v) == "number" and v == v and v ~= math.huge and v ~= -math.huge
end

local function finite_or(v, fb)
    local n = tonumber(v)
    if is_finite(n) then return n end
    return fb
end

local function int_clamped(v, lo, hi, fb)
    local n = math.floor(finite_or(v, fb) + 0.5)
    if n < lo then return lo end
    if n > hi then return hi end
    return n
end

local function clamp(v, lo, hi)
    if hi < lo then return lo end
    if v < lo then return lo end
    if v > hi then return hi end
    return v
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

local function clone_target(target)
    if type(target) ~= "table" then
        return { breadcrumb = "Active Target" }
    end
    return {
        comp_id = target.comp_id,
        clip_id = target.clip_id,
        scope = target.scope,
        owner_id = target.owner_id,
        effect_id = target.effect_id,
        breadcrumb = tostring(target.breadcrumb or "Active Target"),
    }
end

local function record_recent(key)
    if not key or key == "" then return end
    for i = #Popovers.recent, 1, -1 do
        if Popovers.recent[i] == key then
            table.remove(Popovers.recent, i)
        end
    end
    table.insert(Popovers.recent, 1, key)
    while #Popovers.recent > MAX_RECENT do
        table.remove(Popovers.recent)
    end
end

local function toggle_favorite(key)
    if not key or key == "" then return end
    if Popovers.favorites[key] then
        Popovers.favorites[key] = nil
    else
        Popovers.favorites[key] = true
    end
end

-- Multi-token natural-language query matcher (all whitespace-separated words must match any haystack field)
local function tokenize_query(q)
    local tokens = {}
    if not q or q == "" then return tokens end
    for tok in tostring(q):lower():gmatch("%S+") do
        tokens[#tokens + 1] = tok
    end
    return tokens
end

local function matches_tokens(tokens, ...)
    if #tokens == 0 then return true end
    local n = select("#", ...)
    for _, tok in ipairs(tokens) do
        local hit = false
        for i = 1, n do
            local s = select(i, ...)
            if s and tostring(s):lower():find(tok, 1, true) then
                hit = true
                break
            end
        end
        if not hit then return false end
    end
    return true
end

-- Wrapping chip row helper (never truncates with `break`, safe at 100%-200% scale)
local function wrap_chip_row(id_prefix, items, active_val, x, y, w, opts)
    opts = opts or {}
    local f = opts.font or UI.fonts.xs
    local bh = opts.h or 20
    local gap_x = opts.gap_x or 4
    local gap_y = opts.gap_y or 4
    local pad_x = opts.pad_x or 10
    local cx, cy = x, y
    local max_right = x + math.max(60, w)
    local clicked_val = nil
    for idx, item in ipairs(items) do
        local lbl = item.label or tostring(item.value or item.id or idx)
        local val = (item.value ~= nil) and item.value or item.id
        local bw = math.min(max_right - x, f:getWidth(lbl) + pad_x)
        if cx > x and (cx + bw) > max_right then
            cx = x
            cy = cy + bh + gap_y
        end
        local is_act = (active_val ~= nil and active_val == val) or (item.active == true)
        local bopts = {
            active = is_act,
            ghost = (not item.primary) and (not item.danger) and (not is_act),
            primary = item.primary,
            danger = item.danger,
            disabled = item.disabled,
            tooltip = item.tooltip,
            font = f,
            align = "center",
        }
        if UI.button(id_prefix .. "_" .. tostring(val or idx), lbl, cx, cy, bw, bh, bopts) then
            clicked_val = val
        end
        cx = cx + bw + gap_x
    end
    return clicked_val, (cy - y) + bh + 4
end

-- ---------------------------------------------------------------------------
-- Rich Purpose Search Tags for Canonical Effects (31) & Dither Algorithms (53)
-- ---------------------------------------------------------------------------

local EFFECT_SEARCH_TAGS = {
    Dither              = "dither container quantize palette halftone matrix ordered diffusion",
    SpectralPhosphor    = "phosphor glow crt moving scanlines neon wave carrier emission gradient bloom",
    Bloom               = "glow halo bloom soft light neon highlight glare",
    ColorGrade          = "color grade exposure contrast saturation temperature tint curves tone",
    Pixelate            = "pixelate mosaic retro 8bit blocky resolution downsample",
    CrtScanlines        = "crt moving scanlines television tv phosphor mask barrel curvature analog color bleed",
    ChromaticAberration = "chromatic aberration rgb split lens fringe analog color bleed prism",
    GlitchSlice         = "glitch slice tear digital corrupt databend shift",
    AdvancedGlitch      = "glitch cyberpunk signal injection macroblock datamosh overload blackout disintegrate reveal hud corrupt fragment packet loss static desync spectral bit damage raster",
    Blackwall           = "blackwall gateway cyberpunk 2077 canto songbird kiroshi prism crimson plasma fire neural breach silhouette corruption firewall spires magenta",
    VhsWarp             = "vhs analog color bleed tape tracking wobble static noise retro video",
    VhsOverlay          = "vhs overlay osd camcorder vcr timestamp date rec play timecode battery viewfinder retro tape",
    ScreenShake         = "screen shake camera skew shear wobble handheld earthquake impact rolling shutter motion blur tilt",
    SobelEdge           = "sobel ink edge outline contour comic sketch detect",
    Blur                = "blur gaussian box soften defocus bokeh",
    Sharpen             = "sharpen crisp detail unsharp mask clarity",
    Vignette            = "vignette darken edges lens border spotlight",
    FilmGrain           = "film grain noise analog 35mm texture cinema organic",
    DuotoneMap          = "duotone gradient map two tone colorize posterize",
    Transform           = "transform crop scale rotate flip position pan zoom",
    ModulationWave      = "modulation wave moving scanlines sine warp phosphor contour",
    RuttEtra            = "rutt etra 3d moving scanlines synth vector wireframe displacement analog",
    ChromaDelay         = "chroma delay analog color bleed vhs yuv luma bleed smear tape",
    FmAmWave            = "fm am radio waveform carrier moving scanlines signal",
    Engraving           = "line engraving woodcut etching banknote print crosshatch ink",
    VoronoiStipple      = "voronoi stipple dots mosaic cell halftone pointillism",
    PixelSort           = "pixel sort sorting streaks smear glitch waterfall",
    JpegDct             = "jpeg dct 8x8 blocks compression macroblock artifact glitch",
    BitPlaneXor         = "bit plane xor bitwise fractal math binary glitch",
    ReactionDiffusion   = "reaction diffusion turing coral fingerprint organic generative",
    Datamosh            = "datamosh optical smear motion vector melt video feedback stateful",
    SlitScan            = "slit scan time displace temporal warp delay video stateful",
    VideoFeedback       = "video feedback tunnel echo trail infinity mirror stateful",
    RgbTimeSplit        = "rgb time split color channel delay ghost echo trail stateful",
    FrameHold           = "frame hold posterize time stop motion strobe echo trail stateful",
}

local ALGO_SEARCH_TAGS = {
    SpectralPhosphor         = "phosphor glow moving scanlines emission gradient neon carrier fm crt",
    KritaBlueNoise64         = "blue noise film grain organic stipple smooth threshold ordered",
    BlueNoiseTemporal        = "blue noise temporal film grain video anti flicker golden ratio",
    Bayer2                   = "bayer 2x2 ordered retro pixel art matrix cross",
    Bayer4                   = "bayer 4x4 ordered classic retro pixel art gameboy matrix",
    Bayer8                   = "bayer 8x8 ordered smooth retro matrix",
    Bayer16                  = "bayer 16x16 ordered high precision smooth matrix",
    ClusteredDot4            = "clustered dot 4x4 printer dots halftone newsprint print screen",
    ClusteredDot8            = "clustered dot 8x8 printer dots halftone newspaper print screen",
    DiagonalOrdered4         = "diagonal ordered hatching 45 degree lines engraving",
    HorizontalLines4         = "horizontal lines moving scanlines crt stripe ordered",
    VerticalLines4           = "vertical lines engraving column stripe ordered",
    Crosshatch8              = "crosshatch pen ink sketch comic hatching engraving",
    InterleavedGradientNoise = "interleaved gradient noise ign shader blue noise film grain fast",
    CustomPattern            = "custom pattern tile png texture threshold map",
    None                     = "nearest quantize posterize flat palette no dither",
    Bypass                   = "raw bypass pass through clean no quantize",
    FloydSteinberg           = "floyd steinberg classic error diffusion smooth photo",
    FalseFloydSteinberg      = "false floyd steinberg fast error diffusion",
    JarvisJudiceNinke        = "jarvis judice ninke jjn wide error diffusion fine detail",
    Stucki                   = "stucki sharp crisp error diffusion clean edges",
    Atkinson                 = "atkinson macintosh hypercard retro 1bit high contrast crisp",
    Burkes                   = "burkes fast 2 row error diffusion",
    Sierra                   = "sierra full 3 row error diffusion smooth",
    SierraTwoRow             = "sierra two row balanced error diffusion",
    SierraLite               = "sierra lite fast lightweight error diffusion",
    StevensonArce            = "stevenson arce hexagonal wide error diffusion",
    Fan                      = "fan asymmetric error diffusion",
    ShiauFan4                = "shiau fan printer dots inkjet error diffusion midtone",
    ShiauFan5                = "shiau fan 5 tap printer dots inkjet error diffusion",
    Ostromoukhov             = "ostromoukhov variable adaptive error diffusion high quality",
    ZhouFang                 = "zhou fang modulated worm free error diffusion",
    StochasticErrorDiffusion = "stochastic diffusion film grain organic noise analog texture",
    RiemersmaHilbert         = "riemersma hilbert curve organic winding error diffusion",
    WhiteNoise               = "white noise static film grain random threshold tv snow",
    HalftoneDot              = "halftone screen printer dots comic pop art risograph print",
    CmykHalftone             = "cmyk 4 plate halftone printer dots offset print magazine zine riso",
    KnuthDotDiffusion        = "knuth dot diffusion printer dots clustered class matrix",
    Patterning2x2            = "patterning 2x2 stipple pixel art density printer dots",
    Patterning3x3            = "patterning 3x3 stipple woodcut print printer dots",
    AsciiMosaic              = "ascii glyph mosaic text terminal typography ansi art",
    ModulationWave           = "modulation wave moving scanlines sine warp phosphor contour",
    RuttEtraScanline         = "rutt etra 3d moving scanlines vector wireframe synth analog",
    ChromaLumaDelay          = "chroma luma delay vhs analog color bleed yuv tape smear",
    FmAmWaveform             = "fm am radio waveform carrier moving scanlines signal",
    LineEngraving            = "line engraving woodcut banknote etching ink lines print",
    VoronoiStipple           = "voronoi stipple dots pointillism print mosaic cell",
    PixelSort                = "pixel sorting streaks glitch smear waterfall",
    JpegDctBlocks            = "jpeg dct 8x8 blocks compression artifact glitch",
    BitPlaneXor              = "bit plane bitwise xor fractal math binary glitch",
    ReactionDiffusion        = "reaction diffusion turing coral fingerprint organic stateful",
    DatamoshSmear            = "datamosh optical smear feedback melt motion glitch stateful",
    SlitScanTime             = "slit scan time displace temporal video warp delay stateful",
}

local STATEFUL_ALGOS = {
    DatamoshSmear = true,
    SlitScanTime = true,
    ReactionDiffusion = true,
}

local LAYER_PICKER_ITEMS = {
    { kind = "image",      label = "Image",      desc = "Import image file as new layer",                  badge = "FILE" },
    { kind = "text",       label = "Text",       desc = "Editable typography layer",                       badge = "TYPE" },
    { kind = "shape",      label = "Shape",      desc = "Procedural geometric shape",                      badge = "VEC" },
    { kind = "solid",      label = "Solid",      desc = "Flat matte color fill",                           badge = "FILL" },
    { kind = "gradient",   label = "Gradient",   desc = "Linear / radial color gradient",                  badge = "GRAD" },
    { kind = "generator",  label = "Generator",  desc = "Procedural pattern / noise / orb",                badge = "PROC" },
    { kind = "adjustment", label = "Adjustment", desc = "Applies effects to all layers below",             badge = "FX" },
    { kind = "group",      label = "Group",      desc = "Organize nested layers",                          badge = "FOLD" },
    { kind = "null",       label = "Null",       desc = "Transform/parent control object — non-rendering", badge = "CTRL" },
}

-- Exact Rust serde enum values verified against `rust-core/src/animation.rs`
local DRIVER_TYPES = {
    { value = "none",           label = "None" },
    { value = "phase_loop",     label = "PhaseLoop" },
    { value = "oscillator",     label = "Oscillator" },
    { value = "linear_drift",   label = "LinearDrift" },
    { value = "periodic_noise", label = "PeriodicNoise" },
    { value = "audio_envelope", label = "AudioEnvelope" },
    { value = "expression",     label = "Expression" },
}

local COMBINE_OPTS = {
    { value = "add",      label = "Add [preserve base]" },
    { value = "replace",  label = "Replace" },
    { value = "multiply", label = "Multiply" },
}

local DOMAIN_OPTS = {
    { value = "composition", label = "Composition" },
    { value = "clip_local",  label = "ClipLocal" },
    { value = "sequence",    label = "Sequence" },
    { value = "loop_local",  label = "LoopLocal" },
    { value = "source",      label = "Source" },
}

local WAVE_OPTS = {
    { value = "sine",     label = "Sine" },
    { value = "cosine",   label = "Cosine" },
    { value = "triangle", label = "Triangle" },
    { value = "saw",      label = "Saw" },
    { value = "square",   label = "Square" },
}

local AUDIO_BAND_OPTS = {
    { value = "bass",  label = "Bass" },
    { value = "mid",   label = "Mid" },
    { value = "high",  label = "High" },
    { value = "rms",   label = "RMS" },
    { value = "peak",  label = "Peak" },
    { value = "onset", label = "Onset" },
}

-- ---------------------------------------------------------------------------
-- Core Popover Shell API
-- ---------------------------------------------------------------------------

function Popovers.is_open()
    return Popovers.active ~= nil
end

function Popovers.close()
    local p = Popovers.active
    if p then
        local fid = UI.focused_input_id
        if fid and (fid == p.search_input_id or fid == p.expr_input_id or tostring(fid):sub(1, 4) == "pop_") then
            UI.focused_input_id = nil
        end
    end
    Popovers.active = nil
end

-- Smart anchor placement: inward-left -> below -> above -> inward-right -> bounded centered modal.
-- Strictly clamps inside [8, W - pw - 8] x [8, H - ph - 8] at every viewport size & scale.
function Popovers.place_rect(anchor, pw, ph, W, H)
    local M = 8
    local max_w = math.max(160, W - M * 2)
    local max_h = math.max(120, H - M * 2)
    local w = math.floor(math.min(pw, max_w))
    local h = math.floor(math.min(ph, max_h))

    if type(anchor) ~= "table" or anchor.centered then
        local cx = math.floor(clamp((W - w) * 0.5, M, W - w - M))
        local cy = math.floor(clamp((H - h) * 0.5, M, H - h - M))
        return cx, cy, w, h
    end

    local ax = tonumber(anchor.x) or 0
    local ay = tonumber(anchor.y) or 0
    local aw = tonumber(anchor.w) or 0
    local ah = tonumber(anchor.h) or 0

    local x, y
    -- 1. Inward-left of anchor
    if (ax - w - 6) >= M then
        x = ax - w - 6
        y = clamp(ay, M, H - h - M)
    -- 2. Below anchor
    elseif (ay + ah + 4 + h) <= (H - M) then
        x = clamp(ax, M, W - w - M)
        y = ay + ah + 4
    -- 3. Above anchor
    elseif (ay - h - 4) >= M then
        x = clamp(ax, M, W - w - M)
        y = ay - h - 4
    -- 4. Inward-right of anchor
    elseif (ax + aw + 6 + w) <= (W - M) then
        x = ax + aw + 6
        y = clamp(ay, M, H - h - M)
    -- 5. Bounded centered fallback
    else
        x = (W - w) * 0.5
        y = (H - h) * 0.5
    end

    x = math.floor(clamp(x, M, W - w - M))
    y = math.floor(clamp(y, M, H - h - M))
    return x, y, w, h
end

local function activate_popover(tbl)
    tbl._opened_with_mouse = (UI.pressed == true) or (UI.released == true)
    tbl.scroll = tbl.scroll or 0
    tbl._max_scroll = 0
    tbl.selected_idx = tbl.selected_idx or 1
    tbl.error = nil
    Popovers.active = tbl
    if tbl.search_input_id then
        UI.focused_input_id = tbl.search_input_id
    end
end

-- ---------------------------------------------------------------------------
-- Helper: State Lookups for Property Driver & Handoff Dialog
-- ---------------------------------------------------------------------------

local function work_period_frames(state)
    local nle = state and state.nle
    if nle then
        local ws = tonumber(nle.work_area_start)
        local we = tonumber(nle.work_area_end)
        if ws and we and we > ws + 1 then
            return math.max(2, math.floor(we - ws + 0.5))
        end
        local fps = tonumber(nle.fps)
        if fps and fps > 0 then
            return math.max(2, math.floor(fps * 5.0 + 0.5))
        end
    end
    return 150
end

local function resolve_sequence_fps(state)
    local nle = state and state.nle
    if nle then
        local f = tonumber(nle.fps)
        if is_finite(f) and f > 0 then return f end
        local num = tonumber(nle.fps_num)
        local den = tonumber(nle.fps_den)
        if is_finite(num) and is_finite(den) and num > 0 and den > 0 then
            return num / den
        end
    end
    local rat = state and state.prefs and state.prefs.editor and state.prefs.editor.default_fps_rational
    if type(rat) == "string" then
        local a, b = rat:match("^(%d+)%s*/%s*(%d+)$")
        if a and b and tonumber(b) > 0 then
            return tonumber(a) / tonumber(b)
        end
        local single = tonumber(rat)
        if is_finite(single) and single > 0 then return single end
    end
    return 30.0
end

local function find_effect_in_doc(doc, scope, owner_id, effect_id)
    if type(doc) ~= "table" then return nil end
    if scope == "image_master" or scope == "comp_master" then
        for _, fx in ipairs(doc.master_effects or {}) do
            if fx.id == effect_id then return fx end
        end
    end
    if owner_id then
        for _, layer in ipairs(doc.layers or {}) do
            if layer.id == owner_id then
                for _, fx in ipairs(layer.effects or {}) do
                    if fx.id == effect_id then return fx end
                end
            end
        end
    end
    for _, layer in ipairs(doc.layers or {}) do
        for _, fx in ipairs(layer.effects or {}) do
            if fx.id == effect_id then return fx end
        end
    end
    for _, fx in ipairs(doc.master_effects or {}) do
        if fx.id == effect_id then return fx end
    end
    return nil
end

local function find_effect_for_spec(state, spec)
    local nle = state and state.nle
    if not nle or not spec or not spec.effect_id then return nil end
    local sc = spec.scope
    local eid = spec.effect_id
    local oid = spec.owner_id or spec.clip_id

    if sc == "master" or sc == "sequence_master" then
        for _, fx in ipairs(nle.master_effects or {}) do
            if fx.id == eid then return fx end
        end
    elseif sc == "clip" or sc == "video_clip" then
        for _, tr in ipairs(nle.tracks or {}) do
            for _, cl in ipairs(tr.clips or {}) do
                if not oid or cl.id == oid then
                    for _, fx in ipairs(cl.effects or {}) do
                        if fx.id == eid then return fx end
                    end
                end
            end
        end
    else
        if spec.comp_id and nle.compositions then
            local comp = nle.compositions[spec.comp_id]
            local found = find_effect_in_doc(comp, sc, oid, eid)
            if found then return found end
        end
        local found = find_effect_in_doc(nle.image_doc, sc, oid, eid)
        if found then return found end
    end

    -- Fallback search across all containers
    local found = find_effect_in_doc(nle.image_doc, nil, oid, eid)
    if found then return found end
    for _, tr in ipairs(nle.tracks or {}) do
        for _, cl in ipairs(tr.clips or {}) do
            for _, fx in ipairs(cl.effects or {}) do
                if fx.id == eid then return fx end
            end
        end
    end
    for _, fx in ipairs(nle.master_effects or {}) do
        if fx.id == eid then return fx end
    end
    return nil
end

local function find_channel_on_fx(fx, path)
    if not fx or not fx.animated_channels or not path then return nil end
    for _, ch in ipairs(fx.animated_channels) do
        if ch.path == path then return ch end
    end
    return nil
end

local function default_domain_for_scope(scope)
    if scope == "clip" or scope == "video_clip" then
        return "clip_local"
    elseif scope == "master" or scope == "sequence_master" then
        return "sequence"
    end
    return "composition"
end

local function default_combine_for_driver(kind)
    if kind == "phase_loop" or kind == "expression" then
        return "replace"
    end
    -- Oscillator, PeriodicNoise, AudioEnvelope, LinearDrift default to Add (preserve base)
    return "add"
end

local function default_phase_scale(path)
    local p = tostring(path or ""):lower()
    if p:find("rad", 1, true) then return math.pi * 2 end
    if p:find("deg", 1, true) or p:find("hue", 1, true) or p:find("angle", 1, true) then return 360.0 end
    return 1.0
end

local function state_rev(state)
    if state and state.status and state.status.state_revision ~= nil then
        return state.status.state_revision
    end
    return (state and state.nle_state_rev) or 0
end

-- ---------------------------------------------------------------------------
-- Popover 1: Unified Canonical Effect & Dither Algorithm Picker
-- ---------------------------------------------------------------------------

local function build_canonical_catalog(state)
    local items = {}
    local cat = state and state.catalog or {}

    -- 31 Effects from state.catalog.effect_schemas
    for _, sc in ipairs(cat.effect_schemas or {}) do
        local is_dither_container = (sc.kind == "Dither")
        local label = is_dither_container and "Dither Engine (Container)" or (sc.label or sc.kind)
        local stateful = (sc.supports_history == true)
            or sc.kind == "Datamosh" or sc.kind == "SlitScan"
            or sc.kind == "VideoFeedback" or sc.kind == "RgbTimeSplit" or sc.kind == "FrameHold"
        items[#items + 1] = {
            key = "fx:" .. tostring(sc.kind),
            group = "effects",
            kind = sc.kind,
            algo_id = nil,
            name = label,
            category = sc.category or "FX",
            badge = is_dither_container and "Container" or (sc.category or "FX"),
            badge_kind = is_dither_container and "muted" or "fx",
            stateful = stateful,
            description = sc.description or "",
            tags = EFFECT_SEARCH_TAGS[sc.kind] or "",
            priority = is_dither_container and 2 or 1,
        }
    end

    -- 53 Dither Algorithms from state.catalog.algorithms
    for _, al in ipairs(cat.algorithms or {}) do
        local cbadge = "RGB"
        if al.color_consumer == "emission_gradient" then
            cbadge = "Gradient"
        elseif al.color_consumer == "discrete_palette" then
            cbadge = "Palette"
        elseif al.color_consumer == "foreground_background" then
            cbadge = "FG/BG"
        end
        items[#items + 1] = {
            key = "dither:" .. tostring(al.id),
            group = "dither",
            kind = "Dither",
            algo_id = al.id,
            name = al.name or al.id,
            category = al.category or "Dither",
            badge = cbadge,
            badge_kind = (cbadge == "Gradient") and "accent" or ((cbadge == "Palette") and "palette" or "rgb"),
            stateful = STATEFUL_ALGOS[al.id] == true,
            description = al.description or "",
            tags = ALGO_SEARCH_TAGS[al.id] or "",
            priority = 1,
        }
    end

    table.sort(items, function(a, b)
        if a.priority ~= b.priority then return a.priority < b.priority end
        if a.group ~= b.group then return a.group == "effects" end
        return tostring(a.name):lower() < tostring(b.name):lower()
    end)

    return items
end

function Popovers.open_effect_picker(anchor, frozen_target, state)
    local items = build_canonical_catalog(state)
    activate_popover({
        kind = "effect_picker",
        anchor = clone_anchor(anchor),
        target = clone_target(frozen_target),
        query = "",
        filter = "all", -- "all" | "effects" | "dither" | "favorites"
        fx_category = "All",
        search_input_id = "pop_fx_search",
        catalog_items = items,
        _item_count = #items,
    })
end

local function commit_effect_picker_item(p, item, dispatch)
    if not item or not dispatch then return end
    local res = dispatch("fx.add_canonical", {
        target = p.target,
        kind = item.kind,
        algo_id = item.algo_id,
        label = item.name,
    })
    if type(res) == "table" and res.ok == false then
        p.error = tostring(res.error or "Failed to add effect to target")
        return
    end
    record_recent(item.key)
    Popovers.close()
end

local function draw_effect_picker(p, px, py, pw, ph, state, dispatch)
    local pad = 10
    local iy = py + pad
    local iw = pw - pad * 2
    local f_xs = UI.fonts.xs
    local f_sm = UI.fonts.sm

    -- Refresh catalog if initially empty (e.g. opened before catalog synced)
    if not p.catalog_items or #p.catalog_items == 0 then
        p.catalog_items = build_canonical_catalog(state)
    end

    -- Header
    love.graphics.setFont(f_sm)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(f_sm, "ADD EFFECT / ALGORITHM", math.max(0, iw - 26)), px + pad, iy + 1)
    if UI.button("pop_fx_close", "X", px + pw - pad - 22, iy - 1, 22, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Close (Esc)" }) then
        Popovers.close()
        return
    end
    iy = iy + 20

    -- Frozen target breadcrumb
    love.graphics.setFont(f_xs)
    local bc = "ADD TO: " .. tostring((p.target and p.target.breadcrumb) or "Active Target")
    UI.set_color(UI.theme.accent or UI.theme.text_dim)
    love.graphics.print(UI.truncate(f_xs, bc, iw), px + pad, iy)
    iy = iy + 18

    -- Search box + optional [Clear]
    local fx_cat = p.fx_category or "All"
    local has_filter = (p.query ~= "" or p.filter ~= "all" or (p.filter == "effects" and fx_cat ~= "All"))
    local clear_w = has_filter and 52 or 0
    local sb_w = iw - (clear_w > 0 and (clear_w + 4) or 0)
    UI.text_box("pop_fx_search", p.query, "Search FX, algorithms, scanlines, glow, dots…", px + pad, iy, sb_w, 26)
    if has_filter then
        if UI.button("pop_fx_clear", "Clear", px + pad + sb_w + 4, iy, clear_w, 26, { ghost = true, font = f_xs, align = "center" }) then
            p.query = ""
            p.filter = "all"
            p.fx_category = "All"
            fx_cat = "All"
            p.scroll = 0
            p.selected_idx = 1
            p.error = nil
            UI.focused_input_id = "pop_fx_search"
        end
    end
    iy = iy + 31

    -- Build filtered list
    local tokens = tokenize_query(p.query)
    local by_key = {}
    for _, it in ipairs(p.catalog_items) do
        by_key[it.key] = it
    end

    local matched = {}
    for _, it in ipairs(p.catalog_items) do
        local pass_filter = (p.filter == "all")
            or (p.filter == "effects" and it.group == "effects" and (fx_cat == "All" or it.category == fx_cat))
            or (p.filter == "dither" and it.group == "dither")
            or (p.filter == "favorites" and Popovers.favorites[it.key] == true)
        if pass_filter and matches_tokens(tokens, it.name, it.kind, it.algo_id, it.category, it.badge, it.description, it.tags) then
            matched[#matched + 1] = it
        end
    end

    -- Filter pills + result count
    local filters = {
        { value = "all",       label = "All" },
        { value = "effects",   label = "Effects" },
        { value = "dither",    label = "Dither" },
        { value = "favorites", label = "Favorites" },
    }
    local count_txt = tostring(#matched) .. " found"
    local count_w = f_xs:getWidth(count_txt) + 6
    local new_f, fh = wrap_chip_row("pop_fx_flt", filters, p.filter, px + pad, iy, math.max(120, iw - count_w), { h = 20, pad_x = 9 })
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(count_txt, px + pad + iw - f_xs:getWidth(count_txt), iy + 3)
    if new_f and new_f ~= p.filter then
        p.filter = new_f
        p.fx_category = "All"
        p.scroll = 0
        p.selected_idx = 1
        p.error = nil
    end
    iy = iy + fh

    -- Dynamic category filter chips on the Effects tab (including Signal & Glitch)
    if p.filter == "effects" then
        local cat_chips = { { value = "All", label = "All" } }
        local seen_c = { All = true }
        local present_c = {}
        for _, it in ipairs(p.catalog_items) do
            if it.group == "effects" and it.category and it.category ~= "" then
                present_c[it.category] = true
            end
        end
        for _, pref in ipairs({ "Signal & Glitch", "Signal", "Glitch", "Distort", "Analog", "Color", "Stylize", "Temporal" }) do
            if present_c[pref] and not seen_c[pref] then
                seen_c[pref] = true
                cat_chips[#cat_chips + 1] = { value = pref, label = pref }
            end
        end
        for _, it in ipairs(p.catalog_items) do
            local c = (it.group == "effects") and it.category or nil
            if c and c ~= "" and not seen_c[c] then
                seen_c[c] = true
                cat_chips[#cat_chips + 1] = { value = c, label = c }
            end
        end
        local new_c, ch = wrap_chip_row("pop_fx_cat", cat_chips, p.fx_category or "All", px + pad, iy, iw, { h = 19, pad_x = 8 })
        if new_c and new_c ~= (p.fx_category or "All") then
            p.fx_category = new_c
            p.scroll = 0
            p.selected_idx = 1
            p.error = nil
        end
        iy = iy + ch
    end

    -- Inline error banner (keeps popover open if dispatch returns { ok = false })
    if p.error and p.error ~= "" then
        love.graphics.setFont(f_xs)
        local _, elines = f_xs:getWrap(p.error, iw - 12)
        local eh = math.max(22, #elines * f_xs:getHeight() + 8)
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", px + pad, iy, iw, eh)
        UI.solid_rect_outline(px + pad, iy, iw, eh, UI.theme.danger)
        UI.set_color(UI.theme.danger)
        love.graphics.printf(p.error, px + pad + 6, iy + 4, iw - 12, "left")
        iy = iy + eh + 5
    end

    UI.dotted_hline(px + pad, iy, iw)
    iy = iy + 5

    -- Build display rows (Favorites/Recent header when query empty & filter == "all")
    local rows = {}      -- { header = "..." } or { item = ..., nav_idx = N }
    local nav_items = {} -- flat ordered selectable items for Up/Down/Return

    if p.query == "" and p.filter == "all" then
        local quick = {}
        local seen_quick = {}
        for _, it in ipairs(p.catalog_items) do
            if Popovers.favorites[it.key] and not seen_quick[it.key] then
                seen_quick[it.key] = true
                quick[#quick + 1] = it
            end
        end
        for _, rk in ipairs(Popovers.recent) do
            local it = by_key[rk]
            if it and not seen_quick[rk] then
                seen_quick[rk] = true
                quick[#quick + 1] = it
            end
        end
        if #quick > 0 then
            rows[#rows + 1] = { header = "FAVORITES / RECENT" }
            for _, it in ipairs(quick) do
                nav_items[#nav_items + 1] = it
                rows[#rows + 1] = { item = it, nav_idx = #nav_items, section = "quick" }
            end
            rows[#rows + 1] = { header = "ALL EFFECTS & DITHER ALGORITHMS" }
        end
    end

    for _, it in ipairs(matched) do
        nav_items[#nav_items + 1] = it
        rows[#rows + 1] = { item = it, nav_idx = #nav_items, section = "main" }
    end

    p._item_count = #nav_items
    p.selected_idx = clamp(p.selected_idx or 1, 1, math.max(1, #nav_items))

    -- Handle pending Return commit
    if p._commit_requested then
        p._commit_requested = false
        local sel_item = nav_items[p.selected_idx]
        if sel_item then
            commit_effect_picker_item(p, sel_item, dispatch)
            return
        end
    end

    -- Scrollable list area
    local footer_h = 20
    local list_x = px + pad
    local list_y = iy
    local list_w = iw
    local list_h = math.max(24, (py + ph - footer_h - 6) - list_y)
    local row_w = list_w - 9 -- leave space for scrollbar

    register_scroll("pop_fx_list", list_x, list_y, list_w, list_h, 200, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
    end)

    -- Compute total height & ensure selected row visible when navigated via keyboard
    local row_h = 38
    local hdr_h = 18
    local sel_top, sel_bot = nil, nil
    local total_h = 0
    for _, r in ipairs(rows) do
        if r.header then
            total_h = total_h + hdr_h + 3
        else
            if r.nav_idx == p.selected_idx then
                sel_top = total_h
                sel_bot = total_h + row_h
            end
            total_h = total_h + row_h + 4
        end
    end
    p._max_scroll = math.max(0, total_h - list_h + 6)
    if p._ensure_visible and sel_top then
        p._ensure_visible = false
        if sel_top < p.scroll then
            p.scroll = sel_top
        elseif sel_bot > p.scroll + list_h then
            p.scroll = sel_bot - list_h + 4
        end
    end
    p.scroll = clamp(p.scroll or 0, 0, p._max_scroll)

    push_clip(list_x, list_y, list_w, list_h)
    local cy = list_y - p.scroll
    local clicked_item = nil

    if #nav_items == 0 then
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_muted)
        local empty_msg = (p.filter == "favorites")
            and "No favorites yet. Click [*] on any effect or algorithm."
            or ("No effects or algorithms match \"" .. tostring(p.query) .. "\".")
        love.graphics.printf(empty_msg, list_x + 4, list_y + 16, row_w - 8, "center")
    else
        for r_idx, r in ipairs(rows) do
            if r.header then
                if cy + hdr_h >= list_y and cy <= list_y + list_h then
                    love.graphics.setFont(f_xs)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print(UI.truncate(f_xs, r.header, math.max(0, row_w - 4)), list_x + 2, cy + 2)
                end
                cy = cy + hdr_h + 3
            else
                local it = r.item
                if cy + row_h >= list_y and cy <= list_y + list_h then
                    local is_sel = (r.nav_idx == p.selected_idx)
                    local hov = UI.in_rect(list_x, cy, row_w, row_h) and UI.active_id == nil
                    if hov then p.selected_idx = r.nav_idx end

                    UI.set_color(is_sel and UI.theme.surface_hi or (hov and UI.theme.surface_hi or UI.theme.surface))
                    love.graphics.rectangle("fill", list_x, cy, row_w, row_h)
                    if is_sel then
                        UI.solid_rect_outline(list_x, cy, row_w, row_h, UI.theme.accent or UI.theme.border_solid)
                    else
                        UI.dotted_rect(list_x, cy, row_w, row_h)
                    end

                    -- Star favorite button on far right
                    local star_w = 24
                    local star_x = list_x + row_w - star_w - 4
                    local star_y = cy + 7
                    local is_fav = Popovers.favorites[it.key] == true
                    local star_clicked = UI.button(
                        "pop_fx_fav_" .. r.section .. "_" .. tostring(r_idx),
                        is_fav and "*" or "-",
                        star_x, star_y, star_w, 24,
                        { ghost = true, active = is_fav, font = f_xs, align = "center", tooltip = is_fav and "Remove Favorite" or "Add Favorite" }
                    )
                    if star_clicked then
                        toggle_favorite(it.key)
                    end

                    -- Badges to left of star
                    local right_cursor = star_x - 5
                    love.graphics.setFont(f_xs)
                    local b_txt = tostring(it.badge or "")
                    if b_txt ~= "" then
                        local bw = f_xs:getWidth(b_txt) + 10
                        local bx = right_cursor - bw
                        local bg_c = (it.badge_kind == "accent") and UI.theme.accent_bg
                            or ((it.badge_kind == "palette") and UI.theme.surface_active or UI.theme.surface_hi)
                        local fg_c = (it.badge_kind == "accent") and (UI.theme.accent or UI.theme.text)
                            or ((it.badge_kind == "muted") and UI.theme.text_muted or UI.theme.text_dim)
                        UI.pill(b_txt, bx, cy + 10, bg_c, fg_c, f_xs)
                        right_cursor = bx - 4
                    end

                    if it.stateful then
                        local st_txt = "Stateful"
                        local sw = f_xs:getWidth(st_txt) + 10
                        local sx = right_cursor - sw
                        UI.pill(st_txt, sx, cy + 10, UI.theme.warn_bg, UI.theme.warn, f_xs)
                        right_cursor = sx - 4
                    end

                    -- Title & subtitle
                    local txt_w = math.max(0, right_cursor - (list_x + 8))
                    love.graphics.setFont(f_xs)
                    UI.set_color(is_sel and UI.theme.text or UI.theme.text)
                    love.graphics.print(UI.truncate(f_xs, it.name, txt_w), list_x + 8, cy + 5)

                    UI.set_color(UI.theme.text_muted)
                    local sub = (it.group == "dither" and ("Dither · " .. tostring(it.category)) or tostring(it.category))
                    if it.description and it.description ~= "" then
                        sub = sub .. " — " .. it.description
                    end
                    love.graphics.print(UI.truncate(f_xs, sub, txt_w), list_x + 8, cy + 21)

                    -- Row click (excluding star button)
                    if hov and UI.pressed and not star_clicked and not UI.in_rect(star_x, star_y, star_w, 24) then
                        clicked_item = it
                    end
                end
                cy = cy + row_h + 4
            end
        end
    end

    pop_clip()
    p.scroll = clamp(draw_scrollbar("pop_fx_list", list_x, list_y, list_w, list_h, p.scroll, total_h), 0, p._max_scroll)

    -- Footer hint
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(UI.truncate(f_xs, "↑↓ select · Enter add · * favorite · Esc close", math.max(0, iw)), px + pad, py + ph - footer_h + 2)

    if clicked_item then
        commit_effect_picker_item(p, clicked_item, dispatch)
    end
end

-- ---------------------------------------------------------------------------
-- Popover 2: In-Place Dither Algorithm Switcher
-- ---------------------------------------------------------------------------

function Popovers.open_algo_picker(anchor, frozen_target, current_algo_id)
    activate_popover({
        kind = "algo_picker",
        anchor = clone_anchor(anchor),
        target = clone_target(frozen_target),
        current_algo_id = current_algo_id,
        query = "",
        category = "All",
        search_input_id = "pop_algo_search",
        _item_count = 53,
    })
end

local function collect_algo_categories(algos)
    local out = { { value = "All", label = "All" } }
    local seen = { All = true }
    -- Preserve canonical order first
    for _, c in ipairs({ "Ordered", "Diffusion", "Signal", "Artistic" }) do
        seen[c] = true
        out[#out + 1] = { value = c, label = c }
    end
    for _, al in ipairs(algos or {}) do
        local c = al.category
        if c and c ~= "" and not seen[c] then
            seen[c] = true
            out[#out + 1] = { value = c, label = c }
        end
    end
    return out
end

local function commit_algo_picker_item(p, al, dispatch)
    if not al or not dispatch then return end
    local res = dispatch("fx.change_algo", {
        target = p.target,
        algorithm = al.id,
    })
    if type(res) == "table" and res.ok == false then
        p.error = tostring(res.error or "Failed to change algorithm")
        return
    end
    Popovers.close()
end

local function draw_algo_picker(p, px, py, pw, ph, state, dispatch)
    local pad = 10
    local iy = py + pad
    local iw = pw - pad * 2
    local f_xs = UI.fonts.xs
    local f_sm = UI.fonts.sm
    local algos = (state and state.catalog and state.catalog.algorithms) or {}

    -- Header
    love.graphics.setFont(f_sm)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(f_sm, "CHANGE ALGORITHM (IN-PLACE)", math.max(0, iw - 26)), px + pad, iy + 1)
    if UI.button("pop_algo_close", "X", px + pw - pad - 22, iy - 1, 22, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Close (Esc)" }) then
        Popovers.close()
        return
    end
    iy = iy + 20

    -- Target breadcrumb
    love.graphics.setFont(f_xs)
    local bc = "Target: " .. tostring((p.target and p.target.breadcrumb) or "Dither Effect")
    if p.current_algo_id and p.current_algo_id ~= "" then
        bc = bc .. "  [" .. tostring(p.current_algo_id) .. "]"
    end
    UI.set_color(UI.theme.accent or UI.theme.text_dim)
    love.graphics.print(UI.truncate(f_xs, bc, iw), px + pad, iy)
    iy = iy + 18

    -- Search box + Clear
    local has_filter = (p.query ~= "" or p.category ~= "All")
    local clear_w = has_filter and 52 or 0
    local sb_w = iw - (clear_w > 0 and (clear_w + 4) or 0)
    UI.text_box("pop_algo_search", p.query, "Search 53 algorithms (bayer, halftone, phosphor…)", px + pad, iy, sb_w, 26)
    if has_filter then
        if UI.button("pop_algo_clear", "Clear", px + pad + sb_w + 4, iy, clear_w, 26, { ghost = true, font = f_xs, align = "center" }) then
            p.query = ""
            p.category = "All"
            p.scroll = 0
            p.selected_idx = 1
            p.error = nil
            UI.focused_input_id = "pop_algo_search"
        end
    end
    iy = iy + 31

    -- Wrapping category chips (dynamically collected, NEVER truncated with `break`)
    local cats = collect_algo_categories(algos)
    local new_cat, cat_h = wrap_chip_row("pop_algo_cat", cats, p.category, px + pad, iy, iw, { h = 20, pad_x = 9 })
    if new_cat and new_cat ~= p.category then
        p.category = new_cat
        p.scroll = 0
        p.selected_idx = 1
        p.error = nil
    end
    iy = iy + cat_h

    -- Inline error banner
    if p.error and p.error ~= "" then
        love.graphics.setFont(f_xs)
        local _, elines = f_xs:getWrap(p.error, iw - 12)
        local eh = math.max(22, #elines * f_xs:getHeight() + 8)
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", px + pad, iy, iw, eh)
        UI.solid_rect_outline(px + pad, iy, iw, eh, UI.theme.danger)
        UI.set_color(UI.theme.danger)
        love.graphics.printf(p.error, px + pad + 6, iy + 4, iw - 12, "left")
        iy = iy + eh + 5
    end

    UI.dotted_hline(px + pad, iy, iw)
    iy = iy + 5

    -- Filter algorithms
    local tokens = tokenize_query(p.query)
    local matched = {}
    for _, al in ipairs(algos) do
        local tags = ALGO_SEARCH_TAGS[al.id] or ""
        if (p.category == "All" or al.category == p.category)
            and matches_tokens(tokens, al.name, al.id, al.category, al.description, al.color_consumer, tags)
        then
            matched[#matched + 1] = al
        end
    end

    p._item_count = #matched
    p.selected_idx = clamp(p.selected_idx or 1, 1, math.max(1, #matched))

    if p._commit_requested then
        p._commit_requested = false
        local sel_al = matched[p.selected_idx]
        if sel_al then
            commit_algo_picker_item(p, sel_al, dispatch)
            return
        end
    end

    local footer_h = 20
    local list_x = px + pad
    local list_y = iy
    local list_w = iw
    local list_h = math.max(24, (py + ph - footer_h - 6) - list_y)
    local row_w = list_w - 9
    local row_h = 42
    local total_h = #matched * (row_h + 4)

    register_scroll("pop_algo_list", list_x, list_y, list_w, list_h, 200, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
    end)

    p._max_scroll = math.max(0, total_h - list_h + 6)
    if p._ensure_visible and #matched > 0 then
        p._ensure_visible = false
        local sel_top = (p.selected_idx - 1) * (row_h + 4)
        local sel_bot = sel_top + row_h
        if sel_top < p.scroll then
            p.scroll = sel_top
        elseif sel_bot > p.scroll + list_h then
            p.scroll = sel_bot - list_h + 4
        end
    end
    p.scroll = clamp(p.scroll or 0, 0, p._max_scroll)

    push_clip(list_x, list_y, list_w, list_h)
    local cy = list_y - p.scroll
    local clicked_al = nil
    local gen_thumb = false

    if #matched == 0 then
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("No algorithms match \"" .. tostring(p.query) .. "\".", list_x + 4, list_y + 16, row_w - 8, "center")
    else
        for idx, al in ipairs(matched) do
            if cy + row_h >= list_y and cy <= list_y + list_h then
                local is_cur = (al.id == p.current_algo_id)
                local is_sel = (idx == p.selected_idx)
                local hov = UI.in_rect(list_x, cy, row_w, row_h) and UI.active_id == nil
                if hov then p.selected_idx = idx end

                UI.set_color(is_sel and UI.theme.surface_hi or (is_cur and UI.theme.surface_active or UI.theme.surface))
                love.graphics.rectangle("fill", list_x, cy, row_w, row_h)
                if is_sel or is_cur then
                    UI.solid_rect_outline(list_x, cy, row_w, row_h, is_cur and (UI.theme.accent or UI.theme.border_solid) or UI.theme.border_solid)
                else
                    UI.dotted_rect(list_x, cy, row_w, row_h)
                end

                -- Optional lazy thumbnail (max 1 per frame)
                local tx = list_x + 6
                local thumb = Popovers.thumb_cache[al.id]
                if thumb == nil and not gen_thumb and state and state.bridge and state.bridge.render_algo_preview then
                    gen_thumb = true
                    thumb = state.bridge:render_algo_preview(al.id, 44, 32) or false
                    Popovers.thumb_cache[al.id] = thumb
                end
                if thumb and thumb ~= false then
                    love.graphics.setColor(1, 1, 1, 1)
                    love.graphics.draw(thumb, tx, cy + 5, 0, 40 / thumb:getWidth(), 32 / thumb:getHeight())
                    tx = tx + 46
                end

                -- Right badges
                local right_c = list_x + row_w - 6
                love.graphics.setFont(f_xs)
                if is_cur then
                    local cur_w = f_xs:getWidth("ACTIVE") + 10
                    UI.pill("ACTIVE", right_c - cur_w, cy + 12, UI.theme.accent_bg, UI.theme.accent or UI.theme.text, f_xs)
                    right_c = right_c - cur_w - 4
                end
                local cbadge = (al.color_consumer == "emission_gradient") and "Gradient"
                    or ((al.color_consumer == "discrete_palette") and "Palette"
                    or ((al.color_consumer == "foreground_background") and "FG/BG" or "RGB"))
                local cbw = f_xs:getWidth(cbadge) + 10
                UI.pill(cbadge, right_c - cbw, cy + 12,
                    cbadge == "Gradient" and UI.theme.accent_bg or UI.theme.surface_hi,
                    cbadge == "Gradient" and (UI.theme.accent or UI.theme.text) or UI.theme.text_dim, f_xs)
                right_c = right_c - cbw - 4

                if STATEFUL_ALGOS[al.id] then
                    local sw = f_xs:getWidth("Stateful") + 10
                    UI.pill("Stateful", right_c - sw, cy + 12, UI.theme.warn_bg, UI.theme.warn, f_xs)
                    right_c = right_c - sw - 4
                end

                local txt_w = math.max(0, right_c - tx)
                UI.set_color(UI.theme.text)
                love.graphics.print(UI.truncate(f_xs, al.name or al.id, txt_w), tx, cy + 6)
                UI.set_color(UI.theme.text_muted)
                local sub = tostring(al.category or "") .. ((al.description and al.description ~= "") and (" — " .. al.description) or "")
                love.graphics.print(UI.truncate(f_xs, sub, txt_w), tx, cy + 22)

                if hov and UI.pressed then
                    clicked_al = al
                end
            end
            cy = cy + row_h + 4
        end
    end

    pop_clip()
    p.scroll = clamp(draw_scrollbar("pop_algo_list", list_x, list_y, list_w, list_h, p.scroll, total_h), 0, p._max_scroll)

    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(UI.truncate(f_xs, string.format("%d/%d algorithms · switches in-place (no duplicate)", #matched, #algos), math.max(0, iw)), px + pad, py + ph - footer_h + 2)

    if clicked_al then
        commit_algo_picker_item(p, clicked_al, dispatch)
    end
end

-- ---------------------------------------------------------------------------
-- Popover 3: Layer Kind Picker (Image Workspace)
-- ---------------------------------------------------------------------------

local VIDEO_LAYER_PICKER_ITEMS = {
    { kind = "adjustment", label = "Adjustment", desc = "Applies effects to all tracks below",             badge = "FX" },
    { kind = "text",       label = "Text",       desc = "Editable title / typography clip",                badge = "TYPE" },
    { kind = "solid",      label = "Solid",      desc = "Flat matte color clip",                           badge = "FILL" },
    { kind = "gradient",   label = "Gradient",   desc = "Linear / radial color gradient clip",             badge = "GRAD" },
    { kind = "shape",      label = "Shape",      desc = "Procedural geometric shape clip",                 badge = "VEC" },
    { kind = "generator",  label = "Generator",   desc = "Procedural pattern / noise / orb clip",           badge = "PROC" },
    { kind = "null",       label = "Null Object", desc = "Invisible transform carrier for parenting clips", badge = "NULL" },
    { kind = "image",      label = "Image",       desc = "Import image file onto timeline",                 badge = "FILE" },
}

function Popovers.open_layer_picker(anchor, state)
    local is_vid = (state and state.workspace_tab == "video")
    activate_popover({
        kind = "layer_picker",
        anchor = clone_anchor(anchor),
        _item_count = is_vid and #VIDEO_LAYER_PICKER_ITEMS or #LAYER_PICKER_ITEMS,
    })
end

local function commit_layer_picker_item(p, item, dispatch)
    if not item or not dispatch then return end
    local res = dispatch("layer.add_kind", item.kind)
    if type(res) == "table" and res.ok == false then
        p.error = tostring(res.error or "Failed to add layer")
        return
    end
    Popovers.close()
end

local function draw_layer_picker(p, px, py, pw, ph, state, dispatch)
    local pad = 10
    local iy = py + pad
    local iw = pw - pad * 2
    local f_xs = UI.fonts.xs
    local f_sm = UI.fonts.sm

    local is_vid = (state and state.workspace_tab == "video")
    local items = is_vid and VIDEO_LAYER_PICKER_ITEMS or LAYER_PICKER_ITEMS

    love.graphics.setFont(f_sm)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(f_sm, is_vid and "ADD LAYER CLIP" or "ADD LAYER", math.max(0, iw - 26)), px + pad, iy + 1)
    if UI.button("pop_lyr_close", "X", px + pw - pad - 22, iy - 1, 22, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Close (Esc)" }) then
        Popovers.close()
        return
    end
    iy = iy + 22

    if p.error and p.error ~= "" then
        love.graphics.setFont(f_xs)
        local _, elines = f_xs:getWrap(p.error, iw - 12)
        local eh = math.max(20, #elines * f_xs:getHeight() + 8)
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", px + pad, iy, iw, eh)
        UI.solid_rect_outline(px + pad, iy, iw, eh, UI.theme.danger)
        UI.set_color(UI.theme.danger)
        love.graphics.printf(p.error, px + pad + 6, iy + 4, iw - 12, "left")
        iy = iy + eh + 5
    end

    UI.dotted_hline(px + pad, iy, iw)
    iy = iy + 6

    p._item_count = #items
    p.selected_idx = clamp(p.selected_idx or 1, 1, #items)

    if p._commit_requested then
        p._commit_requested = false
        commit_layer_picker_item(p, items[p.selected_idx], dispatch)
        return
    end

    local list_x = px + pad
    local list_y = iy
    local list_w = iw
    local list_h = math.max(24, (py + ph - pad) - list_y)
    local row_h = 38
    local total_h = #items * (row_h + 4)
    local need_sb = total_h > list_h
    local row_w = need_sb and (list_w - 9) or list_w

    register_scroll("pop_lyr_list", list_x, list_y, list_w, list_h, 200, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
    end)

    p._max_scroll = math.max(0, total_h - list_h + 4)
    if p._ensure_visible then
        p._ensure_visible = false
        local sel_top = (p.selected_idx - 1) * (row_h + 4)
        local sel_bot = sel_top + row_h
        if sel_top < p.scroll then p.scroll = sel_top
        elseif sel_bot > p.scroll + list_h then p.scroll = sel_bot - list_h + 4 end
    end
    p.scroll = clamp(p.scroll or 0, 0, p._max_scroll)

    push_clip(list_x, list_y, list_w, list_h)
    local cy = list_y - p.scroll
    local clicked = nil

    for idx, item in ipairs(items) do
        if cy + row_h >= list_y and cy <= list_y + list_h then
            local is_sel = (idx == p.selected_idx)
            local hov = UI.in_rect(list_x, cy, row_w, row_h) and UI.active_id == nil
            if hov then p.selected_idx = idx end

            UI.set_color(is_sel and UI.theme.surface_hi or UI.theme.surface)
            love.graphics.rectangle("fill", list_x, cy, row_w, row_h)
            if is_sel then
                UI.solid_rect_outline(list_x, cy, row_w, row_h, UI.theme.accent or UI.theme.border_solid)
            else
                UI.dotted_rect(list_x, cy, row_w, row_h)
            end

            love.graphics.setFont(f_xs)
            local bw = f_xs:getWidth(item.badge) + 10
            UI.pill(item.badge, list_x + row_w - bw - 6, cy + 10, UI.theme.surface_active, UI.theme.text_dim, f_xs)

            local txt_w = math.max(0, row_w - bw - 20)
            UI.set_color(UI.theme.text)
            love.graphics.print(UI.truncate(f_xs, item.label, txt_w), list_x + 8, cy + 5)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(f_xs, item.desc, txt_w), list_x + 8, cy + 21)

            if hov and UI.pressed then
                clicked = item
            end
        end
        cy = cy + row_h + 4
    end

    pop_clip()
    if need_sb then
        p.scroll = clamp(draw_scrollbar("pop_lyr_list", list_x, list_y, list_w, list_h, p.scroll, total_h), 0, p._max_scroll)
    end

    if clicked then
        commit_layer_picker_item(p, clicked, dispatch)
    end
end

-- ---------------------------------------------------------------------------
-- Popover 4: Inline Property Driver Editor (`[f]` Button)
-- ---------------------------------------------------------------------------

function Popovers.open_prop_driver(anchor, prop_spec, state)
    local spec = json.deep_copy(prop_spec or {})
    local fx = find_effect_for_spec(state, spec)
    local existing_ch = find_channel_on_fx(fx, spec.path)
    local period_f = work_period_frames(state)
    local def_scale = default_phase_scale(spec.path)
    local is_deg = tostring(spec.path or ""):lower():find("deg", 1, true) ~= nil

    local d = existing_ch and existing_ch.driver or nil
    local drv_kind = (d and d.kind) or "none"
    local domain = (existing_ch and existing_ch.domain) or default_domain_for_scope(spec.scope)
    local combine = (existing_ch and existing_ch.combine) or default_combine_for_driver(drv_kind ~= "none" and drv_kind or "oscillator")

    local draft = {
        phase_loop = {
            period_frames = (d and d.kind == "phase_loop" and d.period_frames) or period_f,
            signed_cycles = (d and d.kind == "phase_loop" and d.signed_cycles) or 1,
            offset_turns  = (d and d.kind == "phase_loop" and d.offset_turns) or 0.0,
            scale         = (d and d.kind == "phase_loop" and d.scale) or def_scale,
            wrap          = (d and d.kind == "phase_loop") and (d.wrap ~= false) or (not is_deg),
        },
        oscillator = {
            wave          = (d and d.kind == "oscillator" and d.wave) or "sine",
            amplitude     = (d and d.kind == "oscillator" and d.amplitude) or 0.25,
            period_frames = (d and d.kind == "oscillator" and d.period_frames) or period_f,
            cycles        = (d and d.kind == "oscillator" and d.cycles) or 1,
            offset        = (d and d.kind == "oscillator" and d.offset) or 0.0,
            phase_turns   = (d and d.kind == "oscillator" and d.phase_turns) or 0.0,
        },
        linear_drift = {
            velocity_per_sec = (d and d.kind == "linear_drift" and d.velocity_per_sec) or 0.5,
            offset           = (d and d.kind == "linear_drift" and d.offset) or 0.0,
        },
        periodic_noise = {
            period_frames = (d and d.kind == "periodic_noise" and d.period_frames) or period_f,
            amplitude     = (d and d.kind == "periodic_noise" and d.amplitude) or 0.25,
            harmonics     = (d and d.kind == "periodic_noise" and d.harmonics) or 3,
            seed          = (d and d.kind == "periodic_noise" and d.seed) or 42,
            offset        = (d and d.kind == "periodic_noise" and d.offset) or 0.0,
        },
        audio_envelope = {
            band   = (d and d.kind == "audio_envelope" and d.band) or "bass",
            depth  = (d and d.kind == "audio_envelope" and d.depth) or 0.8,
            offset = (d and d.kind == "audio_envelope" and d.offset) or 0.0,
        },
        expression = {
            source        = (d and d.kind == "expression" and d.source) or "base + sin(loop_t * tau) * 0.25",
            period_frames = (d and d.kind == "expression" and d.period_frames) or period_f,
        },
    }

    activate_popover({
        kind = "prop_driver",
        anchor = clone_anchor(anchor),
        spec = spec,
        driver_kind = drv_kind,
        combine = combine,
        domain = domain,
        draft = draft,
        expr_input_id = "pop_drv_expr",
        expr_result = nil,
        _eval_cache = nil,
        _eval_cache_key = nil,
    })
end

local function fetch_prop_eval(p, state, fx)
    local spec = p.spec
    local cur_f = (state and state.status and state.status.current_frame) or 0
    local key = tostring(state_rev(state)) .. ":" .. tostring(cur_f)
    if p._eval_cache_key == key and p._eval_cache then
        return p._eval_cache
    end

    local base_v = finite_or(spec.base, nil)
    if base_v == nil and fx then
        if spec.path == "opacity" then
            base_v = finite_or(fx.opacity, 1.0)
        elseif fx.params and fx.params[spec.path] ~= nil then
            base_v = finite_or(fx.params[spec.path], nil)
        end
    end
    base_v = finite_or(base_v, finite_or(spec.default, 0.0))
    local eval_v = base_v

    if state and state.bridge and state.bridge.animation_command and spec.effect_id then
        local res = state.bridge:animation_command({
            op = "eval_effect_channels",
            comp_id = spec.comp_id,
            clip_id = spec.clip_id,
            scope = spec.scope,
            owner_id = spec.owner_id or 0,
            effect_id = spec.effect_id,
            frame = cur_f,
        })
        if res and res.ok and type(res.channels) == "table" then
            for _, c in ipairs(res.channels) do
                if c.path == spec.path then
                    if is_finite(tonumber(c.base)) then base_v = tonumber(c.base) end
                    if is_finite(tonumber(c.evaluated)) then eval_v = tonumber(c.evaluated) end
                    break
                end
            end
        end
    end

    p._eval_cache_key = key
    p._eval_cache = { base = base_v, evaluated = eval_v, frame = cur_f }
    return p._eval_cache
end

local function build_driver_payload(p)
    local dk = p.driver_kind
    if dk == "none" then return nil end
    local d = p.draft[dk]
    if dk == "phase_loop" then
        return {
            kind = "phase_loop",
            period_frames = int_clamped(d.period_frames, 1, 100000, 150),
            signed_cycles = int_clamped(d.signed_cycles, -64, 64, 1),
            offset_turns = finite_or(d.offset_turns, 0.0),
            scale = finite_or(d.scale, 1.0),
            wrap = (d.wrap ~= false),
        }
    elseif dk == "oscillator" then
        return {
            kind = "oscillator",
            wave = d.wave or "sine",
            period_frames = int_clamped(d.period_frames, 1, 100000, 150),
            cycles = int_clamped(d.cycles, -64, 64, 1),
            amplitude = finite_or(d.amplitude, 0.25),
            offset = finite_or(d.offset, 0.0),
            phase_turns = finite_or(d.phase_turns, 0.0),
        }
    elseif dk == "linear_drift" then
        return {
            kind = "linear_drift",
            velocity_per_sec = finite_or(d.velocity_per_sec, 0.5),
            offset = finite_or(d.offset, 0.0),
        }
    elseif dk == "periodic_noise" then
        return {
            kind = "periodic_noise",
            period_frames = int_clamped(d.period_frames, 1, 100000, 150),
            seed = int_clamped(d.seed, 0, 2147483647, 42),
            amplitude = finite_or(d.amplitude, 0.25),
            offset = finite_or(d.offset, 0.0),
            harmonics = int_clamped(d.harmonics, 1, 8, 3),
        }
    elseif dk == "audio_envelope" then
        return {
            kind = "audio_envelope",
            band = d.band or "bass",
            depth = finite_or(d.depth, 0.8),
            offset = finite_or(d.offset, 0.0),
        }
    elseif dk == "expression" then
        return {
            kind = "expression",
            source = tostring(d.source or "base"),
            period_frames = int_clamped(d.period_frames, 1, 100000, 150),
        }
    end
    return nil
end

local function apply_prop_driver(p, state, dispatch, close_on_ok)
    local spec = p.spec
    local fx = find_effect_for_spec(state, spec)
    local existing_ch = find_channel_on_fx(fx, spec.path)

    if p.driver_kind == "none" then
        local has_keys = existing_ch and existing_ch.keys and #existing_ch.keys > 0
        local has_mods = existing_ch and existing_ch.modifiers and #existing_ch.modifiers > 0
        if not has_keys and not has_mods then
            local res = dispatch("anim.remove_channel", {
                comp_id = spec.comp_id,
                clip_id = spec.clip_id,
                scope = spec.scope,
                owner_id = spec.owner_id or 0,
                effect_id = spec.effect_id,
                path = spec.path,
            })
            if type(res) == "table" and res.ok == false then
                p.error = tostring(res.error or "Failed to clear driver")
                return false
            end
            if close_on_ok then Popovers.close() end
            return true
        end
    end

    local ch = existing_ch and json.deep_copy(existing_ch) or {
        path = spec.path,
        enabled = true,
        ["repeat"] = "none",
        keys = json.array({}),
        modifiers = json.array({}),
    }
    ch.path = spec.path
    ch.enabled = true
    ch.domain = p.domain or default_domain_for_scope(spec.scope)
    ch.combine = p.combine or default_combine_for_driver(p.driver_kind)
    ch["repeat"] = ch["repeat"] or ch.repeat_mode or "none"
    ch.repeat_mode = nil
    ch.orphan_reason = nil
    ch.keys = json.array(ch.keys or {})
    ch.modifiers = json.array(ch.modifiers or {})
    ch.driver = build_driver_payload(p)

    local res = dispatch("anim.set_channel", {
        comp_id = spec.comp_id,
        clip_id = spec.clip_id,
        scope = spec.scope,
        owner_id = spec.owner_id or 0,
        effect_id = spec.effect_id,
        channel = ch,
    })
    p._eval_cache_key = nil
    if type(res) == "table" and res.ok == false then
        p.error = tostring(res.error or "Driver update rejected")
        return false
    end
    p.error = nil
    if close_on_ok then
        Popovers.close()
    end
    return true
end

local function test_and_apply_expression(p, state, dispatch, pt)
    local d = p.draft.expression
    local fps = resolve_sequence_fps(state)
    local dur_pf = int_clamped(d.period_frames, 1, 100000, work_period_frames(state))
    local cur_f = pt.frame or 0
    if state and state.bridge and state.bridge.eval_expression then
        p.expr_result = state.bridge:eval_expression(d.source or "", {
            frame = cur_f,
            time = cur_f / math.max(1, fps),
            local_time = cur_f / math.max(1, fps),
            period = dur_pf / math.max(1, fps),
            loop_t = (cur_f % dur_pf) / dur_pf,
            base = pt.base or 0.0,
            seed = (state.nle and state.nle.project_seed) or 42,
        })
    end
    if p.expr_result and p.expr_result.ok == false then
        p.error = tostring(p.expr_result.error or "Invalid expression")
        return false
    end
    return apply_prop_driver(p, state, dispatch, false)
end

local function draw_prop_driver(p, px, py, pw, ph, state, dispatch)
    local pad = 10
    local iy = py + pad
    local iw = pw - pad * 2
    local f_xs = UI.fonts.xs
    local f_sm = UI.fonts.sm
    local spec = p.spec or {}
    local fx = find_effect_for_spec(state, spec)
    local pt = fetch_prop_eval(p, state, fx)
    local unit = tostring(spec.unit or "")
    local p_min = finite_or(spec.min, 0.0)
    local p_max = finite_or(spec.max, 1.0)
    if p_max <= p_min then p_max = p_min + 1.0 end
    local p_span = math.max(0.1, p_max - p_min)
    local period_f = work_period_frames(state)
    local seq_total = math.max(600, period_f * 2, (state and state.nle and state.nle.total_frames) or 600)

    -- Header: <effect_name> · <label>
    love.graphics.setFont(f_sm)
    UI.set_color(UI.theme.text)
    local hdr = tostring(spec.effect_name or "Effect") .. " · " .. tostring(spec.label or spec.path or "Property")
    love.graphics.print(UI.truncate(f_sm, hdr, iw - 26), px + pad, iy + 1)
    if UI.button("pop_drv_close", "X", px + pw - pad - 22, iy - 1, 22, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Close without applying (Esc)" }) then
        Popovers.close()
        return
    end
    iy = iy + 20

    -- Owner breadcrumb + Base vs Evaluated live readout
    love.graphics.setFont(f_xs)
    if spec.owner_label and spec.owner_label ~= "" then
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(UI.truncate(f_xs, tostring(spec.owner_label) .. " · " .. tostring(spec.path or ""), iw), px + pad, iy)
        iy = iy + 15
    end

    local eval_diff = math.abs((pt.evaluated or 0) - (pt.base or 0)) > 1e-4
    local base_raw = string.format("Base: %.3f%s", pt.base or 0, unit)
    local eval_raw = string.format("Eval @f%d: %.3f%s", math.floor((pt.frame or 0) + 0.5), pt.evaluated or 0, unit)
    local eval_str = UI.truncate(f_xs, eval_raw, math.max(0, math.floor((iw - 16) * 0.56)))
    local ew = f_xs:getWidth(eval_str)
    local base_str = UI.truncate(f_xs, base_raw, math.max(0, iw - 18 - ew))
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", px + pad, iy, iw, 20)
    UI.dotted_rect(px + pad, iy, iw, 20)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print(base_str, px + pad + 6, iy + 3)
    UI.set_color(eval_diff and (UI.theme.accent or UI.theme.kf_active) or UI.theme.text_dim)
    love.graphics.print(eval_str, px + pad + iw - ew - 6, iy + 3)
    iy = iy + 25

    -- Pending Return / Expr commit
    if p._expr_apply_requested then
        p._expr_apply_requested = false
        test_and_apply_expression(p, state, dispatch, pt)
    elseif p._commit_requested then
        p._commit_requested = false
        apply_prop_driver(p, state, dispatch, true)
        return
    end

    -- Footer reserved height (Apply / Remove / Open in Dock)
    local footer_h = 64
    local body_x = px + pad
    local body_y = iy
    local body_w = iw
    local body_h = math.max(24, (py + ph - footer_h - 6) - body_y)

    register_scroll("pop_drv_body", body_x, body_y, body_w, body_h, 200, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
    end)

    push_clip(body_x, body_y, body_w, body_h)
    local sl_w = body_w - 10
    local cy = body_y - (p.scroll or 0)
    local start_cy = cy

    -- Error banner inside scroll
    if p.error and p.error ~= "" then
        love.graphics.setFont(f_xs)
        local _, elines = f_xs:getWrap(p.error, sl_w - 10)
        local eh = math.max(20, #elines * f_xs:getHeight() + 8)
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", body_x, cy, sl_w, eh)
        UI.solid_rect_outline(body_x, cy, sl_w, eh, UI.theme.danger)
        UI.set_color(UI.theme.danger)
        love.graphics.printf(p.error, body_x + 5, cy + 4, sl_w - 10, "left")
        cy = cy + eh + 6
    end

    -- 1. Driver Type chips
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.accent or UI.theme.text_dim)
    love.graphics.print("DRIVER TYPE", body_x, cy)
    cy = cy + 15
    local new_dk, dkh = wrap_chip_row("pop_drv_type", DRIVER_TYPES, p.driver_kind, body_x, cy, sl_w, { h = 20, pad_x = 8 })
    cy = cy + dkh + 2
    if new_dk and new_dk ~= p.driver_kind then
        p.driver_kind = new_dk
        if new_dk ~= "none" then
            p.combine = default_combine_for_driver(new_dk)
        end
        if new_dk == "expression" then
            UI.focused_input_id = "pop_drv_expr"
        elseif UI.focused_input_id == "pop_drv_expr" then
            UI.focused_input_id = nil
        end
        p.error = nil
    end

    -- 2. Combine Mode chips
    if p.driver_kind ~= "none" then
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("COMBINE MODE", body_x, cy)
        cy = cy + 15
        local new_cb, cbh = wrap_chip_row("pop_drv_comb", COMBINE_OPTS, p.combine, body_x, cy, sl_w, { h = 20, pad_x = 8 })
        cy = cy + cbh + 2
        if new_cb then p.combine = new_cb end

        -- 3. Time Domain chips
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("TIME DOMAIN", body_x, cy)
        cy = cy + 15
        local new_dm, dmh = wrap_chip_row("pop_drv_dom", DOMAIN_OPTS, p.domain, body_x, cy, sl_w, { h = 20, pad_x = 8 })
        cy = cy + dmh + 4
        if new_dm then p.domain = new_dm end

        UI.dotted_hline(body_x, cy, sl_w)
        cy = cy + 6

        -- 4. Type-specific parameters
        if p.driver_kind == "phase_loop" then
            local d = p.draft.phase_loop
            local v1, _, h1 = UI.slider("pop_pl_pf", "Period (frames)", d.period_frames, 2, seq_total, body_x, cy, sl_w, { int = true, default = period_f })
            d.period_frames = v1; cy = cy + h1 + 2

            local v2, _, h2 = UI.slider("pop_pl_cyc", "Cycles (signed)", d.signed_cycles, -16, 16, body_x, cy, sl_w, { int = true, default = 1 })
            d.signed_cycles = v2; cy = cy + h2 + 2

            local v3, _, h3 = UI.slider("pop_pl_off", "Offset Turns", d.offset_turns, 0.0, 1.0, body_x, cy, sl_w, { step = 0.005, fmt = "%.3f", default = 0.0 })
            d.offset_turns = v3; cy = cy + h3 + 2

            local v4, _, h4 = UI.slider("pop_pl_sc", "Scale", d.scale, -360.0, 360.0, body_x, cy, sl_w, { fmt = "%.3f", default = 1.0 })
            d.scale = v4; cy = cy + h4 + 2

            local wv, _, hw = UI.toggle("pop_pl_wrap", "Wrap Output [0, Scale)", d.wrap ~= false, body_x, cy, sl_w)
            d.wrap = wv; cy = cy + hw + 2

        elseif p.driver_kind == "oscillator" then
            local d = p.draft.oscillator
            love.graphics.setFont(f_xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print("WAVE", body_x, cy)
            cy = cy + 14
            local nw, wh = wrap_chip_row("pop_osc_w", WAVE_OPTS, d.wave, body_x, cy, sl_w, { h = 19, pad_x = 8 })
            if nw then d.wave = nw end
            cy = cy + wh + 2

            local v1, _, h1 = UI.slider("pop_osc_amp", "Amplitude", d.amplitude, -p_span, p_span, body_x, cy, sl_w, { fmt = "%.3f", default = 0.25 })
            d.amplitude = v1; cy = cy + h1 + 2

            local v2, _, h2 = UI.slider("pop_osc_pf", "Period (frames)", d.period_frames, 2, seq_total, body_x, cy, sl_w, { int = true, default = period_f })
            d.period_frames = v2; cy = cy + h2 + 2

            local v3, _, h3 = UI.slider("pop_osc_cyc", "Cycles", d.cycles, -16, 16, body_x, cy, sl_w, { int = true, default = 1 })
            d.cycles = v3; cy = cy + h3 + 2

            local v4, _, h4 = UI.slider("pop_osc_off", "Offset", d.offset, -p_span, p_span, body_x, cy, sl_w, { fmt = "%.3f", default = 0.0 })
            d.offset = v4; cy = cy + h4 + 2

        elseif p.driver_kind == "linear_drift" then
            local d = p.draft.linear_drift
            local v1, _, h1 = UI.slider("pop_ld_vel", "Velocity / sec", d.velocity_per_sec, -p_span * 2.0, p_span * 2.0, body_x, cy, sl_w, { fmt = "%.3f", suffix = " /s", default = 0.5 })
            d.velocity_per_sec = v1; cy = cy + h1 + 2

            local v2, _, h2 = UI.slider("pop_ld_off", "Offset", d.offset, -p_span, p_span, body_x, cy, sl_w, { fmt = "%.3f", default = 0.0 })
            d.offset = v2; cy = cy + h2 + 2

        elseif p.driver_kind == "periodic_noise" then
            local d = p.draft.periodic_noise
            local v1, _, h1 = UI.slider("pop_pn_pf", "Period (frames)", d.period_frames, 2, seq_total, body_x, cy, sl_w, { int = true, default = period_f })
            d.period_frames = v1; cy = cy + h1 + 2

            local v2, _, h2 = UI.slider("pop_pn_amp", "Amplitude", d.amplitude, -p_span, p_span, body_x, cy, sl_w, { fmt = "%.3f", default = 0.25 })
            d.amplitude = v2; cy = cy + h2 + 2

            local v3, _, h3 = UI.slider("pop_pn_hm", "Harmonics", d.harmonics, 1, 8, body_x, cy, sl_w, { int = true, default = 3 })
            d.harmonics = v3; cy = cy + h3 + 2

            local v4, _, h4 = UI.slider("pop_pn_sd", "Seed", d.seed, 0, 9999, body_x, cy, sl_w, { int = true, default = 42 })
            d.seed = v4; cy = cy + h4 + 2

        elseif p.driver_kind == "audio_envelope" then
            local d = p.draft.audio_envelope
            love.graphics.setFont(f_xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print("AUDIO BAND", body_x, cy)
            cy = cy + 14
            local nb, bh = wrap_chip_row("pop_aud_b", AUDIO_BAND_OPTS, d.band, body_x, cy, sl_w, { h = 19, pad_x = 8 })
            if nb then d.band = nb end
            cy = cy + bh + 2

            local v1, _, h1 = UI.slider("pop_aud_dp", "Depth", d.depth, -p_span * 2.0, p_span * 2.0, body_x, cy, sl_w, { fmt = "%.3f", default = 0.8 })
            d.depth = v1; cy = cy + h1 + 2

            local v2, _, h2 = UI.slider("pop_aud_off", "Offset", d.offset, -p_span, p_span, body_x, cy, sl_w, { fmt = "%.3f", default = 0.0 })
            d.offset = v2; cy = cy + h2 + 2

        elseif p.driver_kind == "expression" then
            local d = p.draft.expression
            love.graphics.setFont(f_xs)
            UI.set_color(UI.theme.kf_active)
            local expr_hdr = "EXPRESSION (base, frame, time, loop_t, tau, sin, cos, noise_periodic)"
            local _, expr_lines = f_xs:getWrap(expr_hdr, math.max(60, sl_w))
            love.graphics.printf(expr_hdr, body_x, cy, math.max(60, sl_w), "left")
            cy = cy + math.max(1, #expr_lines) * (f_xs:getHeight() + 2) + 4
            UI.text_box("pop_drv_expr", d.source, "base + sin(loop_t * tau) * 0.25", body_x, cy, sl_w, 26)
            cy = cy + 31

            local v1, _, h1 = UI.slider("pop_ex_pf", "Period (frames)", d.period_frames, 2, seq_total, body_x, cy, sl_w, { int = true, default = period_f })
            d.period_frames = v1; cy = cy + h1 + 4

            if UI.button("pop_drv_expr_test", "Apply & Test", body_x, cy, 118, 22, { primary = true, font = f_xs, align = "center" }) then
                test_and_apply_expression(p, state, dispatch, pt)
            end
            cy = cy + 27

            if p.expr_result then
                love.graphics.setFont(f_xs)
                UI.set_color(p.expr_result.ok and (UI.theme.accent or UI.theme.text) or UI.theme.danger)
                local msg = p.expr_result.ok
                    and string.format("OK @ f%d -> %.5f", math.floor((pt.frame or 0) + 0.5), tonumber(p.expr_result.value) or 0)
                    or ("Error: " .. tostring(p.expr_result.error))
                local _, ml = f_xs:getWrap(msg, sl_w)
                love.graphics.printf(msg, body_x, cy, sl_w, "left")
                cy = cy + #ml * f_xs:getHeight() + 4
            end
        end
    else
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_muted)
        local none_msg = "Select a driver above (PhaseLoop, Oscillator, PeriodicNoise, AudioEnvelope, Expression) to animate this parameter automatically without leaving the Inspector."
        local _, none_lines = f_xs:getWrap(none_msg, math.max(60, sl_w))
        love.graphics.printf(none_msg, body_x, cy + 4, math.max(60, sl_w), "left")
        cy = cy + 4 + math.max(1, #none_lines) * (f_xs:getHeight() + 2) + 8
    end

    local content_h = cy - start_cy
    pop_clip()

    p._max_scroll = math.max(0, content_h - body_h + 8)
    p.scroll = clamp(p.scroll or 0, 0, p._max_scroll)
    p.scroll = clamp(draw_scrollbar("pop_drv_body", body_x, body_y, body_w, body_h, p.scroll, content_h), 0, p._max_scroll)

    -- Footer actions
    local fy = py + ph - footer_h
    UI.dotted_hline(px + pad, fy, iw)
    fy = fy + 6

    local half_w = math.floor((iw - 6) * 0.5)
    if UI.button("pop_drv_apply", "Apply Driver", px + pad, fy, half_w, 24, { primary = true, font = f_xs, align = "center" }) then
        apply_prop_driver(p, state, dispatch, true)
        return
    end
    if UI.button("pop_drv_remove", "Remove Driver", px + pad + half_w + 6, fy, iw - half_w - 6, 24, { danger = true, font = f_xs, align = "center" }) then
        local prev_kind = p.driver_kind
        p.driver_kind = "none"
        if not apply_prop_driver(p, state, dispatch, true) then
            p.driver_kind = prev_kind
        end
        return
    end
    fy = fy + 28
    if UI.button("pop_drv_dock", "Open in Curves / Drivers Dock", px + pad, fy, iw, 22, { ghost = true, font = f_xs, align = "center" }) then
        local sel_payload = json.deep_copy(spec)
        sel_payload.keep_tab = false
        dispatch("motion.select_property", sel_payload)
        Popovers.close()
        return
    end
end

-- ---------------------------------------------------------------------------
-- Popover 5: Add Animated Property Browser (Keyframes / Curves / Drivers Dock)
-- ---------------------------------------------------------------------------

function Popovers.open_add_anim_prop(anchor, effect_list, state)
    local cur_f = (state and state.status and state.status.current_frame) or 0
    local groups = {}
    local flat = {}

    for _, ef in ipairs(effect_list or {}) do
        local props = nil
        if state and state.bridge and state.bridge.animation_command and ef.effect_id then
            local res = state.bridge:animation_command({
                op = "list_animatable_properties",
                comp_id = ef.comp_id,
                clip_id = ef.clip_id,
                scope = ef.scope,
                owner_id = ef.owner_id or 0,
                effect_id = ef.effect_id,
                frame = cur_f,
            })
            if res and res.ok and type(res.properties) == "table" then
                props = res.properties
            end
        end
        if props and #props > 0 then
            local g = {
                comp_id = ef.comp_id,
                clip_id = ef.clip_id,
                scope = ef.scope,
                owner_id = ef.owner_id or 0,
                effect_id = ef.effect_id,
                owner_label = ef.owner_label or "",
                effect_name = ef.effect_name or "Effect",
                is_source = ef.is_source == true,
                props = {},
            }
            for _, pr in ipairs(props) do
                local item = {
                    comp_id = ef.comp_id,
                    clip_id = ef.clip_id,
                    scope = ef.scope,
                    owner_id = ef.owner_id or 0,
                    effect_id = ef.effect_id,
                    owner_label = ef.owner_label or "",
                    effect_name = ef.effect_name or "Effect",
                    is_source = ef.is_source == true,
                    path = pr.path,
                    label = pr.label or pr.path,
                    group = pr.group or "",
                    unit = pr.unit or "",
                    min = pr.min,
                    max = pr.max,
                    base = pr.base,
                    default = pr.base,
                    evaluated = pr.evaluated,
                    has_channel = pr.has_channel == true,
                    enabled = pr.enabled == true,
                    key_count = tonumber(pr.key_count) or 0,
                    has_driver = pr.has_driver == true,
                }
                g.props[#g.props + 1] = item
                flat[#flat + 1] = item
            end
            groups[#groups + 1] = g
        end
    end

    activate_popover({
        kind = "add_anim_prop",
        anchor = clone_anchor(anchor),
        query = "",
        search_input_id = "pop_anim_prop_search",
        groups = groups,
        flat_items = flat,
        _item_count = #flat,
    })
end

local function make_prop_spec_from_item(item)
    return {
        comp_id = item.comp_id,
        clip_id = item.clip_id,
        scope = item.scope,
        owner_id = item.owner_id or 0,
        effect_id = item.effect_id,
        effect_name = item.effect_name,
        owner_label = item.owner_label,
        path = item.path,
        label = item.label,
        min = item.min,
        max = item.max,
        default = item.base,
        base = item.base,
        unit = item.unit,
    }
end

local function trigger_add_key(p, item, state, dispatch)
    local cur_f = (state and state.status and state.status.current_frame) or 0
    local val = (item.evaluated ~= nil) and item.evaluated or (item.base or 0.0)
    local res = dispatch("anim.toggle_keyframe", {
        comp_id = item.comp_id,
        clip_id = item.clip_id,
        scope = item.scope,
        owner_id = item.owner_id or 0,
        effect_id = item.effect_id,
        path = item.path,
        value = val,
        default = item.base or 0.0,
        frame = cur_f,
    })
    if type(res) == "table" and res.ok == false then
        p.error = tostring(res.error or "Failed to add keyframe")
        return
    end
    local spec = make_prop_spec_from_item(item)
    spec.keep_tab = true
    dispatch("motion.select_property", spec)
    Popovers.close()
end

local function trigger_add_driver(p, item, state, dispatch)
    local spec = make_prop_spec_from_item(item)
    local sel_payload = json.deep_copy(spec)
    sel_payload.keep_tab = true
    dispatch("motion.select_property", sel_payload)
    Popovers.open_prop_driver(p.anchor, spec, state)
end

local function draw_add_anim_prop(p, px, py, pw, ph, state, dispatch)
    local pad = 10
    local iy = py + pad
    local iw = pw - pad * 2
    local f_xs = UI.fonts.xs
    local f_sm = UI.fonts.sm

    love.graphics.setFont(f_sm)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(f_sm, "ADD ANIMATED PROPERTY", math.max(0, iw - 26)), px + pad, iy + 1)
    if UI.button("pop_ap_close", "X", px + pw - pad - 22, iy - 1, 22, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Close (Esc)" }) then
        Popovers.close()
        return
    end
    iy = iy + 22

    -- Search box
    local has_q = (p.query ~= "")
    local clear_w = has_q and 52 or 0
    local sb_w = iw - (clear_w > 0 and (clear_w + 4) or 0)
    UI.text_box("pop_anim_prop_search", p.query, "Search properties (Spread, Bloom, Phase, Opacity…)", px + pad, iy, sb_w, 26)
    if has_q then
        if UI.button("pop_ap_clear", "Clear", px + pad + sb_w + 4, iy, clear_w, 26, { ghost = true, font = f_xs, align = "center" }) then
            p.query = ""
            p.scroll = 0
            p.selected_idx = 1
            UI.focused_input_id = "pop_anim_prop_search"
        end
    end
    iy = iy + 31

    if p.error and p.error ~= "" then
        love.graphics.setFont(f_xs)
        local _, elines = f_xs:getWrap(p.error, iw - 12)
        local eh = math.max(20, #elines * f_xs:getHeight() + 8)
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", px + pad, iy, iw, eh)
        UI.solid_rect_outline(px + pad, iy, iw, eh, UI.theme.danger)
        UI.set_color(UI.theme.danger)
        love.graphics.printf(p.error, px + pad + 6, iy + 4, iw - 12, "left")
        iy = iy + eh + 5
    end

    UI.dotted_hline(px + pad, iy, iw)
    iy = iy + 5

    -- Build filtered grouped rows
    local tokens = tokenize_query(p.query)
    local rows = {}
    local nav_items = {}
    for _, g in ipairs(p.groups or {}) do
        local g_matched = {}
        for _, item in ipairs(g.props or {}) do
            if matches_tokens(tokens, item.label, item.path, item.group, item.effect_name, item.owner_label) then
                g_matched[#g_matched + 1] = item
            end
        end
        if #g_matched > 0 then
            local tag = g.is_source and "[Source]" or ((g.scope == "master" or g.scope == "sequence_master") and "[Master]" or "[Clip]")
            local title = tag .. " " .. ((g.owner_label ~= "" and (g.owner_label .. " · ")) or "") .. tostring(g.effect_name)
            rows[#rows + 1] = { header = title, is_source = g.is_source }
            for _, item in ipairs(g_matched) do
                nav_items[#nav_items + 1] = item
                rows[#rows + 1] = { item = item, nav_idx = #nav_items }
            end
        end
    end

    p._item_count = #nav_items
    p.selected_idx = clamp(p.selected_idx or 1, 1, math.max(1, #nav_items))

    if p._commit_requested then
        p._commit_requested = false
        local sel_item = nav_items[p.selected_idx]
        if sel_item then
            trigger_add_key(p, sel_item, state, dispatch)
            return
        end
    end

    local footer_h = 20
    local list_x = px + pad
    local list_y = iy
    local list_w = iw
    local list_h = math.max(24, (py + ph - footer_h - 6) - list_y)
    local row_w = list_w - 9
    local row_h = 34
    local hdr_h = 20

    local total_h = 0
    local sel_top, sel_bot = nil, nil
    for _, r in ipairs(rows) do
        if r.header then
            total_h = total_h + hdr_h + 3
        else
            if r.nav_idx == p.selected_idx then
                sel_top = total_h
                sel_bot = total_h + row_h
            end
            total_h = total_h + row_h + 4
        end
    end

    register_scroll("pop_ap_list", list_x, list_y, list_w, list_h, 200, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
    end)

    p._max_scroll = math.max(0, total_h - list_h + 6)
    if p._ensure_visible and sel_top then
        p._ensure_visible = false
        if sel_top < p.scroll then p.scroll = sel_top
        elseif sel_bot > p.scroll + list_h then p.scroll = sel_bot - list_h + 4 end
    end
    p.scroll = clamp(p.scroll or 0, 0, p._max_scroll)

    push_clip(list_x, list_y, list_w, list_h)
    local cy = list_y - p.scroll
    local pending_key_item = nil
    local pending_drv_item = nil

    if #nav_items == 0 then
        love.graphics.setFont(f_xs)
        UI.set_color(UI.theme.text_muted)
        local empty_msg = (#(p.flat_items or {}) == 0)
            and "No animatable effects found on this target. Add an effect first via + Add Effect…."
            or ("No properties match \"" .. tostring(p.query) .. "\".")
        love.graphics.printf(empty_msg, list_x + 6, list_y + 18, row_w - 12, "center")
    else
        for r_idx, r in ipairs(rows) do
            if r.header then
                if cy + hdr_h >= list_y and cy <= list_y + list_h then
                    love.graphics.setFont(f_xs)
                    UI.set_color(r.is_source and (UI.theme.accent or UI.theme.text) or UI.theme.text_dim)
                    love.graphics.print(UI.truncate(f_xs, r.header, row_w), list_x + 2, cy + 3)
                end
                cy = cy + hdr_h + 3
            else
                local it = r.item
                if cy + row_h >= list_y and cy <= list_y + list_h then
                    local is_sel = (r.nav_idx == p.selected_idx)
                    local hov = UI.in_rect(list_x, cy, row_w, row_h) and UI.active_id == nil
                    if hov then p.selected_idx = r.nav_idx end

                    UI.set_color(is_sel and UI.theme.surface_hi or UI.theme.surface)
                    love.graphics.rectangle("fill", list_x, cy, row_w, row_h)
                    if is_sel then
                        UI.solid_rect_outline(list_x, cy, row_w, row_h, UI.theme.accent or UI.theme.border_solid)
                    else
                        UI.dotted_rect(list_x, cy, row_w, row_h)
                    end

                    -- Action buttons on right: [+ Key] and [+ Driver]
                    local drv_w = 72
                    local key_w = 50
                    local drv_x = list_x + row_w - drv_w - 4
                    local key_x = drv_x - key_w - 4
                    local by = cy + 6

                    if UI.button("pop_ap_key_" .. r_idx, "+ Key", key_x, by, key_w, 22, { ghost = true, font = f_xs, align = "center", tooltip = "Add keyframe at playhead" }) then
                        pending_key_item = it
                    end
                    if UI.button("pop_ap_drv_" .. r_idx, "+ Driver", drv_x, by, drv_w, 22, { ghost = true, active = it.has_driver, font = f_xs, align = "center", tooltip = "Attach or edit driver" }) then
                        pending_drv_item = it
                    end

                    -- Label & status
                    local txt_w = math.max(0, key_x - (list_x + 8) - 4)
                    love.graphics.setFont(f_xs)
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(f_xs, it.label, txt_w), list_x + 8, cy + 4)

                    local meta = string.format("%.2f%s", tonumber(it.evaluated or it.base) or 0, it.unit or "")
                    if it.key_count > 0 then meta = meta .. string.format(" · ◆%d", it.key_count) end
                    if it.has_driver then meta = meta .. " · f" end
                    if it.group ~= "" then meta = it.group .. " · " .. meta end
                    UI.set_color((it.key_count > 0 or it.has_driver) and UI.theme.kf_active or UI.theme.text_muted)
                    love.graphics.print(UI.truncate(f_xs, meta, txt_w), list_x + 8, cy + 19)
                end
                cy = cy + row_h + 4
            end
        end
    end

    pop_clip()
    p.scroll = clamp(draw_scrollbar("pop_ap_list", list_x, list_y, list_w, list_h, p.scroll, total_h), 0, p._max_scroll)

    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(UI.truncate(f_xs, string.format("%d eligible properties · Enter adds keyframe", #nav_items), math.max(0, iw)), px + pad, py + ph - footer_h + 2)

    if pending_key_item then
        trigger_add_key(p, pending_key_item, state, dispatch)
    elseif pending_drv_item then
        trigger_add_driver(p, pending_drv_item, state, dispatch)
    end
end

-- ---------------------------------------------------------------------------
-- Popover 6: Compact Image -> Video Handoff Dialog
-- ---------------------------------------------------------------------------

local HANDOFF_MODES = {
    {
        id = "editable",
        label = "Linked Editable Composition (Recommended)",
        desc  = "Live link to this artwork. Layers & effects stay editable and sync on timeline.",
    },
    {
        id = "original",
        label = "Original Source Media",
        desc  = "Inserts raw unedited source image/video without Image workspace layers.",
    },
    {
        id = "snapshot",
        label = "Rendered Snapshot (Flattened)",
        desc  = "Bakes the current look into a standalone frozen clip; future edits stay separate.",
    },
}

function Popovers.open_handoff_dialog(initial_intent, state)
    local intent = (initial_intent == "animate") and "animate" or "send"
    local nle = state and state.nle
    local comp_id = nle and nle.active_comp_id or ""
    local comp_name = (nle and nle.image_doc and nle.image_doc.name) or (nle and nle.title) or "Active Artwork"

    -- Collect video tracks
    local tracks = {}
    local existing_clip = nil
    for ti, tr in ipairs((nle and nle.tracks) or {}) do
        local is_audio = (tr.kind == "audio" or tr.kind == "Audio")
        if not is_audio then
            tracks[#tracks + 1] = {
                value = ti - 1,
                label = (tr.name and tr.name ~= "") and tr.name or ("V" .. tostring(#tracks + 1)),
            }
        end
        if comp_id ~= "" and not existing_clip then
            for _, cl in ipairs(tr.clips or {}) do
                if cl.source_comp_id == comp_id then
                    existing_clip = {
                        clip_id = cl.id,
                        track_idx = ti - 1,
                        track_name = (tr.name and tr.name ~= "") and tr.name or ("V" .. tostring(ti)),
                        timeline_start = cl.timeline_start or 0,
                    }
                    break
                end
            end
        end
    end
    if #tracks == 0 then
        tracks[1] = { value = 0, label = "V1" }
    end

    local default_sec = (intent == "animate")
        and ((state and state.prefs and state.prefs.animation and state.prefs.animation.default_loop_seconds) or 5.0)
        or ((state and state.prefs and state.prefs.editor and state.prefs.editor.default_still_seconds) or 5.0)

    local default_dest = (intent == "animate" and existing_clip ~= nil) and "reveal"
        or ((intent == "animate") and "playhead" or "append")

    activate_popover({
        kind = "handoff",
        anchor = { centered = true },
        is_modal = true,
        intent = intent,
        comp_id = comp_id,
        comp_name = comp_name,
        source_mode = "editable",
        duration_sec = clamp(tonumber(default_sec) or 5.0, 0.5, 30.0),
        track_idx = tracks[1].value,
        tracks = tracks,
        destination = default_dest, -- "playhead" | "append" | "reveal"
        existing_clip = existing_clip,
    })
end

local function commit_handoff(p, state, dispatch)
    local fps = resolve_sequence_fps(state)
    local dur_frames = math.max(1, math.floor((p.duration_sec or 5.0) * fps + 0.5))
    local res = dispatch("comp.handoff_execute", {
        intent = p.intent,
        comp_id = p.comp_id,
        source_mode = p.source_mode,
        mode = p.source_mode,
        destination = p.destination,
        track_idx = p.track_idx or 0,
        duration_seconds = p.duration_sec,
        duration_frames = dur_frames,
        fps = fps,
        existing_clip_id = p.existing_clip and p.existing_clip.clip_id or nil,
        open_animation_dock = (p.intent == "animate"),
    })
    if type(res) == "table" and res.ok == false then
        p.error = tostring(res.error or "Handoff failed")
        return
    end
    Popovers.close()
end

local function draw_handoff_dialog(p, px, py, pw, ph, state, dispatch)
    local pad = 12
    local iy = py + pad
    local iw = pw - pad * 2
    local f_xs = UI.fonts.xs
    local f_sm = UI.fonts.sm
    local fps = resolve_sequence_fps(state)
    local dur_frames = math.max(1, math.floor((p.duration_sec or 5.0) * fps + 0.5))
    local cur_f = (state and state.status and state.status.current_frame) or 0

    -- Header
    love.graphics.setFont(f_sm)
    UI.set_color(UI.theme.text)
    local title = (p.intent == "animate") and "ANIMATE ARTWORK IN VIDEO" or "SEND ARTWORK TO VIDEO TIMELINE"
    love.graphics.print(UI.truncate(f_sm, title, iw - 26), px + pad, iy + 1)
    if UI.button("pop_ho_close", "X", px + pw - pad - 22, iy - 1, 22, 20, { ghost = true, font = f_xs, align = "center", tooltip = "Cancel (Esc)" }) then
        Popovers.close()
        return
    end
    iy = iy + 20

    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.accent or UI.theme.text_dim)
    love.graphics.print(UI.truncate(f_xs, "Source: " .. tostring(p.comp_name) .. string.format("  ·  Sequence %.2f fps", fps), iw), px + pad, iy)
    iy = iy + 18
    UI.dotted_hline(px + pad, iy, iw)
    iy = iy + 6

    if p._commit_requested then
        p._commit_requested = false
        commit_handoff(p, state, dispatch)
        return
    end

    local footer_h = 44
    local body_x = px + pad
    local body_y = iy
    local body_w = iw
    local body_h = math.max(24, (py + ph - footer_h - 6) - body_y)

    register_scroll("pop_ho_body", body_x, body_y, body_w, body_h, 200, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
    end)

    push_clip(body_x, body_y, body_w, body_h)
    local cy = body_y - (p.scroll or 0)
    local start_cy = cy
    local cw = body_w - 8

    if p.error and p.error ~= "" then
        love.graphics.setFont(f_xs)
        local _, elines = f_xs:getWrap(p.error, cw - 12)
        local eh = math.max(20, #elines * f_xs:getHeight() + 8)
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", body_x, cy, cw, eh)
        UI.solid_rect_outline(body_x, cy, cw, eh, UI.theme.danger)
        UI.set_color(UI.theme.danger)
        love.graphics.printf(p.error, body_x + 6, cy + 4, cw - 12, "left")
        cy = cy + eh + 6
    end

    -- 1. Insert Mode Cards
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print("INSERT MODE", body_x, cy)
    cy = cy + 15

    for _, m in ipairs(HANDOFF_MODES) do
        local is_sel = (p.source_mode == m.id)
        local card_h = 40
        local hov = UI.in_rect(body_x, cy, cw, card_h) and UI.active_id == nil
        UI.set_color(is_sel and UI.theme.surface_hi or (hov and UI.theme.surface_hi or UI.theme.surface))
        love.graphics.rectangle("fill", body_x, cy, cw, card_h)
        if is_sel then
            UI.solid_rect_outline(body_x, cy, cw, card_h, UI.theme.accent or UI.theme.border_solid)
        else
            UI.dotted_rect(body_x, cy, cw, card_h)
        end

        local ind = is_sel and "[*]" or "[ ]"
        love.graphics.setFont(f_xs)
        UI.set_color(is_sel and (UI.theme.accent or UI.theme.text) or UI.theme.text)
        love.graphics.print(UI.truncate(f_xs, ind .. " " .. m.label, cw - 12), body_x + 6, cy + 5)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(UI.truncate(f_xs, m.desc, cw - 14), body_x + 8, cy + 21)

        if hov and UI.pressed then
            p.source_mode = m.id
        end
        cy = cy + card_h + 4
    end
    cy = cy + 4

    -- 2. Timing (FPS + Duration chips + Slider) & Destination Track
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print(UI.truncate(f_xs, string.format("TIMING  (%.2f fps · %d frames)", fps, dur_frames), math.max(0, cw)), body_x, cy)
    cy = cy + 16

    local dur_chips = {
        { value = 3.0,  label = "3s (" .. tostring(math.floor(3.0 * fps + 0.5)) .. "f)" },
        { value = 5.0,  label = "5s (" .. tostring(math.floor(5.0 * fps + 0.5)) .. "f)" },
        { value = 10.0, label = "10s (" .. tostring(math.floor(10.0 * fps + 0.5)) .. "f)" },
    }
    local active_dur_chip = nil
    for _, dc in ipairs(dur_chips) do
        if math.abs((p.duration_sec or 5.0) - dc.value) < 0.05 then
            active_dur_chip = dc.value
        end
    end
    local nd, dh = wrap_chip_row("pop_ho_durc", dur_chips, active_dur_chip, body_x, cy, cw, { h = 20, pad_x = 10 })
    if nd then p.duration_sec = nd end
    cy = cy + dh

    local dv, _, sh = UI.slider("pop_ho_durs", "Duration", p.duration_sec, 0.5, 30.0, body_x, cy, cw, {
        step = 0.25,
        fmt = "%.2f",
        suffix = string.format("s (%df)", dur_frames),
        default = 5.0,
    })
    p.duration_sec = dv
    cy = cy + sh + 4

    -- Track selector
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print("DESTINATION TRACK", body_x, cy)
    cy = cy + 15
    local nt, th = wrap_chip_row("pop_ho_trk", p.tracks, p.track_idx, body_x, cy, cw, { h = 20, pad_x = 10 })
    if nt ~= nil then p.track_idx = nt end
    cy = cy + th + 4

    -- 3. Destination placement
    love.graphics.setFont(f_xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print("PLACEMENT", body_x, cy)
    cy = cy + 15

    local dest_opts = {
        { value = "playhead", label = string.format("Insert at Playhead (f%d)", math.floor(cur_f + 0.5)) },
        { value = "append",   label = "Append to Track End" },
    }
    if p.existing_clip then
        dest_opts[#dest_opts + 1] = {
            value = "reveal",
            label = string.format("Reveal Existing Linked Clip (%s @ f%d)", p.existing_clip.track_name, math.floor((p.existing_clip.timeline_start or 0) + 0.5)),
        }
    end
    local ndest, desth = wrap_chip_row("pop_ho_dest", dest_opts, p.destination, body_x, cy, cw, { h = 22, pad_x = 10 })
    if ndest then p.destination = ndest end
    cy = cy + desth + 4

    local content_h = cy - start_cy
    pop_clip()

    p._max_scroll = math.max(0, content_h - body_h + 8)
    p.scroll = clamp(p.scroll or 0, 0, p._max_scroll)
    if p._max_scroll > 0 then
        p.scroll = clamp(draw_scrollbar("pop_ho_body", body_x, body_y, body_w, body_h, p.scroll, content_h), 0, p._max_scroll)
    end

    -- Footer CTA row
    local fy = py + ph - footer_h
    UI.dotted_hline(px + pad, fy, iw)
    fy = fy + 8

    local cancel_w = 88
    local cta_lbl = (p.intent == "animate") and "Animate in Video" or "Add to Video"
    if UI.button("pop_ho_cancel", "Cancel", px + pad, fy, cancel_w, 26, { ghost = true, font = f_xs, align = "center" }) then
        Popovers.close()
        return
    end
    if UI.button("pop_ho_commit", cta_lbl, px + pad + cancel_w + 8, fy, iw - cancel_w - 8, 26, { primary = true, font = f_sm, align = "center" }) then
        commit_handoff(p, state, dispatch)
        return
    end
end

-- ---------------------------------------------------------------------------
-- Top-Level Draw & Event Handlers
-- ---------------------------------------------------------------------------

local function desired_size(p)
    if p.kind == "effect_picker" then
        return 400, 470
    elseif p.kind == "algo_picker" then
        return 410, 460
    elseif p.kind == "layer_picker" then
        return 340, 430
    elseif p.kind == "prop_driver" then
        return 370, 460
    elseif p.kind == "add_anim_prop" then
        return 400, 440
    elseif p.kind == "handoff" then
        return 468, 460
    end
    return 360, 400
end

function Popovers.draw(W, H, state, dispatch)
    local p = Popovers.active
    if not p then return false end

    local dw, dh = desired_size(p)
    local px, py, pw, ph = Popovers.place_rect(p.anchor, dw, dh, W, H)
    p._rect = { x = px, y = py, w = pw, h = ph }

    -- Guard opening frame so the mouse press/release that opened the popover never immediately dismisses or commits!
    local saved_p, saved_d, saved_r
    if p._opened_with_mouse then
        p._opened_with_mouse = false
        saved_p, saved_d, saved_r = UI.pressed, UI.down, UI.released
        UI.pressed, UI.down, UI.released = false, false, false
    end

    -- Backdrop dim (centered modals) or crisp drop shadow (anchored popovers)
    if p.is_modal then
        love.graphics.setColor(0, 0, 0, 0.56)
        love.graphics.rectangle("fill", 0, 0, W, H)
    else
        love.graphics.setColor(0, 0, 0, 0.42)
        love.graphics.rectangle("fill", px + 5, py + 6, pw, ph)
    end

    -- Panel body & crisp architectural 1px border
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", px, py, pw, ph)
    UI.solid_rect_outline(px, py, pw, ph, UI.theme.border_solid)

    -- Register catch-all high-z scroll region on full popover so background panels never receive wheel events
    register_scroll("popover_shell_" .. tostring(p.kind), px, py, pw, ph, 199, function(dy)
        p.scroll = clamp((p.scroll or 0) - dy * 36, 0, p._max_scroll or 0)
    end)

    -- Click outside popover rect closes WITHOUT document mutation and consumes the click
    if UI.pressed and not UI.in_rect(px, py, pw, ph) then
        Popovers.close()
        UI.pressed = false
        UI.down = false
        UI.released = false
        UI.active_id = nil
        return true
    end

    -- Dispatch to active popover body
    if p.kind == "effect_picker" then
        draw_effect_picker(p, px, py, pw, ph, state, dispatch)
    elseif p.kind == "algo_picker" then
        draw_algo_picker(p, px, py, pw, ph, state, dispatch)
    elseif p.kind == "layer_picker" then
        draw_layer_picker(p, px, py, pw, ph, state, dispatch)
    elseif p.kind == "prop_driver" then
        draw_prop_driver(p, px, py, pw, ph, state, dispatch)
    elseif p.kind == "add_anim_prop" then
        draw_add_anim_prop(p, px, py, pw, ph, state, dispatch)
    elseif p.kind == "handoff" then
        draw_handoff_dialog(p, px, py, pw, ph, state, dispatch)
    end

    if saved_p ~= nil then
        UI.pressed, UI.down, UI.released = saved_p, saved_d, saved_r
    end

    return true
end

function Popovers.on_wheel(dy)
    local p = Popovers.active
    if not p then return false end
    p.scroll = clamp((p.scroll or 0) - (tonumber(dy) or 0) * 36, 0, p._max_scroll or 0)
    return true
end

function Popovers.handle_text(t)
    local p = Popovers.active
    if not p then return false end

    if p.kind == "prop_driver" and p.driver_kind == "expression" and UI.focused_input_id == "pop_drv_expr" then
        p.draft.expression.source = text_insert("pop_drv_expr", p.draft.expression.source, t)
        p.error = nil
        return true
    end

    if p.search_input_id then
        UI.focused_input_id = p.search_input_id
        p.query = text_insert(p.search_input_id, p.query, t)
        p.scroll = 0
        p.selected_idx = 1
        p.error = nil
        return true
    end

    return true
end

function Popovers.handle_key(key)
    local p = Popovers.active
    if not p then return false end

    if key == "escape" then
        Popovers.close()
        return true
    end

    -- List navigation for pickers
    local is_list = (p.kind == "effect_picker" or p.kind == "algo_picker" or p.kind == "layer_picker" or p.kind == "add_anim_prop")
    if is_list and key == "up" then
        local n = math.max(1, p._item_count or 1)
        p.selected_idx = clamp((p.selected_idx or 1) - 1, 1, n)
        p._ensure_visible = true
        return true
    elseif is_list and key == "down" then
        local n = math.max(1, p._item_count or 1)
        p.selected_idx = clamp((p.selected_idx or 1) + 1, 1, n)
        p._ensure_visible = true
        return true
    end

    -- Expression text box editing
    if p.kind == "prop_driver" and p.driver_kind == "expression" and UI.focused_input_id == "pop_drv_expr" then
        local new_txt, handled, submitted, cancelled = text_key("pop_drv_expr", p.draft.expression.source, key)
        if cancelled then
            Popovers.close()
            return true
        end
        if new_txt ~= p.draft.expression.source then
            p.draft.expression.source = new_txt
            p.error = nil
        end
        if submitted then
            p._expr_apply_requested = true
            return true
        end
        if handled then return true end
    end

    -- Search box editing
    if p.search_input_id and UI.focused_input_id == p.search_input_id then
        local new_q, handled, submitted, cancelled = text_key(p.search_input_id, p.query, key)
        if cancelled then
            Popovers.close()
            return true
        end
        if new_q ~= p.query then
            p.query = new_q
            p.scroll = 0
            p.selected_idx = 1
            p.error = nil
        end
        if submitted then
            p._commit_requested = true
            return true
        end
        if handled then return true end
    end

    if key == "return" or key == "kpenter" then
        p._commit_requested = true
        return true
    end

    -- Block all background shortcuts while any popover is open
    return true
end

return Popovers
