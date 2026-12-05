-- Kdenlive-Inspired Multi-Track Editorial Timeline (Studio Redesign Part I §6 & Part II §4, NLE-01, ST-16, UX-21, UX-24)
-- Adaptive Non-Overlapping Toolbar + [Edit ▾] Overflow Menu + Horizontal/Vertical Scrollbars + Visible Scroll Region +
-- Right-Click Clip/Track Context Menu + Ghost Drag Preview + Magnetic Snap Lines + Lock Violation Feedback +
-- Atomic Rust Command Commit on Mouse Release + Esc Cancel + Optional Audio Mixer Strip.
-- ZERO duplicate Export button (single Export CTA lives strictly in the global top bar!).
local UI = require("lib.ui")
local json = require("lib.json")

local KTimeline = {}

KTimeline.tool = "select" -- "select" | "razor" | "trim" | "roll" | "slip" | "slide" | "rate"
KTimeline.snap_enabled = true
KTimeline.link_enabled = true
KTimeline.show_mixer = false
KTimeline.show_events = false
KTimeline.selected_event_id = nil
KTimeline.selected_event_track_idx = 1
KTimeline.px_per_frame = 1.6
KTimeline.scroll_x = 0
KTimeline.scroll_y = 0
KTimeline._max_scroll_x = 0
KTimeline._max_scroll_y = 0
KTimeline.mixer_scroll = 0
KTimeline._mixer_max_scroll = 0
KTimeline._hsb_grab_off = 0
KTimeline.selected_track_idx = 1
KTimeline.selected_clip_id = nil
KTimeline.selected_scope = "clip" -- "clip" | "track" | "master"

-- Overflow [Edit ▾] menu & right-click Clip/Track/GlitchEvent context menu state (UX-21, UX-24, G-011, G-025)
KTimeline.edit_menu_open = false
KTimeline._edit_menu_anchor = nil
KTimeline._edit_menu_items = nil
KTimeline.context_menu = nil -- { kind="clip"|"track"|"glitch_event", ... }

-- Transient ghost drag preview (NEVER mutates Rust/NLE until atomic commit on release!)
KTimeline.drag = nil -- { mode, track_idx, track_id, clip_id, clip, orig_start, orig_in, orig_out, start_mx, preview_start, preview_in, preview_out, snap_frame, locked_warn }
KTimeline._peak_cache = {}
KTimeline._rect = nil
KTimeline._lane_x = 0

local TOOLBAR_H = 32
local RULER_H = 22
local VTRACK_H = 38
local ATRACK_H = 32
local EVTRACK_H = 34

local GLITCH_TRANSITIONS = {
    { id = "digital_breakdown",       label = "Digital Breakdown" },
    { id = "packet_loss",             label = "Packet Loss" },
    { id = "channel_swap",            label = "Channel Swap" },
    { id = "datamosh_cut",            label = "Datamosh Cut" },
    { id = "signal_reboot",           label = "Signal Reboot" },
    { id = "raster_collapse",         label = "Raster Collapse" },
    { id = "pixel_streaming",         label = "Pixel Streaming" },
    { id = "frequency_dissolve",      label = "Frequency Dissolve" },
    { id = "bit_plane_transition",    label = "Bit-plane Transition" },
    { id = "fragment_reconstruction", label = "Fragment Reconstruction" },
    { id = "interface_hack",          label = "Interface Hack" },
}

local GLITCH_TR_LABELS = {}
for _, gt in ipairs(GLITCH_TRANSITIONS) do
    GLITCH_TR_LABELS[gt.id] = gt.label
end

local BUILTIN_TR_LABELS = {
    cross_dissolve   = "Cross Dissolve",
    dip_to_color     = "Dip to Color",
    wipe             = "Directional Wipe",
    ordered_dissolve = "Ordered Dissolve",
    palette_morph    = "Palette Morph",
    pixel_dissolve   = "Pixel Dissolve",
    signal_tear      = "Signal Tear",
    datamosh_bridge  = "Datamosh Bridge",
    halftone_wipe    = "Halftone Wipe",
    crt_power_cycle  = "CRT Power Cycle",
}

local function transition_type_id(tr)
    if type(tr) ~= "table" then return "" end
    if type(tr.glitch_type) == "string" and tr.glitch_type ~= "" then return tr.glitch_type end
    if type(tr.transition_type) == "string" and tr.transition_type ~= "" then return tr.transition_type end
    if type(tr.kind) == "string" and tr.kind ~= "" then return tr.kind end
    return ""
end

local function transition_label(tr)
    local tid = transition_type_id(tr)
    if GLITCH_TR_LABELS[tid] then return GLITCH_TR_LABELS[tid] end
    if BUILTIN_TR_LABELS[tid] then return BUILTIN_TR_LABELS[tid] end
    if tid == "" then return "Transition" end
    return (tid:gsub("_", " "):gsub("(%a)([%w']*)", function(a, b) return a:upper() .. b end))
end

local function find_comp_in_nle(nle, comp_id)
    if not nle or not comp_id or comp_id == "" then return nil end
    if type(nle.compositions) == "table" then
        if nle.compositions[comp_id] and type(nle.compositions[comp_id]) == "table" then
            return nle.compositions[comp_id]
        end
        for _, c in ipairs(nle.compositions) do
            if c.comp_id == comp_id then return c end
        end
    end
    if nle.image_doc and nle.image_doc.comp_id == comp_id then
        return nle.image_doc
    end
    return nil
end

local function find_glitch_in_list(list, preferred_fx_id)
    if type(list) ~= "table" then return nil end
    local first_found = nil
    for _, fx in ipairs(list) do
        if type(fx) == "table" and fx.kind == "AdvancedGlitch" then
            if preferred_fx_id ~= nil and fx.id == preferred_fx_id then
                return fx
            end
            if not first_found then first_found = fx end
        end
    end
    return first_found
end

local function find_glitch_in_comp_layers(layers, preferred_fx_id, depth)
    if type(layers) ~= "table" or (depth or 0) > 8 then return nil, nil end
    local fb_fx, fb_layer = nil, nil
    for _, layer in ipairs(layers) do
        local fx = find_glitch_in_list(layer.effects, preferred_fx_id)
        if fx then
            if preferred_fx_id ~= nil and fx.id == preferred_fx_id then
                return fx, layer
            end
            if not fb_fx then fb_fx, fb_layer = fx, layer end
        end
        if layer.content and layer.content.type == "group" and type(layer.content.children) == "table" then
            local cfx, clayer = find_glitch_in_comp_layers(layer.content.children, preferred_fx_id, (depth or 0) + 1)
            if cfx then
                if preferred_fx_id ~= nil and cfx.id == preferred_fx_id then
                    return cfx, clayer
                end
                if not fb_fx then fb_fx, fb_layer = cfx, clayer end
            end
        end
    end
    return fb_fx, fb_layer
end

local function find_active_glitch_ctx(nle, state, allow_project_fallback)
    if not nle then return nil end
    local pref_id = state and state.selected_fx_id

    local function check_clip(tr, cl)
        if not cl then return nil end
        local clip_start = cl.timeline_start or 0
        local fx = find_glitch_in_list(cl.effects, pref_id)
        if fx then
            return {
                fx = fx, scope = "clip", owner_id = cl.id, clip_id = cl.id,
                track_id = tr and tr.id or nil, comp_id = nil,
                clip_start = clip_start, label = (cl.name or "Clip") .. " · " .. (fx.name or "Glitch"),
            }
        end
        if cl.clip_kind == "composition" and cl.source_comp_id and cl.source_comp_id ~= "" then
            local comp = find_comp_in_nle(nle, cl.source_comp_id)
            if comp then
                local lfx, lyr = find_glitch_in_comp_layers(comp.layers, pref_id, 0)
                if lfx then
                    return {
                        fx = lfx, scope = "image_layer", owner_id = lyr and lyr.id or 0,
                        clip_id = cl.id, track_id = tr and tr.id or nil, comp_id = comp.comp_id,
                        clip_start = clip_start, label = (lyr and lyr.name or "Comp") .. " · " .. (lfx.name or "Glitch"),
                    }
                end
                local mfx = find_glitch_in_list(comp.master_fx, pref_id)
                if mfx then
                    return {
                        fx = mfx, scope = "image_master", owner_id = 0,
                        clip_id = cl.id, track_id = tr and tr.id or nil, comp_id = comp.comp_id,
                        clip_start = clip_start, label = (comp.name or "Comp") .. " Master · " .. (mfx.name or "Glitch"),
                    }
                end
            end
        end
        return nil
    end

    -- 1. Selected scope first (clip -> linked comp -> track -> master)
    if KTimeline.selected_scope == "clip" and KTimeline.selected_clip_id then
        for _, tr in ipairs(nle.tracks or {}) do
            for _, cl in ipairs(tr.clips or {}) do
                if cl.id == KTimeline.selected_clip_id then
                    local res = check_clip(tr, cl)
                    if res then return res end
                end
            end
        end
    elseif KTimeline.selected_scope == "track" then
        local tr = (nle.tracks or {})[KTimeline.selected_track_idx]
        if tr then
            local fx = find_glitch_in_list(tr.effects, pref_id)
            if fx then
                return {
                    fx = fx, scope = "track", owner_id = tr.id, track_id = tr.id,
                    clip_start = 0, label = (tr.name or "Track") .. " · " .. (fx.name or "Glitch"),
                }
            end
        end
    end

    -- 2. Master FX
    local mfx = find_glitch_in_list(nle.effect_layers, pref_id)
    if mfx then
        return {
            fx = mfx, scope = "master", owner_id = 0,
            clip_start = 0, label = "Master · " .. (mfx.name or "Glitch"),
        }
    end

    -- 3. Selected clip / track even if scope is master, or project-wide fallback when Events lane is manually expanded
    if allow_project_fallback then
        for _, tr in ipairs(nle.tracks or {}) do
            local tfx = find_glitch_in_list(tr.effects, pref_id)
            if tfx then
                return {
                    fx = tfx, scope = "track", owner_id = tr.id, track_id = tr.id,
                    clip_start = 0, label = (tr.name or "Track") .. " · " .. (tfx.name or "Glitch"),
                }
            end
            for _, cl in ipairs(tr.clips or {}) do
                local res = check_clip(tr, cl)
                if res then return res end
            end
        end
    end
    return nil
end

local function ensure_glitch_group_events(fx)
    if not fx then return nil end
    fx.glitch_group = fx.glitch_group or {
        version = 1,
        preset_id = "custom_glitch",
        master_mix = 1.0,
        seed = 4287,
        clock = "source",
        timing_mode = "events",
        reference_extent = { 1920, 1080 },
        output_view = "combined",
        modules = json.array({}),
        event_tracks = json.array({}),
        failure_stages = json.array({}),
        macros = json.array({}),
    }
    local gg = fx.glitch_group
    gg.event_tracks = gg.event_tracks or json.array({})
    json.array(gg.event_tracks)
    return gg
end

local function next_event_id(ev_track)
    local used = {}
    for _, ev in ipairs(ev_track.events or {}) do
        if ev.id then used[ev.id] = true end
    end
    local idx = #(ev_track.events or {}) + 1
    while used[string.format("evt_%02d", idx)] do
        idx = idx + 1
    end
    return string.format("evt_%02d", idx), idx
end

local function add_burst_event_at(gg, ev_track_idx, local_frame)
    if not gg then return nil end
    gg.event_tracks = gg.event_tracks or json.array({})
    json.array(gg.event_tracks)
    local ti = math.max(1, ev_track_idx or 1)
    if not gg.event_tracks[ti] then
        ti = #gg.event_tracks + 1
        gg.event_tracks[ti] = {
            id = string.format("track_%02d", ti),
            name = (ti == 1) and "Main Events" or ("Events " .. tostring(ti)),
            mode = "authored",
            enabled = true,
            solo = false,
            muted = false,
            overlap = "max",
            add_cap = 1.0,
            seed = 101 + ti * 37,
            interval_frames = 24,
            phase_frames = 0,
            probability = 0.35,
            min_duration = 2,
            max_duration = 8,
            default_attack = 1,
            default_release = 2,
            default_peak = 1.0,
            easing = "linear",
            cluster_children = 3,
            cluster_spread_frames = 8,
            bpm = 120.0,
            beats_per_trigger = 1.0,
            threshold = 0.45,
            hysteresis = 0.12,
            cooldown_frames = 4,
            events = json.array({}),
            bindings = json.array({}),
        }
    end
    local tr = gg.event_tracks[ti]
    tr.events = tr.events or json.array({})
    json.array(tr.events)
    local eid, en = next_event_id(tr)
    local start_f = math.max(0, math.floor((local_frame or 0) + 0.5))
    local dur = math.max(2, math.floor(tonumber(tr.max_duration) or 8))
    local att = math.min(math.max(0, math.floor(tonumber(tr.default_attack) or 1)), math.max(0, dur - 1))
    local rel = math.min(math.max(0, math.floor(tonumber(tr.default_release) or 2)), math.max(0, dur - 1 - att))
    local seed_val = ((tonumber(gg.seed) or 4287) * 31 + en * 1013 + start_f * 17) % 2147483647
    if seed_val <= 0 then seed_val = en + 7 end
    local ev = {
        id = eid,
        name = "Burst " .. tostring(en),
        start_frame = start_f,
        duration = dur,
        attack = att,
        release = rel,
        peak = tonumber(tr.default_peak) or 1.0,
        easing = tr.easing or "linear",
        seed = seed_val,
        muted = false,
        color = { 36, 221, 235 },
        overrides = json.object({}),
    }
    tr.events[#tr.events + 1] = ev
    if gg.timing_mode == "manual" or not gg.timing_mode then
        gg.timing_mode = "events"
    end
    KTimeline.selected_event_id = eid
    KTimeline.selected_event_track_idx = ti
    return ev
end

local function clamp(v, lo, hi)
    if hi < lo then return lo end
    if v < lo then return lo end
    if v > hi then return hi end
    return v
end

local function clip_dur(c, pfps)
    local src = math.max(1, (c.out_frame or 1) - (c.in_frame or 0))
    local spd = math.max(0.1, c.speed or 1.0)
    if c.is_image or (c.clip_kind and c.clip_kind ~= "media") then
        return math.max(1, math.floor(src / spd + 0.5))
    end
    local sfps = math.max(1, c.source_fps or pfps or 30)
    return math.max(1, math.floor(((src / sfps) * (pfps or sfps)) / spd + 0.5))
end

local function frame_to_x(f, lane_x)
    return lane_x + f * KTimeline.px_per_frame - KTimeline.scroll_x
end

local function x_to_frame(mx, lane_x)
    return math.max(0, math.floor((mx - lane_x + KTimeline.scroll_x) / math.max(0.05, KTimeline.px_per_frame) + 0.5))
end

local function collect_snap_targets(nle, playhead, exclude_clip_id)
    local pts = { 0, playhead or 0 }
    local pfps = nle.fps or 30
    if nle.work_in then pts[#pts + 1] = nle.work_in end
    if nle.work_out then pts[#pts + 1] = nle.work_out end
    for _, m in ipairs(nle.markers or {}) do pts[#pts + 1] = m.frame or 0 end
    for _, tr in ipairs(nle.tracks or {}) do
        for _, c in ipairs(tr.clips or {}) do
            if c.id ~= exclude_clip_id then
                local s = c.timeline_start or 0
                pts[#pts + 1] = s
                pts[#pts + 1] = s + clip_dur(c, pfps)
            end
        end
    end
    return pts
end

local function apply_snap(frame, targets, tol_px)
    if not KTimeline.snap_enabled then return frame, nil end
    local tol_f = (tol_px or 10) / math.max(0.05, KTimeline.px_per_frame)
    local best, best_d = frame, tol_f + 1
    local snapped = nil
    for _, t in ipairs(targets) do
        local d = math.abs(frame - t)
        if d <= tol_f and d < best_d then
            best, best_d, snapped = t, d, t
        end
    end
    return best, snapped
end

local function is_linked_audio_locked(nle, sg)
    if not KTimeline.link_enabled then return false end
    if not sg then return false end
    for _, atr in ipairs(nle.audio_tracks or {}) do
        if atr.locked then
            for _, ac in ipairs(atr.clips or {}) do
                if ac.sync_group == sg then return true end
            end
        end
    end
    return false
end

local function zoom_timeline_at(new_ppf, anchor_x, lane_x)
    local old_ppf = math.max(0.15, KTimeline.px_per_frame or 1.6)
    local nppf = clamp(new_ppf, 0.15, 20.0)
    if anchor_x and lane_x and anchor_x >= lane_x then
        local f_at_cursor = (anchor_x - lane_x + KTimeline.scroll_x) / old_ppf
        KTimeline.px_per_frame = nppf
        KTimeline.scroll_x = math.max(0, f_at_cursor * nppf - (anchor_x - lane_x))
    else
        KTimeline.px_per_frame = nppf
    end
end

function KTimeline.cancel_drag()
    KTimeline.drag = nil
    KTimeline.edit_menu_open = false
    KTimeline.context_menu = nil
end

local function dispatch_lift_or_extract(is_extract, nle, dispatch)
    local tr = (nle and nle.tracks or {})[KTimeline.selected_track_idx] or (nle and nle.tracks and nle.tracks[1])
    if not tr then
        dispatch("ui.notify_err", "No video track available")
        return
    end
    if nle.work_in and nle.work_out and nle.work_out > nle.work_in then
        dispatch("nle.command", {
            op = is_extract and "extract" or "lift",
            track_id = tr.id,
            start = nle.work_in,
            ["end"] = nle.work_out,
        })
    elseif KTimeline.selected_clip_id then
        dispatch("nle.command", {
            op = is_extract and "ripple_delete" or "delete",
            track_id = tr.id,
            clip_id = KTimeline.selected_clip_id,
        })
        KTimeline.selected_clip_id = nil
    else
        dispatch("ui.notify_err", "Set Work Area In/Out [I/O] or select a clip first")
    end
end

-- Draw floating [Edit ▾] overflow menu (UX-21)
local function draw_edit_overflow_menu()
    if not KTimeline.edit_menu_open or not KTimeline._edit_menu_anchor or not KTimeline._edit_menu_items or #KTimeline._edit_menu_items == 0 then
        KTimeline.edit_menu_open = false
        return
    end
    local W, H = UI.logical_dimensions()
    local anc = KTimeline._edit_menu_anchor
    local items = KTimeline._edit_menu_items
    local row_h = 26
    local max_w = 0
    for _, it in ipairs(items) do
        local w_it = UI.fonts.xs:getWidth(tostring(it.menu_lbl or it.lbl or ""))
        if w_it > max_w then max_w = w_it end
    end
    local pw = math.min(math.max(120, W - 16), math.min(260, math.max(186, max_w + 26)))
    local ph = #items * (row_h + 2) + 10
    local px = math.floor(clamp(anc.x, 8, W - pw - 8))
    local py = math.floor(anc.y - ph - 2)
    if py < 8 then py = math.floor(clamp(anc.y + anc.h + 2, 8, H - ph - 8)) end

    if UI._esc_pressed or (UI.pressed and not UI.in_rect(px, py, pw, ph) and not UI.in_rect(anc.x, anc.y, anc.w, anc.h)) then
        KTimeline.edit_menu_open = false
        return
    end

    love.graphics.setColor(0, 0, 0, 0.45)
    love.graphics.rectangle("fill", px + 4, py + 4, pw, ph)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", px, py, pw, ph)
    UI.solid_rect_outline(px, py, pw, ph, UI.theme.border_solid)

    UI.register_scroll_region("kt_edit_menu", px, py, pw, ph, 170, function() return true end)

    local ry = py + 5
    for idx, it in ipairs(items) do
        local mlbl = UI.truncate(UI.fonts.xs, tostring(it.menu_lbl or it.lbl or ""), math.max(40, pw - 20))
        if UI.button("kt_ov_" .. tostring(it.id or idx), mlbl, px + 5, ry, pw - 10, row_h, {
            active = it.active == true,
            ghost = not it.active,
            font = UI.fonts.xs,
            tooltip = it.tip,
        }) then
            if it.fn then it.fn() end
            KTimeline.edit_menu_open = false
            return
        end
        ry = ry + row_h + 2
    end
end

-- Draw floating Right-Click Clip / Track Context Menu (UX-24)
local function draw_context_menu(nle, cur_f, state, dispatch)
    local cm = KTimeline.context_menu
    if not cm then return end
    local W, H = UI.logical_dimensions()

    if cm.kind == "clip" then
        -- Refresh live clip reference in case state changed
        local live_clip = nil
        for _, tr in ipairs(nle.tracks or {}) do
            if tr.id == cm.track_id then
                for _, cl in ipairs(tr.clips or {}) do
                    if cl.id == cm.clip_id then live_clip = cl; break end
                end
            end
        end
        if not live_clip then
            KTimeline.context_menu = nil
            return
        end
        local is_comp = (live_clip.clip_kind == "composition" and live_clip.source_comp_id ~= nil and live_clip.source_comp_id ~= "")
        local cur_spd = live_clip.speed or 1.0
        local is_rev = (live_clip.reverse == true)
        local has_link = (live_clip.sync_group ~= nil)

        local pw = 232
        local row_h = 25
        local item_count = 7 + (is_comp and 2 or 0)
        local ph = 24 + item_count * (row_h + 2) + 38 -- extra 38px for Clip Color palette row & separator
        local px = math.floor(clamp(cm.x, 8, W - pw - 8))
        local py = math.floor(clamp(cm.y, 8, H - ph - 8))
        if cm.y + ph > H - 8 then
            py = math.floor(clamp(cm.y - ph, 8, H - ph - 8))
        end

        -- Pre-calculate Glitch Transition submenu bounds so click-outside checks BOTH menus!
        local sub_w = 204
        local sub_row_h = 22
        local sub_items_n = #GLITCH_TRANSITIONS + (live_clip.transition_in and 1 or 0)
        local sub_h = 24 + sub_items_n * (sub_row_h + 2) + 8
        local sub_x = px + pw + 2
        if sub_x + sub_w > W - 8 then
            sub_x = math.max(8, px - sub_w - 2)
        end
        local sub_y = math.floor(clamp(cm.tr_anchor_y or py, 8, H - sub_h - 8))
        local in_sub = (cm.tr_sub_open == true) and UI.in_rect(sub_x, sub_y, sub_w, sub_h)

        if UI._esc_pressed or ((UI.pressed or UI.r_pressed) and not UI.in_rect(px, py, pw, ph) and not in_sub) then
            KTimeline.context_menu = nil
            return
        end

        love.graphics.setColor(0, 0, 0, 0.50)
        love.graphics.rectangle("fill", px + 4, py + 4, pw, ph)
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", px, py, pw, ph)
        UI.solid_rect_outline(px, py, pw, ph, UI.theme.border_solid)

        UI.register_scroll_region("kt_ctx_menu", px, py, pw, ph, 180, function() return true end)

        -- Header
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, "CLIP: " .. tostring(live_clip.name or "Clip"), pw - 14), px + 7, py + 5)
        UI.dotted_hline(px + 1, py + 21, pw - 2)

        local ry = py + 25
        local bw = pw - 10
        local bx = px + 5

        if UI.button("ktcm_split", "Split at Playhead [S]", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs, tooltip = "Split clip at current playhead (f" .. tostring(cur_f) .. ")" }) then
            dispatch("nle.command", { op = "split", track_id = cm.track_id, clip_id = cm.clip_id, frame = cur_f })
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2

        -- Speed quick row: 0.5x | 1x | 2x
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("Speed:", bx + 4, ry + 6)
        local sx = bx + 52
        local sw3 = math.floor((bw - 54 - 6) / 3)
        for _, sp in ipairs({ { 0.5, "0.5x" }, { 1.0, "1.0x" }, { 2.0, "2.0x" } }) do
            local is_sp = math.abs(cur_spd - sp[1]) < 0.02
            if UI.button("ktcm_sp_" .. sp[2], sp[2], sx, ry + 1, sw3, row_h - 2, { active = is_sp, ghost = not is_sp, font = UI.fonts.xs, align = "center", tooltip = "Set clip playback speed to " .. sp[2] }) then
                dispatch("nle.command", { op = "set_clip_speed", track_id = cm.track_id, clip_id = cm.clip_id, speed = sp[1] })
                KTimeline.context_menu = nil
                return
            end
            sx = sx + sw3 + 3
        end
        ry = ry + row_h + 2

        if UI.button("ktcm_rev", is_rev and "Reverse Playback: ON" or "Reverse Playback: OFF", bx, ry, bw, row_h, { active = is_rev, ghost = not is_rev, font = UI.fonts.xs, tooltip = "Toggle reverse playback on this clip" }) then
            dispatch("nle.command", { op = "set_clip_reverse", track_id = cm.track_id, clip_id = cm.clip_id, reverse = not is_rev })
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2

        if UI.button("ktcm_unlk", "Unlink Audio", bx, ry, bw, row_h, { ghost = true, disabled = not has_link, font = UI.fonts.xs, tooltip = has_link and "Detach linked audio clip" or "Clip has no linked audio" }) then
            dispatch("nle.command", { op = "unlink", track_id = cm.track_id, clip_id = cm.clip_id })
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2

        -- G-025: Two-Source Glitch Transition submenu trigger
        cm.tr_anchor_y = ry
        local cur_tr_lbl = live_clip.transition_in and ("Glitch Transition: " .. transition_label(live_clip.transition_in) .. " ▸") or "Glitch Transition ▸"
        if UI.in_rect(bx, ry, bw, row_h) then
            cm.tr_sub_open = true
        end
        if UI.button("ktcm_tr_sub", UI.truncate(UI.fonts.xs, cur_tr_lbl, bw - 10), bx, ry, bw, row_h, {
            active = (cm.tr_sub_open == true) or (live_clip.transition_in ~= nil),
            ghost = not (cm.tr_sub_open == true or live_clip.transition_in ~= nil),
            font = UI.fonts.xs,
            tooltip = "Assign or remove a two-source Glitch Transition at this clip's incoming cut",
        }) then
            cm.tr_sub_open = not (cm.tr_sub_open == true)
        end
        ry = ry + row_h + 4

        -- Clip Color swatches (custom color-coding for easy identification across clips & comps!)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("Color:", bx + 2, ry + 3)
        local cx_sw = bx + 48
        local clip_palette = {
            { 36, 178, 152 }, -- Teal
            { 66, 135, 245 }, -- Cobalt
            { 156, 98, 240 }, -- Violet
            { 230, 76, 118 }, -- Rose
            { 238, 168, 48 }, -- Amber
            { 82, 198, 108 }, -- Emerald
            { 236, 112, 70 }, -- Coral
            { 118, 134, 158 },-- Slate
        }
        for ci, rgb in ipairs(clip_palette) do
            local is_cur = live_clip.color and live_clip.color[1] == rgb[1] and live_clip.color[2] == rgb[2] and live_clip.color[3] == rgb[3]
            if UI.color_swatch("ktcm_col_" .. ci, rgb, cx_sw, ry + 2, 16, 16, is_cur, { tooltip = "Set clip timeline color" }) then
                live_clip.color = { rgb[1], rgb[2], rgb[3] }
                dispatch("nle.commit_live")
                KTimeline.context_menu = nil
                return
            end
            cx_sw = cx_sw + 18
        end
        if UI.button("ktcm_col_rst", "×", cx_sw + 2, ry + 1, 18, 18, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Reset to auto clip color" }) then
            live_clip.color = nil
            dispatch("nle.commit_live")
            KTimeline.context_menu = nil
            return
        end
        ry = ry + 24

        if is_comp then
            UI.dotted_hline(px + 4, ry + 1, pw - 8)
            ry = ry + 4
            if UI.button("ktcm_editsrc", "Edit Source in Image…", bx, ry, bw, row_h, { primary = true, font = UI.fonts.xs, tooltip = "Open linked composition in Image workspace" }) then
                dispatch("comp.edit_source", live_clip.source_comp_id)
                KTimeline.context_menu = nil
                return
            end
            ry = ry + row_h + 2
            if UI.button("ktcm_uniq", "Make Unique", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs, tooltip = "Fork an independent editable composition copy for this clip" }) then
                dispatch("comp.make_unique", { track_idx = cm.track_idx or 0, clip_id = cm.clip_id })
                KTimeline.context_menu = nil
                return
            end
            ry = ry + row_h + 2
        end

        UI.dotted_hline(px + 4, ry + 1, pw - 8)
        ry = ry + 4
        if UI.button("ktcm_rdel", "Ripple Delete", bx, ry, bw, row_h, { danger = true, font = UI.fonts.xs, tooltip = "Delete clip and close gap" }) then
            dispatch("nle.command", { op = "ripple_delete", track_id = cm.track_id, clip_id = cm.clip_id })
            if KTimeline.selected_clip_id == cm.clip_id then KTimeline.selected_clip_id = nil end
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2
        if UI.button("ktcm_del", "Delete (Leave Gap)", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs, tooltip = "Delete clip leaving empty gap" }) then
            dispatch("nle.command", { op = "delete", track_id = cm.track_id, clip_id = cm.clip_id })
            if KTimeline.selected_clip_id == cm.clip_id then KTimeline.selected_clip_id = nil end
            KTimeline.context_menu = nil
            return
        end

        -- Flyout Glitch Transition Submenu (G-025)
        if cm.tr_sub_open then
            sub_y = math.floor(clamp(cm.tr_anchor_y or py, 8, H - sub_h - 8))
            love.graphics.setColor(0, 0, 0, 0.50)
            love.graphics.rectangle("fill", sub_x + 4, sub_y + 4, sub_w, sub_h)
            UI.set_color(UI.theme.bg)
            love.graphics.rectangle("fill", sub_x, sub_y, sub_w, sub_h)
            UI.solid_rect_outline(sub_x, sub_y, sub_w, sub_h, UI.theme.accent or UI.theme.border_solid)
            UI.register_scroll_region("kt_ctx_tr_sub", sub_x, sub_y, sub_w, sub_h, 185, function() return true end)

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print("GLITCH TRANSITIONS (G-025)", sub_x + 7, sub_y + 5)
            UI.dotted_hline(sub_x + 1, sub_y + 21, sub_w - 2)

            local sry = sub_y + 25
            local sbx, sbw = sub_x + 5, sub_w - 10
            local active_tid = live_clip.transition_in and transition_type_id(live_clip.transition_in) or ""
            local def_dur = (live_clip.transition_in and live_clip.transition_in.duration_frames) or 24
            for _, gt in ipairs(GLITCH_TRANSITIONS) do
                local is_cur = (active_tid == gt.id)
                if UI.button("ktcm_gt_" .. gt.id, gt.label, sbx, sry, sbw, sub_row_h, {
                    active = is_cur,
                    ghost = not is_cur,
                    font = UI.fonts.xs,
                    tooltip = "Assign " .. gt.label .. " two-source glitch transition (" .. tostring(def_dur) .. "f)",
                }) then
                    dispatch("nle.command", {
                        op = "set_transition",
                        track_id = cm.track_id,
                        clip_id = cm.clip_id,
                        kind = gt.id,
                        transition_type = gt.id,
                        glitch_type = gt.id,
                        duration_frames = def_dur,
                        alignment = (live_clip.transition_in and live_clip.transition_in.alignment) or "center",
                    })
                    KTimeline.context_menu = nil
                    return
                end
                sry = sry + sub_row_h + 2
            end
            if live_clip.transition_in then
                UI.dotted_hline(sub_x + 4, sry, sub_w - 8)
                sry = sry + 3
                if UI.button("ktcm_gt_rm", "Remove Transition", sbx, sry, sbw, sub_row_h, {
                    danger = true,
                    font = UI.fonts.xs,
                    tooltip = "Remove incoming transition from this clip",
                }) then
                    dispatch("nle.command", {
                        op = "remove_transition",
                        track_id = cm.track_id,
                        clip_id = cm.clip_id,
                    })
                    KTimeline.context_menu = nil
                    return
                end
            end
        end
    elseif cm.kind == "glitch_event" then
        local tr = cm.ev_track
        local ev = tr and tr.events and tr.events[cm.ev_idx]
        if not tr or not ev then
            KTimeline.context_menu = nil
            return
        end
        local pw = 212
        local row_h = 25
        local ph = 24 + 5 * (row_h + 2) + 8
        local px = math.floor(clamp(cm.x, 8, W - pw - 8))
        local py = math.floor(clamp(cm.y, 8, H - ph - 8))
        if cm.y + ph > H - 8 then py = math.floor(clamp(cm.y - ph, 8, H - ph - 8)) end

        if UI._esc_pressed or ((UI.pressed or UI.r_pressed) and not UI.in_rect(px, py, pw, ph)) then
            KTimeline.context_menu = nil
            return
        end

        love.graphics.setColor(0, 0, 0, 0.50)
        love.graphics.rectangle("fill", px + 4, py + 4, pw, ph)
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", px, py, pw, ph)
        UI.solid_rect_outline(px, py, pw, ph, UI.theme.accent or UI.theme.border_solid)
        UI.register_scroll_region("kt_ctx_ev_menu", px, py, pw, ph, 180, function() return true end)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, "EVENT: " .. tostring(ev.name or ev.id or "Burst"), pw - 14), px + 7, py + 5)
        UI.dotted_hline(px + 1, py + 21, pw - 2)

        local ry = py + 25
        local bx, bw = px + 5, pw - 10
        local function dup_event(new_seed)
            local copy = json.deep_copy(ev)
            local nid = next_event_id(tr)
            copy.id = nid
            copy.name = (ev.name or "Burst") .. " Copy"
            copy.start_frame = math.max(0, (ev.start_frame or 0) + math.max(1, ev.duration or 1))
            if new_seed then
                local s = ((tonumber(ev.seed) or 1) * 1664525 + 1013904223 + (#tr.events + 1) * 7919) % 2147483647
                if s <= 0 or s == ev.seed then s = (tonumber(ev.seed) or 1) + 97 end
                copy.seed = s
            end
            if type(copy.overrides) == "table" then json.object(copy.overrides) end
            tr.events[#tr.events + 1] = copy
            KTimeline.selected_event_id = nid
            dispatch("nle.commit_live")
            KTimeline.context_menu = nil
        end

        if UI.button("ktev_dup_same", "Duplicate (Same Seed)", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs, tooltip = "Clone event preserving exact seed (" .. tostring(ev.seed or 1) .. ")" }) then
            dup_event(false)
            return
        end
        ry = ry + row_h + 2
        if UI.button("ktev_dup_new", "Duplicate (New Seed)", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs, tooltip = "Clone event with a fresh deterministic random seed" }) then
            dup_event(true)
            return
        end
        ry = ry + row_h + 2
        if UI.button("ktev_mute", ev.muted and "Toggle Mute (Unmute)" or "Toggle Mute", bx, ry, bw, row_h, { active = ev.muted == true, ghost = not ev.muted, font = UI.fonts.xs, tooltip = "Mute or unmute this glitch event" }) then
            ev.muted = not (ev.muted == true)
            dispatch("nle.commit_live")
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2
        if UI.button("ktev_bake", "Bake Procedural Events", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs, tooltip = "Bake procedural / audio / marker triggers into editable authored events" }) then
            local ctx = cm.fx_ctx or {}
            dispatch("glitch.bake_events", {
                comp_id = ctx.comp_id,
                clip_id = ctx.clip_id,
                scope = ctx.scope,
                owner_id = ctx.owner_id or 0,
                effect_id = ctx.fx and ctx.fx.id or nil,
                track_id = tr.id,
                start_frame = nle.work_in or 0,
                end_frame = (nle.work_out and nle.work_out > (nle.work_in or 0)) and (nle.work_out - 1) or math.max(1, (state.status and state.status.nle_total_frames) or 150) - 1,
            })
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2
        if UI.button("ktev_del", "Delete Event", bx, ry, bw, row_h, { danger = true, font = UI.fonts.xs, tooltip = "Delete this glitch event from the track" }) then
            if KTimeline.selected_event_id == ev.id then KTimeline.selected_event_id = nil end
            table.remove(tr.events, cm.ev_idx)
            dispatch("nle.commit_live")
            KTimeline.context_menu = nil
            return
        end
    elseif cm.kind == "track" then
        local tr = (nle.tracks or {})[cm.track_i]
        if not tr then KTimeline.context_menu = nil; return end
        local pw = 186
        local row_h = 25
        local ph = 24 + 5 * (row_h + 2) + 8
        local px = math.floor(clamp(cm.x, 8, W - pw - 8))
        local py = math.floor(clamp(cm.y, 8, H - ph - 8))
        if cm.y + ph > H - 8 then py = math.floor(clamp(cm.y - ph, 8, H - ph - 8)) end

        if UI._esc_pressed or ((UI.pressed or UI.r_pressed) and not UI.in_rect(px, py, pw, ph)) then
            KTimeline.context_menu = nil
            return
        end

        love.graphics.setColor(0, 0, 0, 0.50)
        love.graphics.rectangle("fill", px + 4, py + 4, pw, ph)
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", px, py, pw, ph)
        UI.solid_rect_outline(px, py, pw, ph, UI.theme.border_solid)
        UI.register_scroll_region("kt_ctx_menu", px, py, pw, ph, 180, function() return true end)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, "TRACK: " .. tostring(tr.name or ("V" .. tostring(cm.track_i))), pw - 14), px + 7, py + 5)
        UI.dotted_hline(px + 1, py + 21, pw - 2)

        local ry = py + 25
        local bx, bw = px + 5, pw - 10
        if UI.button("kttm_fx", "Inspect Track FX", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs }) then
            KTimeline.selected_track_idx = cm.track_i
            KTimeline.selected_scope = "track"
            state.selected_fx_id = nil
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2
        if UI.button("kttm_vis", tr.visible ~= false and "Hide Track" or "Show Track", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs }) then
            tr.visible = not (tr.visible ~= false)
            dispatch("nle.commit_live")
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2
        if UI.button("kttm_solo", tr.solo and "Disable Solo" or "Solo Track", bx, ry, bw, row_h, { active = tr.solo == true, ghost = not tr.solo, font = UI.fonts.xs }) then
            tr.solo = not (tr.solo == true)
            dispatch("nle.commit_live")
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2
        if UI.button("kttm_lk", tr.locked and "Unlock Track" or "Lock Track", bx, ry, bw, row_h, { danger = tr.locked == true, ghost = not tr.locked, font = UI.fonts.xs }) then
            tr.locked = not (tr.locked == true)
            dispatch("nle.commit_live")
            KTimeline.context_menu = nil
            return
        end
        ry = ry + row_h + 2
        if UI.button("kttm_add", "+ Add Video Track", bx, ry, bw, row_h, { ghost = true, font = UI.fonts.xs }) then
            dispatch("nle.add_track")
            KTimeline.context_menu = nil
            return
        end
    end
end

function KTimeline.draw(x, y, w, h, state, dispatch)
    local nle = state.nle
    if not nle then return end
    local st = state.status or {}
    local pfps = nle.fps or 30
    local cur_f = st.current_frame or 0
    local snap_tol = (state.prefs and state.prefs.editor and state.prefs.editor.snap_tolerance_px) or 10

    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, h)
    UI.dotted_hline(x, y, w)

    -- 1. UX-21: Adaptive Non-Overlapping Kdenlive Editorial Toolbar
    -- Measure Right controls FIRST so right controls NEVER draw over left controls!
    local compact_tb = (w < 1040)
    local ultra_tb = (w < 760)
    local ty = y + 4

    local active_glitch = find_active_glitch_ctx(nle, state, KTimeline.show_events)
    local has_scoped_glitch = (find_active_glitch_ctx(nle, state, false) ~= nil)
    local show_event_lane = (KTimeline.show_events == true)

    local rx = x + w - 8
    local mix_w = ultra_tb and 38 or (compact_tb and 46 or 58)
    rx = rx - mix_w
    if UI.button("kt_mix", ultra_tb and "Mix" or "Mixer", rx, ty, mix_w, 24, {
        active = KTimeline.show_mixer,
        ghost = true,
        font = UI.fonts.xs,
        align = "center",
        tooltip = "Toggle Audio Track Mixer strip",
    }) then
        KTimeline.show_mixer = not KTimeline.show_mixer
    end
    rx = rx - 4
    -- G-011: Glitch Events toggle button beside Mixer (always visible when selected clip/comp/master has AdvancedGlitch, or manually toggled)
    if has_scoped_glitch or KTimeline.show_events or (not ultra_tb) then
        local evt_lbl = ultra_tb and "Evt" or "Events"
        local evt_w = ultra_tb and 36 or (compact_tb and 50 or 58)
        rx = rx - evt_w
        if UI.button("kt_events", evt_lbl, rx, ty, evt_w, 24, {
            active = KTimeline.show_events,
            ghost = not KTimeline.show_events,
            font = UI.fonts.xs,
            align = "center",
            tooltip = active_glitch
                and ("Toggle Glitch Event Track Lane (" .. tostring(active_glitch.label or "AdvancedGlitch") .. ")")
                or "Toggle Glitch Event Track Lane (author & drag discrete burst envelopes)",
        }) then
            KTimeline.show_events = not KTimeline.show_events
            show_event_lane = KTimeline.show_events
            if show_event_lane and not active_glitch then
                active_glitch = find_active_glitch_ctx(nle, state, true)
            end
        end
        if has_scoped_glitch and not KTimeline.show_events then
            UI.set_color(UI.theme.accent or UI.theme.kf_active)
            love.graphics.circle("fill", rx + evt_w - 5, ty + 5, 2.5)
        end
        rx = rx - 4
    end
    local scope_defs = ultra_tb
        and { { "master", "Mst", "Master FX Scope" }, { "track", "Trk", "Track FX Scope" }, { "clip", "Clp", "Clip FX Scope" } }
        or  { { "master", "Master", "Inspect Sequence Master FX" }, { "track", "Track", "Inspect Selected Track FX" }, { "clip", "Clip", "Inspect Selected Clip FX" } }
    local sw_base = ultra_tb and 34 or (compact_tb and 48 or 54)
    for _, sc in ipairs(scope_defs) do
        local sw = (compact_tb and not ultra_tb and sc[1] == "master") and 52 or sw_base
        rx = rx - sw - 2
        if UI.button("kt_sc_" .. sc[1], sc[2], rx, ty, sw, 24, {
            active = KTimeline.selected_scope == sc[1],
            font = UI.fonts.xs,
            align = "center",
            tooltip = sc[3],
        }) then
            KTimeline.selected_scope = sc[1]
            state.selected_fx_id = nil
        end
    end
    local left_limit = rx - 8
    local pad_b = ultra_tb and 8 or (compact_tb and 10 or 12)

    -- Group 1: Tool Mode Buttons (clearly separated from one-shot actions, every button has a tooltip!)
    local tool_items = {
        { id = "select", lbl = ultra_tb and "Sel" or "Select", menu_lbl = "Tool: Select [V]",  tip = "Select, Move & Edge-Trim Tool [V]" },
        { id = "razor",  lbl = ultra_tb and "Cut" or "Razor",  menu_lbl = "Tool: Razor [X]",   tip = "Razor Split Tool [X]: click clip to split" },
        { id = "trim",   lbl = ultra_tb and "Trm" or "Trim",   menu_lbl = "Tool: Trim",        tip = "Trim Tool: adjust clip In/Out boundaries" },
        { id = "roll",   lbl = ultra_tb and "Rol" or "Roll",   menu_lbl = "Tool: Roll",        tip = "Roll Edit Tool: slide cut point between adjacent clips" },
        { id = "slip",   lbl = ultra_tb and "Slp" or "Slip",   menu_lbl = "Tool: Slip",        tip = "Slip Tool: shift media content inside clip duration" },
        { id = "slide",  lbl = ultra_tb and "Sld" or "Slide",  menu_lbl = "Tool: Slide",       tip = "Slide Tool: move clip between neighboring clips" },
        { id = "rate",   lbl = ultra_tb and "Rat" or "Rate",   menu_lbl = "Tool: Rate Stretch",tip = "Rate Stretch Tool: drag clip edge to change speed" },
    }
    -- Group 2: Explicit Snap & Link State Toggles + One-Shot Edit Actions
    local secondary_items = {
        {
            id = "kt_snap",
            lbl = KTimeline.snap_enabled and "Snap: ON" or "Snap: OFF",
            short_lbl = KTimeline.snap_enabled and "Snap:ON" or "Snap:OFF",
            menu_lbl = KTimeline.snap_enabled and "Snap: ON  (click to disable)" or "Snap: OFF (click to enable)",
            active = KTimeline.snap_enabled,
            ghost = true,
            tip = "Toggle magnetic snapping to playhead, markers & clip edges",
            fn = function() KTimeline.snap_enabled = not KTimeline.snap_enabled end,
        },
        {
            id = "kt_link",
            lbl = KTimeline.link_enabled and "Link: ON" or "Link: OFF",
            short_lbl = KTimeline.link_enabled and "Link:ON" or "Link:OFF",
            menu_lbl = KTimeline.link_enabled and "Link: ON  (click to disable)" or "Link: OFF (click to enable)",
            active = KTimeline.link_enabled,
            ghost = true,
            tip = "Toggle linked video/audio edit lock awareness",
            fn = function() KTimeline.link_enabled = not KTimeline.link_enabled end,
        },
        {
            id = "kt_split",
            lbl = "Split",
            menu_lbl = "Split at Playhead [S]",
            tip = "Split selected clip at playhead [S]",
            fn = function() dispatch("nle.split") end,
        },
        {
            id = "kt_rdel",
            lbl = compact_tb and "Ripple" or "Ripple Del",
            menu_lbl = "Ripple Delete Clip",
            tip = "Delete selected clip and close gap",
            fn = function() dispatch("nle.delete", true) end,
        },
        {
            id = "kt_lift",
            lbl = "Lift",
            menu_lbl = "Lift Range / Clip",
            tip = "Lift work area (or selected clip) leaving gap",
            fn = function() dispatch_lift_or_extract(false, nle, dispatch) end,
        },
        {
            id = "kt_extract",
            lbl = "Extract",
            menu_lbl = "Extract Range / Clip",
            tip = "Extract work area (or selected clip) closing gap",
            fn = function() dispatch_lift_or_extract(true, nle, dispatch) end,
        },
        {
            id = "kt_del",
            lbl = "Del",
            menu_lbl = "Delete Clip (Leave Gap)",
            tip = "Delete selected clip leaving gap",
            fn = function() dispatch("nle.delete", false) end,
        },
        {
            id = "kt_unlink",
            lbl = "Unlink",
            menu_lbl = "Unlink Audio",
            ghost = true,
            tip = "Unlink audio from selected video clip",
            fn = function() dispatch("nle.unlink") end,
        },
        {
            id = "kt_addtr",
            lbl = "+Track",
            menu_lbl = "+ Add Video Track",
            ghost = true,
            tip = "Add a new video track",
            fn = function() dispatch("nle.add_track") end,
        },
    }

    -- Measure total width to see if `[Edit ▾]` overflow button is needed!
    local edit_menu_lbl = "Edit ▾"
    local edit_menu_w = UI.fonts.xs:getWidth(edit_menu_lbl) + 14
    local total_needed = 6
    for _, t in ipairs(tool_items) do
        total_needed = total_needed + UI.fonts.xs:getWidth(t.lbl) + pad_b + 2
    end
    total_needed = total_needed + 9 -- vertical separator
    for _, ab in ipairs(secondary_items) do
        local l = compact_tb and (ab.short_lbl or ab.lbl) or ab.lbl
        total_needed = total_needed + UI.fonts.xs:getWidth(l) + pad_b + 3
    end
    local need_overflow = (x + total_needed) > left_limit
    local effective_limit = need_overflow and (left_limit - edit_menu_w - 4) or left_limit

    local overflow_items = {}
    local tx = x + 6
    for _, t in ipairs(tool_items) do
        local tw = UI.fonts.xs:getWidth(t.lbl) + pad_b
        if tx + tw <= effective_limit then
            if UI.button("kt_tool_" .. t.id, t.lbl, tx, ty, tw, 24, {
                active = KTimeline.tool == t.id,
                font = UI.fonts.xs,
                align = "center",
                tooltip = t.tip,
            }) then
                KTimeline.tool = t.id
            end
            tx = tx + tw + 2
        else
            overflow_items[#overflow_items + 1] = {
                id = "tool_" .. t.id,
                menu_lbl = t.menu_lbl,
                active = (KTimeline.tool == t.id),
                tip = t.tip,
                fn = function() KTimeline.tool = t.id end,
            }
        end
    end

    -- Crisp dotted separator between Tool Modes and Toggles / One-Shot Actions
    if tx + 8 <= effective_limit then
        UI.dotted_vline(tx + 2, ty + 2, 20)
        tx = tx + 8
    end

    for _, ab in ipairs(secondary_items) do
        local lbl = compact_tb and (ab.short_lbl or ab.lbl) or ab.lbl
        local aw = UI.fonts.xs:getWidth(lbl) + pad_b
        if tx + aw <= effective_limit then
            if UI.button(ab.id, lbl, tx, ty, aw, 24, {
                active = ab.active,
                ghost = ab.ghost,
                font = UI.fonts.xs,
                align = "center",
                tooltip = ab.tip,
            }) then
                ab.fn()
            end
            tx = tx + aw + 3
        else
            overflow_items[#overflow_items + 1] = ab
        end
    end

    if #overflow_items > 0 then
        local em_x = math.min(tx + 2, math.max(x + 6, left_limit - edit_menu_w))
        KTimeline._edit_menu_anchor = { x = em_x, y = ty, w = edit_menu_w, h = 24 }
        KTimeline._edit_menu_items = overflow_items
        if UI.button("kt_edit_overflow", edit_menu_lbl, em_x, ty, edit_menu_w, 24, {
            active = KTimeline.edit_menu_open,
            ghost = not KTimeline.edit_menu_open,
            font = UI.fonts.xs,
            align = "center",
            tooltip = "More timeline edit actions & toggles (" .. tostring(#overflow_items) .. ")",
        }) then
            KTimeline.edit_menu_open = not KTimeline.edit_menu_open
            KTimeline.context_menu = nil
        end
    else
        KTimeline.edit_menu_open = false
        KTimeline._edit_menu_anchor = nil
        KTimeline._edit_menu_items = nil
    end

    UI.dotted_hline(x, y + TOOLBAR_H, w)

    -- Optional Right Audio Mixer Strip & Responsive Track Header Width
    local mixer_w = KTimeline.show_mixer and math.min(210, math.max(130, math.floor(w * 0.28))) or 0
    local tl_w = math.max(160, w - mixer_w)
    local head_w = math.max(114, math.min(196, math.floor(tl_w * 0.22)))
    local lane_x = x + head_w
    local lane_w = math.max(60, tl_w - head_w)
    local ruler_y = y + TOOLBAR_H + 1
    KTimeline._lane_x = lane_x

    -- Compute timeline horizontal & vertical content extents for scrollbars (UX-24, G-011)
    local vtracks = nle.tracks or {}
    local atracks = nle.audio_tracks or {}
    local glitch_group = active_glitch and active_glitch.fx and active_glitch.fx.glitch_group or nil
    local glitch_clock_offset = (glitch_group and glitch_group.clock == "clip_local" and active_glitch and active_glitch.clip_start) or 0
    local ev_tracks = (show_event_lane and glitch_group and type(glitch_group.event_tracks) == "table") and glitch_group.event_tracks or {}
    local ev_lane_rows = show_event_lane and math.max(1, #ev_tracks) or 0

    local max_frame = math.max(st.nle_total_frames or 150, cur_f + 30, (nle.work_out or 0) + 30)
    for _, tr in ipairs(vtracks) do
        for _, c in ipairs(tr.clips or {}) do
            local e = (c.timeline_start or 0) + clip_dur(c, pfps) + 60
            if e > max_frame then max_frame = e end
        end
    end
    for _, atr in ipairs(atracks) do
        for _, ac in ipairs(atr.clips or {}) do
            local e = (ac.timeline_start or 0) + clip_dur(ac, pfps) + 60
            if e > max_frame then max_frame = e end
        end
    end
    for _, etr in ipairs(ev_tracks) do
        for _, ev in ipairs(etr.events or {}) do
            local e = glitch_clock_offset + (ev.start_frame or 0) + math.max(1, ev.duration or 1) + 60
            if e > max_frame then max_frame = e end
        end
    end

    local content_w = math.max(lane_w, max_frame * KTimeline.px_per_frame)
    KTimeline._max_scroll_x = math.max(0, content_w - lane_w)
    KTimeline.scroll_x = clamp(KTimeline.scroll_x or 0, 0, KTimeline._max_scroll_x)

    local hsb_h = (KTimeline._max_scroll_x > 1) and 11 or 0
    local tracks_y = ruler_y + RULER_H
    local tracks_h = math.max(48, (y + h) - tracks_y - hsb_h)

    local content_h = ev_lane_rows * EVTRACK_H + #vtracks * VTRACK_H + #atracks * ATRACK_H + 8
    KTimeline._max_scroll_y = math.max(0, content_h - tracks_h)
    KTimeline.scroll_y = clamp(KTimeline.scroll_y or 0, 0, KTimeline._max_scroll_y)

    -- UX-24: Register visible scroll region `"timeline_body"` (Ctrl+wheel zoom, Shift+wheel vertical, wheel horizontal!)
    UI.register_scroll_region("timeline_body", x, ruler_y, tl_w, math.max(20, (y + h) - ruler_y), 10, function(dy, dx)
        local ctrl = love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl")
        local shift = love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")
        if ctrl then
            local f = dy > 0 and 1.22 or (1 / 1.22)
            zoom_timeline_at(KTimeline.px_per_frame * f, UI.mx, lane_x)
        elseif shift and KTimeline._max_scroll_y > 0 then
            KTimeline.scroll_y = clamp((KTimeline.scroll_y or 0) - dy * 36, 0, KTimeline._max_scroll_y)
        else
            local delta = (dx and math.abs(dx) > 1e-4) and (dx * 56) or (-dy * 56)
            KTimeline.scroll_x = clamp((KTimeline.scroll_x or 0) + delta, 0, KTimeline._max_scroll_x)
        end
        return true
    end)

    local menu_blocking = (KTimeline.edit_menu_open == true) or (KTimeline.context_menu ~= nil)

    -- 2. Time Ruler & Playhead Scrubbing
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, ruler_y, tl_w, RULER_H)
    UI.dotted_hline(x, ruler_y + RULER_H - 1, tl_w)
    UI.dotted_vline(lane_x, ruler_y, h - TOOLBAR_H)

    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    local tc_corner = string.format("%s · %df", st.smpte_tc or "00:00:00:00", cur_f)
    love.graphics.print(UI.truncate(UI.fonts.xs, tc_corner, math.max(24, head_w - 12)), x + 6, ruler_y + 4)

    -- Ruler ticks + Playhead grabbable head handle
    local ph_x = math.floor(frame_to_x(cur_f, lane_x))
    local ph_visible = (ph_x >= lane_x - 8 and ph_x <= lane_x + lane_w + 8)
    local is_scrubbing = (KTimeline.drag and KTimeline.drag.mode == "scrub")
    local hov_ph_head = (not menu_blocking) and ph_visible
        and UI.in_rect(ph_x - 11, ruler_y - 2, 22, RULER_H + 6)
        and (UI.active_id == nil)
    local hov_ruler = (not menu_blocking) and UI.in_rect(lane_x, ruler_y, lane_w, RULER_H) and (UI.active_id == nil)

    UI.push_clip(lane_x, ruler_y, lane_w, RULER_H)
    local step_f = math.max(1, math.floor(60 / math.max(0.05, KTimeline.px_per_frame)))
    step_f = math.max(1, math.floor((step_f + 4) / 5) * 5)
    local start_f = math.floor(KTimeline.scroll_x / math.max(0.05, KTimeline.px_per_frame) / step_f) * step_f
    local end_f = start_f + math.ceil(lane_w / math.max(0.05, KTimeline.px_per_frame)) + step_f
    for f = start_f, end_f, step_f do
        local fx = math.floor(frame_to_x(f, lane_x))
        UI.set_color(UI.theme.border_dotted)
        love.graphics.rectangle("fill", fx, ruler_y + 12, 1, 10)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(tostring(f), fx + 3, ruler_y + 2)
    end
    -- Work area highlight bar with crisp In/Out bracket markers
    if nle.work_in and nle.work_out and nle.work_out > nle.work_in then
        local wx1 = math.max(lane_x, frame_to_x(nle.work_in, lane_x))
        local wx2 = math.min(lane_x + lane_w, frame_to_x(nle.work_out, lane_x))
        if wx2 > wx1 then
            UI.set_color(UI.theme.accent or UI.theme.kf_active, 0.32)
            love.graphics.rectangle("fill", wx1, ruler_y, math.max(2, wx2 - wx1), 5)
            UI.set_color(UI.theme.accent or UI.theme.kf_active)
            love.graphics.rectangle("fill", math.floor(wx1), ruler_y, 2, 10)
            love.graphics.rectangle("fill", math.floor(wx2 - 2), ruler_y, 2, 10)
        end
    end

    -- Active RAM Preview Cache bar along bottom edge of ruler (emerald green = cached for full-FPS playback)
    local cranges = state.status and state.status.cached_frame_ranges
    if cranges and #cranges > 0 then
        love.graphics.setColor(0.18, 0.85, 0.56, 0.88)
        for _, rg in ipairs(cranges) do
            local cx1 = math.max(lane_x, frame_to_x(rg[1], lane_x))
            local cx2 = math.min(lane_x + lane_w, frame_to_x(rg[2] + 1, lane_x))
            if cx2 > cx1 then
                love.graphics.rectangle("fill", cx1, ruler_y + RULER_H - 3, math.max(2, cx2 - cx1), 3)
            end
        end
    end

    -- Timeline markers vertical pin triangles on ruler (G-011 marker snapping clarity!)
    for _, m in ipairs(nle.markers or {}) do
        local mf = m.frame or 0
        local mx_m = math.floor(frame_to_x(mf, lane_x))
        if mx_m >= lane_x - 8 and mx_m <= lane_x + lane_w + 8 then
            local mc = (type(m.color) == "table" and #m.color >= 3) and m.color or { 235, 190, 50 }
            local mr, mg, mb = mc[1] / 255, mc[2] / 255, mc[3] / 255
            if m.duration and m.duration > 0 then
                local mdw = math.max(2, m.duration * KTimeline.px_per_frame)
                love.graphics.setColor(mr, mg, mb, 0.30)
                love.graphics.rectangle("fill", mx_m, ruler_y + 1, mdw, 4)
            end
            love.graphics.setColor(mr, mg, mb, 0.96)
            love.graphics.polygon("fill",
                mx_m - 5, ruler_y + 1,
                mx_m + 5, ruler_y + 1,
                mx_m,     ruler_y + 10
            )
            love.graphics.rectangle("fill", mx_m, ruler_y + 10, 1, RULER_H - 10)
            if UI.in_rect(mx_m - 6, ruler_y, 12, RULER_H) and not hov_ph_head then
                UI.set_tooltip(string.format("Marker: %s (f%d)", tostring(m.name or "Marker"), mf))
            end
        end
    end

    -- Grabbable Playhead Head (inverted pentagon shield handle right on top of the playhead stem!)
    if ph_visible then
        local hx = ph_x + 1 -- aligned to the 2px stem center (ph_x .. ph_x+1)
        local top_y = ruler_y + 1
        local mid_y = ruler_y + 13
        local tip_y = ruler_y + RULER_H
        local hw = 7
        local ph_poly = {
            hx - hw, top_y,
            hx + hw, top_y,
            hx + hw, mid_y,
            hx,      tip_y,
            hx - hw, mid_y,
        }
        -- Fill with bright accent (brightens further on hover or active scrub)
        if is_scrubbing or hov_ph_head then
            UI.set_color(UI.theme.text)
        else
            UI.set_color(UI.theme.accent or UI.theme.border_solid)
        end
        love.graphics.polygon("fill", ph_poly)
        UI.set_color(UI.theme.bg, 0.85)
        love.graphics.setLineWidth(1)
        love.graphics.polygon("line", ph_poly)
        -- Tactile vertical grip notch inside the cap
        UI.set_color(UI.theme.bg, 0.75)
        love.graphics.rectangle("fill", hx - 1, top_y + 3, 2, 7)
    end
    UI.pop_clip()

    if is_scrubbing then
        UI.set_cursor("sizewe", 8)
    elseif hov_ph_head or hov_ruler then
        UI.set_cursor("hand", 5)
        UI.set_tooltip("Drag playhead handle or click ruler to scrub timeline")
    end

    if (not menu_blocking) and (hov_ph_head or hov_ruler) and UI.pressed and UI.active_id == nil then
        KTimeline.drag = { mode = "scrub" }
        dispatch("playback.seek", x_to_frame(UI.mx, lane_x))
    end

    -- 3. Glitch Event Track Lane (G-011) + Video + Audio Track Lanes
    local vsb_reserve = (KTimeline._max_scroll_y > 1) and 8 or 0
    local lane_draw_w = math.max(40, lane_w - vsb_reserve)

    UI.push_clip(x, tracks_y, tl_w - vsb_reserve, tracks_h)

    local ry = tracks_y - KTimeline.scroll_y
    local changed_track_flags = false

    -- 3a. Compact Glitch Event Track Lane right above the video tracks (G-011)
    if show_event_lane then
        local rows_to_draw = math.max(1, #ev_tracks)
        for eti = 1, rows_to_draw do
            local etr = ev_tracks[eti]
            UI.set_color(UI.theme.surface_hi or UI.theme.surface)
            love.graphics.rectangle("fill", x, ry, head_w - 1, EVTRACK_H)
            UI.dotted_hline(x, ry + EVTRACK_H - 1, tl_w - vsb_reserve)

            love.graphics.setFont(UI.fonts.xs)
            local add_ev_w = (head_w < 140) and 38 or 52
            local ev_hdr_lbl
            if not active_glitch then
                ev_hdr_lbl = "EVT: No Glitch FX"
            elseif etr then
                local mode_tag = (etr.mode and etr.mode ~= "authored") and (" [" .. tostring(etr.mode):sub(1, 3):upper() .. "]") or ""
                ev_hdr_lbl = "EVT: " .. tostring(etr.name or ("Track " .. eti)) .. mode_tag
            else
                ev_hdr_lbl = "EVT: " .. tostring(active_glitch.fx.name or "Glitch")
            end
            UI.set_color(active_glitch and (UI.theme.accent or UI.theme.text) or UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, ev_hdr_lbl, math.max(18, head_w - add_ev_w - 12)), x + 6, ry + 10)

            if active_glitch then
                if UI.button("kt_add_ev_" .. eti, (head_w < 140) and "+Evt" or "+ Event", x + head_w - add_ev_w - 4, ry + 6, add_ev_w, 22, {
                    primary = (etr == nil or #(etr.events or {}) == 0),
                    ghost = (etr ~= nil and #(etr.events or {}) > 0),
                    font = UI.fonts.xs,
                    align = "center",
                    tooltip = "Add new Glitch Burst Event at current playhead (f" .. tostring(cur_f) .. ")",
                }) then
                    local gg = ensure_glitch_group_events(active_glitch.fx)
                    add_burst_event_at(gg, eti, cur_f - glitch_clock_offset)
                    changed_track_flags = true
                end
            end

            -- Event lane background
            love.graphics.setColor(0.05, 0.08, 0.10, 1.0)
            love.graphics.rectangle("fill", lane_x, ry, lane_draw_w, EVTRACK_H - 1)

            UI.push_clip(lane_x, tracks_y, lane_draw_w, tracks_h)
            if not active_glitch then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print("Select a clip/track/master with an AdvancedGlitch effect to edit burst events.", lane_x + 8, ry + 10)
            elseif etr then
                local ev_list = etr.events or {}
                if #ev_list == 0 and etr.mode and etr.mode ~= "authored" then
                    local bake_bw = 54
                    local msg_avail = math.max(40, lane_draw_w - bake_bw - 24)
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text_dim)
                    love.graphics.print(
                        UI.truncate(UI.fonts.xs, string.format("Procedural [%s] track — click Bake or + Event", tostring(etr.mode)), msg_avail),
                        lane_x + 8, ry + 10
                    )
                    if UI.button("kt_ev_bake_lane_" .. eti, "Bake", lane_x + lane_draw_w - bake_bw - 6, ry + 6, bake_bw, 22, {
                        ghost = true,
                        font = UI.fonts.xs,
                        align = "center",
                        tooltip = "Bake procedural events into editable authored event blocks",
                    }) then
                        dispatch("glitch.bake_events", {
                            comp_id = active_glitch.comp_id,
                            clip_id = active_glitch.clip_id,
                            scope = active_glitch.scope,
                            owner_id = active_glitch.owner_id or 0,
                            effect_id = active_glitch.fx and active_glitch.fx.id or nil,
                            track_id = etr.id,
                            start_frame = nle.work_in or 0,
                            end_frame = (nle.work_out and nle.work_out > (nle.work_in or 0)) and (nle.work_out - 1) or math.max(1, (st.nle_total_frames or 150)) - 1,
                        })
                    end
                end
                for ei, ev in ipairs(ev_list) do
                    local dg = KTimeline.drag
                    local is_drag_ev = dg and (dg.mode == "ev_move" or dg.mode == "ev_resize") and dg.ev_track == etr and dg.ev_idx == ei
                    local ev_local_s = is_drag_ev and dg.preview_start or (ev.start_frame or 0)
                    local ev_dur = is_drag_ev and dg.preview_dur or math.max(1, tonumber(ev.duration) or 1)
                    local ev_seq_s = glitch_clock_offset + ev_local_s
                    local ex1 = frame_to_x(ev_seq_s, lane_x)
                    local ew = math.max(10, ev_dur * KTimeline.px_per_frame)
                    local is_sel_ev = (KTimeline.selected_event_id == ev.id)
                    local ec = (type(ev.color) == "table" and #ev.color >= 3) and ev.color or { 36, 221, 235 }
                    local er, eg, eb = ec[1] / 255, ec[2] / 255, ec[3] / 255
                    local muted = (ev.muted == true) or (etr.muted == true)

                    local ey = ry + 3
                    local eh = EVTRACK_H - 7
                    local fill_a = muted and 0.12 or (is_sel_ev and 0.42 or 0.26)
                    love.graphics.setColor(er, eg, eb, fill_a)
                    love.graphics.rectangle("fill", ex1, ey, ew, eh)

                    -- Peak height indicator + attack/release envelope slope lines!
                    local peak_norm = clamp((tonumber(ev.peak) or 1.0) / 1.5, 0.08, 1.0)
                    local bot_y = ey + eh - 1
                    local peak_y = bot_y - (eh - 3) * peak_norm
                    local att_f = clamp(tonumber(ev.attack) or 0, 0, ev_dur)
                    local rel_f = clamp(tonumber(ev.release) or 0, 0, math.max(0, ev_dur - att_f))
                    local att_w = (att_f / math.max(1, ev_dur)) * ew
                    local rel_w = (rel_f / math.max(1, ev_dur)) * ew
                    local sus_x1 = ex1 + att_w
                    local sus_x2 = math.max(sus_x1, ex1 + ew - rel_w)

                    -- Subtle peak bar fill under envelope plateau
                    love.graphics.setColor(er, eg, eb, muted and 0.14 or 0.22)
                    love.graphics.rectangle("fill", sus_x1, peak_y, math.max(1, sus_x2 - sus_x1), bot_y - peak_y)

                    -- Crisp attack -> peak sustain -> release slope polyline
                    love.graphics.setColor(er, eg, eb, muted and 0.35 or 0.96)
                    love.graphics.setLineWidth(1.5)
                    love.graphics.line(ex1, bot_y, sus_x1, peak_y, sus_x2, peak_y, ex1 + ew, bot_y)
                    love.graphics.setLineWidth(1)

                    -- Border & right resize handle
                    local border_c = muted and UI.theme.text_muted or (is_sel_ev and UI.theme.text or { er, eg, eb, 0.90 })
                    if is_sel_ev then
                        UI.solid_rect_outline(ex1, ey, ew, eh, border_c)
                    else
                        UI.dotted_rect(ex1, ey, ew, eh, border_c)
                    end
                    if ew >= 12 then
                        love.graphics.setColor(er, eg, eb, muted and 0.35 or 0.92)
                        love.graphics.rectangle("fill", math.floor(ex1 + ew - 3), ey + 1, 3, eh - 2)
                    end

                    -- Event block label
                    local ev_tx = math.max(lane_x + 2, ex1 + 4)
                    local ev_avail = (ex1 + ew) - ev_tx - 5
                    if ev_avail > 10 then
                        love.graphics.setFont(UI.fonts.xs)
                        UI.set_color(muted and UI.theme.text_muted or UI.theme.text)
                        local lbl = (muted and "[M] " or "") .. tostring(ev.name or ev.id or "Burst")
                        love.graphics.print(UI.truncate(UI.fonts.xs, lbl, ev_avail), ev_tx, ey + 5)
                    end

                    -- Hit-test event block (move, right-edge resize, right-click context menu)
                    local vis_ex = math.max(lane_x, ex1)
                    local vis_ew = math.min(ex1 + ew, lane_x + lane_draw_w) - vis_ex
                    local in_ev = (vis_ew > 0) and UI.in_rect(vis_ex, ey, vis_ew, eh)
                    local in_ev_edge_r = in_ev and ((ex1 + ew) - UI.mx) <= 7

                    if (not menu_blocking) and in_ev and UI.active_id == nil then
                        if in_ev_edge_r then
                            UI.set_cursor("sizewe", 5)
                            UI.set_tooltip(string.format("%s (%df, seed=%d) — Drag right edge to resize duration without reseeding", tostring(ev.name or "Burst"), ev_dur, tonumber(ev.seed) or 1))
                        else
                            UI.set_cursor("hand", 4)
                            UI.set_tooltip(string.format("%s [f%d..%d, peak=%.2f, seed=%d] — Drag to move, Right-click for options", tostring(ev.name or "Burst"), ev_local_s, ev_local_s + ev_dur, tonumber(ev.peak) or 1.0, tonumber(ev.seed) or 1))
                        end
                    end

                    if (not menu_blocking) and in_ev and UI.r_pressed and UI.active_id == nil then
                        KTimeline.selected_event_id = ev.id
                        KTimeline.selected_event_track_idx = eti
                        KTimeline.context_menu = {
                            kind = "glitch_event",
                            x = UI.mx,
                            y = UI.my,
                            ev_track = etr,
                            ev_track_idx = eti,
                            ev_idx = ei,
                            ev_id = ev.id,
                            fx = active_glitch.fx,
                            fx_ctx = active_glitch,
                        }
                        KTimeline.edit_menu_open = false
                    elseif (not menu_blocking) and in_ev and UI.pressed and UI.active_id == nil then
                        KTimeline.selected_event_id = ev.id
                        KTimeline.selected_event_track_idx = eti
                        KTimeline.drag = {
                            mode = in_ev_edge_r and "ev_resize" or "ev_move",
                            ev_track = etr,
                            ev_idx = ei,
                            ev = ev,
                            fx = active_glitch.fx,
                            clock_offset = glitch_clock_offset,
                            orig_start = ev.start_frame or 0,
                            orig_dur = math.max(1, tonumber(ev.duration) or 1),
                            start_mx = UI.mx,
                            preview_start = ev.start_frame or 0,
                            preview_dur = math.max(1, tonumber(ev.duration) or 1),
                            snap_frame = nil,
                        }
                    end
                end
            end
            UI.pop_clip()
            ry = ry + EVTRACK_H
        end
    end

    -- Video Tracks (top down: highest track index on top, like Kdenlive/Premiere)
    local hdr_btn_w = (head_w < 140) and 19 or 24
    local hdr_gap = (head_w < 140) and 2 or 4
    local hdr_btns_total = hdr_btn_w * 3 + hdr_gap * 2 + 6
    local show_waveforms = (not state.prefs) or (not state.prefs.editor) or (state.prefs.editor.show_waveforms ~= false)

    for ti = #vtracks, 1, -1 do
        local tr = vtracks[ti]
        local sel_tr = (KTimeline.selected_track_idx == ti)
        UI.set_color(sel_tr and UI.theme.surface_hi or UI.theme.surface)
        love.graphics.rectangle("fill", x, ry, head_w - 1, VTRACK_H)
        UI.dotted_hline(x, ry + VTRACK_H - 1, tl_w - vsb_reserve)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(tr.locked and UI.theme.danger or UI.theme.text)
        local tr_lbl = (tr.name or ("V" .. ti)) .. (tr.locked and " [L]" or "")
        local tr_lbl_w = math.max(18, head_w - hdr_btns_total - 10)
        love.graphics.print(UI.truncate(UI.fonts.xs, tr_lbl, tr_lbl_w), x + 6, ry + 11)
        local in_tr_hdr = UI.in_rect(x, ry, math.max(20, head_w - hdr_btns_total), VTRACK_H)
        if (not menu_blocking) and in_tr_hdr and UI.pressed then
            KTimeline.selected_track_idx = ti
        elseif (not menu_blocking) and in_tr_hdr and UI.r_pressed then
            KTimeline.selected_track_idx = ti
            KTimeline.context_menu = { kind = "track", x = UI.mx, y = UI.my, track_i = ti, track_id = tr.id }
            KTimeline.edit_menu_open = false
        end
        local b1x = x + head_w - hdr_btns_total + 2
        if UI.button("vt_vis_" .. ti, tr.visible ~= false and "V" or "·", b1x, ry + 8, hdr_btn_w, 22, { active = tr.visible ~= false, ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Toggle track visibility" }) then
            tr.visible = not (tr.visible ~= false); changed_track_flags = true
        end
        if UI.button("vt_solo_" .. ti, "S", b1x + hdr_btn_w + hdr_gap, ry + 8, hdr_btn_w, 22, { active = tr.solo == true, ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Solo track" }) then
            tr.solo = not (tr.solo == true); changed_track_flags = true
        end
        if UI.button("vt_lock_" .. ti, "L", b1x + (hdr_btn_w + hdr_gap) * 2, ry + 8, hdr_btn_w, 22, { active = tr.locked == true, danger = tr.locked == true, ghost = not tr.locked, font = UI.fonts.xs, align = "center", tooltip = "Lock/unlock track" }) then
            tr.locked = not (tr.locked == true); changed_track_flags = true
        end

        -- Track background lane
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", lane_x, ry, lane_draw_w, VTRACK_H - 1)

        -- Clips on this video track (clipped strictly to lane bounds!)
        UI.push_clip(lane_x, tracks_y, lane_draw_w, tracks_h)
        local auto_clip_palette = {
            { 36, 178, 152 }, -- Teal
            { 66, 135, 245 }, -- Cobalt
            { 156, 98, 240 }, -- Violet
            { 230, 76, 118 }, -- Rose
            { 238, 168, 48 }, -- Amber
            { 82, 198, 108 }, -- Emerald
            { 236, 112, 70 }, -- Coral
            { 118, 134, 158 },-- Slate
        }
        for ci_clip, clip in ipairs(tr.clips or {}) do
            local dur = clip_dur(clip, pfps)
            local cx1 = frame_to_x(clip.timeline_start or 0, lane_x)
            local cw = math.max(8, dur * KTimeline.px_per_frame)
            local is_sel = (KTimeline.selected_clip_id == clip.id)
            local is_comp = (clip.clip_kind == "composition")
            local c_rgb = (type(clip.color) == "table" and #clip.color >= 3) and clip.color
                or auto_clip_palette[((tonumber(clip.id) or ci_clip) % #auto_clip_palette) + 1]
            if clip.offline then
                UI.set_color(UI.theme.danger_bg)
                love.graphics.rectangle("fill", cx1, ry + 3, cw, VTRACK_H - 7)
            else
                -- Distinct custom or auto clip color tint + crisp saturated top/left accent stripe!
                local boost = is_sel and 0.42 or 0.28
                love.graphics.setColor((c_rgb[1] / 255) * boost + 0.06, (c_rgb[2] / 255) * boost + 0.06, (c_rgb[3] / 255) * boost + 0.07, 1.0)
                love.graphics.rectangle("fill", cx1, ry + 3, cw, VTRACK_H - 7)
                love.graphics.setColor(c_rgb[1] / 255, c_rgb[2] / 255, c_rgb[3] / 255, 0.92)
                love.graphics.rectangle("fill", math.floor(cx1), ry + 3, math.min(4, cw), VTRACK_H - 7)
            end
            if is_sel then
                local outline_c = clip.offline and UI.theme.danger or { c_rgb[1] / 255, c_rgb[2] / 255, c_rgb[3] / 255, 1.0 }
                UI.solid_rect_outline(cx1, ry + 3, cw, VTRACK_H - 7, outline_c)
                -- Crisp left/right trim handles on selected clip
                if cw >= 18 then
                    UI.set_color(outline_c)
                    love.graphics.rectangle("fill", math.floor(cx1 + 1), ry + 4, 3, VTRACK_H - 9)
                    love.graphics.rectangle("fill", math.floor(cx1 + cw - 4), ry + 4, 3, VTRACK_H - 9)
                end
            else
                UI.dotted_rect(cx1, ry + 3, cw, VTRACK_H - 7)
            end

            -- G-025: Crisp cyan diagonal transition wedge + badge + right-edge duration drag handle!
            local tr_in = clip.transition_in
            local tr_w = 0
            local in_tr_handle = false
            if tr_in then
                local is_drag_tr = KTimeline.drag and KTimeline.drag.mode == "tr_resize" and KTimeline.drag.clip_id == clip.id and KTimeline.drag.track_id == tr.id
                local tr_dur = is_drag_tr and KTimeline.drag.preview_tr_dur or math.max(1, tonumber(tr_in.duration_frames) or 15)
                tr_w = math.max(10, math.min(cw, tr_dur * KTimeline.px_per_frame))
                local cy_top = ry + 3
                local cy_bot = ry + VTRACK_H - 4
                love.graphics.setColor(0.14, 0.87, 0.92, is_drag_tr and 0.46 or 0.30)
                love.graphics.polygon("fill", cx1, cy_top, cx1 + tr_w, cy_top, cx1, cy_bot)
                love.graphics.setColor(0.14, 0.87, 0.92, 0.96)
                love.graphics.setLineWidth(1.5)
                love.graphics.line(cx1, cy_bot, cx1 + tr_w, cy_top)
                love.graphics.setLineWidth(1)
                -- Draggable right handle on transition wedge
                local hx = math.floor(cx1 + tr_w - 2)
                love.graphics.setColor(0.14, 0.87, 0.92, 0.98)
                love.graphics.rectangle("fill", hx, cy_top, 3, cy_bot - cy_top)

                local tr_lbl_txt = string.format("[TR: %s %df]", transition_label(tr_in), tr_dur)
                local bdg_x = math.max(lane_x + 2, cx1 + 4)
                local bdg_avail = math.max(0, (cx1 + cw) - bdg_x - 4)
                if bdg_avail > 14 then
                    love.graphics.setFont(UI.fonts.xs)
                    local tr_trunc = UI.truncate(UI.fonts.xs, tr_lbl_txt, bdg_avail)
                    local bw_tr = UI.fonts.xs:getWidth(tr_trunc) + 6
                    love.graphics.setColor(0.05, 0.16, 0.20, 0.90)
                    love.graphics.rectangle("fill", bdg_x, cy_top + 1, math.min(bw_tr, bdg_avail), 13)
                    love.graphics.setColor(0.32, 0.94, 0.98, 1.0)
                    love.graphics.print(tr_trunc, bdg_x + 3, cy_top + 1)
                end

                local h_vis_x = math.max(lane_x, cx1 + tr_w - 6)
                local h_vis_r = math.min(lane_x + lane_draw_w, cx1 + tr_w + 6)
                in_tr_handle = (h_vis_r > h_vis_x) and UI.in_rect(h_vis_x, cy_top, h_vis_r - h_vis_x, cy_bot - cy_top)
                if (not menu_blocking) and in_tr_handle and UI.active_id == nil then
                    UI.set_cursor("sizewe", 6)
                    UI.set_tooltip(string.format("Drag to resize transition duration: %s (%df)", transition_label(tr_in), tr_dur))
                end
            end

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(clip.offline and UI.theme.danger or UI.theme.text)
            local badge = (is_comp and "[COMP] " or "") .. (clip.sync_group and "[L] " or "") .. (clip.reverse and "[REV] " or "")
            local spd_tag = (clip.speed and math.abs(clip.speed - 1.0) > 0.01) and string.format(" %.2fx", clip.speed) or ""
            local fx_tag = (clip.effects and #clip.effects > 0) and (" [" .. #clip.effects .. " FX]") or ""
            local pad_r = is_sel and 6 or 4
            local text_x = math.max(lane_x + 2, cx1 + (is_sel and 6 or 4))
            local avail_w = (cx1 + cw) - text_x - pad_r
            if avail_w > 6 then
                local text_y = tr_in and (ry + 18) or (ry + 11)
                love.graphics.print(UI.truncate(UI.fonts.xs, badge .. (clip.name or "Clip") .. spd_tag .. fx_tag, avail_w), text_x, text_y)
            end

            -- Hit-test transition handle, clip left-click (select / razor / drag) AND right-click (context menu — UX-24!)
            local vis_x = math.max(lane_x, cx1)
            local vis_w = math.min(cx1 + cw, lane_x + lane_draw_w) - vis_x
            local in_clip = (vis_w > 0) and UI.in_rect(vis_x, ry + 3, vis_w, VTRACK_H - 7)

            if (not menu_blocking) and in_tr_handle and tr_in and UI.pressed and UI.active_id == nil then
                KTimeline.selected_track_idx = ti
                KTimeline.selected_clip_id = clip.id
                KTimeline.selected_scope = "clip"
                if tr.locked then
                    KTimeline.drag = { mode = "locked_flash", clip = clip, locked_warn = "Track is locked!" }
                else
                    local orig_tr = math.max(1, tonumber(tr_in.duration_frames) or 15)
                    KTimeline.drag = {
                        mode = "tr_resize",
                        track_idx = ti,
                        track_id = tr.id,
                        clip_id = clip.id,
                        clip = clip,
                        tr = tr_in,
                        orig_tr_dur = orig_tr,
                        max_tr_dur = math.max(1, dur),
                        start_mx = UI.mx,
                        preview_tr_dur = orig_tr,
                    }
                end
            elseif (not menu_blocking) and in_clip and UI.r_pressed and UI.active_id == nil then
                KTimeline.selected_track_idx = ti
                KTimeline.selected_clip_id = clip.id
                KTimeline.selected_scope = "clip"
                state.selected_fx_id = nil
                KTimeline.context_menu = {
                    kind = "clip",
                    x = UI.mx,
                    y = UI.my,
                    track_id = tr.id,
                    track_idx = ti - 1,
                    clip_id = clip.id,
                    clip = clip,
                    is_comp = (is_comp and clip.source_comp_id ~= nil),
                }
                KTimeline.edit_menu_open = false
            elseif (not menu_blocking) and in_clip and UI.pressed and UI.active_id == nil then
                KTimeline.selected_track_idx = ti
                KTimeline.selected_clip_id = clip.id
                KTimeline.selected_scope = "clip"
                state.selected_fx_id = nil

                if KTimeline.tool == "razor" then
                    local split_f = x_to_frame(UI.mx, lane_x)
                    dispatch("nle.command", { op = "split", track_id = tr.id, clip_id = clip.id, frame = split_f })
                elseif tr.locked or is_linked_audio_locked(nle, clip.sync_group) then
                    KTimeline.drag = { mode = "locked_flash", clip = clip, locked_warn = "Track or linked audio track is locked!" }
                else
                    local edge_l = (UI.mx - cx1) < 8
                    local edge_r = ((cx1 + cw) - UI.mx) < 8
                    local dmode = "move"
                    local roll_left_id, roll_right_id = nil, nil
                    if KTimeline.tool == "roll" then
                        -- Find adjacent clip on this track for real Roll Edit (S04-005 / NLE-01!)
                        local c_start = clip.timeline_start or 0
                        local c_end = c_start + dur
                        local click_right_half = (UI.mx >= cx1 + cw * 0.5)
                        for _, other in ipairs(tr.clips or {}) do
                            if other.id ~= clip.id then
                                local o_s = other.timeline_start or 0
                                local o_e = o_s + clip_dur(other, pfps)
                                if click_right_half and math.abs(o_s - c_end) <= 1 then
                                    roll_left_id, roll_right_id = clip.id, other.id
                                    dmode = "roll"
                                    break
                                elseif (not click_right_half) and math.abs(o_e - c_start) <= 1 then
                                    roll_left_id, roll_right_id = other.id, clip.id
                                    dmode = "roll"
                                    break
                                end
                            end
                        end
                    elseif KTimeline.tool == "slip" then dmode = "slip"
                    elseif KTimeline.tool == "slide" then dmode = "slide"
                    elseif KTimeline.tool == "rate" then dmode = "rate"
                    elseif KTimeline.tool == "trim" then
                        dmode = (UI.mx < cx1 + cw * 0.5) and "trim_in" or "trim_out"
                    elseif edge_l then dmode = "trim_in"
                    elseif edge_r then dmode = "trim_out"
                    end
                    KTimeline.drag = {
                        mode = dmode,
                        track_idx = ti,
                        track_id = tr.id,
                        clip_id = clip.id,
                        clip = clip,
                        left_clip_id = roll_left_id,
                        right_clip_id = roll_right_id,
                        roll_delta = 0,
                        orig_start = clip.timeline_start or 0,
                        orig_in = clip.in_frame or 0,
                        orig_out = clip.out_frame or 1,
                        orig_dur = dur,
                        start_mx = UI.mx,
                        preview_start = clip.timeline_start or 0,
                        preview_in = clip.in_frame or 0,
                        preview_out = clip.out_frame or 1,
                        preview_dur = dur,
                        snap_frame = nil,
                    }
                end
            end
        end

        -- Draw Ghost Preview Box if dragging a clip on this track (NEVER mutates live project mid-drag!)
        if KTimeline.drag and KTimeline.drag.track_idx == ti
            and KTimeline.drag.mode ~= "scrub"
            and KTimeline.drag.mode ~= "locked_flash"
            and KTimeline.drag.mode ~= "tr_resize"
            and KTimeline.drag.mode ~= "ev_move"
            and KTimeline.drag.mode ~= "ev_resize"
        then
            local dg = KTimeline.drag
            local gx = frame_to_x(dg.preview_start, lane_x)
            local gw = math.max(8, dg.preview_dur * KTimeline.px_per_frame)
            UI.set_color(UI.theme.kf_active, 0.25)
            love.graphics.rectangle("fill", gx, ry + 2, gw, VTRACK_H - 5)
            UI.solid_rect_outline(gx, ry + 2, gw, VTRACK_H - 5, UI.theme.kf_active)
        end
        UI.pop_clip()
        ry = ry + VTRACK_H
    end

    -- Audio Tracks
    for ai, atr in ipairs(atracks) do
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", x, ry, head_w - 1, ATRACK_H)
        UI.dotted_hline(x, ry + ATRACK_H - 1, tl_w - vsb_reserve)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(atr.locked and UI.theme.danger or UI.theme.text_dim)
        local albl_w = math.max(18, head_w - hdr_btns_total - 10)
        love.graphics.print(UI.truncate(UI.fonts.xs, (atr.name or ("A" .. ai)) .. (atr.locked and " [L]" or ""), albl_w), x + 6, ry + 9)
        local b1x = x + head_w - hdr_btns_total + 2
        if UI.button("at_m_" .. ai, "M", b1x, ry + 5, hdr_btn_w, 22, { active = atr.muted == true, danger = atr.muted == true, ghost = not atr.muted, font = UI.fonts.xs, align = "center", tooltip = "Mute audio track" }) then
            atr.muted = not (atr.muted == true); changed_track_flags = true
        end
        if UI.button("at_s_" .. ai, "S", b1x + hdr_btn_w + hdr_gap, ry + 5, hdr_btn_w, 22, { active = atr.solo == true, ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Solo audio track" }) then
            atr.solo = not (atr.solo == true); changed_track_flags = true
        end
        if UI.button("at_l_" .. ai, "L", b1x + (hdr_btn_w + hdr_gap) * 2, ry + 5, hdr_btn_w, 22, { active = atr.locked == true, danger = atr.locked == true, ghost = not atr.locked, font = UI.fonts.xs, align = "center", tooltip = "Lock audio track" }) then
            atr.locked = not (atr.locked == true); changed_track_flags = true
        end

        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", lane_x, ry, lane_draw_w, ATRACK_H - 1)
        UI.push_clip(lane_x, tracks_y, lane_draw_w, tracks_h)
        for _, ac in ipairs(atr.clips or {}) do
            local adur = clip_dur(ac, pfps)
            local ax1 = frame_to_x(ac.timeline_start or 0, lane_x)
            local aw = math.max(8, adur * KTimeline.px_per_frame)
            UI.set_color(UI.theme.accent_bg)
            love.graphics.rectangle("fill", ax1, ry + 3, aw, ATRACK_H - 7)
            if show_waveforms and aw >= 16 and ac.path and ac.path ~= "" and state.bridge then
                local peaks = KTimeline._peak_cache[ac.path]
                if peaks == nil then
                    local res = state.bridge:get_audio_peaks(ac.path)
                    peaks = (type(res) == "table" and (res.peaks or res)) or false
                    KTimeline._peak_cache[ac.path] = peaks
                end
                if type(peaks) == "table" and #peaks > 0 then
                    local n_bars = math.min(#peaks, math.max(1, math.floor((aw - 4) / 2)))
                    local mid_y = ry + 3 + (ATRACK_H - 7) * 0.5
                    local max_amp = (ATRACK_H - 11) * 0.5
                    UI.set_color(UI.theme.accent or UI.theme.text, 0.35)
                    for bi = 0, n_bars - 1 do
                        local pidx = math.max(1, math.min(#peaks, math.floor((bi / math.max(1, n_bars)) * #peaks) + 1))
                        local pk = math.max(0.05, math.min(1.0, tonumber(peaks[pidx]) or 0))
                        local bh = math.max(1, pk * max_amp)
                        local bx = math.floor(ax1 + 2 + (bi / math.max(1, n_bars)) * (aw - 4))
                        love.graphics.rectangle("fill", bx, math.floor(mid_y - bh), 1, math.floor(bh * 2))
                    end
                end
            end
            UI.dotted_rect(ax1, ry + 3, aw, ATRACK_H - 7, UI.theme.accent)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            local text_x = math.max(lane_x + 2, ax1 + 4)
            local avail_w = (ax1 + aw) - text_x - 4
            if avail_w > 6 then
                local rev_s = ac.reverse and "[REV] " or ""
                love.graphics.print(UI.truncate(UI.fonts.xs, (ac.sync_group and "[L] " or "[A] ") .. rev_s .. (ac.name or "Audio"), avail_w), text_x, ry + 8)
            end
        end
        UI.pop_clip()
        ry = ry + ATRACK_H
    end

    -- Subtle vertical marker lines across tracks for crisp visual alignment with ruler pin triangles
    for _, m in ipairs(nle.markers or {}) do
        local mx_m = math.floor(frame_to_x(m.frame or 0, lane_x))
        if mx_m >= lane_x and mx_m <= lane_x + lane_draw_w then
            local mc = (type(m.color) == "table" and #m.color >= 3) and m.color or { 235, 190, 50 }
            love.graphics.setColor(mc[1] / 255, mc[2] / 255, mc[3] / 255, 0.22)
            love.graphics.rectangle("fill", mx_m, tracks_y, 1, tracks_h)
        end
    end

    -- Magnetic snap guide line during ghost drag
    if KTimeline.drag and KTimeline.drag.snap_frame then
        local sx = math.floor(frame_to_x(KTimeline.drag.snap_frame, lane_x))
        UI.set_color(UI.theme.kf_active)
        love.graphics.rectangle("fill", sx, tracks_y, 1, tracks_h)
    end

    -- Playhead line across all tracks (matches the bright accent playhead handle above)
    if ph_x >= lane_x and ph_x <= lane_x + lane_draw_w then
        UI.set_color(is_scrubbing and UI.theme.text or (UI.theme.accent or UI.theme.border_solid))
        love.graphics.rectangle("fill", ph_x, tracks_y, 2, tracks_h)
    end

    -- Red lock-violation feedback banner
    if KTimeline.drag and KTimeline.drag.mode == "locked_flash" then
        local bw_lk = math.min(300, math.max(80, lane_draw_w - 24))
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", lane_x + 12, tracks_y + 8, bw_lk, 26)
        UI.solid_rect_outline(lane_x + 12, tracks_y + 8, bw_lk, 26, UI.theme.danger)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.danger)
        love.graphics.print(UI.truncate(UI.fonts.xs, KTimeline.drag.locked_warn or "Track is locked!", math.max(20, bw_lk - 16)), lane_x + 20, tracks_y + 14)
    end

    UI.pop_clip()

    -- Vertical scrollbar when many tracks exceed tracks_h
    if KTimeline._max_scroll_y > 1 then
        local nsy, _ = UI.draw_scrollbar("kt_vsb", x, tracks_y, tl_w, tracks_h, KTimeline.scroll_y, content_h)
        KTimeline.scroll_y = nsy
    end

    -- UX-24: Horizontal Scrollbar Thumb when zoomed in!
    if hsb_h > 0 and KTimeline._max_scroll_x > 1 then
        local sby = tracks_y + tracks_h
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", x, sby, tl_w, hsb_h)
        UI.dotted_hline(x, sby, tl_w)

        local track_x = lane_x + 2
        local track_y = sby + 2
        local track_w = math.max(24, lane_draw_w - 4)
        local track_h = hsb_h - 4
        local ratio = clamp(lane_w / math.max(1, content_w), 0.06, 1.0)
        local thumb_w = math.max(26, math.floor(track_w * ratio))
        local travel = math.max(1, track_w - thumb_w)
        local thumb_x = math.floor(track_x + (KTimeline.scroll_x / KTimeline._max_scroll_x) * travel)

        local hov_thumb = (not menu_blocking) and UI.in_rect(thumb_x, sby, thumb_w, hsb_h) and (UI.active_id == nil or UI.active_id == "kt_hsb")
        local hov_track = (not menu_blocking) and UI.in_rect(track_x, sby, track_w, hsb_h) and (UI.active_id == nil or UI.active_id == "kt_hsb")
        if hov_track then
            UI.hot_id = "kt_hsb"
            UI.set_tooltip("Drag to scroll timeline horizontally (Ctrl+Wheel to zoom)")
        end
        if hov_thumb and UI.pressed then
            UI.active_id = "kt_hsb"
            KTimeline._hsb_grab_off = UI.mx - thumb_x
        elseif hov_track and UI.pressed then
            UI.active_id = "kt_hsb"
            KTimeline._hsb_grab_off = thumb_w * 0.5
        end
        if UI.active_id == "kt_hsb" and UI.down then
            local nx = clamp((UI.mx - (KTimeline._hsb_grab_off or thumb_w * 0.5)) - track_x, 0, travel)
            KTimeline.scroll_x = (nx / travel) * KTimeline._max_scroll_x
            thumb_x = math.floor(track_x + (KTimeline.scroll_x / KTimeline._max_scroll_x) * travel)
        end

        UI.set_color(UI.theme.surface_hi, 0.55)
        love.graphics.rectangle("fill", track_x, track_y, track_w, track_h)
        local is_act = (UI.active_id == "kt_hsb")
        UI.set_color(is_act and UI.theme.border_solid or (hov_thumb and UI.theme.text_dim or UI.theme.text_muted))
        love.graphics.rectangle("fill", thumb_x, track_y, thumb_w, track_h)
    end

    -- 4. Update & Atomically Commit Drag on Mouse Release (Single Undo Step!)
    if KTimeline.drag then
        local dg = KTimeline.drag
        if UI.down then
            if dg.mode == "scrub" then
                dispatch("playback.seek", x_to_frame(UI.mx, lane_x))
            elseif dg.mode == "move" or dg.mode == "slide" then
                local df = math.floor((UI.mx - dg.start_mx) / math.max(0.05, KTimeline.px_per_frame) + 0.5)
                local raw_s = math.max(0, dg.orig_start + df)
                local targets = collect_snap_targets(nle, cur_f, dg.clip_id)
                local snapped_s, sf = apply_snap(raw_s, targets, snap_tol)
                dg.preview_start = snapped_s
                dg.snap_frame = sf
            elseif dg.mode == "trim_in" then
                local df = math.floor((UI.mx - dg.start_mx) / math.max(0.05, KTimeline.px_per_frame) + 0.5)
                local max_d = math.max(0, dg.orig_out - dg.orig_in - 1)
                local clamped = math.max(-dg.orig_in, math.min(max_d, df))
                dg.preview_start = math.max(0, dg.orig_start + clamped)
                dg.preview_in = math.max(0, dg.orig_in + clamped)
                dg.preview_dur = math.max(1, dg.orig_dur - clamped)
            elseif dg.mode == "trim_out" or dg.mode == "rate" then
                local df = math.floor((UI.mx - dg.start_mx) / math.max(0.05, KTimeline.px_per_frame) + 0.5)
                dg.preview_out = math.max(dg.orig_in + 1, dg.orig_out + df)
                dg.preview_dur = math.max(1, dg.orig_dur + df)
            elseif dg.mode == "slip" then
                local df = math.floor((UI.mx - dg.start_mx) / math.max(0.05, KTimeline.px_per_frame) + 0.5)
                dg.preview_in = math.max(0, dg.orig_in + df)
            elseif dg.mode == "roll" then
                local df = math.floor((UI.mx - dg.start_mx) / math.max(0.05, KTimeline.px_per_frame) + 0.5)
                dg.roll_delta = df
                if dg.clip_id == dg.left_clip_id then
                    dg.preview_dur = math.max(1, dg.orig_dur + df)
                else
                    dg.preview_start = math.max(0, dg.orig_start + df)
                    dg.preview_dur = math.max(1, dg.orig_dur - df)
                end
            elseif dg.mode == "tr_resize" then
                local df = math.floor((UI.mx - dg.start_mx) / math.max(0.05, KTimeline.px_per_frame) + 0.5)
                dg.preview_tr_dur = clamp(dg.orig_tr_dur + df, 1, math.max(1, math.min(240, dg.max_tr_dur or 240)))
            elseif dg.mode == "ev_move" then
                local df = math.floor((UI.mx - dg.start_mx) / math.max(0.05, KTimeline.px_per_frame) + 0.5)
                local raw_seq = math.max(0, (dg.clock_offset or 0) + dg.orig_start + df)
                local targets = collect_snap_targets(nle, cur_f, nil)
                if dg.ev_track and dg.ev_track.events then
                    for oi, oev in ipairs(dg.ev_track.events) do
                        if oi ~= dg.ev_idx then
                            local os = (dg.clock_offset or 0) + (oev.start_frame or 0)
                            targets[#targets + 1] = os
                            targets[#targets + 1] = os + math.max(1, oev.duration or 1)
                        end
                    end
                end
                local snapped_seq, sf = apply_snap(raw_seq, targets, snap_tol)
                dg.preview_start = math.max(0, snapped_seq - (dg.clock_offset or 0))
                dg.snap_frame = sf
            elseif dg.mode == "ev_resize" then
                local df = math.floor((UI.mx - dg.start_mx) / math.max(0.05, KTimeline.px_per_frame) + 0.5)
                local raw_end_seq = math.max((dg.clock_offset or 0) + dg.orig_start + 1, (dg.clock_offset or 0) + dg.orig_start + dg.orig_dur + df)
                local targets = collect_snap_targets(nle, cur_f, nil)
                local snapped_end, sf = apply_snap(raw_end_seq, targets, snap_tol)
                dg.preview_dur = math.max(1, snapped_end - ((dg.clock_offset or 0) + dg.orig_start))
                dg.snap_frame = sf
            end
        else
            -- Commit atomically via Rust `ds_nle_command_json` or `nle.commit_live`!
            if dg.mode == "move" and dg.preview_start ~= dg.orig_start then
                dispatch("nle.command", { op = "move", track_id = dg.track_id, clip_id = dg.clip_id, new_start = dg.preview_start })
            elseif dg.mode == "roll" and dg.roll_delta ~= 0 and dg.left_clip_id and dg.right_clip_id then
                dispatch("nle.command", {
                    op = "roll", track_id = dg.track_id,
                    left_clip_id = dg.left_clip_id, right_clip_id = dg.right_clip_id,
                    delta = dg.roll_delta,
                })
            elseif (dg.mode == "trim_in" or dg.mode == "trim_out")
                and (dg.preview_start ~= dg.orig_start or dg.preview_in ~= dg.orig_in or dg.preview_out ~= dg.orig_out)
            then
                dispatch("nle.command", {
                    op = "trim", track_id = dg.track_id, clip_id = dg.clip_id,
                    new_start = dg.preview_start, in_frame = dg.preview_in, out_frame = dg.preview_out,
                })
            elseif dg.mode == "slip" and dg.preview_in ~= dg.orig_in then
                dispatch("nle.command", { op = "slip", track_id = dg.track_id, clip_id = dg.clip_id, delta = dg.preview_in - dg.orig_in })
            elseif dg.mode == "slide" and dg.preview_start ~= dg.orig_start then
                dispatch("nle.command", { op = "slide", track_id = dg.track_id, clip_id = dg.clip_id, delta = dg.preview_start - dg.orig_start })
            elseif dg.mode == "rate" and dg.preview_dur ~= dg.orig_dur then
                dispatch("nle.command", { op = "rate_stretch", track_id = dg.track_id, clip_id = dg.clip_id, target_duration = dg.preview_dur })
            elseif dg.mode == "tr_resize" and dg.preview_tr_dur ~= dg.orig_tr_dur and dg.tr then
                local tid = transition_type_id(dg.tr)
                dispatch("nle.command", {
                    op = "set_transition",
                    track_id = dg.track_id,
                    clip_id = dg.clip_id,
                    kind = (tid ~= "" and tid) or "signal_reboot",
                    transition_type = (tid ~= "" and tid) or "signal_reboot",
                    glitch_type = (tid ~= "" and tid) or "signal_reboot",
                    duration_frames = dg.preview_tr_dur,
                    alignment = dg.tr.alignment or "center",
                })
            elseif dg.mode == "ev_move" and dg.ev and dg.preview_start ~= dg.orig_start then
                dg.ev.start_frame = dg.preview_start
                dispatch("nle.commit_live")
            elseif dg.mode == "ev_resize" and dg.ev and dg.preview_dur ~= dg.orig_dur then
                -- Resize duration strictly WITHOUT reseeding `dg.ev.seed`!
                dg.ev.duration = math.max(1, dg.preview_dur)
                local max_ar = math.max(0, dg.ev.duration - 1)
                if (dg.ev.attack or 0) > max_ar then dg.ev.attack = max_ar end
                if (dg.ev.release or 0) > math.max(0, max_ar - (dg.ev.attack or 0)) then
                    dg.ev.release = math.max(0, max_ar - (dg.ev.attack or 0))
                end
                dispatch("nle.commit_live")
            end
            KTimeline.drag = nil
        end
    end

    -- 5. Optional Audio Mixer Panel
    if KTimeline.show_mixer then
        local mx = x + tl_w
        UI.dotted_vline(mx, y + TOOLBAR_H, h - TOOLBAR_H)
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", mx + 1, y + TOOLBAR_H + 1, mixer_w - 1, h - TOOLBAR_H - 1)
        local my_hdr = y + TOOLBAR_H + 8
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, "AUDIO MIXER", math.max(20, mixer_w - 16)), mx + 8, my_hdr)

        local mlist_y = my_hdr + 20
        local mlist_h = math.max(24, (y + h) - mlist_y - 4)
        UI.register_scroll_region("kt_mixer", mx + 1, mlist_y, math.max(1, mixer_w - 1), mlist_h, 15, function(dy)
            KTimeline.mixer_scroll = clamp((KTimeline.mixer_scroll or 0) - dy * 36, 0, KTimeline._mixer_max_scroll or 0)
            return true
        end)

        local sb_res = ((KTimeline._mixer_max_scroll or 0) > 1) and 9 or 0
        local sl_w = math.max(24, mixer_w - 20 - sb_res)
        UI.push_clip(mx + 1, mlist_y, math.max(1, mixer_w - 1 - sb_res), mlist_h)
        local my0 = mlist_y
        local my = my0 - (KTimeline.mixer_scroll or 0)
        for ai, atr in ipairs(atracks) do
            local gv, gch, gh = UI.slider("amix_g_" .. ai, (atr.name or ("A" .. ai)) .. " Gain", atr.gain_db or 0.0, -36.0, 12.0, mx + 10, my, sl_w, { default = 0.0, suffix = " dB" })
            if gch then atr.gain_db = gv; changed_track_flags = true end
            my = my + gh + 4
        end
        local mixer_content_h = (my + (KTimeline.mixer_scroll or 0)) - my0 + 4
        UI.pop_clip()

        KTimeline._mixer_max_scroll = math.max(0, mixer_content_h - mlist_h)
        local nms = UI.draw_scrollbar("kt_mixer_sb", mx + 1, mlist_y, math.max(1, mixer_w - 1), mlist_h, KTimeline.mixer_scroll, mixer_content_h)
        KTimeline.mixer_scroll = clamp(nms, 0, KTimeline._mixer_max_scroll)
    end

    if changed_track_flags then
        dispatch("nle.commit_live")
    end
    KTimeline._rect = { x = x, y = y, w = w, h = h }

    -- 6. Floating Popups ([Edit ▾] Overflow Menu & Right-Click Clip/Track Context Menu) drawn on top!
    draw_edit_overflow_menu()
    draw_context_menu(nle, cur_f, state, dispatch)
end

function KTimeline.on_wheel(wx, wy)
    if not KTimeline._rect or not UI.in_rect(KTimeline._rect.x, KTimeline._rect.y, KTimeline._rect.w, KTimeline._rect.h) then
        return false
    end
    local ctrl = love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl")
    local shift = love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")
    if ctrl then
        local f = wy > 0 and 1.22 or (1 / 1.22)
        zoom_timeline_at(KTimeline.px_per_frame * f, UI.mx, KTimeline._lane_x)
    elseif shift and KTimeline._max_scroll_y > 0 then
        KTimeline.scroll_y = clamp((KTimeline.scroll_y or 0) - wy * 36, 0, KTimeline._max_scroll_y)
    else
        local delta = (wx and math.abs(wx) > 1e-4) and (wx * 56) or (-wy * 56)
        KTimeline.scroll_x = clamp((KTimeline.scroll_x or 0) + delta, 0, math.max(0, KTimeline._max_scroll_x or 0))
    end
    return true
end

return KTimeline
