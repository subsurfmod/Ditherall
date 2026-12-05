-- Welcome / Home Screen (Studio Redesign Part I §4, HOME-01..05, UX-39, UX-44)
-- Clean cold start with ZERO hidden demo sphere project!
-- Includes Primary Actions, Crash Recovery Banner with two-step Dismiss confirmation,
-- independently scrollable Recent Projects (50+) and Starter Templates,
-- and a Technical New Project Wizard cleanly separated from templates.
local UI = require("lib.ui")

local Welcome = {}

Welcome.wizard_open = false
Welcome.wizard = {
    title = "Untitled",
    workspace = "image", -- "image" | "video" | "motion"
    width = 1920,
    height = 1080,
    fps_num = 30,
    fps_den = 1,
    duration_frames = 150,
    transparent_bg = false,
    load_sample = false,
}

-- Independent scroll & confirmation state (UX-39)
Welcome.page_scroll = 0
Welcome._page_max_scroll = 0
Welcome.recents_scroll = 0
Welcome._recents_max_scroll = 0
Welcome.templates_scroll = 0
Welcome._templates_max_scroll = 0
Welcome._confirm_dismiss_key = nil

Welcome.TEMPLATES = {
    { id = "blank",          name = "Blank Canvas",       meta = "1920x1080 · Clean Start",       ws = "image" },
    { id = "retro_pixel",    name = "Retro Pixel Art",    meta = "1080x1080 · Bayer 4x4 + PICO8", ws = "image" },
    { id = "riso_poster",    name = "Risograph Poster",   meta = "1200x1600 · Grain + Title",     ws = "image" },
    { id = "spectral_art",   name = "Spectral Line Art",  meta = "1600x1000 · Phosphor Waves",    ws = "image" },
    { id = "phosphor_loop",  name = "Traveling Phosphor", meta = "1080x1080 · 5s Exact Loop",     ws = "motion" },
    { id = "vertical_short", name = "Vertical Short",     meta = "1080x1920 · 9:16 Video",        ws = "video" },
    { id = "wide_video",     name = "Widescreen Video",   meta = "1920x1080 · 16:9 NLE",          ws = "video" },
    { id = "analog_title",   name = "Analog Title Card",  meta = "1920x1080 · Rolling CRT Loop",  ws = "motion" },
}

local SIZE_PRESETS = {
    { label = "1080p",  w = 1920, h = 1080 },
    { label = "Square", w = 1080, h = 1080 },
    { label = "9:16",   w = 1080, h = 1920 },
    { label = "Poster", w = 1200, h = 1600 },
    { label = "4K",     w = 3840, h = 2160 },
}

local FPS_PRESETS = {
    { label = "24",    num = 24,    den = 1 },
    { label = "29.97", num = 30000, den = 1001 },
    { label = "30",    num = 30,    den = 1 },
    { label = "60",    num = 60,    den = 1 },
}

function Welcome.draw(x, y, w, h, state, dispatch)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)

    local pad = math.min(28, math.max(12, math.floor(w * 0.025)))
    local inner_w = math.min(1180, math.max(280, w - pad * 2))
    local ox = math.floor(x + (w - inner_w) * 0.5)
    local _, full_H = UI.logical_dimensions()

    -- Pre-check tight heights when New Project Wizard is open so nothing overflows off screen
    local gap = 10
    local cols = (inner_w >= 1160) and 6 or ((inner_w >= 540) and 3 or 2)
    local card_h = 58
    local rows_actions = math.ceil(6 / cols)
    local compact_wiz = (inner_w < 820)
    local wh = compact_wiz and 200 or 170
    local recs_preview = state.recovery_sessions or {}
    local est_top = 18 + 48 + 12 + (#recs_preview > 0 and 68 or 0)
    local actions_h = rows_actions * (card_h + gap) + 6
    local wiz_h = Welcome.wizard_open and (wh + 12) or 0
    local est_rem_with_actions = h - (est_top + actions_h + wiz_h) - 12
    local collapse_actions = Welcome.wizard_open and (full_H < 520 or est_rem_with_actions < 140)
    local min_bottom_h = 140
    local min_content_h = est_top + (collapse_actions and 0 or actions_h) + wiz_h + min_bottom_h + 12
    local need_page_scroll = (min_content_h > h + 1)
    if need_page_scroll then
        Welcome._page_max_scroll = math.max(0, min_content_h - h)
        Welcome.page_scroll = math.max(0, math.min(Welcome._page_max_scroll, Welcome.page_scroll or 0))
        UI.register_scroll_region("welcome_page", x, y, w, h, 5, function(dy)
            Welcome.page_scroll = math.max(0, math.min(Welcome._page_max_scroll or 0, (Welcome.page_scroll or 0) - dy * 36))
            return true
        end)
    else
        Welcome._page_max_scroll = 0
        Welcome.page_scroll = 0
    end

    UI.push_clip(x, y, w, h)
    local cy = y + 18 - (Welcome.page_scroll or 0)

    -- Header
    love.graphics.setFont(UI.fonts.title)
    UI.set_color(UI.theme.text)
    love.graphics.print("UNDITHERED STUDIO", ox, cy)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_dim)
    local sub_max = (state.status and state.status.has_user_media) and math.max(100, inner_w - 232) or inner_w
    love.graphics.print(UI.truncate(UI.fonts.xs, "Image Dithering · Multi-Track Video NLE · Seamless Motion & Composition Studio", sub_max), ox, cy + 24)
    if state.status and state.status.has_user_media then
        local rw = math.min(220, math.max(120, math.floor(inner_w * 0.34)))
        local rlbl = (rw < 210) and "Resume Project →" or "Return to Current Project →"
        if UI.button("home_resume", rlbl, ox + inner_w - rw, cy + 2, rw, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("workspace." .. (state.last_editor_tab or "image"))
        end
    end
    cy = cy + 48
    UI.dotted_hline(ox, cy, inner_w)
    cy = cy + 12

    -- Crash Recovery Banner (REC-01..04, UX-39 two-step dismiss confirmation!)
    local recs = state.recovery_sessions or {}
    if #recs > 0 then
        local r = recs[1]
        local rec_key = tostring(r.session_id or r.project_id or r.latest_snapshot_path or "rec1")
        local confirming = (Welcome._confirm_dismiss_key == rec_key)
        local bh = 56
        UI.set_color(UI.theme.warn_bg)
        love.graphics.rectangle("fill", ox, cy, inner_w, bh)
        UI.solid_rect_outline(ox, cy, inner_w, bh, confirming and UI.theme.danger or UI.theme.warn)

        local right_btns_w = confirming and 220 or ((r.original_path and r.original_path ~= "") and 286 or 194)
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(confirming and UI.theme.danger or UI.theme.warn)
        local hdr = confirming and "PERMANENTLY DISCARD UNSAVED RECOVERY SESSION?" or "UNSAVED SESSION AVAILABLE FOR RECOVERY"
        love.graphics.print(UI.truncate(UI.fonts.sm, hdr, math.max(80, inner_w - right_btns_w - 24)), ox + 12, cy + 8)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text)
        local meta = string.format(
            "%s  (%d unsaved change(s)%s)",
            r.title or "Untitled",
            tonumber(r.unsaved_revisions) or 1,
            (r.corrupt_skipped and r.corrupt_skipped > 0) and (" · skipped " .. r.corrupt_skipped .. " corrupt snapshot") or ""
        )
        love.graphics.print(UI.truncate(UI.fonts.xs, meta, math.max(80, inner_w - right_btns_w - 24)), ox + 12, cy + 31)

        if confirming then
            if UI.button("rec_dismiss_confirm", "Confirm Dismiss?", ox + inner_w - 214, cy + 14, 130, 28, { danger = true, font = UI.fonts.xs, align = "center" }) then
                Welcome._confirm_dismiss_key = nil
                dispatch("recovery.dismiss", r)
            end
            if UI.button("rec_dismiss_cancel", "Cancel", ox + inner_w - 78, cy + 14, 68, 28, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                Welcome._confirm_dismiss_key = nil
            end
        else
            local bx = ox + inner_w - right_btns_w
            if UI.button("rec_restore", "Recover", bx, cy + 14, 92, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
                Welcome._confirm_dismiss_key = nil
                dispatch("recovery.restore", r)
            end
            bx = bx + 98
            if r.original_path and r.original_path ~= "" then
                if UI.button("rec_orig", "Last Saved", bx, cy + 14, 86, 28, { font = UI.fonts.xs, align = "center" }) then
                    Welcome._confirm_dismiss_key = nil
                    dispatch("project.open_path", r.original_path)
                end
                bx = bx + 92
            end
            if UI.button("rec_dismiss", "Dismiss", ox + inner_w - 84, cy + 14, 74, 28, { danger = true, font = UI.fonts.xs, align = "center" }) then
                Welcome._confirm_dismiss_key = rec_key
            end
        end
        cy = cy + bh + 12
    else
        Welcome._confirm_dismiss_key = nil
    end

    -- Row 1: Primary Quick-Action Cards (6 clear entry points; collapsed on tight heights when Wizard is open)
    if not collapse_actions then
        local actions = {
            { id = "media.open_image",   title = "Open Image…",        sub = "Edit photo in Image Studio", primary = true },
            { id = "media.import_video", title = "Import Video…",      sub = "Cut & process in Video NLE", primary = false },
            { id = "home.wizard_image",  title = "New Image",          sub = "Custom canvas & layers",     primary = false },
            { id = "home.wizard_video",  title = "New Video Sequence", sub = "Multi-track A/V timeline",   primary = false },
            { id = "home.wizard_motion", title = "New Seamless Loop",  sub = "Exact phase-loop artwork",   primary = false },
            { id = "project.open",       title = "Open .dith Project…",sub = "Supports .dith & .undither", primary = false },
        }
        local card_w = math.floor((inner_w - gap * (cols - 1)) / cols)
        for i, a in ipairs(actions) do
            local col = (i - 1) % cols
            local row = math.floor((i - 1) / cols)
            local cx = ox + col * (card_w + gap)
            local ry = cy + row * (card_h + gap)
            local card_id = "home_act_" .. a.id
            local hov = UI.in_rect(cx, ry, card_w, card_h) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == card_id)
            if hov and UI.pressed then UI.press_id = card_id end
            local clicked = hov and UI.released and UI.press_id == card_id
            UI.set_color(a.primary and (hov and UI.theme.primary_hover or UI.theme.primary_bg) or (hov and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", cx, ry, card_w, card_h)
            if a.primary then
                UI.solid_rect_outline(cx, ry, card_w, card_h, UI.theme.primary_bg)
            elseif hov then
                UI.solid_rect_outline(cx, ry, card_w, card_h, UI.theme.border_solid)
            else
                UI.dotted_rect(cx, ry, card_w, card_h)
            end
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(a.primary and UI.theme.primary_text or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.sm, a.title, math.max(20, card_w - 20)), cx + 10, ry + 10)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(a.primary and UI.theme.primary_text or UI.theme.text_dim)
            love.graphics.print(UI.truncate(UI.fonts.xs, a.sub, math.max(20, card_w - 20)), cx + 10, ry + 32)
            if clicked then
                if a.id == "home.wizard_image" then
                    Welcome.wizard_open = true; Welcome.wizard.workspace = "image"
                elseif a.id == "home.wizard_video" then
                    Welcome.wizard_open = true; Welcome.wizard.workspace = "video"
                elseif a.id == "home.wizard_motion" then
                    Welcome.wizard_open = true; Welcome.wizard.workspace = "motion"
                else
                    dispatch(a.id)
                end
            end
        end
        cy = cy + rows_actions * (card_h + gap) + 6
    end

    -- Optional Technical New Project Wizard Drawer (separated cleanly from starter templates!)
    if Welcome.wizard_open then
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", ox, cy, inner_w, wh)
        UI.solid_rect_outline(ox, cy, inner_w, wh, UI.theme.accent or UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.text)
        love.graphics.print("NEW PROJECT SETTINGS", ox + 12, cy + 10)

        local wy = cy + 32
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("Title:", ox + 12, wy + 5)
        local title_w = math.min(190, math.max(110, inner_w - 360))
        local _, cleared = UI.text_box("wiz_title", Welcome.wizard.title, "Untitled", ox + 60, wy, title_w, 24, {
            on_change = function(nv) Welcome.wizard.title = nv end,
        })
        if cleared then Welcome.wizard.title = "" end

        local ws_x = ox + 60 + title_w + 12
        for _, ws in ipairs({ { "image", "Image" }, { "video", "Video" }, { "motion", "Motion Loop" } }) do
            local bw = (ws[1] == "motion") and 92 or 66
            if ws_x + bw <= ox + inner_w - 10 then
                if UI.button("wiz_ws_" .. ws[1], ws[2], ws_x, wy, bw, 24, { active = Welcome.wizard.workspace == ws[1], font = UI.fonts.xs, align = "center" }) then
                    Welcome.wizard.workspace = ws[1]
                end
            end
            ws_x = ws_x + bw + 4
        end

        wy = wy + 32
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(string.format("Canvas: %dx%d", Welcome.wizard.width, Welcome.wizard.height), ox + 12, wy + 5)
        local sx = ox + 148
        for _, sp in ipairs(SIZE_PRESETS) do
            if sx + 60 <= ox + inner_w - 10 then
                if UI.button("wiz_sz_" .. sp.label, sp.label, sx, wy, 58, 22, { active = Welcome.wizard.width == sp.w and Welcome.wizard.height == sp.h, font = UI.fonts.xs, align = "center" }) then
                    Welcome.wizard.width = sp.w; Welcome.wizard.height = sp.h
                end
            end
            sx = sx + 62
        end

        local fx
        if compact_wiz then
            wy = wy + 30
            fx = ox + 12
        else
            fx = sx + 12
        end
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("FPS:", fx, wy + 5)
        fx = fx + 34
        for _, fp in ipairs(FPS_PRESETS) do
            if fx + 46 <= ox + inner_w - 10 then
                if UI.button("wiz_fps_" .. fp.label, fp.label, fx, wy, 46, 22, { active = Welcome.wizard.fps_num == fp.num, font = UI.fonts.xs, align = "center" }) then
                    Welcome.wizard.fps_num = fp.num; Welcome.wizard.fps_den = fp.den
                end
            end
            fx = fx + 50
        end

        wy = wy + 34
        local t_avail = math.max(180, inner_w - 36)
        local tbg_w = math.min(176, math.floor(t_avail * 0.48))
        local smp_w = math.min(196, math.max(80, t_avail - tbg_w - 12))
        local tbg, _ = UI.toggle("wiz_tbg", "Transparent BG", Welcome.wizard.transparent_bg, ox + 12, wy, tbg_w)
        Welcome.wizard.transparent_bg = tbg
        local smp, _ = UI.toggle("wiz_smp", "Load Studio Sample", Welcome.wizard.load_sample, ox + 12 + tbg_w + 12, wy, smp_w)
        Welcome.wizard.load_sample = smp

        local btn_y = math.max(wy + 34, cy + wh - 36)
        if UI.button("wiz_cancel", "Cancel", ox + inner_w - 222, btn_y, 88, 26, { font = UI.fonts.xs, align = "center" }) then
            Welcome.wizard_open = false
        end
        if UI.button("wiz_create", "Create Project", ox + inner_w - 126, btn_y, 116, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
            Welcome.wizard_open = false
            dispatch("project.create_template", {
                template = "blank",
                title = (Welcome.wizard.title ~= "" and Welcome.wizard.title) or "Untitled",
                workspace = Welcome.wizard.workspace,
                width = Welcome.wizard.width,
                height = Welcome.wizard.height,
                fps_num = Welcome.wizard.fps_num,
                fps_den = Welcome.wizard.fps_den,
                duration_frames = Welcome.wizard.duration_frames,
                transparent_bg = Welcome.wizard.transparent_bg,
                load_sample = Welcome.wizard.load_sample,
            })
        end
        cy = cy + wh + 12
    end

    -- Bottom split: Left = Scrollable Recent Projects (42%) | Right = Scrollable Starter Templates (58%)
    local rem_h = need_page_scroll and min_bottom_h or math.max(80, (y + h) - cy - 12)
    local left_w = math.floor(inner_w * 0.42)
    local right_x = ox + left_w + 18
    local right_w = math.max(160, inner_w - left_w - 18)

    local recents = state.recent_projects or {}

    -- =========================================================================
    -- RECENT PROJECTS (Independently Scrollable — UX-39, handles 50+ recents!)
    -- =========================================================================
    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.sm, string.format("RECENT PROJECTS (%d)", #recents), left_w), ox, cy)
    UI.dotted_hline(ox, cy + 20, left_w)

    local rec_list_y = cy + 26
    local rec_list_h = math.max(80, rem_h - 26)
    UI.register_scroll_region("welcome_recents", ox, rec_list_y, left_w, rec_list_h, 10, function(dy)
        Welcome.recents_scroll = math.max(0, math.min(Welcome._recents_max_scroll or 0, (Welcome.recents_scroll or 0) - dy * 36))
        return true
    end)

    UI.push_clip(ox, rec_list_y, left_w, rec_list_h)
    local rec_inner_w = math.max(100, left_w - 10)
    local ry0 = rec_list_y
    local ry = ry0 - (Welcome.recents_scroll or 0)

    if #recents == 0 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("No recent .dith projects yet.\nOpen an image, import a video, or start from a template.", ox, rec_list_y + 6, rec_inner_w, "left")
        ry = ry + 64
    else
        for i, rec in ipairs(recents) do
            local row_h = 40
            if ry + row_h >= rec_list_y and ry <= rec_list_y + rec_list_h then
                local row_id = "rec_open_" .. i
                local hov = UI.in_rect(ox, ry, math.max(40, rec_inner_w - 72), row_h) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == row_id)
                if hov and UI.pressed then UI.press_id = row_id end
                local clicked = hov and UI.released and UI.press_id == row_id

                UI.set_color(hov and UI.theme.surface_hi or UI.theme.surface)
                love.graphics.rectangle("fill", ox, ry, rec_inner_w, row_h)
                UI.dotted_rect(ox, ry, rec_inner_w, row_h)

                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(rec.missing and UI.theme.danger or UI.theme.text)
                local pfx = rec.pinned and "[*] " or ""
                love.graphics.print(UI.truncate(UI.fonts.xs, pfx .. (rec.title or "Untitled"), math.max(40, rec_inner_w - 86)), ox + 8, ry + 6)
                UI.set_color(rec.missing and UI.theme.danger or UI.theme.text_muted)
                local sub = rec.missing and ("MISSING: " .. (rec.path or "")) or (rec.path or "")
                love.graphics.print(UI.truncate(UI.fonts.xs, sub, math.max(40, rec_inner_w - 86)), ox + 8, ry + 22)

                if clicked then
                    dispatch("project.open_path", rec.path)
                end
                if UI.button("rec_pin_" .. i, rec.pinned and "*" or "-", ox + rec_inner_w - 64, ry + 8, 28, 24, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = rec.pinned and "Unpin project" or "Pin project" }) then
                    dispatch("recent.pin", rec.path)
                end
                if UI.button("rec_rm_" .. i, "×", ox + rec_inner_w - 32, ry + 8, 28, 24, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Remove from recent list" }) then
                    dispatch("recent.remove", rec.path)
                end
            end
            ry = ry + row_h + 6
        end
    end

    local rec_content_h = (ry + (Welcome.recents_scroll or 0)) - ry0 + 6
    UI.pop_clip()

    Welcome._recents_max_scroll = math.max(0, rec_content_h - rec_list_h)
    local ns_rec = UI.draw_scrollbar("welcome_recents_sb", ox, rec_list_y, left_w, rec_list_h, Welcome.recents_scroll, rec_content_h)
    Welcome.recents_scroll = math.max(0, math.min(Welcome._recents_max_scroll, ns_rec))

    -- =========================================================================
    -- STARTER TEMPLATES (Independently Scrollable — UX-39, zero clipped cards!)
    -- =========================================================================
    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.sm, string.format("STARTER TEMPLATES (%d)", #Welcome.TEMPLATES), right_w), right_x, cy)
    UI.dotted_hline(right_x, cy + 20, right_w)

    local tpl_list_y = cy + 26
    local tpl_list_h = math.max(80, rem_h - 26)
    UI.register_scroll_region("welcome_templates", right_x, tpl_list_y, right_w, tpl_list_h, 10, function(dy)
        Welcome.templates_scroll = math.max(0, math.min(Welcome._templates_max_scroll or 0, (Welcome.templates_scroll or 0) - dy * 36))
        return true
    end)

    UI.push_clip(right_x, tpl_list_y, right_w, tpl_list_h)
    local tpl_inner_w = math.max(120, right_w - 10)
    local tcols = (tpl_inner_w >= 460) and 2 or 1
    local tgap = 10
    local tw = math.floor((tpl_inner_w - tgap * (tcols - 1)) / tcols)
    local th = 52
    local ty0 = tpl_list_y
    local max_bottom = ty0

    for i, tpl in ipairs(Welcome.TEMPLATES) do
        local tc = (i - 1) % tcols
        local tr = math.floor((i - 1) / tcols)
        local cx = right_x + tc * (tw + tgap)
        local cy_t = ty0 + tr * (th + tgap) - (Welcome.templates_scroll or 0)
        local abs_bottom = ty0 + (tr + 1) * (th + tgap)
        if abs_bottom > max_bottom then max_bottom = abs_bottom end

        if cy_t + th >= tpl_list_y and cy_t <= tpl_list_y + tpl_list_h then
            local tid = "tpl_card_" .. tpl.id
            local hov = UI.in_rect(cx, cy_t, tw, th) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == tid)
            if hov and UI.pressed then UI.press_id = tid end
            local clicked = hov and UI.released and UI.press_id == tid

            UI.set_color(hov and UI.theme.surface_hi or UI.theme.surface)
            love.graphics.rectangle("fill", cx, cy_t, tw, th)
            if hov then UI.solid_rect_outline(cx, cy_t, tw, th, UI.theme.border_solid) else UI.dotted_rect(cx, cy_t, tw, th) end

            love.graphics.setFont(UI.fonts.xs)
            local badge = (tpl.ws == "motion") and "LOOP" or tpl.ws:upper()
            local badge_w = UI.fonts.xs:getWidth(badge) + 10
            local badge_x = cx + tw - badge_w - 8
            UI.set_color(UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, tpl.name, math.max(30, badge_x - (cx + 10) - 6)), cx + 10, cy_t + 8)
            UI.pill(badge, badge_x, cy_t + 6, UI.theme.surface_active, UI.theme.accent or UI.theme.text_dim)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, tpl.meta, math.max(40, tw - 20)), cx + 10, cy_t + 28)

            if clicked then
                dispatch("project.create_template", { template = tpl.id })
            end
        end
    end

    local tpl_content_h = (max_bottom - ty0) + 6
    UI.pop_clip()

    Welcome._templates_max_scroll = math.max(0, tpl_content_h - tpl_list_h)
    local ns_tpl = UI.draw_scrollbar("welcome_templates_sb", right_x, tpl_list_y, right_w, tpl_list_h, Welcome.templates_scroll, tpl_content_h)
    Welcome.templates_scroll = math.max(0, math.min(Welcome._templates_max_scroll, ns_tpl))

    UI.pop_clip()
    if need_page_scroll then
        local ns_p = UI.draw_scrollbar("welcome_page_sb", x, y, w, h, Welcome.page_scroll, min_content_h)
        Welcome.page_scroll = math.max(0, math.min(Welcome._page_max_scroll, ns_p))
    end
end

function Welcome.handle_text(t)
    if UI.focused_input_id == "wiz_title" then
        Welcome.wizard.title = UI.text_edit_insert("wiz_title", Welcome.wizard.title, t)
        return true
    end
    return false
end

function Welcome.handle_key(key)
    if UI.focused_input_id == "wiz_title" then
        local nt, handled, submitted, cancelled = UI.text_edit_key("wiz_title", Welcome.wizard.title, key)
        Welcome.wizard.title = nt
        if submitted or cancelled then
            UI.focused_input_id = nil
            return true
        end
        return handled
    end
    return false
end

return Welcome
