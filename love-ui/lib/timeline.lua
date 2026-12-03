-- Shotcut-Inspired Multi-Track Video + Layered Effects + Keyframe Timeline
-- Styled in dark-mode tooooools.app precision (JetBrains Mono, 1px dotted grid, bone-white playhead, gold ◆ keyframes).

local UI = require("lib.ui")

local Timeline = {}

Timeline.HEIGHT = 256
local TOOLBAR_H   = 36
local RULER_H     = 24
local SCROLLBAR_H = 12
local HEAD_W      = 226
local VTRACK_H    = 36
local FXTRACK_H   = 30

Timeline.state = {
    px_per_frame = 0.65, -- zoom scale
    scroll_x = 0,        -- horizontal pixel offset
    scroll_y = 0,        -- vertical pixel offset
    selected_track_idx = 1, -- 1-based Lua index into nle.tracks
    selected_clip_id = nil,
    selected_fx_id = nil,

    -- Dragging state
    drag_mode = nil, -- nil | "scrub" | "clip_move" | "clip_in" | "clip_out" | "fx_start" | "fx_end" | "kf_move" | "hscroll"
    drag_track_idx = nil,
    drag_clip_id = nil,
    drag_fx_id = nil,
    drag_kf_old_frame = nil,
    drag_start_mx = 0,
    drag_orig_val = 0,
    drag_orig_val2 = 0,
    pan_active = false,
    pan_start_mx = 0,
    pan_orig_sx = 0,
    track_rows = {},
}

local function format_tc(frame, fps)
    fps = math.max(1, fps or 30)
    local secs = frame / fps
    local m = math.floor(secs / 60)
    local s = math.floor(secs % 60)
    local f = math.floor(frame % math.floor(fps + 0.5))
    return string.format("%02d:%02d:%02d", m, s, f)
end

local function clip_duration(clip, proj_fps)
    local src = math.max(1, (clip.out_frame or 1) - (clip.in_frame or 0))
    local spd = math.max(0.1, clip.speed or 1.0)
    if clip.is_image or (clip.clip_kind and clip.clip_kind ~= "media") then
        return math.max(1, math.floor(src / spd + 0.5))
    end
    local sfps = math.max(1, clip.source_fps or proj_fps or 30)
    local pfps = math.max(1, proj_fps or sfps)
    return math.max(1, math.floor(((src / sfps) * pfps) / spd + 0.5))
end

local function nle_total_frames(nle)
    local max_f = 150
    local pfps = nle.fps or 30
    for _, tr in ipairs(nle.tracks or {}) do
        for _, c in ipairs(tr.clips or {}) do
            local e = (c.timeline_start or 0) + clip_duration(c, pfps)
            if e > max_f then max_f = e end
        end
    end
    for _, atr in ipairs(nle.audio_tracks or {}) do
        for _, ac in ipairs(atr.clips or {}) do
            local e = (ac.timeline_start or 0) + clip_duration(ac, pfps)
            if e > max_f then max_f = e end
        end
    end
    return max_f
end

function Timeline.frame_to_x(frame, lane_x)
    return lane_x + frame * Timeline.state.px_per_frame - Timeline.state.scroll_x
end

function Timeline.x_to_frame(mx, lane_x)
    local f = (mx - lane_x + Timeline.state.scroll_x) / math.max(0.02, Timeline.state.px_per_frame)
    return math.max(0, math.floor(f + 0.5))
end

function Timeline.on_wheel(wx, wy, mx, my, rx, ry, rw, rh)
    if mx < rx or mx > rx + rw or my < ry or my > ry + rh then return false end
    local st = Timeline.state
    local ctrl = love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl")
    local shift = love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")
    if ctrl then
        local lane_x = rx + HEAD_W
        local anchor_f = Timeline.x_to_frame(mx, lane_x)
        local factor = wy > 0 and 1.22 or (1 / 1.22)
        st.px_per_frame = math.max(0.08, math.min(18.0, st.px_per_frame * factor))
        st.scroll_x = math.max(0, anchor_f * st.px_per_frame - (mx - lane_x))
    elseif shift or math.abs(wx) > 0 then
        local delta = (math.abs(wx) > 0 and wx or wy) * 60
        st.scroll_x = math.max(0, st.scroll_x - delta)
    else
        st.scroll_y = math.max(0, st.scroll_y - wy * 26)
    end
    return true
end

function Timeline.on_mousereleased()
    Timeline.state.drag_mode = nil
end

-- Gather all unique keyframe frames across an effect layer's tracks
local function layer_keyframe_frames(layer)
    local seen = {}
    local out = {}
    for _, tr in ipairs(layer.keyframes or {}) do
        for _, k in ipairs(tr.keyframes or {}) do
            if not seen[k.frame] then
                seen[k.frame] = true
                out[#out + 1] = k.frame
            end
        end
    end
    table.sort(out)
    return out
end

-- Draw full Shotcut-style bottom timeline dock!
-- `cb` provides callbacks: { seek, toggle_play, add_clip, add_track, delete_track, split_clip, delete_clip,
--   add_fx_layer, select_clip, select_fx, toggle_autokf, jump_kf, on_nle_changed, open_export }
function Timeline.draw(rx, ry, rw, rh, nle, cur_frame, is_playing, auto_kf, cb)
    local st = Timeline.state
    local fps = math.max(1, nle.fps or 30)
    local total_f = nle_total_frames(nle)
    local tracks = nle.tracks or {}
    local fx_layers = nle.effect_layers or {}
    local lane_x = rx + HEAD_W
    local lane_w = math.max(100, rw - HEAD_W)
    local content_w = math.max(lane_w, total_f * st.px_per_frame + 48)
    local max_sx = math.max(0, content_w - lane_w)

    -- Keep playhead in view during playback
    if is_playing and max_sx > 0 then
        local ph_rel = cur_frame * st.px_per_frame
        if ph_rel < st.scroll_x + 12 or ph_rel > st.scroll_x + lane_w - 32 then
            st.scroll_x = math.max(0, math.min(max_sx, ph_rel - lane_w * 0.25))
        end
    end
    st.scroll_x = math.max(0, math.min(max_sx, st.scroll_x))

    -- Background & top dotted border
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", rx, ry, rw, rh)
    UI.dotted_hline(rx, ry, rw)

    -- =======================================================================
    -- 1. TIMELINE TOOLBAR
    -- =======================================================================
    local ty = ry + 4
    local bx = rx + 10

    if UI.button("tl_play", is_playing and "Pause" or "Play", bx, ty, 60, 26, { primary = is_playing, align = "center", font = UI.fonts.xs }) then
        cb.toggle_play()
    end
    bx = bx + 64
    if UI.button("tl_home", "|<", bx, ty, 28, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.seek(0)
        st.scroll_x = 0
    end
    bx = bx + 31
    if UI.button("tl_prev", "-1f", bx, ty, 32, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.seek(math.max(0, cur_frame - 1))
    end
    bx = bx + 35
    if UI.button("tl_next", "+1f", bx, ty, 32, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.seek(math.min(total_f - 1, cur_frame + 1))
    end
    bx = bx + 40

    -- Shotcut clip/track edit buttons
    if UI.button("tl_addc", "+ clip", bx, ty, 60, 26, { align = "center", font = UI.fonts.xs }) then
        cb.add_clip(st.selected_track_idx or 1)
    end
    bx = bx + 64
    if UI.button("tl_addt", "+ track", bx, ty, 66, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.add_track()
    end
    bx = bx + 70
    if UI.button("tl_delt", "- track", bx, ty, 66, 26, { ghost = true, danger = (#tracks > 1 and UI.in_rect(bx, ty, 66, 26)), align = "center", font = UI.fonts.xs }) then
        if cb.delete_track then cb.delete_track(st.selected_track_idx or #tracks) end
    end
    bx = bx + 70
    if UI.button("tl_split", "split [S]", bx, ty, 76, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.split_clip(st.selected_track_idx, st.selected_clip_id)
    end
    bx = bx + 80
    if UI.button("tl_del", "del", bx, ty, 38, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.delete_clip(st.selected_track_idx, st.selected_clip_id, false)
    end
    bx = bx + 42
    if UI.button("tl_rdel", "ripple", bx, ty, 54, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.delete_clip(st.selected_track_idx, st.selected_clip_id, true)
    end
    bx = bx + 60

    -- Effect layer + keyframe quick controls
    if UI.button("tl_addfx", "+ fx", bx, ty, 46, 26, { align = "center", font = UI.fonts.xs }) then
        cb.add_fx_layer()
    end
    bx = bx + 50
    if UI.button("tl_akf", auto_kf and "◆ kf" or "◇ kf", bx, ty, 48, 26, { active = auto_kf, ghost = not auto_kf, align = "center", font = UI.fonts.xs }) then
        cb.toggle_autokf()
    end
    bx = bx + 52
    if UI.button("tl_pkf", "<◆", bx, ty, 28, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.jump_kf(-1)
    end
    bx = bx + 31
    if UI.button("tl_nkf", "◆>", bx, ty, 28, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.jump_kf(1)
    end
    bx = bx + 34
    if UI.button("tl_zm", "-", bx, ty, 22, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        st.px_per_frame = math.max(0.08, st.px_per_frame / 1.35)
    end
    bx = bx + 25
    if UI.button("tl_zp", "+", bx, ty, 22, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        st.px_per_frame = math.min(18.0, st.px_per_frame * 1.35)
    end
    bx = bx + 25
    if UI.button("tl_fit", "fit", bx, ty, 32, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        st.px_per_frame = math.max(0.08, math.min(18.0, (lane_w - 28) / math.max(1, total_f)))
        st.scroll_x = 0
    end
    bx = bx + 36
    if cb.add_audio_clip and UI.button("tl_addau", "+aud", bx, ty, 42, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.add_audio_clip()
    end
    bx = bx + 45
    if cb.add_text_clip and UI.button("tl_addtx", "+txt", bx, ty, 40, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.add_text_clip()
    end
    bx = bx + 43
    if cb.add_adj_clip and UI.button("tl_addaj", "+adj", bx, ty, 40, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.add_adj_clip()
    end
    bx = bx + 43
    if cb.add_marker and UI.button("tl_mark", "+M", bx, ty, 30, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
        cb.add_marker(cur_frame)
    end

    -- Right-aligned SMPTE timecode + export button
    local exp_w = 88
    if UI.button("tl_exp", "Export...", rx + rw - exp_w - 10, ty, exp_w, 26, { primary = true, align = "center", font = UI.fonts.xs }) then
        cb.open_export()
    end
    love.graphics.setFont(UI.fonts.sm)
    local tc_cur = cb.smpte_tc or format_tc(cur_frame, fps)
    local tc = string.format("%s [%d/%d]", tc_cur, cur_frame, total_f)
    local tcw = UI.fonts.sm:getWidth(tc)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print(tc, rx + rw - exp_w - 16 - tcw, ty + 5)

    UI.dotted_hline(rx, ry + TOOLBAR_H, rw)

    -- =======================================================================
    -- 2. TIME RULER & MIDDLE/RIGHT-DRAG TIMELINE PAN
    -- =======================================================================
    local ruler_y = ry + TOOLBAR_H + 1
    local sb_y = ry + rh - SCROLLBAR_H
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", rx, ruler_y, rw, RULER_H)
    UI.dotted_hline(rx, ruler_y + RULER_H, rw)
    UI.dotted_vline(lane_x, ruler_y, rh - TOOLBAR_H)

    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print("TRACKS & FX LAYERS", rx + 10, ruler_y + 5)

    -- Middle or right-mouse horizontal pan inside timeline lanes
    local pan_down = love.mouse.isDown(2) or love.mouse.isDown(3)
    if pan_down and not st.pan_active and UI.in_rect(lane_x, ruler_y, lane_w, rh - TOOLBAR_H) then
        st.pan_active = true
        st.pan_start_mx = UI.mx
        st.pan_orig_sx = st.scroll_x
    elseif not pan_down then
        st.pan_active = false
    end
    if st.pan_active then
        st.scroll_x = math.max(0, math.min(max_sx, st.pan_orig_sx - (UI.mx - st.pan_start_mx)))
    end

    -- Clear any stuck drag if mouse was released outside the window
    if st.drag_mode and not UI.down then
        st.drag_mode = nil
    end

    -- Ruler scrub interaction (ONLY seek when target frame actually changes!)
    if UI.in_rect(lane_x, ruler_y, lane_w, RULER_H) and UI.pressed then
        st.drag_mode = "scrub"
        local nf = math.max(0, math.min(total_f - 1, Timeline.x_to_frame(UI.mx, lane_x)))
        if nf ~= cur_frame then cb.seek(nf) end
    elseif st.drag_mode == "scrub" and UI.down then
        local nf = math.max(0, math.min(total_f - 1, Timeline.x_to_frame(UI.mx, lane_x)))
        if nf ~= cur_frame then cb.seek(nf) end
    end

    -- Ruler tick marks
    UI.set_clip(lane_x + 1, ruler_y, lane_w - 1, RULER_H)
    local px_per_sec = st.px_per_frame * fps
    local sec_step = 1
    if px_per_sec < 12 then sec_step = 10
    elseif px_per_sec < 26 then sec_step = 5
    elseif px_per_sec < 55 then sec_step = 2 end

    local start_sec = math.max(0, math.floor(st.scroll_x / math.max(1, px_per_sec)) - 1)
    local end_sec = math.ceil((st.scroll_x + lane_w) / math.max(1, px_per_sec)) + 1
    start_sec = math.floor(start_sec / sec_step) * sec_step

    for s = start_sec, end_sec, sec_step do
        local tx = math.floor(Timeline.frame_to_x(s * fps, lane_x))
        UI.set_color(UI.theme.border_dotted)
        love.graphics.rectangle("fill", tx, ruler_y + 12, 1, RULER_H - 12)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(string.format("%02d:%02d", math.floor(s / 60), s % 60), tx + 3, ruler_y + 4)
    end
    -- Work Area [work_in, work_out) highlight on ruler
    if nle.work_in ~= nil or nle.work_out ~= nil then
        local wi = nle.work_in or 0
        local wo = nle.work_out or total_f
        local wx0 = math.floor(Timeline.frame_to_x(wi, lane_x))
        local wx1 = math.floor(Timeline.frame_to_x(wo, lane_x))
        love.graphics.setColor(0.32, 0.65, 0.95, 0.25)
        love.graphics.rectangle("fill", wx0, ruler_y + 1, math.max(2, wx1 - wx0), RULER_H - 2)
    end
    -- Timeline Markers on ruler
    for _, mk in ipairs(nle.markers or {}) do
        local mx = math.floor(Timeline.frame_to_x(mk.frame or 0, lane_x))
        local mc = mk.color or { 235, 190, 50 }
        love.graphics.setColor(mc[1] / 255, mc[2] / 255, mc[3] / 255, 0.95)
        love.graphics.polygon("fill", mx - 4, ruler_y + 2, mx + 4, ruler_y + 2, mx, ruler_y + 9)
    end
    UI.set_clip(nil)

    -- =======================================================================
    -- 3. TRACKS BODY (Video Tracks Vn..V1 + Audio Tracks A1..An + Master FX Layers)
    -- =======================================================================
    local audio_tracks = nle.audio_tracks or {}
    local body_y = ruler_y + RULER_H + 1
    local body_h = math.max(40, sb_y - body_y - 1)
    local total_rows_h = (#tracks * VTRACK_H) + (#audio_tracks * FXTRACK_H) + 20 + (#fx_layers * FXTRACK_H) + 24
    local max_sy = math.max(0, total_rows_h - body_h)
    st.scroll_y = math.max(0, math.min(max_sy, st.scroll_y))

    -- Active dragging updates
    if st.drag_mode and UI.down then
        local df = math.floor((UI.mx - st.drag_start_mx) / math.max(0.02, st.px_per_frame) + 0.5)
        if st.drag_mode == "clip_move" and st.drag_track_idx and st.drag_clip_id then
            local tr = tracks[st.drag_track_idx]
            if tr then
                for idx, c in ipairs(tr.clips) do
                    if c.id == st.drag_clip_id then
                        local changed = false
                        local nf = math.max(0, st.drag_orig_val + df)
                        if nf ~= c.timeline_start then
                            c.timeline_start = nf
                            changed = true
                        end
                        -- Vertical drag across video tracks (V1 <-> V2 <-> V3)
                        for _, rr in ipairs(st.track_rows) do
                            if UI.my >= rr.y0 and UI.my < rr.y1 and rr.ti ~= st.drag_track_idx and tracks[rr.ti] then
                                table.remove(tr.clips, idx)
                                table.insert(tracks[rr.ti].clips, c)
                                st.drag_track_idx = rr.ti
                                st.selected_track_idx = rr.ti
                                changed = true
                                break
                            end
                        end
                        if changed then cb.on_nle_changed() end
                        break
                    end
                end
            end
        elseif st.drag_mode == "clip_in" and st.drag_track_idx and st.drag_clip_id then
            local tr = tracks[st.drag_track_idx]
            if tr then
                for _, c in ipairs(tr.clips) do
                    if c.id == st.drag_clip_id then
                        if c.is_image then
                            -- Still images can extend left freely down to frame 0
                            local old_end = st.drag_orig_val + math.max(2, (c.out_frame or 2) - (c.in_frame or 0))
                            local new_start = math.max(0, math.min(old_end - 2, st.drag_orig_val + df))
                            local new_dur = math.max(2, old_end - new_start)
                            if new_start ~= c.timeline_start or new_dur ~= (c.out_frame - c.in_frame) then
                                c.timeline_start = new_start
                                c.in_frame = 0
                                c.out_frame = new_dur
                                c.source_frames = math.max(c.source_frames or 0, new_dur, 10000000)
                                cb.on_nle_changed()
                            end
                        else
                            local max_delta = (c.out_frame - st.drag_orig_val2) - 2
                            local d_clamped = math.max(-st.drag_orig_val2, math.min(max_delta, df))
                            local new_start = math.max(0, st.drag_orig_val + d_clamped)
                            local new_in = math.max(0, st.drag_orig_val2 + (new_start - st.drag_orig_val))
                            if new_start ~= c.timeline_start or new_in ~= c.in_frame then
                                c.timeline_start = new_start
                                c.in_frame = new_in
                                cb.on_nle_changed()
                            end
                        end
                        break
                    end
                end
            end
        elseif st.drag_mode == "clip_out" and st.drag_track_idx and st.drag_clip_id then
            -- Auto-scroll right when extending a clip past the visible lane edge
            if UI.mx > lane_x + lane_w - 28 then
                local step_px = math.max(6, (UI.mx - (lane_x + lane_w - 28)) * 0.4)
                st.scroll_x = st.scroll_x + step_px
                st.drag_start_mx = st.drag_start_mx - step_px
                df = math.floor((UI.mx - st.drag_start_mx) / math.max(0.02, st.px_per_frame) + 0.5)
            end
            local tr = tracks[st.drag_track_idx]
            if tr then
                for _, c in ipairs(tr.clips) do
                    if c.id == st.drag_clip_id then
                        local max_out = c.is_image and 10000000 or c.source_frames
                        local new_out = math.max(c.in_frame + 2, math.min(max_out, st.drag_orig_val + df))
                        if new_out ~= c.out_frame then
                            c.out_frame = new_out
                            if c.is_image then
                                c.source_frames = math.max(c.source_frames or 0, new_out, 10000000)
                            end
                            cb.on_nle_changed()
                        end
                        break
                    end
                end
            end
        elseif (st.drag_mode == "fx_start" or st.drag_mode == "fx_end") and st.drag_fx_id then
            for _, l in ipairs(fx_layers) do
                if l.id == st.drag_fx_id then
                    if st.drag_mode == "fx_start" then
                        local max_s = (l.end_frame > 0) and (l.end_frame - 2) or (total_f - 2)
                        local ns = math.max(0, math.min(max_s, st.drag_orig_val + df))
                        if ns ~= l.start_frame then l.start_frame = ns; cb.on_nle_changed() end
                    else
                        local ne = math.max(l.start_frame + 2, math.min(total_f, st.drag_orig_val + df))
                        if ne ~= l.end_frame then l.end_frame = ne; cb.on_nle_changed() end
                    end
                    break
                end
            end
        elseif st.drag_mode == "kf_move" and st.drag_fx_id and st.drag_kf_old_frame ~= nil then
            local nf = math.max(0, math.min(total_f - 1, st.drag_orig_val + df))
            if nf ~= st.drag_kf_old_frame then
                for _, l in ipairs(fx_layers) do
                    if l.id == st.drag_fx_id then
                        for _, ktr in ipairs(l.keyframes or {}) do
                            for _, k in ipairs(ktr.keyframes or {}) do
                                if k.frame == st.drag_kf_old_frame then
                                    k.frame = nf
                                end
                            end
                            table.sort(ktr.keyframes, function(a, b) return a.frame < b.frame end)
                        end
                        st.drag_kf_old_frame = nf
                        cb.on_nle_changed()
                        break
                    end
                end
            end
        end
    end

    UI.set_clip(rx, body_y, rw, body_h)
    local row_y = body_y - st.scroll_y
    st.track_rows = {}
    local hit_lane_item = false

    -- Draw Video Tracks top-down (V3, V2, V1 — highest overlay on top, matching Shotcut!)
    for ti = #tracks, 1, -1 do
        local tr = tracks[ti]
        local is_sel_track = (st.selected_track_idx == ti)
        st.track_rows[#st.track_rows + 1] = { ti = ti, y0 = row_y, y1 = row_y + VTRACK_H }

        -- Left Track Header
        UI.set_color(is_sel_track and UI.theme.surface_hi or UI.theme.surface)
        love.graphics.rectangle("fill", rx, row_y, HEAD_W, VTRACK_H - 1)
        UI.dotted_hline(rx, row_y + VTRACK_H - 1, rw)

        local hdr_btns_w = (#tracks > 1) and 92 or 66
        if UI.in_rect(rx, row_y, HEAD_W - hdr_btns_w, VTRACK_H) and UI.pressed then
            st.selected_track_idx = ti
        end

        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(is_sel_track and UI.theme.text or UI.theme.text_dim)
        love.graphics.print(tr.name, rx + 10, row_y + 9)

        local bx_hdr = rx + HEAD_W - hdr_btns_w
        local vis_lbl = tr.visible and "[V]" or "[ ]"
        if UI.button("tr_vis_" .. ti, vis_lbl, bx_hdr, row_y + 5, 30, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            tr.visible = not tr.visible
            cb.on_nle_changed()
        end
        if UI.button("tr_add_" .. ti, "+", bx_hdr + 34, row_y + 5, 24, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            st.selected_track_idx = ti
            cb.add_clip(ti)
        end
        if #tracks > 1 and UI.button("tr_del_" .. ti, "x", bx_hdr + 62, row_y + 5, 22, 22, { ghost = true, danger = UI.in_rect(bx_hdr + 62, row_y + 5, 22, 22), font = UI.fonts.xs, align = "center" }) then
            if cb.delete_track then cb.delete_track(ti) end
            break
        end

        -- Right Lane Background
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", lane_x + 1, row_y, lane_w - 1, VTRACK_H - 1)

        -- Clips on this track
        local prev_c = UI.clip_rect
        UI.set_clip(lane_x + 1, math.max(body_y, row_y), lane_w - 1, VTRACK_H)
        for _, clip in ipairs(tr.clips or {}) do
            local dur = clip_duration(clip, fps)
            local cx = math.floor(Timeline.frame_to_x(clip.timeline_start or 0, lane_x))
            local cw = math.max(12, math.floor(dur * st.px_per_frame))
            local cy = row_y + 3
            local ch = VTRACK_H - 7

            if cx + cw >= lane_x and cx <= lane_x + lane_w then
                local is_sel = (st.selected_clip_id == clip.id)
                local hov_l = UI.in_rect(cx, cy, 7, ch)
                local hov_r = UI.in_rect(cx + cw - 7, cy, 7, ch)
                local hov_b = UI.in_rect(cx, cy, cw, ch)

                if hov_b and UI.pressed then
                    hit_lane_item = true
                    st.selected_track_idx = ti
                    st.selected_clip_id = clip.id
                    st.selected_fx_id = nil
                    st.drag_track_idx = ti
                    st.drag_clip_id = clip.id
                    st.drag_start_mx = UI.mx
                    if hov_l and cw > 18 then
                        st.drag_mode = "clip_in"
                        st.drag_orig_val = clip.timeline_start or 0
                        st.drag_orig_val2 = clip.in_frame or 0
                    elseif hov_r and cw > 18 then
                        st.drag_mode = "clip_out"
                        st.drag_orig_val = clip.out_frame or dur
                    else
                        st.drag_mode = "clip_move"
                        st.drag_orig_val = clip.timeline_start or 0
                    end
                    cb.select_clip(ti, clip.id)
                end

                UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface_hi)
                love.graphics.rectangle("fill", cx, cy, cw, ch)
                if is_sel then
                    UI.solid_rect_outline(cx, cy, cw, ch, UI.theme.text)
                else
                    UI.dotted_rect(cx, cy, cw, ch, hov_b and UI.theme.text_dim or UI.theme.border_dotted)
                end

                -- Left/Right trim edge bars
                if is_sel or hov_l or hov_r then
                    UI.set_color(UI.theme.text, 0.7)
                    love.graphics.rectangle("fill", cx + 1, cy + 2, 2, ch - 4)
                    love.graphics.rectangle("fill", cx + cw - 3, cy + 2, 2, ch - 4)
                end

                -- Fade-in / Fade-out indicators
                if (clip.fade_in or 0) > 0 then
                    local fw = math.min(cw * 0.45, clip.fade_in * st.px_per_frame)
                    UI.set_color(UI.theme.text_dim, 0.5)
                    love.graphics.line(cx, cy + ch, cx + fw, cy)
                end
                if (clip.fade_out or 0) > 0 then
                    local fw = math.min(cw * 0.45, clip.fade_out * st.px_per_frame)
                    UI.set_color(UI.theme.text_dim, 0.5)
                    love.graphics.line(cx + cw - fw, cy, cx + cw, cy + ch)
                end

                if cw > 30 then
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(is_sel and UI.theme.text or UI.theme.text_dim)
                    local badge = ""
                    if clip.clip_kind == "adjustment" then badge = "[ADJ] "
                    elseif clip.clip_kind == "text" then badge = "[TXT] "
                    elseif clip.offline then badge = "[OFF] " end
                    if clip.effects and #clip.effects > 0 then badge = badge .. "[FX" .. #clip.effects .. "] " end
                    if clip.transition_in then badge = badge .. "[TR] " end
                    local lbl = badge .. (clip.name or "clip")
                    local max_chars = math.max(3, math.floor((cw - 10) / 6.5))
                    if #lbl > max_chars then lbl = lbl:sub(1, max_chars - 2) .. ".." end
                    love.graphics.print(lbl, cx + 6, cy + 6)
                end
            end
        end
        UI.set_clip(prev_c.x, prev_c.y, prev_c.w, prev_c.h)

        row_y = row_y + VTRACK_H
    end

    -- Audio Tracks A1..An with Mute/Solo/Lock & Waveform Peaks (Doc 3 §9.1!)
    for ai, atr in ipairs(audio_tracks) do
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", rx, row_y, HEAD_W, FXTRACK_H - 1)
        UI.dotted_hline(rx, row_y + FXTRACK_H - 1, rw)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(atr.muted and UI.theme.text_muted or { 0.42, 0.86, 0.72, 1.0 })
        love.graphics.print(atr.name or ("A" .. ai), rx + 10, row_y + 7)
        if UI.button("am_" .. ai, "M", rx + 52, row_y + 4, 22, 19, { active = atr.muted, ghost = not atr.muted, font = UI.fonts.xs, align = "center" }) then
            atr.muted = not atr.muted; cb.on_nle_changed()
        end
        if UI.button("as_" .. ai, "S", rx + 78, row_y + 4, 22, 19, { active = atr.solo, ghost = not atr.solo, font = UI.fonts.xs, align = "center" }) then
            atr.solo = not atr.solo; cb.on_nle_changed()
        end
        if UI.button("al_" .. ai, atr.locked and "L" or "U", rx + 104, row_y + 4, 22, 19, { active = atr.locked, ghost = not atr.locked, font = UI.fonts.xs, align = "center" }) then
            atr.locked = not atr.locked; cb.on_nle_changed()
        end
        local prev_c = UI.clip_rect
        UI.set_clip(lane_x + 1, math.max(body_y, row_y), lane_w - 1, FXTRACK_H)
        for _, ac in ipairs(atr.clips or {}) do
            local dur = clip_duration(ac, fps)
            local ax = math.floor(Timeline.frame_to_x(ac.timeline_start or 0, lane_x))
            local aw = math.max(10, math.floor(dur * st.px_per_frame))
            local ay = row_y + 3
            local ah = FXTRACK_H - 7
            love.graphics.setColor(0.11, 0.24, 0.21, 0.92)
            love.graphics.rectangle("fill", ax, ay, aw, ah)
            UI.dotted_rect(ax, ay, aw, ah, { 0.36, 0.78, 0.64, 0.8 })
            local peaks = cb.get_audio_peaks and cb.get_audio_peaks(ac.path) or nil
            if peaks and #peaks > 0 then
                love.graphics.setColor(0.45, 0.92, 0.76, 0.75)
                local mid_y = ay + ah * 0.5
                local bins = math.min(#peaks, math.max(4, math.floor(aw / 2)))
                for b = 1, bins do
                    local pi = math.max(1, math.min(#peaks, math.floor((b / bins) * #peaks)))
                    local amp = (peaks[pi] or 0) * (ah * 0.45)
                    local px = ax + ((b - 1) / bins) * aw
                    love.graphics.rectangle("fill", px, mid_y - amp, math.max(1, aw / bins - 0.5), math.max(1, amp * 2))
                end
            end
            if aw > 32 then
                love.graphics.setFont(UI.fonts.xs)
                love.graphics.setColor(0.86, 0.98, 0.92, 0.95)
                love.graphics.print((ac.name or "audio"):sub(1, math.floor((aw - 8) / 6.5)), ax + 4, ay + 4)
            end
        end
        UI.set_clip(prev_c.x, prev_c.y, prev_c.w, prev_c.h)
        row_y = row_y + FXTRACK_H
    end

    -- Section divider: FX Layers & Keyframes
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", rx, row_y, rw, 20)
    UI.dotted_hline(rx, row_y + 19, rw)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.kf_active)
    love.graphics.print("/FX LAYERS & KEYFRAMES (" .. #fx_layers .. ")", rx + 10, row_y + 4)
    row_y = row_y + 20

    -- Draw Effect Layer rows with active span bars + interactive Gold ◆ Keyframe Diamonds!
    for li = #fx_layers, 1, -1 do
        local layer = fx_layers[li]
        local is_sel = (st.selected_fx_id == layer.id)

        UI.set_color(is_sel and UI.theme.surface_hi or UI.theme.bg)
        love.graphics.rectangle("fill", rx, row_y, HEAD_W, FXTRACK_H - 1)
        UI.dotted_hline(rx, row_y + FXTRACK_H - 1, rw)

        -- Enable checkbox `[*]` / `[ ]`
        if UI.button("fxe_" .. layer.id, layer.enabled and "*" or " ", rx + 6, row_y + 4, 20, 19, { ghost = true, active = layer.enabled, font = UI.fonts.xs, align = "center" }) then
            layer.enabled = not layer.enabled
            cb.on_nle_changed()
        end

        -- Clickable layer name
        local nm_hov = UI.in_rect(rx + 28, row_y, HEAD_W - 76, FXTRACK_H)
        if nm_hov and UI.pressed then
            st.selected_fx_id = layer.id
            st.selected_clip_id = nil
            cb.select_fx(layer.id)
        end
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(is_sel and UI.theme.kf_active or (layer.enabled and UI.theme.text or UI.theme.text_muted))
        local nm = layer.name:lower()
        if #nm > 15 then nm = nm:sub(1, 14) .. "." end
        love.graphics.print(nm, rx + 30, row_y + 7)

        -- Up / Down / Delete compact buttons
        if UI.button("fxu_" .. layer.id, "^", rx + HEAD_W - 46, row_y + 4, 14, 19, { ghost = true, font = UI.fonts.xs, align = "center" }) and li < #fx_layers then
            fx_layers[li], fx_layers[li + 1] = fx_layers[li + 1], fx_layers[li]
            cb.on_nle_changed()
        end
        if UI.button("fxd_" .. layer.id, "v", rx + HEAD_W - 31, row_y + 4, 14, 19, { ghost = true, font = UI.fonts.xs, align = "center" }) and li > 1 then
            fx_layers[li], fx_layers[li - 1] = fx_layers[li - 1], fx_layers[li]
            cb.on_nle_changed()
        end
        if UI.button("fxx_" .. layer.id, "x", rx + HEAD_W - 16, row_y + 4, 14, 19, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            table.remove(fx_layers, li)
            if st.selected_fx_id == layer.id then st.selected_fx_id = fx_layers[1] and fx_layers[1].id or nil end
            cb.on_nle_changed()
            break
        end

        -- Right Lane: Effect active time span bar + ◆ Keyframe Diamonds!
        local sf = layer.start_frame or 0
        local ef = (layer.end_frame and layer.end_frame > 0) and layer.end_frame or total_f
        local sx = math.floor(Timeline.frame_to_x(sf, lane_x))
        local ex = math.floor(Timeline.frame_to_x(ef, lane_x))
        local sw = math.max(8, ex - sx)
        local by = row_y + 4
        local bh = FXTRACK_H - 9

        local prev_c = UI.clip_rect
        UI.set_clip(lane_x + 1, math.max(body_y, row_y), lane_w - 1, FXTRACK_H)

        -- Effect span bar
        UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface, layer.enabled and 1.0 or 0.4)
        love.graphics.rectangle("fill", sx, by, sw, bh)
        if is_sel then
            UI.solid_rect_outline(sx, by, sw, bh, UI.theme.kf_active)
        else
            UI.dotted_rect(sx, by, sw, bh)
        end

        -- Trim handles on effect span edges
        local hov_fl = UI.in_rect(sx - 3, by, 8, bh)
        local hov_fr = UI.in_rect(sx + sw - 5, by, 8, bh)

        -- Keyframe diamonds plotted on this effect layer's lane!
        local kframes = layer_keyframe_frames(layer)
        local clicked_kf = false
        for _, kf in ipairs(kframes) do
            local kx = math.floor(Timeline.frame_to_x(kf, lane_x))
            local ky = math.floor(row_y + FXTRACK_H * 0.5)
            local is_cur = (kf == cur_frame)
            local khov = UI.in_rect(kx - 7, ky - 7, 14, 14)
            if khov and UI.pressed then
                hit_lane_item = true
                st.selected_fx_id = layer.id
                st.selected_clip_id = nil
                st.drag_mode = "kf_move"
                st.drag_fx_id = layer.id
                st.drag_kf_old_frame = kf
                st.drag_start_mx = UI.mx
                st.drag_orig_val = kf
                cb.select_fx(layer.id)
                if kf ~= cur_frame then cb.seek(kf) end
                clicked_kf = true
            end
            UI.diamond(kx, ky, (is_cur or khov) and 5.5 or 4.5, true, is_cur and UI.theme.text or UI.theme.kf_active)
        end

        if not clicked_kf and UI.in_rect(sx - 3, by, sw + 6, bh) and UI.pressed then
            st.selected_fx_id = layer.id
            st.selected_clip_id = nil
            cb.select_fx(layer.id)
            if hov_fl then
                hit_lane_item = true
                st.drag_mode = "fx_start"
                st.drag_fx_id = layer.id
                st.drag_start_mx = UI.mx
                st.drag_orig_val = sf
            elseif hov_fr then
                hit_lane_item = true
                st.drag_mode = "fx_end"
                st.drag_fx_id = layer.id
                st.drag_start_mx = UI.mx
                st.drag_orig_val = ef
            end
        end

        UI.set_clip(prev_c.x, prev_c.y, prev_c.w, prev_c.h)
        row_y = row_y + FXTRACK_H
    end

    UI.set_clip(nil)

    -- Clicking empty lane space scrubs playhead immediately (no need to aim only at the 22px ruler!)
    if not hit_lane_item and st.drag_mode == nil and UI.pressed and UI.in_rect(lane_x + 1, body_y, lane_w - 1, body_h) then
        st.drag_mode = "scrub"
        local nf = math.max(0, math.min(total_f - 1, Timeline.x_to_frame(UI.mx, lane_x)))
        if nf ~= cur_frame then cb.seek(nf) end
    end

    -- =======================================================================
    -- 4. HORIZONTAL SCROLLBAR (bottom of timeline lanes)
    -- =======================================================================
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", rx, sb_y, rw, SCROLLBAR_H)
    UI.dotted_hline(rx, sb_y, rw)
    if max_sx > 0 then
        local thumb_w = math.max(36, math.floor(lane_w * (lane_w / content_w)))
        local track_travel = math.max(1, lane_w - thumb_w)
        local thumb_x = lane_x + math.floor((st.scroll_x / max_sx) * track_travel)
        local hov_sb = UI.in_rect(lane_x, sb_y, lane_w, SCROLLBAR_H)
        if hov_sb and UI.pressed then
            st.drag_mode = "hscroll"
            if UI.mx >= thumb_x and UI.mx <= thumb_x + thumb_w then
                st.drag_start_mx = UI.mx
                st.drag_orig_val = st.scroll_x
            else
                local frac = math.max(0, math.min(1, (UI.mx - lane_x - thumb_w * 0.5) / track_travel))
                st.scroll_x = frac * max_sx
                st.drag_start_mx = UI.mx
                st.drag_orig_val = st.scroll_x
            end
        end
        if st.drag_mode == "hscroll" and UI.down then
            local delta_sx = ((UI.mx - st.drag_start_mx) / track_travel) * max_sx
            st.scroll_x = math.max(0, math.min(max_sx, st.drag_orig_val + delta_sx))
            thumb_x = lane_x + math.floor((st.scroll_x / max_sx) * track_travel)
        end
        UI.set_color((st.drag_mode == "hscroll" or hov_sb) and UI.theme.text or UI.theme.text_muted)
        love.graphics.rectangle("fill", thumb_x, sb_y + 3, thumb_w, SCROLLBAR_H - 5)
    end

    -- =======================================================================
    -- 5. PLAYHEAD NEEDLE (runs cleanly over Ruler + All Video & FX Tracks!)
    -- =======================================================================
    local ph_x = math.floor(Timeline.frame_to_x(cur_frame, lane_x))
    if ph_x >= lane_x and ph_x <= lane_x + lane_w then
        UI.set_color(UI.theme.text)
        love.graphics.polygon("fill", ph_x - 5, ruler_y, ph_x + 5, ruler_y, ph_x, ruler_y + 9)
        love.graphics.rectangle("fill", ph_x, ruler_y + 8, 1, sb_y - ruler_y - 8)
    end
end

return Timeline
