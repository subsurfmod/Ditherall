-- Unified Searchable Library Browser: All | FX (31) | Dither (53) | Presets (27) | Motion (13)
-- Enforces UX-02..07, UX-34, UX-44, UX-45:
--   * Independent per-workspace browse state (`Library.views[workspace_tab]`)
--   * Global "All" search by default with rich purpose tags, result count banner & [Clear Filters]
--   * Persistent explicit target header (`ADD TO: <breadcrumb>` or amber warning + disabled commits)
--   * Wrapping algorithm categories dynamically derived from `state.catalog.algorithms`
--   * Non-mutating single-click selection with description/compatibility detail bar; double-click or explicit button commits ONE item
--   * Consistent Preset semantics: explicit [Append] and [Replace] (with inline confirmation when stack non-empty)
--   * Nested clips (`UI.push_clip`/`UI.pop_clip`), visible scroll region (`lib_list`), draggable scrollbar & UTF-8 text editing
local UI = require("lib.ui")

local Library = {}

local function make_view()
    return {
        tab = "all",          -- "all" | "effects" | "dither" | "presets" | "motion"
        query = "",
        category = "All",
        scroll = 0,
        selected = nil,       -- canonical item key (non-mutating preview selection)
        _max_scroll = 0,
        _confirm_replace = nil, -- preset_id awaiting replace confirmation when stack non-empty
    }
end

Library.views = {
    image = make_view(),
    video = make_view(),
}
Library._active_ws = "image"
Library.thumb_cache = {}
Library._gen_this_frame = false
Library._last_row_key = nil
Library._last_row_time = 0

local function get_view(ws)
    local k = (ws == "video") and "video" or ((ws == "image") and "image" or (ws or Library._active_ws or "image"))
    if not Library.views[k] then
        Library.views[k] = make_view()
    end
    return Library.views[k], k
end

-- Rich natural-language purpose tags for canonical Effects (31), Dither Algorithms (53), and Motion Recipes
local EFFECT_SEARCH_TAGS = {
    Dither              = "dither container quantize palette halftone matrix ordered diffusion",
    SpectralPhosphor    = "phosphor glow crt moving scanlines neon wave carrier emission gradient bloom",
    Bloom               = "glow halo bloom soft light neon highlight glare halation",
    ColorGrade          = "color grade exposure contrast saturation temperature tint curves tone",
    Pixelate            = "pixelate mosaic retro 8bit blocky resolution downsample",
    CrtScanlines        = "crt moving scanlines television tv phosphor mask barrel curvature analog color bleed",
    ChromaticAberration = "chromatic aberration rgb split lens fringe analog color bleed prism",
    GlitchSlice         = "glitch slice tear digital corrupt databend shift",
    AdvancedGlitch      = "glitch cyberpunk signal injection macroblock datamosh overload blackout disintegrate reveal hud corrupt fragment packet loss static desync spectral bit damage raster",
    ElectronicMaterial  = "electronic material spectral orb seamless loop gabor noise raster weave moire deflection silhouette rescan crt display hdr",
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
    VoronoiStipple      = "voronoi stipple dots mosaic cell halftone pointillism printer dots",
    PixelSort           = "pixel sort sorting streaks smear glitch waterfall",
    JpegDct             = "jpeg dct 8x8 blocks compression macroblock artifact glitch",
    BitPlaneXor         = "bit plane xor bitwise fractal math binary glitch",
    ReactionDiffusion   = "reaction diffusion turing coral fingerprint organic generative stateful",
    Datamosh            = "datamosh optical smear motion vector melt video feedback stateful",
    SlitScan            = "slit scan time displace temporal warp delay video stateful",
    VideoFeedback       = "video feedback tunnel echo trail infinity mirror stateful",
    RgbTimeSplit        = "rgb time split color channel delay ghost echo trail stateful analog color bleed",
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
    VoronoiStipple           = "voronoi stipple dots pointillism print mosaic cell printer dots",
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

local function build_effect_categories(schemas)
    local out = { "All" }
    local seen = { All = true }
    local preferred = { "Signal & Glitch", "Signal", "Glitch", "Distort", "Analog", "Color", "Stylize", "Temporal" }
    local present = {}
    for _, sc in ipairs(schemas or {}) do
        if sc.category and sc.category ~= "" then
            present[sc.category] = true
        end
    end
    for _, c in ipairs(preferred) do
        if present[c] and not seen[c] then
            seen[c] = true
            out[#out + 1] = c
        end
    end
    for _, sc in ipairs(schemas or {}) do
        local c = sc.category
        if c and c ~= "" and not seen[c] then
            seen[c] = true
            out[#out + 1] = c
        end
    end
    return out
end

local function build_algo_categories(algos)
    local out = { "All" }
    local seen = { All = true }
    -- Preserve canonical ordering first, then include every discovered category dynamically
    local preferred = { "Ordered", "Diffusion", "Signal", "Artistic" }
    local present = {}
    for _, al in ipairs(algos or {}) do
        if al.category and al.category ~= "" then
            present[al.category] = true
        end
    end
    for _, c in ipairs(preferred) do
        if present[c] and not seen[c] then
            seen[c] = true
            out[#out + 1] = c
        end
    end
    for _, al in ipairs(algos or {}) do
        local c = al.category
        if c and c ~= "" and not seen[c] then
            seen[c] = true
            out[#out + 1] = c
        end
    end
    return out
end

local function resolve_target_for_library(state, explicit_target)
    if type(explicit_target) == "table" then return explicit_target end
    if state and type(state.resolve_fx_target) == "function" then
        return state.resolve_fx_target()
    end
    return { valid = false, warning = "Select a layer, clip, or Master FX target." }
end

local function build_items(view, state)
    local items = {}
    local tokens = tokenize_query(view.query)
    local cat = (state and state.catalog) or {}

    -- 1. Effects (31+)
    if view.tab == "all" or view.tab == "effects" then
        for _, sc in ipairs(cat.effect_schemas or {}) do
            local pass_cat = (view.tab ~= "effects") or (view.category == "All") or (sc.category == view.category)
            local is_container = (sc.kind == "Dither")
            local tags = EFFECT_SEARCH_TAGS[sc.kind] or ""
            local name = is_container and "Dither Engine (Container)" or (sc.label or sc.kind)
            local stateful = (sc.supports_history == true)
                or sc.kind == "Datamosh" or sc.kind == "SlitScan"
                or sc.kind == "VideoFeedback" or sc.kind == "RgbTimeSplit" or sc.kind == "FrameHold"
            if pass_cat and matches_tokens(tokens, name, sc.kind, sc.category, sc.description, tags, "effect fx") then
                items[#items + 1] = {
                    key = "fx:" .. tostring(sc.kind),
                    group = "effects",
                    kind = sc.kind,
                    name = name,
                    badge = is_container and "Container" or (sc.category or "FX"),
                    sub = (sc.category or "FX") .. (stateful and " · Stateful" or ""),
                    desc = sc.description or ("Adds a " .. tostring(sc.label or sc.kind) .. " effect pass to the active FX stack."),
                    compat = stateful and "Temporal/Stateful FX (video/sequence history)" or "Works on Image layers, Video clips, Tracks & Master FX",
                    stateful = stateful,
                    raw = sc,
                }
            end
        end
    end

    -- 2. Dither Algorithms (53)
    if view.tab == "all" or view.tab == "dither" then
        for _, al in ipairs(cat.algorithms or {}) do
            local pass_cat = (view.tab ~= "dither") or (view.category == "All") or (al.category == view.category)
            local tags = ALGO_SEARCH_TAGS[al.id] or ""
            local cbadge = (al.color_consumer == "emission_gradient") and "Gradient"
                or ((al.color_consumer == "discrete_palette") and "Palette"
                or ((al.color_consumer == "foreground_background") and "FG/BG" or (al.category or "RGB")))
            if pass_cat and matches_tokens(tokens, al.name, al.id, al.category, al.description, cbadge, tags, "dither algorithm") then
                local stateful = STATEFUL_ALGOS[al.id] == true
                local compat_s = (al.color_consumer == "emission_gradient") and "Uses Emission Gradient (no discrete palette)"
                    or ((al.color_consumer == "discrete_palette") and "Uses Discrete Color Palette"
                    or "Direct RGB / Signal processor")
                if stateful then compat_s = compat_s .. " · Stateful" end
                items[#items + 1] = {
                    key = "dither:" .. tostring(al.id),
                    group = "dither",
                    kind = "Dither",
                    algo_id = al.id,
                    name = al.name or al.id,
                    badge = cbadge,
                    sub = tostring(al.category or "Dither") .. " · " .. cbadge,
                    desc = al.description or ("Adds a Dither pass pre-configured with " .. tostring(al.name or al.id) .. "."),
                    compat = compat_s,
                    stateful = stateful,
                    raw = al,
                }
            end
        end
    end

    -- 3. Presets (27)
    if view.tab == "all" or view.tab == "presets" then
        for _, pr in ipairs((state and state.presets_v2) or {}) do
            local st_n = pr.stages and #pr.stages or 0
            local stage_tags = ""
            local stage_names = {}
            if pr.stages then
                local parts = {}
                for _, stg in ipairs(pr.stages) do
                    local k = (stg.layer and stg.layer.kind) or stg.kind
                    local nm = (stg.layer and stg.layer.name) or k
                    if nm and nm ~= "" then
                        stage_names[#stage_names + 1] = tostring(nm)
                        parts[#parts + 1] = tostring(nm)
                    end
                    if k then
                        parts[#parts + 1] = tostring(k)
                        if EFFECT_SEARCH_TAGS[k] then parts[#parts + 1] = EFFECT_SEARCH_TAGS[k] end
                    end
                    local alg = stg.layer and stg.layer.dither_config and stg.layer.dither_config.dither and stg.layer.dither_config.dither.algorithm
                    if alg then
                        parts[#parts + 1] = tostring(alg)
                        if ALGO_SEARCH_TAGS[alg] then parts[#parts + 1] = ALGO_SEARCH_TAGS[alg] end
                    end
                end
                stage_tags = table.concat(parts, " ")
            end
            local stage_chain = (#stage_names > 0) and table.concat(stage_names, " -> ") or ""
            local is_comp_preset = (pr.kind == "composition")
            if matches_tokens(tokens, pr.name, pr.preset_id, pr.description, pr.category, stage_tags, is_comp_preset and "composition assetless preset spectral orb seamless loop" or "preset stack look") then
                items[#items + 1] = {
                    key = "preset:" .. tostring(pr.preset_id or pr.name),
                    group = "presets",
                    preset_id = tostring(pr.preset_id or pr.name),
                    name = pr.name or pr.preset_id or "Preset",
                    badge = is_comp_preset and "COMP" or string.format("%d FX", st_n),
                    is_composition = is_comp_preset,
                    sub = is_comp_preset and "Assetless Procedural Composition" or ((stage_chain ~= "") and stage_chain or string.format("Preset · %d stage(s)", st_n)),
                    desc = (pr.description and pr.description ~= "") and pr.description or string.format("Multi-stage preset (%d effect stage(s)).", st_n),
                    compat = is_comp_preset and "Zero assets required · Click Image or Video to create full editable composition" or ((stage_chain ~= "") and ("Stack: " .. stage_chain) or "Choose Append (keeps existing FX) or Replace (swaps target FX stack)"),
                    raw = pr,
                }
            end
        end
    end

    -- 4. Motion Recipes (13)
    if view.tab == "all" or view.tab == "motion" then
        for _, mp in ipairs((state and state.motion_presets) or {}) do
            local mtags = "motion loop animation recipe moving scanlines phase cycle"
            if matches_tokens(tokens, mp.name, mp.id, mp.description, mp.target_kind, mtags) then
                items[#items + 1] = {
                    key = "motion:" .. tostring(mp.id),
                    group = "motion",
                    motion_id = mp.id,
                    name = mp.name or mp.id,
                    badge = mp.exact_loop and "LOOP" or "ANIM",
                    sub = "Motion Recipe" .. (mp.exact_loop and " · Exact Loop" or ""),
                    desc = mp.description or "Applies seamless animation drivers to the selected compatible effect.",
                    compat = mp.target_kind and ("Requires selected " .. tostring(mp.target_kind) .. " effect") or "Select a compatible effect in the target stack first",
                    exact_loop = mp.exact_loop == true,
                    raw = mp,
                }
            end
        end
    end

    return items
end

local function commit_item(item, target, dispatch, mode)
    if not item or not target or not target.valid then return end
    if item.group == "effects" then
        dispatch("fx.add_canonical", {
            target = target,
            kind = item.kind,
            label = item.name,
        })
    elseif item.group == "dither" then
        dispatch("fx.add_canonical", {
            target = target,
            kind = "Dither",
            algo_id = item.algo_id,
            label = item.name,
        })
    elseif item.group == "presets" and item.is_composition then
        dispatch("em.create_composition", {
            preset_id = item.preset_id,
            open_in_video = true,
            add_to_video = true,
        })
    elseif item.group == "presets" then
        dispatch("preset.apply_v2", {
            preset = item.raw,
            mode = mode or "append",
            target = target,
        })
    elseif item.group == "motion" then
        dispatch("motion.apply_preset", item.raw)
    end
end

function Library.draw(x, y, w, h, state, dispatch, explicit_target)
    local view, ws_key = get_view(state and state.workspace_tab)
    Library._active_ws = ws_key
    -- Sync convenience mirrors for any legacy reader
    Library.tab = view.tab
    Library.query = view.query
    Library.category = view.category
    Library.scroll = view.scroll

    local pad = 8
    local ix = x + pad
    local iy = y + pad
    local iw = math.max(80, w - pad * 2)
    local target = resolve_target_for_library(state, explicit_target)
    local target_ok = (target ~= nil and target.valid == true)
    local target_stack_n = (target_ok and target.effects and #target.effects) or 0

    -- 1. Persistent Explicit Target Header (UX-06)
    love.graphics.setFont(UI.fonts.xs)
    if target_ok then
        local hdr_h = 22
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", ix, iy, iw, hdr_h)
        UI.solid_rect_outline(ix, iy, iw, hdr_h, UI.theme.accent or UI.theme.border_dotted)
        local bc = "ADD TO: " .. tostring(target.breadcrumb or "Active Target")
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, bc, iw - 10), ix + 6, iy + 4)
        if UI.in_rect(ix, iy, iw, hdr_h) then
            UI.set_tooltip(bc .. string.format(" (%d effect(s) in stack)", target_stack_n))
        end
        iy = iy + hdr_h + 6
    else
        local warn_msg = tostring((target and target.warning) or "No valid FX target selected.")
        local full_warn = "NO TARGET: " .. warn_msg
        local wrap_w = math.max(60, iw - 12)
        local _, wlines = UI.fonts.xs:getWrap(full_warn, wrap_w)
        local shown_lines = math.max(1, math.min(2, #wlines))
        local draw_warn = full_warn
        if #wlines > 2 then
            draw_warn = wlines[1] .. "\n" .. UI.truncate(UI.fonts.xs, wlines[2] .. "…", math.max(0, wrap_w))
        end
        local wh = math.max(26, shown_lines * (UI.fonts.xs:getHeight() + 1) + 10)
        UI.set_color(UI.theme.warn_bg)
        love.graphics.rectangle("fill", ix, iy, iw, wh)
        UI.solid_rect_outline(ix, iy, iw, wh, UI.theme.warn)
        UI.set_color(UI.theme.warn)
        love.graphics.printf(draw_warn, ix + 6, iy + 4, wrap_w, "left")
        if UI.in_rect(ix, iy, iw, wh) then
            UI.set_tooltip(full_warn)
        end
        iy = iy + wh + 6
    end

    -- 2. Global Search Box (UX-03, UX-44)
    local _, cleared = UI.text_box("lib_search", view.query, "Search FX, algos, scanlines, dots, bleed…", ix, iy, iw, 26, {
        on_change = function(nv)
            view.query = nv
            view.scroll = 0
        end,
    })
    if cleared then
        view.query = ""
        view.scroll = 0
    end
    iy = iy + 30

    -- 3. Library Sub-tabs: All (default!) | FX | Dither | Presets | Motion
    local tabs = {
        { id = "all",     label = "All" },
        { id = "effects", label = "FX" },
        { id = "dither",  label = "Dither" },
        { id = "presets", label = "Presets" },
        { id = "motion",  label = "Motion" },
    }
    local tx = ix
    local ty = iy
    local tab_h = 22
    for _, t in ipairs(tabs) do
        local tw = math.max(28, UI.fonts.xs:getWidth(t.label) + 8)
        if tx > ix and (tx + tw) > (ix + iw) then
            tx = ix
            ty = ty + tab_h + 3
        end
        if UI.button("lib_tab_" .. t.id, t.label, tx, ty, tw, tab_h, { active = view.tab == t.id, font = UI.fonts.xs, align = "center" }) then
            view.tab = t.id
            view.category = "All"
            view.scroll = 0
            view._confirm_replace = nil
        end
        tx = tx + tw + 3
    end
    iy = ty + tab_h + 6

    -- 4. Dynamic Wrapping Category Chips (Effects tab incl. Signal & Glitch + Dither tab)
    if view.tab == "effects" or view.tab == "dither" then
        local cats = (view.tab == "effects")
            and build_effect_categories((state and state.catalog and state.catalog.effect_schemas) or {})
            or build_algo_categories((state and state.catalog and state.catalog.algorithms) or {})
        local cx_c = ix
        local cy_c = iy
        local ch = 20
        local id_pref = (view.tab == "effects") and "lib_ecat_" or "lib_dcat_"
        for _, c in ipairs(cats) do
            local cw = math.min(iw, UI.fonts.xs:getWidth(c) + 12)
            if cx_c > ix and (cx_c + cw) > (ix + iw) then
                cx_c = ix
                cy_c = cy_c + ch + 3
            end
            if UI.button(id_pref .. c, c, cx_c, cy_c, cw, ch, { active = view.category == c, ghost = view.category ~= c, font = UI.fonts.xs, align = "center" }) then
                view.category = c
                view.scroll = 0
            end
            cx_c = cx_c + cw + 3
        end
        iy = cy_c + ch + 6
    end

    -- Build filtered item list & find selected item
    local items = build_items(view, state)
    local sel_item = nil
    if view.selected then
        for _, it in ipairs(items) do
            if it.key == view.selected then
                sel_item = it
                break
            end
        end
    end

    -- 5. Result Count Banner + One-Click [Clear Filters] (UX-03)
    local cat_active = ((view.tab == "dither" or view.tab == "effects") and view.category ~= "All")
    local is_filtered = (view.query ~= "") or cat_active or (view.tab ~= "all")
    local show_clear = (view.query ~= "") or cat_active or (#items == 0 and is_filtered)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    local btn_lbl = (iw < 215) and "Clear" or "Clear Filters"
    local btn_w = UI.fonts.xs:getWidth(btn_lbl) + 12
    local cnt_txt = string.format("%d result%s", #items, (#items == 1) and "" or "s")
    if view.query ~= "" then
        cnt_txt = cnt_txt .. " for \"" .. UI.truncate(UI.fonts.xs, view.query, math.max(30, iw - (show_clear and (btn_w + 52) or 52))) .. "\""
    end
    love.graphics.print(UI.truncate(UI.fonts.xs, cnt_txt, show_clear and math.max(0, iw - btn_w - 6) or iw), ix, iy + 2)
    if show_clear then
        if UI.button("lib_clear_filters", btn_lbl, ix + iw - btn_w, iy - 1, btn_w, 19, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            view.query = ""
            view.category = "All"
            view.tab = "all"
            view.scroll = 0
            view._confirm_replace = nil
        end
    end
    iy = iy + 22
    UI.dotted_hline(x, iy, w)
    iy = iy + 4

    -- Reserve bottom detail card height when an item is selected (non-mutating inspection — UX-05)
    local avail_for_split = math.max(0, (y + h - 2) - iy)
    local detail_h = sel_item and math.min(92, math.max(66, avail_for_split - 64)) or 0
    local list_y = iy
    local list_h = math.max(40, (y + h - 2) - list_y - (sel_item and (detail_h + 4) or 2))

    -- Register visible scroll region (UX-45)
    UI.register_scroll_region("lib_list", x, list_y, w, list_h, 20, function(dy)
        view.scroll = math.max(0, math.min(view._max_scroll or 0, (view.scroll or 0) - dy * 36))
        return true
    end)

    UI.push_clip(x, list_y, w, list_h)
    local list_inner_w = iw - 8 -- leave 8px breathing room for scrollbar
    local cy = list_y - (view.scroll or 0)
    local start_cy = cy

    if #items == 0 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local empty_msg = "No matching effects, algorithms, presets, or motion recipes."
        local _, elines = UI.fonts.xs:getWrap(empty_msg, math.max(40, list_inner_w))
        love.graphics.printf(empty_msg, ix, list_y + 12, list_inner_w, "left")
        local btn_y = list_y + 12 + math.max(1, #elines) * (UI.fonts.xs:getHeight() + 2) + 8
        if UI.button("lib_empty_clear", "Clear Filters", ix, btn_y, math.min(108, list_inner_w), 24, { font = UI.fonts.xs, align = "center" }) then
            view.query = ""
            view.category = "All"
            view.tab = "all"
            view.scroll = 0
        end
        cy = btn_y + 32
    else
        local disable_tip = nil
        if not target_ok then
            disable_tip = tostring((target and target.warning) or "Select a valid target first")
        end
        for _, it in ipairs(items) do
            local is_sel = (view.selected == it.key)
            local is_confirm = (it.group == "presets" and view._confirm_replace == it.preset_id)
            local row_h = (it.group == "dither" and 44) or (is_confirm and 58) or 40

            if cy + row_h >= list_y and cy <= list_y + list_h then
                local act_w = (it.group == "presets") and 86 or 48
                local row_hit_w = math.max(40, list_inner_w - act_w - 4)
                local hov_row = UI.in_rect(ix, cy, row_hit_w, row_h) and UI.active_id == nil and UI.press_id == nil
                local hov_any = UI.in_rect(ix, cy, list_inner_w, row_h) and UI.active_id == nil

                UI.set_color(is_sel and UI.theme.surface_active or (hov_any and UI.theme.surface_hi or UI.theme.surface))
                love.graphics.rectangle("fill", ix, cy, list_inner_w, row_h)
                if is_sel then
                    UI.solid_rect_outline(ix, cy, list_inner_w, row_h, UI.theme.accent or UI.theme.border_solid)
                else
                    UI.dotted_rect(ix, cy, list_inner_w, row_h)
                end

                local tx_off = ix + 6
                -- Lazy algorithm thumbnail preview (max 1 generated per frame)
                if it.group == "dither" then
                    local thumb = Library.thumb_cache[it.algo_id]
                    if thumb == nil and not Library._gen_this_frame and state and state.bridge then
                        Library._gen_this_frame = true
                        thumb = state.bridge:render_algo_preview(it.algo_id, 48, 34) or false
                        Library.thumb_cache[it.algo_id] = thumb
                    end
                    if thumb and thumb ~= false then
                        love.graphics.setColor(1, 1, 1, 1)
                        love.graphics.draw(thumb, tx_off, cy + 5, 0, 40 / thumb:getWidth(), 34 / thumb:getHeight())
                        tx_off = tx_off + 46
                    end
                end

                -- Group tag prefix when in "All" tab
                local lbl_max = math.max(24, (ix + list_inner_w - act_w - 6) - tx_off)
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(is_sel and UI.theme.text or (it.exact_loop and (UI.theme.accent or UI.theme.text) or UI.theme.text))
                love.graphics.print(UI.truncate(UI.fonts.xs, it.name, lbl_max), tx_off, cy + 5)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, it.sub, lbl_max), tx_off, cy + 21)

                -- UX-05: Single click ONLY selects (ZERO document mutation!); double-click commits ONE item!
                if hov_row and UI.pressed then
                    local now = love.timer.getTime()
                    if view.selected == it.key and Library._last_row_key == it.key and (now - Library._last_row_time) < 0.34 then
                        Library._last_row_key = nil
                        if target_ok then
                            commit_item(it, target, dispatch, "append")
                        end
                    else
                        view.selected = it.key
                        view._confirm_replace = nil
                        Library._last_row_key = it.key
                        Library._last_row_time = now
                    end
                end

                -- Explicit per-row action buttons
                if it.group == "presets" and it.is_composition then
                    if UI.button("lib_comp_img_" .. it.preset_id, "Img", ix + list_inner_w - 84, cy + 8, 39, 24, { ghost = true, tooltip = "Create editable procedural composition & open in Image workspace", font = UI.fonts.xs, align = "center" }) then
                        dispatch("em.create_composition", { preset_id = it.preset_id, open_in_video = false, add_to_video = true })
                    end
                    if UI.button("lib_comp_vid_" .. it.preset_id, "Vid", ix + list_inner_w - 42, cy + 8, 39, 24, { accent = true, tooltip = "Create editable procedural composition & open animated in Video timeline", font = UI.fonts.xs, align = "center" }) then
                        dispatch("em.create_composition", { preset_id = it.preset_id, open_in_video = true, add_to_video = true })
                    end
                elseif it.group == "presets" then
                    if is_confirm then
                        -- Inline two-step Replace confirmation (UX-34)
                        love.graphics.setFont(UI.fonts.xs)
                        UI.set_color(UI.theme.warn)
                        local conf_txt = (list_inner_w < 218)
                            and (tostring(target_stack_n) .. " FX?")
                            or ("Replace " .. tostring(target_stack_n) .. " FX?")
                        love.graphics.print(UI.truncate(UI.fonts.xs, conf_txt, math.max(0, list_inner_w - 120)), ix + 6, cy + 38)
                        if UI.button("lib_rep_yes_" .. it.preset_id, "Replace", ix + list_inner_w - 112, cy + 35, 56, 19, { danger = true, disabled = not target_ok, font = UI.fonts.xs, align = "center" }) then
                            view._confirm_replace = nil
                            commit_item(it, target, dispatch, "replace")
                        end
                        if UI.button("lib_rep_no_" .. it.preset_id, "Cancel", ix + list_inner_w - 52, cy + 35, 48, 19, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                            view._confirm_replace = nil
                        end
                    else
                        if UI.button("lib_pr_app_" .. it.preset_id, "App", ix + list_inner_w - 84, cy + 8, 39, 24, { ghost = true, disabled = not target_ok, tooltip = disable_tip or "Append preset stages to target stack", font = UI.fonts.xs, align = "center" }) then
                            commit_item(it, target, dispatch, "append")
                        end
                        if UI.button("lib_pr_rep_" .. it.preset_id, "Rep", ix + list_inner_w - 42, cy + 8, 39, 24, { ghost = true, disabled = not target_ok, tooltip = disable_tip or "Replace target stack with preset", font = UI.fonts.xs, align = "center" }) then
                            if target_stack_n > 0 then
                                view._confirm_replace = it.preset_id
                                view.selected = it.key
                            else
                                commit_item(it, target, dispatch, "replace")
                            end
                        end
                    end
                elseif it.group == "motion" then
                    if UI.button("lib_mp_" .. it.motion_id, "+Loop", ix + list_inner_w - 46, cy + 8, 44, 24, { ghost = true, disabled = not target_ok, tooltip = disable_tip or "Apply motion recipe to selected effect", font = UI.fonts.xs, align = "center" }) then
                        commit_item(it, target, dispatch)
                    end
                else
                    local btn_id = "lib_add_" .. it.key
                    if UI.button(btn_id, "+Add", ix + list_inner_w - 46, cy + math.floor((row_h - 24) * 0.5), 44, 24, { ghost = true, disabled = not target_ok, tooltip = disable_tip or ("Add " .. it.name .. " to target"), font = UI.fonts.xs, align = "center" }) then
                        commit_item(it, target, dispatch)
                    end
                end
            end

            cy = cy + row_h + 4
        end
    end

    local content_h = (cy - start_cy) + 8
    UI.pop_clip()

    view._max_scroll = math.max(0, content_h - list_h)
    local ns = UI.draw_scrollbar("lib_list_sb", x, list_y, w, list_h, view.scroll, content_h)
    view.scroll = math.max(0, math.min(view._max_scroll, ns))

    -- 6. Selected Item Details Card (UX-05 non-mutating inspection + explicit commit CTA)
    if sel_item then
        local dy = list_y + list_h + 4
        local max_dh = math.max(0, (y + h - 2) - dy)
        local dh = math.min(max_dh, math.max(84, detail_h))
        if dh >= 48 then
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", ix, dy, iw, dh)
            UI.solid_rect_outline(ix, dy, iw, dh, UI.theme.border_solid)
            UI.push_clip(ix, dy, iw, dh)

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, sel_item.name .. "  [" .. tostring(sel_item.badge or "") .. "]", math.max(0, iw - 12)), ix + 6, dy + 5)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print(UI.truncate(UI.fonts.xs, sel_item.desc or "", math.max(0, iw - 12)), ix + 6, dy + 21)
            if dh >= 84 then
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, sel_item.compat or "", math.max(0, iw - 12)), ix + 6, dy + 37)
            end

            local by = dy + dh - 28
            local disable_tip = nil
            if not target_ok then
                disable_tip = tostring((target and target.warning) or "Select a valid target first")
            end
            if sel_item.group == "presets" then
                local bw = math.floor((iw - 16) * 0.5)
                local app_lbl = (bw < 102) and "Append" or "Append Preset"
                if UI.button("lib_det_app", app_lbl, ix + 6, by, bw, 22, { primary = true, disabled = not target_ok, tooltip = disable_tip, font = UI.fonts.xs, align = "center" }) then
                    commit_item(sel_item, target, dispatch, "append")
                end
                if view._confirm_replace == sel_item.preset_id then
                    local rw1 = math.floor((iw - 16 - bw) * 0.55)
                    local ok_lbl = (rw1 < 64) and "OK" or "Confirm?"
                    if UI.button("lib_det_rep_ok", ok_lbl, ix + 10 + bw, by, rw1, 22, { danger = true, disabled = not target_ok, font = UI.fonts.xs, align = "center" }) then
                        view._confirm_replace = nil
                        commit_item(sel_item, target, dispatch, "replace")
                    end
                    if UI.button("lib_det_rep_can", "No", ix + 12 + bw + rw1, by, math.max(24, iw - 18 - bw - rw1), 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                        view._confirm_replace = nil
                    end
                else
                    local rep_w = iw - 16 - bw
                    local rep_lbl = (rep_w < 102) and "Replace" or "Replace Stack"
                    if UI.button("lib_det_rep", rep_lbl, ix + 10 + bw, by, rep_w, 22, { danger = target_stack_n > 0, disabled = not target_ok, tooltip = disable_tip, font = UI.fonts.xs, align = "center" }) then
                        if target_stack_n > 0 then
                            view._confirm_replace = sel_item.preset_id
                        else
                            commit_item(sel_item, target, dispatch, "replace")
                        end
                    end
                end
            elseif sel_item.group == "motion" then
                local mp_lbl = UI.fit_label(UI.fonts.xs, iw - 20, "+ Apply Motion Recipe", "+ Apply Recipe", "+ Apply")
                if UI.button("lib_det_mp", mp_lbl, ix + 6, by, iw - 12, 22, { primary = true, disabled = not target_ok, tooltip = disable_tip, font = UI.fonts.xs, align = "center" }) then
                    commit_item(sel_item, target, dispatch)
                end
            else
                local add_lbl = UI.fit_label(UI.fonts.xs, iw - 20, "+ Add to Target", "+ Add Effect", "+ Add")
                if UI.button("lib_det_add", add_lbl, ix + 6, by, iw - 12, 22, { primary = true, disabled = not target_ok, tooltip = disable_tip, font = UI.fonts.xs, align = "center" }) then
                    commit_item(sel_item, target, dispatch)
                end
            end
            UI.pop_clip()
        end
    end

    Library._gen_this_frame = false
    Library.scroll = view.scroll
    Library._max_scroll = view._max_scroll
    Library._rect = { x = x, y = list_y, w = w, h = list_h }
end

-- Legacy fallback (scrolling is primarily routed through UI.register_scroll_region("lib_list"))
function Library.on_wheel(dy)
    return false
end

function Library.handle_text(t)
    if UI.focused_input_id == "lib_search" then
        local view = get_view(Library._active_ws)
        view.query = UI.text_edit_insert("lib_search", view.query, t)
        view.scroll = 0
        Library.query = view.query
        Library.scroll = 0
        return true
    end
    return false
end

function Library.handle_key(key)
    if UI.focused_input_id == "lib_search" then
        local view = get_view(Library._active_ws)
        local nq, handled, submitted, cancelled = UI.text_edit_key("lib_search", view.query, key)
        if nq ~= view.query then
            view.query = nq
            view.scroll = 0
            Library.query = view.query
            Library.scroll = 0
        end
        if submitted or cancelled then
            UI.focused_input_id = nil
            return true
        end
        return handled
    end
    return false
end

return Library
