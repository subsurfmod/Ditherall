-- Kdenlive-Inspired Multi-Track Editorial Timeline (Studio Redesign Part I §6 & Part II §4, NLE-01, ST-16)
-- Read-Only ViewModel + Ghost Drag Preview + Magnetic Snap Lines + Lock Violation Feedback +
-- Atomic Rust Command Commit on Mouse Release + Esc Cancel + Optional Audio Mixer Strip.
-- ZERO duplicate Export button (single Export CTA lives strictly in the global top bar!).
local UI = require("lib.ui")

local KTimeline = {}

KTimeline.tool = "select" -- "select" | "razor" | "trim" | "roll" | "slip" | "slide" | "rate"
KTimeline.snap_enabled = true
KTimeline.link_enabled = true
KTimeline.show_mixer = false
KTimeline.px_per_frame = 1.6
KTimeline.scroll_x = 0
KTimeline.scroll_y = 0
KTimeline.selected_track_idx = 1
KTimeline.selected_clip_id = nil
KTimeline.selected_scope = "clip" -- "clip" | "track" | "master"

-- Transient ghost drag preview (NEVER mutates Rust/NLE until atomic commit on release!)
KTimeline.drag = nil -- { mode, track_idx, track_id, clip_id, clip, orig_start, orig_in, orig_out, start_mx, preview_start, preview_in, preview_out, snap_frame, locked_warn }

local HEAD_W = 196
local TOOLBAR_H = 32
local RULER_H = 22
local VTRACK_H = 38
local ATRACK_H = 32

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

function KTimeline.cancel_drag()
    KTimeline.drag = nil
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

    -- 1. Kdenlive Editorial Toolbar (NO Export button here!)
    local tx = x + 8
    local ty = y + 4
    local tools = {
        { id = "select", label = "Sel [V]" },
        { id = "razor",  label = "Cut [X]" },
        { id = "trim",   label = "Trim" },
        { id = "roll",   label = "Roll" },
        { id = "slip",   label = "Slip" },
        { id = "slide",  label = "Slide" },
        { id = "rate",   label = "Rate" },
    }
    for _, t in ipairs(tools) do
        local tw = UI.fonts.xs:getWidth(t.label) + 12
        if UI.button("kt_tool_" .. t.id, t.label, tx, ty, tw, 24, { active = KTimeline.tool == t.id, font = UI.fonts.xs, align = "center" }) then
            KTimeline.tool = t.id
        end
        tx = tx + tw + 3
    end

    tx = tx + 6
    if UI.button("kt_snap", KTimeline.snap_enabled and "Snap:ON" or "Snap:OFF", tx, ty, 68, 24, { active = KTimeline.snap_enabled, ghost = true, font = UI.fonts.xs, align = "center" }) then
        KTimeline.snap_enabled = not KTimeline.snap_enabled
    end
    tx = tx + 72
    if UI.button("kt_split", "Split [S]", tx, ty, 64, 24, { font = UI.fonts.xs, align = "center" }) then
        dispatch("nle.split")
    end
    tx = tx + 68
    if UI.button("kt_del", "Del", tx, ty, 40, 24, { font = UI.fonts.xs, align = "center" }) then
        dispatch("nle.delete", false)
    end
    tx = tx + 44
    if UI.button("kt_rdel", "Ripple", tx, ty, 54, 24, { font = UI.fonts.xs, align = "center" }) then
        dispatch("nle.delete", true)
    end
    tx = tx + 58
    if UI.button("kt_unlink", "Unlink", tx, ty, 54, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("nle.unlink")
    end
    tx = tx + 58
    if UI.button("kt_addtr", "+Track", tx, ty, 54, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("nle.add_track")
    end

    -- Right toolbar controls: Scope selector (Clip / Track / Master) + Audio Mixer toggle + Zoom
    local rx = x + w - 8
    rx = rx - 60
    if UI.button("kt_mix", "Mixer", rx, ty, 60, 24, { active = KTimeline.show_mixer, ghost = true, font = UI.fonts.xs, align = "center" }) then
        KTimeline.show_mixer = not KTimeline.show_mixer
    end
    rx = rx - 6
    for _, sc in ipairs({ { "master", "Master" }, { "track", "Track" }, { "clip", "Clip" } }) do
        local sw = 54
        rx = rx - sw - 2
        if UI.button("kt_sc_" .. sc[1], sc[2], rx, ty, sw, 24, { active = KTimeline.selected_scope == sc[1], font = UI.fonts.xs, align = "center" }) then
            KTimeline.selected_scope = sc[1]
            state.selected_fx_id = nil
        end
    end

    UI.dotted_hline(x, y + TOOLBAR_H, w)

    -- Optional Right Audio Mixer Strip
    local mixer_w = KTimeline.show_mixer and 210 or 0
    local tl_w = w - mixer_w
    local lane_x = x + HEAD_W
    local lane_w = math.max(100, tl_w - HEAD_W)
    local ruler_y = y + TOOLBAR_H + 1

    -- 2. Time Ruler & Playhead Scrubbing
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, ruler_y, tl_w, RULER_H)
    UI.dotted_hline(x, ruler_y + RULER_H - 1, tl_w)
    UI.dotted_vline(lane_x, ruler_y, h - TOOLBAR_H)

    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(st.smpte_tc or "00:00:00:00", x + 8, ruler_y + 4)

    -- Ruler ticks
    UI.set_clip(lane_x, ruler_y, lane_w, RULER_H)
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
    -- Work area highlight
    if nle.work_in and nle.work_out and nle.work_out > nle.work_in then
        local wx1 = frame_to_x(nle.work_in, lane_x)
        local wx2 = frame_to_x(nle.work_out, lane_x)
        UI.set_color(UI.theme.accent or UI.theme.kf_active, 0.25)
        love.graphics.rectangle("fill", wx1, ruler_y, math.max(2, wx2 - wx1), 4)
    end
    UI.set_clip()

    if UI.in_rect(lane_x, ruler_y, lane_w, RULER_H) and UI.pressed and UI.active_id == nil then
        KTimeline.drag = { mode = "scrub" }
        dispatch("playback.seek", x_to_frame(UI.mx, lane_x))
    end

    -- 3. Video + Audio Track Lanes (Read-Only ViewModel + Ghost Drag!)
    local tracks_y = ruler_y + RULER_H
    local tracks_h = math.max(60, (y + h) - tracks_y)
    UI.set_clip(x, tracks_y, tl_w, tracks_h)

    local ry = tracks_y - KTimeline.scroll_y
    local vtracks = nle.tracks or {}
    local atracks = nle.audio_tracks or {}
    local changed_track_flags = false

    -- Video Tracks (top down: highest track index on top, like Kdenlive/Premiere)
    for ti = #vtracks, 1, -1 do
        local tr = vtracks[ti]
        local sel_tr = (KTimeline.selected_track_idx == ti)
        UI.set_color(sel_tr and UI.theme.surface_hi or UI.theme.surface)
        love.graphics.rectangle("fill", x, ry, HEAD_W - 1, VTRACK_H)
        UI.dotted_hline(x, ry + VTRACK_H - 1, tl_w)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(tr.locked and UI.theme.danger or UI.theme.text)
        love.graphics.print((tr.name or ("V" .. ti)) .. (tr.locked and " [L]" or ""), x + 8, ry + 11)
        if UI.in_rect(x, ry, 72, VTRACK_H) and UI.pressed then
            KTimeline.selected_track_idx = ti
        end
        if UI.button("vt_vis_" .. ti, tr.visible ~= false and "V" or "·", x + HEAD_W - 86, ry + 8, 24, 22, { active = tr.visible ~= false, ghost = true, font = UI.fonts.xs, align = "center" }) then
            tr.visible = not (tr.visible ~= false); changed_track_flags = true
        end
        if UI.button("vt_solo_" .. ti, "S", x + HEAD_W - 58, ry + 8, 24, 22, { active = tr.solo == true, ghost = true, font = UI.fonts.xs, align = "center" }) then
            tr.solo = not (tr.solo == true); changed_track_flags = true
        end
        if UI.button("vt_lock_" .. ti, "L", x + HEAD_W - 30, ry + 8, 24, 22, { active = tr.locked == true, danger = tr.locked == true, ghost = not tr.locked, font = UI.fonts.xs, align = "center" }) then
            tr.locked = not (tr.locked == true); changed_track_flags = true
        end

        -- Track background lane
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", lane_x, ry, lane_w, VTRACK_H - 1)

        -- Clips on this video track
        for _, clip in ipairs(tr.clips or {}) do
            local dur = clip_dur(clip, pfps)
            local cx1 = frame_to_x(clip.timeline_start or 0, lane_x)
            local cw = math.max(8, dur * KTimeline.px_per_frame)
            local is_sel = (KTimeline.selected_clip_id == clip.id)
            local is_comp = (clip.clip_kind == "composition")
            local bg_col = clip.offline and UI.theme.danger_bg
                or (is_comp and UI.theme.accent_bg or (is_sel and UI.theme.surface_active or UI.theme.surface_hi))
            UI.set_color(bg_col)
            love.graphics.rectangle("fill", cx1, ry + 3, cw, VTRACK_H - 7)
            if is_sel then
                UI.solid_rect_outline(cx1, ry + 3, cw, VTRACK_H - 7, UI.theme.accent or UI.theme.border_solid)
            else
                UI.dotted_rect(cx1, ry + 3, cw, VTRACK_H - 7)
            end

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(clip.offline and UI.theme.danger or UI.theme.text)
            local badge = (is_comp and "[COMP] " or "") .. (clip.sync_group and "[L] " or "")
            local fx_tag = (clip.effects and #clip.effects > 0) and (" [" .. #clip.effects .. " FX]") or ""
            love.graphics.print(UI.truncate(UI.fonts.xs, badge .. (clip.name or "Clip") .. fx_tag, cw - 8), cx1 + 4, ry + 11)

            -- Hit-test clip click / razor / drag start
            if UI.in_rect(math.max(lane_x, cx1), ry + 3, math.min(cw, (lane_x + lane_w) - math.max(lane_x, cx1)), VTRACK_H - 7)
                and UI.pressed and UI.active_id == nil
            then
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

        -- Draw Ghost Preview Box if dragging on this track (NEVER mutates live project mid-drag!)
        if KTimeline.drag and KTimeline.drag.track_idx == ti and KTimeline.drag.mode ~= "scrub" and KTimeline.drag.mode ~= "locked_flash" then
            local dg = KTimeline.drag
            local gx = frame_to_x(dg.preview_start, lane_x)
            local gw = math.max(8, dg.preview_dur * KTimeline.px_per_frame)
            UI.set_color(UI.theme.kf_active, 0.25)
            love.graphics.rectangle("fill", gx, ry + 2, gw, VTRACK_H - 5)
            UI.solid_rect_outline(gx, ry + 2, gw, VTRACK_H - 5, UI.theme.kf_active)
        end
        ry = ry + VTRACK_H
    end

    -- Audio Tracks
    for ai, atr in ipairs(atracks) do
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", x, ry, HEAD_W - 1, ATRACK_H)
        UI.dotted_hline(x, ry + ATRACK_H - 1, tl_w)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(atr.locked and UI.theme.danger or UI.theme.text_dim)
        love.graphics.print((atr.name or ("A" .. ai)) .. (atr.locked and " [L]" or ""), x + 8, ry + 9)
        if UI.button("at_m_" .. ai, "M", x + HEAD_W - 86, ry + 5, 24, 22, { active = atr.muted == true, danger = atr.muted == true, ghost = not atr.muted, font = UI.fonts.xs, align = "center" }) then
            atr.muted = not (atr.muted == true); changed_track_flags = true
        end
        if UI.button("at_s_" .. ai, "S", x + HEAD_W - 58, ry + 5, 24, 22, { active = atr.solo == true, ghost = true, font = UI.fonts.xs, align = "center" }) then
            atr.solo = not (atr.solo == true); changed_track_flags = true
        end
        if UI.button("at_l_" .. ai, "L", x + HEAD_W - 30, ry + 5, 24, 22, { active = atr.locked == true, danger = atr.locked == true, ghost = not atr.locked, font = UI.fonts.xs, align = "center" }) then
            atr.locked = not (atr.locked == true); changed_track_flags = true
        end

        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", lane_x, ry, lane_w, ATRACK_H - 1)
        for _, ac in ipairs(atr.clips or {}) do
            local adur = clip_dur(ac, pfps)
            local ax1 = frame_to_x(ac.timeline_start or 0, lane_x)
            local aw = math.max(8, adur * KTimeline.px_per_frame)
            UI.set_color(UI.theme.accent_bg)
            love.graphics.rectangle("fill", ax1, ry + 3, aw, ATRACK_H - 7)
            UI.dotted_rect(ax1, ry + 3, aw, ATRACK_H - 7, UI.theme.accent)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, (ac.sync_group and "[L] " or "[A] ") .. (ac.name or "Audio"), aw - 6), ax1 + 4, ry + 8)
        end
        ry = ry + ATRACK_H
    end

    -- Magnetic snap guide line during ghost drag
    if KTimeline.drag and KTimeline.drag.snap_frame then
        local sx = math.floor(frame_to_x(KTimeline.drag.snap_frame, lane_x))
        UI.set_color(UI.theme.kf_active)
        love.graphics.rectangle("fill", sx, tracks_y, 1, tracks_h)
    end

    -- Playhead line across all tracks
    local ph_x = math.floor(frame_to_x(cur_f, lane_x))
    if ph_x >= lane_x and ph_x <= lane_x + lane_w then
        UI.set_color(UI.theme.border_solid)
        love.graphics.rectangle("fill", ph_x, tracks_y, 2, tracks_h)
    end

    -- Red lock-violation feedback banner
    if KTimeline.drag and KTimeline.drag.mode == "locked_flash" then
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", lane_x + 12, tracks_y + 8, 300, 26)
        UI.solid_rect_outline(lane_x + 12, tracks_y + 8, 300, 26, UI.theme.danger)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.danger)
        love.graphics.print(KTimeline.drag.locked_warn or "Track is locked!", lane_x + 20, tracks_y + 14)
    end

    UI.set_clip()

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
            end
        else
            -- Commit atomically via Rust `ds_nle_command_json`!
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
        local my = y + TOOLBAR_H + 8
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print("AUDIO MIXER", mx + 10, my)
        my = my + 20
        for ai, atr in ipairs(atracks) do
            if my + 48 > y + h - 6 then break end
            local gv, gch, gh = UI.slider("amix_g_" .. ai, (atr.name or ("A" .. ai)) .. " Gain", atr.gain_db or 0.0, -36.0, 12.0, mx + 10, my, mixer_w - 20, { default = 0.0, suffix = " dB" })
            if gch then atr.gain_db = gv; changed_track_flags = true end
            my = my + gh + 4
        end
    end

    if changed_track_flags then
        dispatch("nle.commit_live")
    end
    KTimeline._rect = { x = x, y = y, w = w, h = h }
end

function KTimeline.on_wheel(wx, wy)
    if not KTimeline._rect or not UI.in_rect(KTimeline._rect.x, KTimeline._rect.y, KTimeline._rect.w, KTimeline._rect.h) then
        return false
    end
    local ctrl = love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl")
    if ctrl then
        local f = wy > 0 and 1.22 or (1 / 1.22)
        KTimeline.px_per_frame = math.max(0.15, math.min(20.0, KTimeline.px_per_frame * f))
    else
        KTimeline.scroll_x = math.max(0, KTimeline.scroll_x - wy * 56)
    end
    return true
end

return KTimeline
