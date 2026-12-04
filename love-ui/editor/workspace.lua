-- Kdenlive-Inspired Video Editorial Workspace (Studio Redesign Part I §6, ST-14..ST-16, ASSET-01..04, NLE-01)
-- Left dock: Project Bin (shared Assets + editable Image Compositions with explicit Add Editable / Original / Snapshot / Make Unique / Edit Source) | Effects
-- Center: Switchable / Dual Source Monitor (scrub bin item, mark I/O, Insert / Overwrite!) + Project Monitor (J/K/L, Space, Scopes)
-- Right dock: Universal Contextual Inspector (explicit Clip / Track / Master scope — zero silent fallback!)
-- Bottom: Kdenlive Editorial Timeline (Ghost Drag + Snap + Atomic Rust Commit)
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
VideoWS.show_scopes = false
VideoWS.scope_kind = 1 -- LumaWaveform default for video
VideoWS.source_item = nil -- { kind="asset"|"comp", key=string, name=string, duration=int, width=int, height=int }
VideoWS.source_frame = 0
VideoWS.source_in = 0
VideoWS.source_out = 90
VideoWS.bin_scroll = 0

function VideoWS.resolve_target(state)
    local nle = state.nle
    if not nle then
        return { valid = false, warning = "Project not initialized." }
    end
    local scope = KTimeline.selected_scope
    if scope == "master" then
        nle.effect_layers = nle.effect_layers or {}
        return {
            valid = true,
            scope = "master",
            owner_id = 0,
            breadcrumb = "Sequence > Master FX",
            effects = nle.effect_layers,
        }
    elseif scope == "track" then
        local tr = (nle.tracks or {})[KTimeline.selected_track_idx]
        if not tr then
            return { valid = false, warning = "Select a video track header (V1, V2…) to edit Track FX.", offer_master = true }
        end
        tr.effects = tr.effects or {}
        return {
            valid = true,
            scope = "track",
            owner_id = tr.id,
            breadcrumb = "Sequence > Track " .. (tr.name or "V1"),
            effects = tr.effects,
        }
    else -- "clip"
        for ti, tr in ipairs(nle.tracks or {}) do
            for _, cl in ipairs(tr.clips or {}) do
                if cl.id == KTimeline.selected_clip_id then
                    cl.effects = cl.effects or {}
                    return {
                        valid = true,
                        scope = "clip",
                        owner_id = cl.id,
                        track_idx = ti - 1,
                        breadcrumb = "Sequence > " .. (tr.name or "V1") .. " > " .. (cl.name or "Clip"),
                        effects = cl.effects,
                        clip = cl,
                    }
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

local function draw_project_bin(x, y, w, h, state, dispatch)
    local pad = 8
    local ix = x + pad
    local iw = w - pad * 2
    local cy = y + pad

    local bw = math.floor((iw - 4) * 0.5)
    if UI.button("vbin_imp", "+ Import Media", ix, cy, bw, 24, { primary = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("media.import_bin")
    end
    if UI.button("vbin_addv", "+ Add to V1", ix + bw + 4, cy, iw - bw - 4, 24, { font = UI.fonts.xs, align = "center" }) then
        dispatch("media.import_video")
    end
    cy = cy + 30
    UI.dotted_hline(x, cy, w)
    cy = cy + 6

    local list_y = cy
    local list_h = math.max(60, (y + h) - list_y - 4)
    UI.set_clip(x, list_y, w, list_h)
    local ly = list_y - VideoWS.bin_scroll

    -- 1. Editable Image Compositions (ST-09 Handoff: Editable | Original | Snapshot!)
    local comps = (state.nle and state.nle.compositions) or {}
    if #comps > 0 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print("EDITABLE ARTWORK COMPOSITIONS", ix, ly)
        ly = ly + 16
        for _, comp in ipairs(comps) do
            local ch = 64
            UI.set_color(UI.theme.bg)
            love.graphics.rectangle("fill", ix, ly, iw, ch)
            UI.dotted_rect(ix, ly, iw, ch, UI.theme.accent)

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, "[COMP] " .. (comp.name or comp.comp_id), iw - 60), ix + 6, ly + 5)
            if UI.button("vbin_src_c_" .. tostring(comp.comp_id), "Src", ix + iw - 50, ly + 3, 44, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                VideoWS.source_item = {
                    kind = "comp", key = "comp:" .. comp.comp_id, comp_id = comp.comp_id,
                    name = comp.name or comp.comp_id,
                    duration = (comp.timing and comp.timing.duration_frames) or 150,
                    width = comp.canvas_width or 1920, height = comp.canvas_height or 1080,
                }
                VideoWS.source_frame = 0
                VideoWS.source_in = 0
                VideoWS.source_out = VideoWS.source_item.duration
                if VideoWS.monitor_mode == "project" then VideoWS.monitor_mode = "dual" end
            end

            UI.set_color(UI.theme.text_muted)
            love.graphics.print(string.format("%dx%d · %d layer(s)", comp.canvas_width or 0, comp.canvas_height or 0, comp.layers and #comp.layers or 0), ix + 6, ly + 21)

            -- Explicit 3-mode Image-to-Video Handoff buttons!
            local b3w = math.floor((iw - 14) / 3)
            if UI.button("vbin_ce_" .. tostring(comp.comp_id), "+Editable", ix + 4, ly + 39, b3w, 20, { primary = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("comp.add_mode", { comp_id = comp.comp_id, mode = "editable" })
            end
            if UI.button("vbin_co_" .. tostring(comp.comp_id), "+Orig", ix + 4 + b3w + 3, ly + 39, b3w, 20, { font = UI.fonts.xs, align = "center" }) then
                dispatch("comp.add_mode", { comp_id = comp.comp_id, mode = "original" })
            end
            if UI.button("vbin_cs_" .. tostring(comp.comp_id), "+Snap", ix + 4 + (b3w + 3) * 2, ly + 39, iw - 8 - (b3w + 3) * 2, 20, { font = UI.fonts.xs, align = "center" }) then
                dispatch("comp.add_mode", { comp_id = comp.comp_id, mode = "snapshot" })
            end
            ly = ly + ch + 6
        end
    end

    -- 2. Shared Media Bin Assets (Video / Image / Audio)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_dim)
    local assets = (state.nle and state.nle.assets) or {}
    love.graphics.print("MEDIA ASSETS (" .. tostring(#assets) .. ")", ix, ly)
    ly = ly + 16
    if #assets == 0 then
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("Project Bin is empty.\nImport video/images or open an image in Image Workspace — it automatically appears here!", ix, ly + 4, iw, "left")
    else
        for _, a in ipairs(assets) do
            local ah = 46
            UI.set_color(UI.theme.bg)
            love.graphics.rectangle("fill", ix, ly, iw, ah)
            UI.dotted_rect(ix, ly, iw, ah)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(a.offline and UI.theme.danger or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, (a.offline and "[OFF] " or "") .. (a.name or "Asset"), iw - 104), ix + 6, ly + 5)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, string.format("%s · %dx%d · %df", tostring(a.kind or "media"), a.width or 0, a.height or 0, a.duration_frames or 0), iw - 104), ix + 6, ly + 23)

            if UI.button("vbin_s_" .. tostring(a.id), "Src", ix + iw - 96, ly + 12, 40, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                VideoWS.source_item = {
                    kind = "asset", key = a.path, path = a.path, name = a.name,
                    duration = math.max(1, a.duration_frames or 150),
                    width = a.width or 1920, height = a.height or 1080,
                    is_image = (a.kind == "image"),
                }
                VideoWS.source_frame = 0
                VideoWS.source_in = 0
                VideoWS.source_out = VideoWS.source_item.duration
                if VideoWS.monitor_mode == "project" then VideoWS.monitor_mode = "dual" end
            end
            if UI.button("vbin_p_" .. tostring(a.id), "+V1", ix + iw - 52, ly + 12, 46, 22, { font = UI.fonts.xs, align = "center" }) then
                dispatch("nle.append_clip_path", a.path)
            end
            ly = ly + ah + 5
        end
    end

    UI.set_clip()
    VideoWS._bin_rect = { x = x, y = list_y, w = w, h = list_h }
end

local function draw_source_monitor(x, y, w, h, state, dispatch)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)
    UI.dotted_rect(x, y, w, h)

    local bar_h = 24
    local ctrl_h = 30
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, bar_h)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    local src = VideoWS.source_item
    love.graphics.print(UI.truncate(UI.fonts.xs, "SOURCE MONITOR: " .. (src and src.name or "Click [Src] on any Bin Asset"), w - 16), x + 8, y + 5)

    local vy, vh = y + bar_h, math.max(40, h - bar_h - ctrl_h)
    if src and state.bridge then
        local rev_key = (src.kind == "comp") and (state.status and state.status.state_revision or 0) or 0
        local img = state.bridge:render_source_preview(src.key, VideoWS.source_frame, 480, 270, rev_key)
        if img then
            local sc = math.min((w - 16) / img:getWidth(), (vh - 12) / img:getHeight())
            local dw, dh = img:getWidth() * sc, img:getHeight() * sc
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(img, math.floor(x + (w - dw) * 0.5), math.floor(vy + (vh - dh) * 0.5), 0, sc, sc)
        end
    else
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("Select [Src] on any Project Bin item to preview, mark In/Out, and 3-point Insert/Overwrite.", x + 16, vy + vh * 0.42, w - 32, "center")
    end

    -- Source monitor bottom controls: Scrub + Mark I / O + Insert / Overwrite
    local cy = y + h - ctrl_h
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, cy, w, ctrl_h)
    UI.dotted_hline(x, cy, w)
    if src then
        local bx = x + 6
        if UI.button("sm_in", "I:" .. tostring(VideoWS.source_in), bx, cy + 4, 52, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            VideoWS.source_in = VideoWS.source_frame
            if VideoWS.source_out <= VideoWS.source_in then VideoWS.source_out = math.min(src.duration, VideoWS.source_in + 30) end
        end
        bx = bx + 56
        if UI.button("sm_out", "O:" .. tostring(VideoWS.source_out), bx, cy + 4, 54, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            VideoWS.source_out = math.max(VideoWS.source_in + 1, VideoWS.source_frame)
        end
        bx = bx + 58
        -- Compact source scrubber
        local sc_w = math.max(40, (x + w - 134) - bx)
        local nf, ch = UI.slider("sm_scrub", "", VideoWS.source_frame, 0, math.max(1, src.duration - 1), bx, cy - 10, sc_w, { int = true })
        if ch then VideoWS.source_frame = math.floor(nf) end

        if UI.button("sm_ins", "Insert", x + w - 128, cy + 4, 60, 22, { primary = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("nle.three_point", { op = "insert", src = src, in_f = VideoWS.source_in, out_f = VideoWS.source_out })
        end
        if UI.button("sm_ovr", "Over", x + w - 64, cy + 4, 58, 22, { font = UI.fonts.xs, align = "center" }) then
            dispatch("nle.three_point", { op = "overwrite", src = src, in_f = VideoWS.source_in, out_f = VideoWS.source_out })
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
    local pm_hdr = string.format("PROJECT  (%s · %dx%d)", st.smpte_tc or "00:00:00:00", st.out_w or 0, st.out_h or 0)
    love.graphics.print(UI.truncate(UI.fonts.xs, pm_hdr, math.max(40, w - 172)), x + 8, y + 5)

    -- Monitor mode switches on right
    local rx = x + w - 6
    for _, m in ipairs({ { "dual", "Dual" }, { "project", "Proj" } }) do
        rx = rx - 46
        if UI.button("pm_m_" .. m[1], m[2], rx, y + 3, 44, 18, { active = VideoWS.monitor_mode == m[1], ghost = true, font = UI.fonts.xs, align = "center" }) then
            VideoWS.monitor_mode = m[1]
        end
        rx = rx - 3
    end
    rx = rx - 56
    if UI.button("pm_scp", "Scopes", rx, y + 3, 54, 18, { active = VideoWS.show_scopes, ghost = true, font = UI.fonts.xs, align = "center" }) then
        VideoWS.show_scopes = not VideoWS.show_scopes
    end

    local vy, vh = y + bar_h, math.max(40, h - bar_h - ctrl_h)
    local out_img = state.bridge and state.bridge.out_img
    if out_img and state.nle and state.nle.tracks then
        local has_clips = false
        for _, tr in ipairs(state.nle.tracks) do
            if tr.clips and #tr.clips > 0 then has_clips = true; break end
        end
        if has_clips then
            local sc = math.min((w - 16) / math.max(1, out_img:getWidth()), (vh - 12) / math.max(1, out_img:getHeight()))
            local dw, dh = out_img:getWidth() * sc, out_img:getHeight() * sc
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(out_img, math.floor(x + (w - dw) * 0.5), math.floor(vy + (vh - dh) * 0.5), 0, sc, sc)
        else
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(UI.theme.text_dim)
            love.graphics.printf("Sequence Timeline is Empty", x, vy + vh * 0.35, w, "center")
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            love.graphics.printf("Add editable artwork or video clips from the Project Bin on the left.", x + 16, vy + vh * 0.35 + 24, w - 32, "center")
        end
    end

    if VideoWS.show_scopes and state.bridge then
        local sc_img = state.bridge:render_scope(VideoWS.scope_kind, 200, 100, st.rendered_revision or 0)
        if sc_img then
            local sx_o, sy_o = x + w - 210, vy + vh - 110
            UI.set_color(UI.theme.bg, 0.88)
            love.graphics.rectangle("fill", sx_o - 3, sy_o - 18, 206, 120)
            UI.solid_rect_outline(sx_o - 3, sy_o - 18, 206, 120, UI.theme.border_dotted)
            local names = { "Histogram", "Luma Wave", "RGB Parade", "Vectorscope" }
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            love.graphics.print(names[VideoWS.scope_kind + 1] or "Scope", sx_o, sy_o - 16)
            if UI.button("vid_sc_n", "Next", sx_o + 158, sy_o - 17, 42, 15, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                VideoWS.scope_kind = (VideoWS.scope_kind + 1) % 4
            end
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(sc_img, sx_o, sy_o)
        end
    end

    -- Transport Bar: |< < Play/Pause > >| Loop Work Area
    local cy = y + h - ctrl_h
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, cy, w, ctrl_h)
    UI.dotted_hline(x, cy, w)
    local total_f = st.nle_total_frames or 150
    local cur_f = st.current_frame or 0
    local cx = math.floor(x + w * 0.5 - 120)
    if UI.button("pt_home", "|<", cx, cy + 5, 32, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then dispatch("playback.seek", 0) end
    if UI.button("pt_prev", "<", cx + 36, cy + 5, 28, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then dispatch("playback.seek", math.max(0, cur_f - 1)) end
    if UI.button("pt_play", state.playing and "Pause" or "Play", cx + 68, cy + 5, 64, 22, { primary = true, font = UI.fonts.xs, align = "center" }) then dispatch("playback.toggle") end
    if UI.button("pt_next", ">", cx + 136, cy + 5, 28, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then dispatch("playback.seek", math.min(total_f - 1, cur_f + 1)) end
    if UI.button("pt_loop", "Loop", cx + 168, cy + 5, 48, 22, { active = state.nle and state.nle.loop_work_area, ghost = true, font = UI.fonts.xs, align = "center" }) then
        if state.nle then state.nle.loop_work_area = not state.nle.loop_work_area; dispatch("nle.commit_live") end
    end
end

function VideoWS.draw(x, y, w, h, state, dispatch)
    local tl_h = math.max(175, math.min(math.floor(h * 0.50), math.floor(h * VideoWS.tl_frac)))
    local top_h = h - tl_h

    local lw = math.max(175, math.min(math.floor(w * 0.27), VideoWS.left_w))
    local rw = math.max(220, math.min(math.floor(w * 0.34), VideoWS.right_w))
    local cx = x + lw
    local cw = math.max(200, w - lw - rw)
    local rx = cx + cw

    -- 1. Left Dock: Project Bin | Effects
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, lw, top_h)
    UI.dotted_vline(cx - 1, y, top_h)
    local tw = math.floor((lw - 14) * 0.5)
    if UI.button("vlt_bin", "Project Bin", x + 6, y + 6, tw, 24, { active = VideoWS.left_tab == "bin", font = UI.fonts.xs, align = "center" }) then VideoWS.left_tab = "bin" end
    if UI.button("vlt_fx", "Effects", x + 8 + tw, y + 6, lw - 14 - tw, 24, { active = VideoWS.left_tab == "effects", font = UI.fonts.xs, align = "center" }) then VideoWS.left_tab = "effects" end
    UI.dotted_hline(x, y + 34, lw)

    if VideoWS.left_tab == "bin" then
        draw_project_bin(x, y + 36, lw - 1, top_h - 36, state, dispatch)
    else
        Library.draw(x, y + 36, lw - 1, top_h - 36, state, dispatch)
    end

    -- 2. Center Monitors (Dual Source + Project OR Single Project)
    if VideoWS.monitor_mode == "dual" and cw >= 460 then
        local half = math.floor((cw - 4) * 0.5)
        draw_source_monitor(cx, y, half, top_h, state, dispatch)
        draw_project_monitor(cx + half + 4, y, cw - half - 4, top_h, state, dispatch)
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
    for _, bt in ipairs({
        { id = "timeline",  label = "Timeline" },
        { id = "keyframes", label = "Keyframes" },
        { id = "curves",    label = "Curves" },
        { id = "drivers",   label = "Drivers & Loop" },
    }) do
        local btw = UI.fonts.xs:getWidth(bt.label) + 16
        if UI.button("vbt_" .. bt.id, bt.label, btx, by + 3, btw, 20, { active = VideoWS.bottom_tab == bt.id, ghost = VideoWS.bottom_tab ~= bt.id, font = UI.fonts.xs, align = "center" }) then
            VideoWS.bottom_tab = bt.id
        end
        btx = btx + btw + 4
    end
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_muted)
    local scope_note = "Target: " .. ((target and target.breadcrumb) or "No Selection")
    local avail = (x + w - 8) - (btx + 12)
    if avail > 80 then
        love.graphics.print(UI.truncate(UI.fonts.xs, scope_note, avail), btx + 12, by + 6)
    end

    local dock_y = by + tab_h
    local dock_h = math.max(120, tl_h - tab_h)
    if VideoWS.bottom_tab == "timeline" then
        KTimeline.draw(x, dock_y, w, dock_h, state, dispatch)
    else
        AnimDock.draw_dock(x, dock_y, w, dock_h, VideoWS.bottom_tab, target, state, dispatch)
    end
end

function VideoWS.on_wheel(wx, wy)
    if VideoWS.bottom_tab == "timeline" then
        if KTimeline.on_wheel(wx, wy) then return true end
    else
        if AnimDock.on_wheel(wy) then return true end
    end
    if Library.on_wheel(wy) then return true end
    if Inspector.on_wheel(wy) then return true end
    return false
end

return VideoWS
