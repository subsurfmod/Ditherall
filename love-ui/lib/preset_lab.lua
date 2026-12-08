-- First-Class Editable Preset Lab Workspace (Doc 3 §4.1–§4.6, P07/P08/P15)
-- Isolated draft workspace: edits, macros, stage reordering and previews NEVER mutate the open Image/Video project!

local UI        = require("lib.ui")
local Inspector = require("lib.inspector")
local Popovers  = require("widgets.popovers")
local Dialogs   = require("lib.dialogs")
local json      = require("lib.json")

local PresetLab = {}

PresetLab.state = {
    records = {},
    filter = "all", -- "all" | "builtin" | "user" | "favorites"
    category_filter = "all", -- "all" | "signal_glitch" | "glitch_transitions" | "dither" | "look"
    search_query = "",
    selected_id = nil,
    draft = nil,           -- deep copy of PresetRecord being edited in isolation
    draft_dirty = false,
    draft_stage_idx = 1,
    draft_img = nil,
    draft_needs_render = true,
    draft_sig = nil,
    use_current_image = true,
    last_preview_ctx = nil,
    lib_preview_img = nil,
    lib_preview_sig = nil,
    contact_sheet = { sig = nil, imgs = {}, frames = { 0, 2, 10 }, next_slot = 4 },
    confirm_replace_key = nil, -- ENG-T21 / UX-34: explicit two-step confirmation before Replace
    list_scroll = 0,
    list_max_scroll = 0,
    detail_scroll = 0,
    detail_max_scroll = 0,
    stages_scroll = 0,
    stages_max_scroll = 0,
    insp_scroll = 0,
    insp_max_scroll = 0,
    loaded = false,
}

local CATEGORY_FILTERS = {
    { id = "all",                label = "All" },
    { id = "signal_glitch",      label = "Signal & Glitch" },
    { id = "glitch_transitions", label = "Glitch Transitions" },
    { id = "dither",             label = "Dither" },
    { id = "look",               label = "Look" },
}

local HISTORY_MOD_KINDS = {
    time_fragments = true,
    packet_loss = true,
    motion_damage = true,
    channel_desync = true,
    block_damage = true,
    pixel_stream = true,
    bit_damage = true,
}

local LOOK_EFFECT_KINDS = {
    ColorGrade = true, Bloom = true, FilmGrain = true, CrtScanlines = true,
    VhsWarp = true, VhsOverlay = true, DuotoneMap = true, ColorLab = true,
    ChromaticAberration = true, Vignette = true, Blur = true, Sharpen = true,
    SobelEdge = true, ScreenShake = true, Blackwall = true,
}

local function load_glitch_inspector()
    local ok, mod = pcall(require, "widgets.glitch_inspector")
    if ok and type(mod) == "table" then return mod end
    return nil
end

local function normalize_glitch_group_shapes(gg)
    if type(gg) ~= "table" then return end
    if type(gg.modules) == "table" then
        json.array(gg.modules)
        for _, m in ipairs(gg.modules) do
            if type(m) == "table" then
                if type(m.params) == "table" then json.object(m.params) end
                if type(m.string_params) == "table" then json.object(m.string_params) end
                if type(m.palette_srgb) == "table" then json.array(m.palette_srgb) end
                if type(m.fields) == "table" then json.array(m.fields) end
            end
        end
    end
    if type(gg.event_tracks) == "table" then
        json.array(gg.event_tracks)
        for _, tr in ipairs(gg.event_tracks) do
            if type(tr) == "table" then
                if type(tr.events) == "table" then
                    json.array(tr.events)
                    for _, ev in ipairs(tr.events) do
                        if type(ev) == "table" and type(ev.overrides) == "table" then
                            json.object(ev.overrides)
                        end
                    end
                end
                if type(tr.bindings) == "table" then json.array(tr.bindings) end
            end
        end
    end
    if type(gg.failure_stages) == "table" then json.array(gg.failure_stages) end
    if type(gg.macros) == "table" then
        json.array(gg.macros)
        for _, mac in ipairs(gg.macros) do
            if type(mac) == "table" and type(mac.targets) == "table" then
                json.array(mac.targets)
            end
        end
    end
end

local function normalize_preset_draft(draft)
    if type(draft) ~= "table" then return end
    if type(draft.tags) == "table" then json.array(draft.tags) end
    if type(draft.macros) == "table" then json.array(draft.macros) end
    if type(draft.stages) == "table" then
        json.array(draft.stages)
        for _, s in ipairs(draft.stages) do
            if type(s) == "table" and type(s.layer) == "table" then
                local l = s.layer
                if type(l.params) == "table" then json.object(l.params) end
                if type(l.string_params) == "table" then json.object(l.string_params) end
                if type(l.keyframes) == "table" then json.array(l.keyframes) end
                if type(l.animated_channels) == "table" then json.array(l.animated_channels) end
                if type(l.glitch_group) == "table" then
                    normalize_glitch_group_shapes(l.glitch_group)
                end
            end
        end
    end
end

local function preset_has_glitch(rec)
    if type(rec) ~= "table" then return false, nil end
    for _, s in ipairs(rec.stages or {}) do
        local l = s and s.layer
        if l and (l.kind == "AdvancedGlitch" or type(l.glitch_group) == "table") then
            return true, l.glitch_group
        end
        if l and l.kind == "GlitchSlice" then
            return true, nil
        end
    end
    return false, nil
end

local function extract_preset_meta(rec)
    local meta = {
        temporal = (rec and rec.requires_temporal == true),
        history_frames = 0,
        flash_warning = (rec and rec.flash_warning == true),
        is_transition = (rec and rec.is_transition == true),
        has_glitch = false,
        has_dither = false,
        has_look = false,
        glitch_group = nil,
    }
    if type(rec) ~= "table" then return meta end
    local tag_set = {}
    for _, t in ipairs(rec.tags or {}) do
        local tl = tostring(t):lower()
        tag_set[tl] = true
        if tl == "temporal" then meta.temporal = true end
        if tl == "flash-warning" or tl == "flash_warning" then meta.flash_warning = true end
        if tl == "glitch transitions" or tl == "transition" or tl == "two-source" then meta.is_transition = true end
        if tl == "signal & glitch" or tl == "glitch" or tl == "signal" or tl == "synthesis" or tl == "dsp" then
            meta.has_glitch = true
        end
        if tl == "dither" or tl == "halftone" or tl == "print" or tl == "risograph" or tl == "engraving" then
            meta.has_dither = true
        end
        if tl == "glare" or tl == "optical" or tl == "analog" or tl == "look" then
            meta.has_look = true
        end
        local hf = tl:match("^history:(%d+)f$")
        if hf then
            meta.history_frames = math.max(meta.history_frames, tonumber(hf) or 0)
        end
    end
    for _, s in ipairs(rec.stages or {}) do
        local l = s and s.layer
        if type(l) == "table" then
            if l.kind == "AdvancedGlitch" or type(l.glitch_group) == "table" then
                meta.has_glitch = true
                if not meta.glitch_group and type(l.glitch_group) == "table" then
                    meta.glitch_group = l.glitch_group
                end
                local gg = l.glitch_group
                if type(gg) == "table" then
                    if gg.preview_flash_attenuate == true then meta.flash_warning = true end
                    for _, m in ipairs(gg.modules or {}) do
                        if m.kind == "transition" then meta.is_transition = true end
                        if HISTORY_MOD_KINDS[m.kind] and meta.history_frames == 0 then
                            meta.history_frames = 4
                        end
                    end
                end
            elseif l.kind == "GlitchSlice" then
                meta.has_glitch = true
            elseif l.kind == "Dither" or l.kind == "SpectralPhosphor" then
                meta.has_dither = true
            elseif LOOK_EFFECT_KINDS[l.kind] then
                meta.has_look = true
            end
        end
    end
    return meta
end

local function preset_matches_category(rec, cat_id)
    if not cat_id or cat_id == "all" then return true end
    local m = extract_preset_meta(rec)
    if cat_id == "glitch_transitions" then
        return m.is_transition
    elseif cat_id == "signal_glitch" then
        return m.has_glitch and (not m.is_transition)
    elseif cat_id == "dither" then
        return m.has_dither
    elseif cat_id == "look" then
        return m.has_look or (not m.has_glitch and not m.has_dither and not m.is_transition)
    end
    return true
end

local function preset_matches_search(rec, q)
    if not q or q == "" then return true end
    local ql = tostring(q):lower():gsub("^%s+", ""):gsub("%s+$", "")
    if ql == "" then return true end
    if rec.name and tostring(rec.name):lower():find(ql, 1, true) then return true end
    if rec.preset_id and tostring(rec.preset_id):lower():find(ql, 1, true) then return true end
    if rec.description and tostring(rec.description):lower():find(ql, 1, true) then return true end
    for _, t in ipairs(rec.tags or {}) do
        if tostring(t):lower():find(ql, 1, true) then return true end
    end
    for _, s in ipairs(rec.stages or {}) do
        local l = s and s.layer
        if l then
            if l.kind and tostring(l.kind):lower():find(ql, 1, true) then return true end
            if l.name and tostring(l.name):lower():find(ql, 1, true) then return true end
        end
    end
    return false
end

local function compute_contact_sheet_frames(rec)
    if type(rec) == "table" and type(rec.preview_frames) == "table" and #rec.preview_frames >= 3 then
        return {
            math.max(0, math.floor(tonumber(rec.preview_frames[1]) or 0)),
            math.max(0, math.floor(tonumber(rec.preview_frames[2]) or 2)),
            math.max(0, math.floor(tonumber(rec.preview_frames[3]) or 10)),
        }
    end
    local _, gg = preset_has_glitch(rec)
    if type(gg) == "table" then
        for _, m in ipairs(gg.modules or {}) do
            if m.kind == "transition" then
                return { 0, 15, 29 }
            end
        end
        if type(gg.failure_stages) == "table" and #gg.failure_stages > 0 then
            local total = 0
            for _, stg in ipairs(gg.failure_stages) do
                total = total + math.max(1, math.floor(tonumber(stg.duration_frames) or 4))
            end
            local s0 = math.max(0, math.floor(tonumber(gg.sequence_start_frame) or 0))
            local peak = (tonumber(gg.preview_ref_frame) and tonumber(gg.preview_ref_frame) > 0)
                and math.floor(tonumber(gg.preview_ref_frame))
                or math.max(1, s0 + math.floor(total * 0.45))
            local recov = math.max(peak + 1, s0 + total)
            return { s0, peak, recov }
        end
        local earliest = nil
        for _, tr in ipairs(gg.event_tracks or {}) do
            for _, ev in ipairs(tr.events or {}) do
                if not ev.muted then
                    if not earliest or (ev.start_frame or 0) < (earliest.start_frame or 0) then
                        earliest = ev
                    end
                end
            end
        end
        if earliest then
            local es = math.max(0, math.floor(tonumber(earliest.start_frame) or 0))
            local ed = math.max(1, math.floor(tonumber(earliest.duration) or 6))
            local clean_f = (es > 0) and (es - 1) or (es + ed + 2)
            local peak_f = (tonumber(gg.preview_ref_frame) and tonumber(gg.preview_ref_frame) > 0)
                and math.floor(tonumber(gg.preview_ref_frame))
                or (es + math.max(0, math.floor(ed * 0.4)))
            local recov_f = es + ed + 1
            return { clean_f, peak_f, recov_f }
        end
        local pref = math.max(2, math.floor(tonumber(gg.preview_ref_frame) or 4))
        return { 0, pref, pref + 8 }
    end
    return { 0, 4, 12 }
end

local function release_contact_sheet(cs)
    if type(cs) ~= "table" or type(cs.imgs) ~= "table" then return end
    for i = 1, 3 do
        if cs.imgs[i] and cs.imgs[i].release then
            pcall(cs.imgs[i].release, cs.imgs[i])
        end
        cs.imgs[i] = nil
    end
end

local function draw_dependency_badges(meta, x, y, max_w, compact)
    local pills = {}
    if meta.temporal then
        pills[#pills + 1] = {
            lbl = compact and "TMP" or "Temporal",
            bg = UI.theme.accent_bg,
            fg = UI.theme.accent or UI.theme.text,
            tip = "Temporal preset: relies on time evolution / sequential frames",
        }
    end
    if (meta.history_frames or 0) > 0 then
        pills[#pills + 1] = {
            lbl = compact and ("H:" .. tostring(meta.history_frames) .. "f") or ("History " .. tostring(meta.history_frames) .. "f"),
            bg = UI.theme.surface_hi,
            fg = UI.theme.text_dim,
            tip = string.format("Requires %d frames of temporal frame history", meta.history_frames),
        }
    end
    if meta.flash_warning then
        pills[#pills + 1] = {
            lbl = compact and "FLASH!" or "Flash Warning",
            bg = UI.theme.warn_bg or UI.theme.danger_bg,
            fg = UI.theme.warn or UI.theme.danger,
            tip = "Photosensitivity / flash warning — check Flash Safety before export",
        }
    end
    if meta.is_transition then
        pills[#pills + 1] = {
            lbl = compact and "TR" or "Transition",
            bg = UI.theme.accent_bg,
            fg = { 0.32, 0.94, 0.98, 1.0 },
            tip = "Two-source Glitch Transition preset",
        }
    end
    if #pills == 0 then return 0 end
    local cx = x
    local cy = y
    local row_h = 17
    for _, p in ipairs(pills) do
        local pw = UI.fonts.xs:getWidth(p.lbl) + 10
        if (not compact) and cx > x and (cx + pw) > (x + max_w) then
            cx = x
            cy = cy + row_h + 2
        end
        if cx + pw <= x + max_w + 1 then
            local drawn_w = UI.pill(p.lbl, cx, cy, p.bg, p.fg, UI.fonts.xs)
            if UI.in_rect(cx, cy, drawn_w, 16) then
                UI.set_tooltip(p.tip)
            end
            cx = cx + drawn_w + 4
        elseif compact then
            break
        end
    end
    return (cy - y) + row_h + 2
end

local function deep_copy(v)
    return json.deep_copy(v)
end

local function find_algo_info(catalog, algo_id)
    if not catalog or not catalog.algorithms then return nil end
    for _, a in ipairs(catalog.algorithms) do
        if a.id == algo_id or a.name == algo_id then return a end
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

-- ENG-T21: Strict target validation before ANY preset Apply/Append/Replace (zero silent fallback to Master!)
local function validate_preset_target(cb)
    if not cb or not cb.get_fx_target then
        return false, "No active FX target available; select a layer, clip, track, or Master FX first."
    end
    local tgt = cb.get_fx_target()
    if type(tgt) ~= "table" or tgt.ok ~= true then
        local reason = (type(tgt) == "table" and tgt.label and tgt.label ~= "")
            and tostring(tgt.label)
            or "Target is stale or missing. Re-select a valid layer, clip, track, or Master FX first."
        return false, reason
    end
    if not tgt.label or tgt.label == "" or tgt.label == "No Target" then
        return false, "Target is missing or invalid; refusing to apply preset."
    end
    return true, tgt
end

local function safe_apply_preset(st, cb, rec, mode)
    local ok, tgt_or_err = validate_preset_target(cb)
    if not ok then
        st.confirm_replace_key = nil
        if cb and cb.notify then
            cb.notify("Cannot apply preset: " .. tostring(tgt_or_err), true)
        end
        return false
    end
    st.confirm_replace_key = nil
    if cb and cb.apply_preset_record then
        cb.apply_preset_record(rec, mode)
        return true
    end
    return false
end

local function make_draft_inspector_callbacks(st, algo_info)
    return {
        algo_info = algo_info,
        eval_param = function(layer, key, def)
            local v = layer.params and layer.params[key]
            if v == nil then return def end
            return v
        end,
        kf_state = function() return nil end,
        toggle_kf = function() end,
        on_param_drag = function()
            st.draft_dirty = true
            st.draft_needs_render = true
        end,
    }
end

local function find_schema_in_catalog(catalog, kind)
    if not catalog or not catalog.effect_schemas then return nil end
    for _, sc in ipairs(catalog.effect_schemas) do
        if sc.kind == kind then return sc end
    end
    return nil
end

local function make_default_stage_layer(kind, algo_id, catalog, cb)
    if cb and cb.make_default_layer then
        local nl = cb.make_default_layer(kind, algo_id)
        if nl then return nl end
    end
    local sc = (cb and cb.find_effect_schema and cb.find_effect_schema(kind)) or find_schema_in_catalog(catalog, kind)
    local fx = {
        id = math.random(1000, 999999),
        name = (sc and sc.label) or kind,
        kind = kind,
        enabled = true,
        opacity = 1.0,
        blend_mode = "Normal",
        params = json.object({}),
        string_params = json.object({}),
        keyframes = json.array({}),
        animated_channels = json.array({}),
    }
    if sc and sc.params then
        for _, p in ipairs(sc.params) do
            if p.default_num ~= nil then fx.params[p.id] = p.default_num end
            if p.default_str ~= nil then fx.string_params[p.id] = p.default_str end
        end
    end
    if kind == "Dither" then
        local a = algo_id or "Bayer4"
        fx.name = (a == "SpectralPhosphor") and "Spectral Phosphor" or ("Dither · " .. a)
        fx.dither_config = {
            dither = { algorithm = a, spread = 1.0, error_strength = 1.0, color_space = "OkLab", halftone_cell = 6.0, halftone_angle = 45.0 },
            palette = { source = "Preset", preset_id = "pico8", custom_colors = json.array({}) },
            adjust = { pixel_scale = 1, contrast = 0.0, brightness = 0.0, saturation = 0.0, gamma = 1.0, hue_shift = 0.0 },
        }
        if a == "SpectralPhosphor" then
            fx.dither_config.dither.spectral = Inspector.default_spectral_settings()
        end
    elseif kind == "AdvancedGlitch" then
        local GI = load_glitch_inspector()
        fx.name = "Signal & Glitch"
        if GI and GI.make_default_group then
            fx.glitch_group = GI.make_default_group()
        else
            fx.glitch_group = {
                version = 1,
                preset_id = "cybernetic_interference",
                master_mix = 1.0,
                seed = 4287,
                clock = "source",
                timing_mode = "manual",
                reference_extent = { 1920, 1080 },
                output_view = "combined",
                preview_flash_attenuate = false,
                preview_flash_cap = 1.5,
                preview_ref_frame = 0,
                modules = json.array({}),
                event_tracks = json.array({}),
                failure_stages = json.array({}),
                macros = json.array({}),
            }
        end
        fx.params.master_mix = fx.glitch_group.master_mix or 1.0
        fx.params.seed = fx.glitch_group.seed or 4287
    end
    return fx
end

local function compute_draft_sig(draft)
    if not draft or not draft.stages then return "" end
    local parts = { tostring(#draft.stages) }
    for i, s in ipairs(draft.stages) do
        local l = s.layer or {}
        local alg = (l.dither_config and l.dither_config.dither and l.dither_config.dither.algorithm) or ""
        local gsig = ""
        if l.kind == "AdvancedGlitch" and type(l.glitch_group) == "table" then
            local gg = l.glitch_group
            gsig = string.format(":g=%.2f:%d:%d:%d",
                tonumber(gg.master_mix) or 1.0,
                math.floor(tonumber(gg.seed) or 0),
                math.floor(tonumber(gg.preview_ref_frame) or 0),
                #(gg.modules or {}))
        end
        parts[#parts + 1] = tostring(i) .. ":" .. tostring(l.kind) .. ":" .. tostring(alg) .. ":" .. tostring(l.enabled ~= false) .. gsig
    end
    return table.concat(parts, "|")
end

-- Public helper invoked by Popovers -> dispatch("fx.add_canonical", { target = { scope = "preset_draft" }, ... })
function PresetLab.add_draft_stage(kind, algo_id, catalog, cb)
    local st = PresetLab.state
    if not st.draft then return { ok = false, error = "No active Preset Lab draft" } end
    st.draft.stages = st.draft.stages or {}
    local nl = make_default_stage_layer(kind or "Bloom", algo_id, catalog, cb)
    st.draft.stages[#st.draft.stages + 1] = {
        local_id = "stage_" .. tostring(#st.draft.stages + 1) .. "_" .. tostring(os.time() % 9999),
        layer = nl,
    }
    st.draft_stage_idx = #st.draft.stages
    st.draft_dirty = true
    st.draft_needs_render = true
    return { ok = true, stage_idx = st.draft_stage_idx }
end

-- Public helper invoked by Popovers -> dispatch("fx.change_algo", { target = { scope = "preset_draft", owner_id = stage_idx }, ... })
function PresetLab.change_draft_stage_algo(stage_idx, algo_id, catalog)
    local st = PresetLab.state
    if not st.draft or not st.draft.stages then return { ok = false, error = "No active Preset Lab draft" } end
    local idx = tonumber(stage_idx) or st.draft_stage_idx or 1
    local stage = st.draft.stages[idx]
    if not stage or not stage.layer then return { ok = false, error = "Draft stage not found" } end
    local l = stage.layer
    l.dither_config = l.dither_config or {
        dither = { algorithm = algo_id, spread = 1.0, error_strength = 1.0, color_space = "OkLab", halftone_cell = 6.0, halftone_angle = 45.0 },
        palette = { source = "Preset", preset_id = "pico8", custom_colors = json.array({}) },
        adjust = { pixel_scale = 1, contrast = 0.0, brightness = 0.0, saturation = 0.0, gamma = 1.0, hue_shift = 0.0 },
    }
    l.dither_config.dither = l.dither_config.dither or {}
    l.dither_config.dither.algorithm = algo_id
    if algo_id == "SpectralPhosphor" and not l.dither_config.dither.spectral then
        l.dither_config.dither.spectral = Inspector.default_spectral_settings()
    end
    local ai = find_algo_info(catalog, algo_id)
    l.name = (algo_id == "SpectralPhosphor") and "Spectral Phosphor" or ("Dither · " .. ((ai and ai.name) or algo_id))
    st.draft_dirty = true
    st.draft_needs_render = true
    return { ok = true, algorithm = algo_id }
end

-- Consistent Apply Action Strip shared across Preset Library & Draft Editor (UX-34):
--   1. Append to Stack
--   2. Insert After Selected
--   3. Replace Stack -> two-step `Confirm Replace N fx?` naming exact count of replaced effects!
local function draw_apply_actions(id_prefix, st, cb, rec, x, y, w)
    local cy = y
    local tgt_ok, tgt_res = validate_preset_target(cb)
    local tgt = tgt_ok and tgt_res or { ok = false, label = tostring(tgt_res or "No Target") }
    local active_stack = (cb and cb.get_active_stack and cb.get_active_stack()) or {}
    local cur_count = #active_stack
    local rep_key = id_prefix .. ":" .. tostring(rec.preset_id or "draft") .. ":" .. tostring(tgt.label or "")

    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(tgt.ok and UI.theme.text_dim or UI.theme.danger)
    local t_line = (tgt.ok and "TARGET: " or "NO TARGET: ") .. tostring(tgt.label or "")
    local wrap_w = math.max(40, w)
    local _, tl_lines = UI.fonts.xs:getWrap(t_line, wrap_w)
    local shown_tl = math.max(1, math.min(2, #tl_lines))
    local draw_t_line = t_line
    if #tl_lines > 2 then
        draw_t_line = tl_lines[1] .. "\n" .. UI.truncate(UI.fonts.xs, tl_lines[2] .. "…", math.max(0, wrap_w))
    end
    local tl_h = shown_tl * (UI.fonts.xs:getHeight() + 2) + 5
    love.graphics.printf(draw_t_line, x, cy, w, "left")
    if UI.in_rect(x, cy, w, tl_h) then
        UI.set_tooltip(t_line)
    end
    cy = cy + tl_h

    local app_lbl = UI.fit_label(UI.fonts.xs, w - 10, "Append to Stack", "Append")
    if UI.button(id_prefix .. "_append", app_lbl, x, cy, w, 26, {
        primary = tgt.ok, ghost = not tgt.ok, align = "center", font = UI.fonts.xs,
        tooltip = "Append preset stages to the end of the active FX stack",
    }) then
        safe_apply_preset(st, cb, rec, "append")
    end
    cy = cy + 30

    local ins_lbl = UI.fit_label(UI.fonts.xs, w - 10, "Insert After Selected", "Insert After", "Insert")
    if UI.button(id_prefix .. "_ins_after", ins_lbl, x, cy, w, 24, {
        ghost = true, align = "center", font = UI.fonts.xs,
        tooltip = "Insert preset stages immediately after the currently selected effect",
    }) then
        safe_apply_preset(st, cb, rec, "insert_after")
    end
    cy = cy + 28

    if st.confirm_replace_key == rep_key then
        local cw_ok = math.floor((w - 4) * 0.68)
        local conf_lbl = UI.fit_label(UI.fonts.xs, cw_ok - 6, string.format("Confirm Replace %d fx?", cur_count), string.format("Replace %d fx?", cur_count), "Confirm")
        if UI.button(id_prefix .. "_rep_ok", conf_lbl, x, cy, cw_ok, 26, {
            danger = true, align = "center", font = UI.fonts.xs,
            tooltip = string.format("Click to replace %d existing effect(s) on %s", cur_count, tostring(tgt.label or "target")),
        }) then
            safe_apply_preset(st, cb, rec, "replace")
        end
        if UI.button(id_prefix .. "_rep_no", "Cancel", x + cw_ok + 4, cy, w - cw_ok - 4, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
            st.confirm_replace_key = nil
        end
    else
        local rep_lbl = UI.fit_label(UI.fonts.xs, w - 10, string.format("Replace Stack (%d fx)", cur_count), string.format("Replace (%d fx)", cur_count), "Replace")
        if UI.button(id_prefix .. "_rep", rep_lbl, x, cy, w, 26, {
            ghost = true, align = "center", font = UI.fonts.xs,
            tooltip = string.format("Replace all %d existing effect(s) on target (asks confirmation first)", cur_count),
        }) then
            local ok_v, err_v = validate_preset_target(cb)
            if not ok_v then
                st.confirm_replace_key = nil
                if cb and cb.notify then cb.notify("Cannot replace stack: " .. tostring(err_v), true) end
            else
                st.confirm_replace_key = rep_key
            end
        end
    end
    cy = cy + 30

    return cy - y
end

function PresetLab.reload(engine)
    local reply = engine:get_presets_v2()
    if reply and reply.presets then
        PresetLab.state.records = reply.presets
        PresetLab.state.loaded = true
        if not PresetLab.state.selected_id and #reply.presets > 0 then
            PresetLab.state.selected_id = reply.presets[1].preset_id
        end
    end
end

function PresetLab.create_blank_draft(name)
    local st = PresetLab.state
    local nm = (name and name ~= "") and name or ("My Preset " .. tostring(os.time() % 1000))
    st.draft = {
        preset_id = "usr:" .. (nm:lower():gsub("[^a-z0-9]+", "_")) .. "_" .. tostring(os.time() % 100000),
        name = nm,
        description = "Custom user preset",
        builtin = false,
        favorite = false,
        revision = 1,
        stages = json.array({}),
        macros = json.array({}),
    }
    st.draft_stage_idx = 0
    st.draft_dirty = true
    st.draft_needs_render = true
    st.draft_sig = nil
    st.confirm_replace_key = nil
end

function PresetLab.handle_text(t)
    local st = PresetLab.state
    if st.draft and UI.focused_input_id == "pl_draft_name" then
        st.draft.name = UI.text_edit_insert("pl_draft_name", st.draft.name or "", t)
        st.draft_dirty = true
        return true
    end
    if not st.draft and UI.focused_input_id == "pl_search" then
        st.search_query = UI.text_edit_insert("pl_search", st.search_query or "", t)
        st.list_scroll = 0
        return true
    end
    if st.draft then
        local GI = load_glitch_inspector()
        if GI and GI.handle_text then
            local handled, mutated = GI.handle_text(t)
            if mutated then
                st.draft_dirty = true
                st.draft_needs_render = true
            end
            if handled then return true end
        end
    end
    return false
end

function PresetLab.handle_key(key)
    local st = PresetLab.state
    if st.draft and UI.focused_input_id == "pl_draft_name" then
        local cur = st.draft.name or ""
        local nt, _, submitted, cancelled = UI.text_edit_key("pl_draft_name", cur, key)
        if nt ~= cur then
            st.draft.name = nt
            st.draft_dirty = true
        end
        if submitted or cancelled then
            UI.focused_input_id = nil
        end
        return true
    end
    if not st.draft and UI.focused_input_id == "pl_search" then
        local cur = st.search_query or ""
        local nt, handled, submitted, cancelled = UI.text_edit_key("pl_search", cur, key)
        if nt ~= cur then
            st.search_query = nt
            st.list_scroll = 0
        end
        if submitted or cancelled then
            UI.focused_input_id = nil
        end
        return handled or true
    end
    if st.draft then
        local GI = load_glitch_inspector()
        if GI and GI.handle_key then
            local handled, mutated = GI.handle_key(key)
            if mutated then
                st.draft_dirty = true
                st.draft_needs_render = true
            end
            if handled then return true end
        end
    end
    return false
end

function PresetLab.open_draft_from_record(rec, fork_copy)
    local st = PresetLab.state
    local d = deep_copy(rec)
    if fork_copy or d.builtin then
        d.builtin = false
        local base_id = rec.preset_id or "custom"
        local stamp = os.time() % 100000
        d.name = (rec.name or "Preset") .. " (Custom)"
        d.preset_id = "usr:" .. (d.name:lower():gsub("[^a-z0-9]+", "_")) .. "_" .. tostring(stamp)
        d.revision = 1
        d.origin = { base_preset_id = base_id, base_revision = rec.revision or 1 }
    end
    st.draft = d
    st.draft_stage_idx = (#(d.stages or {}) > 0) and 1 or 0
    st.draft_dirty = fork_copy or false
    st.draft_needs_render = true
    st.draft_sig = compute_draft_sig(d)
    st.stages_scroll = 0
    st.insp_scroll = 0
    st.confirm_replace_key = nil
end

function PresetLab.create_draft_from_stack(name, stages)
    local st = PresetLab.state
    local stamp = os.time() % 100000
    local clean_stages = {}
    for i, l in ipairs(stages or {}) do
        clean_stages[#clean_stages + 1] = {
            local_id = "stage_" .. tostring(i),
            layer = deep_copy(l),
        }
    end
    st.draft = {
        format = "undithered.preset",
        schema_version = 2,
        preset_id = "usr:" .. (name:lower():gsub("[^a-z0-9]+", "_")) .. "_" .. tostring(stamp),
        revision = 1,
        name = name,
        description = "Custom multi-pass recipe captured from active stack",
        author = "User",
        kind = (#clean_stages > 1) and "effect_stack" or "effect",
        builtin = false,
        favorite = false,
        tags = { "custom" },
        requires_temporal = false,
        stages = clean_stages,
        macros = {},
    }
    st.draft_stage_idx = (#clean_stages > 0) and 1 or 0
    st.draft_dirty = true
    st.draft_needs_render = true
    st.draft_sig = compute_draft_sig(st.draft)
    st.stages_scroll = 0
    st.insp_scroll = 0
    st.confirm_replace_key = nil
end

function PresetLab.draw(gx, gy, gw, gh, engine, catalog, cb)
    local st = PresetLab.state
    if not st.loaded then PresetLab.reload(engine) end

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", gx, gy, gw, gh)

    -- Header bar (right buttons measured first so left title / name input NEVER collide)
    local hh = 46
    UI.dotted_hline(gx, gy + hh, gw)
    local bx = gx + gw - 16
    if st.draft then
        local narrow_hdr = (gw < 660)
        local w_back = narrow_hdr and 62 or 122
        local w_copy = narrow_hdr and 56 or 84
        local w_save = narrow_hdr and 60 or 96
        if UI.button("pl_close_d", narrow_hdr and "Back" or "Back to Library", bx - w_back, gy + 9, w_back, 28, { ghost = true, align = "center", font = UI.fonts.xs }) then
            st.draft = nil
            st.draft_dirty = false
            st.confirm_replace_key = nil
        end
        bx = bx - w_back - 8
        if UI.button("pl_save_new", narrow_hdr and "Copy" or "Save Copy", bx - w_copy, gy + 9, w_copy, 28, { ghost = true, align = "center", font = UI.fonts.xs }) then
            local copy = deep_copy(st.draft)
            copy.builtin = false
            copy.revision = 1
            copy.name = (copy.name or "Custom") .. " v2"
            copy.preset_id = "usr:" .. (copy.name:lower():gsub("[^a-z0-9]+", "_")) .. "_" .. tostring(os.time() % 10000)
            normalize_preset_draft(copy)
            local res = engine:save_preset_v2(copy)
            if res and res.ok then
                PresetLab.reload(engine)
                st.draft = copy
                st.draft_dirty = false
                cb.notify("saved preset copy: " .. copy.name)
            else
                cb.notify("save failed: " .. tostring(res and res.error), true)
            end
        end
        bx = bx - w_copy - 6
        if UI.button("pl_save", narrow_hdr and "Save" or "Save Preset", bx - w_save, gy + 9, w_save, 28, { primary = true, align = "center", font = UI.fonts.xs }) then
            st.draft.builtin = false
            if not st.draft.name or st.draft.name == "" then st.draft.name = "My Custom Preset" end
            st.draft.revision = (st.draft.revision or 0) + 1
            normalize_preset_draft(st.draft)
            local res = engine:save_preset_v2(st.draft)
            if res and res.ok then
                PresetLab.reload(engine)
                st.draft_dirty = false
                cb.notify("saved preset '" .. tostring(st.draft.name) .. "' (rev " .. tostring(st.draft.revision) .. ")")
            else
                cb.notify("save failed: " .. tostring(res and res.error), true)
            end
        end
        local right_start_x = bx - w_save
        if st.draft then
            love.graphics.setFont(UI.fonts.title)
            UI.set_color(UI.theme.text)
            local hdr_lbl = (gw < 560) and "LAB:" or "PRESET LAB:"
            local hdr_w = UI.fonts.title:getWidth(hdr_lbl)
            love.graphics.print(hdr_lbl, gx + 16, gy + 12)
            local name_x = gx + 16 + hdr_w + 10
            local name_w = math.max(56, math.min(260, right_start_x - name_x - 12))
            UI.text_box("pl_draft_name", st.draft.name or "", "Preset name…", name_x, gy + 9, name_w, 28, {
                font = UI.fonts.sm,
                tooltip = "Click to rename this custom preset",
                on_change = function(nv)
                    st.draft.name = nv
                    st.draft_dirty = true
                end,
            })
        end
    else
        local narrow_hdr = (gw < 680)
        local w_imp = narrow_hdr and 64 or 96
        local w_new = narrow_hdr and 64 or 104
        local w_stk = narrow_hdr and 96 or 144
        if UI.button("pl_imp", narrow_hdr and "Import" or "Import .json", bx - w_imp, gy + 9, w_imp, 28, { ghost = true, align = "center", font = UI.fonts.xs }) then
            local path, dlg_err = Dialogs.open_file("Import Preset JSON", "Ditherall Preset", "*.json")
            if dlg_err then cb.notify(dlg_err, true)
            elseif path then
                local f = io.open(path, "r")
                if f then
                    local raw = f:read("*a"); f:close()
                    local parsed = engine:parse_preset_json(raw)
                    if parsed and parsed.ok and parsed.preset then
                        PresetLab.open_draft_from_record(parsed.preset, true)
                        cb.notify("imported into Preset Lab draft")
                    else
                        cb.notify("import failed: " .. tostring(parsed and parsed.error), true)
                    end
                end
            end
        end
        bx = bx - w_imp - 8
        if UI.button("pl_new_blank", narrow_hdr and "+ New" or "+ New Preset", bx - w_new, gy + 9, w_new, 28, { ghost = true, align = "center", font = UI.fonts.xs, tooltip = "Create a brand-new blank custom preset from scratch" }) then
            PresetLab.create_blank_draft("My New Preset")
            UI.focused_input_id = "pl_draft_name"
        end
        bx = bx - w_new - 8
        if UI.button("pl_from_cur", narrow_hdr and "+ Save Stack" or "+ Save Active Stack", bx - w_stk, gy + 9, w_stk, 28, { primary = true, align = "center", font = UI.fonts.xs, tooltip = "Create a new preset from the currently active FX stack" }) then
            local stack = cb.get_active_stack()
            PresetLab.create_draft_from_stack("My Custom Look", stack)
            UI.focused_input_id = "pl_draft_name"
        end
        local right_start_x = bx - w_stk
        love.graphics.setFont(UI.fonts.title)
        UI.set_color(UI.theme.text)
        local lib_title = "PRESET LIBRARY (" .. tostring(#st.records) .. ")"
        love.graphics.print(UI.truncate(UI.fonts.title, lib_title, math.max(40, right_start_x - (gx + 16) - 12)), gx + 16, gy + 12)
    end

    local body_y = gy + hh + 6
    local body_h = gh - hh - 10

    -- =======================================================================
    -- MODE A: DRAFT EDITOR (3 columns: Effect Stack | Isolated Preview | Inspector)
    -- =======================================================================
    if st.draft then
        -- Detect external stage/algorithm mutations (e.g. Popovers -> dispatch("fx.add_canonical" / "fx.change_algo"))
        local cur_sig = compute_draft_sig(st.draft)
        if st.draft_sig ~= cur_sig then
            st.draft_sig = cur_sig
            st.draft_needs_render = true
        end

        local col1_w = (gw < 820) and math.min(248, math.floor(gw * 0.27)) or 248
        local col3_w = (gw < 820) and math.min(326, math.floor(gw * 0.36)) or 326
        local col2_w = math.max(120, gw - col1_w - col3_w - 36)
        local c1x = gx + 10
        local c2x = c1x + col1_w + 8
        local c3x = c2x + col2_w + 8

        -- Column 1: Recipe Stages + Macros (scrollable above fixed Apply footer!)
        UI.dotted_rect(c1x, body_y, col1_w, body_h)
        local c1_tgt_ok, c1_tgt_res = validate_preset_target(cb)
        local c1_t_line = (c1_tgt_ok and "TARGET: " or "NO TARGET: ") .. tostring((c1_tgt_ok and c1_tgt_res.label) or c1_tgt_res or "No Target")
        local _, c1_tl_lines = UI.fonts.xs:getWrap(c1_t_line, math.max(40, col1_w - 16))
        local c1_tl_h = math.max(1, math.min(2, #c1_tl_lines)) * (UI.fonts.xs:getHeight() + 2) + 5
        local footer_h = c1_tl_h + 94
        local c1_scroll_y = body_y + 4
        local c1_scroll_h = math.max(80, body_h - footer_h - 8)
        local c1_inner_w = col1_w - 22 -- leave 6px gutter for scrollbar

        UI.register_scroll_region("preset_lab_stages", c1x, c1_scroll_y, col1_w, c1_scroll_h, 10, function(wdy)
            st.stages_scroll = math.max(0, math.min(st.stages_max_scroll or 0, (st.stages_scroll or 0) - wdy * 34))
            return true
        end)

        UI.push_clip(c1x + 1, c1_scroll_y, col1_w - 2, c1_scroll_h)
        local c1_y0 = c1_scroll_y + 6 - (st.stages_scroll or 0)
        local cy = c1_y0
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(UI.truncate(UI.fonts.xs, "RECIPE STAGES (" .. tostring(#(st.draft.stages or {})) .. ")", math.max(0, c1_inner_w - 4)), c1x + 10, cy)
        cy = cy + 18

        local stages = st.draft.stages or {}
        for i, stage in ipairs(stages) do
            local l = stage.layer or {}
            local is_sel = (st.draft_stage_idx == i)
            local rh = 26
            UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface)
            love.graphics.rectangle("fill", c1x + 8, cy, c1_inner_w, rh)
            if is_sel then UI.solid_rect_outline(c1x + 8, cy, c1_inner_w, rh, UI.theme.kf_active)
            else UI.dotted_rect(c1x + 8, cy, c1_inner_w, rh) end

            if UI.button("pl_en_" .. i, l.enabled ~= false and "*" or " ", c1x + 11, cy + 3, 18, 20, { ghost = true, active = l.enabled ~= false, font = UI.fonts.xs, align = "center" }) then
                l.enabled = not (l.enabled ~= false); st.draft_dirty = true; st.draft_needs_render = true
            end
            if UI.in_rect(c1x + 30, cy, c1_inner_w - 78, rh) and UI.pressed then
                st.draft_stage_idx = i
            end
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(is_sel and UI.theme.kf_active or UI.theme.text)
            local lbl = UI.truncate(UI.fonts.xs, (l.name or l.kind or "stage"):lower(), math.max(24, c1_inner_w - 88))
            love.graphics.print(lbl, c1x + 33, cy + 6)
            if UI.button("pl_up_" .. i, "^", c1x + 8 + c1_inner_w - 52, cy + 3, 16, 20, { ghost = true, disabled = (i <= 1), font = UI.fonts.xs, align = "center" }) and i > 1 then
                stages[i], stages[i - 1] = stages[i - 1], stages[i]
                st.draft_stage_idx = i - 1; st.draft_dirty = true; st.draft_needs_render = true
            end
            if UI.button("pl_dn_" .. i, "v", c1x + 8 + c1_inner_w - 35, cy + 3, 16, 20, { ghost = true, disabled = (i >= #stages), font = UI.fonts.xs, align = "center" }) and i < #stages then
                stages[i], stages[i + 1] = stages[i + 1], stages[i]
                st.draft_stage_idx = i + 1; st.draft_dirty = true; st.draft_needs_render = true
            end
            if UI.button("pl_dl_" .. i, "x", c1x + 8 + c1_inner_w - 18, cy + 3, 16, 20, { danger = true, font = UI.fonts.xs, align = "center" }) then
                table.remove(stages, i)
                st.draft_stage_idx = math.max(0, math.min(st.draft_stage_idx, #stages))
                st.draft_dirty = true; st.draft_needs_render = true
                break
            end
            cy = cy + rh + 4
        end

        cy = cy + 6
        -- UX-33: Replace truncated 6-button quick-add grid with ONE [+ Add Stage…] button opening Popovers.open_effect_picker!
        if UI.button("pl_add_stage", "+ Add Stage…", c1x + 8, cy, c1_inner_w, 26, {
            primary = true, font = UI.fonts.xs, align = "center",
            tooltip = "Search & add any of the 31 Effects or 53 Dither Algorithms as a recipe stage",
        }) then
            Popovers.open_effect_picker(
                { x = c1x + 8, y = cy, w = c1_inner_w, h = 26 },
                {
                    scope = "preset_draft",
                    owner_id = st.draft_stage_idx or 0,
                    breadcrumb = "Preset Draft > " .. tostring(st.draft.name or "Draft"),
                },
                { catalog = catalog, bridge = engine }
            )
        end
        cy = cy + 32

        -- Macros section with interactive authoring (+ Add Macro / Delete — QA-014!)
        UI.dotted_hline(c1x + 8, cy, c1_inner_w); cy = cy + 8
        love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.kf_active)
        love.graphics.print(UI.truncate(UI.fonts.xs, "MACRO KNOBS (" .. tostring(#(st.draft.macros or {})) .. ")", math.max(0, c1_inner_w - 66)), c1x + 10, cy)
        if UI.button("pl_mac_add", "+ Macro", c1x + 8 + c1_inner_w - 60, cy - 2, 60, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            st.draft.macros = st.draft.macros or json.array()
            local sel_s = stages[st.draft_stage_idx]
            if sel_s and sel_s.layer then
                local sch = (cb.find_effect_schema and cb.find_effect_schema(sel_s.layer.kind)) or find_schema_in_catalog(catalog, sel_s.layer.kind)
                local target_p = nil
                for _, ps in ipairs((sch and sch.params) or {}) do
                    if ps.kind == "float" or ps.kind == "int" then target_p = ps; break end
                end
                local midx = #st.draft.macros + 1
                local mmin = (target_p and target_p.min) or 0.0
                local mmax = (target_p and target_p.max) or 1.0
                local mdef = (target_p and target_p.default_num) or 0.5
                st.draft.macros[midx] = json.object({
                    id = "macro_" .. tostring(midx),
                    label = target_p and target_p.label or ("Intensity " .. tostring(midx)),
                    min = mmin,
                    max = mmax,
                    default = mdef,
                    value = mdef,
                    targets = json.array({
                        json.object({
                            stage_local_id = sel_s.local_id or ("stage_" .. tostring(st.draft_stage_idx)),
                            param = target_p and target_p.id or "opacity",
                            scale = 1.0,
                            offset = 0.0,
                        }),
                    }),
                })
                st.draft_dirty = true; st.draft_needs_render = true
            end
        end
        cy = cy + 20
        for mi, m in ipairs(st.draft.macros or {}) do
            local nv, ch, sh = UI.slider("pl_mac_" .. mi, m.label or m.id, m.value ~= nil and m.value or (m.default or 0.5), m.min or 0, m.max or 1, c1x + 8, cy, c1_inner_w - 22, { default = m.default or 0.5 })
            if UI.button("pl_mac_d_" .. mi, "x", c1x + 8 + c1_inner_w - 18, cy + 4, 16, 18, { danger = true, font = UI.fonts.xs, align = "center" }) then
                table.remove(st.draft.macros, mi)
                st.draft_dirty = true; st.draft_needs_render = true
                break
            end
            if ch then m.value = nv; st.draft_dirty = true; st.draft_needs_render = true end
            cy = cy + sh
        end

        local c1_content_h = (cy - c1_y0) + 16
        UI.pop_clip()
        st.stages_max_scroll = math.max(0, c1_content_h - c1_scroll_h)
        st.stages_scroll = math.max(0, math.min(st.stages_max_scroll, st.stages_scroll or 0))
        local nss, ssch = UI.draw_scrollbar("preset_lab_stages_sb", c1x, c1_scroll_y, col1_w, c1_scroll_h, st.stages_scroll, c1_content_h)
        if ssch then st.stages_scroll = nss end

        -- Bottom Apply to Active Workspace buttons (Consistent Append / Insert After Selected / Replace with N-fx Confirm! UX-34)
        local ab_y = body_y + body_h - footer_h
        UI.dotted_hline(c1x + 8, ab_y - 4, col1_w - 16)
        draw_apply_actions("pl_draft", st, cb, st.draft, c1x + 8, ab_y + 2, col1_w - 16)

        -- Column 2: Isolated Live Preview Canvas (Current Frame vs Test Chart toggle — ENG-T21 / QA-031!)
        UI.dotted_rect(c2x, body_y, col2_w, body_h)
        local pctx = (cb.get_preview_context and cb.get_preview_context()) or { workspace = "image", frame = 0, source_name = "" }
        local is_vid_ws = (pctx.workspace == "video")
        local ctx_sig = tostring(pctx.workspace) .. ":" .. tostring(pctx.frame or 0) .. ":" .. tostring(pctx.source_name or "") .. ":" .. tostring(pctx.state_rev or 0)
        if st.last_preview_ctx ~= ctx_sig then
            st.last_preview_ctx = ctx_sig
            st.draft_needs_render = true
        end
        local src_t_y = body_y + 8
        local cur_x, cur_w, tst_x, tst_w, exp_x, exp_w
        local cur_lbl, tst_lbl, exp_lbl
        if col2_w < 310 then
            local inner2 = math.max(60, col2_w - 20)
            local gap2 = 4
            local bw3 = math.floor((inner2 - gap2 * 2) / 3)
            cur_x, cur_w, cur_lbl = c2x + 10, bw3, "Frame"
            tst_x, tst_w, tst_lbl = cur_x + bw3 + gap2, bw3, "Chart"
            exp_x, exp_w, exp_lbl = tst_x + bw3 + gap2, inner2 - bw3 * 2 - gap2 * 2, "Export"
        else
            cur_w = math.min(116, math.max(88, math.floor((col2_w - 30) * 0.34)))
            tst_w = math.min(96, math.max(76, math.floor((col2_w - 30) * 0.28)))
            cur_x, cur_lbl = c2x + 10, "Current Frame"
            tst_x, tst_lbl = cur_x + cur_w + 5, "Test Chart"
            exp_x = tst_x + tst_w + 8
            exp_w = (c2x + col2_w - 10) - exp_x
            exp_lbl = exp_w >= 176 and "Export .ditherall-preset.json" or "Export .json"
        end
        if UI.button("pl_src_cur", cur_lbl, cur_x, src_t_y, cur_w, 22, { active = st.use_current_image, ghost = not st.use_current_image, font = UI.fonts.xs, align = "center" }) then
            st.use_current_image = true; st.draft_needs_render = true
        end
        if UI.button("pl_src_tst", tst_lbl, tst_x, src_t_y, tst_w, 22, { active = not st.use_current_image, ghost = st.use_current_image, font = UI.fonts.xs, align = "center" }) then
            st.use_current_image = false; st.draft_needs_render = true
        end
        if exp_w >= 36 then
            local fit_exp = UI.fit_label(UI.fonts.xs, exp_w - 6, exp_lbl, "Export .json", "Export")
            if UI.button("pl_exp_json", fit_exp, exp_x, src_t_y, exp_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Export preset as .ditherall-preset.json" }) then
                local p, dlg_err = Dialogs.save_file("Export Preset v2", "look.ditherall-preset.json", "Ditherall Preset", "*.json")
                if dlg_err then cb.notify(dlg_err, true)
                elseif p then
                    local f = io.open(p, "w")
                    if f then f:write(json.encode(st.draft)); f:close(); cb.notify("exported preset json") end
                end
            end
        end

        if st.draft_needs_render then
            normalize_preset_draft(st.draft)
            if st.draft_img and st.draft_img.release then pcall(st.draft_img.release, st.draft_img) end
            local has_gl, dgg = preset_has_glitch(st.draft)
            local draft_ref_f = (has_gl and type(dgg) == "table" and tonumber(dgg.preview_ref_frame)) or nil
            if has_gl and draft_ref_f and engine and engine.render_preset_draft_at_frame then
                st.draft_img = engine:render_preset_draft_at_frame(st.draft, st.use_current_image, math.max(0, math.floor(draft_ref_f)), 480, 320)
            else
                st.draft_img = engine:render_preset_draft(st.draft, st.use_current_image, 480, 320)
            end
            st.draft_needs_render = false
        end
        if st.draft_img then
            local pw, ph = st.draft_img:getDimensions()
            local avail_w, avail_h = col2_w - 24, body_h - 72
            local sc = math.min(avail_w / pw, avail_h / ph)
            local dw, dh = pw * sc, ph * sc
            local ix = math.floor(c2x + (col2_w - dw) * 0.5)
            local iy = math.floor(body_y + 38 + (avail_h - dh) * 0.5)
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(st.draft_img, ix, iy, 0, sc, sc)
            UI.dotted_rect(ix - 1, iy - 1, dw + 2, dh + 2)
        end
        -- Source readout footer under preview canvas (QA-031)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local src_base = (pctx.source_name and pctx.source_name:match("([^/]+)$")) or pctx.source_name or ""
        local src_note = st.use_current_image
            and (is_vid_ws and ("PREVIEW SOURCE: Current Frame #" .. tostring(pctx.frame or 0) .. (src_base ~= "" and (" · " .. src_base) or "") .. " (480x320 draft)")
                 or ("PREVIEW SOURCE: Current Frame" .. (src_base ~= "" and (" · " .. src_base) or "") .. " (480x320 draft)"))
            or "PREVIEW SOURCE: Test Chart (480x320 draft)"
        local src_w = math.max(0, col2_w - 24)
        local src_y = body_y + body_h - 20
        love.graphics.printf(UI.truncate(UI.fonts.xs, src_note, src_w), c2x + 12, src_y, src_w, "center")
        if UI.in_rect(c2x + 12, src_y - 2, src_w, 18) then
            UI.set_tooltip(src_note)
        end

        -- Column 3: Schema-Driven Inspector for Selected Stage (Visible scroll region + scrollbar!)
        UI.dotted_rect(c3x, body_y, col3_w, body_h)
        local c3_inner_w = col3_w - 26 -- reserve 6px gutter for visible scrollbar
        UI.register_scroll_region("preset_lab_insp", c3x, body_y, col3_w, body_h, 10, function(wdy)
            st.insp_scroll = math.max(0, math.min(st.insp_max_scroll or 0, (st.insp_scroll or 0) - wdy * 34))
            return true
        end)
        local sel_stage = stages[st.draft_stage_idx]
        if sel_stage and sel_stage.layer then
            local l = sel_stage.layer
            local schema = (cb.find_effect_schema and cb.find_effect_schema(l.kind)) or find_schema_in_catalog(catalog, l.kind)
            local dither_ai = (l.kind == "Dither" and l.dither_config and l.dither_config.dither)
                and find_algo_info(catalog, l.dither_config.dither.algorithm)
                or nil
            local is_sp_dither = (l.kind == "Dither" and l.dither_config and l.dither_config.dither
                and l.dither_config.dither.algorithm == "SpectralPhosphor")
            UI.push_clip(c3x + 2, body_y + 2, col3_w - 4, body_h - 4)
            local iy0 = body_y + 10 - (st.insp_scroll or 0)
            local iy = iy0
            love.graphics.setFont(UI.fonts.sm); UI.set_color(UI.theme.kf_active)
            love.graphics.print(UI.truncate(UI.fonts.sm, "STAGE: " .. (l.name or l.kind), c3_inner_w), c3x + 10, iy); iy = iy + 22
            local op, cop, hop = UI.slider("pl_op", "stage opacity", l.opacity or 1.0, 0.0, 1.0, c3x + 10, iy, c3_inner_w, { default = 1.0 })
            if cop then l.opacity = op; st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + hop
            if l.kind == "AdvancedGlitch" then
                local GI = load_glitch_inspector()
                if GI and GI.draw then
                    local draft_state = {
                        bridge = engine,
                        catalog = catalog,
                        status = {
                            current_frame = (l.glitch_group and tonumber(l.glitch_group.preview_ref_frame)) or 0,
                            nle_total_frames = 150,
                            active_comp_frames = 150,
                        },
                        nle = { tracks = {} },
                    }
                    local fx_ctx = {
                        scope = "preset_draft",
                        owner_id = st.draft_stage_idx or 1,
                        comp_id = nil,
                        clip_id = nil,
                    }
                    local function draft_anim_slider(id, lbl, _path, val, mn, mx, sx, sy, sw, opts)
                        return UI.slider(id, lbl, val, mn, mx, sx, sy, sw, opts)
                    end
                    local function draft_dispatch(act, payload)
                        if act == "glitch.apply_preset" and type(payload) == "table" and payload.preset_id then
                            local target_pid = "builtin:glitch_" .. tostring(payload.preset_id)
                            for _, r in ipairs(st.records or {}) do
                                if r.preset_id == target_pid or r.preset_id == payload.preset_id then
                                    local r_stage = r.stages and r.stages[1]
                                    if r_stage and r_stage.layer and type(r_stage.layer.glitch_group) == "table" then
                                        l.glitch_group = deep_copy(r_stage.layer.glitch_group)
                                        normalize_glitch_group_shapes(l.glitch_group)
                                        l.name = payload.preset_name or r.name or l.name
                                        st.draft_dirty = true
                                        st.draft_needs_render = true
                                        return { ok = true }
                                    end
                                end
                            end
                        elseif act == "ui.notify" or act == "ui.notify_ok" then
                            if cb and cb.notify then cb.notify(tostring(payload or "")) end
                        elseif act == "ui.notify_err" then
                            if cb and cb.notify then cb.notify(tostring(payload or ""), true) end
                        elseif act == "nle.commit_live" or act == "nle.preview_live" then
                            st.draft_dirty = true
                            st.draft_needs_render = true
                        end
                        return { ok = false }
                    end
                    local ny_g, g_ch = GI.draw(l, fx_ctx, c3x + 10, iy, c3_inner_w, draft_state, draft_dispatch, draft_anim_slider, function() end)
                    iy = ny_g
                    if g_ch then
                        normalize_glitch_group_shapes(l.glitch_group)
                        st.draft_dirty = true
                        st.draft_needs_render = true
                    end
                elseif type(l.glitch_group) == "table" then
                    local gg = l.glitch_group
                    local mm, mmc, mmh = UI.slider("pl_gl_mm", "master mix", gg.master_mix or 1.0, 0.0, 1.0, c3x + 10, iy, c3_inner_w, { default = 1.0 })
                    if mmc then gg.master_mix = mm; st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + mmh
                    local sd, sdc, sdh = UI.slider("pl_gl_sd", "seed", gg.seed or 4287, 0, 99999, c3x + 10, iy, c3_inner_w, { int = true, default = 4287 })
                    if sdc then gg.seed = math.floor(sd); st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + sdh
                    local rf, rfc, rfh = UI.slider("pl_gl_rf", "preview frame", gg.preview_ref_frame or 0, 0, 120, c3x + 10, iy, c3_inner_w, { int = true, default = 0 })
                    if rfc then gg.preview_ref_frame = math.floor(rf); st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + rfh
                end
            elseif not is_sp_dither and schema then
                local chg, ph = Inspector.draw_layer_params(l, schema, c3x + 10, iy, c3_inner_w, make_draft_inspector_callbacks(st, dither_ai))
                if chg then st.draft_dirty = true; st.draft_needs_render = true end
                iy = iy + ph
            end
            -- Nested Dither Stage Controls right inside Preset Lab (UX-33: [Change Algorithm…] via Popovers.open_algo_picker!)
            if l.kind == "Dither" and l.dither_config and l.dither_config.dither then
                local dc = l.dither_config
                local algo_id = dc.dither.algorithm or "Bayer4"
                local algo_lbl = (dither_ai and dither_ai.name) or algo_id
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.accent or UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, "ALGORITHM: " .. tostring(algo_lbl), c3_inner_w), c3x + 10, iy + 2)
                iy = iy + 18
                if UI.button("pl_da_chg", "Change Algorithm…", c3x + 10, iy, c3_inner_w, 24, {
                    font = UI.fonts.xs, align = "center",
                    tooltip = "Browse & search all 53 Dither Algorithms in-place",
                }) then
                    Popovers.open_algo_picker(
                        { x = c3x + 10, y = iy, w = c3_inner_w, h = 24 },
                        {
                            scope = "preset_draft",
                            owner_id = st.draft_stage_idx,
                            effect_id = l.id or st.draft_stage_idx,
                            breadcrumb = "Preset Draft > Stage #" .. tostring(st.draft_stage_idx) .. " (" .. tostring(l.name or l.kind) .. ")",
                        },
                        algo_id
                    )
                end
                iy = iy + 30
                if algo_id ~= "SpectralPhosphor" and algo_cap(dither_ai, "uses_spread", false) then
                    local spv, csp, hsp = UI.slider("pl_d_sp", "spread", dc.dither.spread or 0.45, 0.0, 2.0, c3x + 10, iy, c3_inner_w, { default = 0.45 })
                    if csp then dc.dither.spread = spv; st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + hsp
                end
                if algo_id ~= "SpectralPhosphor" and algo_cap(dither_ai, "uses_threshold_bias", false) then
                    local tbv, ctb, htb = UI.slider("pl_d_tb", "threshold bias", dc.dither.threshold_bias or 0.0, -0.5, 0.5, c3x + 10, iy, c3_inner_w, { default = 0.0 })
                    if ctb then dc.dither.threshold_bias = tbv; st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + htb
                end
                if algo_id == "SpectralPhosphor" then
                    dc.dither.spectral = dc.dither.spectral or Inspector.default_spectral_settings()
                    local s_sch = (cb.find_effect_schema and cb.find_effect_schema("SpectralPhosphor")) or find_schema_in_catalog(catalog, "SpectralPhosphor")
                    local schg, sph = Inspector.draw_spectral_dither(dc.dither.spectral, s_sch, c3x + 10, iy, c3_inner_w, nil)
                    if schg then st.draft_dirty = true; st.draft_needs_render = true end
                    iy = iy + sph
                end
            end
            if schema and schema.supports_gradient then
                local ng, gchg, gh_ed = Inspector.draw_gradient_editor("pl_grad_" .. st.draft_stage_idx, l.gradient, c3x + 10, iy, c3_inner_w, nil)
                if gchg then l.gradient = ng; st.draft_dirty = true; st.draft_needs_render = true end
                iy = iy + gh_ed
            end
            if schema and schema.supports_mask then
                local mchg, mh = Inspector.draw_mask_editor(l, c3x + 10, iy, c3_inner_w)
                if mchg then st.draft_dirty = true; st.draft_needs_render = true end
                iy = iy + mh
            end
            local insp_content_h = (iy - iy0) + 24
            UI.pop_clip()
            st.insp_max_scroll = math.max(0, insp_content_h - body_h)
            st.insp_scroll = math.max(0, math.min(st.insp_max_scroll, st.insp_scroll or 0))
            local nis, isch = UI.draw_scrollbar("preset_lab_insp_sb", c3x, body_y, col3_w, body_h, st.insp_scroll, insp_content_h)
            if isch then st.insp_scroll = nis end
        else
            love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_muted)
            love.graphics.printf("Select or add a stage on the left.", c3x + 12, body_y + 16, math.max(40, col3_w - 24), "left")
        end
        return
    end

    -- =======================================================================
    -- MODE B: PRESET LIBRARY BROWSER (Search + Source/Category Filters + Badges + 3-Frame Contact Sheet)
    -- =======================================================================
    local fy = body_y + 4
    local fx = gx + 14
    local bar_right = gx + gw - 14

    -- Row 1: Source filter chips (All | Built-in | My Presets | Favorites) + Search box (`pl_search`)
    local src_tabs = {
        { "all", "All" },
        { "builtin", "Built-in" },
        { "user", "My Presets" },
        { "favorites", "Favorites" },
    }
    for _, ftab in ipairs(src_tabs) do
        local bw_f = math.max(58, UI.fonts.xs:getWidth(ftab[2]) + 18)
        if fx > gx + 14 and fx + bw_f > bar_right then
            fx = gx + 14
            fy = fy + 28
        end
        if UI.button("pl_f_" .. ftab[1], ftab[2], fx, fy, bw_f, 24, { active = st.filter == ftab[1], ghost = st.filter ~= ftab[1], align = "center", font = UI.fonts.xs }) then
            st.filter = ftab[1]; st.list_scroll = 0; st.confirm_replace_key = nil
        end
        fx = fx + bw_f + 5
    end
    local rem_search_w = bar_right - fx - 4
    local search_x, search_y, search_w
    if rem_search_w >= 140 then
        search_x = fx + 4
        search_y = fy
        search_w = math.min(260, rem_search_w)
    else
        fy = fy + 28
        search_x = gx + 14
        search_y = fy
        search_w = math.max(120, math.min(300, bar_right - gx - 14))
    end
    local _, search_clr = UI.text_box("pl_search", st.search_query or "", "Search presets, tags, effects…", search_x, search_y, search_w, 24, {
        font = UI.fonts.xs,
        tooltip = "Filter presets by name, tag, description, or effect kind",
        on_change = function(v)
            st.search_query = v
            st.list_scroll = 0
        end,
    })
    if search_clr then
        st.search_query = ""
        st.list_scroll = 0
    end

    -- Row 2: Category filter chips (`All | Signal & Glitch | Glitch Transitions | Dither | Look`)
    fy = fy + 28
    local cx_cat = gx + 14
    for _, cat in ipairs(CATEGORY_FILTERS) do
        local cw_c = math.max(46, UI.fonts.xs:getWidth(cat.label) + 16)
        if cx_cat > gx + 14 and cx_cat + cw_c > bar_right then
            cx_cat = gx + 14
            fy = fy + 25
        end
        if UI.button("pl_cat_" .. cat.id, cat.label, cx_cat, fy, cw_c, 21, {
            active = (st.category_filter == cat.id),
            ghost = (st.category_filter ~= cat.id),
            align = "center",
            font = UI.fonts.xs,
            tooltip = "Filter by category: " .. cat.label,
        }) then
            st.category_filter = cat.id
            st.list_scroll = 0
            st.confirm_replace_key = nil
        end
        cx_cat = cx_cat + cw_c + 5
    end

    local list = {}
    for _, rec in ipairs(st.records) do
        local keep = (st.filter == "all")
            or (st.filter == "builtin" and rec.builtin)
            or (st.filter == "user" and not rec.builtin)
            or (st.filter == "favorites" and rec.favorite)
        if keep and preset_matches_category(rec, st.category_filter) and preset_matches_search(rec, st.search_query) then
            list[#list + 1] = rec
        end
    end

    local list_y = fy + 27
    local list_h = math.max(80, (body_y + body_h) - list_y - 4)
    local detail_w = (gw < 560) and math.min(298, math.floor(gw * 0.42)) or 306
    local grid_w = math.max(160, gw - detail_w - 28)
    local grid_inner_w = grid_w - 10 -- reserve space for scrollbar
    local cols = (grid_inner_w < 360) and 1 or math.max(2, math.floor((grid_inner_w - 16) / 210))
    local gap = 10
    local card_w = math.floor((grid_inner_w - gap * (cols + 1)) / cols)
    local card_h = 112
    local total_rows = math.ceil(#list / math.max(1, cols))
    local grid_content_h = total_rows * (card_h + gap) + 16
    st.list_max_scroll = math.max(0, grid_content_h - list_h)
    st.list_scroll = math.max(0, math.min(st.list_max_scroll, st.list_scroll or 0))

    UI.register_scroll_region("preset_lab_grid", gx + 10, list_y, grid_w, list_h, 10, function(wdy)
        st.list_scroll = math.max(0, math.min(st.list_max_scroll or 0, (st.list_scroll or 0) - wdy * 44))
        return true
    end)

    UI.push_clip(gx + 10, list_y, grid_w, list_h)
    local sel_rec = nil
    if #list == 0 then
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("No presets match the active search or category filter.", gx + 20, list_y + 18, math.max(80, grid_w - 28), "left")
    end
    for i, rec in ipairs(list) do
        local r0 = math.floor((i - 1) / cols)
        local c0 = (i - 1) % cols
        local cx = gx + 14 + c0 * (card_w + gap)
        local cy = list_y + 4 + r0 * (card_h + gap) - st.list_scroll
        local is_sel = (st.selected_id == rec.preset_id)
        if is_sel then sel_rec = rec end
        if cy + card_h >= list_y - 20 and cy <= list_y + list_h + 20 then
            local fav_x = cx + card_w - 28
            local fav_y = cy + 6
            local in_fav_btn = UI.in_rect(fav_x, fav_y, 22, 20)
            local hov = UI.in_rect(cx, cy, card_w, card_h) and not in_fav_btn
            if hov then UI.set_cursor("hand", 1) end
            if hov and UI.pressed then
                if st.selected_id ~= rec.preset_id then
                    st.confirm_replace_key = nil
                    st.detail_scroll = 0
                end
                st.selected_id = rec.preset_id
                sel_rec = rec
            end
            UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", cx, cy, card_w, card_h)
            if is_sel then UI.solid_rect_outline(cx, cy, card_w, card_h, UI.theme.kf_active) else UI.dotted_rect(cx, cy, card_w, card_h) end
            UI.push_clip(cx + 1, cy + 1, card_w - 2, card_h - 2)
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(is_sel and UI.theme.kf_active or UI.theme.text)
            local nm = UI.truncate(UI.fonts.sm, rec.name or rec.preset_id, math.max(24, card_w - 42))
            love.graphics.print(nm, cx + 10, cy + 8)
            -- Persistent Favorite toggle button on every preset card (crisp ASCII glyph!)
            if UI.button("pl_fav_" .. tostring(rec.preset_id), rec.favorite and "*" or "+", fav_x, fav_y, 22, 20, {
                active = rec.favorite == true,
                ghost = not rec.favorite,
                font = UI.fonts.sm,
                align = "center",
                tooltip = rec.favorite and "Remove from Favorites" or "Add to Favorites",
            }) then
                local nf = engine and engine.toggle_preset_favorite and engine:toggle_preset_favorite(rec.preset_id)
                if nf ~= nil then
                    rec.favorite = nf
                else
                    rec.favorite = not (rec.favorite == true)
                end
            end
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            local meta = string.format("%d pass%s · %s · r%d", #(rec.stages or {}), (#(rec.stages or {}) == 1 and "" or "es"), rec.builtin and "factory" or "user", rec.revision or 1)
            love.graphics.print(UI.truncate(UI.fonts.xs, meta, math.max(24, card_w - 20)), cx + 10, cy + 28)
            local desc_w = math.max(40, card_w - 20)
            local desc_raw = rec.description or ""
            local _, dlines = UI.fonts.xs:getWrap(desc_raw, desc_w)
            local desc_draw = desc_raw
            if #dlines > 2 then
                desc_draw = dlines[1] .. "\n" .. UI.truncate(UI.fonts.xs, dlines[2] .. "…", math.max(0, desc_w))
            end
            love.graphics.printf(desc_draw, cx + 10, cy + 45, desc_w, "left")
            -- Dependency badges on cards (`Temporal`, `History`, `Flash Warning`, `Transition`)
            local pmeta = extract_preset_meta(rec)
            draw_dependency_badges(pmeta, cx + 10, cy + card_h - 22, math.max(40, card_w - 20), true)
            UI.pop_clip()
        end
    end
    UI.pop_clip()
    local nls, lsch = UI.draw_scrollbar("preset_lab_grid_sb", gx + 10, list_y, grid_w, list_h, st.list_scroll, grid_content_h)
    if lsch then st.list_scroll = nls end

    -- Right Details, Live Preview, 3-Frame Contact Sheet & Explicit Actions Pane
    local dx = gx + grid_w + 18
    UI.dotted_rect(dx, list_y, detail_w, list_h)
    UI.register_scroll_region("preset_lab_detail", dx, list_y, detail_w, list_h, 10, function(wdy)
        st.detail_scroll = math.max(0, math.min(st.detail_max_scroll or 0, (st.detail_scroll or 0) - wdy * 34))
        return true
    end)

    if not sel_rec and #list > 0 then
        sel_rec = list[1]
        st.selected_id = sel_rec.preset_id
        st.confirm_replace_key = nil
        st.detail_scroll = 0
    end
    if sel_rec then
        UI.push_clip(dx + 1, list_y + 1, detail_w - 2, list_h - 2)
        local dy0 = list_y + 10 - (st.detail_scroll or 0)
        local dy = dy0
        local inner_w = detail_w - 30 -- reserve 6px gutter for visible scrollbar
        love.graphics.setFont(UI.fonts.title); UI.set_color(UI.theme.text)
        local t_str = sel_rec.name or "Preset"
        local _, t_lines = UI.fonts.title:getWrap(t_str, inner_w)
        love.graphics.printf(t_str, dx + 12, dy, inner_w)
        dy = dy + math.max(1, #t_lines) * UI.fonts.title:getHeight() + 4

        -- Dependency badges in right detail pane (`Temporal`, `History`, `Flash Warning`, `Transition`)
        local sel_meta = extract_preset_meta(sel_rec)
        local bdg_h = draw_dependency_badges(sel_meta, dx + 12, dy, inner_w, false)
        if bdg_h > 0 then dy = dy + bdg_h + 4 end

        -- Preview source toggle (`Current Frame` vs `Test Chart`) + live cached thumbnail
        local pctx = (cb.get_preview_context and cb.get_preview_context()) or { workspace = "image", frame = 0, source_name = "", state_rev = 0 }
        local half_bw = math.floor((inner_w - 6) * 0.5)
        if UI.button("pl_lib_src_cur", "Current Frame", dx + 12, dy, half_bw, 22, { active = st.use_current_image, ghost = not st.use_current_image, font = UI.fonts.xs, align = "center" }) then
            st.use_current_image = true; st.lib_preview_sig = nil; st.draft_needs_render = true
            release_contact_sheet(st.contact_sheet); st.contact_sheet.sig = nil
        end
        if UI.button("pl_lib_src_tst", "Test Chart", dx + 12 + half_bw + 6, dy, inner_w - half_bw - 6, 22, { active = not st.use_current_image, ghost = st.use_current_image, font = UI.fonts.xs, align = "center" }) then
            st.use_current_image = false; st.lib_preview_sig = nil; st.draft_needs_render = true
            release_contact_sheet(st.contact_sheet); st.contact_sheet.sig = nil
        end
        dy = dy + 26

        local prev_w, prev_h = inner_w, 118
        local lib_sig = tostring(sel_rec.preset_id) .. "|" .. tostring(sel_rec.revision or 1) .. "|" .. tostring(st.use_current_image) .. "|" .. tostring(pctx.workspace) .. "|" .. tostring(pctx.frame or 0) .. "|" .. tostring(pctx.state_rev or 0)
        if st.lib_preview_sig ~= lib_sig and engine and engine.render_preset_draft then
            if st.lib_preview_img and st.lib_preview_img.release then pcall(st.lib_preview_img.release, st.lib_preview_img) end
            st.lib_preview_img = engine:render_preset_draft(sel_rec, st.use_current_image, 264, 152)
            st.lib_preview_sig = lib_sig
        end
        if st.lib_preview_img then
            local pw, ph = st.lib_preview_img:getDimensions()
            local sc = math.min(prev_w / pw, prev_h / ph)
            local dw, dh = pw * sc, ph * sc
            local px = math.floor(dx + 12 + (prev_w - dw) * 0.5)
            local py = math.floor(dy + (prev_h - dh) * 0.5)
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(st.lib_preview_img, px, py, 0, sc, sc)
            UI.dotted_rect(dx + 12, dy, prev_w, prev_h)
            dy = dy + prev_h + 8
        end

        -- 3-Frame Preview Contact Sheet (`Clean | Peak | Recovery`) cached lazily 1 tile per frame (§17.3)!
        local has_gl_stage = preset_has_glitch(sel_rec)
        if has_gl_stage and engine and (engine.render_preset_draft_at_frame or engine.render_preset_draft) then
            local cs = st.contact_sheet
            local cs_sig = lib_sig .. "|cs3"
            if cs.sig ~= cs_sig then
                release_contact_sheet(cs)
                cs.sig = cs_sig
                cs.frames = compute_contact_sheet_frames(sel_rec)
                cs.next_slot = 1
            end
            -- Lazy render AT MOST 1 tile per frame so the UI stays 60fps smooth with zero stalls!
            if cs.next_slot and cs.next_slot >= 1 and cs.next_slot <= 3 then
                local slot = cs.next_slot
                local f_idx = cs.frames[slot] or 0
                local tile_img = nil
                if engine.render_preset_draft_at_frame then
                    tile_img = engine:render_preset_draft_at_frame(sel_rec, st.use_current_image, f_idx, 128, 80)
                elseif engine.render_preset_draft then
                    local tmp = deep_copy(sel_rec)
                    for _, s in ipairs(tmp.stages or {}) do
                        if s.layer and type(s.layer.glitch_group) == "table" then
                            s.layer.glitch_group.preview_ref_frame = f_idx
                        end
                    end
                    normalize_preset_draft(tmp)
                    tile_img = engine:render_preset_draft(tmp, st.use_current_image, 128, 80)
                end
                cs.imgs[slot] = tile_img
                cs.next_slot = slot + 1
            end

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text_dim)
            love.graphics.print("CONTACT SHEET (CLEAN | PEAK | RECOVERY)", dx + 12, dy)
            dy = dy + 15

            local tile_gap = 4
            local tile_w = math.max(44, math.floor((inner_w - tile_gap * 2) / 3))
            local tile_h = math.max(36, math.floor(tile_w * 0.625))
            local slot_names = { "Clean", "Peak", "Recovery" }
            for si = 1, 3 do
                local tx_c = dx + 12 + (si - 1) * (tile_w + tile_gap)
                UI.set_color(UI.theme.bg)
                love.graphics.rectangle("fill", tx_c, dy, tile_w, tile_h)
                local timg = cs.imgs[si]
                if timg then
                    local iw_t, ih_t = timg:getDimensions()
                    local sc_t = math.min(tile_w / math.max(1, iw_t), tile_h / math.max(1, ih_t))
                    local dwt, dht = iw_t * sc_t, ih_t * sc_t
                    love.graphics.setColor(1, 1, 1, 1)
                    love.graphics.draw(timg, math.floor(tx_c + (tile_w - dwt) * 0.5), math.floor(dy + (tile_h - dht) * 0.5), 0, sc_t, sc_t)
                else
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.printf("…", tx_c, dy + math.floor(tile_h * 0.35), tile_w, "center")
                end
                UI.dotted_rect(tx_c, dy, tile_w, tile_h, (si == 2) and (UI.theme.accent or UI.theme.kf_active) or nil)
                local cap = string.format("%s f%d", slot_names[si], cs.frames[si] or 0)
                UI.set_color(si == 2 and (UI.theme.accent or UI.theme.text) or UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, cap, tile_w), tx_c, dy + tile_h + 2)
                if UI.in_rect(tx_c, dy, tile_w, tile_h) then
                    UI.set_tooltip(string.format("%s preview frame (f%d)", slot_names[si], cs.frames[si] or 0))
                end
            end
            dy = dy + tile_h + 20
        end

        love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_dim)
        local d_str = sel_rec.description or ""
        local _, d_lines = UI.fonts.xs:getWrap(d_str, inner_w)
        love.graphics.printf(d_str, dx + 12, dy, inner_w)
        dy = dy + math.max(1, #d_lines) * (UI.fonts.xs:getHeight() + 2) + 8

        UI.set_color(UI.theme.text_muted)
        local id_str = "ID: " .. tostring(sel_rec.preset_id or "")
        local _, id_lines = UI.fonts.xs:getWrap(id_str, inner_w)
        love.graphics.printf(id_str, dx + 12, dy, inner_w)
        dy = dy + math.max(1, #id_lines) * (UI.fonts.xs:getHeight() + 1) + 4
        love.graphics.print(UI.truncate(UI.fonts.xs, string.format("Stages: %d | Temporal: %s", #(sel_rec.stages or {}), sel_rec.requires_temporal and "yes" or "no"), math.max(0, inner_w)), dx + 12, dy); dy = dy + 20

        for idx, s in ipairs(sel_rec.stages or {}) do
            love.graphics.setColor(0.85, 0.85, 0.85, 1)
            love.graphics.print(UI.truncate(UI.fonts.xs, string.format("  %d. %s", idx, (s.layer and (s.layer.name or s.layer.kind)) or "?"), inner_w), dx + 12, dy)
            dy = dy + 16
        end
        dy = dy + 8

        local fav_lbl = sel_rec.favorite
            and UI.fit_label(UI.fonts.xs, inner_w - 10, "[*] Favorited", "[*] Favorite")
            or UI.fit_label(UI.fonts.xs, inner_w - 10, "[ ] Add to Favorites", "[ ] Favorite")
        if UI.button("pl_det_fav", fav_lbl, dx + 12, dy, inner_w, 24, { active = sel_rec.favorite == true, ghost = not sel_rec.favorite, align = "center", font = UI.fonts.xs }) then
            local nf = engine and engine.toggle_preset_favorite and engine:toggle_preset_favorite(sel_rec.preset_id)
            if nf ~= nil then sel_rec.favorite = nf else sel_rec.favorite = not (sel_rec.favorite == true) end
        end
        dy = dy + 28

        dy = dy + draw_apply_actions("pl_lib", st, cb, sel_rec, dx + 12, dy, inner_w) + 2

        local edit_lbl = sel_rec.builtin and "Fork & Edit Copy in Lab..." or "Edit in Preset Lab..."
        if UI.button("pl_act_ed", edit_lbl, dx + 12, dy, inner_w, 28, { align = "center", font = UI.fonts.xs }) then
            PresetLab.open_draft_from_record(sel_rec, sel_rec.builtin)
        end; dy = dy + 34
        if not sel_rec.builtin then
            if UI.button("pl_act_del", "Delete User Preset", dx + 12, dy, inner_w, 24, { danger = true, align = "center", font = UI.fonts.xs }) then
                if engine:delete_preset_v2(sel_rec.preset_id) then
                    st.selected_id = nil
                    st.confirm_replace_key = nil
                    PresetLab.reload(engine)
                    cb.notify("deleted user preset")
                end
            end
            dy = dy + 30
        end

        local detail_content_h = (dy - dy0) + 20
        UI.pop_clip()
        st.detail_max_scroll = math.max(0, detail_content_h - list_h)
        st.detail_scroll = math.max(0, math.min(st.detail_max_scroll, st.detail_scroll or 0))
        local nds, dsch = UI.draw_scrollbar("preset_lab_detail_sb", dx, list_y, detail_w, list_h, st.detail_scroll, detail_content_h)
        if dsch then st.detail_scroll = nds end
    end
end

function PresetLab.on_wheel(wy)
    local st = PresetLab.state
    if st.draft then
        st.insp_scroll = math.max(0, math.min(st.insp_max_scroll or 0, (st.insp_scroll or 0) - wy * 34))
    else
        st.list_scroll = math.max(0, math.min(st.list_max_scroll or 0, (st.list_scroll or 0) - wy * 44))
    end
end

return PresetLab
