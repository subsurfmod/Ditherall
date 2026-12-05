-- Kdenlive-Inspired Video Editorial Workspace (Studio Redesign Part I §6, ST-14..ST-16, ASSET-01..04, NLE-01, FU-01, FU-07, UX-17..20, UX-22, UX-45)
-- Left dock: Scrollable Searchable Project Bin (shared Assets + editable Image Compositions with explicit Linked/Original/Snapshot) | Effects
-- Center: Responsive Dual Source + Project Monitor (switches cleanly to [Source | Project] tab bar when width < 480!) + non-colliding Source I/O bar
-- Right dock: Universal Contextual Inspector (explicit Clip / Track / Master scope + linked composition metadata!)
-- Bottom: Kdenlive Editorial Timeline | Keyframes | Curves | Drivers & Loop
local UI = require("lib.ui")
local Library = require("widgets.library")
local Inspector = require("widgets.inspector")
local KTimeline = require("editor.timeline")
local AnimDock  = require("motion.workspace")

local VideoWS = {}

VideoWS.left_tab = "bin" -- "bin" | "effects"
VideoWS.bottom_tab = "timeline" -- "timeline" | "keyframes" | "curves" | "drivers"
VideoWS.left_w = 266
VideoWS.right_w = 334
VideoWS.tl_frac = 0.36
VideoWS.monitor_mode = "project" -- "project" | "dual" | "source"
VideoWS.dual_monitor = false
VideoWS._synced_dual = false
VideoWS.narrow_mon_tab = "project" -- "source" | "project" (used when center width < 480!)
VideoWS.show_scopes = false
VideoWS.scope_kind = 1 -- LumaWaveform default for video
VideoWS.source_item = nil -- { kind="asset"|"comp", key=string, name=string, duration=int, width=int, height=int }
VideoWS.source_frame = 0
VideoWS.source_in = 0
VideoWS.source_out = 90
VideoWS.bin_query = ""
VideoWS.bin_scroll = 0
VideoWS._bin_max_scroll = 0
VideoWS.other_tabs_open = false -- Closed by default: cross-tab assets & videos dropdown
VideoWS.zoom = 1.0
VideoWS.fit_mode = true
VideoWS.pan_x = 0
VideoWS.pan_y = 0
VideoWS.res_div = 2 -- 1=Full, 2=Half (1/2), 3=Third (1/3), 4=Quarter (1/4) of native sequence resolution
VideoWS._pan_drag = false
VideoWS._pan_mx = 0
VideoWS._pan_my = 0
VideoWS._pan_ox = 0
VideoWS._pan_oy = 0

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

local function sync_dual_flags()
    if VideoWS.dual_monitor ~= VideoWS._synced_dual then
        VideoWS.monitor_mode = VideoWS.dual_monitor and "dual" or "project"
        VideoWS._synced_dual = VideoWS.dual_monitor
    else
        local want_dual = (VideoWS.monitor_mode == "dual")
        VideoWS.dual_monitor = want_dual
        VideoWS._synced_dual = want_dual
    end
end

local function set_monitor_mode(mode)
    VideoWS.monitor_mode = mode
    VideoWS.dual_monitor = (mode == "dual")
    VideoWS._synced_dual = VideoWS.dual_monitor
end

-- Find currently targeted/selected unlocked video track for UX-18 `[+ Add]`
local function resolve_target_track(state)
    local tracks = (state and state.nle and state.nle.tracks) or {}
    if #tracks == 0 then return nil, 1, "V1" end
    local sel_i = KTimeline.selected_track_idx or 1
    local sel_tr = tracks[sel_i]
    if sel_tr and not sel_tr.locked then
        return sel_tr, sel_i, (sel_tr.name and sel_tr.name ~= "") and sel_tr.name or ("V" .. tostring(sel_i))
    end
    for i, tr in ipairs(tracks) do
        if not tr.locked then
            return tr, i, (tr.name and tr.name ~= "") and tr.name or ("V" .. tostring(i))
        end
    end
    local fb = tracks[1]
    return fb, 1, (fb.name and fb.name ~= "") and fb.name or "V1"
end

-- Lookup composition by comp_id (supports both array and map storage defensively)
local function find_composition(nle, comp_id)
    if not nle or not nle.compositions or not comp_id or comp_id == "" then return nil end
    local comps = nle.compositions
    if comps[comp_id] and type(comps[comp_id]) == "table" then
        return comps[comp_id]
    end
    for _, c in ipairs(comps) do
        if c.comp_id == comp_id then return c end
    end
    return nil
end

local function count_linked_clips(nle, comp_id)
    if not nle or not comp_id or comp_id == "" then return 0 end
    local cnt = 0
    for _, tr in ipairs(nle.tracks or {}) do
        for _, cl in ipairs(tr.clips or {}) do
            if cl.clip_kind == "composition" and cl.source_comp_id == comp_id then
                cnt = cnt + 1
            end
        end
    end
    return cnt
end

function VideoWS.handle_text(t)
    if UI.focused_input_id == "vid_bin_search" then
        VideoWS.bin_query = UI.text_edit_insert("vid_bin_search", VideoWS.bin_query, t)
        VideoWS.bin_scroll = 0
        return true
    end
    return false
end

function VideoWS.handle_key(key)
    if UI.focused_input_id == "vid_bin_search" then
        local nq, handled = UI.text_edit_key("vid_bin_search", VideoWS.bin_query, key)
        if nq ~= VideoWS.bin_query then
            VideoWS.bin_query = nq
            VideoWS.bin_scroll = 0
        end
        if handled then return true end
    end
    return false
end

local function find_glitch_in_list(list, selected_fx_id)
    if type(list) ~= "table" then return nil, 0 end
    local best, count = nil, 0
    for _, fx in ipairs(list) do
        if type(fx) == "table" and fx.kind == "AdvancedGlitch" then
            count = count + 1
            if selected_fx_id ~= nil and fx.id == selected_fx_id then
                best = fx
            elseif not best then
                best = fx
            end
        end
    end
    return best, count
end

local function find_glitch_in_comp_layers(layers, selected_fx_id, depth)
    if type(layers) ~= "table" or (depth or 0) > 8 then return nil, 0 end
    local best, total = nil, 0
    for _, l in ipairs(layers) do
        local fx, cnt = find_glitch_in_list(l.effects, selected_fx_id)
        total = total + cnt
        if fx then
            if selected_fx_id ~= nil and fx.id == selected_fx_id then
                best = fx
            elseif not best then
                best = fx
            end
        end
        if l.content and l.content.type == "group" and type(l.content.children) == "table" then
            local cfx, ccnt = find_glitch_in_comp_layers(l.content.children, selected_fx_id, (depth or 0) + 1)
            total = total + ccnt
            if cfx then
                if selected_fx_id ~= nil and cfx.id == selected_fx_id then
                    best = cfx
                elseif not best then
                    best = cfx
                end
            end
        end
    end
    return best, total
end

local function collect_glitch_meta(effects, selected_fx_id, comp)
    local best, count = find_glitch_in_list(effects, selected_fx_id)
    if comp then
        local lfx, lcnt = find_glitch_in_comp_layers(comp.layers, selected_fx_id, 0)
        count = count + lcnt
        if lfx and ((selected_fx_id ~= nil and lfx.id == selected_fx_id) or not best) then
            best = lfx
        end
        local mfx, mcnt = find_glitch_in_list(comp.master_fx, selected_fx_id)
        count = count + mcnt
        if mfx and ((selected_fx_id ~= nil and mfx.id == selected_fx_id) or not best) then
            best = mfx
        end
    end
    local has_events = false
    if best and best.glitch_group then
        local gg = best.glitch_group
        has_events = (type(gg.event_tracks) == "table" and #gg.event_tracks > 0)
            or (type(gg.failure_stages) == "table" and #gg.failure_stages > 0)
            or gg.timing_mode == "events"
            or gg.timing_mode == "sequence"
    end
    return best, count, has_events
end

local function collect_transition_meta(clip)
    local tr = clip and clip.transition_in or nil
    if type(tr) ~= "table" then
        return nil, false, nil, 0, nil
    end
    local kind = (type(tr.glitch_type) == "string" and tr.glitch_type ~= "" and tr.glitch_type)
        or (type(tr.transition_type) == "string" and tr.transition_type ~= "" and tr.transition_type)
        or (type(tr.kind) == "string" and tr.kind ~= "" and tr.kind)
        or "cross_dissolve"
    local dur = math.max(1, math.floor(tonumber(tr.duration_frames) or 15))
    return tr, true, kind, dur, tr.alignment or "center"
end

-- FU-01 / UX-22 / G-025: Authoritative target resolution with linked composition, AdvancedGlitch & transition metadata!
function VideoWS.resolve_target(state)
    local nle = state.nle
    if not nle then
        return { valid = false, warning = "Project not initialized." }
    end
    local sel_fx_id = state and state.selected_fx_id
    local scope = KTimeline.selected_scope
    if scope == "master" then
        nle.effect_layers = nle.effect_layers or {}
        local gfx, gcnt, gev = collect_glitch_meta(nle.effect_layers, sel_fx_id, nil)
        return {
            valid = true,
            scope = "master",
            owner_id = 0,
            breadcrumb = "Sequence > Master FX",
            effects = nle.effect_layers,
            glitch_fx = gfx,
            glitch_effect_id = gfx and gfx.id or nil,
            has_glitch = (gfx ~= nil),
            glitch_count = gcnt,
            has_glitch_events = gev,
        }
    elseif scope == "track" then
        local tr = (nle.tracks or {})[KTimeline.selected_track_idx]
        if not tr then
            return { valid = false, warning = "Select a video track header (V1, V2…) to edit Track FX.", offer_master = true }
        end
        tr.effects = tr.effects or {}
        local gfx, gcnt, gev = collect_glitch_meta(tr.effects, sel_fx_id, nil)
        return {
            valid = true,
            scope = "track",
            owner_id = tr.id,
            track_id = tr.id,
            track_idx = KTimeline.selected_track_idx - 1,
            breadcrumb = "Sequence > Track " .. (tr.name or "V1"),
            effects = tr.effects,
            glitch_fx = gfx,
            glitch_effect_id = gfx and gfx.id or nil,
            has_glitch = (gfx ~= nil),
            glitch_count = gcnt,
            has_glitch_events = gev,
        }
    else -- "clip"
        for ti, tr in ipairs(nle.tracks or {}) do
            for _, cl in ipairs(tr.clips or {}) do
                if cl.id == KTimeline.selected_clip_id then
                    cl.effects = cl.effects or {}
                    local tr_name = (tr.name and tr.name ~= "") and tr.name or ("V" .. tostring(ti))
                    local tr_in, has_tr, tr_kind, tr_dur, tr_align = collect_transition_meta(cl)
                    if cl.clip_kind == "composition" and cl.source_comp_id and cl.source_comp_id ~= "" then
                        local comp = find_composition(nle, cl.source_comp_id)
                        local linked_count = count_linked_clips(nle, cl.source_comp_id)
                        local gfx, gcnt, gev = collect_glitch_meta(cl.effects, sel_fx_id, comp)
                        return {
                            valid = true,
                            scope = "clip",
                            owner_id = cl.id,
                            clip_id = cl.id,
                            track_id = tr.id,
                            track_idx = ti - 1,
                            clip = cl,
                            effects = cl.effects,
                            source_comp = comp,
                            source_comp_id = cl.source_comp_id,
                            linked_clip_count = linked_count,
                            is_original_or_snapshot = false,
                            glitch_fx = gfx,
                            glitch_effect_id = gfx and gfx.id or nil,
                            has_glitch = (gfx ~= nil),
                            glitch_count = gcnt,
                            has_glitch_events = gev,
                            transition_in = tr_in,
                            has_transition = has_tr,
                            transition_kind = tr_kind,
                            transition_duration_frames = tr_dur,
                            transition_alignment = tr_align,
                            breadcrumb = string.format("Sequence > %s > %s [linked artwork]", tr_name, cl.name or (comp and comp.name) or "Comp"),
                        }
                    else
                        local gfx, gcnt, gev = collect_glitch_meta(cl.effects, sel_fx_id, nil)
                        return {
                            valid = true,
                            scope = "clip",
                            owner_id = cl.id,
                            clip_id = cl.id,
                            track_id = tr.id,
                            track_idx = ti - 1,
                            clip = cl,
                            effects = cl.effects,
                            source_comp = nil,
                            source_comp_id = nil,
                            linked_clip_count = 0,
                            is_original_or_snapshot = true,
                            glitch_fx = gfx,
                            glitch_effect_id = gfx and gfx.id or nil,
                            has_glitch = (gfx ~= nil),
                            glitch_count = gcnt,
                            has_glitch_events = gev,
                            transition_in = tr_in,
                            has_transition = has_tr,
                            transition_kind = tr_kind,
                            transition_duration_frames = tr_dur,
                            transition_alignment = tr_align,
                            source_mode_note = "Inserted as Original/Snapshot media — no linked editable composition source.",
                            breadcrumb = "Sequence > " .. tr_name .. " > " .. (cl.name or "Clip"),
                        }
                    end
                end
            end
        end
        return {
            valid = false,
            warning = "Clip scope is active, but no clip is selected on the timeline. Select a clip or switch to Master FX.",
            offer_master = true,
        }
    end
end

-- UX-17 & UX-18 & UX-45: Scrollable Searchable Video Project Bin with clear targeted track & mode tooltips!
local function draw_project_bin(x, y, w, h, state, dispatch)
    local pad = 8
    local ix = x + pad
    local iw = w - pad * 2
    local cy = y + pad

    local tgt_tr, tgt_ti, tgt_name = resolve_target_track(state)
    local cur_f = (state.status and state.status.current_frame) or 0

    local bw = math.floor((iw - 4) * 0.5)
    local imp_lbl = (bw < 112) and "+ Import" or "+ Import Media"
    if UI.button("vbin_imp", UI.truncate(UI.fonts.xs, imp_lbl, math.max(20, bw - 8)), ix, cy, bw, 24, { primary = true, font = UI.fonts.xs, align = "center", tooltip = "Import video, image, or audio file into shared Project Bin" }) then
        dispatch("media.import_bin")
    end
    local add_top_lbl = (iw - bw - 4 < 88) and ("+ " .. tgt_name) or ("+ Add to " .. tgt_name)
    if UI.button("vbin_addv", UI.truncate(UI.fonts.xs, add_top_lbl, math.max(24, iw - bw - 10)), ix + bw + 4, cy, iw - bw - 4, 24, {
        font = UI.fonts.xs,
        align = "center",
        tooltip = "Import video/image directly onto target track " .. tgt_name,
    }) then
        dispatch("media.import_video")
    end
    cy = cy + 29

    -- UX-17: Search box "vid_bin_search"
    UI.text_box("vid_bin_search", VideoWS.bin_query, "Search comps & media…", ix, cy, iw, 24, {
        font = UI.fonts.xs,
        tooltip = "Filter Project Bin compositions and media assets",
        on_change = function(v)
            VideoWS.bin_query = v
            VideoWS.bin_scroll = 0
        end,
    })
    cy = cy + 29
    UI.dotted_hline(x, cy, w)
    cy = cy + 6

    local all_comps = (state.nle and state.nle.compositions) or {}
    local all_assets = (state.nle and state.nle.assets) or {}
    local active_comp_id = (state.status and state.status.active_comp_id) or (state.nle and state.nle.active_comp_id) or ""

    -- Separate assets & videos from OTHER tabs into a closed-by-default dropdown!
    local other_tab_items = {}
    local seen_ot = {}
    for _, item in ipairs(state.cross_tab_assets or {}) do
        if item.source_comp_id ~= active_comp_id and item.path and item.path ~= "" and not seen_ot[item.path] then
            if matches_query(VideoWS.bin_query, item.name, item.kind, item.path, item.source_tab) then
                seen_ot[item.path] = true
                other_tab_items[#other_tab_items + 1] = item
            end
        end
    end

    local comps = {}
    for _, c in ipairs(all_comps) do
        if matches_query(VideoWS.bin_query, c.name, c.comp_id) then
            comps[#comps + 1] = c
        end
    end
    local assets = {}
    for _, a in ipairs(all_assets) do
        if matches_query(VideoWS.bin_query, a.name, a.kind, a.path) then
            assets[#assets + 1] = a
        end
    end

    local list_y = cy
    local list_h = math.max(60, (y + h) - list_y - 4)
    local comp_h = 64
    local comp_step = comp_h + 6
    local asset_h = 46
    local asset_step = asset_h + 5

    local empty_txt = nil
    local empty_h = 0
    if #assets == 0 then
        empty_txt = (VideoWS.bin_query ~= "")
            and ("No media assets match \"" .. tostring(VideoWS.bin_query) .. "\".")
            or "Project Bin is empty.\nImport video/images or open an image in Image Workspace — it automatically appears here!"
        local _, elines = UI.fonts.xs:getWrap(empty_txt, math.max(40, iw - 9))
        empty_h = math.max(28, #elines * UI.fonts.xs:getHeight() + 10)
    end

    -- Exact total content height for scrollbar & scroll bounds (ZERO truncating breaks!)
    local content_h = 0
    if #all_comps > 0 then
        content_h = content_h + 16
        if #comps == 0 then
            content_h = content_h + 22
        else
            content_h = content_h + #comps * comp_step
        end
        content_h = content_h + 4
    end
    content_h = content_h + 16 -- MEDIA ASSETS header
    if #assets == 0 then
        content_h = content_h + empty_h
    else
        content_h = content_h + #assets * asset_step
    end
    -- Collapsible "From Other Tabs" dropdown (closed by default!)
    content_h = content_h + 8 + 26
    if VideoWS.other_tabs_open then
        if #other_tab_items == 0 then
            content_h = content_h + 24
        else
            content_h = content_h + #other_tab_items * asset_step
        end
    end
    content_h = content_h + 8

    VideoWS._bin_max_scroll = math.max(0, content_h - list_h)
    VideoWS.bin_scroll = clamp(VideoWS.bin_scroll or 0, 0, VideoWS._bin_max_scroll)

    -- UX-45: Visible scroll region (z = 10)
    UI.register_scroll_region("vid_bin", x, list_y, w, list_h, 10, function(dy)
        VideoWS.bin_scroll = clamp((VideoWS.bin_scroll or 0) - dy * 36, 0, VideoWS._bin_max_scroll)
        return true
    end)

    local sb_reserve = (VideoWS._bin_max_scroll > 1) and 9 or 0
    local row_w = math.max(40, iw - sb_reserve)

    UI.push_clip(x, list_y, math.max(1, w - sb_reserve), list_h)
    local ly = list_y - VideoWS.bin_scroll

    -- 1. Editable Image Compositions (ST-09 Handoff: Linked Editable | Original Source | Snapshot!)
    if #all_comps > 0 then
        if ly + 16 >= list_y and ly <= list_y + list_h then
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, string.format("EDITABLE COMPOSITIONS (%d/%d)", #comps, #all_comps), row_w), ix, ly)
        end
        ly = ly + 16

        if #comps == 0 then
            if ly + 22 >= list_y and ly <= list_y + list_h then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, "No matching compositions.", row_w), ix, ly + 2)
            end
            ly = ly + 22
        else
            local narrow_cards = (row_w < 238)
            for _, comp in ipairs(comps) do
                if ly + comp_h >= list_y and ly <= list_y + list_h then
                    UI.set_color(UI.theme.bg)
                    love.graphics.rectangle("fill", ix, ly, row_w, comp_h)
                    UI.dotted_rect(ix, ly, row_w, comp_h, UI.theme.accent)

                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, "[COMP] " .. (comp.name or comp.comp_id), math.max(20, row_w - 56)), ix + 6, ly + 5)
                    if UI.button("vbin_src_c_" .. tostring(comp.comp_id), "Src", ix + row_w - 48, ly + 3, 42, 18, {
                        ghost = true,
                        font = UI.fonts.xs,
                        align = "center",
                        tooltip = "Load composition into Source Monitor (mark In/Out & 3-point Insert/Overwrite)",
                    }) then
                        local comp_fps = (comp.timing and comp.timing.fps_num and comp.timing.fps_den and comp.timing.fps_den > 0)
                            and (comp.timing.fps_num / comp.timing.fps_den)
                            or (state.nle and state.nle.fps or 30.0)
                        local comp_dur = (comp.timing and comp.timing.duration_frames and comp.timing.duration_frames > 0)
                            and comp.timing.duration_frames
                            or math.max(1, math.floor(((state.prefs and state.prefs.editor and state.prefs.editor.default_still_seconds) or 5.0) * comp_fps + 0.5))
                        VideoWS.source_item = {
                            kind = "comp", key = "comp:" .. comp.comp_id, comp_id = comp.comp_id,
                            name = comp.name or comp.comp_id,
                            duration = comp_dur,
                            source_frames = comp_dur,
                            source_fps = comp_fps,
                            width = comp.canvas_width or 1920, height = comp.canvas_height or 1080,
                        }
                        VideoWS.source_frame = 0
                        VideoWS.source_in = 0
                        VideoWS.source_out = VideoWS.source_item.duration
                        if VideoWS.monitor_mode == "project" then set_monitor_mode("dual") end
                        VideoWS.narrow_mon_tab = "source"
                    end

                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("%dx%d · %d layer(s)", comp.canvas_width or 0, comp.canvas_height or 0, comp.layers and #comp.layers or 0), row_w - 12), ix + 6, ly + 21)

                    -- UX-18: Clear composition mode buttons with descriptive tooltips!
                    local b3w = math.floor((row_w - 14) / 3)
                    local lbl_ed = narrow_cards and "+Edit" or "+Editable"
                    local lbl_or = narrow_cards and "+Orig" or "+Original"
                    local lbl_sn = narrow_cards and "+Snap" or "+Snapshot"
                    local b3_last_w = row_w - 8 - (b3w + 3) * 2
                    if UI.button("vbin_ce_" .. tostring(comp.comp_id), UI.truncate(UI.fonts.xs, lbl_ed, math.max(16, b3w - 4)), ix + 4, ly + 39, b3w, 20, {
                        primary = true,
                        font = UI.fonts.xs,
                        align = "center",
                        tooltip = "Linked Editable Composition: stays live-linked to Image workspace layers & FX",
                    }) then
                        dispatch("comp.add_mode", { comp_id = comp.comp_id, mode = "editable" })
                    end
                    if UI.button("vbin_co_" .. tostring(comp.comp_id), UI.truncate(UI.fonts.xs, lbl_or, math.max(16, b3w - 4)), ix + 4 + b3w + 3, ly + 39, b3w, 20, {
                        font = UI.fonts.xs,
                        align = "center",
                        tooltip = "Original Source Media: inserts raw unedited source without Image workspace layers",
                    }) then
                        dispatch("comp.add_mode", { comp_id = comp.comp_id, mode = "original" })
                    end
                    if UI.button("vbin_cs_" .. tostring(comp.comp_id), UI.truncate(UI.fonts.xs, lbl_sn, math.max(16, b3_last_w - 4)), ix + 4 + (b3w + 3) * 2, ly + 39, b3_last_w, 20, {
                        font = UI.fonts.xs,
                        align = "center",
                        tooltip = "Rendered Snapshot: flattens current artwork into a standalone frozen clip",
                    }) then
                        dispatch("comp.add_mode", { comp_id = comp.comp_id, mode = "snapshot" })
                    end
                end
                ly = ly + comp_step
            end
        end
        ly = ly + 4
    end

    -- 2. Shared Media Bin Assets (Video / Image / Audio)
    if ly + 16 >= list_y and ly <= list_y + list_h then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, string.format("MEDIA ASSETS (%d/%d)", #assets, #all_assets), row_w), ix, ly)
    end
    ly = ly + 16

    if #assets == 0 then
        local _, elines_row = UI.fonts.xs:getWrap(empty_txt, math.max(40, row_w))
        local draw_empty_h = math.max(empty_h, #elines_row * UI.fonts.xs:getHeight() + 10)
        if ly + draw_empty_h >= list_y and ly <= list_y + list_h then
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.printf(empty_txt, ix, ly + 4, row_w, "left")
        end
        ly = ly + draw_empty_h
    else
        local add_btn_w = (row_w < 196) and 42 or 50
        local src_btn_w = (row_w < 196) and 34 or 38
        local right_btns = add_btn_w + src_btn_w + 10
        for _, a in ipairs(assets) do
            if ly + asset_h >= list_y and ly <= list_y + list_h then
                UI.set_color(UI.theme.bg)
                love.graphics.rectangle("fill", ix, ly, row_w, asset_h)
                UI.dotted_rect(ix, ly, row_w, asset_h)
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(a.offline and UI.theme.danger or UI.theme.text)
                local txt_w = math.max(20, row_w - right_btns - 8)
                love.graphics.print(UI.truncate(UI.fonts.xs, (a.offline and "[OFF] " or "") .. (a.name or "Asset"), txt_w), ix + 6, ly + 5)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, string.format("%s · %dx%d · %df", tostring(a.kind or "media"), a.width or 0, a.height or 0, a.duration_frames or 0), txt_w), ix + 6, ly + 23)

                local asset_fps = (a.fps and a.fps > 0) and a.fps or (state.nle and state.nle.fps or 30.0)
                local default_still_f = math.max(1, math.floor(((state.prefs and state.prefs.editor and state.prefs.editor.default_still_seconds) or 5.0) * asset_fps + 0.5))
                local asset_frames = (a.duration_frames and a.duration_frames > 0) and a.duration_frames or default_still_f

                if UI.button("vbin_s_" .. tostring(a.id), "Src", ix + row_w - right_btns + 2, ly + 12, src_btn_w, 22, {
                    ghost = true,
                    font = UI.fonts.xs,
                    align = "center",
                    tooltip = "Preview in Source Monitor (mark In/Out & Insert/Overwrite)",
                }) then
                    VideoWS.source_item = {
                        kind = "asset", key = a.path, path = a.path, name = a.name,
                        duration = asset_frames,
                        source_frames = asset_frames,
                        source_fps = asset_fps,
                        width = a.width or 1920, height = a.height or 1080,
                        is_image = (a.kind == "image"),
                    }
                    VideoWS.source_frame = 0
                    VideoWS.source_in = 0
                    VideoWS.source_out = VideoWS.source_item.duration
                    if VideoWS.monitor_mode == "project" then set_monitor_mode("dual") end
                    VideoWS.narrow_mon_tab = "source"
                end

                -- UX-18: Primary `[+ Add]` targets currently targeted/selected unlocked track at playhead!
                if UI.button("vbin_p_" .. tostring(a.id), "+ Add", ix + row_w - add_btn_w - 4, ly + 12, add_btn_w, 22, {
                    font = UI.fonts.xs,
                    align = "center",
                    tooltip = string.format("Add '%s' to target track %s at playhead (f%d)", tostring(a.name or "Asset"), tgt_name, math.floor(cur_f + 0.5)),
                }) then
                    if tgt_tr and not tgt_tr.locked then
                        KTimeline.selected_track_idx = tgt_ti
                        dispatch("nle.three_point", {
                            op = "overwrite",
                            src = {
                                kind = "asset",
                                key = a.path,
                                path = a.path,
                                name = a.name,
                                duration = asset_frames,
                                source_frames = asset_frames,
                                source_fps = asset_fps,
                                width = a.width or 1920,
                                height = a.height or 1080,
                                is_image = (a.kind == "image"),
                            },
                            in_f = 0,
                            out_f = asset_frames,
                        })
                    else
                        dispatch("nle.append_clip_path", a.path)
                    end
                end
            end
            ly = ly + asset_step
        end
    end

    -- Collapsible "From Other Tabs" cross-import dropdown (closed by default!)
    ly = ly + 8
    local ot_hdr = (VideoWS.other_tabs_open and "v " or "> ") .. string.format("From Other Tabs (%d)", #other_tab_items)
    if ly + 24 >= list_y and ly <= list_y + list_h then
        if UI.button("vbin_ot_tog", UI.truncate(UI.fonts.xs, ot_hdr, math.max(20, row_w - 10)), ix, ly, row_w, 22, { active = VideoWS.other_tabs_open, ghost = not VideoWS.other_tabs_open, font = UI.fonts.xs, align = "left", tooltip = "Assets & videos from other open/recent project tabs (closed by default)" }) then
            VideoWS.other_tabs_open = not VideoWS.other_tabs_open
        end
    end
    ly = ly + 26
    if VideoWS.other_tabs_open then
        if #other_tab_items == 0 then
            if ly + 22 >= list_y and ly <= list_y + list_h then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, "No assets from other tabs yet.", math.max(20, row_w - 8)), ix + 4, ly + 4)
            end
            ly = ly + 24
        else
            for oi, ot in ipairs(other_tab_items) do
                if ly + asset_h >= list_y and ly <= list_y + list_h then
                    UI.set_color(UI.theme.bg)
                    love.graphics.rectangle("fill", ix + 4, ly, math.max(30, row_w - 4), asset_h)
                    UI.dotted_rect(ix + 4, ly, math.max(30, row_w - 4), asset_h)
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, ot.name or "Media", math.max(20, row_w - 76)), ix + 10, ly + 5)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("%s · %s", tostring(ot.kind or "media"), tostring(ot.source_tab or "Other Tab")), math.max(20, row_w - 76)), ix + 10, ly + 22)
                    if UI.button("vbin_ot_imp_" .. tostring(oi), "+Import", ix + row_w - 60, ly + 11, 56, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Import asset/video from '" .. tostring(ot.source_tab or "Other Tab") .. "' into this timeline" }) then
                        dispatch("media.cross_import", { path = ot.path, target = "video" })
                    end
                end
                ly = ly + asset_step
            end
        end
    end

    UI.pop_clip()
    local ns_b, _ = UI.draw_scrollbar("vid_bin_sb", x, list_y, w, list_h, VideoWS.bin_scroll, content_h)
    VideoWS.bin_scroll = ns_b
    VideoWS._bin_rect = { x = x, y = list_y, w = w, h = list_h }
end

-- Clean 1-line inline scrub track strictly inside [sy, sy + sh] (never floats over video preview!)
local function draw_inline_scrubber(id, val, max_v, sx, sy, sw, sh)
    local max_f = math.max(1, math.floor(max_v or 1))
    local cur = clamp(math.floor(val or 0), 0, max_f)
    local hov = UI.in_rect(sx, sy, sw, sh) and (UI.active_id == nil or UI.active_id == id)
    if hov then
        UI.hot_id = id
        UI.set_cursor("hand", 2)
        UI.set_tooltip("Scrub source preview frame")
    end
    if hov and UI.pressed then
        UI.active_id = id
    end
    local pad_x = 4
    local track_x = sx + pad_x
    local track_w = math.max(8, sw - pad_x * 2)
    local changed = false
    if UI.active_id == id and UI.down then
        local t = clamp((UI.mx - track_x) / track_w, 0, 1)
        local nf = math.floor(t * max_f + 0.5)
        if nf ~= cur then
            cur = nf
            changed = true
        end
    end
    UI.set_color((UI.active_id == id) and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.bg))
    love.graphics.rectangle("fill", sx, sy, sw, sh)
    UI.dotted_rect(sx, sy, sw, sh, (UI.active_id == id or hov) and UI.theme.border_solid or nil)

    local frac = cur / max_f
    local track_y = math.floor(sy + sh - 5)
    UI.set_color(UI.theme.border_dotted)
    love.graphics.rectangle("fill", track_x, track_y, track_w, 2)
    UI.set_color(UI.theme.accent or UI.theme.border_solid)
    love.graphics.rectangle("fill", track_x, track_y, math.max(1, math.floor(track_w * frac)), 2)

    local px = math.floor(track_x + track_w * frac)
    UI.set_color(UI.theme.text)
    love.graphics.rectangle("fill", px - 1, sy + 2, 2, sh - 4)

    if sw >= 28 then
        local lbl = "f" .. tostring(cur) .. "/" .. tostring(max_f)
        if UI.fonts.xs:getWidth(lbl) + 8 > sw then
            lbl = "f" .. tostring(cur)
        end
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, lbl, sw - 8), sx + 4, sy + 2)
    end
    return cur, changed
end

-- UX-20: Source Monitor with adaptive 1-row (wide) / 2-row (narrow) I/O bar so Mark In/Out, Duration, Insert & Overwrite NEVER collide!
local function draw_source_monitor(x, y, w, h, state, dispatch)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)
    UI.dotted_rect(x, y, w, h)

    local src = VideoWS.source_item
    local bar_h = 24
    local two_row_ctrl = (src ~= nil and w < 380)
    local ctrl_h = two_row_ctrl and 56 or 32

    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, bar_h)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    local src_hdr = src and string.format("SOURCE: %s (%.2ffps · %df)", src.name or "Asset", src.source_fps or 30.0, src.source_frames or src.duration or 0)
        or "SOURCE MONITOR: Click [Src] on any Bin Asset"
    love.graphics.print(UI.truncate(UI.fonts.xs, src_hdr, math.max(40, w - 16)), x + 8, y + 5)

    local vy, vh = y + bar_h, math.max(36, h - bar_h - ctrl_h)
    UI.push_clip(x + 1, vy + 1, math.max(1, w - 2), math.max(1, vh - 2))
    if src and state.bridge then
        local rev_key = (src.kind == "comp") and (state.status and state.status.state_revision or 0) or 0
        local prev_w = math.min(480, math.max(240, state.bridge.preview_max_width or 480))
        local prev_h = math.max(135, math.floor(prev_w * 9 / 16))
        local img = state.bridge:render_source_preview(src.key, VideoWS.source_frame, prev_w, prev_h, rev_key)
        if img then
            local sc = math.min((w - 16) / math.max(1, img:getWidth()), (vh - 12) / math.max(1, img:getHeight()))
            local dw, dh = img:getWidth() * sc, img:getHeight() * sc
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(img, math.floor(x + (w - dw) * 0.5), math.floor(vy + (vh - dh) * 0.5), 0, sc, sc)
        end
    else
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local sm_msg = "Select [Src] on any Project Bin item to preview, mark In/Out, and 3-point Insert/Overwrite."
        local sm_tw = math.max(40, w - 32)
        local _, sm_lines = UI.fonts.xs:getWrap(sm_msg, sm_tw)
        local sm_h = math.max(1, #sm_lines) * UI.fonts.xs:getHeight()
        love.graphics.printf(sm_msg, x + 16, math.max(vy + 6, math.floor(vy + (vh - sm_h) * 0.5)), sm_tw, "center")
    end
    UI.pop_clip()

    -- Source monitor bottom controls: Mark In | Mark Out | Duration | Scrub | Insert | Overwrite
    local cy = y + h - ctrl_h
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, cy, w, ctrl_h)
    UI.dotted_hline(x, cy, w)
    if src then
        local dur_io = math.max(1, (VideoWS.source_out or src.duration or 1) - (VideoWS.source_in or 0))
        local dur_txt = "Dur:" .. tostring(dur_io) .. "f"
        local dur_w = UI.fonts.xs:getWidth(dur_txt) + 10
        local in_lbl = "In:" .. tostring(VideoWS.source_in)
        local out_lbl = "Out:" .. tostring(VideoWS.source_out)
        local in_w = math.max(44, UI.fonts.xs:getWidth(in_lbl) + 10)
        local out_w = math.max(48, UI.fonts.xs:getWidth(out_lbl) + 10)

        if two_row_ctrl then
            -- Row 1: Mark In | Mark Out | Duration | Scrubber (strictly clamped, zero collision!)
            local bx = x + 4
            local row1_right = x + w - 4
            local max_io = math.max(38, math.floor((w - dur_w - 16) * 0.5))
            in_w = math.min(in_w, max_io)
            out_w = math.min(out_w, max_io)
            if UI.button("sm_in", UI.truncate(UI.fonts.xs, in_lbl, in_w - 4), bx, cy + 4, in_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Mark In at current source frame (f" .. tostring(VideoWS.source_frame) .. ")" }) then
                VideoWS.source_in = VideoWS.source_frame
                if VideoWS.source_out <= VideoWS.source_in then VideoWS.source_out = math.min(src.duration, VideoWS.source_in + 30) end
            end
            bx = bx + in_w + 3
            if UI.button("sm_out", UI.truncate(UI.fonts.xs, out_lbl, out_w - 4), bx, cy + 4, out_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Mark Out at current source frame (f" .. tostring(VideoWS.source_frame) .. ")" }) then
                VideoWS.source_out = math.max(VideoWS.source_in + 1, VideoWS.source_frame)
            end
            bx = bx + out_w + 4

            -- Duration badge on right of Row 1; scrubber fills space between Out and Duration if >= 40px
            local dur_x = math.max(bx, row1_right - dur_w)
            local sc_w = dur_x - bx - 4
            if sc_w >= 40 then
                local nf, ch = draw_inline_scrubber("sm_scrub", VideoWS.source_frame, math.max(1, src.duration - 1), bx, cy + 4, sc_w, 22)
                if ch then VideoWS.source_frame = nf end
            end
            if dur_x + dur_w <= row1_right + 1 then
                UI.pill(dur_txt, dur_x, cy + 6, UI.theme.surface_hi, UI.theme.text_dim, UI.fonts.xs)
            end

            -- Row 2: Insert & Overwrite evenly split across full width (zero clipping!)
            local row2_y = cy + 30
            local act_w = math.max(40, math.floor((w - 12) * 0.5))
            if UI.button("sm_ins", "Insert", x + 4, row2_y, act_w, 22, { primary = true, font = UI.fonts.xs, align = "center", tooltip = "3-Point Insert at playhead (shifts following clips)" }) then
                dispatch("nle.three_point", { op = "insert", src = src, in_f = VideoWS.source_in, out_f = VideoWS.source_out })
            end
            if UI.button("sm_ovr", "Overwrite", x + 8 + act_w, row2_y, w - 12 - act_w, 22, { font = UI.fonts.xs, align = "center", tooltip = "3-Point Overwrite at playhead" }) then
                dispatch("nle.three_point", { op = "overwrite", src = src, in_f = VideoWS.source_in, out_f = VideoWS.source_out })
            end
        else
            -- Wide single-row layout
            local act_ins_w = 56
            local act_ovr_w = 72
            local right_act_x = x + w - (act_ins_w + act_ovr_w + 10)
            local bx = x + 4
            if UI.button("sm_in", in_lbl, bx, cy + 5, in_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Mark In at current source frame (f" .. tostring(VideoWS.source_frame) .. ")" }) then
                VideoWS.source_in = VideoWS.source_frame
                if VideoWS.source_out <= VideoWS.source_in then VideoWS.source_out = math.min(src.duration, VideoWS.source_in + 30) end
            end
            bx = bx + in_w + 3
            if UI.button("sm_out", out_lbl, bx, cy + 5, out_w, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Mark Out at current source frame (f" .. tostring(VideoWS.source_frame) .. ")" }) then
                VideoWS.source_out = math.max(VideoWS.source_in + 1, VideoWS.source_frame)
            end
            bx = bx + out_w + 4

            if bx + dur_w + 4 <= right_act_x then
                UI.pill(dur_txt, bx, cy + 7, UI.theme.surface_hi, UI.theme.text_dim, UI.fonts.xs)
                bx = bx + dur_w + 4
            end

            local sc_w = right_act_x - bx - 6
            if sc_w >= 40 then
                local nf, ch = draw_inline_scrubber("sm_scrub", VideoWS.source_frame, math.max(1, src.duration - 1), bx, cy + 4, sc_w, 22)
                if ch then VideoWS.source_frame = nf end
            end

            if UI.button("sm_ins", "Insert", right_act_x, cy + 5, act_ins_w, 22, { primary = true, font = UI.fonts.xs, align = "center", tooltip = "3-Point Insert at playhead (shifts following clips)" }) then
                dispatch("nle.three_point", { op = "insert", src = src, in_f = VideoWS.source_in, out_f = VideoWS.source_out })
            end
            if UI.button("sm_ovr", "Overwrite", right_act_x + act_ins_w + 4, cy + 5, act_ovr_w, 22, { font = UI.fonts.xs, align = "center", tooltip = "3-Point Overwrite at playhead" }) then
                dispatch("nle.three_point", { op = "overwrite", src = src, in_f = VideoWS.source_in, out_f = VideoWS.source_out })
            end
        end
    end
end

local function draw_project_monitor(x, y, w, h, state, dispatch)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)
    UI.dotted_rect(x, y, w, h)

    local bar_h = 24
    local ctrl_h = 32
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, bar_h)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text)
    local st = state.status or {}

    -- Monitor mode switches on right (compute right edge first so header never collides!)
    local rx = x + w - 6
    local compact_hdr = (w < 300)
    local btn_mode_w = compact_hdr and 36 or 44
    for _, m in ipairs({ { "dual", "Dual" }, { "project", "Proj" } }) do
        rx = rx - btn_mode_w
        if UI.button("pm_m_" .. m[1], m[2], rx, y + 3, btn_mode_w, 18, {
            active = VideoWS.monitor_mode == m[1],
            ghost = true,
            font = UI.fonts.xs,
            align = "center",
            tooltip = m[1] == "dual" and "Show Source & Project Monitors (side-by-side or tabbed on narrow screens)" or "Show Project Monitor only",
        }) then
            set_monitor_mode(m[1])
            if m[1] == "dual" and VideoWS.source_item then
                VideoWS.narrow_mon_tab = "source"
            end
        end
        rx = rx - 3
    end
    local scp_w = compact_hdr and 42 or 54
    rx = rx - scp_w
    if UI.button("pm_scp", compact_hdr and "Scp" or "Scopes", rx, y + 3, scp_w, 18, { active = VideoWS.show_scopes, ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Toggle video scopes overlay" }) then
        VideoWS.show_scopes = not VideoWS.show_scopes
    end

    local pm_hdr = string.format("PROJECT  (%dx%d)", st.out_w or 0, st.out_h or 0)
    love.graphics.print(UI.truncate(UI.fonts.xs, pm_hdr, math.max(30, rx - x - 12)), x + 8, y + 5)

    local vy, vh = y + bar_h, math.max(40, h - bar_h - ctrl_h)
    -- Mouse-wheel zoom on Project Monitor viewport (z = 1)
    UI.register_scroll_region("vid_proj_mon", x, vy, w, vh, 1, function(dy)
        local fac = dy > 0 and 1.15 or (1 / 1.15)
        VideoWS.fit_mode = false
        VideoWS.zoom = clamp((VideoWS.zoom or 1.0) * fac, 0.15, 8.0)
        return true
    end)

    local in_pm = UI.in_rect(x, vy, w, vh)
    local mmb = love.mouse.isDown(3)
    if in_pm and UI.active_id == nil then
        if VideoWS._pan_drag then
            UI.set_cursor("sizeall", 6)
        elseif not VideoWS.fit_mode then
            UI.set_cursor("hand", 2)
        end
    end
    if in_pm and ((UI.pressed and not VideoWS.fit_mode and UI.active_id == nil) or (mmb and not VideoWS._pan_drag)) then
        VideoWS._pan_drag = true
        VideoWS._pan_mx, VideoWS._pan_my = UI.mx, UI.my
        VideoWS._pan_ox, VideoWS._pan_oy = VideoWS.pan_x, VideoWS.pan_y
    elseif VideoWS._pan_drag and not (UI.down or mmb) then
        VideoWS._pan_drag = false
    end
    if VideoWS._pan_drag then
        VideoWS.fit_mode = false
        VideoWS.pan_x = VideoWS._pan_ox + (UI.mx - VideoWS._pan_mx)
        VideoWS.pan_y = VideoWS._pan_oy + (UI.my - VideoWS._pan_my)
    end

    UI.push_clip(x + 1, vy + 1, math.max(1, w - 2), math.max(1, vh - 2))
    local out_img = state.bridge and state.bridge.out_img
    if out_img and state.nle and state.nle.tracks then
        local has_clips = false
        for _, tr in ipairs(state.nle.tracks) do
            if tr.clips and #tr.clips > 0 then has_clips = true; break end
        end
        if has_clips then
            local fit_sc = math.min((w - 16) / math.max(1, out_img:getWidth()), (vh - 12) / math.max(1, out_img:getHeight()))
            if VideoWS.fit_mode then
                VideoWS.zoom = fit_sc
                VideoWS.pan_x = 0
                VideoWS.pan_y = 0
            end
            local sc = VideoWS.zoom or fit_sc
            local dw, dh = out_img:getWidth() * sc, out_img:getHeight() * sc
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(out_img, math.floor(x + (w - dw) * 0.5 + (VideoWS.pan_x or 0)), math.floor(vy + (vh - dh) * 0.5 + (VideoWS.pan_y or 0)), 0, sc, sc)
        else
            local pm_hdr_txt = "Sequence Timeline is Empty"
            local pm_sub_txt = "Add editable artwork or video clips from the Project Bin on the left."
            local pm_tw = math.max(40, w - 32)
            local _, hdr_lines = UI.fonts.sm:getWrap(pm_hdr_txt, pm_tw)
            local hdr_h = math.max(1, #hdr_lines) * UI.fonts.sm:getHeight()
            local _, sub_lines = UI.fonts.xs:getWrap(pm_sub_txt, pm_tw)
            local sub_h = math.max(1, #sub_lines) * UI.fonts.xs:getHeight()
            local top_y = math.max(vy + 6, math.floor(vy + (vh - (hdr_h + 6 + sub_h)) * 0.5))
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(UI.theme.text_dim)
            love.graphics.printf(pm_hdr_txt, x + 16, top_y, pm_tw, "center")
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.printf(pm_sub_txt, x + 16, top_y + hdr_h + 6, pm_tw, "center")
        end
    end

    if VideoWS.show_scopes and state.bridge and w >= 136 and vh >= 84 then
        local sw_sc = math.min(200, math.max(116, w - 20))
        local sh_sc = math.min(100, math.max(54, vh - 30))
        local sc_img = state.bridge:render_scope(VideoWS.scope_kind, sw_sc, sh_sc, st.rendered_revision or 0)
        if sc_img then
            local sx_o = math.max(x + 6, x + w - sw_sc - 10)
            local sy_o = math.max(vy + 22, vy + vh - sh_sc - 10)
            UI.set_color(UI.theme.bg, 0.88)
            love.graphics.rectangle("fill", sx_o - 3, sy_o - 18, sw_sc + 6, sh_sc + 20)
            UI.solid_rect_outline(sx_o - 3, sy_o - 18, sw_sc + 6, sh_sc + 20, UI.theme.border_dotted)
            local names = { "Histogram", "Luma Wave", "RGB Parade", "Vectorscope" }
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print(UI.truncate(UI.fonts.xs, names[VideoWS.scope_kind + 1] or "Scope", math.max(24, sw_sc - 46)), sx_o, sy_o - 16)
            if UI.button("vid_sc_n", "Next", sx_o + sw_sc - 42, sy_o - 17, 42, 15, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                VideoWS.scope_kind = (VideoWS.scope_kind + 1) % 4
            end
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(sc_img, sx_o, sy_o)
        end
    end
    UI.pop_clip()

    -- Transport Bar: Left [Zoom -/Fit/+] [Timecode + Frame Count] | Center [|< < Play > >| Loop] | Right [Viewport Res]
    local cy = y + h - ctrl_h
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, cy, w, ctrl_h)
    UI.dotted_hline(x, cy, w)
    local total_f = math.max(1, st.nle_total_frames or 150)
    local last_f = math.max(0, total_f - 1)
    local cur_f = clamp(st.current_frame or 0, 0, last_f)

    -- Left: Viewport Zoom controls ([-], [Fit / %], [+])
    local zx = x + 6
    local show_zoom = (w >= 430)
    if show_zoom then
        if UI.button("pm_zout", "-", zx, cy + 5, 20, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Zoom out viewport" }) then
            VideoWS.fit_mode = false
            VideoWS.zoom = clamp((VideoWS.zoom or 1.0) / 1.25, 0.15, 8.0)
        end
        zx = zx + 22
        local zlbl = VideoWS.fit_mode and "Fit" or string.format("%d%%", math.floor((VideoWS.zoom or 1.0) * 100 + 0.5))
        if UI.button("pm_zfit", zlbl, zx, cy + 5, 42, 22, { active = VideoWS.fit_mode, ghost = not VideoWS.fit_mode, font = UI.fonts.xs, align = "center", tooltip = "Click to toggle Fit / 100% (scroll wheel zooms, drag pans)" }) then
            if VideoWS.fit_mode then
                VideoWS.fit_mode = false
                VideoWS.zoom = 1.0
                VideoWS.pan_x, VideoWS.pan_y = 0, 0
            else
                VideoWS.fit_mode = true
                VideoWS.pan_x, VideoWS.pan_y = 0, 0
            end
        end
        zx = zx + 44
        if UI.button("pm_zin", "+", zx, cy + 5, 20, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Zoom in viewport" }) then
            VideoWS.fit_mode = false
            VideoWS.zoom = clamp((VideoWS.zoom or 1.0) * 1.25, 0.15, 8.0)
        end
        zx = zx + 26
    end

    -- Right: Viewport Resolution selector (Full | 1/2 | 1/3 | 1/4 of native resolution!)
    local res_defs = {
        { div = 1, lbl = "Full", tip = "Full native sequence viewport resolution (1/1)" },
        { div = 2, lbl = "1/2",  tip = "Half of native sequence resolution (faster playback)" },
        { div = 3, lbl = "1/3",  tip = "Third of native sequence resolution" },
        { div = 4, lbl = "1/4",  tip = "Quarter of native sequence resolution (fastest playback)" },
    }
    local res_right = x + w - 6
    local show_res_pills = (w >= 340)
    if show_res_pills then
        for i = #res_defs, 1, -1 do
            local rd = res_defs[i]
            local rw_b = (rd.div == 1) and 36 or 26
            res_right = res_right - rw_b
            if UI.button("pm_res_" .. tostring(rd.div), rd.lbl, res_right, cy + 5, rw_b, 22, {
                active = (VideoWS.res_div == rd.div),
                ghost = (VideoWS.res_div ~= rd.div),
                font = UI.fonts.xs,
                align = "center",
                tooltip = rd.tip,
            }) then
                VideoWS.res_div = rd.div
                dispatch("video.set_viewport_res", rd.div)
            end
            res_right = res_right - 2
        end
    else
        local cur_rd = res_defs[VideoWS.res_div] or res_defs[2]
        res_right = res_right - 36
        if UI.button("pm_res_cyc", cur_rd.lbl, res_right, cy + 5, 36, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Cycle viewport resolution: Full -> 1/2 -> 1/3 -> 1/4" }) then
            VideoWS.res_div = (VideoWS.res_div % 4) + 1
            dispatch("video.set_viewport_res", VideoWS.res_div)
        end
        res_right = res_right - 4
    end

    -- Compute Transport button group width first so Timecode + Frame Count fits cleanly without ever colliding!
    local tc_str = st.smpte_tc or "00:00:00:00"
    local f_str = string.format("F %d/%d", cur_f, last_f)
    local tc_w = UI.fonts.xs:getWidth(tc_str)
    local f_w = UI.fonts.xs:getWidth(f_str)
    local full_tc_box_w = tc_w + 10 + f_w + 14
    local compact_tc_box_w = tc_w + 12

    local span_avail = math.max(60, res_right - zx)
    local compact_t = (span_avail < 360)
    local b_home = compact_t and 22 or 26
    local b_step = compact_t and 20 or 24
    local b_play = compact_t and 42 or 52
    local b_loop = compact_t and 34 or 42
    local b_cache = compact_t and 38 or 48
    -- 7 buttons: |<  <  Play  >  >|  Loop  Cache (6 gaps of 3-4px)
    local bgap = compact_t and 3 or 4
    local total_tw = b_home * 2 + b_step * 2 + b_play + b_loop + b_cache + bgap * 6

    -- Bottom Timecode + Frame Count readout directly beside Zoom controls
    local tc_right = zx
    local free_for_tc = span_avail - total_tw - 10
    if free_for_tc >= full_tc_box_w then
        local bx_tc = zx + 2
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", bx_tc, cy + 5, full_tc_box_w, 22)
        UI.dotted_rect(bx_tc, cy + 5, full_tc_box_w, 22)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(tc_str, bx_tc + 6, cy + 9)
        UI.set_color(UI.theme.border_dotted)
        love.graphics.rectangle("fill", bx_tc + 6 + tc_w + 5, cy + 9, 1, 14)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(f_str, bx_tc + 6 + tc_w + 10, cy + 9)
        tc_right = bx_tc + full_tc_box_w + 6
    elseif free_for_tc >= compact_tc_box_w then
        local bx_tc = zx + 2
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", bx_tc, cy + 5, compact_tc_box_w, 22)
        UI.dotted_rect(bx_tc, cy + 5, compact_tc_box_w, 22)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(tc_str, bx_tc + 6, cy + 9)
        tc_right = bx_tc + compact_tc_box_w + 6
    elseif free_for_tc >= 58 then
        local bx_tc = zx + 2
        local fw_box = math.min(free_for_tc, f_w + 12)
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", bx_tc, cy + 5, fw_box, 22)
        UI.dotted_rect(bx_tc, cy + 5, fw_box, 22)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, f_str, fw_box - 8), bx_tc + 4, cy + 9)
        tc_right = bx_tc + fw_box + 4
    end

    -- Center: Transport controls [|<] [<] [Play] [>] [>|] [Loop] strictly inside [tc_right, res_right] (zero collision at 1024x640 / 200%!)
    local mid_avail = math.max(40, res_right - tc_right)
    local cx = math.max(tc_right, math.floor(tc_right + math.max(0, mid_avail - total_tw) * 0.5))
    local bx = cx
    if bx + b_home <= res_right then
        if UI.button("pt_home", "|<", bx, cy + 5, b_home, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Jump to first frame [Home]" }) then
            dispatch("playback.seek", 0)
        end
        bx = bx + b_home + bgap
    end
    if bx + b_step <= res_right then
        if UI.button("pt_prev", "<", bx, cy + 5, b_step, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Step back 1 frame [Left]" }) then
            dispatch("playback.seek", math.max(0, cur_f - 1))
        end
        bx = bx + b_step + bgap
    end
    local eff_play_w = math.min(b_play, math.max(28, res_right - bx))
    if eff_play_w >= 28 then
        local play_lbl = state.buffering_play and "Buf..." or (state.playing and "Pause" or "Play")
        if UI.button("pt_play", UI.truncate(UI.fonts.xs, play_lbl, eff_play_w - 4), bx, cy + 5, eff_play_w, 22, { primary = true, font = UI.fonts.xs, align = "center", tooltip = "Play / Pause [Space] (auto-caches slow high-res frames when Cache is ON)" }) then
            dispatch("playback.toggle")
        end
        bx = bx + eff_play_w + bgap
    end
    if bx + b_step <= res_right then
        if UI.button("pt_next", ">", bx, cy + 5, b_step, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Step forward 1 frame [Right]" }) then
            dispatch("playback.seek", math.min(last_f, cur_f + 1))
        end
        bx = bx + b_step + bgap
    end
    if bx + b_home <= res_right then
        if UI.button("pt_end", ">|", bx, cy + 5, b_home, 22, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Jump to last frame [End]" }) then
            dispatch("playback.seek", last_f)
        end
        bx = bx + b_home + bgap
    end
    if bx + b_loop <= res_right then
        if UI.button("pt_loop", "Loop", bx, cy + 5, b_loop, 22, { active = state.nle and state.nle.loop_work_area, ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Toggle Work Area loop playback" }) then
            if state.nle then state.nle.loop_work_area = not state.nle.loop_work_area; dispatch("nle.commit_live") end
        end
        bx = bx + b_loop + bgap
    end
    if bx + b_cache <= res_right then
        local cn = (state.status and state.status.cached_frame_count) or 0
        local cmb = (state.status and state.status.cache_bytes_mb) or 0
        local clbl = state.buffering_play and ("Buf:" .. tostring(cn)) or "Cache"
        local ctip = string.format("Active RAM Preview Cache (%s · %d frames · %.0f MB). Auto-caches high-res frames for locked-FPS playback.", state.auto_cache and "ON" or "OFF", cn, cmb)
        if UI.button("pt_cache", UI.truncate(UI.fonts.xs, clbl, b_cache - 4), bx, cy + 5, b_cache, 22, { active = state.auto_cache, ghost = true, font = UI.fonts.xs, align = "center", tooltip = ctip }) then
            dispatch("playback.toggle_cache")
        end
    end
end

function VideoWS.draw(x, y, w, h, state, dispatch)
    sync_dual_flags()

    -- Responsive layout clamping guaranteed non-overlapping at 1440x860, 1024x640, and 150%/200% high-DPI scale (GLT-082)!
    local min_top_h = math.min(132, math.floor(h * 0.48))
    local min_tl_h = math.min(148, math.floor(h * 0.46))
    local tl_h = math.max(min_tl_h, math.min(math.max(min_tl_h, h - min_top_h), math.floor(h * VideoWS.tl_frac)))
    local top_h = math.max(60, h - tl_h)

    local compact_w = (w <= 1080)
    local min_cw = math.min(compact_w and 200 or 240, math.floor(w * 0.36))
    local lw_cap = math.floor(w * (compact_w and 0.24 or 0.26))
    local rw_cap = math.floor(w * (compact_w and 0.33 or 0.34))
    local lw = math.max(126, math.min(lw_cap, VideoWS.left_w))
    local rw = math.max(168, math.min(rw_cap, VideoWS.right_w))
    if lw + rw + min_cw > w then
        local avail_side = math.max(0, w - min_cw)
        lw = math.floor(avail_side * 0.42)
        rw = avail_side - lw
    end
    local cx = x + lw
    local cw = math.max(0, w - lw - rw)
    local rx = cx + cw

    -- 1. Left Dock: Project Bin | Effects
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, lw, top_h)
    UI.dotted_vline(cx - 1, y, top_h)
    local tw = math.floor((lw - 14) * 0.5)
    if UI.button("vlt_bin", (tw < 92) and "Bin" or "Project Bin", x + 6, y + 6, tw, 24, { active = VideoWS.left_tab == "bin", font = UI.fonts.xs, align = "center" }) then VideoWS.left_tab = "bin" end
    if UI.button("vlt_fx", "Effects", x + 8 + tw, y + 6, lw - 14 - tw, 24, { active = VideoWS.left_tab == "effects", font = UI.fonts.xs, align = "center" }) then VideoWS.left_tab = "effects" end
    UI.dotted_hline(x, y + 34, lw)

    if VideoWS.left_tab == "bin" then
        draw_project_bin(x, y + 36, lw - 1, top_h - 36, state, dispatch)
    else
        Library.draw(x, y + 36, lw - 1, top_h - 36, state, dispatch)
    end

    -- 2. Center Monitors: Side-by-Side Dual when wide (>= 480) OR clean [Source | Project] Tab Switcher when narrow (< 480)! (UX-19)
    local want_dual = (VideoWS.monitor_mode == "dual" or VideoWS.dual_monitor == true or VideoWS.monitor_mode == "source")
    if want_dual and cw >= 480 then
        local half = math.floor((cw - 4) * 0.5)
        draw_source_monitor(cx, y, half, top_h, state, dispatch)
        draw_project_monitor(cx + half + 4, y, cw - half - 4, top_h, state, dispatch)
    elseif cw < 480 and (want_dual or VideoWS.source_item ~= nil) then
        -- UX-19: Narrow-width [Source | Project] tab bar so Source Monitor is ALWAYS 100% reachable at 1040x660 / 150% / 200%!
        local mtab_h = 24
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", cx, y, cw, mtab_h)
        UI.dotted_hline(cx, y + mtab_h - 1, cw)
        local half_t = math.max(54, math.floor((cw - 14) * 0.5))
        local src_tab_lbl = VideoWS.source_item and ("Source · " .. UI.truncate(UI.fonts.xs, VideoWS.source_item.name or "Item", math.max(20, half_t - 58))) or "Source"
        if UI.button("vmon_tab_src", UI.truncate(UI.fonts.xs, src_tab_lbl, half_t - 6), cx + 5, y + 3, half_t, 18, {
            active = (VideoWS.narrow_mon_tab == "source"),
            ghost = (VideoWS.narrow_mon_tab ~= "source"),
            font = UI.fonts.xs,
            align = "center",
            tooltip = "Switch to Source Monitor (mark In/Out & Insert/Overwrite)",
        }) then
            VideoWS.narrow_mon_tab = "source"
        end
        if UI.button("vmon_tab_proj", "Project", cx + 9 + half_t, y + 3, cw - 14 - half_t, 18, {
            active = (VideoWS.narrow_mon_tab ~= "source"),
            ghost = (VideoWS.narrow_mon_tab == "source"),
            font = UI.fonts.xs,
            align = "center",
            tooltip = "Switch to Project Sequence Monitor",
        }) then
            VideoWS.narrow_mon_tab = "project"
        end

        if VideoWS.narrow_mon_tab == "source" then
            draw_source_monitor(cx, y + mtab_h, cw, math.max(40, top_h - mtab_h), state, dispatch)
        else
            draw_project_monitor(cx, y + mtab_h, cw, math.max(40, top_h - mtab_h), state, dispatch)
        end
    else
        draw_project_monitor(cx, y, cw, top_h, state, dispatch)
    end

    -- 3. Right Dock: Universal Contextual Inspector
    local target = VideoWS.resolve_target(state)
    Inspector.draw(rx, y, rw, top_h, target, state, dispatch)

    -- 4. Integrated Bottom Dock: Timeline | Keyframes | Curves | Drivers & Loop (ANI-01 / A25!)
    local by = y + top_h
    local tab_h = 26
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, by, w, tab_h)
    UI.dotted_hline(x, by, w)
    UI.dotted_hline(x, by + tab_h - 1, w)
    local btx = x + 8
    local ultra_bt = (w < 480)
    local bt_defs = ultra_bt and {
        { id = "timeline",  label = "TL" },
        { id = "keyframes", label = "Keys" },
        { id = "curves",    label = "Crv" },
        { id = "drivers",   label = "Drv" },
    } or {
        { id = "timeline",  label = "Timeline" },
        { id = "keyframes", label = "Keyframes" },
        { id = "curves",    label = "Curves" },
        { id = "drivers",   label = "Drivers & Loop" },
    }
    for _, bt in ipairs(bt_defs) do
        local btw = UI.fonts.xs:getWidth(bt.label) + (ultra_bt and 10 or 16)
        if btx + btw <= x + w - 4 then
            if UI.button("vbt_" .. bt.id, bt.label, btx, by + 3, btw, 20, { active = VideoWS.bottom_tab == bt.id, ghost = VideoWS.bottom_tab ~= bt.id, font = UI.fonts.xs, align = "center" }) then
                VideoWS.bottom_tab = bt.id
            end
            btx = btx + btw + 4
        end
    end
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    local meta_tags = ""
    if target and target.has_glitch then
        meta_tags = meta_tags .. " · [GLITCH]"
    end
    if target and target.has_transition then
        meta_tags = meta_tags .. string.format(" · [TR %df]", target.transition_duration_frames or 0)
    end
    local scope_note = "Target: " .. ((target and target.breadcrumb) or "No Selection") .. meta_tags
    local avail = (x + w - 8) - (btx + 12)
    if avail > 60 then
        love.graphics.print(UI.truncate(UI.fonts.xs, scope_note, avail), btx + 12, by + 6)
    end

    local dock_y = by + tab_h
    local dock_h = math.max(40, math.min(tl_h - tab_h, (y + h) - dock_y))
    if VideoWS.bottom_tab == "timeline" then
        KTimeline.draw(x, dock_y, w, dock_h, state, dispatch)
    else
        AnimDock.draw_dock(x, dock_y, w, dock_h, VideoWS.bottom_tab, target, state, dispatch)
    end
end

-- UX-45: Strictly visible scroll routing! NEVER route wheel to hidden Library when left_tab ~= "effects"!
function VideoWS.on_wheel(wx, wy)
    if UI.dispatch_wheel and UI.dispatch_wheel(wx, wy) then
        return true
    end
    if VideoWS.left_tab == "bin" and VideoWS._bin_rect and UI.in_rect(VideoWS._bin_rect.x, VideoWS._bin_rect.y, VideoWS._bin_rect.w, VideoWS._bin_rect.h) then
        VideoWS.bin_scroll = clamp((VideoWS.bin_scroll or 0) - wy * 36, 0, VideoWS._bin_max_scroll or 0)
        return true
    end
    if VideoWS.bottom_tab == "timeline" then
        if KTimeline.on_wheel(wx, wy) then return true end
    else
        if AnimDock.on_wheel(wy) then return true end
    end
    if VideoWS.left_tab == "effects" and Library.on_wheel(wy) then
        return true
    end
    if Inspector.on_wheel(wy) then
        return true
    end
    return false
end

return VideoWS
