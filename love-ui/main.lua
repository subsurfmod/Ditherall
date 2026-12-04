-- Undithered Studio v0.4 — Modular Desktop Creative Suite
-- Workspaces: HOME (Welcome) | IMAGE (3-Pane Layers) | VIDEO (Kdenlive NLE) | MOTION (AE Comps & Curves) | PRESETS
-- Authoritative Rust Core via LuaJIT FFI (`libdither_core.so`) + `.dith` v3 atomic persistence & recovery.

local Bridge      = require("lib.ffi_bridge")
local UI          = require("lib.ui")
local Dialogs     = require("lib.dialogs")
local PresetLab   = require("lib.preset_lab")
local Actions     = require("app.actions")
local Welcome     = require("home.welcome")
local Modals      = require("dialogs.modals")
local PrefsDialog = require("dialogs.preferences")
local Deliver     = require("delivery.render_dialog")
local Library     = require("widgets.library")
local Inspector   = require("widgets.inspector")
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
    recovery_sessions = {},
    missing_media     = {},
    export_queue      = {},
    loop_validation   = nil,
    expr_result       = nil,

    workspace_tab     = "home", -- "home" | "image" | "video" | "preset_lab"
    last_editor_tab   = "image",
    selected_fx_id    = nil,
    selected_anim_prop = nil, -- { scope, owner_id, effect_id, effect_name, path, label, min, max, default }
    preset_target_snapshot = nil, -- S04-003: frozen explicit target when entering Preset Lab

    -- Playback & shuttle (`J/K/L`, Space)
    playing           = false,
    shuttle_speed     = 1.0, -- -2, -1, 0, 1, 2
    play_accum        = 0.0,

    -- Autosave, coalesced drag undo & toast notifications
    autosave_timer    = 0.0,
    last_edit_time    = 0.0,
    last_autosave_rev = 0,
    queue_poll_timer  = 0.0,
    drag_undo_pushed  = false,
    toast_msg         = nil,
    toast_err         = false,
    toast_timer       = 0.0,
    allow_quit_now    = false,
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
    end
    state.missing_media = state.bridge:get_missing_media() or {}
    state.export_queue = state.bridge:get_export_queue() or {}
    local t = (state.status.title or "Untitled")
    local dirty_s = state.status.dirty and " *" or ""
    love.window.setTitle("Undithered Studio — " .. t .. dirty_s)
end

local function refresh_home_lists()
    if not state.bridge then return end
    state.recent_projects = state.bridge:get_recent_projects() or {}
    state.recovery_sessions = state.bridge:scan_recovery() or {}
end

local function apply_prefs_live(prefs)
    if not prefs then return end
    state.prefs = prefs
    if prefs.appearance then
        UI.apply_theme(prefs.appearance.theme or "dark", prefs.appearance.high_contrast == true)
        if prefs.appearance.ui_scale and math.abs(prefs.appearance.ui_scale - UI.ui_scale) > 0.02 then
            UI.init(prefs.appearance.ui_scale)
        end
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

local function commit_nle_live(label)
    if not state.bridge or not state.nle then return end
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
    state.bridge:render()
    state.last_edit_time = love.timer.getTime()
    state.loop_validation = nil
    refresh_state(false)
end

local function switch_workspace(ws)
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
    state.workspace_tab = ws
    state.playing = false
    if state.bridge then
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
    if kind == "Dither" then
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
    local res = state.bridge:animation_command({
        op = "apply_recipe",
        scope = tgt.scope,
        owner_id = tgt.owner_id or 0,
        effect_id = fx.id,
        recipe_id = mp.id,
        period_frames = math.max(2, dur),
        cycles = 1,
    })
    if res and res.ok then
        refresh_state(false)
        local fps = (state.workspace_tab == "video") and (st.nle_fps or 30.0) or (st.active_comp_fps or 30.0)
        local rep = state.bridge:validate_loop(math.max(2, dur), fps)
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
        local picked, err = Dialogs.save_file("Save Undithered Project", def_name, "Undithered Project", "*.dith")
        if err then notify(err, true); return end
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
        notify("Save failed: " .. tostring(res and res.error), true)
    end
end

local function do_open_project_path(path)
    if not path or path == "" then return end
    local res = state.bridge:load_project_dith(path)
    if res and res.ok then
        ImageWS.selected_layer_id = nil
        KTimeline.selected_clip_id = nil
        state.selected_fx_id = nil
        refresh_state(false)
        refresh_home_lists()
        switch_workspace(res.workspace_tab or "image")
        local note = "Opened " .. (res.title or path)
        if res.migrated_from_version then
            note = note .. " (migrated from v" .. tostring(res.migrated_from_version) .. " — save as .dith)"
        end
        notify(note)
        if res.missing_media and #res.missing_media > 0 then
            Modals.open_relink(res.missing_media)
        end
    else
        notify("Open failed: " .. tostring(res and res.error), true)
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
            local res = state.bridge:new_project_from_template(payload or { template = "blank" })
            if res and res.ok then
                ImageWS.selected_layer_id = nil
                KTimeline.selected_clip_id = res.clip_id or nil
                KTimeline.selected_scope = "clip"
                state.selected_fx_id = nil
                state.selected_anim_prop = nil
                ImageWS.reset_view()
                refresh_state(false)
                switch_workspace(res.workspace or "image")
                notify("Created " .. tostring(res.title or "Project"))
            else
                notify("Create failed: " .. tostring(res and res.error), true)
            end
        end)
    elseif action == "project.open" then
        Modals.request_dirty_guard(is_dirty, "Opening another project will close the current project.", function()
            local path, err = Dialogs.open_file("Open Undithered Project", "Undithered Projects", "*.dith *.undither")
            if err then notify(err, true) elseif path then do_open_project_path(path) end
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
    elseif action == "project.collect" then
        local dir, err = Dialogs.select_directory("Choose Destination Folder for Collected Project")
        if err then notify(err, true)
        elseif dir then
            local ws = (state.workspace_tab == "home") and (state.last_editor_tab or "image") or state.workspace_tab
            local rep = state.bridge:collect_project(dir, ws)
            if rep and rep.ok then
                notify(string.format("Collected %d file(s) -> %s", rep.copied_files or 0, rep.dest_project_path or dir))
            else
                notify("Collect failed: " .. tostring(rep and rep.error), true)
            end
        end

    -- Crash Recovery & Recents
    elseif action == "recovery.restore" and payload then
        local res = state.bridge:recover_session(payload.latest_snapshot_path)
        if res and res.ok then
            refresh_state(false)
            refresh_home_lists()
            switch_workspace(res.workspace_tab or "image")
            notify("Recovered unsaved session: " .. tostring(res.title or "Untitled") .. " (save as .dith!)")
        else
            notify("Recovery failed: " .. tostring(res and res.error), true)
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

    -- Media Open / Import / Relink
    elseif action == "media.open_image" then
        local path, err = Dialogs.open_file("Open Image", "Images", "*.png *.jpg *.jpeg *.webp *.bmp")
        if err then notify(err, true)
        elseif path then
            if state.bridge:load_image(path) then
                ImageWS.selected_layer_id = nil
                ImageWS.reset_view()
                refresh_state(false)
                switch_workspace("image")
                notify("Opened " .. (path:match("([^/]+)$") or path))
            else
                refresh_state(true)
                notify(state.status.last_error or "Failed to open image", true)
            end
        end
    elseif action == "media.import_video" then
        local path, err = Dialogs.open_file("Import Video / Image to Timeline", "Media", "*.mp4 *.mkv *.mov *.webm *.avi *.gif *.png *.jpg *.jpeg *.webp")
        if err then notify(err, true)
        elseif path then
            local has_clips = false
            for _, tr in ipairs((state.nle and state.nle.tracks) or {}) do
                if tr.clips and #tr.clips > 0 then has_clips = true; break end
            end
            local ok_add
            if not has_clips and Dialogs.is_video_path(path) then
                ok_add = state.bridge:load_video(path, 960)
            else
                local end_f = (state.status and has_clips and state.status.nle_total_frames) or 0
                ok_add = state.bridge:nle_add_clip(0, path, end_f) > 0
            end
            if ok_add then
                refresh_state(false)
                switch_workspace("video")
                notify("Imported " .. (path:match("([^/]+)$") or path))
            else
                refresh_state(true)
                notify(state.status.last_error or "Failed to import media", true)
            end
        end
    elseif action == "media.import_bin" then
        local path, err = Dialogs.open_file("Import Asset to Project Bin", "Media", "*.png *.jpg *.jpeg *.webp *.mp4 *.mkv *.mov *.webm *.wav *.mp3 *.flac")
        if err then notify(err, true)
        elseif path then
            local res = state.bridge:composition_command({ op = "import_bin_asset", path = path })
            if res and res.ok then
                refresh_state(false)
                notify("Added to Project Bin: " .. (path:match("([^/]+)$") or path))
            else
                notify("Import failed: " .. tostring(res and res.error), true)
            end
        end
    elseif action == "media.relink" then
        Modals.open_relink(state.missing_media)
    elseif action == "media.relink_one" then
        local picked, err = Dialogs.open_file("Locate Missing File", "All Media", "*")
        if err then notify(err, true)
        elseif picked and payload then
            local res = state.bridge:relink_media({ [payload] = picked })
            if res and res.ok then
                refresh_state(false)
                Modals.relink_items = state.missing_media
                notify("Relinked media (" .. tostring(res.updated or 0) .. " reference(s))")
            end
        end

    -- Image Layers & Shared Compositions (ST-09 / ST-19)
    elseif action == "layer.add_kind" or action == "layer.add_image" or action == "layer.add_text"
        or action == "layer.add_shape" or action == "layer.add_solid" or action == "layer.add_gradient"
        or action == "layer.add_generator" or action == "layer.add_adjustment" or action == "layer.add_null"
    then
        local kind = payload or action:gsub("^layer%.add_", "")
        if kind == "image" or kind == "media" then
            local path, err = Dialogs.open_file("Add Image Layer", "Images", "*.png *.jpg *.jpeg *.webp *.bmp")
            if err then notify(err, true)
            elseif path then
                local res = state.bridge:composition_command({ op = "add_image_layer", layer_kind = "media", path = path })
                if res and res.ok then ImageWS.selected_layer_id = res.layer_id; refresh_state(false) end
            end
        else
            local res = state.bridge:composition_command({ op = "add_image_layer", layer_kind = kind })
            if res and res.ok then
                ImageWS.selected_layer_id = res.layer_id
                refresh_state(false)
                notify("Added " .. kind .. " layer")
            end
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
        local res = state.bridge:composition_command({ op = "select_comp", comp_id = payload })
        if res and res.ok then
            ImageWS.selected_layer_id = nil
            refresh_state(false)
            switch_workspace("image")
        end
    elseif action == "comp.add_editable" or action == "comp.add_original" or action == "comp.add_snapshot" or action == "comp.add_mode" then
        local mode = (action == "comp.add_original" and "original")
            or (action == "comp.add_snapshot" and "snapshot")
            or (type(payload) == "table" and payload.mode)
            or "editable"
        local cid = (type(payload) == "table" and payload.comp_id) or ""
        local end_f = 0
        for _, tr in ipairs((state.nle and state.nle.tracks) or {}) do
            for _, cl in ipairs(tr.clips or {}) do
                local e = (cl.timeline_start or 0) + math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
                if e > end_f then end_f = e end
            end
        end
        local dur = math.floor(((state.prefs and state.prefs.editor and state.prefs.editor.default_still_seconds) or 5.0) * (state.nle and state.nle.fps or 30))
        local res = state.bridge:composition_command({
            op = "add_to_sequence", comp_id = cid, source_mode = mode,
            track_idx = 0, timeline_start = end_f, duration_frames = dur,
        })
        if res and res.ok then
            KTimeline.selected_clip_id = res.clip_id
            KTimeline.selected_scope = "clip"
            refresh_state(false)
            switch_workspace("video")
            notify("Added " .. mode .. " artwork to V1")
        else
            notify(tostring(res and res.error or "Failed to send to sequence"), true)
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
    elseif action == "comp.animate_artwork" then
        local secs = (state.prefs and state.prefs.animation and state.prefs.animation.default_loop_seconds) or 5.0
        local dur = math.max(30, math.floor(secs * 30 + 0.5))
        -- Check whether active comp is already on the sequence so we don't duplicate it unnecessarily
        local cur_cid = state.nle and state.nle.active_comp_id
        local existing_clip_id = nil
        if cur_cid then
            for _, tr in ipairs((state.nle and state.nle.tracks) or {}) do
                for _, cl in ipairs(tr.clips or {}) do
                    if cl.source_comp_id == cur_cid then existing_clip_id = cl.id; break end
                end
                if existing_clip_id then break end
            end
        end
        local res = state.bridge:composition_command({
            op = "animate_artwork", fps_num = 30, fps_den = 1, duration_frames = dur,
            add_to_sequence = (existing_clip_id == nil),
        })
        if res and res.ok then
            if res.clip_id then
                KTimeline.selected_clip_id = res.clip_id
                KTimeline.selected_scope = "clip"
            elseif existing_clip_id then
                KTimeline.selected_clip_id = existing_clip_id
                KTimeline.selected_scope = "clip"
            end
            VideoWS.bottom_tab = "drivers"
            refresh_state(false)
            switch_workspace("video")
            notify(string.format("Animation ready in Video (%d frames @ 30fps)", dur))
        end

    -- Effects & Presets (Explicit Target Scope, ZERO silent fallback!)
    elseif action == "fx.add_kind" or action == "fx.add_dither" or action == "fx.add_spectral"
        or action == "fx.add_rutt_etra" or action == "fx.add_crt" or action == "fx.add_bloom"
        or action == "fx.add_grain" or action == "fx.add_grade" or action == "fx.add_dither_algo"
    then
        local tgt = active_fx_target()
        if not tgt or not tgt.valid or not tgt.effects then
            notify(tgt and tgt.warning or "Select a valid layer, clip, or Master FX scope first", true)
            return
        end
        local fx
        if action == "fx.add_dither_algo" then
            fx = make_default_effect("Dither", payload)
        elseif action == "fx.add_spectral" then
            fx = make_default_effect("Dither", "SpectralPhosphor")
        elseif action == "fx.add_dither" then
            fx = make_default_effect("Dither", "Bayer4")
        elseif action == "fx.add_rutt_etra" then
            fx = make_default_effect("RuttEtra")
        elseif action == "fx.add_crt" then
            fx = make_default_effect("CrtScanlines")
        elseif action == "fx.add_bloom" then
            fx = make_default_effect("Bloom")
        elseif action == "fx.add_grain" then
            fx = make_default_effect("FilmGrain")
        elseif action == "fx.add_grade" then
            fx = make_default_effect("ColorGrade")
        else
            fx = make_default_effect(payload or "Bloom")
        end
        tgt.effects[#tgt.effects + 1] = fx
        state.selected_fx_id = fx.id
        Inspector.tab = "fx"
        Inspector.scroll = 0
        commit_nle_live("Add " .. (fx.name or fx.kind))
        notify("Added " .. (fx.name or fx.kind) .. " to " .. (tgt.breadcrumb or "target"))
    elseif action == "fx.remove" and payload then
        local res = state.bridge:composition_command({
            op = "remove_effect", scope = payload.scope, owner_id = payload.owner_id or 0, effect_id = payload.effect_id,
        })
        if res and res.ok then
            if state.selected_fx_id == payload.effect_id then state.selected_fx_id = nil end
            refresh_state(false)
            notify("Removed effect")
        else
            notify(tostring(res and res.error or "Remove failed"), true)
        end
    elseif action == "preset.apply_v2" and payload then
        local tgt = active_fx_target()
        if not tgt or not tgt.valid or not tgt.effects then
            notify(tgt and tgt.warning or "Select a valid FX target first", true)
            return
        end
        local inst = state.bridge:instantiate_preset_v2(payload)
        if inst and inst.ok and inst.layers then
            for _, l in ipairs(inst.layers) do
                tgt.effects[#tgt.effects + 1] = l
                state.selected_fx_id = l.id
            end
            commit_nle_live("Apply Preset: " .. (payload.name or "Preset"))
            notify("Applied " .. (payload.name or "Preset") .. " -> " .. (tgt.breadcrumb or ""))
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
        end

    -- Authoritative Per-Property Animation, F-Curve Modifiers, Recipes & Loop Validation (ANI-02..10!)
    elseif action == "motion.select_property" and payload then
        state.selected_anim_prop = payload
        state.expr_result = nil
        if not payload.keep_tab then
            if state.workspace_tab == "video" then
                VideoWS.bottom_tab = "drivers"
            else
                -- Open Video Animation dock when user clicks [f] in Image (or stay in Video)
                dispatch("comp.animate_artwork")
                state.selected_anim_prop = payload
            end
        end
    elseif action == "anim.set_channel" and payload then
        local res = state.bridge:animation_command({
            op = "set_channel",
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            channel = payload.channel,
        })
        if res and res.ok then
            refresh_state(false)
            notify("Updated animation on " .. tostring(res.path))
        else
            notify("Animation error: " .. tostring(res and res.error or "failed"), true)
        end
    elseif action == "anim.remove_channel" and payload then
        local res = state.bridge:animation_command({
            op = "remove_channel",
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            path = payload.path,
        })
        if res and res.ok then
            refresh_state(false)
            notify("Cleared animation on " .. tostring(payload.path))
        else
            notify(tostring(res and res.error or "Remove channel failed"), true)
        end
    elseif action == "anim.apply_recipe" and payload then
        local res = state.bridge:animation_command({
            op = "apply_recipe",
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            recipe_id = payload.recipe_id,
            period_frames = payload.period_frames or 150,
            cycles = payload.cycles or 1,
        })
        if res and res.ok then
            refresh_state(false)
            notify("Applied recipe -> " .. table.concat(res.applied_paths or {}, ", "))
        else
            notify(tostring(res and res.error or "Recipe incompatible"), true)
        end
    elseif action == "anim.bake_channel" and payload then
        local res = state.bridge:animation_command({
            op = "bake_channel",
            scope = payload.scope,
            owner_id = payload.owner_id or 0,
            effect_id = payload.effect_id,
            path = payload.path,
            start_frame = payload.start_frame or 0,
            end_frame = payload.end_frame or 149,
            step = payload.step or 1,
        })
        if res and res.ok then
            refresh_state(false)
            notify("Baked " .. tostring(payload.path) .. " to keyframes")
        else
            notify(tostring(res and res.error or "Bake failed"), true)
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
        local work_in = (state.nle and state.nle.work_in) or 0
        local work_out = (state.nle and state.nle.work_out) or 0
        local dur = (type(payload) == "table" and payload.period_frames)
            or ((work_out > work_in) and (work_out - work_in))
            or (state.workspace_tab == "video" and (st.nle_total_frames or 150))
            or st.active_comp_frames or 150
        local fps = (type(payload) == "table" and payload.fps)
            or (state.workspace_tab == "video" and (st.nle_fps or 30.0))
            or st.active_comp_fps or 30.0
        local rep = state.bridge:validate_loop(math.max(2, dur), fps)
        state.loop_validation = rep
        Deliver.last_loop_report = rep
        notify("Loop check: " .. tostring(rep and rep.certification or "done"))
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
    elseif action == "nle.command" and payload then
        local res = state.bridge:nle_command(payload)
        if res and res.ok then
            refresh_state(false)
        else
            notify(tostring(res and res.message or "Edit rejected"), true)
        end
    elseif action == "nle.add_track" then
        state.bridge:nle_add_track()
        refresh_state(false)
    elseif action == "nle.append_clip_path" and payload then
        local end_f = 0
        for _, tr in ipairs((state.nle and state.nle.tracks) or {}) do
            for _, cl in ipairs(tr.clips or {}) do
                local e = (cl.timeline_start or 0) + math.max(1, (cl.out_frame or 1) - (cl.in_frame or 0))
                if e > end_f then end_f = e end
            end
        end
        local id = state.bridge:nle_add_clip(0, payload, end_f)
        if id > 0 then
            KTimeline.selected_clip_id = id
            KTimeline.selected_scope = "clip"
            refresh_state(false)
        end
    elseif action == "nle.split" then
        local tr = (state.nle and state.nle.tracks or {})[KTimeline.selected_track_idx]
        if tr and KTimeline.selected_clip_id then
            dispatch("nle.command", { op = "split", track_id = tr.id, clip_id = KTimeline.selected_clip_id, frame = state.status and state.status.current_frame or 0 })
        end
    elseif action == "nle.delete" then
        local tr = (state.nle and state.nle.tracks or {})[KTimeline.selected_track_idx]
        if tr and KTimeline.selected_clip_id then
            dispatch("nle.command", { op = payload and "ripple_delete" or "delete", track_id = tr.id, clip_id = KTimeline.selected_clip_id })
            KTimeline.selected_clip_id = nil
        end
    elseif action == "nle.unlink" then
        local tr = (state.nle and state.nle.tracks or {})[KTimeline.selected_track_idx]
        if tr and KTimeline.selected_clip_id then
            dispatch("nle.command", { op = "unlink", track_id = tr.id, clip_id = KTimeline.selected_clip_id })
        end
    elseif action == "nle.three_point" and payload and payload.src then
        local src = payload.src
        local tr = (state.nle and state.nle.tracks or {})[KTimeline.selected_track_idx] or (state.nle and state.nle.tracks and state.nle.tracks[1])
        if tr then
            local ph = (state.status and state.status.current_frame) or 0
            local in_f = math.max(0, math.floor(payload.in_f or 0))
            local out_f = math.max(in_f + 1, math.floor(payload.out_f or (src.duration or 90)))
            -- S04-007 / NLE-03: Both compositions AND media clips honor In/Out, playhead, and Insert vs Overwrite!
            local clip
            if src.kind == "comp" then
                clip = {
                    id = 0, name = src.name or "Composition", path = "",
                    is_image = false, clip_kind = "composition",
                    source_comp_id = src.comp_id,
                    source_width = src.width or 1920, source_height = src.height or 1080,
                    source_fps = state.nle.fps or 30, source_frames = math.max(src.duration or 150, out_f),
                    timeline_start = ph, in_frame = in_f, out_frame = out_f,
                    speed = 1.0, opacity = 1.0, blend_mode = "Normal", effects = {},
                }
            else
                clip = {
                    id = 0, name = src.name or "Clip", path = src.path or src.key,
                    is_image = src.is_image == true, clip_kind = "media",
                    source_width = src.width or 1920, source_height = src.height or 1080,
                    source_fps = state.nle.fps or 30, source_frames = math.max(src.duration or 150, out_f),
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
    elseif action == "playback.toggle" then
        state.playing = not state.playing
        state.shuttle_speed = 1.0
    elseif action == "playback.seek" then
        local f = math.max(0, math.floor(tonumber(payload) or 0))
        state.bridge:seek_video_frame(f)
        refresh_state(true)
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
        ImageWS.left_tab = "effects"
        VideoWS.left_tab = "effects"
    elseif action == "palette.open" then
        Actions.open_command_palette()
    elseif action == "help.load_sample" then
        state.bridge:load_test_pattern(960, 640)
        ImageWS.selected_layer_id = nil
        ImageWS.reset_view()
        refresh_state(false)
        switch_workspace("image")
        notify("Loaded Studio Sample Pattern")

    -- Preferences (PREF-01: never mutates open project!)
    elseif action == "prefs.open" then
        PrefsDialog.show(state.prefs)
    elseif action == "prefs.save" and payload then
        local res = state.bridge:set_preferences(payload)
        if res and res.ok then
            apply_prefs_live(res.prefs)
            notify("Preferences saved")
        else
            notify("Preferences save error: " .. tostring(res and res.error), true)
        end
    elseif action == "prefs.reset_category" then
        local res = state.bridge:reset_preferences_category(payload or "all")
        if res and res.ok then
            apply_prefs_live(res.prefs)
            PrefsDialog.show(res.prefs)
            notify("Restored defaults for " .. tostring(payload))
        end

    -- Unified Deliver / Export Screen (THE ONLY Export entrypoint!)
    elseif action == "delivery.open" then
        Deliver.show(state)
    elseif action == "delivery.export_image" and payload then
        local ext = (payload.format == "jpeg" and "jpg") or (payload.format or "png")
        local def = ((state.status and state.status.title) or "export") .. "." .. ext
        local path, err = Dialogs.save_file("Export Still Image", def, ext:upper() .. " Image", "*." .. ext)
        if err then notify(err, true)
        elseif path then
            payload.output_path = path
            local res = state.bridge:export_image_spec(payload)
            if res and res.ok then
                Deliver.last_export_msg = string.format("Exported %dx%d %s (%d KB) -> %s", res.width or 0, res.height or 0, (res.format or ext):upper(), math.floor((res.bytes or 0) / 1024), path)
                notify("Exported " .. (path:match("([^/]+)$") or path))
            else
                Deliver.last_export_msg = "Error: " .. tostring(res and res.error)
                notify("Export failed: " .. tostring(res and res.error), true)
            end
        end
    elseif action == "delivery.enqueue_video" and payload then
        local ext_map = { gif_loop = "gif", webp_loop = "webp", png_sequence = "png", pixel_perfect_master_ffv1 = "mkv", audio_wav_only = "wav" }
        local ext = ext_map[payload.profile] or "mp4"
        local def = ((state.status and state.status.title) or "render") .. "." .. ext
        local path, err = Dialogs.save_file("Choose Export Output File", def, ext:upper() .. " File", "*." .. ext)
        if err then notify(err, true)
        elseif path then
            payload.output_path = path
            local jid = state.bridge:enqueue_export(payload)
            if jid and jid > 0 then
                refresh_state(true)
                Deliver.last_export_msg = "Queued Job #" .. tostring(jid) .. " -> " .. (path:match("([^/]+)$") or path)
                notify("Added render job #" .. tostring(jid) .. " to queue")
            else
                notify("Failed to queue render job", true)
            end
        end
    elseif action == "delivery.cancel_job" and payload then
        state.bridge:cancel_export_job(payload)
        refresh_state(true)
    elseif action == "delivery.clear_queue" then
        state.bridge:clear_finished_exports()
        refresh_state(true)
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

    -- Optional CLI file open (`undithered file.dith` or `undithered photo.jpg`)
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
            if state.bridge:load_video(arg_path, 960) then refresh_state(false); switch_workspace("video") end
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
            local wo = (state.nle and state.nle.work_out) or total
            local lo = (state.nle and state.nle.loop_work_area) and wi or 0
            local hi = (state.nle and state.nle.loop_work_area) and math.max(lo + 1, wo) or math.max(1, total)
            local nxt = cur + dir * step
            if nxt >= hi then nxt = lo elseif nxt < lo then nxt = hi - 1 end
            state.bridge:seek_video_frame(nxt)
            refresh_state(true)
        end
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
            if state.bridge then state.export_queue = state.bridge:get_export_queue() or {} end
        end
    else
        state.queue_poll_timer = 0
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

    -- Modal & Dropdown Input Isolation: suppress background pointer events when a modal/menu is active!
    local has_modal = Deliver.open or PrefsDialog.open or Modals.is_blocking() or Actions.palette_open
    local has_menu = (Actions.open_menu ~= nil)
    local saved_p, saved_d, saved_r = UI.pressed, UI.down, UI.released

    -- 1. Global Top Menu Bar + Workspace Switcher + ONE Unified [Export...] CTA
    if has_modal then UI.pressed, UI.down, UI.released = false, false, false end
    local top_h = Actions.draw_topbar(W, state, dispatch)

    -- 2. Active Workspace Body (FULL HEIGHT — ZERO sticky bottom footer!)
    if has_modal or has_menu then UI.pressed, UI.down, UI.released = false, false, false end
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
                local tgt = active_fx_target()
                if not tgt or not tgt.valid or not tgt.effects then
                    notify(tgt and tgt.warning or "Select a valid target before applying preset", true)
                    return
                end
                local inst = state.bridge:instantiate_preset_v2(rec)
                if inst and inst.ok and inst.layers then
                    if mode == "replace" then
                        for i = #tgt.effects, 1, -1 do tgt.effects[i] = nil end
                    end
                    for _, l in ipairs(inst.layers) do
                        tgt.effects[#tgt.effects + 1] = l
                        state.selected_fx_id = l.id
                    end
                    commit_nle_live("Apply Preset: " .. (rec.name or "Preset"))
                    notify("Applied " .. (rec.name or "Preset") .. " -> " .. (tgt.breadcrumb or ""))
                end
            end,
        })
    end

    -- Restore live pointer events strictly for the topmost active modal / dropdown overlay!
    UI.pressed, UI.down, UI.released = saved_p, saved_d, saved_r

    -- 3. Floating Dialogs, Deliver Screen, Preferences, Command Palette & Menu Overlays
    Deliver.draw(W, H, state, dispatch)
    PrefsDialog.draw(W, H, state, dispatch)
    Modals.draw(W, H, state, dispatch)
    Actions.draw_overlays(W, H, state, dispatch)

    -- 4. Subtle Non-Blocking Toast Banner (Bottom-Right)
    if state.toast_msg then
        love.graphics.setFont(UI.fonts.xs)
        local tw = math.min(460, math.min(W - 40, UI.fonts.xs:getWidth(state.toast_msg) + 28))
        local tx, ty = W - tw - 14, H - 38
        UI.set_color(state.toast_err and UI.theme.danger_bg or UI.theme.surface_active)
        love.graphics.rectangle("fill", tx, ty, tw, 26)
        UI.solid_rect_outline(tx, ty, tw, 26, state.toast_err and UI.theme.danger or (UI.theme.accent or UI.theme.border_solid))
        UI.set_color(state.toast_err and UI.theme.danger or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, state.toast_msg, tw - 16), tx + 10, ty + 6)
    end

    love.graphics.pop()
    UI.end_frame()
end

function love.mousepressed(x, y, button) UI.on_mousepressed(x, y, button) end
function love.mousereleased(x, y, button)
    state.drag_undo_pushed = false
    UI.on_mousereleased(x, y, button)
end

function love.wheelmoved(wx, wy)
    if Actions.palette_open or Deliver.open or PrefsDialog.open or Modals.is_blocking() then return end
    if state.workspace_tab == "image" then ImageWS.on_wheel(wx, wy)
    elseif state.workspace_tab == "video" then VideoWS.on_wheel(wx, wy)
    elseif state.workspace_tab == "motion" then Inspector.on_wheel(wy)
    end
end

function love.textinput(t)
    if Actions.handle_palette_text(t) then return end
    if PrefsDialog.handle_text(t) then return end
    if Welcome.handle_text(t) then return end
    if Library.handle_text(t) then return end
    if MotionWS.handle_text(t) then return end
    if UI.focused_input_id == "layer_text_edit" then
        local tgt = active_fx_target()
        if tgt and tgt.layer and tgt.layer.content and tgt.layer.content.type == "text" then
            tgt.layer.content.text = (tgt.layer.content.text or "") .. t
            commit_nle_live(nil)
        end
    end
end

function love.keypressed(key)
    local ctrl = love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl")
    local shift = love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")
    local alt = love.keyboard.isDown("lalt") or love.keyboard.isDown("ralt")

    if Actions.handle_palette_key(key, dispatch) then return end
    if PrefsDialog.handle_key(key, state.prefs) then return end
    if Deliver.open and key == "escape" then Deliver.close(); return end
    if Modals.relink_open and key == "escape" then Modals.relink_open = false; return end
    if Welcome.handle_key(key) then return end
    if Library.handle_key(key) then return end
    if MotionWS.handle_key(key) then return end

    if UI.focused_input_id == "layer_text_edit" then
        if key == "escape" or key == "return" then
            UI.focused_input_id = nil
        elseif key == "backspace" then
            local tgt = active_fx_target()
            if tgt and tgt.layer and tgt.layer.content and tgt.layer.content.type == "text" then
                tgt.layer.content.text = UI.utf8_pop(tgt.layer.content.text or "")
                commit_nle_live(nil)
            end
        end
        return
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
    if ctrl and shift and key == "c" then dispatch("layer.precompose"); return end
    if ctrl and shift and key == "z" or (ctrl and key == "y") then dispatch("edit.redo"); return end
    if ctrl and key == "z" then dispatch("edit.undo"); return end

    if alt and key == "1" then dispatch("workspace.image"); return end
    if alt and key == "2" then dispatch("workspace.video"); return end
    if alt and key == "3" then dispatch("workspace.video_anim"); return end
    if alt and key == "4" then dispatch("workspace.preset_lab"); return end

    if key == "escape" then
        Actions.open_menu = nil
        KTimeline.cancel_drag()
        return
    end

    -- Editorial & Motion Workspace Shortcuts (honor Kdenlive / After Effects / Default profiles!)
    if key == "space" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        dispatch("playback.toggle")
    elseif key == "j" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        state.playing = true; state.shuttle_speed = -1.0
    elseif key == "k" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        state.playing = false; state.shuttle_speed = 0.0
    elseif key == "l" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        state.playing = true; state.shuttle_speed = 1.0
    elseif key == "left" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        dispatch("playback.seek", math.max(0, (state.status and state.status.current_frame or 0) - 1))
    elseif key == "right" and (state.workspace_tab == "video" or state.workspace_tab == "motion") then
        dispatch("playback.seek", (state.status and state.status.current_frame or 0) + 1)
    elseif key == "v" then
        KTimeline.tool = "select"; ImageWS.tool = "select"
    elseif key == "x" or key == "c" then
        if state.workspace_tab == "video" then KTimeline.tool = "razor" end
    elseif key == "s" and state.workspace_tab == "video" then
        dispatch("nle.split")
    elseif key == "u" and state.workspace_tab == "video" then
        MotionWS.only_animated = not MotionWS.only_animated
        VideoWS.bottom_tab = "keyframes"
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
    elseif Dialogs.is_video_path(path) then
        local ok_add = state.bridge:load_video(path, 960)
        if ok_add then refresh_state(false); switch_workspace("video"); notify("Loaded " .. (path:match("([^/]+)$") or path)) end
    elseif Dialogs.is_image_path(path) then
        if state.workspace_tab == "video" then
            dispatch("nle.append_clip_path", path)
        else
            if state.bridge:load_image(path) then
                ImageWS.selected_layer_id = nil; ImageWS.reset_view(); refresh_state(false); switch_workspace("image")
                notify("Opened " .. (path:match("([^/]+)$") or path))
            end
        end
    end
end

function love.quit()
    local confirm = (not state.prefs) or (not state.prefs.general) or (state.prefs.general.confirm_on_quit ~= false)
    if confirm and not state.allow_quit_now and state.status and state.status.dirty and state.status.has_user_media then
        Modals.request_dirty_guard(true, "You have unsaved changes in " .. (state.status.title or "Untitled") .. ".", function()
            state.allow_quit_now = true
            if state.bridge then state.bridge:mark_clean_exit() end
            love.event.quit()
        end)
        return true -- abort close until user confirms Save / Discard!
    end
    if state.bridge then
        state.bridge:mark_clean_exit()
        state.bridge:destroy()
    end
    return false
end
