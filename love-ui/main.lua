-- Ditherall v3.2.0 — Modular Desktop Creative Suite
-- Workspaces: HOME (Welcome) | IMAGE (3-Pane Layers) | VIDEO (Kdenlive NLE) | MOTION (AE Comps & Curves) | PRESETS
-- Authoritative Rust Core via LuaJIT FFI (`libdither_core.so`) + `.dith` v3 atomic persistence & recovery.

local Bridge      = require("lib.ffi_bridge")
local AudioEngine = require("lib.audio_engine")
local UI          = require("lib.ui")
local Dialogs     = require("lib.dialogs")
local json        = require("lib.json")
local PresetLab   = require("lib.preset_lab")
local Actions     = require("app.actions")
local Welcome     = require("home.welcome")
local Modals      = require("dialogs.modals")
local PrefsDialog = require("dialogs.preferences")
local Deliver     = require("delivery.render_dialog")
local Library     = require("widgets.library")
local Inspector       = require("widgets.inspector")
local GlitchInspector = require("widgets.glitch_inspector")
local SchemaInsp      = require("lib.inspector")
local Popovers    = require("widgets.popovers")
local ModulationPopover = require("widgets.modulation_popover")
local Labs        = require("widgets.studio_labs")
local ImageWS     = require("image.workspace")
local VideoWS     = require("editor.workspace")
local KTimeline   = require("editor.timeline")
local MotionWS    = require("motion.workspace")

local state = {
    bridge            = nil,
    catalog           = nil,
    nle               = nil,
    status            = nil,
    prefs             = nil,
    presets_v2        = {},
    motion_presets    = {},
    recent_projects   = {},
    cross_tab_assets  = {},
    _opened_image_once = false,
    recovery_sessions = {},
    missing_media     = {},
    export_queue      = {},
    loop_validation   = nil,
    expr_result       = nil,
    labs              = { status = nil, cues = {}, cue_active_idx = nil, capture_devices = {}, brush_strokes = 0, auto_armed = false, auto_fx_id = nil, auto_param = nil, capture_active = false, osc_active = false, osc_learn = false, cue_transitioning = false },

    workspace_tab     = "home", -- "home" | "image" | "video" | "preset_lab"
    last_editor_tab   = "image",
    nle_state_rev     = 0,
    default_interp    = "EaseInOut",
    default_loop_seconds = 5.0,
    auto_key          = false,
    preview_max_width = 960,
    selected_fx_id    = nil,
    selected_fx_ref   = nil, -- canonical { comp_id, clip_id, scope, owner_id, effect_id }
    selected_anim_prop = nil, -- { comp_id, clip_id, scope, owner_id, effect_id, effect_name, path, label, min, max, default }
    preset_target_snapshot = nil, -- S04-003: frozen explicit target when entering Preset Lab
    resolve_fx_target = nil, -- bound to active_fx_target for widgets like Library

    -- Playback & shuttle (`J/K/L`, Space) + Active RAM Frame Cache
    playing           = false,
    buffering_play    = false,
    auto_cache        = true,
    shuttle_speed     = 1.0, -- -2, -1, 0, 1, 2
    play_accum        = 0.0,

    -- Autosave, coalesced drag undo & toast notifications
    autosave_timer    = 0.0,
    last_edit_time    = 0.0,
    last_autosave_rev = 0,
    queue_poll_timer  = 0.0,
    drag_undo_pushed  = false,
    drag_proxy_active = false,
    toast_msg         = nil,
    toast_err         = false,
    toast_timer       = 0.0,
    allow_quit_now    = false,

    -- Automatic compiled-release updater (silent startup check + top-bar only when available)
    updater           = nil,
    updater_modal_open = false,
    updater_poll_accum = 0.0,
    updater_manual_check = false,
    updater_last_phase = "idle",
}

local function notify(msg, is_err)
    state.toast_msg = tostring(msg or "")
    state.toast_err = is_err == true
    state.toast_timer = is_err and 5.0 or 3.2
end

local function refresh_state(skip_nle)
    if not state.bridge then return end
    state.status = state.bridge:get_status() or {}
    if not skip_nle then
        state.nle = state.bridge:get_nle() or {}
        state.nle_state_rev = (state.nle_state_rev or 0) + 1
    end
    state.missing_media = state.bridge:get_missing_media() or {}
    state.export_queue = state.bridge:get_export_queue() or {}
    local t = (state.status.title or "Untitled")
    local dirty_s = state.status.dirty and " *" or ""
    love.window.setTitle("Ditherall — " .. t .. dirty_s)
end

local function refresh_home_lists()
    if not state.bridge then return end
    state.recent_projects = state.bridge:get_recent_projects() or {}
    state.recovery_sessions = state.bridge:scan_recovery() or {}
end

local function parse_fps_rational(raw)
    local s = tostring(raw or "30/1"):gsub("^%s+", ""):gsub("%s+$", "")
    local a, b = s:match("^(%d+)%s*/%s*(%d+)$")
    if a and b then
        local num, den = tonumber(a) or 30, tonumber(b) or 1
        if num > 0 and den > 0 then
            return num, den, num / den
        end
    end
    local f = tonumber(s)
    if f and f >= 1 and f <= 240 then
        local num = math.floor(f + 0.5)
        if math.abs(f - num) < 1e-4 then return num, 1, f end
        return math.floor(f * 1000 + 0.5), 1000, f
    end
    return 30, 1, 30.0
end

local function resolve_sequence_fps_parts()
    local nle = state.nle
    if nle then
        if type(nle.fps_rational) == "string" and nle.fps_rational ~= "" then
            return parse_fps_rational(nle.fps_rational)
        end
        local f = tonumber(nle.fps)
        if f and f > 0 then
            return parse_fps_rational(tostring(f))
        end
    end
    if state.status and tonumber(state.status.nle_fps) and tonumber(state.status.nle_fps) > 0 then
        return parse_fps_rational(tostring(state.status.nle_fps))
    end
    local pref_rat = state.prefs and state.prefs.editor and state.prefs.editor.default_fps_rational
    if pref_rat and pref_rat ~= "" then
        return parse_fps_rational(pref_rat)
    end
    return 30, 1, 30.0
end

local function apply_prefs_live(prefs)
    if not prefs then return end
    state.prefs = prefs
    if prefs.general then
        UI.show_tips = (prefs.general.show_tips ~= false)
        if prefs.general.tooltip_delay ~= nil then
            UI.tooltip_delay = math.max(0.0, math.min(2.0, tonumber(prefs.general.tooltip_delay) or 0.45))
        end
        state.toast_duration = math.max(1.0, math.min(10.0, tonumber(prefs.general.toast_duration_sec) or 3.0))
    end
    if prefs.appearance then
        UI.apply_theme(prefs.appearance.theme or "dark", prefs.appearance.high_contrast == true, prefs.appearance.accent_preset or "theme")
        local eff_scale = (tonumber(prefs.appearance.ui_scale) or 1.0) * (tonumber(prefs.appearance.font_scale) or 1.0)
        UI.set_scale(eff_scale)
        UI.compact_spacing = (prefs.appearance.compact_spacing == true)
        UI.reduce_motion = (prefs.appearance.reduce_motion == true)
        if prefs.appearance.tooltip_delay ~= nil then
            UI.tooltip_delay = math.max(0.0, math.min(2.0, tonumber(prefs.appearance.tooltip_delay) or 0.45))
        end
        if love.window and love.window.setVSync and prefs.appearance.vsync_mode then
            local vs = (prefs.appearance.vsync_mode == "off" and 0) or (prefs.appearance.vsync_mode == "adaptive" and -1) or 1
            pcall(love.window.setVSync, vs)
        end
    end
    if prefs.tooltip_delay ~= nil then
        UI.tooltip_delay = math.max(0.0, math.min(2.0, tonumber(prefs.tooltip_delay) or 0.45))
    end
    if prefs.audio then
        AudioEngine.configure(prefs.audio, false)
        state.audio_info = AudioEngine.get_info()
    end
    if prefs.cache then
        state.auto_cache = (prefs.cache.bg_cache_enabled ~= false)
        state.cache_idle_delay = math.max(0.1, (tonumber(prefs.cache.bg_cache_idle_ms) or 450) / 1000.0)
    end
    if prefs.shortcuts then
        UI.invert_scroll_v = (prefs.shortcuts.invert_scroll_v == true)
        UI.invert_scroll_h = (prefs.shortcuts.invert_scroll_h == true)
        UI.slider_sensitivity = tonumber(prefs.shortcuts.slider_sensitivity) or 1.0
        UI.fine_drag_multiplier = tonumber(prefs.shortcuts.fine_drag_multiplier) or 0.15
    end
    if prefs.export then
        if prefs.export.default_crf then Deliver.crf = tonumber(prefs.export.default_crf) or Deliver.crf end
        if prefs.export.default_image_quality then Deliver.img_quality = tonumber(prefs.export.default_image_quality) or Deliver.img_quality end
        if prefs.export.hardware_encoder then Deliver.precomp_hw = prefs.export.hardware_encoder end
    end
    if prefs.animation then
        state.default_interp = prefs.animation.default_easing or prefs.animation.default_interp or "EaseInOut"
        state.default_loop_seconds = tonumber(prefs.animation.default_loop_seconds) or 5.0
        state.auto_key = (prefs.animation.auto_key_default == true)
    end
    if prefs.playback then
        local q = prefs.playback.preview_quality or "auto"
        local cap = tonumber(prefs.playback.drag_proxy_max_w) or tonumber(prefs.playback.preview_max_width)
        if q == "full" then cap = 1920
        elseif q == "half" then cap = 640
        elseif q == "quarter" then cap = 360
        elseif not cap then cap = 960 end
        state.preview_max_width = cap
        if state.bridge and state.bridge.set_preview_cap then
            state.bridge:set_preview_cap(cap)
        end
        if state.bridge and state.bridge.get_gpu_info then
            state.gpu_info = state.bridge:get_gpu_info()
        end
    end
    if state.bridge and state.bridge.get_cache_stats then
        state.cache_stats = state.bridge:get_cache_stats()
    end
end

local function active_fx_target()
    if state.workspace_tab == "video" then
        return VideoWS.resolve_target(state)
    elseif state.workspace_tab == "preset_lab" and state.preset_target_snapshot then
        -- S04-003 / PRE-02: Preserve frozen workspace & explicit owner target across Preset Lab!
        local snap = state.preset_target_snapshot
        local tgt = (snap.workspace == "video") and VideoWS.resolve_target(state) or ImageWS.resolve_target(state)
        if not tgt or not tgt.valid or tgt.scope ~= snap.scope or (tgt.owner_id or 0) ~= (snap.owner_id or 0) then
            return {
                valid = false,
                warning = "Frozen preset target '" .. tostring(snap.breadcrumb or snap.scope) .. "' is no longer present. Re-select a target first.",
            }
        end
        return tgt
    end
    return ImageWS.resolve_target(state)
end
state.resolve_fx_target = active_fx_target

local function find_layer_recursive(layers, target_id)
    if type(layers) ~= "table" then return nil end
    for _, l in ipairs(layers) do
        if l.id == target_id then return l end
        if l.content and l.content.type == "group" and type(l.content.children) == "table" then
            local hit = find_layer_recursive(l.content.children, target_id)
            if hit then return hit end
        end
    end
    return nil
end

local function find_comp_in_nle(nle, comp_id)
    if not nle or not comp_id or comp_id == "" then return nil end
    if type(nle.compositions) == "table" then
        if nle.compositions[comp_id] and type(nle.compositions[comp_id]) == "table" then
            return nle.compositions[comp_id]
        end
        for _, c in ipairs(nle.compositions) do
            if type(c) == "table" and c.comp_id == comp_id then
                return c
            end
        end
    end
    return nil
end

-- Strictly validates an explicit target `{ comp_id, clip_id, scope, owner_id, breadcrumb }` against live `state.nle`.
-- Returns `{ primary_effects, mirror_effects, comp_id, clip_id, scope, owner_id, breadcrumb }` or `nil, error_msg`.
local function resolve_canonical_target(nle, target)
    if not nle then return nil, "No active project document." end
    if type(target) ~= "table" or not target.scope or target.scope == "" then
        return nil, "No explicit FX target selected."
    end
    local sc = target.scope
    local oid = tonumber(target.owner_id) or 0

    if sc == "master" or sc == "sequence_master" then
        nle.effect_layers = nle.effect_layers or {}
        return {
            primary_effects = nle.effect_layers,
            scope = "master",
            owner_id = 0,
            breadcrumb = target.breadcrumb or "Sequence > Master FX",
        }
    elseif sc == "track" then
        local function find_tr_rec(tlist)
            for _, tr in ipairs(tlist or {}) do
                if tr.id == oid then return tr end
                for _, cl in ipairs(tr.clips or {}) do
                    if type(cl.nested_tracks) == "table" and #cl.nested_tracks > 0 then
                        local hit = find_tr_rec(cl.nested_tracks)
                        if hit then return hit end
                    end
                end
            end
            return nil
        end
        local tr = find_tr_rec(nle.tracks)
        if tr then
            tr.effects = tr.effects or {}
            return {
                primary_effects = tr.effects,
                scope = "track",
                owner_id = tr.id,
                breadcrumb = target.breadcrumb or ("Sequence > Track " .. tostring(tr.name or tr.id)),
            }
        end
        return nil, "Target track (id=" .. tostring(oid) .. ") no longer exists."
    elseif sc == "clip" or sc == "video_clip" then
        local cid = tonumber(target.clip_id) or oid
        local function find_cl_rec(tlist)
            for _, tr in ipairs(tlist or {}) do
                for _, cl in ipairs(tr.clips or {}) do
                    if cl.id == cid then return cl, tr end
                    if type(cl.nested_tracks) == "table" and #cl.nested_tracks > 0 then
                        local hcl, htr = find_cl_rec(cl.nested_tracks)
                        if hcl then return hcl, htr end
                    end
                end
            end
            return nil, nil
        end
        local cl, tr = find_cl_rec(nle.tracks)
        if cl then
            cl.effects = cl.effects or {}
            return {
                primary_effects = cl.effects,
                scope = "clip",
                owner_id = cl.id,
                clip_id = cl.id,
                breadcrumb = target.breadcrumb or ("Sequence > " .. tostring(tr and tr.name or "V1") .. " > " .. tostring(cl.name or "Clip")),
            }
        end
        return nil, "Target clip (id=" .. tostring(cid) .. ") no longer exists."
    elseif sc == "image_legacy" then
        nle.image_effect_layers = nle.image_effect_layers or {}
        return {
            primary_effects = nle.image_effect_layers,
            scope = "image_legacy",
            owner_id = 0,
            breadcrumb = target.breadcrumb or "Image Stack (Global)",
        }
    elseif sc == "image_master" or sc == "comp_master" or sc == "image_layer" or sc == "comp_layer" then
        local req_cid = (target.comp_id and target.comp_id ~= "") and tostring(target.comp_id) or nil
        local reg_comp = req_cid and find_comp_in_nle(nle, req_cid) or nil
        local img_doc = nle.image_doc
        local doc_matches = (img_doc ~= nil) and (not req_cid or img_doc.comp_id == req_cid or (not reg_comp and req_cid == nle.active_comp_id))

        local primary_doc = reg_comp or (doc_matches and img_doc or nil)
        if not primary_doc then
            return nil, "Target composition '" .. tostring(req_cid or "active") .. "' no longer exists."
        end
        local resolved_cid = primary_doc.comp_id or req_cid
        -- Mirror sibling copy if both `compositions[comp_id]` and `image_doc` represent the same composition
        local mirror_doc = nil
        if reg_comp and img_doc and img_doc ~= reg_comp and img_doc.comp_id == resolved_cid then
            mirror_doc = img_doc
        elseif (not reg_comp) and img_doc and resolved_cid then
            local found_reg = find_comp_in_nle(nle, resolved_cid)
            if found_reg and found_reg ~= img_doc then
                mirror_doc = found_reg
            end
        end

        if sc == "image_master" or sc == "comp_master" then
            primary_doc.master_fx = primary_doc.master_fx or {}
            local mir_fx = nil
            if mirror_doc then
                mirror_doc.master_fx = mirror_doc.master_fx or {}
                mir_fx = mirror_doc.master_fx
            end
            return {
                primary_effects = primary_doc.master_fx,
                mirror_effects = mir_fx,
                comp_id = resolved_cid,
                clip_id = target.clip_id,
                scope = "image_master",
                owner_id = 0,
                breadcrumb = target.breadcrumb or (tostring(primary_doc.name or "Composition") .. " > Master FX"),
            }
        else
            local lyr = find_layer_recursive(primary_doc.layers, oid)
            if not lyr then
                return nil, "Target layer (id=" .. tostring(oid) .. ") no longer exists in '" .. tostring(primary_doc.name or resolved_cid or "composition") .. "'."
            end
            lyr.effects = lyr.effects or {}
            local mir_fx = nil
            if mirror_doc then
                local mlyr = find_layer_recursive(mirror_doc.layers, oid)
                if mlyr then
                    mlyr.effects = mlyr.effects or {}
                    mir_fx = mlyr.effects
                end
            end
            return {
                primary_effects = lyr.effects,
                mirror_effects = mir_fx,
                comp_id = resolved_cid,
                clip_id = target.clip_id,
                scope = "image_layer",
                owner_id = lyr.id,
                breadcrumb = target.breadcrumb or (tostring(primary_doc.name or "Composition") .. " > Layer: " .. tostring(lyr.name or "Layer")),
            }
        end
    end

    return nil, "Unsupported FX target scope '" .. tostring(sc) .. "'."
end

local function commit_nle_live(label)
    if not state.bridge or not state.nle then return end
    local is_live_drag = (label == nil and UI.down == true)
    if label then
        state.bridge:push_undo(label)
    elseif UI.down and not state.drag_undo_pushed then
        -- Coalesced single undo step across continuous slider / canvas drags!
        state.bridge:push_undo("Adjust Parameter")
        state.drag_undo_pushed = true
    elseif not UI.down then
        state.bridge:push_undo("Edit Parameter")
    end
    local ok, err = state.bridge:set_nle(state.nle)
    if not ok then
        notify(err or "State sync failed", true)
        return
    end
    -- CT-03: Capture live automation samples whenever Automation Record is armed!
    if state.labs and state.labs.auto_armed and state.bridge.labs_command then
        local tgt = active_fx_target()
        local fx_list = (tgt and tgt.valid and tgt.effects) or {}
        local rec_id = state.labs.auto_fx_id or state.selected_fx_id
        local rec_param = state.labs.auto_param or "intensity"
        for _, fx in ipairs(fx_list) do
            if (rec_id == nil or fx.id == rec_id) and fx.params and fx.params[rec_param] ~= nil then
                state.bridge:labs_command({
                    cmd = "auto_record_sample",
                    frame = (state.status and state.status.current_frame) or 0,
                    value = tonumber(fx.params[rec_param]) or 0,
                })
                break
            end
        end
    end
    if is_live_drag then
        if not state.drag_proxy_active then
            state.drag_proxy_active = true
            state.bridge:set_interactive_drag(true)
        end
        state.bridge:render()
        state.last_edit_time = love.timer.getTime()
        state.loop_validation = nil
        -- Skip heavy get_nle / missing_media / export_queue JSON roundtrips mid-drag!
        state.status = state.bridge:get_status() or state.status
        state.nle_state_rev = (state.nle_state_rev or 0) + 1
    else
        if state.drag_proxy_active then
            state.drag_proxy_active = false
            state.bridge:set_interactive_drag(false)
        end
        state.bridge:render()
        state.last_edit_time = love.timer.getTime()
        state.loop_validation = nil
        refresh_state(false)
    end
end

local function switch_workspace(ws, skip_auto_sync)
    -- ANI-01 / A25: Route legacy "motion" workspace or "video_anim" seamlessly into Video's integrated Animation dock!
    if ws == "motion" or ws == "video_anim" then
        VideoWS.bottom_tab = "drivers"
        ws = "video"
    end
    -- S04-003: Freeze explicit workspace + owner target when entering Preset Lab!
    if ws == "preset_lab" and state.workspace_tab ~= "preset_lab" then
        local prev_ws = (state.workspace_tab == "video") and "video" or ((state.workspace_tab == "image") and "image" or (state.last_editor_tab or "image"))
        local tgt = (prev_ws == "video") and VideoWS.resolve_target(state) or ImageWS.resolve_target(state)
        if tgt and tgt.valid then
            state.preset_target_snapshot = {
                workspace = prev_ws,
                scope = tgt.scope,
                owner_id = tgt.owner_id or 0,
                breadcrumb = tgt.breadcrumb,
            }
        else
            state.preset_target_snapshot = nil
        end
    elseif ws ~= "preset_lab" then
        state.preset_target_snapshot = nil
    end
    if ws == "image" or ws == "video" then
        state.last_editor_tab = ws
    end
    local prev_ws = state.workspace_tab
    state.workspace_tab = ws
    state.playing = false
    if state.bridge then
        local cur_f = (state.status and state.status.current_frame) or 0
        if (not skip_auto_sync) and ws == "image" and prev_ws == "video" and state.nle then
            -- Two-way sync VIDEO -> IMAGE: open the selected (or playhead/first) timeline clip's linked composition!
            local focus_clip = nil
            for _, tr in ipairs(state.nle.tracks or {}) do
                for _, cl in ipairs(tr.clips or {}) do
                    if cl.id == KTimeline.selected_clip_id then focus_clip = cl; break end
                end
                if focus_clip then break end
            end
            if not focus_clip then
                for _, tr in ipairs(state.nle.tracks or {}) do
                    for _, cl in ipairs(tr.clips or {}) do
                        local dur = math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
                        local st_f = cl.timeline_start or 0
                        if cur_f >= st_f and cur_f < st_f + dur then focus_clip = cl; break end
                    end
                    if focus_clip then break end
                end
            end
            if not focus_clip then
                for _, tr in ipairs(state.nle.tracks or {}) do
                    if tr.clips and tr.clips[1] then focus_clip = tr.clips[1]; break end
                end
            end
            if focus_clip then
                if focus_clip.source_comp_id and focus_clip.source_comp_id ~= "" then
                    local cid = focus_clip.source_comp_id
                    state.bridge:composition_command({
                        op = "select_comp",
                        comp_id = cid,
                        clip_id = focus_clip.id,
                        frame = cur_f,
                    })
                    ImageWS.closed_comp_ids[cid] = nil
                    local ref = state.selected_fx_ref
                    if ref and ref.comp_id == cid then
                        if ref.scope == "comp_master" or ref.scope == "image_master" then
                            ImageWS.selected_layer_id = "master"
                        elseif (ref.scope == "comp_layer" or ref.scope == "image_layer") and ref.owner_id and ref.owner_id > 0 then
                            ImageWS.selected_layer_id = ref.owner_id
                        else
                            ImageWS.selected_layer_id = nil
                        end
                    else
                        ImageWS.selected_layer_id = nil
                    end
                elseif focus_clip.path and focus_clip.path ~= ""
                    and not tostring(focus_clip.name or ""):match("%(Original%)$")
                    and not tostring(focus_clip.name or ""):match("%(Snapshot%)$")
                then
                    local lres = state.bridge:composition_command({
                        op = "link_clip_to_comp",
                        clip_id = focus_clip.id,
                        frame = cur_f,
                    })
                    if lres and lres.ok and lres.comp_id then
                        ImageWS.closed_comp_ids[lres.comp_id] = nil
                        ImageWS.selected_layer_id = nil
                    end
                end
            end
        elseif (not skip_auto_sync) and ws == "video" and prev_ws == "image" and state.nle then
            -- Two-way sync IMAGE -> VIDEO: auto-select the timeline clip linked to the active Image composition!
            local active_cid = (state.nle.image_doc and state.nle.image_doc.comp_id) or state.nle.active_comp_id
            if active_cid and active_cid ~= "" then
                for ti, tr in ipairs(state.nle.tracks or {}) do
                    local matched = false
                    for _, cl in ipairs(tr.clips or {}) do
                        if cl.source_comp_id == active_cid then
                            KTimeline.selected_clip_id = cl.id
                            KTimeline.selected_track_idx = ti
                            KTimeline.selected_scope = "clip"
                            Inspector.source_expanded = true
                            if state.selected_fx_ref then
                                state.selected_fx_ref.comp_id = active_cid
                                state.selected_fx_ref.clip_id = cl.id
                            end
                            matched = true
                            break
                        end
                    end
                    if matched then break end
                end
            end
        end
        if ws == "video" then
            state.bridge:set_workspace_mode(true)
        elseif ws == "image" then
            state.bridge:set_workspace_mode(false)
        end
        refresh_state(false)
    end
    if ws == "home" then
        refresh_home_lists()
    elseif ws == "preset_lab" then
        PresetLab.reload(state.bridge)
    end
end

local function find_image_layer_recursive(layers, layer_id)
    if type(layers) ~= "table" or not layer_id then return nil end
    for _, l in ipairs(layers) do
        if l.id == layer_id then return l end
        if l.content and l.content.type == "group" and type(l.content.children) == "table" then
            local hit = find_image_layer_recursive(l.content.children, layer_id)
            if hit then return hit end
        end
    end
    return nil
end

local function record_cross_tab_asset(name, path, kind, source_tab, source_comp_id)
    local list = state.cross_tab_assets
    for i = #list, 1, -1 do
        if list[i].path == path then table.remove(list, i) end
    end
    list[#list + 1] = {
        name = name,
        path = path,
        kind = kind,
        source_tab = source_tab,
        source_comp_id = source_comp_id or "",
    }
    while #list > 64 do table.remove(list, 1) end
end

local function find_schema(kind)
    if not state.catalog or not state.catalog.effect_schemas then return nil end
    for _, sc in ipairs(state.catalog.effect_schemas) do
        if sc.kind == kind then return sc end
    end
    return nil
end

local function make_default_effect(kind, algo_id)
    local id = (state.nle and state.nle.next_id or 100) + math.random(1, 9999)
    if state.nle then state.nle.next_id = id + 1 end
    local sc = find_schema(kind)
    local fx = {
        id = id,
        name = (sc and sc.label) or kind,
        kind = kind,
        enabled = true,
        opacity = 1.0,
        blend_mode = "Normal",
        params = {},
        string_params = {},
        keyframes = {},
        animated_channels = {},
    }
    if sc and sc.params then
        for _, p in ipairs(sc.params) do
            if p.default_num ~= nil then fx.params[p.id] = p.default_num end
            if p.default_str ~= nil then fx.string_params[p.id] = p.default_str end
        end
    end
    if kind == "Bloom" then
        fx.string_params.glare_mode = "multiscale"
    elseif kind == "Dither" then
        local a = algo_id or "Bayer4"
        fx.name = (a == "SpectralPhosphor") and "Spectral Phosphor" or ("Dither · " .. a)
        fx.dither_config = {
            dither = { algorithm = a, spread = 1.0, error_strength = 1.0, color_space = "OkLab", halftone_cell = 6.0, halftone_angle = 45.0 },
            palette = { source = "Preset", preset_id = "pico8", custom_colors = {} },
            adjust = { pixel_scale = 1, contrast = 0.0, brightness = 0.0, saturation = 0.0, hue_shift = 0.0 },
        }
        if a == "SpectralPhosphor" then
            fx.dither_config.dither.spectral = require("lib.inspector").default_spectral_settings()
        end
    elseif kind == "AdvancedGlitch" then
        local g = GlitchInspector.make_default_group()
        fx.name = "Advanced Glitch"
        fx.glitch_group = g
        fx.params.master_mix = g.master_mix
        fx.params.seed = g.seed
        fx.field_bindings = json.array({})
    end
    return fx
end

local function apply_motion_preset_to_target(mp, explicit_fx)
    if not mp or not mp.id then return end
    local st = state.status or {}
    local work_in = (state.nle and state.nle.work_in) or 0
    local work_out = (state.nle and state.nle.work_out) or 0
    local dur = (work_out > work_in) and (work_out - work_in)
        or (state.workspace_tab == "video" and (st.nle_total_frames or 150) or (st.active_comp_frames or 150))

    local tgt = active_fx_target()
    if not tgt or not tgt.valid or not tgt.effects then
        notify("Select a valid layer, clip, or Master FX first", true)
        return
    end
    local fx = explicit_fx
    if not fx then
        for _, e in ipairs(tgt.effects) do
            if e.id == state.selected_fx_id then fx = e; break end
        end
    end
    -- ANI-06 / ANI-07: Do NOT silently add unrelated effects or map Transform -> RuttEtra!
    if not fx then
        notify("Add and select a compatible effect first before applying '" .. tostring(mp.name or mp.id) .. "'", true)
        return
    end
    local ref = state.selected_fx_ref
    local res = state.bridge:animation_command({
        op = "apply_recipe",
        comp_id = tgt.comp_id or (ref and ref.effect_id == fx.id and ref.comp_id) or nil,
        clip_id = tgt.clip_id or (ref and ref.effect_id == fx.id and ref.clip_id) or nil,
        scope = (ref and ref.effect_id == fx.id and ref.scope) or tgt.scope,
        owner_id = (ref and ref.effect_id == fx.id and ref.owner_id) or tgt.owner_id or 0,
        effect_id = fx.id,
        recipe_id = mp.id,
        period_frames = math.max(2, dur),
        cycles = 1,
    })
    if res and res.ok then
        refresh_state(false)
        local fps = (state.workspace_tab == "video") and (st.nle_fps or 30.0) or (st.active_comp_fps or 30.0)
        local rep = state.bridge:validate_loop_range({
            start_frame = (work_out > work_in) and work_in or 0,
            period_frames = math.max(2, dur),
            fps = fps,
            full_resolution = false,
        })
        state.loop_validation = rep
        Deliver.last_loop_report = rep
        notify("Applied " .. (mp.name or mp.id) .. " (" .. tostring(rep and rep.certification or "ready") .. ")")
    else
        notify(tostring(res and res.error or "Recipe incompatible with selected effect"), true)
    end
end

local dispatch -- forward declaration

local function do_save_project(force_as, after_cb)
    local path = (not force_as) and state.status and state.status.project_path or ""
    if path == "" then
        local def_name = ((state.status and state.status.title) or "Untitled") .. ".dith"
        local picked, err = Dialogs.save_file("Save Ditherall Project", def_name, "Ditherall Project", "*.dith")
        if err then
            UI.show_error_dialog("Save Dialog Failed", err, { retry_action = force_as and "project.save_as" or "project.save" })
            return
        end
        if not picked then return end
        path = picked
    end
    local ws = (state.workspace_tab == "home") and (state.last_editor_tab or "image") or state.workspace_tab
    local res = state.bridge:save_project_dith(path, ws)
    if res and res.ok then
        refresh_state(false)
        refresh_home_lists()
        notify("Saved " .. (res.path:match("([^/]+)$") or res.path))
        if after_cb then after_cb() end
    else
        UI.show_error_dialog("Save Failed", tostring(res and res.error or "Unable to save project file."), { retry_action = force_as and "project.save_as" or "project.save" })
    end
end

local function do_open_project_path(path)
    if not path or path == "" then return end
    local res = state.bridge:load_project_dith(path)
    if res and res.ok then
        ImageWS.closed_comp_ids = {}
        ImageWS.selected_layer_id = nil
        KTimeline.selected_clip_id = nil
        VideoWS.source_item = nil
        state.selected_fx_id = nil
        state.selected_fx_ref = nil
        refresh_state(false)
        refresh_home_lists()
        switch_workspace(res.workspace_tab or "image", true)
        local note = "Opened " .. (res.title or path)
        if res.migrated_from_version then
            note = note .. " (migrated from v" .. tostring(res.migrated_from_version) .. " — save as .dith)"
        end
        notify(note)
        if res.missing_media and #res.missing_media > 0 then
            Modals.open_relink(res.missing_media)
        end
    else
        UI.show_error_dialog("Open Project Failed", "Could not open '" .. tostring(path) .. "':\n" .. tostring(res and res.error or "Unknown error"), { retry_action = "project.open_path", retry_payload = path })
    end
end

dispatch = function(action, payload)
    local is_dirty = state.status and state.status.dirty

    -- Workspace Navigation
    if action == "workspace.home" or action == "project.home" then
        switch_workspace("home")
    elseif action == "workspace.image" then
        switch_workspace("image")
    elseif action == "workspace.video" then
        switch_workspace("video")
    elseif action == "workspace.motion" then
        switch_workspace("motion")
    elseif action == "workspace.preset_lab" then
        switch_workspace("preset_lab")

    -- Project Lifecycle (`.dith` v3 + Legacy `.undither` + Dirty Guard)
    elseif action == "project.new" then
        Welcome.wizard_open = true
        switch_workspace("home")
    elseif action == "project.create_template" then
        Modals.request_dirty_guard(is_dirty, "Creating a new project will close the current project.", function()
            local req = {}
            for k, v in pairs(payload or { template = "blank" }) do req[k] = v end
            if not req.fps_rational and state.prefs and state.prefs.editor and state.prefs.editor.default_fps_rational then
                req.fps_rational = state.prefs.editor.default_fps_rational
            end
            local res = state.bridge:new_project_from_template(req)
            if res and res.ok then
                ImageWS.closed_comp_ids = {}
                ImageWS.selected_layer_id = nil
                KTimeline.selected_clip_id = res.clip_id or nil
                VideoWS.source_item = nil
                KTimeline.selected_scope = "clip"
                state.selected_fx_id = nil
                state.selected_anim_prop = nil
                ImageWS.reset_view()
                refresh_state(false)
                if state.nle and state.prefs and state.prefs.animation and state.prefs.animation.loop_preview_default ~= nil then
                    state.nle.loop_work_area = (state.prefs.animation.loop_preview_default ~= false)
                    state.bridge:set_nle(state.nle)
                end
                switch_workspace(res.workspace or "image", true)
                notify("Created " .. tostring(res.title or "Project"))
            else
                notify("Create failed: " .. tostring(res and res.error), true)
            end
        end)
    elseif action == "project.open" then
        Modals.request_dirty_guard(is_dirty, "Opening another project will close the current project.", function()
            local path, err = Dialogs.open_file("Open Ditherall Project", "Ditherall Projects", "*.dith *.undither")
            if err then UI.show_error_dialog("Open Project Failed", err, { retry_action = "project.open" })
            elseif path then do_open_project_path(path) end
        end)
    elseif action == "project.open_path" then
        Modals.request_dirty_guard(is_dirty, "Opening another project will close the current project.", function()
            do_open_project_path(payload)
        end)
    elseif action == "project.save" then
        do_save_project(false, nil)
    elseif action == "project.save_as" then
        do_save_project(true, nil)
    elseif action == "project.save_then" then
        do_save_project(false, payload)
    elseif action == "project.close" then
        local has_proj = state.status and (state.status.has_user_media or (state.status.project_path and state.status.project_path ~= ""))
        if not has_proj and not is_dirty then
            switch_workspace("home")
        else
            local proj_title = (state.status and state.status.title and state.status.title ~= "") and state.status.title or "Untitled"
            Modals.request_dirty_guard(is_dirty, "You have unsaved changes in \"" .. proj_title .. "\".", function()
                state.playing = false
                state.buffering_play = false
                if state.bridge then
                    state.bridge:clear_preview_cache()
                    state.bridge:new_project_from_template({ template = "close" })
                end
                ImageWS.closed_comp_ids = {}
                ImageWS.selected_layer_id = nil
                ImageWS.comp_overflow_open = false
                KTimeline.selected_clip_id = nil
                VideoWS.source_item = nil
                state.selected_fx_id = nil
                state.selected_fx_ref = nil
                state.selected_anim_prop = nil
                state.cross_tab_assets = {}
                ImageWS.reset_view()
                refresh_state(false)
                refresh_home_lists()
                switch_workspace("home")
                notify("Closed " .. proj_title)
            end)
        end
    elseif action == "project.collect" then
        local dir, err = Dialogs.select_directory("Choose Destination Folder for Collected Project")
        if err then UI.show_error_dialog("Collect Files Failed", err, { retry_action = "project.collect" })
        elseif dir then
            local ws = (state.workspace_tab == "home") and (state.last_editor_tab or "image") or state.workspace_tab
            local rep = state.bridge:collect_project(dir, ws)
            if rep and rep.ok then
                notify(string.format("Collected %d file(s) -> %s", rep.copied_files or 0, rep.dest_project_path or dir))
            else
                UI.show_error_dialog("Collect Files Failed", tostring(rep and rep.error or "Failed to collect project files."), { retry_action = "project.collect" })
            end
        end

    -- Crash Recovery & Recents
    elseif action == "recovery.restore" and payload then
        local res = state.bridge:recover_session(payload.latest_snapshot_path)
        if res and res.ok then
            ImageWS.closed_comp_ids = {}
            refresh_state(false)
            refresh_home_lists()
            switch_workspace(res.workspace_tab or "image", true)
            notify("Recovered unsaved session: " .. tostring(res.title or "Untitled") .. " (save as .dith!)")
        else
            UI.show_error_dialog("Recovery Failed", tostring(res and res.error or "Unable to restore session snapshot."), { retry_action = "recovery.restore", retry_payload = payload })
        end
    elseif action == "recovery.dismiss" and payload then
        state.bridge:dismiss_recovery(payload.project_id, payload.session_id)
        refresh_home_lists()
        notify("Dismissed recovery session")
    elseif action == "recent.pin" then
        state.bridge:recent_project_action("pin", payload)
        refresh_home_lists()
    elseif action == "recent.remove" then
        state.bridge:recent_project_action("remove", payload)
        refresh_home_lists()

    -- Media Open / Import / Relink (FU-08 / FU-T21: full readable copyable error dialog on failure!)
    elseif action == "media.open_image" then
        local path, err = Dialogs.open_file("Open Image / GIF", "Images & GIFs", "*.png *.jpg *.jpeg *.gif *.webp *.bmp *.hdr *.exr")
        if err then UI.show_error_dialog("Import Failed", err, { retry_action = "media.open_image" })
        elseif path then
            -- Animated GIFs belong in the Video Editor timeline so they actually play frame-by-frame!
            if Dialogs.is_video_path(path) then
                local has_clips = false
                for _, tr in ipairs((state.nle and state.nle.tracks) or {}) do
                    if tr.clips and #tr.clips > 0 then has_clips = true; break end
                end
                local ok_gif = false
                if not has_clips then
                    ok_gif = state.bridge:load_video(path, state.preview_max_width)
                else
                    local end_f = (state.status and state.status.nle_total_frames) or 0
                    ok_gif = state.bridge:nle_add_clip(0, path, end_f) > 0
                end
                if ok_gif then
                    refresh_state(false)
                    local tr1 = state.nle and state.nle.tracks and state.nle.tracks[1]
                    if tr1 and tr1.clips and #tr1.clips > 0 then
                        KTimeline.selected_clip_id = tr1.clips[#tr1.clips].id
                        KTimeline.selected_track_idx = 1
                        KTimeline.selected_scope = "clip"
                    end
                    local fname = path:match("([^/\\]+)$") or path
                    record_cross_tab_asset(fname, path, "video", (state.status and state.status.title) or "Video Tab", (state.status and state.status.active_comp_id) or "")
                    switch_workspace("video")
                    notify("Opened animated GIF in Video Editor: " .. fname)
                else
                    refresh_state(true)
                    UI.show_error_dialog("Import Failed", tostring((state.status and state.status.last_error) or ("Failed to open GIF: " .. tostring(path))), { retry_action = "media.open_image" })
                end
            elseif state.bridge:load_image(path) then
                ImageWS.selected_layer_id = nil
                state.selected_fx_id = nil
                state.selected_fx_ref = nil
                ImageWS.reset_view()
                refresh_state(false)
                -- Open Effects tab by default when opening an image for the first time!
                if not state._opened_image_once then
                    ImageWS.left_tab = "effects"
                    state._opened_image_once = true
                end
                local cid = (state.status and state.status.active_comp_id) or (state.nle and state.nle.active_comp_id)
                if cid then ImageWS.closed_comp_ids[cid] = nil end
                local fname = path:match("([^/\\]+)$") or path
                record_cross_tab_asset(fname, path, "image", (state.status and state.status.title) or fname, cid or "")
                switch_workspace("image", true)
                notify("Opened " .. fname)
            else
                refresh_state(true)
                UI.show_error_dialog("Import Failed", tostring((state.status and state.status.last_error) or ("Failed to open image: " .. tostring(path))), { retry_action = "media.open_image" })
            end
        end
    elseif action == "media.import_video" then
        local path, err = Dialogs.open_file("Import Video / Image to Timeline", "Media", "*.mp4 *.mkv *.mov *.webm *.avi *.gif *.png *.jpg *.jpeg *.webp")
        if err then UI.show_error_dialog("Import Failed", err, { retry_action = "media.import_video" })
        elseif path then
            local active_pc = nil
            if state.workspace_tab == "video" and KTimeline.get_active_precomp and state.nle then
                local _, pc = KTimeline.get_active_precomp(state.nle)
                active_pc = pc
            end
            if active_pc then
                dispatch("nle.append_clip_path", path)
                local fname = path:match("([^/\\]+)$") or path
                record_cross_tab_asset(fname, path, Dialogs.is_video_path(path) and "video" or "image", (state.status and state.status.title) or "Pre-Comp", (state.status and state.status.active_comp_id) or "")
                notify("Imported " .. fname .. " into " .. tostring(active_pc.name or "Pre-Comp"))
                return { ok = true }
            end
            local has_clips = false
            for _, tr in ipairs((state.nle and state.nle.tracks) or {}) do
                if tr.clips and #tr.clips > 0 then has_clips = true; break end
            end
            local ok_add
            local added_clip_id = nil
            local target_ti = math.max(1, math.min(#((state.nle and state.nle.tracks) or {}), KTimeline.selected_track_idx or 1))
            local target_tr = state.nle and state.nle.tracks and state.nle.tracks[target_ti]
            if target_tr and target_tr.locked then target_ti = 1; target_tr = state.nle.tracks[1] end
            if not has_clips and Dialogs.is_video_path(path) then
                ok_add = state.bridge:load_video(path, state.preview_max_width)
            else
                local end_f = 0
                if target_tr and target_tr.clips then
                    for _, cl in ipairs(target_tr.clips) do
                        local e = (cl.timeline_start or 0) + math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
                        if e > end_f then end_f = e end
                    end
                else
                    end_f = (state.status and has_clips and state.status.nle_total_frames) or 0
                end
                added_clip_id = state.bridge:nle_add_clip(math.max(0, target_ti - 1), path, end_f)
                ok_add = added_clip_id > 0
            end
            if ok_add then
                refresh_state(false)
                local dst_tr = state.nle and state.nle.tracks and (state.nle.tracks[target_ti] or state.nle.tracks[1])
                local new_cid = added_clip_id or (dst_tr and dst_tr.clips and #dst_tr.clips > 0 and dst_tr.clips[#dst_tr.clips].id) or nil
                if new_cid then
                    KTimeline.selected_clip_id = new_cid
                    KTimeline.selected_track_idx = target_ti
                    KTimeline.selected_scope = "clip"
                end
                local fname = path:match("([^/\\]+)$") or path
                record_cross_tab_asset(fname, path, Dialogs.is_video_path(path) and "video" or "image", (state.status and state.status.title) or "Video Tab", (state.status and state.status.active_comp_id) or "")
                -- Honor `editor.link_audio_on_import == false` preference cleanly
                if state.prefs and state.prefs.editor and state.prefs.editor.link_audio_on_import == false then
                    if dst_tr and new_cid then
                        state.bridge:nle_command({ op = "unlink", track_id = dst_tr.id, clip_id = new_cid })
                        refresh_state(false)
                    end
                end
                switch_workspace("video")
                notify("Imported " .. fname)
            else
                refresh_state(true)
                UI.show_error_dialog("Import Failed", tostring((state.status and state.status.last_error) or ("Failed to import media: " .. tostring(path))), { retry_action = "media.import_video" })
            end
        end
    elseif action == "media.import_bin" then
        local path, err = Dialogs.open_file("Import Asset to Project Bin", "Media", "*.png *.jpg *.jpeg *.gif *.webp *.mp4 *.mkv *.mov *.webm *.avi *.m4v *.flv *.wav *.mp3 *.flac")
        if err then UI.show_error_dialog("Import Failed", err, { retry_action = "media.import_bin" })
        elseif path then
            local res = state.bridge:composition_command({ op = "import_bin_asset", path = path })
            if res and res.ok then
                refresh_state(false)
                local fname = path:match("([^/\\]+)$") or path
                record_cross_tab_asset(fname, path, Dialogs.is_video_path(path) and "video" or "media", (state.status and state.status.title) or "Project Bin", (state.status and state.status.active_comp_id) or "")
                notify("Added to Project Bin: " .. fname)
            else
                UI.show_error_dialog("Import Failed", tostring(res and res.error or ("Failed to import asset into Project Bin: " .. tostring(path))), { retry_action = "media.import_bin" })
            end
        end
    elseif action == "media.cross_import" and type(payload) == "table" and payload.path then
        local path = payload.path
        local fname = path:match("([^/\\]+)$") or path
        if payload.target == "video" then
            state.bridge:composition_command({ op = "import_bin_asset", path = path })
            local active_pc = nil
            if KTimeline.get_active_precomp and state.nle then
                local _, pc = KTimeline.get_active_precomp(state.nle)
                active_pc = pc
            end
            if active_pc then
                dispatch("nle.append_clip_path", path)
                notify("Cross-imported '" .. fname .. "' into " .. tostring(active_pc.name or "Pre-Comp"))
            else
                local tracks = (state.nle and state.nle.tracks) or {}
                local target_ti = math.max(1, math.min(#tracks, KTimeline.selected_track_idx or 1))
                local target_tr = tracks[target_ti]
                if target_tr and target_tr.locked then target_ti = 1; target_tr = tracks[1] end
                local end_f = 0
                for _, cl in ipairs((target_tr and target_tr.clips) or {}) do
                    local e = (cl.timeline_start or 0) + math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
                    if e > end_f then end_f = e end
                end
                local cid_new = state.bridge:nle_add_clip(math.max(0, target_ti - 1), path, end_f)
                refresh_state(false)
                if cid_new and cid_new > 0 then
                    KTimeline.set_single_selection(cid_new, target_ti)
                    KTimeline.selected_scope = "clip"
                end
                notify((cid_new and cid_new > 0) and ("Cross-imported '" .. fname .. "' to V" .. tostring(target_ti)) or ("Added '" .. fname .. "' to Project Bin"))
            end
        else
            local res = state.bridge:composition_command({ op = "add_image_layer", layer_kind = "media", path = path })
            if res and res.ok then
                ImageWS.selected_layer_id = res.layer_id
                refresh_state(false)
                notify("Cross-imported '" .. fname .. "' as layer")
            else
                state.bridge:composition_command({ op = "import_bin_asset", path = path })
                refresh_state(false)
                notify("Imported '" .. fname .. "' into Project Bin")
            end
        end
    elseif action == "stage.open_dialog" then
        local nle = state.nle
        local st = state.status or {}
        local doc = nle and nle.image_doc
        local cur_w, cur_h
        if state.workspace_tab == "image" and doc and doc.canvas_width and doc.canvas_width > 0 then
            cur_w, cur_h = doc.canvas_width, doc.canvas_height
        else
            cur_w = (nle and nle.width and nle.width > 0 and nle.width) or st.out_w or 1920
            cur_h = (nle and nle.height and nle.height > 0 and nle.height) or st.out_h or 1080
        end
        -- Resolve native media dimensions (from selected/first clip or primary asset) for Match Media preset
        local med_w, med_h = nil, nil
        if nle then
            for _, tr in ipairs(nle.tracks or {}) do
                for _, cl in ipairs(tr.clips or {}) do
                    if cl.id == KTimeline.selected_clip_id and cl.source_width and cl.source_width > 0 then
                        med_w, med_h = cl.source_width, cl.source_height
                        break
                    end
                    if not med_w and cl.source_width and cl.source_width > 0 and cl.clip_kind ~= "text" then
                        med_w, med_h = cl.source_width, cl.source_height
                    end
                end
            end
            if not med_w and nle.assets and nle.assets[1] and nle.assets[1].width and nle.assets[1].width > 0 then
                med_w, med_h = nle.assets[1].width, nle.assets[1].height
            end
        end
        Modals.open_stage_size(cur_w, cur_h, med_w, med_h)
    elseif action == "stage.resize" and type(payload) == "table" then
        local req_w = math.floor(tonumber(payload.width) or 0)
        local req_h = math.floor(tonumber(payload.height) or 0)
        local keep = (payload.keep_media_size ~= false)
        local cid = (state.nle and state.nle.image_doc and state.nle.image_doc.comp_id) or (state.nle and state.nle.active_comp_id) or ""
        local res = state.bridge:composition_command({
            op = "resize_stage",
            width = req_w,
            height = req_h,
            keep_media_size = keep,
            comp_id = cid,
        })
        if res and res.ok then
            -- Refresh Video viewport preview cap to match the new stage width cleanly
            local div = math.max(1, math.min(4, math.floor(tonumber(VideoWS.res_div) or 2)))
            local cap_w = math.max(240, math.min(4096, math.floor((res.width or req_w) / div + 0.5)))
            state.preview_max_width = state.bridge:set_preview_cap(cap_w)
            ImageWS.fit_mode = true
            VideoWS.fit_mode = true
            refresh_state(false)
            notify(string.format("Stage resized to %dx%d (%s)", res.width or req_w, res.height or req_h, keep and "media kept 1:1" or "media fit to stage"))
        else
            notify(tostring(res and res.error or "Failed to resize stage"), true)
        end
    elseif action == "video.set_viewport_res" and payload then
        local div = math.max(1, math.min(4, math.floor(tonumber(payload) or 2)))
        local native_w = (state.nle and state.nle.width and state.nle.width > 0 and state.nle.width) or 1920
        local cap_w = math.max(240, math.min(4096, math.floor(native_w / div + 0.5)))
        state.preview_max_width = state.bridge:set_preview_cap(cap_w)
        local cur_f = (state.status and state.status.current_frame) or 0
        state.bridge:seek_video_frame(cur_f)
        state.status = state.bridge:get_status() or state.status
        local labels = { "Full (1/1)", "Half (1/2)", "Third (1/3)", "Quarter (1/4)" }
        notify(string.format("Video viewport: %s (%dpx max width)", labels[div] or "Half", cap_w))
    elseif action == "media.relink" then
        Modals.open_relink(state.missing_media)
    elseif action == "media.relink_one" then
        local picked, err = Dialogs.open_file("Locate Missing File", "All Media", "*")
        if err then UI.show_error_dialog("Relink Failed", err, { retry_action = "media.relink_one", retry_payload = payload })
        elseif picked and payload then
            local res = state.bridge:relink_media({ [payload] = picked })
            if res and res.ok then
                refresh_state(false)
                Modals.relink_items = state.missing_media
                notify("Relinked media (" .. tostring(res.updated or 0) .. " reference(s))")
            else
                UI.show_error_dialog("Relink Failed", tostring(res and res.error or "Failed to relink missing media."), { retry_action = "media.relink_one", retry_payload = payload })
            end
        end

    -- Image Layers & Shared Compositions (All 9 Layer Types: image, text, shape, solid, gradient, generator, adjustment, group, null)
    -- When in Video Editor mode (`state.workspace_tab == "video"`), route Layer menu & `+ Layer` picker to Video timeline clips!
    elseif action == "layer.add_kind" or action == "layer.add_image" or action == "layer.add_text"
        or action == "layer.add_shape" or action == "layer.add_solid" or action == "layer.add_gradient"
        or action == "layer.add_generator" or action == "layer.add_adjustment" or action == "layer.add_group"
        or action == "layer.add_null"
    then
        local kind = payload or action:gsub("^layer%.add_", "")
        if state.workspace_tab == "video" then
            if kind == "image" or kind == "media" then
                return dispatch("media.import_video")
            elseif kind == "group" then
                dispatch("nle.add_track")
                return { ok = true }
            else
                return dispatch("nle.add_layer_clip", kind)
            end
        end
        if kind == "image" or kind == "media" then
            local path, err = Dialogs.open_file("Add Image Layer", "Images", "*.png *.jpg *.jpeg *.webp *.bmp *.hdr *.exr")
            if err then
                UI.show_error_dialog("Import Failed", err, { retry_action = "layer.add_kind", retry_payload = "image" })
                return { ok = false, error = err }
            elseif path then
                local prev_sel_id = ImageWS.selected_layer_id
                local res = state.bridge:composition_command({ op = "add_image_layer", layer_kind = "media", path = path })
                if res and res.ok then
                    refresh_state(false)
                    -- If a Group layer was selected, place the new non-FX layer inside that Group!
                    local doc = state.nle and state.nle.image_doc
                    if doc and doc.layers and prev_sel_id then
                        local grp, new_idx
                        for i, l in ipairs(doc.layers) do
                            if l.id == prev_sel_id and l.content and l.content.type == "group" then grp = l end
                            if l.id == res.layer_id then new_idx = i end
                        end
                        if grp and new_idx then
                            local moved = table.remove(doc.layers, new_idx)
                            grp.content.children = grp.content.children or {}
                            grp.content.children[#grp.content.children + 1] = moved
                            ImageWS._collapsed_groups = ImageWS._collapsed_groups or {}
                            ImageWS._collapsed_groups[grp.id] = false
                            commit_nle_live("Add Image to Group")
                        end
                    end
                    ImageWS.selected_layer_id = res.layer_id
                    notify("Added image layer: " .. (path:match("([^/]+)$") or path))
                else
                    UI.show_error_dialog("Import Failed", tostring(res and res.error or "Failed to add image layer."), { retry_action = "layer.add_kind", retry_payload = "image" })
                end
                return res
            end
            return { ok = false, cancelled = true }
        else
            local prev_sel_id = ImageWS.selected_layer_id
            local res = state.bridge:composition_command({ op = "add_image_layer", layer_kind = kind })
            if res and res.ok then
                refresh_state(false)
                -- If a Group layer was selected, nest the new layer inside that Group!
                local doc = state.nle and state.nle.image_doc
                if doc and doc.layers and prev_sel_id then
                    local grp, new_idx
                    for i, l in ipairs(doc.layers) do
                        if l.id == prev_sel_id and l.content and l.content.type == "group" then grp = l end
                        if l.id == res.layer_id then new_idx = i end
                    end
                    if grp and new_idx then
                        local moved = table.remove(doc.layers, new_idx)
                        grp.content.children = grp.content.children or {}
                        grp.content.children[#grp.content.children + 1] = moved
                        ImageWS._collapsed_groups = ImageWS._collapsed_groups or {}
                        ImageWS._collapsed_groups[grp.id] = false
                        commit_nle_live("Add " .. tostring(kind) .. " to Group")
                    end
                end
                ImageWS.selected_layer_id = res.layer_id
                if kind == "text" or kind == "shape" then
                    Inspector.tab = "props"
                    if kind == "text" then
                        UI.focused_input_id = "layer_text_edit"
                    end
                end
                notify("Added " .. tostring(kind) .. " layer")
            else
                notify(tostring(res and res.error or ("Failed to add " .. tostring(kind) .. " layer")), true)
            end
            return res
        end
    elseif action == "layer.add_media_path" and payload then
        local res = state.bridge:composition_command({ op = "add_image_layer", layer_kind = "media", path = payload })
        if res and res.ok then ImageWS.selected_layer_id = res.layer_id; refresh_state(false) end
    elseif action == "layer.delete" and payload then
        local res = state.bridge:composition_command({ op = "delete_image_layer", layer_id = payload })
        if res and res.ok then
            if ImageWS.selected_layer_id == payload then ImageWS.selected_layer_id = nil end
            refresh_state(false)
        end
    elseif action == "layer.precompose" then
        if state.workspace_tab == "video" then
            return dispatch("nle.precompose_selected")
        end
        local lid = ImageWS.selected_layer_id
        if type(lid) == "number" then
            local res = state.bridge:composition_command({ op = "precompose", layer_ids = { lid }, name = "Pre-Comp" })
            if res and res.ok then
                refresh_state(false)
                notify("Created nested composition: " .. tostring(res.comp_id))
            else
                notify(tostring(res and res.error or "Precompose failed"), true)
            end
        else
            notify("Select an image layer to precompose", true)
        end
    elseif action == "comp.select" or action == "comp.edit_source" then
        local cid = (type(payload) == "table") and payload.comp_id or payload
        local clip_id = (type(payload) == "table") and payload.clip_id or nil
        local cur_f = (state.status and state.status.current_frame) or 0
        local res = state.bridge:composition_command({ op = "select_comp", comp_id = cid, clip_id = clip_id, frame = cur_f })
        if res and res.ok then
            if cid then ImageWS.closed_comp_ids[cid] = nil end
            local ref = state.selected_fx_ref
            if action == "comp.edit_source" and ref and ref.comp_id == cid then
                if ref.scope == "comp_master" or ref.scope == "image_master" then
                    ImageWS.selected_layer_id = "master"
                elseif (ref.scope == "comp_layer" or ref.scope == "image_layer") and ref.owner_id and ref.owner_id > 0 then
                    ImageWS.selected_layer_id = ref.owner_id
                else
                    ImageWS.selected_layer_id = nil
                end
            else
                ImageWS.selected_layer_id = nil
            end
            refresh_state(false)
            switch_workspace("image", true)
        end
    elseif action == "comp.link_clip" and payload then
        local clip_id = (type(payload) == "table") and payload.clip_id or payload
        local cur_f = (state.status and state.status.current_frame) or 0
        local res = state.bridge:composition_command({ op = "link_clip_to_comp", clip_id = clip_id, frame = cur_f })
        if res and res.ok then
            if res.comp_id then ImageWS.closed_comp_ids[res.comp_id] = nil end
            Inspector.source_expanded = true
            refresh_state(false)
            notify("Linked clip two-way with Image Editor")
        else
            notify(tostring(res and res.error or "Could not link clip"), true)
        end
    elseif action == "comp.handoff_execute" or action == "comp.add_editable" or action == "comp.add_original"
        or action == "comp.add_snapshot" or action == "comp.add_mode" or action == "comp.animate_artwork"
    then
        local opts = (type(payload) == "table") and payload or {}
        local is_animate = (action == "comp.animate_artwork") or (opts.intent == "animate") or (opts.open_animation_dock == true)
        local mode = opts.source_mode or opts.mode
            or (action == "comp.add_original" and "original")
            or (action == "comp.add_snapshot" and "snapshot")
            or "editable"
        local cid = (opts.comp_id and opts.comp_id ~= "") and opts.comp_id
            or (state.nle and state.nle.image_doc and state.nle.image_doc.comp_id)
            or (state.nle and state.nle.active_comp_id)
            or ""
        local fps_num, fps_den, fps_f = resolve_sequence_fps_parts()
        if opts.fps and tonumber(opts.fps) and tonumber(opts.fps) > 0 then
            fps_num, fps_den, fps_f = parse_fps_rational(tostring(opts.fps))
        end
        local default_secs = is_animate
            and ((state.prefs and state.prefs.animation and state.prefs.animation.default_loop_seconds) or state.default_loop_seconds or 5.0)
            or ((state.prefs and state.prefs.editor and state.prefs.editor.default_still_seconds) or 5.0)
        local dur_frames = math.max(2, math.floor(tonumber(opts.duration_frames) or ((tonumber(opts.duration_seconds) or default_secs) * fps_f + 0.5)))
        local default_ti = math.max(0, (KTimeline.selected_track_idx or 1) - 1)
        local track_idx = math.max(0, math.floor(tonumber(opts.track_idx) or default_ti))
        local destination = opts.destination or (is_animate and "playhead" or "append")

        -- Preserve user's currently selected source FX reference BEFORE switching workspaces (FU-01, FU-07)
        local preserved_ref = nil
        if state.selected_fx_ref and state.selected_fx_ref.effect_id then
            preserved_ref = {
                comp_id = state.selected_fx_ref.comp_id or (cid ~= "" and cid or nil),
                scope = state.selected_fx_ref.scope,
                owner_id = state.selected_fx_ref.owner_id or 0,
                effect_id = state.selected_fx_ref.effect_id,
            }
        elseif state.selected_fx_id then
            local cur_tgt = ImageWS.resolve_target(state)
            if cur_tgt and cur_tgt.valid then
                preserved_ref = {
                    comp_id = (cid ~= "" and cid) or (state.nle and state.nle.image_doc and state.nle.image_doc.comp_id) or nil,
                    scope = cur_tgt.scope,
                    owner_id = cur_tgt.owner_id or 0,
                    effect_id = state.selected_fx_id,
                }
            end
        end

        -- Check for an existing linked clip when revealing or animating
        local existing_clip_id = opts.existing_clip_id
        local existing_track_idx = nil
        if (not existing_clip_id) and cid ~= "" then
            for ti, tr in ipairs((state.nle and state.nle.tracks) or {}) do
                for _, cl in ipairs(tr.clips or {}) do
                    if cl.source_comp_id == cid then
                        existing_clip_id = cl.id
                        existing_track_idx = ti - 1
                        break
                    end
                end
                if existing_clip_id then break end
            end
        end

        local selected_clip_id = nil
        local resolved_comp_id = cid
        local ok_handoff = false
        local err_handoff = nil

        if destination == "reveal" and existing_clip_id then
            selected_clip_id = existing_clip_id
            track_idx = existing_track_idx or track_idx
            ok_handoff = true
            if is_animate then
                local ares = state.bridge:composition_command({
                    op = "animate_artwork",
                    comp_id = cid,
                    fps_num = fps_num,
                    fps_den = fps_den,
                    duration_frames = dur_frames,
                    add_to_sequence = false,
                })
                if ares and ares.ok and ares.comp_id then resolved_comp_id = ares.comp_id end
            end
        elseif action == "comp.animate_artwork" and existing_clip_id and not opts.destination then
            local ares = state.bridge:composition_command({
                op = "animate_artwork",
                comp_id = cid,
                fps_num = fps_num,
                fps_den = fps_den,
                duration_frames = dur_frames,
                add_to_sequence = false,
            })
            if ares and ares.ok then
                ok_handoff = true
                selected_clip_id = existing_clip_id
                track_idx = existing_track_idx or track_idx
                resolved_comp_id = ares.comp_id or cid
            else
                err_handoff = tostring(ares and ares.error or "Failed to animate artwork")
            end
        else
            local active_tracks, active_pc, pc_off = (state.nle and state.nle.tracks) or {}, nil, 0
            if KTimeline.get_active_precomp and state.nle then
                active_tracks, active_pc, pc_off = KTimeline.get_active_precomp(state.nle)
            end
            local start_f = 0
            if destination == "playhead" then
                start_f = math.max(0, math.floor(((state.status and state.status.current_frame) or 0) - (pc_off or 0)))
            else
                -- Append to end of target track (or sequence/precomp end if empty)
                local target_tr = active_tracks[track_idx + 1]
                local scan_tracks = target_tr and { target_tr } or active_tracks
                for _, tr in ipairs(scan_tracks) do
                    for _, cl in ipairs(tr.clips or {}) do
                        local e = (cl.timeline_start or 0) + math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
                        if e > start_f then start_f = e end
                    end
                end
            end

            if active_pc then
                while #active_tracks <= track_idx do
                    dispatch("nle.command", { op = "add_track", precomp_clip_id = active_pc.id })
                    active_tracks, active_pc, pc_off = KTimeline.get_active_precomp(state.nle)
                end
                local dst_tr = active_tracks[track_idx + 1] or active_tracks[1]
                local comp_rec = find_comp_in_nle(state.nle, cid) or (state.nle and state.nle.image_doc)
                local cw_c = (comp_rec and comp_rec.canvas_width and comp_rec.canvas_width > 0) and comp_rec.canvas_width or (state.nle and state.nle.width or 1920)
                local ch_c = (comp_rec and comp_rec.canvas_height and comp_rec.canvas_height > 0) and comp_rec.canvas_height or (state.nle and state.nle.height or 1080)
                local comp_clip = {
                    id = 0,
                    name = (comp_rec and comp_rec.name) or "Composition",
                    path = "",
                    is_image = false,
                    clip_kind = "composition",
                    source_comp_id = (comp_rec and comp_rec.comp_id) or cid,
                    source_width = cw_c,
                    source_height = ch_c,
                    source_fps = (fps_num and fps_den and fps_den > 0) and (fps_num / fps_den) or 30.0,
                    source_frames = math.max(1, dur_frames),
                    timeline_start = start_f,
                    in_frame = 0,
                    out_frame = math.max(1, dur_frames),
                    speed = 1.0,
                    opacity = 1.0,
                    blend_mode = "Normal",
                    effects = {},
                }
                local res = dispatch("nle.command", {
                    op = "overwrite",
                    precomp_clip_id = active_pc.id,
                    track_id = dst_tr.id,
                    frame = start_f,
                    clip = comp_clip,
                })
                if res and res.ok then
                    ok_handoff = true
                    local aff = res.affected_clip_ids or res.affected_ids
                    selected_clip_id = aff and aff[1] or nil
                    resolved_comp_id = comp_clip.source_comp_id
                else
                    err_handoff = tostring(res and (res.message or res.error) or "Failed to send artwork to Pre-Comp")
                end
            else
                -- Ensure destination track exists
                local cur_tracks = (state.nle and state.nle.tracks and #state.nle.tracks) or 1
                while cur_tracks <= track_idx do
                    state.bridge:nle_add_track()
                    cur_tracks = cur_tracks + 1
                end

                local res = state.bridge:composition_command({
                    op = "add_to_sequence",
                    comp_id = cid,
                    source_mode = mode,
                    track_idx = track_idx,
                    timeline_start = start_f,
                    duration_frames = dur_frames,
                })
                if res and res.ok then
                    ok_handoff = true
                    selected_clip_id = res.clip_id
                    resolved_comp_id = res.comp_id or cid
                    if is_animate then
                        state.bridge:composition_command({
                            op = "animate_artwork",
                            comp_id = resolved_comp_id,
                            fps_num = fps_num,
                            fps_den = fps_den,
                            duration_frames = dur_frames,
                            add_to_sequence = false,
                        })
                    end
                    -- Honor exact requested duration_frames even if shorter than 5*fps default
                    refresh_state(false)
                    if state.nle and selected_clip_id then
                        local adjusted = false
                        for _, tr in ipairs(state.nle.tracks or {}) do
                            for _, cl in ipairs(tr.clips or {}) do
                                if cl.id == selected_clip_id then
                                    local cur_dur = (cl.out_frame or 0) - (cl.in_frame or 0)
                                    if cur_dur ~= dur_frames then
                                        cl.out_frame = (cl.in_frame or 0) + dur_frames
                                        adjusted = true
                                    end
                                    break
                                end
                            end
                        end
                        if is_animate then
                            state.nle.work_in = start_f
                            state.nle.work_out = start_f + dur_frames
                            if state.prefs and state.prefs.animation and state.prefs.animation.loop_preview_default ~= nil then
                                state.nle.loop_work_area = (state.prefs.animation.loop_preview_default ~= false)
                            else
                                state.nle.loop_work_area = true
                            end
                            adjusted = true
                        end
                        if adjusted then
                            state.bridge:set_nle(state.nle)
                            state.bridge:render()
                        end
                    end
                else
                    err_handoff = tostring(res and res.error or "Failed to send artwork to video timeline")
                end
            end
        end

        if ok_handoff then
            KTimeline.selected_clip_id = selected_clip_id
            KTimeline.selected_scope = "clip"
            KTimeline.selected_track_idx = track_idx + 1
            Inspector.tab = "fx"
            Inspector.source_expanded = true
            if is_animate then
                VideoWS.bottom_tab = "drivers"
            end
            refresh_state(false)
            switch_workspace("video", true)
            if preserved_ref and mode == "editable" then
                preserved_ref.comp_id = preserved_ref.comp_id or (resolved_comp_id ~= "" and resolved_comp_id or nil)
                preserved_ref.clip_id = selected_clip_id
                state.selected_fx_ref = preserved_ref
                state.selected_fx_id = preserved_ref.effect_id
            end
            notify(string.format("%s in Video (V%d · %df @ %.2ffps)", is_animate and "Animation ready" or ("Added " .. mode .. " artwork"), track_idx + 1, dur_frames, fps_f))
            return { ok = true, clip_id = selected_clip_id, comp_id = resolved_comp_id }
        else
            notify(err_handoff or "Handoff failed", true)
            return { ok = false, error = err_handoff or "Handoff failed" }
        end
    elseif action == "comp.make_unique" and payload then
        local res = state.bridge:composition_command({ op = "make_unique", track_idx = payload.track_idx or 0, clip_id = payload.clip_id })
        if res and res.ok then
            refresh_state(false)
            notify("Forked independent composition: " .. tostring(res.comp_id))
        else
            notify(tostring(res and res.error or "Make unique failed"), true)
        end
    elseif action == "workspace.video_anim" then
        VideoWS.bottom_tab = "drivers"
        switch_workspace("video")

    -- Canonical Effect Add & In-Place Dither Algorithm Switch (FU-01..05, UX-01..06)
    elseif action == "fx.add_canonical" and type(payload) == "table" then
        if payload.target and payload.target.scope == "preset_draft" then
            if PresetLab.add_draft_stage then
                local ok_d, err_d = PresetLab.add_draft_stage(payload.kind or "Dither", payload.algo_id, payload.label)
                if ok_d == false then
                    notify(err_d or "Could not add draft stage", true)
                    return { ok = false, error = err_d or "Could not add draft stage" }
                end
                return { ok = true }
            end
            return { ok = false, error = "Preset Lab draft editor inactive" }
        end
        local resolved, err_msg = resolve_canonical_target(state.nle, payload.target)
        if not resolved then
            notify(err_msg or "Invalid FX target", true)
            return { ok = false, error = err_msg or "Invalid FX target" }
        end
        local kind = payload.kind or (payload.algo_id and "Dither") or "Bloom"
        local fx = make_default_effect(kind, payload.algo_id)
        if payload.label and payload.label ~= "" and kind ~= "Dither" then
            fx.name = payload.label
        elseif payload.label and payload.label ~= "" and kind == "Dither" and payload.algo_id then
            fx.name = (payload.algo_id == "SpectralPhosphor") and "Spectral Phosphor" or ("Dither · " .. tostring(payload.label))
        end
        resolved.primary_effects[#resolved.primary_effects + 1] = fx
        if resolved.mirror_effects then
            resolved.mirror_effects[#resolved.mirror_effects + 1] = json.deep_copy(fx)
        end
        state.selected_fx_id = fx.id
        state.selected_fx_ref = {
            comp_id = resolved.comp_id,
            clip_id = resolved.clip_id,
            scope = resolved.scope,
            owner_id = resolved.owner_id or 0,
            effect_id = fx.id,
        }
        Inspector.tab = "fx"
        Inspector.scroll = 0
        -- NEVER mutate ImageWS.left_tab or VideoWS.left_tab!
        commit_nle_live("Add " .. (fx.name or fx.kind))
        notify("Added " .. (fx.name or fx.kind) .. " to " .. (resolved.breadcrumb or "target"))
        return { ok = true, effect_id = fx.id }
    elseif action == "fx.change_algo" and type(payload) == "table" then
        local t = payload.target or state.selected_fx_ref or {}
        local algo = payload.algorithm or payload.algo_id
        if t.scope == "preset_draft" then
            if PresetLab.change_draft_stage_algo then
                local ok_d, err_d = PresetLab.change_draft_stage_algo(t.owner_id, algo)
                if ok_d == false then
                    notify(err_d or "Could not switch draft algorithm", true)
                    return { ok = false, error = err_d }
                end
                return { ok = true, algorithm = algo }
            end
            return { ok = false, error = "Preset Lab draft editor inactive" }
        end
        local res = state.bridge:change_dither_algorithm({
            comp_id = t.comp_id,
            clip_id = t.clip_id,
            scope = t.scope,
            owner_id = t.owner_id or 0,
            effect_id = t.effect_id or state.selected_fx_id,
            algorithm = algo,
        })
        if res and res.ok then
            refresh_state(false)
            if t.effect_id then
                state.selected_fx_id = t.effect_id
                state.selected_fx_ref = {
                    comp_id = t.comp_id,
                    clip_id = t.clip_id,
                    scope = t.scope,
                    owner_id = t.owner_id or 0,
                    effect_id = t.effect_id,
                }
            end
            if res.orphaned_channels and #res.orphaned_channels > 0 then
                local paths = {}
                for _, oc in ipairs(res.orphaned_channels) do
                    paths[#paths + 1] = tostring(oc.path or "?")
                end
                notify("Switched to " .. tostring(res.algorithm or algo) .. " (warning: " .. #paths .. " orphaned channel(s): " .. table.concat(paths, ", ") .. ")", true)
            else
                notify("Switched algorithm -> " .. tostring(res.algorithm or algo))
            end
        else
            notify(tostring(res and res.error or "Failed to switch dither algorithm"), true)
        end
        return res

    -- Legacy/Menu Effect Add Wrappers (routed cleanly through explicit target validation!)
    elseif action == "fx.add_kind" or action == "fx.add_dither" or action == "fx.add_spectral"
        or action == "fx.add_modulation_studio"
        or action == "fx.add_advanced_glitch"
        or action == "fx.add_rutt_etra" or action == "fx.add_crt" or action == "fx.add_vhs_overlay"
        or action == "fx.add_screen_shake" or action == "fx.add_bloom" or action == "fx.add_grain"
        or action == "fx.add_grade" or action == "fx.add_dither_algo"
    then
        local tgt = active_fx_target()
        if not tgt or not tgt.valid or not tgt.effects then
            local msg = (tgt and tgt.warning) or "Select a valid layer, clip, or Master FX scope first"
            notify(msg, true)
            return { ok = false, error = msg }
        end
        local kind, algo_id = "Bloom", nil
        if action == "fx.add_dither_algo" then kind, algo_id = "Dither", payload
        elseif action == "fx.add_spectral" then kind, algo_id = "Dither", "SpectralPhosphor"
        elseif action == "fx.add_dither" then kind, algo_id = "Dither", "Bayer4"
        elseif action == "fx.add_modulation_studio" then kind = "ModulationStudio"
        elseif action == "fx.add_advanced_glitch" then kind = "AdvancedGlitch"
        elseif action == "fx.add_rutt_etra" then kind = "RuttEtra"
        elseif action == "fx.add_crt" then kind = "CrtScanlines"
        elseif action == "fx.add_vhs_overlay" then kind = "VhsOverlay"
        elseif action == "fx.add_screen_shake" then kind = "ScreenShake"
        elseif action == "fx.add_bloom" then kind = "Bloom"
        elseif action == "fx.add_grain" then kind = "FilmGrain"
        elseif action == "fx.add_grade" then kind = "ColorGrade"
        else kind = payload or "Bloom" end
        return dispatch("fx.add_canonical", {
            target = {
                comp_id = tgt.comp_id or ((tgt.scope == "image_layer" or tgt.scope == "image_master") and state.nle and state.nle.image_doc and state.nle.image_doc.comp_id) or nil,
                clip_id = tgt.clip_id,
                scope = tgt.scope,
                owner_id = tgt.owner_id or 0,
                breadcrumb = tgt.breadcrumb,
            },
            kind = kind,
            algo_id = algo_id,
        })
    elseif action == "fx.upgrade_glitch_slice" and type(payload) == "table" then
        local res = state.bridge:glitch_command({
            op = "upgrade_glitch_slice",
            comp_id = payload.comp_id,
            clip_id = payload.clip_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
        })
        if res and res.ok then
            refresh_state(false)
            if res.effect_id or payload.effect_id then
                state.selected_fx_id = res.effect_id or payload.effect_id
            end
            notify(tostring(res.message or "Upgraded Glitch Slice -> Advanced Glitch"))
        else
            notify(tostring(res and (res.error or res.message) or "Failed to upgrade Glitch Slice"), true)
        end
        return res
    elseif action == "glitch.apply_preset" and type(payload) == "table" then
        local res = state.bridge:glitch_command({
            op = "apply_preset",
            comp_id = payload.comp_id,
            clip_id = payload.clip_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            preset_id = payload.preset_id,
            continuous = (payload.keep_timing ~= true),
        })
        if res and res.ok then
            refresh_state(false)
            notify("Applied glitch preset: " .. tostring(payload.preset_name or res.preset_name or payload.preset_id or ""))
        else
            notify(tostring(res and (res.error or res.message) or "Failed to apply glitch preset"), true)
        end
        return res
    elseif action == "glitch.bake_events" and type(payload) == "table" then
        local res = state.bridge:glitch_command({
            op = "bake_events",
            comp_id = payload.comp_id,
            clip_id = payload.clip_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            track_id = payload.track_id,
            path = payload.path,
            bake_to_keys = payload.bake_to_keys,
            start_frame = payload.start_frame,
            end_frame = payload.end_frame,
        })
        if res and res.ok then
            refresh_state(false)
            local cnt = res.event_count or res.baked_count
            notify("Baked procedural glitch events -> Authored" .. (cnt and (" (" .. tostring(cnt) .. ")") or ""))
        else
            notify(tostring(res and (res.error or res.message) or "Failed to bake glitch events"), true)
        end
        return res
    elseif action == "glitch.command" and type(payload) == "table" then
        local res = state.bridge:glitch_command(payload)
        if res and res.ok then
            if payload.op ~= "catalog" and payload.op ~= "validate" then
                refresh_state(false)
            end
            if res.message and res.message ~= "" then
                notify(tostring(res.message))
            elseif payload.op == "codec_experiment" and res.output_path then
                notify("Codec Lab finished: " .. tostring(res.output_path))
            end
        elseif res and (res.error or res.message) then
            notify(tostring(res.error or res.message), true)
        end
        return res
    elseif action == "em.create_composition" and type(payload) == "table" then
        local open_vid = payload.open_in_video ~= false
        local res = state.bridge:em_command({
            op = "create_composition",
            preset_id = payload.preset_id or "electronic_material.spectral_orb.v1",
            open_in_video = open_vid,
            add_to_video = payload.add_to_video ~= false,
        })
        if res and res.ok then
            state.playing = false
            local init_f = tonumber(res.initial_preview_frame) or 165
            state.current_frame = init_f
            state.has_user_media = true
            switch_workspace(open_vid and "video" or "image", true)
            if res.layer_id then ImageWS.selected_layer_id = res.layer_id end
            if res.clip_id then KTimeline.selected_clip_id = res.clip_id end
            if res.effect_id then
                Inspector.selected_fx_id = res.effect_id
                if Inspector.expanded then Inspector.expanded[res.effect_id] = true end
            end
            state.bridge:seek_video_frame(init_f)
            refresh_state(true)
            notify("Created " .. tostring(res.display_name or res.preset_id) .. " (" .. tostring(res.duration_frames or 576) .. "f, paused @" .. tostring(init_f) .. "f)")
        else
            notify(tostring(res and (res.error or res.message) or "Failed to create Electronic Material composition"), true)
        end
        return res
    elseif action == "em.apply_preset" and type(payload) == "table" then
        local res = state.bridge:em_command({
            op = "apply_preset",
            comp_id = payload.comp_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            preset_id = payload.preset_id,
        })
        if res and res.ok then
            refresh_state(false)
            notify("Applied Electronic Material preset: " .. tostring(payload.preset_id or ""))
        else
            notify(tostring(res and (res.error or res.message) or "Failed to apply Electronic Material preset"), true)
        end
        return res
    elseif action == "em.make_variation" and type(payload) == "table" then
        local res = state.bridge:em_command({
            op = "make_variation",
            comp_id = payload.comp_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
        })
        if res and res.ok then
            refresh_state(false)
            notify("Electronic Material seed variation -> " .. tostring(res.seed or ""))
        else
            notify(tostring(res and (res.error or res.message) or "Failed to generate variation"), true)
        end
        return res
    elseif action == "em.freeze_frame" and type(payload) == "table" then
        local res = state.bridge:em_command({
            op = "freeze_frame",
            comp_id = payload.comp_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            frame = payload.frame,
        })
        if res and res.ok then
            refresh_state(false)
            local f = tonumber(res.freeze_frame) or -1
            notify(f >= 0 and ("Froze Electronic Material at frame " .. tostring(f)) or "Unfroze Electronic Material (live timeline)")
        else
            notify(tostring(res and (res.error or res.message) or "Failed to freeze frame"), true)
        end
        return res
    elseif action == "fx.reveal_in_inspector" and type(payload) == "table" then
        Inspector.tab = "fx"
        if payload.is_source or payload.scope == "comp_layer" or payload.scope == "comp_master" then
            Inspector.source_expanded = true
        end
        state.selected_fx_id = payload.effect_id
        state.selected_fx_ref = {
            comp_id = payload.comp_id,
            clip_id = payload.clip_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            owner_label = payload.owner_label,
            effect_name = payload.effect_name,
            is_source = payload.is_source,
        }
    elseif action == "fx.remove" and payload then
        local rm_scope = payload.scope
        if rm_scope == "comp_layer" or rm_scope == "comp_master" then
            local resolved = resolve_canonical_target(state.nle, payload)
            if resolved and resolved.primary_effects then
                local removed = false
                for i = #resolved.primary_effects, 1, -1 do
                    if resolved.primary_effects[i].id == payload.effect_id then
                        table.remove(resolved.primary_effects, i)
                        removed = true
                        break
                    end
                end
                if resolved.mirror_effects then
                    for i = #resolved.mirror_effects, 1, -1 do
                        if resolved.mirror_effects[i].id == payload.effect_id then
                            table.remove(resolved.mirror_effects, i)
                            break
                        end
                    end
                end
                if removed then
                    if state.selected_fx_id == payload.effect_id then
                        state.selected_fx_id = nil
                        state.selected_fx_ref = nil
                    end
                    commit_nle_live("Remove Effect")
                    notify("Removed source effect")
                    return { ok = true }
                end
            end
        end
        local res = state.bridge:composition_command({
            op = "remove_effect", scope = rm_scope, owner_id = payload.owner_id or 0, effect_id = payload.effect_id,
        })
        if res and res.ok then
            if state.selected_fx_id == payload.effect_id then
                state.selected_fx_id = nil
                state.selected_fx_ref = nil
            end
            refresh_state(false)
            notify("Removed effect")
        else
            notify(tostring(res and res.error or "Remove failed"), true)
        end
    elseif action == "preset.apply_v2" and payload then
        local pr = (type(payload) == "table" and payload.preset) or payload
        local mode = (type(payload) == "table" and payload.mode) or "append"
        local explicit_tgt = (type(payload) == "table" and payload.target) or active_fx_target()
        if not explicit_tgt or not explicit_tgt.valid then
            notify((explicit_tgt and explicit_tgt.warning) or "Select a valid FX target first", true)
            return { ok = false, error = "Invalid FX target" }
        end
        local resolved, err_msg = resolve_canonical_target(state.nle, {
            comp_id = explicit_tgt.comp_id or ((explicit_tgt.scope == "image_layer" or explicit_tgt.scope == "image_master") and state.nle and state.nle.image_doc and state.nle.image_doc.comp_id) or nil,
            clip_id = explicit_tgt.clip_id,
            scope = explicit_tgt.scope,
            owner_id = explicit_tgt.owner_id or 0,
            breadcrumb = explicit_tgt.breadcrumb,
        })
        if not resolved then
            notify(err_msg or "Select a valid FX target first", true)
            return { ok = false, error = err_msg }
        end
        local inst = state.bridge:instantiate_preset_v2(pr)
        if inst and inst.ok and inst.layers then
            if mode == "replace" then
                for i = #resolved.primary_effects, 1, -1 do resolved.primary_effects[i] = nil end
                if resolved.mirror_effects then
                    for i = #resolved.mirror_effects, 1, -1 do resolved.mirror_effects[i] = nil end
                end
            end
            local insert_idx = #resolved.primary_effects + 1
            if mode == "insert_after" and state.selected_fx_id then
                for i, ex in ipairs(resolved.primary_effects) do
                    if ex.id == state.selected_fx_id then
                        insert_idx = i + 1
                        break
                    end
                end
            end
            local focus_layer = nil
            for offset, l in ipairs(inst.layers) do
                local pos = (mode == "insert_after") and (insert_idx + offset - 1) or (#resolved.primary_effects + 1)
                table.insert(resolved.primary_effects, pos, l)
                if resolved.mirror_effects then
                    local mpos = math.min(pos, #resolved.mirror_effects + 1)
                    table.insert(resolved.mirror_effects, mpos, json.deep_copy(l))
                end
                if not focus_layer or (l.kind == "Dither" and focus_layer.kind ~= "Dither") then
                    focus_layer = l
                end
            end
            if focus_layer then
                Inspector.tab = "fx"
                state.selected_fx_id = focus_layer.id
                state.selected_fx_ref = {
                    comp_id = resolved.comp_id,
                    clip_id = resolved.clip_id,
                    scope = resolved.scope,
                    owner_id = resolved.owner_id or 0,
                    effect_id = focus_layer.id,
                    effect_name = focus_layer.name,
                }
            end
            local n_fx = #inst.layers
            local fx_word = (n_fx == 1) and "1 effect" or (tostring(n_fx) .. " effects")
            local verb = (mode == "replace" and "Replaced stack with ")
                or (mode == "insert_after" and "Inserted ")
                or "Appended "
            commit_nle_live(verb .. (pr.name or "Preset") .. " (" .. fx_word .. ")")
            notify(verb .. (pr.name or "Preset") .. " (" .. fx_word .. ") -> " .. (resolved.breadcrumb or ""))
            return { ok = true }
        else
            notify("Failed to apply preset: " .. tostring(inst and inst.error or "unknown"), true)
            return { ok = false, error = inst and inst.error }
        end
    elseif action == "palette.extract_to_effect" and payload and payload.fx then
        -- UX-007: Non-mutating scoped palette extraction writing ONLY into this Dither effect!
        local res = state.bridge:extract_palette_scoped(payload.count or 8, false)
        if res and res.ok and res.colors then
            payload.fx.dither_config = payload.fx.dither_config or {}
            payload.fx.dither_config.palette = {
                source = "Custom",
                preset_id = "pico8",
                custom_colors = res.colors,
            }
            commit_nle_live("Extract Scoped Palette")
            notify("Extracted " .. tostring(#res.colors) .. " colors into selected Dither effect")
        else
            notify("Palette extraction failed: " .. tostring(res and res.error or "no image data"), true)
        end

    -- Authoritative Per-Property Animation, F-Curve Modifiers, Recipes & Loop Validation (ANI-02..10, FU-02..06!)
    elseif action == "motion.select_property" and payload then
        state.selected_anim_prop = payload
        state.expr_result = nil
        if not payload.keep_tab then
            if state.workspace_tab == "video" then
                VideoWS.bottom_tab = "drivers"
            else
                dispatch("comp.animate_artwork")
                state.selected_anim_prop = payload
            end
        end
    elseif action == "anim.open_driver" then
        local p = (type(payload) == "table") and payload or state.selected_anim_prop
        if not p or not p.scope or not p.effect_id or not p.path then
            notify("Select an animatable parameter first (click [f] on any slider)", true)
        else
            Popovers.open_prop_driver({ centered = true }, p, state)
        end
    elseif action == "anim.reveal_curves" then
        VideoWS.bottom_tab = "curves"
        if state.workspace_tab ~= "video" then
            switch_workspace("video")
        end
    elseif action == "anim.toggle_only_anim" then
        MotionWS.only_animated = not MotionWS.only_animated
        if state.workspace_tab == "video" and VideoWS.bottom_tab == "timeline" then
            VideoWS.bottom_tab = "keyframes"
        end
        notify(MotionWS.only_animated and "Showing animated properties only (U)" or "Showing all properties (U)")
    elseif action == "anim.toggle_keyframe" or action == "anim.set_keyframe_at" then
        local p = (type(payload) == "table") and payload or state.selected_anim_prop
        if not p or not p.scope or not p.effect_id or not p.path then
            notify("Select an animatable parameter first", true)
        else
            local action_op = (action == "anim.toggle_keyframe") and "toggle_keyframe" or "set_keyframe_at"
            local res = state.bridge:animation_command({
                op = action_op,
                comp_id = p.comp_id,
                clip_id = p.clip_id,
                scope = p.scope,
                owner_id = p.owner_id or 0,
                effect_id = p.effect_id,
                path = p.path,
                value = (p.value ~= nil) and p.value or (p.default or 0.0),
                frame = p.frame,
                interp = p.interp or state.default_interp,
                skip_undo = p.skip_undo == true,
            })
            if res and res.ok then
                state.nle = state.bridge:get_nle() or state.nle
                state.nle_state_rev = (state.nle_state_rev or 0) + 1
                state.last_edit_time = love.timer.getTime()
                state.loop_validation = nil
                if p.skip_undo then
                    state.status = state.bridge:get_status() or state.status
                else
                    refresh_state(true)
                    local act_s = tostring(res.action or "updated")
                    local f_s = tostring(math.floor((res.frame or p.frame or (state.status and state.status.current_frame) or 0) + 0.5))
                    notify("Keyframe " .. act_s .. " on " .. tostring(res.path or p.path) .. " @ f" .. f_s)
                end
            else
                notify(tostring(res and res.error or "Keyframe failed"), true)
            end
            return res
        end
    elseif action == "anim.set_channel" and payload then
        local res = state.bridge:animation_command({
            op = "set_channel",
            comp_id = payload.comp_id,
            clip_id = payload.clip_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            channel = payload.channel,
        })
        if res and res.ok then
            state.loop_validation = nil
            state.last_edit_time = love.timer.getTime()
            refresh_state(false)
            notify("Updated animation on " .. tostring(res.path))
        else
            notify("Animation error: " .. tostring(res and res.error or "failed"), true)
        end
        return res
    elseif action == "anim.remove_channel" and payload then
        local res = state.bridge:animation_command({
            op = "remove_channel",
            comp_id = payload.comp_id,
            clip_id = payload.clip_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            path = payload.path,
        })
        if res and res.ok then
            state.loop_validation = nil
            refresh_state(false)
            notify("Cleared animation on " .. tostring(payload.path))
        else
            notify(tostring(res and res.error or "Remove channel failed"), true)
        end
        return res
    elseif action == "anim.apply_recipe" and payload then
        local res = state.bridge:animation_command({
            op = "apply_recipe",
            comp_id = payload.comp_id,
            clip_id = payload.clip_id,
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            recipe_id = payload.recipe_id,
            period_frames = payload.period_frames or 150,
            cycles = payload.cycles or 1,
        })
        if res and res.ok then
            state.loop_validation = nil
            refresh_state(false)
            notify("Applied recipe -> " .. table.concat(res.applied_paths or {}, ", "))
        else
            notify(tostring(res and res.error or "Recipe incompatible"), true)
        end
        return res
    elseif action == "anim.bake_channel" then
        local p = (type(payload) == "table") and payload or state.selected_anim_prop
        if not p or not p.scope or not p.effect_id or not p.path then
            notify("Select an animated property first to bake its channel", true)
        else
            local wi = (state.nle and state.nle.work_in) or 0
            local wo = (state.nle and state.nle.work_out) or (state.status and state.status.nle_total_frames) or 150
            local res = state.bridge:animation_command({
                op = "bake_channel",
                comp_id = p.comp_id,
                clip_id = p.clip_id,
                scope = p.scope,
                owner_id = p.owner_id or 0,
                effect_id = p.effect_id,
                path = p.path,
                start_frame = p.start_frame or wi,
                end_frame = p.end_frame or math.max(wi + 1, wo - 1),
                step = p.step or 1,
            })
            if res and res.ok then
                state.loop_validation = nil
                refresh_state(false)
                notify("Baked " .. tostring(p.path) .. " to keyframes")
            else
                notify(tostring(res and res.error or "Bake failed"), true)
            end
            return res
        end
    elseif action == "motion.apply_preset" and payload then
        apply_motion_preset_to_target(payload, nil)
    elseif action == "motion.apply_preset_by_id" or action == "motion.preset_phosphor"
        or action == "motion.preset_rutt" or action == "motion.preset_crt"
    then
        local id = (type(payload) == "table" and payload.id)
            or (action == "motion.preset_phosphor" and "traveling_phosphor")
            or (action == "motion.preset_rutt" and "rutt_etra_travel")
            or (action == "motion.preset_crt" and "crt_roll")
        local dur = (state.workspace_tab == "video" and (state.status and state.status.nle_total_frames))
            or (state.status and state.status.active_comp_frames) or 150
        local mps = state.bridge:get_motion_presets(dur, 1)
        state.motion_presets = mps
        for _, mp in ipairs(mps) do
            if mp.id == id then
                apply_motion_preset_to_target(mp, type(payload) == "table" and payload.fx or nil)
                break
            end
        end
    elseif action == "motion.validate_loop" then
        local st = state.status or {}
        local p = (type(payload) == "table") and payload or {}
        local work_in = (state.nle and state.nle.work_in) or 0
        local work_out = (state.nle and state.nle.work_out) or 0
        local has_work = (work_out > work_in)
        local start_f = (p.start_frame ~= nil) and math.max(0, math.floor(p.start_frame))
            or (has_work and work_in or 0)
        local period_f = (p.period_frames ~= nil) and math.max(2, math.floor(p.period_frames))
            or (has_work and math.max(2, work_out - work_in))
            or math.max(2, (state.workspace_tab == "video" and (st.nle_total_frames or 150)) or st.active_comp_frames or 150)
        local fps = (p.fps ~= nil and tonumber(p.fps))
            or (state.workspace_tab == "video" and (st.nle_fps or 30.0))
            or st.active_comp_fps or 30.0
        local full_res = (p.full_resolution == true)
        local rep = state.bridge:validate_loop_range({
            start_frame = start_f,
            period_frames = period_f,
            fps = fps,
            full_resolution = full_res,
        })
        state.loop_validation = rep
        Deliver.last_loop_report = rep
        local cert = tostring(rep and rep.certification or "done")
        notify(string.format("Loop check [%d..%d): %s", start_f, start_f + period_f, cert), cert == "not_certified")
        return rep
    elseif action == "motion.eval_expression" then
        local st = state.status or {}
        local expr = (type(payload) == "table" and payload.expr) or tostring(payload or "")
        local base_v = (type(payload) == "table" and tonumber(payload.base)) or 0.0
        local dur = math.max(1, (type(payload) == "table" and payload.period) or st.nle_total_frames or st.active_comp_frames or 150)
        local fps = math.max(1, (type(payload) == "table" and payload.fps) or st.nle_fps or st.active_comp_fps or 30)
        local f = st.current_frame or 0
        state.expr_result = state.bridge:eval_expression(expr, {
            frame = f, time = f / fps, local_time = f / fps, period = dur / fps,
            loop_t = (f % dur) / dur, base = base_v, seed = (state.nle and state.nle.project_seed) or 42,
        })
    elseif action == "motion.attach_expression" then
        -- ANI-02: Strict explicit property targeting — NEVER silently attach to opacity or first effect!
        local sel = state.selected_anim_prop
        if not sel then
            notify("Click [f] on a specific parameter in the Inspector first", true)
        else
            local dur = (state.status and (state.status.nle_total_frames or state.status.active_comp_frames)) or 150
            dispatch("anim.set_channel", {
                comp_id = sel.comp_id,
                clip_id = sel.clip_id,
                scope = sel.scope, owner_id = sel.owner_id or 0, effect_id = sel.effect_id,
                channel = {
                    path = sel.path, enabled = true, domain = "clip_local", combine = "replace", ["repeat"] = "none",
                    driver = { kind = "expression", source = tostring(payload or "base"), period_frames = dur },
                    keys = {}, modifiers = {},
                },
            })
        end

    -- NLE Editorial Commands (Transactional Rust Commands -> Single Undo Step!)
    elseif action == "nle.commit_live" then
        commit_nle_live(nil)
    elseif action == "nle.preview_live" then
        -- Live interactive preview during canvas drags WITHOUT pushing 60 undo snapshots!
        if state.bridge and state.nle then
            local ok, err = state.bridge:set_nle(state.nle)
            if ok then
                state.bridge:render()
                state.nle_state_rev = (state.nle_state_rev or 0) + 1
                refresh_state(true)
            elseif err then
                notify(err, true)
            end
        end
    elseif action == "nle.commit_transform_drag" and payload then
        -- Push EXACTLY ONE undo snapshot capturing pre-drag position, then commit final position!
        local doc = state.nle and state.nle.image_doc
        local lyr = find_image_layer_recursive(doc and doc.layers, payload.layer_id)
        if lyr and state.bridge then
            lyr.transform = lyr.transform or { pos_x = 0, pos_y = 0, scale_x = 1, scale_y = 1, rotation_deg = 0 }
            lyr.transform.pos_x = payload.orig_x or 0
            lyr.transform.pos_y = payload.orig_y or 0
            state.bridge:set_nle(state.nle)
            state.bridge:push_undo(payload.label or "Move Layer")
            lyr.transform.pos_x = payload.final_x or 0
            lyr.transform.pos_y = payload.final_y or 0
            local ok, err = state.bridge:set_nle(state.nle)
            if ok then
                state.bridge:render()
                state.last_edit_time = love.timer.getTime()
                state.loop_validation = nil
                refresh_state(false)
            else
                notify(err or "Move commit failed", true)
            end
        end
    elseif action == "nle.commit_mask_drag" and payload then
        -- Push EXACTLY ONE undo snapshot capturing pre-drag mask, then commit final mask!
        local doc = state.nle and state.nle.image_doc
        local lyr = find_image_layer_recursive(doc and doc.layers, payload.layer_id)
        if lyr and state.bridge then
            lyr.mask = payload.orig_mask
            state.bridge:set_nle(state.nle)
            state.bridge:push_undo(payload.label or "Edit Layer Mask")
            lyr.mask = payload.final_mask
            local ok, err = state.bridge:set_nle(state.nle)
            if ok then
                state.bridge:render()
                state.last_edit_time = love.timer.getTime()
                state.loop_validation = nil
                refresh_state(false)
            else
                notify(err or "Mask commit failed", true)
            end
        end
    elseif action == "nle.command" and payload then
        local active_pc = nil
        if KTimeline.get_active_precomp and state.nle then
            local _, pc = KTimeline.get_active_precomp(state.nle)
            active_pc = pc
        end
        if active_pc and not payload.precomp_clip_id then
            payload.precomp_clip_id = active_pc.id
        end
        local res = state.bridge:nle_command(payload)
        if res and res.ok then
            state.nle = state.bridge:get_nle() or state.nle
            state.nle_state_rev = (state.nle_state_rev or 0) + 1
            state.last_edit_time = love.timer.getTime()
            state.loop_validation = nil
            refresh_state(true)
            if res.warnings and #res.warnings > 0 then
                notify(tostring(res.warnings[1]))
            elseif (payload.op == "set_clip_speed" or payload.op == "set_speed"
                or payload.op == "set_clip_reverse" or payload.op == "set_reverse")
                and res.message and res.message ~= ""
            then
                notify(tostring(res.message))
            end
        else
            notify(tostring(res and (res.message or res.error) or "Edit rejected"), true)
        end
        return res
    elseif action == "nle.add_track" then
        local active_pc = nil
        if KTimeline.get_active_precomp and state.nle then
            local _, pc = KTimeline.get_active_precomp(state.nle)
            active_pc = pc
        end
        if active_pc then
            dispatch("nle.command", { op = "add_track", precomp_clip_id = active_pc.id })
        else
            state.bridge:nle_add_track()
            refresh_state(false)
        end
    elseif action == "nle.add_layer_clip" or action == "nle.add_text_clip" or action == "nle.add_adjustment_clip"
        or action == "nle.add_solid_clip" or action == "nle.add_generator_clip"
        or action == "nle.add_shape_clip" or action == "nle.add_gradient_clip"
    then
        local kind = payload
        if not kind or kind == "" then
            kind = action:gsub("^nle%.add_", ""):gsub("_clip$", "")
        end
        if state.nle then
            local tracks, active_pc, pc_off = (KTimeline.get_active_precomp and KTimeline.get_active_precomp(state.nle)) or (state.nle.tracks or {}), nil, 0
            if KTimeline.get_active_precomp then
                tracks, active_pc, pc_off = KTimeline.get_active_precomp(state.nle)
            end
            local ph = math.max(0, math.floor(((state.status and state.status.current_frame) or 0) - (pc_off or 0)))
            local fps = (state.nle and state.nle.fps and state.nle.fps > 0) and state.nle.fps or 30.0
            local def_secs = (state.prefs and state.prefs.editor and state.prefs.editor.default_still_seconds) or 5.0
            local dur = math.max(15, math.floor(def_secs * fps + 0.5))
            local total_f = active_pc and math.max(1, (active_pc.out_frame or 150) - (active_pc.in_frame or 0)) or ((state.status and state.status.nle_total_frames) or 0)
            if total_f > ph + 5 and dur > (total_f - ph) then
                dur = math.max(15, total_f - ph)
            end

            -- Honor the user's currently selected unlocked track FIRST!
            -- Only if the selected track is locked or already has a clip at playhead `ph`,
            -- pick the next free track ABOVE it (or create a new track) instead of jumping to a random lower track.
            local function track_has_clip_at(tr, f)
                for _, cl in ipairs((tr and tr.clips) or {}) do
                    local cd = math.max(1, math.floor(((cl.out_frame or 1) - (cl.in_frame or 0)) / math.max(0.05, cl.speed or 1.0)))
                    local cs = cl.timeline_start or 0
                    if f >= cs and f < cs + cd then return true end
                end
                return false
            end
            local sel_ti = math.max(1, math.min(math.max(1, #tracks), KTimeline.selected_track_idx or 1))
            local target_ti = nil
            if tracks[sel_ti] and (not tracks[sel_ti].locked) and (not track_has_clip_at(tracks[sel_ti], ph)) then
                target_ti = sel_ti
            else
                for ti = sel_ti + 1, #tracks do
                    if (not tracks[ti].locked) and (not track_has_clip_at(tracks[ti], ph)) then
                        target_ti = ti
                        break
                    end
                end
            end
            if not target_ti then
                target_ti = #tracks + 1
                while #tracks < target_ti do
                    if active_pc then
                        dispatch("nle.command", { op = "add_track", precomp_clip_id = active_pc.id })
                        tracks, active_pc, pc_off = KTimeline.get_active_precomp(state.nle)
                    else
                        state.bridge:nle_add_track()
                        refresh_state(false)
                        tracks = (state.nle and state.nle.tracks) or {}
                    end
                end
            end

            if KTimeline.get_active_precomp then
                tracks, active_pc, pc_off = KTimeline.get_active_precomp(state.nle)
            else
                tracks = (state.nle and state.nle.tracks) or {}
            end
            local tr = tracks[target_ti] or tracks[1]
            if tr then
                local cw = (state.nle and state.nle.width and state.nle.width > 0) and state.nle.width or 1280
                local ch = (state.nle and state.nle.height and state.nle.height > 0) and state.nle.height or 720
                local clip = {
                    id = 0,
                    name = "Clip",
                    path = "",
                    is_image = true,
                    clip_kind = kind,
                    source_width = cw,
                    source_height = ch,
                    source_fps = fps,
                    source_frames = 10000000,
                    timeline_start = ph,
                    in_frame = 0,
                    out_frame = dur,
                    speed = 1.0,
                    opacity = 1.0,
                    blend_mode = "Normal",
                    effects = {},
                }

                if kind == "text" then
                    local auto_sz = math.max(36, math.min(240, math.floor(ch * 0.11 + 0.5)))
                    clip.name = "TITLE"
                    clip.text = "TITLE"
                    clip.text_font = ""
                    clip.text_size = auto_sz
                    clip.text_color = { 245, 245, 250, 255 }
                    clip.text_align = "center"
                    clip.text_tracking = 2.0
                    clip.text_outline = 3.0
                    clip.text_outline_color = { 10, 12, 18, 255 }
                    clip.text_shadow = 4.0
                    clip.text_bg_color = { 0, 0, 0, 0 }
                elseif kind == "adjustment" then
                    clip.name = "Adjustment Layer"
                    clip.color = { 156, 98, 240 }
                elseif kind == "solid" then
                    clip.name = "Solid Matte"
                    clip.solid_color = { 36, 44, 62, 255 }
                elseif kind == "generator" then
                    clip.name = "Generator"
                    clip.generator_kind = "plasma"
                elseif kind == "null" then
                    clip.name = "Null Object"
                    clip.clip_kind = "null"
                    clip.color = { 238, 168, 48 }
                elseif kind == "shape" or kind == "gradient" then
                    local cid = string.format("comp-%s-%d-%d", kind, os.time(), math.random(1000, 9999))
                    local layer_content = (kind == "shape")
                        and {
                            type = "shape",
                            shape = "rect",
                            fill = { 240, 240, 250, 255 },
                            stroke = { 40, 230, 200, 255 },
                            stroke_px = 0.0,
                            corner_radius = 0.14,
                            width_frac = 0.45,
                            height_frac = 0.45,
                        }
                        or {
                            type = "gradient",
                            angle_deg = 135.0,
                            radial = false,
                            stops = {
                                { id = 1, position = 0.0, color = { 28, 12, 62, 255 } },
                                { id = 2, position = 0.5, color = { 40, 210, 195, 255 } },
                                { id = 3, position = 1.0, color = { 250, 185, 70, 255 } },
                            },
                        }
                    local cname = (kind == "shape") and "Shape Layer" or "Gradient Fill"
                    local new_comp = {
                        comp_id = cid,
                        name = cname,
                        canvas_width = cw,
                        canvas_height = ch,
                        layers = {
                            {
                                id = 1,
                                name = cname,
                                visible = true,
                                opacity = 1.0,
                                blend_mode = "Normal",
                                content = layer_content,
                                effects = {},
                            },
                        },
                        master_fx = {},
                    }
                    state.nle.compositions = state.nle.compositions or {}
                    state.nle.compositions[#state.nle.compositions + 1] = new_comp
                    commit_nle_live("Create " .. cname .. " Comp")
                    clip.clip_kind = "composition"
                    clip.name = cname
                    clip.source_comp_id = cid
                else
                    notify("Unsupported Video layer kind: " .. tostring(kind), true)
                    return { ok = false, error = "unsupported kind" }
                end

                local res = state.bridge:nle_command({
                    op = "overwrite",
                    precomp_clip_id = active_pc and active_pc.id or nil,
                    track_id = tr.id,
                    frame = ph,
                    clip = clip,
                })
                if res and res.ok then
                    refresh_state(false)
                    local updated_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle and state.nle.tracks or {})
                    local new_tr = updated_tracks[target_ti]
                    local new_cl = nil
                    if new_tr then
                        for _, cl in ipairs(new_tr.clips or {}) do
                            if cl.timeline_start == ph and cl.clip_kind == clip.clip_kind then
                                new_cl = cl
                            end
                        end
                    end
                    if new_cl then
                        KTimeline.set_single_selection(new_cl.id, target_ti)
                        KTimeline.selected_scope = "clip"
                    end
                    if kind == "adjustment" then
                        Inspector.tab = "fx"
                        Inspector.scroll = 0
                        notify("Added Adjustment Layer on V" .. tostring(target_ti) .. " — add effects in FX Stack")
                    else
                        Inspector.tab = "props"
                        Inspector.scroll = 0
                        if kind == "text" then
                            UI.focused_input_id = "clip_text_edit"
                        end
                        notify("Added " .. clip.name .. " on V" .. tostring(target_ti))
                    end
                else
                    notify(tostring(res and res.message or ("Could not add " .. tostring(kind) .. " clip")), true)
                end
                return res
            end
        end
    elseif action == "nle.append_clip_path" and payload then
        local tracks, active_pc = (KTimeline.get_active_precomp and state.nle) and KTimeline.get_active_precomp(state.nle) or (state.nle and state.nle.tracks or {}), nil
        if KTimeline.get_active_precomp and state.nle then
            tracks, active_pc = KTimeline.get_active_precomp(state.nle)
        end
        local sel_ti = math.max(1, math.min(math.max(1, #tracks), KTimeline.selected_track_idx or 1))
        local dst_tr = tracks[sel_ti] or tracks[1]
        if dst_tr and dst_tr.locked then
            for i, tr in ipairs(tracks) do
                if not tr.locked then sel_ti = i; dst_tr = tr; break end
            end
        end
        local end_f = 0
        for _, cl in ipairs((dst_tr and dst_tr.clips) or {}) do
            local e = (cl.timeline_start or 0) + math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
            if e > end_f then end_f = e end
        end
        if active_pc then
            local res = dispatch("nle.command", {
                op = "add_media_path",
                precomp_clip_id = active_pc.id,
                track_id = dst_tr and dst_tr.id or 0,
                track_idx = math.max(0, sel_ti - 1),
                frame = end_f,
                path = payload,
            })
            local aff = res and (res.created_ids or res.affected_clip_ids or res.affected_ids)
            if res and res.ok and aff and aff[1] then
                KTimeline.set_single_selection(aff[1], sel_ti)
                KTimeline.selected_scope = "clip"
            end
        else
            local id = state.bridge:nle_add_clip(math.max(0, sel_ti - 1), payload, end_f)
            if id > 0 then
                KTimeline.set_single_selection(id, sel_ti)
                KTimeline.selected_scope = "clip"
                refresh_state(false)
            end
        end
    elseif action == "nle.split" then
        local tracks, active_pc, pc_off = (KTimeline.get_active_precomp and state.nle) and KTimeline.get_active_precomp(state.nle) or (state.nle and state.nle.tracks or {}), nil, 0
        if KTimeline.get_active_precomp and state.nle then
            tracks, active_pc, pc_off = KTimeline.get_active_precomp(state.nle)
        end
        local tr = tracks[KTimeline.selected_track_idx]
        if tr and KTimeline.selected_clip_id then
            local lf = math.max(0, math.floor(((state.status and state.status.current_frame) or 0) - (pc_off or 0)))
            dispatch("nle.command", { op = "split", precomp_clip_id = active_pc and active_pc.id or nil, track_id = tr.id, clip_id = KTimeline.selected_clip_id, frame = lf })
        end
    elseif action == "nle.duplicate_selected" then
        if not state.nle or not state.nle.tracks then return end
        local sel_list = (type(payload) == "table" and #payload > 0) and payload or KTimeline.get_selected_clip_ids()
        if #sel_list == 0 then
            notify("Select one or more clips on the timeline first (Shift/Ctrl+Click for multiple)", true)
            return
        end
        local sel_set = {}
        for _, cid in ipairs(sel_list) do sel_set[cid] = true end

        -- Find max existing ID across tracks, clips, nested tracks & effects so every cloned ID is strictly unique
        local max_id = state.nle.next_id or 100
        local function scan_effects(fx_list)
            for _, fx in ipairs(fx_list or {}) do
                if (fx.id or 0) > max_id then max_id = fx.id end
            end
        end
        local function scan_tracks(tlist)
            for _, t in ipairs(tlist or {}) do
                if (t.id or 0) > max_id then max_id = t.id end
                scan_effects(t.effects)
                for _, c in ipairs(t.clips or {}) do
                    if (c.id or 0) > max_id then max_id = c.id end
                    scan_effects(c.effects)
                    if type(c.nested_tracks) == "table" and #c.nested_tracks > 0 then
                        scan_tracks(c.nested_tracks)
                    end
                end
            end
        end
        scan_tracks(state.nle.tracks)
        scan_effects(state.nle.effect_layers)

        local function alloc_id()
            max_id = max_id + 1
            state.nle.next_id = max_id
            return max_id
        end

        local function clip_span_end(cl)
            local spd = math.max(0.1, cl.speed or 1.0)
            local src_len = math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
            local dur = math.max(1, math.floor(src_len / spd + 0.5))
            return (cl.timeline_start or 0) + dur
        end

        local active_tracks, active_pc = (KTimeline.get_active_precomp and KTimeline.get_active_precomp(state.nle)) or state.nle.tracks, nil
        if KTimeline.get_active_precomp then active_tracks, active_pc = KTimeline.get_active_precomp(state.nle) end
        local min_start = math.huge
        local max_end = 0
        local picked = {}
        for ti, tr in ipairs(active_tracks) do
            for _, cl in ipairs(tr.clips or {}) do
                if sel_set[cl.id] then
                    local st = cl.timeline_start or 0
                    local en = clip_span_end(cl)
                    if st < min_start then min_start = st end
                    if en > max_end then max_end = en end
                    picked[#picked + 1] = { ti = ti, tr = tr, cl = cl }
                end
            end
        end
        if #picked == 0 or min_start == math.huge then
            notify("No selected clips found to duplicate", true)
            return
        end

        local shift = math.max(1, max_end - min_start)
        local function reid_effects(fx_list)
            for _, fx in ipairs(fx_list or {}) do
                fx.id = alloc_id()
            end
        end
        local function reid_nested_tracks(tlist)
            for _, nt in ipairs(tlist or {}) do
                nt.id = alloc_id()
                reid_effects(nt.effects)
                for _, nc in ipairs(nt.clips or {}) do
                    nc.id = alloc_id()
                    nc.sync_group = nil
                    reid_effects(nc.effects)
                    if type(nc.nested_tracks) == "table" and #nc.nested_tracks > 0 then
                        reid_nested_tracks(nc.nested_tracks)
                    end
                end
            end
        end

        local new_sel_ids = {}
        local first_new_id = nil
        local first_ti = picked[1].ti
        for _, item in ipairs(picked) do
            local copy = json.deep_copy(item.cl)
            copy.id = alloc_id()
            copy.sync_group = nil
            copy.timeline_start = (copy.timeline_start or 0) + shift
            reid_effects(copy.effects)
            if type(copy.keyframes) == "table" then
                for _, kf_trk in ipairs(copy.keyframes) do
                    for _, k in ipairs(kf_trk.keyframes or {}) do
                        k.frame = (k.frame or 0) + shift
                    end
                end
            end
            if type(copy.nested_tracks) == "table" and #copy.nested_tracks > 0 then
                reid_nested_tracks(copy.nested_tracks)
            end
            item.tr.clips = item.tr.clips or {}
            item.tr.clips[#item.tr.clips + 1] = copy
            table.sort(item.tr.clips, function(a, b) return (a.timeline_start or 0) < (b.timeline_start or 0) end)
            new_sel_ids[copy.id] = true
            if not first_new_id then first_new_id = copy.id end
        end

        if active_pc then
            local new_max = 0
            for _, tr in ipairs(active_tracks) do
                for _, cl in ipairs(tr.clips or {}) do
                    local en = clip_span_end(cl)
                    if en > new_max then new_max = en end
                end
            end
            local min_out = (active_pc.in_frame or 0) + new_max
            if min_out > (active_pc.out_frame or 0) then active_pc.out_frame = min_out end
            if min_out > (active_pc.source_frames or 0) then active_pc.source_frames = min_out end
        end
        commit_nle_live("Duplicate " .. tostring(#picked) .. " Clip(s)")
        KTimeline.selected_clip_id = first_new_id
        KTimeline.selected_clip_ids = new_sel_ids
        KTimeline.selected_track_idx = first_ti
        KTimeline.selected_scope = "clip"
        notify("Duplicated " .. tostring(#picked) .. " clip(s) right after (+" .. tostring(shift) .. "f)")
    elseif action == "nle.precompose_selected" then
        if not state.nle or not state.nle.tracks then return end
        local sel_list = (type(payload) == "table" and #payload > 0) and payload or KTimeline.get_selected_clip_ids()
        if #sel_list == 0 then
            notify("Shift/Ctrl+Click timeline clips to select them, then Precompose", true)
            return
        end
        local sel_set = {}
        for _, cid in ipairs(sel_list) do sel_set[cid] = true end

        local min_start = math.huge
        local max_end = 0
        local lowest_ti = nil
        local moved_count = 0
        local nested_tracks = {}

        local function alloc_id()
            local mx = state.nle.next_id or 100
            for _, t in ipairs(state.nle.tracks or {}) do
                if (t.id or 0) > mx then mx = t.id end
                for _, c in ipairs(t.clips or {}) do
                    if (c.id or 0) > mx then mx = c.id end
                end
            end
            state.nle.next_id = mx + 1
            return state.nle.next_id
        end

        local function clip_span_end(cl)
            local spd = math.max(0.1, cl.speed or 1.0)
            local src_len = math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
            local dur = math.max(1, math.floor(src_len / spd + 0.5))
            return (cl.timeline_start or 0) + dur
        end

        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or state.nle.tracks
        local per_track = {}
        for ti, tr in ipairs(active_tracks) do
            local picked = {}
            for _, cl in ipairs(tr.clips or {}) do
                if sel_set[cl.id] then
                    picked[#picked + 1] = cl
                    local st = cl.timeline_start or 0
                    local en = clip_span_end(cl)
                    if st < min_start then min_start = st end
                    if en > max_end then max_end = en end
                    if not lowest_ti then lowest_ti = ti end
                    moved_count = moved_count + 1
                end
            end
            if #picked > 0 then
                per_track[#per_track + 1] = { ti = ti, tr = tr, clips = picked }
            end
        end

        if moved_count == 0 or not lowest_ti or min_start == math.huge then
            notify("No matching clips found to precompose", true)
            return
        end

        -- Shift clips into Pre-Comp local time [0, max_end - min_start) and remove from outer tracks
        for _, entry in ipairs(per_track) do
            local tr = entry.tr
            local kept = {}
            for _, cl in ipairs(tr.clips or {}) do
                if not sel_set[cl.id] then kept[#kept + 1] = cl end
            end
            tr.clips = kept

            local inner_clips = {}
            for _, cl in ipairs(entry.clips) do
                cl.timeline_start = math.max(0, (cl.timeline_start or 0) - min_start)
                if type(cl.keyframes) == "table" then
                    for _, kf_trk in ipairs(cl.keyframes) do
                        for _, k in ipairs(kf_trk.keyframes or {}) do
                            k.frame = math.max(0, (k.frame or 0) - min_start)
                        end
                    end
                end
                inner_clips[#inner_clips + 1] = cl
            end
            table.sort(inner_clips, function(a, b) return (a.timeline_start or 0) < (b.timeline_start or 0) end)

            nested_tracks[#nested_tracks + 1] = {
                id = alloc_id(),
                name = tr.name or ("Inner V" .. tostring(#nested_tracks + 1)),
                visible = tr.visible ~= false,
                muted = tr.muted == true,
                solo = tr.solo == true,
                locked = false,
                opacity = tr.opacity or 1.0,
                blend_mode = tr.blend_mode or "Normal",
                clips = inner_clips,
                effects = tr.effects or {},
            }
        end

        local pc_dur = math.max(1, max_end - min_start)
        local pc_id = alloc_id()
        local precomp_clip = {
            id = pc_id,
            name = "Pre-Comp (" .. tostring(moved_count) .. ")",
            path = "",
            is_image = false,
            clip_kind = "precomp",
            source_width = state.nle.width or 1920,
            source_height = state.nle.height or 1080,
            source_fps = (state.nle.fps_num and state.nle.fps_den and state.nle.fps_den > 0) and (state.nle.fps_num / state.nle.fps_den) or 30.0,
            source_frames = pc_dur,
            timeline_start = min_start,
            in_frame = 0,
            out_frame = pc_dur,
            speed = 1.0,
            opacity = 1.0,
            blend_mode = "Normal",
            effects = {},
            keyframes = {},
            nested_tracks = nested_tracks,
            color = { 40, 210, 195 },
        }

        local dst_tr = active_tracks[lowest_ti]
        dst_tr.clips = dst_tr.clips or {}
        dst_tr.clips[#dst_tr.clips + 1] = precomp_clip
        table.sort(dst_tr.clips, function(a, b) return (a.timeline_start or 0) < (b.timeline_start or 0) end)

        commit_nle_live("Precompose " .. tostring(moved_count) .. " Clips")
        KTimeline.set_single_selection(pc_id, lowest_ti)
        KTimeline.selected_scope = "clip"
        notify("Created isolated Pre-Comp (" .. tostring(moved_count) .. " clips on " .. tostring(#nested_tracks) .. " track(s))")
    elseif action == "nle.unpack_precomp" then
        if not state.nle or not state.nle.tracks then return end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or state.nle.tracks
        local cid = (type(payload) == "table" and payload.clip_id) or KTimeline.selected_clip_id
        local found_ti, found_ci, found_clip = nil, nil, nil
        for ti, tr in ipairs(active_tracks) do
            for ci, cl in ipairs(tr.clips or {}) do
                if cl.id == cid then found_ti, found_ci, found_clip = ti, ci, cl; break end
            end
            if found_clip then break end
        end
        if not found_clip or type(found_clip.nested_tracks) ~= "table" or #found_clip.nested_tracks == 0 then
            notify("Selected clip is not a Pre-Comp", true)
            return
        end
        local base_start = found_clip.timeline_start or 0
        table.remove(active_tracks[found_ti].clips, found_ci)

        local unpacked_ids = {}
        local first_id = nil
        local max_tid = state.nle.next_id or 100
        for _, t in ipairs(active_tracks) do if (t.id or 0) > max_tid then max_tid = t.id end end

        for ni, ntr in ipairs(found_clip.nested_tracks) do
            local dst_ti = found_ti + ni - 1
            while #active_tracks < dst_ti do
                max_tid = max_tid + 1
                state.nle.next_id = max_tid
                active_tracks[#active_tracks + 1] = {
                    id = max_tid,
                    name = "V" .. tostring(#active_tracks + 1),
                    visible = true,
                    muted = false,
                    solo = false,
                    locked = false,
                    opacity = 1.0,
                    blend_mode = "Normal",
                    clips = {},
                    effects = {},
                }
            end
            local dst_tr = active_tracks[dst_ti]
            dst_tr.clips = dst_tr.clips or {}
            for _, cl in ipairs(ntr.clips or {}) do
                cl.timeline_start = (cl.timeline_start or 0) + base_start
                if type(cl.keyframes) == "table" then
                    for _, kf_trk in ipairs(cl.keyframes) do
                        for _, k in ipairs(kf_trk.keyframes or {}) do
                            k.frame = (k.frame or 0) + base_start
                        end
                    end
                end
                dst_tr.clips[#dst_tr.clips + 1] = cl
                unpacked_ids[cl.id] = true
                if not first_id then first_id = cl.id end
            end
            table.sort(dst_tr.clips, function(a, b) return (a.timeline_start or 0) < (b.timeline_start or 0) end)
        end

        commit_nle_live("Unpack Pre-Comp")
        KTimeline.selected_clip_id = first_id
        KTimeline.selected_clip_ids = unpacked_ids
        KTimeline.selected_track_idx = found_ti
        KTimeline.selected_scope = "clip"
        notify("Unpacked Pre-Comp back onto timeline tracks")
    elseif action == "nle.enter_precomp" then
        if not state.nle then return end
        local cid = (type(payload) == "table" and payload.clip_id) or payload or KTimeline.selected_clip_id
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle.tracks or {})
        local found = nil
        for _, tr in ipairs(active_tracks) do
            for _, cl in ipairs(tr.clips or {}) do
                if cl.id == cid and (cl.clip_kind == "precomp" or (type(cl.nested_tracks) == "table" and #cl.nested_tracks > 0)) then
                    found = cl; break
                end
            end
            if found then break end
        end
        if found then
            found.nested_tracks = found.nested_tracks or {}
            KTimeline.precomp_stack = KTimeline.precomp_stack or {}
            KTimeline.precomp_stack[#KTimeline.precomp_stack + 1] = { clip_id = found.id, name = found.name or "Pre-Comp" }
            local first_cl = found.nested_tracks[1] and found.nested_tracks[1].clips and found.nested_tracks[1].clips[1]
            KTimeline.set_single_selection(first_cl and first_cl.id or nil, 1)
            KTimeline.selected_scope = first_cl and "clip" or "track"
            notify("Opened Pre-Comp: " .. tostring(found.name or "Pre-Comp"))
        end
    elseif action == "nle.exit_precomp" then
        KTimeline.precomp_stack = KTimeline.precomp_stack or {}
        local target_len = math.max(0, math.floor(tonumber(payload) or 0))
        while #KTimeline.precomp_stack > target_len do
            table.remove(KTimeline.precomp_stack)
        end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle and state.nle.tracks or {})
        local first_cl = active_tracks[1] and active_tracks[1].clips and active_tracks[1].clips[1]
        KTimeline.set_single_selection(first_cl and first_cl.id or nil, 1)
        KTimeline.selected_scope = first_cl and "clip" or "master"
    elseif action == "nle.select_all" then
        if not state.nle then return end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle.tracks or {})
        local ids = {}
        local first_id, first_ti = nil, 1
        local count = 0
        for ti, tr in ipairs(active_tracks) do
            for _, cl in ipairs(tr.clips or {}) do
                ids[cl.id] = true
                count = count + 1
                if not first_id then first_id = cl.id; first_ti = ti end
            end
        end
        if count > 0 then
            KTimeline.selected_clip_id = first_id
            KTimeline.selected_clip_ids = ids
            KTimeline.selected_track_idx = first_ti
            KTimeline.selected_scope = "clip"
            notify("Selected all " .. tostring(count) .. " clip(s)")
        end
    elseif action == "nle.toggle_enable" then
        if not state.nle then return end
        local sel_ids = KTimeline.get_selected_clip_ids()
        if #sel_ids == 0 then return end
        local sel_set = {}
        for _, cid in ipairs(sel_ids) do sel_set[cid] = true end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle.tracks or {})
        local toggled = 0
        for _, tr in ipairs(active_tracks) do
            for _, cl in ipairs(tr.clips or {}) do
                if sel_set[cl.id] then
                    cl.enabled = (cl.enabled == false) and true or false
                    toggled = toggled + 1
                end
            end
        end
        if toggled > 0 then
            commit_nle_live("Toggle Clip Enable")
            notify("Toggled " .. tostring(toggled) .. " clip(s)")
        end
    elseif action == "nle.copy_clips" or action == "nle.cut_clips" then
        if not state.nle then return end
        local sel_ids = KTimeline.get_selected_clip_ids()
        if #sel_ids == 0 then
            notify("Select clip(s) to " .. (action == "nle.cut_clips" and "cut" or "copy"), true)
            return
        end
        local sel_set = {}
        for _, cid in ipairs(sel_ids) do sel_set[cid] = true end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle.tracks or {})
        local min_start = math.huge
        local min_ti = math.huge
        local items = {}
        for ti, tr in ipairs(active_tracks) do
            local kept = {}
            for _, cl in ipairs(tr.clips or {}) do
                if sel_set[cl.id] then
                    local st = cl.timeline_start or 0
                    if st < min_start then min_start = st end
                    if ti < min_ti then min_ti = ti end
                    items[#items + 1] = { ti = ti, clip = json.deep_copy(cl) }
                else
                    kept[#kept + 1] = cl
                end
            end
            if action == "nle.cut_clips" then
                tr.clips = kept
            end
        end
        if #items > 0 then
            state._clip_clipboard = { min_start = min_start, min_ti = min_ti, items = items }
            if action == "nle.cut_clips" then
                KTimeline.set_single_selection(nil, KTimeline.selected_track_idx)
                commit_nle_live("Cut " .. tostring(#items) .. " Clip(s)")
                notify("Cut " .. tostring(#items) .. " clip(s)")
            else
                notify("Copied " .. tostring(#items) .. " clip(s)")
            end
        end
    elseif action == "nle.paste_clips" then
        local cb = state._clip_clipboard
        if not state.nle or not cb or not cb.items or #cb.items == 0 then
            notify("Clip clipboard is empty", true)
            return
        end
        local active_tracks, active_pc, pc_off = (KTimeline.get_active_precomp and KTimeline.get_active_precomp(state.nle)) or (state.nle.tracks or {}), nil, 0
        if KTimeline.get_active_precomp then active_tracks, active_pc, pc_off = KTimeline.get_active_precomp(state.nle) end
        local ph = math.max(0, math.floor(((state.status and state.status.current_frame) or 0) - (pc_off or 0) + 0.5))
        local max_id = state.nle.next_id or 100
        local function scan_rec(tlist)
            for _, t in ipairs(tlist or {}) do
                if (t.id or 0) > max_id then max_id = t.id end
                for _, fx in ipairs(t.effects or {}) do if (fx.id or 0) > max_id then max_id = fx.id end end
                for _, c in ipairs(t.clips or {}) do
                    if (c.id or 0) > max_id then max_id = c.id end
                    for _, fx in ipairs(c.effects or {}) do if (fx.id or 0) > max_id then max_id = fx.id end end
                    if type(c.nested_tracks) == "table" and #c.nested_tracks > 0 then scan_rec(c.nested_tracks) end
                end
            end
        end
        scan_rec(state.nle.tracks)
        local function alloc_id() max_id = max_id + 1; state.nle.next_id = max_id; return max_id end
        local function reid_clip(c)
            c.id = alloc_id(); c.sync_group = nil
            for _, fx in ipairs(c.effects or {}) do fx.id = alloc_id() end
            for _, nt in ipairs(c.nested_tracks or {}) do
                nt.id = alloc_id()
                for _, fx in ipairs(nt.effects or {}) do fx.id = alloc_id() end
                for _, nc in ipairs(nt.clips or {}) do reid_clip(nc) end
            end
        end
        local base_ti = math.max(1, KTimeline.selected_track_idx or 1)
        local new_sel, first_id = {}, nil
        for _, it in ipairs(cb.items) do
            local dst_ti = math.max(1, base_ti + (it.ti - cb.min_ti))
            while #active_tracks < dst_ti do
                active_tracks[#active_tracks + 1] = {
                    id = alloc_id(), name = "V" .. tostring(#active_tracks + 1),
                    visible = true, muted = false, solo = false, locked = false,
                    opacity = 1.0, blend_mode = "Normal", clips = {}, effects = {},
                }
            end
            local copy = json.deep_copy(it.clip)
            reid_clip(copy)
            local delta = ph - cb.min_start
            copy.timeline_start = math.max(0, (copy.timeline_start or 0) + delta)
            for _, kf_trk in ipairs(copy.keyframes or {}) do
                for _, k in ipairs(kf_trk.keyframes or {}) do
                    k.frame = math.max(0, (k.frame or 0) + delta)
                end
            end
            local tr = active_tracks[dst_ti]
            tr.clips = tr.clips or {}
            tr.clips[#tr.clips + 1] = copy
            table.sort(tr.clips, function(a, b) return (a.timeline_start or 0) < (b.timeline_start or 0) end)
            new_sel[copy.id] = true
            if not first_id then first_id = copy.id end
        end
        if active_pc then
            local max_e = 0
            for _, tr in ipairs(active_tracks) do
                for _, cl in ipairs(tr.clips or {}) do
                    local spd = math.max(0.1, cl.speed or 1.0)
                    local dur = math.max(1, math.floor(math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0)) / spd + 0.5))
                    local en = (cl.timeline_start or 0) + dur
                    if en > max_e then max_e = en end
                end
            end
            local min_out = (active_pc.in_frame or 0) + max_e
            if min_out > (active_pc.out_frame or 0) then active_pc.out_frame = min_out end
            if min_out > (active_pc.source_frames or 0) then active_pc.source_frames = min_out end
        end
        commit_nle_live("Paste " .. tostring(#cb.items) .. " Clip(s)")
        KTimeline.selected_clip_id = first_id
        KTimeline.selected_clip_ids = new_sel
        KTimeline.selected_scope = "clip"
        notify("Pasted " .. tostring(#cb.items) .. " clip(s) at frame " .. tostring(ph))
    elseif action == "nle.clone_for_drag" then
        if not state.nle then return nil end
        local sel_list = (type(payload) == "table" and payload.clip_ids and #payload.clip_ids > 0) and payload.clip_ids or KTimeline.get_selected_clip_ids()
        if #sel_list == 0 then return nil end
        local sel_set = {}
        for _, cid in ipairs(sel_list) do sel_set[cid] = true end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle.tracks or {})
        local max_id = state.nle.next_id or 100
        local function scan_rec(tlist)
            for _, t in ipairs(tlist or {}) do
                if (t.id or 0) > max_id then max_id = t.id end
                for _, c in ipairs(t.clips or {}) do
                    if (c.id or 0) > max_id then max_id = c.id end
                    for _, fx in ipairs(c.effects or {}) do if (fx.id or 0) > max_id then max_id = fx.id end end
                    if type(c.nested_tracks) == "table" and #c.nested_tracks > 0 then scan_rec(c.nested_tracks) end
                end
            end
        end
        scan_rec(state.nle.tracks)
        local function alloc_id() max_id = max_id + 1; state.nle.next_id = max_id; return max_id end
        local function reid_clip(c)
            c.id = alloc_id(); c.sync_group = nil
            for _, fx in ipairs(c.effects or {}) do fx.id = alloc_id() end
            for _, nt in ipairs(c.nested_tracks or {}) do
                nt.id = alloc_id()
                for _, nc in ipairs(nt.clips or {}) do reid_clip(nc) end
            end
        end
        local new_ids_list, new_sel_set = {}, {}
        local primary_new = nil
        for _, tr in ipairs(active_tracks) do
            local to_add = {}
            for _, cl in ipairs(tr.clips or {}) do
                if sel_set[cl.id] then
                    local copy = json.deep_copy(cl)
                    reid_clip(copy)
                    to_add[#to_add + 1] = copy
                    new_ids_list[#new_ids_list + 1] = copy.id
                    new_sel_set[copy.id] = true
                    if cl.id == KTimeline.selected_clip_id or not primary_new then
                        primary_new = copy.id
                    end
                end
            end
            for _, nc in ipairs(to_add) do tr.clips[#tr.clips + 1] = nc end
        end
        if primary_new then
            KTimeline.selected_clip_id = primary_new
            KTimeline.selected_clip_ids = new_sel_set
            return { primary_id = primary_new, clip_ids = new_ids_list }
        end
        return nil
    elseif action == "nle.copy_fx" then
        local tgt = active_fx_target()
        if tgt and tgt.valid and type(tgt.effects) == "table" and #tgt.effects > 0 then
            state._fx_clipboard = json.deep_copy(tgt.effects)
            notify("Copied " .. tostring(#tgt.effects) .. " effect(s)")
        else
            notify("No effects on selected target to copy", true)
        end
    elseif action == "nle.paste_fx" then
        if not state._fx_clipboard or #state._fx_clipboard == 0 then
            notify("FX clipboard is empty", true)
            return
        end
        local tgt = active_fx_target()
        if not tgt or not tgt.valid or type(tgt.effects) ~= "table" then
            notify("Select a clip, layer, or track to paste FX onto", true)
            return
        end
        local max_id = (state.nle and state.nle.next_id) or 500
        for _, fx in ipairs(state._fx_clipboard) do
            max_id = max_id + 1
            local cp = json.deep_copy(fx)
            cp.id = max_id
            tgt.effects[#tgt.effects + 1] = cp
        end
        if state.nle then state.nle.next_id = max_id end
        commit_nle_live("Paste FX Stack")
        notify("Pasted " .. tostring(#state._fx_clipboard) .. " effect(s)")
    elseif action == "nle.move_to_playhead" or action == "nle.trim_to_playhead" then
        if not state.nle then return end
        local active_tracks, _, pc_off = (KTimeline.get_active_precomp and KTimeline.get_active_precomp(state.nle)) or (state.nle.tracks or {}), nil, 0
        if KTimeline.get_active_precomp then active_tracks, _, pc_off = KTimeline.get_active_precomp(state.nle) end
        local ph = math.max(0, math.floor(((state.status and state.status.current_frame) or 0) - (pc_off or 0) + 0.5))
        local side = (payload == "out") and "out" or "in"
        local sel_ids = KTimeline.get_selected_clip_ids()
        if #sel_ids == 0 then return end
        local sel_set = {}
        for _, cid in ipairs(sel_ids) do sel_set[cid] = true end
        local moved = 0
        for _, tr in ipairs(active_tracks) do
            for _, cl in ipairs(tr.clips or {}) do
                if sel_set[cl.id] then
                    local spd = math.max(0.1, cl.speed or 1.0)
                    local cur_st = cl.timeline_start or 0
                    local dur = math.max(1, math.floor(math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0)) / spd + 0.5))
                    if action == "nle.move_to_playhead" then
                        local new_st = (side == "in") and ph or math.max(0, ph - dur)
                        local d = new_st - cur_st
                        cl.timeline_start = new_st
                        for _, kf_trk in ipairs(cl.keyframes or {}) do
                            for _, k in ipairs(kf_trk.keyframes or {}) do
                                k.frame = math.max(0, (k.frame or 0) + d)
                            end
                        end
                        moved = moved + 1
                    else
                        if side == "in" then
                            local delta = ph - cur_st
                            if delta > 0 and delta < dur then
                                cl.timeline_start = ph
                                cl.in_frame = (cl.in_frame or 0) + math.floor(delta * spd + 0.5)
                                moved = moved + 1
                            end
                        else
                            local new_dur = ph - cur_st
                            if new_dur >= 1 then
                                cl.out_frame = (cl.in_frame or 0) + math.max(1, math.floor(new_dur * spd + 0.5))
                                moved = moved + 1
                            end
                        end
                    end
                end
            end
            table.sort(tr.clips or {}, function(a, b) return (a.timeline_start or 0) < (b.timeline_start or 0) end)
        end
        if moved > 0 then
            commit_nle_live((action == "nle.trim_to_playhead" and "Trim" or "Move") .. " Clip " .. side:upper() .. " to Playhead")
        end
    elseif action == "nle.move_track" and type(payload) == "table" then
        if not state.nle then return end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle.tracks or {})
        local ti = tonumber(payload.track_idx)
        local dir = tonumber(payload.dir) or 0
        if ti and active_tracks[ti] then
            local dst = ti + dir
            if dst >= 1 and dst <= #active_tracks then
                active_tracks[ti], active_tracks[dst] = active_tracks[dst], active_tracks[ti]
                KTimeline.selected_track_idx = dst
                commit_nle_live("Reorder Track")
            end
        end
    elseif action == "nle.delete_track" and type(payload) == "table" then
        if not state.nle then return end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle.tracks or {})
        local ti = tonumber(payload.track_idx)
        if ti and #active_tracks > 1 and active_tracks[ti] then
            table.remove(active_tracks, ti)
            KTimeline.selected_track_idx = math.max(1, math.min(#active_tracks, ti))
            KTimeline.set_single_selection(nil, KTimeline.selected_track_idx)
            commit_nle_live("Delete Track")
        end
    elseif action == "nle.add_marker" then
        if not state.nle then return end
        local ph = math.max(0, math.floor(((state.status and state.status.current_frame) or 0) + 0.5))
        state.nle.markers = state.nle.markers or {}
        local mid = (state.nle.next_id or 100) + 1
        state.nle.next_id = mid
        local lbl = (type(payload) == "table" and (payload.name or payload.label)) or ("M" .. tostring(#state.nle.markers + 1))
        state.nle.markers[#state.nle.markers + 1] = {
            id = mid,
            frame = ph,
            name = lbl,
            color = { 250, 195, 65 },
            duration = 0,
        }
        table.sort(state.nle.markers, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
        commit_nle_live("Add Marker")
        notify("Added marker '" .. lbl .. "' at frame " .. tostring(ph))
    elseif action == "nle.delete_marker" and payload then
        if not state.nle or not state.nle.markers then return end
        local kept = {}
        for _, m in ipairs(state.nle.markers) do
            if m.id ~= payload then kept[#kept + 1] = m end
        end
        state.nle.markers = kept
        commit_nle_live("Delete Marker")
    elseif action == "nle.fit_to_comp" then
        if not state.nle then return end
        local sel_ids = KTimeline.get_selected_clip_ids()
        if #sel_ids == 0 then return end
        local sel_set = {}
        for _, cid in ipairs(sel_ids) do sel_set[cid] = true end
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle.tracks or {})
        local changed_any = false
        for _, tr in ipairs(active_tracks) do
            for _, cl in ipairs(tr.clips or {}) do
                if sel_set[cl.id] then
                    cl.pos_x, cl.pos_y = 0.0, 0.0
                    cl.scale, cl.scale_x, cl.scale_y = 1.0, 1.0, 1.0
                    cl.rotation_deg = 0.0
                    cl.anchor_x, cl.anchor_y = 0.5, 0.5
                    changed_any = true
                end
            end
        end
        if changed_any then
            commit_nle_live("Fit Clip to Comp")
            notify("Fit selected clip(s) to comp")
        end
    elseif action == "nle.delete" then
        local active_tracks, active_pc = (KTimeline.get_active_precomp and state.nle) and KTimeline.get_active_precomp(state.nle) or (state.nle and state.nle.tracks or {}), nil
        if KTimeline.get_active_precomp and state.nle then active_tracks, active_pc = KTimeline.get_active_precomp(state.nle) end
        local sel_ids = KTimeline.get_selected_clip_ids()
        if #sel_ids > 1 and state.nle and active_tracks then
            local del_set = {}
            for _, cid in ipairs(sel_ids) do del_set[cid] = true end
            for _, tr in ipairs(active_tracks) do
                local kept = {}
                for _, cl in ipairs(tr.clips or {}) do
                    if not del_set[cl.id] then kept[#kept + 1] = cl end
                end
                tr.clips = kept
            end
            KTimeline.set_single_selection(nil, KTimeline.selected_track_idx)
            commit_nle_live("Delete " .. tostring(#sel_ids) .. " Clips")
        else
            local tr = active_tracks[KTimeline.selected_track_idx]
            if tr and KTimeline.selected_clip_id then
                dispatch("nle.command", {
                    op = payload and "ripple_delete" or "delete",
                    precomp_clip_id = active_pc and active_pc.id or nil,
                    track_id = tr.id,
                    clip_id = KTimeline.selected_clip_id,
                })
                KTimeline.set_single_selection(nil, KTimeline.selected_track_idx)
            end
        end
    elseif action == "nle.unlink" then
        local active_tracks, active_pc = (KTimeline.get_active_precomp and state.nle) and KTimeline.get_active_precomp(state.nle) or (state.nle and state.nle.tracks or {}), nil
        if KTimeline.get_active_precomp and state.nle then active_tracks, active_pc = KTimeline.get_active_precomp(state.nle) end
        local tr = active_tracks[KTimeline.selected_track_idx]
        if tr and KTimeline.selected_clip_id then
            dispatch("nle.command", { op = "unlink", precomp_clip_id = active_pc and active_pc.id or nil, track_id = tr.id, clip_id = KTimeline.selected_clip_id })
        end
    elseif action == "nle.three_point" and payload and payload.src then
        local src = payload.src
        -- Audio-only assets go straight to an audio track via `add_media_path`!
        if src.kind == "audio" or (src.path and Dialogs.is_audio_path and Dialogs.is_audio_path(src.path)) then
            local ph = math.max(0, math.floor((state.status and state.status.current_frame) or 0))
            dispatch("nle.command", { op = "add_media_path", track_id = 0, frame = ph, path = src.path or src.key })
            return
        end
        local active_tracks, active_pc, pc_off = (KTimeline.get_active_precomp and state.nle) and KTimeline.get_active_precomp(state.nle) or (state.nle and state.nle.tracks or {}), nil, 0
        if KTimeline.get_active_precomp and state.nle then active_tracks, active_pc, pc_off = KTimeline.get_active_precomp(state.nle) end
        local tr = active_tracks[KTimeline.selected_track_idx] or active_tracks[1]
        if tr then
            local ph = math.max(0, math.floor(((state.status and state.status.current_frame) or 0) - (pc_off or 0)))
            -- S04-007: Resolve authoritative native source_fps & source_frames from asset / comp metadata!
            local real_fps = tonumber(src.source_fps or src.fps)
            local real_frames = tonumber(src.source_frames or src.duration)
            local real_w = tonumber(src.width)
            local real_h = tonumber(src.height)
            if src.kind == "comp" then
                for _, c in ipairs((state.nle and state.nle.compositions) or {}) do
                    if c.comp_id == src.comp_id then
                        if (not real_fps or real_fps <= 0) and c.timing and c.timing.fps_num and c.timing.fps_den and c.timing.fps_den > 0 then
                            real_fps = c.timing.fps_num / c.timing.fps_den
                        end
                        if (not real_frames or real_frames <= 0) and c.timing and c.timing.duration_frames and c.timing.duration_frames > 0 then
                            real_frames = c.timing.duration_frames
                        end
                        real_w = real_w or c.canvas_width
                        real_h = real_h or c.canvas_height
                        break
                    end
                end
            else
                local src_path = src.path or src.key
                for _, a in ipairs((state.nle and state.nle.assets) or {}) do
                    if a.path == src_path then
                        if (not real_fps or real_fps <= 0) and a.fps and a.fps > 0 then real_fps = a.fps end
                        if (not real_frames or real_frames <= 0) and a.duration_frames and a.duration_frames > 0 then real_frames = a.duration_frames end
                        real_w = real_w or a.width
                        real_h = real_h or a.height
                        break
                    end
                end
            end
            if not real_fps or real_fps <= 0 then
                real_fps = (state.nle and state.nle.fps and state.nle.fps > 0) and state.nle.fps or 30.0
            end
            local in_f = math.max(0, math.floor(payload.in_f or 0))
            local is_img = (src.is_image == true)
            local fallback_dur = math.max(1, math.floor(((state.prefs and state.prefs.editor and state.prefs.editor.default_still_seconds) or 5.0) * real_fps + 0.5))
            local src_total_f = (real_frames and real_frames > 0) and math.floor(real_frames) or fallback_dur
            local out_f = math.max(in_f + 1, math.floor(payload.out_f or src_total_f))
            if not is_img and src.kind ~= "comp" and src_total_f > in_f then
                out_f = math.min(src_total_f, out_f)
            else
                src_total_f = math.max(src_total_f, out_f)
            end
            local clip
            if src.kind == "comp" then
                clip = {
                    id = 0, name = src.name or "Composition", path = "",
                    is_image = false, clip_kind = "composition",
                    source_comp_id = src.comp_id,
                    source_width = real_w or (state.nle and state.nle.width or 1920),
                    source_height = real_h or (state.nle and state.nle.height or 1080),
                    source_fps = real_fps, source_frames = src_total_f,
                    timeline_start = ph, in_frame = in_f, out_frame = out_f,
                    speed = 1.0, opacity = 1.0, blend_mode = "Normal", effects = {},
                }
            else
                clip = {
                    id = 0, name = src.name or "Clip", path = src.path or src.key,
                    is_image = is_img, clip_kind = "media",
                    source_width = real_w or (state.nle and state.nle.width or 1920),
                    source_height = real_h or (state.nle and state.nle.height or 1080),
                    source_fps = real_fps, source_frames = src_total_f,
                    timeline_start = ph, in_frame = in_f, out_frame = out_f,
                    speed = 1.0, opacity = 1.0, blend_mode = "Normal", effects = {},
                }
            end
            dispatch("nle.command", { op = payload.op or "insert", track_id = tr.id, frame = ph, clip = clip })
        end
    elseif action == "scope.select_master" then
        KTimeline.selected_scope = "master"
        state.selected_fx_id = nil

    -- Undo / Redo
    elseif action == "edit.undo" then
        local lbl = state.bridge:undo()
        if lbl ~= "" then refresh_state(false); notify("Undo: " .. lbl) end
    elseif action == "edit.redo" then
        local lbl = state.bridge:redo()
        if lbl ~= "" then refresh_state(false); notify("Redo: " .. lbl) end

    -- Playback & View
    elseif action == "playback.toggle_cache" then
        state.auto_cache = not state.auto_cache
        state.buffering_play = false
        if not state.auto_cache and state.bridge then
            state.bridge:clear_preview_cache()
            state.status = state.bridge:get_status() or state.status
        end
        notify(state.auto_cache and "RAM Preview Cache: ON" or "RAM Preview Cache: OFF")
    elseif action == "playback.toggle" then
        if state.buffering_play then
            state.buffering_play = false
            state.playing = false
        elseif state.playing then
            state.playing = false
        else
            state.shuttle_speed = 1.0
            local loop_on = (state.workspace_tab == "motion") or (state.nle and state.nle.loop_work_area == true)
            local total = (state.workspace_tab == "motion" and (state.status and state.status.active_comp_frames or 150)) or (state.status and state.status.nle_total_frames or 150)
            if state.status and not loop_on and (state.status.current_frame or 0) >= math.max(1, total) - 1 then
                state.bridge:seek_video_frame(0)
                state.status = state.bridge:get_status() or state.status
            end
            -- Auto-buffer high-res Video preview before playing when real-time frame cost exceeds target FPS budget
            local fps = (state.status and state.status.nle_fps) or 30
            local frame_budget_ms = 1000.0 / math.max(1.0, fps)
            local cached_n = (state.status and state.status.cached_frame_count) or 0
            local cache_mb = (state.status and state.status.cache_bytes_mb) or 0
            local budget_mb = (state.status and state.status.cache_budget_mb) or 320
            local wi = (state.nle and state.nle.work_in) or 0
            local wo = (state.nle and state.nle.work_out) or 0
            local use_wa = (state.nle and state.nle.loop_work_area == true) and (wo > wi)
            local span_n = use_wa and (wo - wi) or math.max(1, total)
            local slow_hi_res = state.auto_cache
                and state.workspace_tab == "video"
                and (state.preview_max_width or 960) >= 960
                and state.status and state.status.is_video
                and ((state.status.last_render_ms or 0) > frame_budget_ms * 1.15)
                and (cached_n < span_n)
                and (cache_mb < budget_mb - 12.0)
            if slow_hi_res then
                state.buffering_play = true
                state.playing = false
            else
                state.playing = true
            end
        end
    elseif action == "playback.seek" then
        local f = math.max(0, math.floor(tonumber(payload) or 0))
        state.bridge:seek_video_frame(f)
        refresh_state(true)
        if not state.playing and state.workspace_tab == "video" then
            local fps = (state.status and state.status.nle_fps) or (state.nle and state.nle.fps) or 30
            AudioEngine.scrub_frame(state.bridge, f, fps, state.prefs and state.prefs.audio)
        end
    elseif action == "view.fit" then
        ImageWS.reset_view()
    elseif action == "view.zoom_100" then
        ImageWS.fit_mode = false; ImageWS.zoom = 1.0; ImageWS.pan_x = 0; ImageWS.pan_y = 0
    elseif action == "view.compare" then
        ImageWS.compare_mode = not ImageWS.compare_mode
    elseif action == "view.scopes" then
        ImageWS.show_scopes = not ImageWS.show_scopes
        VideoWS.show_scopes = not VideoWS.show_scopes
    elseif action == "ui.open_effects_tab" then
        -- UX-01: Only switch the CURRENT workspace's left_tab (never clobber the inactive workspace!)
        if state.workspace_tab == "video" then
            VideoWS.left_tab = "effects"
        elseif state.workspace_tab == "image" then
            ImageWS.left_tab = "effects"
        end
    elseif action == "ui.notify" and payload then
        notify(tostring(payload), false)
    elseif action == "ui.notify_ok" and payload then
        notify(tostring(payload), false)
    elseif action == "ui.notify_err" and payload then
        notify(tostring(payload), true)
    elseif action == "palette.open" then
        Actions.open_command_palette()
    elseif action == "help.user_manual" then
        local function open_html_manual()
            local is_win = (love.system.getOS() == "Windows")
            local src = love.filesystem.getSource() or ""
            local is_fused = love.filesystem.isFused and love.filesystem.isFused()
            local in_flatpak = src:sub(1, 5) == "/app/"
            local target_path = nil

            -- On native non-fused Linux/macOS/Windows checkouts, prefer direct disk path if readable
            if not is_fused and not in_flatpak then
                local candidates = {
                    src .. "/docs/user-manual.html",
                    src .. "/../docs/user-manual.html",
                }
                for _, cand in ipairs(candidates) do
                    local f = io.open(cand, "rb")
                    if f then
                        f:close()
                        target_path = cand
                        break
                    end
                end
            end

            -- Inside fused Windows .exe or Flatpak sandbox (or fallback), extract bundled HTML into save dir
            if not target_path then
                local html_data = love.filesystem.read("docs/user-manual.html")
                if html_data and #html_data > 0 then
                    love.filesystem.write("user-manual.html", html_data)
                    target_path = love.filesystem.getSaveDirectory() .. "/user-manual.html"
                end
            end

            if not target_path then
                return false, "Bundled user-manual.html not found"
            end

            local norm = target_path:gsub("\\", "/")
            local encoded = norm:gsub(" ", "%%20")
            local url = is_win and ("file:///" .. encoded) or ("file://" .. encoded)
            local ok = love.system.openURL(url)
            if not ok and not is_win then
                -- Fallback for desktop Linux setups where openURL needs xdg-open directly
                os.execute(string.format("xdg-open %q >/dev/null 2>&1 &", target_path))
                ok = true
            end
            return ok, target_path
        end
        local ok, info = open_html_manual()
        if ok then
            notify("Opened User Manual in browser")
        else
            notify("Failed to open User Manual: " .. tostring(info), true)
        end
    elseif action == "help.load_sample" then
        state.bridge:load_test_pattern(960, 640)
        ImageWS.selected_layer_id = nil
        ImageWS.reset_view()
        refresh_state(false)
        switch_workspace("image", true)
        notify("Loaded Studio Sample Pattern")

    -- Automatic Compiled-Release Updater
    elseif action == "updater.open" then
        if state.bridge and state.bridge.updater_command then
            local r = state.bridge:updater_command({ op = "status" })
            if r and r.status then state.updater = r.status end
        end
        state.updater_modal_open = true
    elseif action == "updater.close" then
        state.updater_modal_open = false
    elseif action == "updater.check" then
        if state.bridge and state.bridge.updater_command then
            local opts = type(payload) == "table" and payload or {}
            local silent = opts.silent == true
            state.updater_manual_check = not silent
            local r = state.bridge:updater_command({
                op = "check",
                silent = silent,
                include_prerelease = opts.include_prerelease,
            })
            if r and r.status then state.updater = r.status end
            if not silent then notify("Checking GitHub Releases for updates…") end
        end
    elseif action == "updater.install" then
        if state.bridge and state.bridge.updater_command then
            local r = state.bridge:updater_command({ op = "install" })
            if r and r.status then state.updater = r.status end
            if r and r.ok then
                notify("Downloading and verifying compiled update…")
            else
                notify(tostring(r and r.error or "Failed to start update install"), true)
            end
        end
    elseif action == "updater.dismiss" then
        if state.bridge and state.bridge.updater_command then
            local r = state.bridge:updater_command({ op = "dismiss" })
            if r and r.status then state.updater = r.status end
        end
        state.updater_modal_open = false
    elseif action == "updater.open_release" then
        local url = state.updater and state.updater.release_url
        if url and url ~= "" and love.system and love.system.openURL then
            love.system.openURL(url)
        end

    -- Preferences (PREF-01: never mutates open project!)
    elseif action == "prefs.open" then
        if state.bridge and state.bridge.get_gpu_info then
            local gi = state.bridge:get_gpu_info()
            local want_gpu = not (state.prefs and state.prefs.gpu and state.prefs.gpu.render_backend == "software")
            if want_gpu and gi and gi.active_backend ~= "gpu" and state.bridge.rescan_gpu then
                gi = state.bridge:rescan_gpu()
            end
            state.gpu_info = gi
        end
        AudioEngine.rescan()
        if state.prefs and state.prefs.audio then
            AudioEngine.configure(state.prefs.audio, false)
        end
        state.audio_info = AudioEngine.get_info()
        if state.bridge and state.bridge.get_cache_stats then
            state.cache_stats = state.bridge:get_cache_stats()
        end
        PrefsDialog.show(state.prefs, type(payload) == "string" and payload or nil)
    elseif action == "prefs.rescan_audio" then
        AudioEngine.rescan()
        if type(payload) == "table" then
            AudioEngine.configure(payload, true)
        end
        state.audio_info = AudioEngine.get_info()
        notify(string.format("Audio (%s): %d output device(s) found", tostring(state.audio_info.active_driver or "none"), #(state.audio_info.output_devices or {})))
    elseif action == "prefs.preview_audio" and type(payload) == "table" then
        local ok = AudioEngine.configure(payload, true)
        state.audio_info = AudioEngine.get_info()
        if ok then
            notify("Audio switched -> " .. tostring(state.audio_info.active_device))
        else
            notify("Audio error: " .. tostring(state.audio_info.last_error or "failed"), true)
        end
    elseif action == "prefs.test_audio" then
        local ap = (type(payload) == "table") and payload or (state.prefs and state.prefs.audio) or {}
        local ok, msg = AudioEngine.play_test_tone(state.bridge, ap)
        state.audio_info = AudioEngine.get_info()
        notify(msg or (ok and "Playing test tone" or "Audio test failed"), not ok)
    elseif action == "prefs.purge_cache" then
        local which = tostring(payload or "ram")
        local r = state.bridge and state.bridge:purge_caches(which)
        if state.bridge and state.bridge.get_cache_stats then
            state.cache_stats = state.bridge:get_cache_stats()
        end
        if state.bridge then state.status = state.bridge:get_status() or state.status end
        local mb = ((r and tonumber(r.freed_bytes)) or 0) / (1024 * 1024)
        notify(string.format("Purged %s cache (freed %.1f MB)", which:upper(), mb))
    elseif action == "prefs.export_json" then
        local outp, err = Dialogs.save_file("Export Preferences JSON", "ditherall_preferences.json", "JSON", "*.json")
        if err then
            notify(err, true)
        elseif outp and state.bridge then
            local r = state.bridge:export_preferences_to(outp)
            if r and r.ok then notify("Exported preferences -> " .. outp)
            else notify("Export failed: " .. tostring(r and r.error or "unknown"), true) end
        end
    elseif action == "prefs.import_json" then
        local inp, err = Dialogs.open_file("Import Preferences JSON", "JSON", "*.json")
        if err then
            notify(err, true)
        elseif inp and state.bridge then
            local r = state.bridge:import_preferences_from(inp)
            if r and r.ok and r.prefs then
                apply_prefs_live(r.prefs)
                if PrefsDialog.open then PrefsDialog.show(r.prefs, PrefsDialog.category) end
                notify("Imported preferences from " .. (inp:match("([^/]+)$") or inp))
            else
                notify("Import failed: " .. tostring(r and r.error or "unknown"), true)
            end
        end
    elseif action == "prefs.rescan_gpu" then
        if state.bridge and state.bridge.rescan_gpu then
            state.gpu_info = state.bridge:rescan_gpu()
            if state.gpu_info and state.gpu_info.active_backend == "gpu" then
                notify("GPU active: " .. tostring(state.gpu_info.active_adapter) .. " (" .. tostring(state.gpu_info.active_api) .. ")")
            else
                notify("GPU scan: " .. tostring(state.gpu_info and state.gpu_info.diagnostics or "CPU fallback"), true)
            end
        end
    elseif action == "prefs.save" and payload then
        local prev_be = state.prefs and state.prefs.gpu and state.prefs.gpu.render_backend
        local prev_ad = state.prefs and state.prefs.gpu and state.prefs.gpu.gpu_adapter
        local res = state.bridge:set_preferences(payload)
        if res and res.ok then
            apply_prefs_live(res.prefs)
            local new_be = res.prefs and res.prefs.gpu and res.prefs.gpu.render_backend
            local new_ad = res.prefs and res.prefs.gpu and res.prefs.gpu.gpu_adapter
            if prev_be ~= new_be or prev_ad ~= new_ad then
                if state.bridge and state.bridge.clear_preview_cache then state.bridge:clear_preview_cache() end
                state.bridge:render()
            end
            notify("Preferences saved")
        else
            notify("Preferences save error: " .. tostring(res and res.error), true)
        end
    elseif action == "prefs.reset_category" then
        local res = state.bridge:reset_preferences_category(payload or "all")
        if res and res.ok then
            apply_prefs_live(res.prefs)
            PrefsDialog.show(res.prefs, PrefsDialog.category)
            notify("Restored defaults for " .. tostring(payload))
        end

    -- Unified Deliver / Export Screen (THE ONLY Export entrypoint!)
    elseif action == "delivery.open" then
        if state.prefs and state.prefs.export then
            if state.prefs.export.default_image_format and state.prefs.export.default_image_format ~= "" then
                Deliver.img_fmt = state.prefs.export.default_image_format
            end
            if state.prefs.export.default_video_profile and state.prefs.export.default_video_profile ~= "" then
                local vp = state.prefs.export.default_video_profile
                if vp == "gif_loop" or vp == "webp_loop" then
                    Deliver.loop_profile = vp
                else
                    Deliver.vid_profile = vp
                end
            end
        end
        local active_pc = nil
        if state.workspace_tab == "video" and KTimeline.get_active_precomp and state.nle then
            local _, pc = KTimeline.get_active_precomp(state.nle)
            active_pc = pc
        end
        if active_pc and active_pc.id then
            Deliver.open_precomp(active_pc.id)
        else
            Deliver.show(state)
        end
    elseif action == "delivery.open_precomp" then
        Deliver.open_precomp(payload)
        refresh_state(true)
    elseif action == "delivery.export_image" and payload then
        local ext = (payload.format == "jpeg" and "jpg") or (payload.format or "png")
        local def = ((state.status and state.status.title) or "export") .. "." .. ext
        local path, err = Dialogs.save_file("Export Still Image", def, ext:upper() .. " Image", "*." .. ext)
        if err then
            UI.show_error_dialog("Export Failed", err, { retry_action = "delivery.export_image", retry_payload = payload })
        elseif path then
            payload.output_path = path
            local res = state.bridge:export_image_spec(payload)
            if res and res.ok then
                Deliver.last_export_msg = string.format("Exported %dx%d %s (%d KB) -> %s", res.width or 0, res.height or 0, (res.format or ext):upper(), math.floor((res.bytes or 0) / 1024), path)
                notify("Exported " .. (path:match("([^/]+)$") or path))
            else
                local emsg = tostring(res and res.error or "Failed to export image.")
                Deliver.last_export_msg = "Error: " .. emsg
                UI.show_error_dialog("Export Failed", emsg, { retry_action = "delivery.export_image", retry_payload = payload })
            end
        end
    elseif action == "delivery.enqueue_video" and payload then
        local ext_map = {
            gif_loop = "gif",
            webp_loop = "webp",
            webm_vp9_alpha = "webm",
            prores_4444_alpha = "mov",
            ffv1_alpha_mkv = "mkv",
            png_sequence = "png",
            pixel_perfect_master_ffv1 = "mkv",
            audio_wav_only = "wav",
        }
        local ext = ext_map[payload.profile] or "mp4"
        local def = ((state.status and state.status.title) or "render") .. "." .. ext
        local path, err = Dialogs.save_file("Choose Export Output File", def, ext:upper() .. " File", "*." .. ext)
        if err then
            UI.show_error_dialog("Export Failed", err, { retry_action = "delivery.enqueue_video", retry_payload = payload })
        elseif path then
            payload.output_path = path
            if payload.hardware_encoder == nil and state.prefs and state.prefs.export and state.prefs.export.hardware_encoder then
                payload.hardware_encoder = state.prefs.export.hardware_encoder
            end
            local jid = state.bridge:enqueue_export(payload)
            if jid and jid > 0 then
                Deliver.selected_job_id = jid
                refresh_state(true)
                Deliver.last_export_msg = "Queued Job #" .. tostring(jid) .. " -> " .. (path:match("([^/]+)$") or path)
                notify("Added render job #" .. tostring(jid) .. " to queue")
            else
                UI.show_error_dialog("Export Failed", "Failed to enqueue render job for '" .. tostring(path) .. "'.", { retry_action = "delivery.enqueue_video", retry_payload = payload })
            end
        end
    elseif action == "delivery.enqueue_precomps" and type(payload) == "table" and type(payload.items) == "table" and #payload.items > 0 then
        local ext_map = {
            gif_loop = "gif",
            webp_loop = "webp",
            webm_vp9_alpha = "webm",
            prores_4444_alpha = "mov",
            ffv1_alpha_mkv = "mkv",
            png_sequence = "png",
            pixel_perfect_master_ffv1 = "mkv",
            audio_wav_only = "wav",
        }
        local ext = ext_map[payload.profile] or "mp4"
        local is_png_seq = (payload.profile == "png_sequence")
        local hw_enc = payload.hardware_encoder
        if hw_enc == nil and state.prefs and state.prefs.export and state.prefs.export.hardware_encoder then
            hw_enc = state.prefs.export.hardware_encoder
        end
        local function sanitize_stem(name, id)
            local s = tostring(name or ""):gsub("[^%w%-%_]+", "_"):gsub("^_+", ""):gsub("_+$", "")
            if s == "" then s = "precomp_" .. tostring(id or 0) end
            return s
        end

        if #payload.items == 1 and not payload.batch then
            local it = payload.items[1]
            local stem = sanitize_stem(it.name, it.id)
            local path, err
            if is_png_seq then
                local dir, derr = Dialogs.select_directory("Choose Output Folder for Pre-Comp PNG Sequence")
                err = derr
                if dir and dir ~= "" then
                    path = dir:gsub("/+$", "") .. "/" .. stem .. "_png"
                end
            else
                path, err = Dialogs.save_file("Export Isolated Pre-Comp", stem .. "." .. ext, ext:upper() .. " File", "*." .. ext)
            end
            if err then
                UI.show_error_dialog("Export Failed", err, { retry_action = "delivery.enqueue_precomps", retry_payload = payload })
            elseif path then
                local jid = state.bridge:enqueue_export({
                    source_mode = "precomp",
                    precomp_clip_id = it.id,
                    label = it.name or stem,
                    output_path = path,
                    profile = payload.profile or "web_h264",
                    width = payload.width or 0,
                    height = payload.height or 0,
                    fit_mode = payload.fit_mode or "fit",
                    sampling = payload.sampling or "smooth",
                    crf = payload.crf or 18,
                    start_frame = it.start_frame or 0,
                    end_frame = it.end_frame or 0,
                    fps = payload.fps or 0,
                    keep_audio = payload.keep_audio == true,
                    hardware_encoder = hw_enc,
                    transparent_background = payload.transparent_background == true,
                })
                if jid and jid > 0 then
                    Deliver.selected_job_id = jid
                    refresh_state(true)
                    Deliver.last_export_msg = "Queued Pre-Comp Job #" .. tostring(jid) .. " -> " .. (path:match("([^/]+)$") or path)
                    notify("Queued isolated Pre-Comp '" .. tostring(it.name or stem) .. "' (#" .. tostring(jid) .. ")")
                else
                    UI.show_error_dialog("Export Failed", "Failed to enqueue Pre-Comp render job for '" .. tostring(path) .. "'.", { retry_action = "delivery.enqueue_precomps", retry_payload = payload })
                end
            end
        else
            local dir, err = Dialogs.select_directory("Select Output Folder for Batch Pre-Comp Export")
            if err then
                UI.show_error_dialog("Batch Export Failed", err, { retry_action = "delivery.enqueue_precomps", retry_payload = payload })
            elseif dir and dir ~= "" then
                local clean_dir = dir:gsub("/+$", "")
                local used_names = {}
                local queued_ids = {}
                local failed_names = {}
                for _, it in ipairs(payload.items) do
                    local base = sanitize_stem(it.name, it.id)
                    local key = base:lower()
                    local n = (used_names[key] or 0) + 1
                    used_names[key] = n
                    local unique_stem = (n == 1) and base or (base .. "_" .. tostring(n))
                    local out_path = is_png_seq
                        and (clean_dir .. "/" .. unique_stem .. "_png")
                        or  (clean_dir .. "/" .. unique_stem .. "." .. ext)
                    local jid = state.bridge:enqueue_export({
                        source_mode = "precomp",
                        precomp_clip_id = it.id,
                        label = it.name or unique_stem,
                        output_path = out_path,
                        profile = payload.profile or "web_h264",
                        width = payload.width or 0,
                        height = payload.height or 0,
                        fit_mode = payload.fit_mode or "fit",
                        sampling = payload.sampling or "smooth",
                        crf = payload.crf or 18,
                        start_frame = it.start_frame or 0,
                        end_frame = it.end_frame or 0,
                        fps = payload.fps or 0,
                        keep_audio = payload.keep_audio == true,
                        hardware_encoder = hw_enc,
                        transparent_background = payload.transparent_background == true,
                    })
                    if jid and jid > 0 then
                        queued_ids[#queued_ids + 1] = jid
                    else
                        failed_names[#failed_names + 1] = tostring(it.name or unique_stem)
                    end
                end
                if #queued_ids > 0 then
                    Deliver.selected_job_id = queued_ids[#queued_ids]
                    refresh_state(true)
                    Deliver.last_export_msg = string.format("Batch-queued %d isolated Pre-Comp job(s) -> %s", #queued_ids, clean_dir)
                    notify(string.format("Queued %d isolated Pre-Comp render job(s)!", #queued_ids))
                end
                if #failed_names > 0 then
                    UI.show_error_dialog("Batch Export Partial Failure", "Could not queue: " .. table.concat(failed_names, ", "))
                end
            end
        end
    elseif action == "delivery.retry_job" and type(payload) == "table" then
        local req = {
            source_mode = payload.source_mode or ((payload.profile == "gif_loop" or payload.profile == "webp_loop") and "loop" or "sequence"),
            precomp_clip_id = payload.precomp_clip_id,
            label = payload.label,
            profile = payload.profile or "web_h264",
            output_path = payload.output_path,
            width = payload.width or 0,
            height = payload.height or 0,
            fit_mode = payload.fit_mode or Deliver.fit_mode or "fit",
            sampling = payload.sampling or Deliver.sampling or "smooth",
            start_frame = payload.start_frame or 0,
            end_frame = payload.end_frame or 150,
            fps = payload.fps or (select(3, resolve_sequence_fps_parts())),
            crf = Deliver.crf or 18,
            keep_audio = (payload.source_mode == "precomp") and (Deliver.precomp_keep_audio == true) or (Deliver.keep_audio ~= false),
            hardware_encoder = state.prefs and state.prefs.export and state.prefs.export.hardware_encoder or "auto",
        }
        if not req.output_path or req.output_path == "" then
            dispatch("delivery.enqueue_video", req)
        else
            local jid = state.bridge:enqueue_export(req)
            if jid and jid > 0 then
                Deliver.selected_job_id = jid
                refresh_state(true)
                Deliver.last_export_msg = "Retried as Job #" .. tostring(jid)
                notify("Re-queued render job as #" .. tostring(jid))
            else
                UI.show_error_dialog("Retry Failed", "Unable to re-queue render job for '" .. tostring(req.output_path) .. "'.")
            end
        end
    elseif action == "delivery.cancel_job" and payload then
        state.bridge:cancel_export_job(payload)
        refresh_state(true)
    elseif action == "delivery.clear_queue" then
        state.bridge:clear_finished_exports()
        refresh_state(true)
    elseif action == "labs.open" then
        local devs = state.bridge and state.bridge:labs_command({ cmd = "live_list_devices" })
        if devs and devs.ok and devs.capture_devices then
            local names = {}
            for _, d in ipairs(devs.capture_devices) do
                names[#names + 1] = d.id or d.name
            end
            state.labs.capture_devices = names
        end
        Labs.show(type(payload) == "string" and payload or nil)
    elseif action:sub(1, 5) == "labs." and state.bridge and state.bridge.labs_command then
        local sub = action:sub(6)
        local req = { cmd = sub }
        if type(payload) == "table" then
            for k, v in pairs(payload) do req[k] = v end
        end
        if sub == "brush_config" then
            state.labs.brush = payload
            state.labs.status = "Brush: " .. tostring(payload and payload.mode or "effect")
        elseif sub == "brush_set_mode" then
            state.labs.brush = state.labs.brush or {}
            if type(payload) == "table" then
                if payload.mode ~= nil then state.labs.brush.mode = payload.mode end
                if payload.enabled ~= nil then state.labs.brush.enabled = payload.enabled == true end
                if payload.radius ~= nil then state.labs.brush.radius = payload.radius end
                if payload.opacity ~= nil then state.labs.brush.opacity = payload.opacity end
            elseif type(payload) == "string" then
                state.labs.brush.mode = payload
            end
            state.labs.status = "Brush mode: " .. tostring(state.labs.brush.mode or "effect")
            local res = state.bridge:labs_command(req)
            if res and res.ok and res.rendered then
                state.status = state.bridge:get_status() or state.status
            end
        else
            if sub == "osc_learn_toggle" or sub == "auto_record_toggle" then
                if req.effect_id == nil and state.selected_fx_id then req.effect_id = state.selected_fx_id end
                if req.param == nil then
                    local p_path = (state.selected_anim_prop and state.selected_anim_prop.path) or "intensity"
                    req.param = p_path:gsub("^param%.", "")
                end
                if sub == "auto_record_toggle" then
                    state.labs.auto_fx_id = req.effect_id
                    state.labs.auto_param = req.param
                end
            end
            local res = state.bridge:labs_command(req)
            if res and res.ok then
                if res.cues then state.labs.cues = res.cues end
                if res.strokes ~= nil then state.labs.brush_strokes = res.strokes end
                if sub == "auto_record_toggle" then state.labs.auto_armed = (res.armed == true) end
                if sub == "auto_bake" then
                    state.labs.auto_armed = false
                    state.nle = state.bridge:get_nle() or state.nle
                end
                if sub == "live_capture_toggle" then state.labs.capture_active = (res.active == true) end
                if sub == "osc_toggle" then state.labs.osc_active = (res.running == true) end
                if sub == "osc_learn_toggle" then state.labs.osc_learn = (res.learn_active == true) end
                if sub == "cue_go" or sub == "cue_next" or sub == "cue_prev" then
                    state.labs.cue_transitioning = (res.transitioning == true)
                    if res.active_idx ~= nil then state.labs.cue_active_idx = res.active_idx end
                    state.nle = state.bridge:get_nle() or state.nle
                end
                if res.sync_nle then
                    state.nle = state.bridge:get_nle() or state.nle
                end
                state.labs.status = "OK: " .. sub
                if res.rendered then
                    state.status = state.bridge:get_status() or state.status
                end
            else
                if sub == "live_capture_toggle" then state.labs.capture_active = false end
                if sub == "osc_toggle" then state.labs.osc_active = false end
                local emsg = tostring(res and res.error or "command failed")
                state.labs.status = "Error: " .. emsg
                notify("Labs " .. sub .. ": " .. emsg, true)
            end
        end
    end
end

function love.load(args)
    love.window.setMode(1440, 860, { resizable = true, minwidth = 1024, minheight = 640, vsync = 1 })
    UI.init(1.0)
    state.bridge = Bridge.new()
    state.catalog = state.bridge:get_catalog() or {}
    state.prefs = state.bridge:get_preferences() or {}
    apply_prefs_live(state.prefs)

    local pr_reply = state.bridge:get_presets_v2()
    state.presets_v2 = (pr_reply and pr_reply.presets) or {}
    state.motion_presets = state.bridge:get_motion_presets(150, 1) or {}

    refresh_state(false)
    refresh_home_lists()

    -- Silent background check for compiled updates on startup (honors Preferences -> General -> Software Updates)
    if state.bridge and state.bridge.updater_command then
        local auto_upd = not (state.prefs and state.prefs.general and state.prefs.general.auto_check_updates == false)
        if auto_upd then
            local r = state.bridge:updater_command({ op = "check", silent = true })
            if r and r.status then state.updater = r.status end
        else
            local r = state.bridge:updater_command({ op = "status" })
            if r and r.status then state.updater = r.status end
        end
    end

    -- Optional CLI file open (`ditherall file.dith` or `ditherall photo.jpg`)
    local arg_path = nil
    for _, a in ipairs(args or {}) do
        if type(a) == "string" and a ~= "" and not a:match("^%-") and a ~= "." then
            arg_path = a; break
        end
    end
    if arg_path then
        if Dialogs.is_project_path(arg_path) then
            do_open_project_path(arg_path)
        elseif Dialogs.is_video_path(arg_path) then
            if state.bridge:load_video(arg_path, state.preview_max_width) then refresh_state(false); switch_workspace("video") end
        elseif Dialogs.is_image_path(arg_path) then
            if state.bridge:load_image(arg_path) then refresh_state(false); switch_workspace("image") end
        end
    else
        -- Honor user startup preference cleanly (default: Welcome / Home screen with zero demo sphere!)
        local st_mode = (state.prefs and state.prefs.general and state.prefs.general.startup) or "welcome"
        if st_mode == "blank_image" then
            dispatch("project.create_template", { template = "blank" })
        elseif st_mode == "last_project" and state.recent_projects[1] and not state.recent_projects[1].missing then
            do_open_project_path(state.recent_projects[1].path)
        else
            state.workspace_tab = "home"
        end
    end
end

function love.update(dt)
    if state.toast_timer > 0 then
        state.toast_timer = math.max(0, state.toast_timer - dt)
        if state.toast_timer == 0 then state.toast_msg = nil end
    end

    -- Poll background Auto-Updater status cleanly while active (silent unless manual check / install finished)
    if state.bridge and state.bridge.updater_command and state.updater then
        local ph = state.updater.phase
        if ph == "checking" or ph == "downloading" or ph == "verifying" or ph == "installing" then
            state.updater_poll_accum = (state.updater_poll_accum or 0) + dt
            if state.updater_poll_accum >= 0.45 then
                state.updater_poll_accum = 0
                local r = state.bridge:updater_command({ op = "status" })
                if r and r.status then
                    local prev_ph = state.updater_last_phase
                    state.updater = r.status
                    local cur_ph = r.status.phase
                    state.updater_last_phase = cur_ph
                    if cur_ph ~= prev_ph then
                        if cur_ph == "installed_restart_required" then
                            notify("Update v" .. tostring(r.status.latest_version or "") .. " installed! Restart Ditherall to use it.")
                        elseif cur_ph == "error" and (state.updater_manual_check or prev_ph == "downloading" or prev_ph == "verifying" or prev_ph == "installing") then
                            notify(tostring(r.status.message or "Update failed"), true)
                            state.updater_manual_check = false
                        elseif cur_ph == "up_to_date" and state.updater_manual_check then
                            notify(tostring(r.status.message or "Up to date"))
                            state.updater_manual_check = false
                        elseif cur_ph == "available" and state.updater_manual_check then
                            notify("Update available: v" .. tostring(r.status.latest_version or ""))
                            state.updater_manual_check = false
                        end
                    end
                end
            end
        end
    end

    -- Active RAM Preview Frame Cache: buffers ahead in Video mode when idle (configurable edit cooldown) or auto-buffering
    local idle_for_cache = state.buffering_play or ((love.timer.getTime() - (state.last_edit_time or 0)) >= (state.cache_idle_delay or 0.45))
    if state.auto_cache and idle_for_cache and state.bridge and state.workspace_tab == "video" and state.status and state.status.is_video
        and not state.playing and UI.active_id == nil and not KTimeline.drag
    then
        local wi = (state.nle and state.nle.work_in) or 0
        local wo = (state.nle and state.nle.work_out) or 0
        local total = math.max(1, state.status.nle_total_frames or 1)
        local use_wa = (state.nle and state.nle.loop_work_area == true) and (wo > wi)
        local lo = use_wa and wi or 0
        local hi = use_wa and math.min(total, wo) or total
        local did_cache = state.bridge:cache_next_frame(lo, hi)
        if did_cache then
            state.status = state.bridge:get_status() or state.status
        elseif state.buffering_play then
            -- Range cached (or RAM cap filled): immediately launch full-FPS playback!
            state.buffering_play = false
            state.play_accum = 0.0
            state.playing = true
        end
    elseif state.buffering_play then
        state.buffering_play = false
    end

    -- Playback loop for Video & Motion workspaces
    if state.playing and (state.workspace_tab == "video" or state.workspace_tab == "motion") and state.status then
        local fps = (state.workspace_tab == "motion" and (state.status.active_comp_fps or 30)) or (state.status.nle_fps or 30)
        local total = (state.workspace_tab == "motion" and (state.status.active_comp_frames or 150)) or (state.status.nle_total_frames or 150)
        local spd = math.abs(state.shuttle_speed or 1.0)
        local dir = (state.shuttle_speed or 1.0) >= 0 and 1 or -1
        state.play_accum = state.play_accum + dt * fps * spd
        local step = math.floor(state.play_accum)
        if step >= 1 then
            state.play_accum = state.play_accum - step
            local cur = state.status.current_frame or 0
            local wi = (state.nle and state.nle.work_in) or 0
            local wo = (state.nle and state.nle.work_out) or 0
            local loop_on = (state.workspace_tab == "motion") or (state.nle and state.nle.loop_work_area == true)
            local use_wa = (state.workspace_tab ~= "motion") and (state.nle and state.nle.loop_work_area == true) and (wo > wi)
            local lo = use_wa and wi or 0
            local hi = use_wa and wo or math.max(1, total)
            local nxt = cur + dir * step
            if loop_on then
                if nxt >= hi then nxt = lo elseif nxt < lo then nxt = hi - 1 end
            else
                if nxt >= hi then
                    nxt = hi - 1
                    state.playing = false
                elseif nxt < lo then
                    nxt = lo
                    state.playing = false
                end
            end
            state.bridge:seek_video_frame(nxt)
            -- Lightweight playback status refresh (zero missing-media scan, zero queue poll, zero window-title churn!)
            state.status = state.bridge:get_status() or state.status
        end
    end

    -- Real-time multi-track audio engine synced to Video playhead!
    local cur_play_f = (state.status and state.status.current_frame) or 0
    local cur_play_fps = (state.status and state.status.nle_fps) or (state.nle and state.nle.fps) or 30
    AudioEngine.update(
        dt,
        state.bridge,
        state.playing and (state.workspace_tab == "video"),
        cur_play_f,
        cur_play_fps,
        state.shuttle_speed or 1.0,
        state.prefs and state.prefs.audio
    )
    if PrefsDialog.open then
        state.audio_info = AudioEngine.get_info()
    end

    -- Poll snapshot render queue ONLY when at least one job is active or queued (zero idle JSON churn!)
    local has_active_job = false
    for _, j in ipairs(state.export_queue or {}) do
        if j.status == "queued" or j.status == "running" then has_active_job = true; break end
    end
    if has_active_job then
        state.queue_poll_timer = state.queue_poll_timer + dt
        if state.queue_poll_timer >= 0.35 then
            state.queue_poll_timer = 0
            if state.bridge then
                state.export_queue = state.bridge:get_export_queue() or {}
                local still_active = false
                local any_done = false
                for _, j in ipairs(state.export_queue) do
                    if j.status == "queued" or j.status == "running" then still_active = true
                    elseif j.status == "done" then any_done = true end
                end
                if not still_active and any_done and state.prefs and state.prefs.export and state.prefs.export.play_finish_chime ~= false then
                    AudioEngine.play_chime(state.bridge, state.prefs.audio)
                end
            end
        end
    else
        state.queue_poll_timer = 0
    end

    -- Poll active opt-in Studio Labs live services ONLY when explicitly enabled (A58 zero idle overhead!)
    if state.bridge and state.labs then
        if state.labs.capture_active then
            local r = state.bridge:labs_command({ cmd = "live_capture_poll" })
            if r then
                if r.connected == false and r.active == false then
                    state.labs.capture_active = false
                end
                if r.rendered then state.status = state.bridge:get_status() or state.status end
            end
        end
        if state.labs.osc_active then
            local r = state.bridge:labs_command({ cmd = "osc_poll" })
            if r then
                if r.learn_active ~= nil then state.labs.osc_learn = (r.learn_active == true) end
                if r.rendered then
                    state.nle = state.bridge:get_nle() or state.nle
                    state.status = state.bridge:get_status() or state.status
                end
            end
        end
        if state.labs.cue_transitioning then
            local r = state.bridge:labs_command({ cmd = "cue_tick", dt = dt })
            if r then
                state.labs.cue_transitioning = (r.transitioning == true)
                if r.rendered then
                    if not state.labs.cue_transitioning then
                        state.nle = state.bridge:get_nle() or state.nle
                    end
                    state.status = state.bridge:get_status() or state.status
                end
            end
        end
    end

    -- Automatic crash recovery snapshots (REC-01: interval OR idle checkpoint, never overwriting manual saves!)
    local rprefs = state.prefs and state.prefs.recovery
    if rprefs and rprefs.autosave_enabled ~= false and state.status and state.status.dirty and state.status.has_user_media then
        state.autosave_timer = state.autosave_timer + dt
        local cur_rev = state.status.state_revision or 0
        local idle_ready = (cur_rev ~= state.last_autosave_rev) and ((love.timer.getTime() - state.last_edit_time) >= (rprefs.idle_checkpoint_seconds or 15))
        local interval_ready = (cur_rev ~= state.last_autosave_rev) and (state.autosave_timer >= (rprefs.interval_seconds or 180))
        if idle_ready or interval_ready then
            state.autosave_timer = 0
            state.last_autosave_rev = cur_rev
            local ws = (state.workspace_tab == "home") and (state.last_editor_tab or "image") or state.workspace_tab
            state.bridge:write_autosave_snapshot(ws)
        end
    end
end

function love.draw()
    UI.begin_frame()
    local s = UI.ui_scale or 1.0
    local W, H = UI.logical_dimensions()
    love.graphics.push()
    if math.abs(s - 1.0) > 1e-3 then
        love.graphics.scale(s, s)
    end
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", 0, 0, W, H)

    -- Topmost Modal & Popover Input Stack Isolation (UX-38, UX-45, FU-08)
    -- Only the SINGLE topmost active layer receives live pointer events; lower layers draw passively!
    local err_open     = UI.is_error_modal_open()
    local mod_pop_open = ModulationPopover.is_open()
    local pop_open     = Popovers.is_open()
    local pal_open     = Actions.palette_open
    local menu_open    = (Actions.open_menu ~= nil)
    local mod_open     = Modals.is_blocking()
    local upd_open     = (state.updater_modal_open == true)
    local prefs_open   = PrefsDialog.open
    local del_open     = Deliver.open
    local labs_open    = Labs.open
    local top_layer = err_open and "error"
        or (mod_pop_open and "mod_popover")
        or (pop_open and "popover")
        or (pal_open and "palette")
        or (menu_open and "menu")
        or (upd_open and "updater")
        or (mod_open and "modals")
        or (prefs_open and "prefs")
        or (labs_open and "labs")
        or (del_open and "deliver")
        or "workspace"

    local saved_p, saved_d, saved_r = UI.pressed, UI.down, UI.released
    local saved_rp, saved_rd, saved_rr = UI.r_pressed, UI.r_down, UI.r_released
    local function set_pointer_live(live)
        if live then
            UI.pressed, UI.down, UI.released = saved_p, saved_d, saved_r
            UI.r_pressed, UI.r_down, UI.r_released = saved_rp, saved_rd, saved_rr
        else
            UI.pressed, UI.down, UI.released = false, false, false
            UI.r_pressed, UI.r_down, UI.r_released = false, false, false
        end
    end

    -- 1. Global Top Menu Bar + Workspace Switcher + ONE Unified [Export...] CTA
    set_pointer_live(top_layer == "workspace" or top_layer == "menu")
    local top_h = Actions.draw_topbar(W, state, dispatch)

    -- 2. Active Workspace Body (FULL HEIGHT — ZERO sticky bottom footer!)
    set_pointer_live(top_layer == "workspace")
    local body_y = top_h
    local body_h = H - top_h
    if state.workspace_tab == "home" then
        Welcome.draw(0, body_y, W, body_h, state, dispatch)
    elseif state.workspace_tab == "image" then
        ImageWS.draw(0, body_y, W, body_h, state, dispatch)
    elseif state.workspace_tab == "video" then
        VideoWS.draw(0, body_y, W, body_h, state, dispatch)
    elseif state.workspace_tab == "preset_lab" then
        PresetLab.draw(0, body_y, W, body_h, state.bridge, state.catalog, {
            notify = notify,
            find_effect_schema = find_schema,
            get_active_stack = function()
                local t = active_fx_target()
                return (t and t.valid and t.effects) or {}
            end,
            get_fx_target = function()
                local t = active_fx_target()
                return { ok = t and t.valid == true, label = (t and (t.breadcrumb or t.warning)) or "No Target" }
            end,
            get_preview_context = function()
                local snap = state.preset_target_snapshot
                return {
                    workspace = (snap and snap.workspace) or state.last_editor_tab or "image",
                    frame = (state.status and state.status.current_frame) or 0,
                    source_name = (state.status and state.status.source_path) or "",
                    state_rev = (state.status and state.status.state_revision) or 0,
                }
            end,
            apply_preset_record = function(rec, mode)
                dispatch("preset.apply_v2", { preset = rec, mode = mode or "append" })
            end,
        })
    end

    -- 3. Topmost Modal & Popover Stack: Deliver -> PrefsDialog -> Modals -> Actions -> Popovers -> Error Dialog -> Tooltip
    set_pointer_live(top_layer == "deliver")
    Deliver.draw(W, H, state, dispatch)

    set_pointer_live(top_layer == "labs")
    Labs.draw(W, H, state, dispatch)

    set_pointer_live(top_layer == "prefs")
    PrefsDialog.draw(W, H, state, dispatch)

    set_pointer_live(top_layer == "modals")
    Modals.draw(W, H, state, dispatch)

    -- Software Updater Modal (dark monospace archival card, opened from top-bar Update CTA or Preferences)
    if state.updater_modal_open then
        set_pointer_live(top_layer == "updater")
        UI.set_color(0, 0, 0, 0.65)
        love.graphics.rectangle("fill", 0, 0, W, H)
        local mw = math.min(540, W - 40)
        local mh = math.min(420, H - 60)
        local mx = math.floor((W - mw) * 0.5)
        local my = math.floor((H - mh) * 0.5)
        UI.set_color(UI.theme.panel)
        love.graphics.rectangle("fill", mx, my, mw, mh)
        UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_strong)

        local upd = state.updater or {}
        local ph = tostring(upd.phase or "idle")
        local pad = 16
        local cx, cy, cw = mx + pad, my + pad, mw - pad * 2
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.accent or UI.theme.text)
        local title_txt = (ph == "installed_restart_required")
            and ("UPDATE INSTALLED — v" .. tostring(upd.latest_version or ""))
            or (upd.update_available and ("SOFTWARE UPDATE AVAILABLE — v" .. tostring(upd.latest_version or "")) or "SOFTWARE UPDATES")
        love.graphics.print(UI.truncate(UI.fonts.sm, title_txt, cw - 30), cx, cy)
        if UI.button("upd_modal_x", "×", mx + mw - 32, my + 10, 22, 22, { ghost = true, font = UI.fonts.sm, align = "center" }) then
            dispatch("updater.close")
        end
        cy = cy + 24
        UI.dotted_hline(cx, cy, cw)
        cy = cy + 12

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(string.format("Current: v%s   →   Latest: %s   ·   Method: %s",
            tostring(upd.current_version or "3.2.0"),
            (upd.latest_version and upd.latest_version ~= "") and ("v" .. tostring(upd.latest_version)) or "—",
            tostring(upd.install_method or "auto")), cx, cy)
        cy = cy + 18
        if upd.asset_name and upd.asset_name ~= "" then
            local mb = (tonumber(upd.asset_size) or 0) / (1024 * 1024)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, string.format("Package: %s (%.1f MB) · SHA-256 verified", tostring(upd.asset_name), mb), cw), cx, cy)
            cy = cy + 18
        end

        local status_col = (ph == "error") and UI.theme.danger or ((ph == "installed_restart_required") and UI.theme.accent or UI.theme.text)
        UI.set_color(status_col)
        love.graphics.printf(tostring(upd.message or "Ready."), cx, cy, cw)
        cy = cy + 32

        if ph == "downloading" or ph == "verifying" or ph == "installing" then
            local prog = math.max(0, math.min(1, tonumber(upd.progress) or 0))
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", cx, cy, cw, 10)
            UI.set_color(UI.theme.accent)
            love.graphics.rectangle("fill", cx, cy, math.floor(cw * prog), 10)
            UI.solid_rect_outline(cx, cy, cw, 10, UI.theme.border_dotted)
            cy = cy + 18
        end

        -- Release notes box
        local notes_h = math.max(90, (my + mh - 56) - cy)
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", cx, cy, cw, notes_h)
        UI.solid_rect_outline(cx, cy, cw, notes_h, UI.theme.border_dotted)
        local notes = (upd.release_notes and upd.release_notes ~= "") and tostring(upd.release_notes) or "Release notes will appear here when a GitHub Release is found."
        love.graphics.setScissor(cx + 6, cy + 6, math.max(10, cw - 12), math.max(10, notes_h - 12))
        UI.set_color(UI.theme.text_dim)
        love.graphics.printf(notes, cx + 8, cy + 8, math.max(20, cw - 16))
        love.graphics.setScissor()

        -- Bottom action buttons
        local by = my + mh - 40
        local busy = (ph == "checking" or ph == "downloading" or ph == "verifying" or ph == "installing")
        if upd.update_available and ph ~= "installed_restart_required" then
            if UI.button("upd_modal_inst", busy and "Installing…" or "Download & Install", cx, by, 160, 26, { primary = true, font = UI.fonts.xs, align = "center", disabled = busy }) then
                dispatch("updater.install")
            end
        else
            if UI.button("upd_modal_chk", busy and "Checking…" or "Check Again", cx, by, 120, 26, { font = UI.fonts.xs, align = "center", disabled = busy }) then
                dispatch("updater.check", { silent = false })
            end
        end
        if upd.release_url and upd.release_url ~= "" then
            if UI.button("upd_modal_web", "Release Notes ↗", cx + 170, by, 120, 26, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("updater.open_release")
            end
        end
        if upd.update_available and ph ~= "installed_restart_required" then
            if UI.button("upd_modal_dis", "Hide from Topbar", mx + mw - 210, by, 118, 26, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("updater.dismiss")
            end
        end
        if UI.button("upd_modal_cl", "Close", mx + mw - 84, by, 68, 26, { font = UI.fonts.xs, align = "center" }) then
            dispatch("updater.close")
        end
    end

    set_pointer_live(top_layer == "palette" or top_layer == "menu")
    Actions.draw_overlays(W, H, state, dispatch)

    set_pointer_live(top_layer == "popover")
    Popovers.draw(W, H, state, dispatch)

    set_pointer_live(top_layer == "mod_popover")
    ModulationPopover.draw(W, H, state, dispatch)

    -- 4. Optional Render Performance HUD (`playback.show_perf_hud` preference — ENG-T25)
    if state.prefs and state.prefs.playback and state.prefs.playback.show_perf_hud then
        local st = state.status or {}
        local hud = string.format("FPS:%d · %.1fms · %dx%d · cap:%dpx · rev:%d",
            love.timer.getFPS(),
            st.last_render_ms or 0,
            st.out_w or 0,
            st.out_h or 0,
            state.preview_max_width or 960,
            st.rendered_revision or 0
        )
        love.graphics.setFont(UI.fonts.xs)
        local hw = math.min(W - 20, UI.fonts.xs:getWidth(hud) + 14)
        local hx, hy = 8, H - 26
        UI.set_color(UI.theme.bg, 0.86)
        love.graphics.rectangle("fill", hx, hy, hw, 20)
        UI.solid_rect_outline(hx, hy, hw, 20, UI.theme.accent or UI.theme.border_dotted)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, hud, hw - 10), hx + 6, hy + 3)
    end

    -- 5. Subtle Non-Blocking Toast Banner (Top-Center below topbar, multi-line safe)
    if state.toast_msg then
        local msg = tostring(state.toast_msg)
        local f_t = UI.fonts.xs
        love.graphics.setFont(f_t)
        local max_tw = math.min(460, math.max(140, W - 40))
        local _, lines = f_t:getWrap(msg, math.max(40, max_tw - 20))
        local n_lines = math.max(1, math.min(3, #lines))
        local widest = 0
        for i = 1, n_lines do
            local lw_i = f_t:getWidth(lines[i] or "")
            if lw_i > widest then widest = lw_i end
        end
        local tw = math.min(max_tw, math.max(120, widest + 24))
        local line_h = f_t:getHeight() + 2
        local th = math.max(26, n_lines * line_h + 10)
        local modal_up = (Deliver.open or PrefsDialog.open or Labs.open or Modals.is_blocking())
        local tx = math.floor((W - tw) * 0.5)
        local ty = modal_up and (H - th - 8) or (top_h + 8)
        UI.set_color(state.toast_err and UI.theme.danger_bg or UI.theme.surface_active)
        love.graphics.rectangle("fill", tx, ty, tw, th)
        UI.solid_rect_outline(tx, ty, tw, th, state.toast_err and UI.theme.danger or (UI.theme.accent or UI.theme.border_solid))
        UI.push_clip(tx + 1, ty + 1, math.max(1, tw - 2), math.max(1, th - 2))
        UI.set_color(state.toast_err and UI.theme.danger or UI.theme.text)
        local draw_y = ty + math.floor((th - n_lines * line_h) * 0.5) + 1
        for i = 1, n_lines do
            local line_txt = lines[i] or ""
            if i == 3 and #lines > 3 then
                line_txt = UI.truncate(f_t, line_txt .. "…", math.max(20, tw - 20))
            end
            love.graphics.print(line_txt, tx + 10, draw_y + (i - 1) * line_h)
        end
        UI.pop_clip()
    end

    -- 6. Copyable Modal Error Dialog (FU-08 / FU-T21 — always above popovers & modals!)
    set_pointer_live(top_layer == "error")
    UI.draw_error_dialog(W, H, dispatch)

    -- Restore pointer state before end_frame
    set_pointer_live(true)

    -- 7. Hover Tooltip Overlay (honors `general.show_tips` & `UI.tooltip_delay` — ENG-T25)
    UI.draw_tooltip(W, H)

    love.graphics.pop()
    UI.end_frame()

    -- Optional env-gated live GUI QA screenshot & .dith verification driver (dormant in normal use)
    local qa_dir = os.getenv("DITHERALL_EM_GUI_QA_DIR") or os.getenv("UNDITHERED_EM_GUI_QA_DIR")
    if qa_dir and qa_dir ~= "" then
        state._em_qa_step = (state._em_qa_step or 0) + 1
        local stp = state._em_qa_step
        local function cap(fname)
            local target_path = qa_dir .. "/" .. fname
            love.graphics.captureScreenshot(function(img_data)
                local ok_e, fdata = pcall(function() return img_data:encode("png") end)
                if ok_e and fdata then
                    local f = io.open(target_path, "wb")
                    if f then
                        f:write(fdata:getString())
                        f:close()
                    end
                end
            end)
        end
        if stp == 2 then
            switch_workspace("image", true)
            if Library and Library.set_tab then pcall(Library.set_tab, "presets") end
        elseif stp == 5 then
            dispatch("em.create_composition", { preset_id = "electronic_material.spectral_orb.v1", open_in_video = false, add_to_video = true })
        elseif stp == 9 then
            cap("gui_01_image_em_inspector_f165.png")
        elseif stp == 12 then
            switch_workspace("video", true)
            state.bridge:seek_video_frame(15)
            state.current_frame = 15
            refresh_state(false)
        elseif stp == 16 then
            cap("gui_02_video_overload_f015.png")
        elseif stp == 19 then
            state.bridge:seek_video_frame(165)
            state.current_frame = 165
            refresh_state(false)
        elseif stp == 23 then
            cap("gui_03_video_sustained_f165.png")
        elseif stp == 26 then
            state.bridge:seek_video_frame(573)
            state.current_frame = 573
            refresh_state(false)
        elseif stp == 30 then
            cap("gui_04_video_collapse_f573.png")
        elseif stp == 33 then
            local dith_out = os.getenv("DITHERALL_EM_GUI_QA_DITH") or os.getenv("UNDITHERED_EM_GUI_QA_DITH")
            if dith_out and dith_out ~= "" then
                state.bridge:save_project_dith(dith_out, "video")
            end
            love.event.quit(0)
        end
    end
end

function love.mousepressed(x, y, button)
    if button == 1 or button == 2 then
        UI.on_mousepressed(x, y, button)
    end
end

function love.mousereleased(x, y, button)
    if button == 1 then
        state.drag_undo_pushed = false
        if state.drag_proxy_active and state.bridge then
            state.drag_proxy_active = false
            state.bridge:set_interactive_drag(false)
            state.bridge:render()
            refresh_state(false)
        end
    end
    if button == 1 or button == 2 then
        UI.on_mousereleased(x, y, button)
    end
end

function love.wheelmoved(dx, dy)
    -- UX-38 / UX-45: Route strictly via z-ordered visible scroll registry (modal/popover regions win automatically!)
    if UI.dispatch_wheel(dx, dy) then return end
    if UI.is_error_modal_open() or ModulationPopover.is_open() or Popovers.is_open() or Actions.palette_open
        or Deliver.open or Labs.open or PrefsDialog.open or Modals.is_blocking()
    then
        return
    end
    if state.workspace_tab == "image" then
        ImageWS.on_wheel(dx, dy)
    elseif state.workspace_tab == "video" then
        VideoWS.on_wheel(dx, dy)
    end
end

function love.textinput(t)
    if UI.is_error_modal_open() then return end
    if UI.handle_numeric_text(t) then return end
    if ModulationPopover.handle_text(t) then return end
    if Popovers.handle_text(t) then return end
    if SchemaInsp.handle_text and SchemaInsp.handle_text(t) then return end
    if Actions.handle_palette_text(t) then return end
    if PrefsDialog.handle_text(t) then return end
    if Labs.handle_text(t) then return end
    if Modals.handle_text(t) then return end
    if Deliver.open or Modals.is_blocking() then return end
    if Welcome.handle_text(t) then return end
    if ImageWS.handle_text and ImageWS.handle_text(t) then return end
    if VideoWS.handle_text and VideoWS.handle_text(t) then return end
    if Library.handle_text(t) then return end
    if MotionWS.handle_text(t) then return end
    if PresetLab.handle_text and PresetLab.handle_text(t) then return end
    if UI.focused_input_id == "layer_text_edit" then
        local tgt = active_fx_target()
        if tgt and tgt.layer and not tgt.layer.locked and tgt.layer.content and tgt.layer.content.type == "text" then
            tgt.layer.content.text = UI.text_edit_insert("layer_text_edit", tgt.layer.content.text or "", t)
            commit_nle_live(nil)
        end
    elseif UI.focused_input_id == "clip_text_edit" then
        local tgt = active_fx_target()
        if tgt and tgt.clip and tgt.clip.clip_kind == "text" then
            local nt = UI.text_edit_insert("clip_text_edit", tgt.clip.text or "", t)
            tgt.clip.text = nt
            tgt.clip.name = (nt ~= "" and nt:sub(1, 24)) or "Text"
            commit_nle_live(nil)
        end
    elseif UI.focused_input_id == "fx_str_edit" and Inspector._active_str_edit then
        local ed = Inspector._active_str_edit
        if ed.fx and ed.key then
            ed.fx.string_params = ed.fx.string_params or {}
            ed.fx.string_params[ed.key] = UI.text_edit_insert("fx_str_edit", ed.fx.string_params[ed.key] or "", t)
            commit_nle_live(nil)
        end
    elseif UI.focused_input_id and SchemaInsp._text_inputs and SchemaInsp._text_inputs[UI.focused_input_id] then
        local ed = SchemaInsp._text_inputs[UI.focused_input_id]
        if ed and ed.layer and ed.key then
            ed.layer.string_params = ed.layer.string_params or {}
            local cur = ed.layer.string_params[ed.key]
            if cur == nil then cur = ed.default or "" end
            ed.layer.string_params[ed.key] = UI.text_edit_insert(UI.focused_input_id, tostring(cur), t)
            commit_nle_live(nil)
        end
    else
        local gh, gmut = GlitchInspector.handle_text(t)
        if gh and gmut then commit_nle_live(nil) end
    end
end

function love.keypressed(key)
    UI.on_keypressed(key)
    local ctrl = love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl")
    local shift = love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")
    local alt = love.keyboard.isDown("lalt") or love.keyboard.isDown("ralt")

    -- Strict Topmost Modal / Popover / Numeric / Text Focus Gate (UX-38, UX-41, UX-42, UX-44, FU-08)
    if UI.handle_error_dialog_key(key) then return end
    if UI.handle_numeric_key(key) then return end
    if ModulationPopover.handle_key(key) then return end
    if Popovers.handle_key(key) then return end
    if SchemaInsp.handle_key and SchemaInsp.handle_key(key) then return end
    if Actions.handle_palette_key(key, dispatch) then return end
    if Modals.is_blocking() then
        if Modals.handle_key(key, dispatch) then return end
        if key == "escape" then
            Modals.dirty_guard = nil
            Modals.relink_open = false
            Modals.stage_open = false
        end
        return
    end
    if PrefsDialog.handle_key(key, state.prefs) then return end
    if Labs.handle_key(key) then return end
    if Deliver.open then
        if key == "escape" then Deliver.close() end
        return
    end
    if ctrl and shift and key == "l" then
        dispatch("labs.open")
        return
    end
    if Welcome.handle_key(key) then return end
    if ImageWS.handle_key and ImageWS.handle_key(key) then return end
    if VideoWS.handle_key and VideoWS.handle_key(key) then return end
    if Library.handle_key(key) then return end
    if MotionWS.handle_key(key) then return end
    if PresetLab.handle_key and PresetLab.handle_key(key) then return end

    if UI.focused_input_id == "fx_str_edit" then
        local ed = Inspector._active_str_edit
        if ed and ed.fx and ed.key then
            ed.fx.string_params = ed.fx.string_params or {}
            local cur = ed.fx.string_params[ed.key] or ""
            local nt, _, submitted, cancelled = UI.text_edit_key("fx_str_edit", cur, key)
            if nt ~= cur then
                ed.fx.string_params[ed.key] = nt
                commit_nle_live(nil)
            end
            if submitted or cancelled then
                UI.focused_input_id = nil
            end
        elseif key == "escape" or key == "return" then
            UI.focused_input_id = nil
        end
        return
    elseif UI.focused_input_id and SchemaInsp._text_inputs and SchemaInsp._text_inputs[UI.focused_input_id] then
        local ed = SchemaInsp._text_inputs[UI.focused_input_id]
        if ed and ed.layer and ed.key then
            ed.layer.string_params = ed.layer.string_params or {}
            local cur = ed.layer.string_params[ed.key]
            if cur == nil then cur = ed.default or "" end
            local nt, _, submitted, cancelled = UI.text_edit_key(UI.focused_input_id, tostring(cur), key)
            if nt ~= tostring(cur) then
                ed.layer.string_params[ed.key] = nt
                commit_nle_live(nil)
            end
            if submitted or cancelled then
                UI.focused_input_id = nil
            end
        elseif key == "escape" or key == "return" then
            UI.focused_input_id = nil
        end
        return
    else
        local gh, gmut = GlitchInspector.handle_key(key)
        if gh then
            if gmut then commit_nle_live(nil) end
            return
        end
    end

    if UI.focused_input_id == "layer_text_edit" then
        local tgt = active_fx_target()
        if tgt and tgt.layer and not tgt.layer.locked and tgt.layer.content and tgt.layer.content.type == "text" then
            local cur = tgt.layer.content.text or ""
            local nt, _, submitted, cancelled = UI.text_edit_key("layer_text_edit", cur, key)
            if nt ~= cur then
                tgt.layer.content.text = nt
                commit_nle_live(nil)
            end
            if submitted or cancelled then
                UI.focused_input_id = nil
            end
        elseif key == "escape" or key == "return" then
            UI.focused_input_id = nil
        end
        return
    elseif UI.focused_input_id == "clip_text_edit" then
        local tgt = active_fx_target()
        if tgt and tgt.clip and tgt.clip.clip_kind == "text" then
            local cur = tgt.clip.text or ""
            local nt, _, submitted, cancelled = UI.text_edit_key("clip_text_edit", cur, key)
            if nt ~= cur then
                tgt.clip.text = nt
                tgt.clip.name = (nt ~= "" and nt:sub(1, 24)) or "Text"
                commit_nle_live(nil)
            end
            if submitted or cancelled then
                UI.focused_input_id = nil
            end
        elseif key == "escape" or key == "return" then
            UI.focused_input_id = nil
        end
        return
    elseif UI.focused_input_id and SchemaInsp._text_inputs and SchemaInsp._text_inputs[UI.focused_input_id] then
        local ed = SchemaInsp._text_inputs[UI.focused_input_id]
        if ed and ed.layer and ed.key then
            ed.layer.string_params = ed.layer.string_params or {}
            local cur = ed.layer.string_params[ed.key]
            if cur == nil then cur = ed.default or "" end
            local nt, _, submitted, cancelled = UI.text_edit_key(UI.focused_input_id, tostring(cur), key)
            if nt ~= tostring(cur) then
                ed.layer.string_params[ed.key] = nt
                commit_nle_live(nil)
            end
            if submitted or cancelled then
                UI.focused_input_id = nil
            end
        elseif key == "escape" or key == "return" then
            UI.focused_input_id = nil
        end
        return
    end

    -- NEVER fire global, timeline, or destructive shortcuts while ANY text input is focused (UX-41!)
    if UI.focused_input_id ~= nil then
        if key == "escape" then UI.focused_input_id = nil end
        return
    end

    -- Custom user keybindings from Preferences > Shortcuts & Input
    local custom_kb = state.prefs and state.prefs.shortcuts and state.prefs.shortcuts.custom_bindings
    if type(custom_kb) == "table" and next(custom_kb) ~= nil then
        local cparts = {}
        if ctrl then cparts[#cparts + 1] = "ctrl" end
        if shift then cparts[#cparts + 1] = "shift" end
        if alt then cparts[#cparts + 1] = "alt" end
        cparts[#cparts + 1] = tostring(key):lower()
        local pressed_combo = table.concat(cparts, "+")
        local custom_map = {
            ["playback.toggle"]        = function() dispatch("playback.toggle") end,
            ["playback.shuttle_rev"]   = function() dispatch("playback.shuttle", -1) end,
            ["playback.shuttle_stop"]  = function() dispatch("playback.shuttle", 0) end,
            ["playback.shuttle_fwd"]   = function() dispatch("playback.shuttle", 1) end,
            ["playback.step_prev"]     = function() dispatch("playback.step", -1) end,
            ["playback.step_next"]     = function() dispatch("playback.step", 1) end,
            ["timeline.tool_select"]   = function() KTimeline.tool = "select" end,
            ["timeline.tool_razor"]    = function() KTimeline.tool = "razor" end,
            ["timeline.split"]         = function() dispatch("nle.split") end,
            ["timeline.mark_in"]       = function() dispatch("nle.mark_in") end,
            ["timeline.mark_out"]      = function() dispatch("nle.mark_out") end,
            ["timeline.add_marker"]    = function() dispatch("nle.add_marker") end,
            ["timeline.duplicate"]     = function() dispatch("nle.duplicate_selected") end,
            ["timeline.precompose"]    = function() dispatch("layer.precompose") end,
            ["timeline.toggle_enable"] = function() dispatch("nle.toggle_enable") end,
            ["keyframes.easy_ease"]    = function() if MotionWS.apply_easy_ease then MotionWS.apply_easy_ease(state, dispatch) end end,
            ["edit.undo"]              = function() dispatch("edit.undo") end,
            ["edit.redo"]              = function() dispatch("edit.redo") end,
            ["project.save"]           = function() dispatch("project.save") end,
            ["delivery.open"]          = function() dispatch("delivery.open") end,
            ["palette.open"]           = function() Actions.open_command_palette() end,
            ["prefs.open"]             = function() dispatch("prefs.open") end,
            ["view.fit"]               = function() dispatch("view.fit") end,
            ["view.actual"]            = function() dispatch("view.zoom_100") end,
            ["view.compare"]           = function() dispatch("view.compare") end,
        }
        for act_id, bound_combo in pairs(custom_kb) do
            if bound_combo == pressed_combo and custom_map[act_id] then
                custom_map[act_id]()
                return
            end
        end
    end

    -- Global shortcuts
    if ctrl and key == "k" then Actions.open_command_palette(); return end
    if ctrl and key == "," then dispatch("prefs.open"); return end
    if ctrl and key == "e" then dispatch("delivery.open"); return end
    if ctrl and shift and key == "s" then dispatch("project.save_as"); return end
    if ctrl and key == "s" then dispatch("project.save"); return end
    if ctrl and shift and key == "o" then dispatch("media.open_image"); return end
    if ctrl and key == "o" then dispatch("project.open"); return end
    if ctrl and key == "i" then dispatch("media.import_video"); return end
    if ctrl and key == "n" then dispatch("project.new"); return end
    if ctrl and key == "w" then dispatch("project.close"); return end
    if ctrl and shift and key == "c" then dispatch("layer.precompose"); return end
    if ctrl and not shift and key == "d" and state.workspace_tab == "video" then dispatch("nle.duplicate_selected"); return end
    if ctrl and shift and key == "d" and state.workspace_tab == "video" then dispatch("nle.split"); return end
    if ctrl and not shift and not alt and key == "c" and state.workspace_tab == "video" then dispatch("nle.copy_clips"); return end
    if ctrl and not shift and not alt and key == "x" and state.workspace_tab == "video" then dispatch("nle.cut_clips"); return end
    if ctrl and not shift and not alt and key == "v" and state.workspace_tab == "video" then dispatch("nle.paste_clips"); return end
    if ctrl and not shift and not alt and key == "a" and state.workspace_tab == "video" then dispatch("nle.select_all"); return end
    if ctrl and alt and key == "f" and state.workspace_tab == "video" then dispatch("nle.fit_to_comp"); return end
    if shift and not ctrl and not alt and key == "e" and state.workspace_tab == "video" then dispatch("nle.toggle_enable"); return end
    if key == "f9" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        if MotionWS.apply_easy_ease and MotionWS.apply_easy_ease(state, dispatch) then
            notify("Applied Easy Ease (F9)")
        end
        return
    end
    if alt and not ctrl and (key == "left" or key == "right") and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        if MotionWS.jump_keyframe then
            MotionWS.jump_keyframe(state, dispatch, key == "left" and -1 or 1)
        end
        return
    end
    if state.workspace_tab == "video" and not ctrl and (key == "[" or key == "]") then
        local side = (key == "[") and "in" or "out"
        dispatch(alt and "nle.trim_to_playhead" or "nle.move_to_playhead", side)
        return
    end
    if state.workspace_tab == "video" and not ctrl and not alt and key == "m" then
        dispatch("nle.add_marker")
        return
    end
    if state.workspace_tab == "video" and not ctrl and not alt and not shift and (key == "t" or key == "p" or key == "r" or key == "a") then
        local sec_map = { t = "opacity", p = "position", r = "rotation", a = "anchor" }
        Inspector.tab = "props"
        Inspector._reveal_section = sec_map[key]
        return
    end
    if state.workspace_tab == "video" and shift and not ctrl and not alt and (key == "left" or key == "right" or key == "up" or key == "down") then
        local active_tracks = (KTimeline.get_active_tracks and KTimeline.get_active_tracks(state.nle)) or (state.nle and state.nle.tracks or {})
        local sel_set = {}
        for _, cid in ipairs(KTimeline.get_selected_clip_ids()) do sel_set[cid] = true end
        local step = 0.01
        local dx = (key == "left" and -step) or (key == "right" and step) or 0
        local dy = (key == "up" and -step) or (key == "down" and step) or 0
        local moved = false
        for _, tr in ipairs(active_tracks) do
            for _, cl in ipairs(tr.clips or {}) do
                if sel_set[cl.id] and cl.clip_kind ~= "adjustment" then
                    cl.pos_x = (cl.pos_x or 0) + dx
                    cl.pos_y = (cl.pos_y or 0) + dy
                    moved = true
                end
            end
        end
        if moved then commit_nle_live("Nudge Clip Position"); return end
    end
    if (ctrl and shift and key == "z") or (ctrl and key == "y") then dispatch("edit.redo"); return end
    if ctrl and key == "z" then dispatch("edit.undo"); return end

    if alt and key == "1" then dispatch("workspace.image"); return end
    if alt and key == "2" then dispatch("workspace.video"); return end
    if alt and key == "3" then dispatch("workspace.video_anim"); return end
    if alt and key == "4" then dispatch("workspace.preset_lab"); return end

    if key == "escape" then
        Actions.open_menu = nil
        KTimeline.cancel_drag()
        ImageWS.cancel_drag(state, dispatch)
        return
    end

    -- Editorial & Motion Workspace Shortcuts (honors `shortcuts.profile`: default | kdenlive | after_effects — ENG-T25!)
    local sc_prof = (state.prefs and state.prefs.shortcuts and state.prefs.shortcuts.profile) or "default"
    if key == "space" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        dispatch("playback.toggle")
    elseif key == "j" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        state.playing = true; state.shuttle_speed = -1.0
    elseif key == "k" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        if state.playing or VideoWS.bottom_tab == "timeline" then
            state.playing = false; state.shuttle_speed = 0.0
        elseif state.selected_anim_prop then
            dispatch("anim.toggle_keyframe")
        else
            state.playing = false; state.shuttle_speed = 0.0
        end
    elseif key == "k" and state.workspace_tab == "image" and state.selected_anim_prop then
        dispatch("anim.toggle_keyframe")
    elseif key == "l" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        state.playing = true; state.shuttle_speed = 1.0
    elseif key == "left" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        dispatch("playback.seek", math.max(0, (state.status and state.status.current_frame or 0) - 1))
    elseif key == "right" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        dispatch("playback.seek", (state.status and state.status.current_frame or 0) + 1)
    elseif key == "f1" then
        dispatch("help.user_manual")
    elseif key == "home" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        dispatch("playback.seek", 0)
    elseif key == "end" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        local tf = math.max(1, (state.status and state.status.nle_total_frames) or 1)
        dispatch("playback.seek", tf - 1)
    elseif sc_prof == "after_effects" and ctrl and shift and key == "d" and state.workspace_tab == "video" then
        dispatch("nle.split")
    elseif sc_prof == "kdenlive" and shift and key == "r" and state.workspace_tab == "video" then
        dispatch("nle.split")
    elseif sc_prof == "kdenlive" and key == "s" and state.workspace_tab == "video" then
        KTimeline.tool = "select"
    elseif key == "v" then
        KTimeline.tool = "select"; ImageWS.tool = "select"
    elseif key == "x" or (sc_prof == "default" and key == "c") then
        if state.workspace_tab == "video" then KTimeline.tool = "razor" end
    elseif key == "s" and state.workspace_tab == "video" and sc_prof == "default" then
        dispatch("nle.split")
    elseif ((sc_prof == "after_effects" and key == "b") or (sc_prof ~= "after_effects" and key == "i")) and state.workspace_tab == "video" and state.nle then
        local cf = (state.status and state.status.current_frame) or 0
        state.nle.work_in = cf
        if (state.nle.work_out or 0) <= cf then state.nle.work_out = cf + 30 end
        commit_nle_live("Set Work Area In")
    elseif ((sc_prof == "after_effects" and key == "n") or (sc_prof ~= "after_effects" and key == "o")) and state.workspace_tab == "video" and state.nle then
        local cf = (state.status and state.status.current_frame) or 0
        state.nle.work_out = math.max((state.nle.work_in or 0) + 1, cf)
        commit_nle_live("Set Work Area Out")
    elseif key == "u" then
        -- UX-41: Toggle MotionWS.only_animated cleanly
        MotionWS.only_animated = not MotionWS.only_animated
        if state.workspace_tab == "video" and VideoWS.bottom_tab == "timeline" then
            VideoWS.bottom_tab = "keyframes"
        end
        notify(MotionWS.only_animated and "Animated properties only (U)" or "Showing all properties (U)")
    elseif key == "0" and state.workspace_tab == "image" then
        dispatch("view.fit")
    elseif key == "1" and state.workspace_tab == "image" then
        dispatch("view.zoom_100")
    elseif key == "\\" and state.workspace_tab == "image" then
        dispatch("view.compare")
    end
end

function love.filedropped(file)
    local path = file:getFilename()
    if not path or path == "" then return end
    if Dialogs.is_project_path(path) then
        dispatch("project.open_path", path)
        return
    end

    local is_vid = Dialogs.is_video_path(path)
    local is_img = Dialogs.is_image_path(path)
    local is_aud = Dialogs.is_audio_path(path)
    if not (is_vid or is_img or is_aud) then return end

    local mx, my = love.mouse.getPosition()
    local br = VideoWS._bin_dock_rect
    local over_video_bin = (state.workspace_tab == "video")
        and (VideoWS.left_tab == "bin")
        and br
        and (mx >= br.x and mx <= br.x + br.w and my >= br.y and my <= br.y + br.h)

    -- Dropping any media onto the Video Project Bin imports into the active project's Bin (never opens a new project!)
    if over_video_bin then
        local res = state.bridge:composition_command({ op = "import_bin_asset", path = path })
        if res and res.ok then
            refresh_state(false)
            local fname = path:match("([^/\\]+)$") or path
            record_cross_tab_asset(fname, path, is_vid and "video" or (is_aud and "audio" or "media"), (state.status and state.status.title) or "Project Bin", (state.status and state.status.active_comp_id) or "")
            notify("Added to Project Bin: " .. fname)
        else
            UI.show_error_dialog("Import Failed", tostring(res and res.error or ("Failed to import asset into Project Bin: " .. path)))
        end
        return
    end

    if is_aud then
        local ph = (state.workspace_tab == "video" and state.status and state.status.current_frame) or 0
        local res = dispatch("nle.command", { op = "add_media_path", track_id = 0, frame = ph, path = path })
        if res and res.ok then
            switch_workspace("video", true)
            notify("Added audio clip: " .. (path:match("([^/\\]+)$") or path))
        else
            UI.show_error_dialog("Audio Import Failed", tostring((res and res.message) or ("Failed to import audio: " .. path)))
        end
        return
    end

    if is_vid then
        local _, active_pc = (KTimeline.get_active_precomp and state.nle and state.workspace_tab == "video") and KTimeline.get_active_precomp(state.nle) or nil, nil
        if KTimeline.get_active_precomp and state.nle and state.workspace_tab == "video" then
            _, active_pc = KTimeline.get_active_precomp(state.nle)
        end
        if active_pc then
            dispatch("nle.append_clip_path", path)
            notify("Added " .. (path:match("([^/\\]+)$") or path) .. " to Pre-Comp")
            return
        end
        local has_clips = false
        for _, tr in ipairs((state.nle and state.nle.tracks) or {}) do
            if tr.clips and #tr.clips > 0 then has_clips = true; break end
        end
        local keep_active_project = has_clips or (state.workspace_tab == "video" and state.status and state.status.has_user_media)
        local ok_add
        local drop_ti = math.max(1, math.min(math.max(1, #((state.nle and state.nle.tracks) or {})), KTimeline.selected_track_idx or 1))
        local drop_tr = state.nle and state.nle.tracks and state.nle.tracks[drop_ti]
        if drop_tr and drop_tr.locked then drop_ti = 1; drop_tr = state.nle.tracks[1] end
        if keep_active_project then
            local end_f = 0
            for _, cl in ipairs((drop_tr and drop_tr.clips) or {}) do
                local e = (cl.timeline_start or 0) + math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
                if e > end_f then end_f = e end
            end
            ok_add = state.bridge:nle_add_clip(math.max(0, drop_ti - 1), path, end_f) > 0
        else
            ok_add = state.bridge:load_video(path, state.preview_max_width)
        end
        if ok_add then
            refresh_state(false)
            local dst_tr = state.nle and state.nle.tracks and (state.nle.tracks[drop_ti] or state.nle.tracks[1])
            if dst_tr and dst_tr.clips and #dst_tr.clips > 0 then
                KTimeline.selected_clip_id = dst_tr.clips[#dst_tr.clips].id
                KTimeline.selected_track_idx = drop_ti
                KTimeline.selected_scope = "clip"
            end
            switch_workspace("video", true)
            notify((keep_active_project and "Added " or "Loaded ") .. (path:match("([^/]+)$") or path))
        else
            refresh_state(true)
            UI.show_error_dialog("Import Failed", tostring((state.status and state.status.last_error) or ("Failed to load video: " .. path)))
        end
    elseif is_img then
        if state.workspace_tab == "video" then
            dispatch("nle.append_clip_path", path)
        elseif state.workspace_tab == "image" then
            -- Add dropped image directly onto the existing Image stage as a new media layer (never replaces/creates a new stage!)
            local res = state.bridge:composition_command({ op = "add_image_layer", layer_kind = "media", path = path })
            if res and res.ok then
                ImageWS.selected_layer_id = res.layer_id
                refresh_state(false)
                local fname = path:match("([^/\\]+)$") or path
                record_cross_tab_asset(fname, path, "media", (state.status and state.status.title) or "Stage", (state.status and state.status.active_comp_id) or "")
                notify("Added layer to stage: " .. fname)
            else
                refresh_state(true)
                UI.show_error_dialog("Import Failed", tostring((res and res.error) or (state.status and state.status.last_error) or ("Failed to add image layer: " .. path)))
            end
        else
            if state.bridge:load_image(path) then
                ImageWS.selected_layer_id = nil; state.selected_fx_id = nil; state.selected_fx_ref = nil
                ImageWS.reset_view(); refresh_state(false); switch_workspace("image", true)
                notify("Opened " .. (path:match("([^/]+)$") or path))
            else
                refresh_state(true)
                UI.show_error_dialog("Import Failed", tostring((state.status and state.status.last_error) or ("Failed to open image: " .. path)))
            end
        end
    end
end

function love.focus(focused)
    AudioEngine.set_focus(focused, state.prefs and state.prefs.audio)
    if (not focused) and state.playing and state.prefs and state.prefs.playback and state.prefs.playback.pause_on_focus_lost == true then
        state.playing = false
        AudioEngine.stop()
    end
end

function love.quit()
    local confirm = (not state.prefs) or (not state.prefs.general) or (state.prefs.general.confirm_on_quit ~= false)
    if confirm and not state.allow_quit_now and state.status and state.status.dirty and state.status.has_user_media then
        Modals.request_dirty_guard(true, "You have unsaved changes in " .. (state.status.title or "Untitled") .. ".", function()
            state.allow_quit_now = true
            AudioEngine.shutdown()
            if state.bridge then state.bridge:mark_clean_exit() end
            love.event.quit()
        end)
        return true -- abort close until user confirms Save / Discard!
    end
    AudioEngine.shutdown()
    if state.bridge then
        state.bridge:mark_clean_exit()
        state.bridge:destroy()
    end
    return false
end
