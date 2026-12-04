-- Welcome / Home Screen (Studio Redesign Part I §4, HOME-01..05, ST-08)
-- Clean cold start with ZERO hidden demo sphere project!
-- Includes Primary Actions, Crash Recovery Banner, Recent Projects, 8 Starter Templates,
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
    { label = "1080p", w = 1920, h = 1080 },
    { label = "Square", w = 1080, h = 1080 },
    { label = "9:16", w = 1080, h = 1920 },
    { label = "Poster", w = 1200, h = 1600 },
    { label = "4K", w = 3840, h = 2160 },
}

local FPS_PRESETS = {
    { label = "24", num = 24, den = 1 },
    { label = "29.97", num = 30000, den = 1001 },
    { label = "30", num = 30, den = 1 },
    { label = "60", num = 60, den = 1 },
}

function Welcome.draw(x, y, w, h, state, dispatch)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)

    local pad = 28
    local inner_w = math.min(1180, w - pad * 2)
    local ox = math.floor(x + (w - inner_w) * 0.5)
    local cy = y + 22

    -- Header
    love.graphics.setFont(UI.fonts.title)
    UI.set_color(UI.theme.text)
    love.graphics.print("UNDITHERED STUDIO", ox, cy)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print("Image Dithering · Multi-Track Video NLE · Seamless Motion & Composition Studio", ox, cy + 24)
    if state.status and state.status.has_user_media then
        if UI.button("home_resume", "Return to Current Project →", ox + inner_w - 220, cy + 2, 220, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("workspace." .. (state.last_editor_tab or "image"))
        end
    end
    cy = cy + 50
    UI.dotted_hline(ox, cy, inner_w)
    cy = cy + 14

    -- Crash Recovery Banner (REC-01..04) — shown ONLY when real recoverable sessions exist!
    local recs = state.recovery_sessions or {}
    if #recs > 0 then
        local r = recs[1]
        local bh = 54
        UI.set_color(UI.theme.warn_bg)
        love.graphics.rectangle("fill", ox, cy, inner_w, bh)
        UI.solid_rect_outline(ox, cy, inner_w, bh, UI.theme.warn)

        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.warn)
        love.graphics.print("UNSAVED SESSION AVAILABLE FOR RECOVERY", ox + 12, cy + 8)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text)
        local meta = string.format(
            "%s  (%d unsaved change(s)%s)",
            r.title or "Untitled",
            tonumber(r.unsaved_revisions) or 1,
            (r.corrupt_skipped and r.corrupt_skipped > 0) and (" · skipped " .. r.corrupt_skipped .. " corrupt snapshot") or ""
        )
        love.graphics.print(UI.truncate(UI.fonts.xs, meta, inner_w - 310), ox + 12, cy + 30)

        local bx = ox + inner_w - 280
        if UI.button("rec_restore", "Recover", bx, cy + 13, 96, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("recovery.restore", r)
        end
        if r.original_path and r.original_path ~= "" then
            if UI.button("rec_orig", "Last Saved", bx + 102, cy + 13, 86, 28, { font = UI.fonts.xs, align = "center" }) then
                dispatch("project.open_path", r.original_path)
            end
        end
        if UI.button("rec_dismiss", "Dismiss", ox + inner_w - 84, cy + 13, 74, 28, { danger = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("recovery.dismiss", r)
        end
        cy = cy + bh + 14
    end

    -- Row 1: Primary Quick-Action Cards (6 clear entry points)
    local actions = {
        { id = "media.open_image",   title = "Open Image…",        sub = "Edit photo in Image Studio", primary = true },
        { id = "media.import_video", title = "Import Video…",      sub = "Cut & process in Video NLE", primary = false },
        { id = "home.wizard_image",  title = "New Image",          sub = "Custom canvas & layers",     primary = false },
        { id = "home.wizard_video",  title = "New Video Sequence", sub = "Multi-track A/V timeline",   primary = false },
        { id = "home.wizard_motion", title = "New Seamless Loop",  sub = "Exact phase-loop artwork",   primary = false },
        { id = "project.open",       title = "Open .dith Project…",sub = "Supports .dith & .undither", primary = false },
    }
    local gap = 10
    local cols = inner_w >= 960 and 6 or 3
    local card_w = math.floor((inner_w - gap * (cols - 1)) / cols)
    local card_h = 62
    for i, a in ipairs(actions) do
        local col = (i - 1) % cols
        local row = math.floor((i - 1) / cols)
        local cx = ox + col * (card_w + gap)
        local ry = cy + row * (card_h + gap)
        local hov = UI.in_rect(cx, ry, card_w, card_h) and UI.active_id == nil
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
        love.graphics.print(UI.truncate(UI.fonts.sm, a.title, card_w - 16), cx + 10, ry + 12)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(a.primary and UI.theme.primary_text or UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, a.sub, card_w - 16), cx + 10, ry + 34)
        if hov and UI.pressed then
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
    local rows_actions = math.ceil(#actions / cols)
    cy = cy + rows_actions * (card_h + gap) + 8

    -- Optional Technical New Project Wizard Drawer (separated cleanly from starter templates!)
    if Welcome.wizard_open then
        local wh = 152
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", ox, cy, inner_w, wh)
        UI.solid_rect_outline(ox, cy, inner_w, wh, UI.theme.accent or UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.text)
        love.graphics.print("NEW PROJECT SETTINGS", ox + 12, cy + 10)

        local wy = cy + 34
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("Title:", ox + 12, wy + 5)
        UI.text_box("wiz_title", Welcome.wizard.title, "Untitled", ox + 64, wy, 190, 24)

        local ws_x = ox + 270
        for _, ws in ipairs({ { "image", "Image" }, { "video", "Video" }, { "motion", "Motion Loop" } }) do
            if UI.button("wiz_ws_" .. ws[1], ws[2], ws_x, wy, 92, 24, { active = Welcome.wizard.workspace == ws[1], font = UI.fonts.xs, align = "center" }) then
                Welcome.wizard.workspace = ws[1]
            end
            ws_x = ws_x + 96
        end

        wy = wy + 34
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(string.format("Canvas: %dx%d", Welcome.wizard.width, Welcome.wizard.height), ox + 12, wy + 5)
        local sx = ox + 170
        for _, sp in ipairs(SIZE_PRESETS) do
            if UI.button("wiz_sz_" .. sp.label, sp.label, sx, wy, 64, 24, { active = Welcome.wizard.width == sp.w and Welcome.wizard.height == sp.h, font = UI.fonts.xs, align = "center" }) then
                Welcome.wizard.width = sp.w; Welcome.wizard.height = sp.h
            end
            sx = sx + 68
        end
        local fx = sx + 18
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("FPS:", fx, wy + 5)
        fx = fx + 36
        for _, fp in ipairs(FPS_PRESETS) do
            if UI.button("wiz_fps_" .. fp.label, fp.label, fx, wy, 48, 24, { active = Welcome.wizard.fps_num == fp.num, font = UI.fonts.xs, align = "center" }) then
                Welcome.wizard.fps_num = fp.num; Welcome.wizard.fps_den = fp.den
            end
            fx = fx + 52
        end

        wy = wy + 36
        local tbg, _ = UI.toggle("wiz_tbg", "Transparent BG", Welcome.wizard.transparent_bg, ox + 12, wy, 180)
        Welcome.wizard.transparent_bg = tbg
        local smp, _ = UI.toggle("wiz_smp", "Load Studio Sample", Welcome.wizard.load_sample, ox + 216, wy, 200)
        Welcome.wizard.load_sample = smp

        if UI.button("wiz_cancel", "Cancel", ox + inner_w - 210, wy + 2, 92, 28, { font = UI.fonts.xs, align = "center" }) then
            Welcome.wizard_open = false
        end
        if UI.button("wiz_create", "Create Project", ox + inner_w - 110, wy + 2, 100, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            Welcome.wizard_open = false
            dispatch("project.create_template", {
                template = "blank",
                title = Welcome.wizard.title,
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
        cy = cy + wh + 14
    end

    -- Bottom split: Left = Recent Projects (42%) | Right = 8 Starter Templates (58%)
    local rem_h = math.max(180, (y + h) - cy - 16)
    local left_w = math.floor(inner_w * 0.42)
    local right_x = ox + left_w + 18
    local right_w = inner_w - left_w - 18

    -- Recent Projects
    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text)
    love.graphics.print("RECENT PROJECTS", ox, cy)
    UI.dotted_hline(ox, cy + 20, left_w)

    local recents = state.recent_projects or {}
    local ry = cy + 28
    if #recents == 0 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("No recent .dith projects yet.\nOpen an image, import a video, or start from a template.", ox, ry + 6, left_w - 6, "left")
    else
        for i, rec in ipairs(recents) do
            if ry + 42 > y + h - 10 then break end
            local hov = UI.in_rect(ox, ry, left_w - 76, 40) and UI.active_id == nil
            UI.set_color(hov and UI.theme.surface_hi or UI.theme.surface)
            love.graphics.rectangle("fill", ox, ry, left_w, 40)
            UI.dotted_rect(ox, ry, left_w, 40)

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(rec.missing and UI.theme.danger or UI.theme.text)
            local pfx = rec.pinned and "[*] " or ""
            love.graphics.print(UI.truncate(UI.fonts.xs, pfx .. (rec.title or "Untitled"), left_w - 92), ox + 8, ry + 6)
            UI.set_color(rec.missing and UI.theme.danger or UI.theme.text_muted)
            local sub = rec.missing and ("MISSING: " .. (rec.path or "")) or (rec.path or "")
            love.graphics.print(UI.truncate(UI.fonts.xs, sub, left_w - 92), ox + 8, ry + 22)

            if hov and UI.pressed then
                dispatch("project.open_path", rec.path)
            end
            if UI.button("rec_pin_" .. i, rec.pinned and "*" or "-", ox + left_w - 66, ry + 8, 28, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("recent.pin", rec.path)
            end
            if UI.button("rec_rm_" .. i, "×", ox + left_w - 34, ry + 8, 28, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("recent.remove", rec.path)
            end
            ry = ry + 46
        end
    end

    -- Starter Templates Grid (2x4)
    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text)
    love.graphics.print("STARTER TEMPLATES", right_x, cy)
    UI.dotted_hline(right_x, cy + 20, right_w)

    local ty = cy + 28
    local tcols = 2
    local tgap = 10
    local tw = math.floor((right_w - tgap) / tcols)
    local th = math.min(54, math.max(44, math.floor((rem_h - 50) / 4)))
    for i, tpl in ipairs(Welcome.TEMPLATES) do
        local tc = (i - 1) % tcols
        local tr = math.floor((i - 1) / tcols)
        local cx = right_x + tc * (tw + tgap)
        local cy_t = ty + tr * (th + tgap)
        if cy_t + th > y + h - 4 then break end
        local hov = UI.in_rect(cx, cy_t, tw, th) and UI.active_id == nil
        UI.set_color(hov and UI.theme.surface_hi or UI.theme.surface)
        love.graphics.rectangle("fill", cx, cy_t, tw, th)
        if hov then UI.solid_rect_outline(cx, cy_t, tw, th, UI.theme.border_solid) else UI.dotted_rect(cx, cy_t, tw, th) end

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, tpl.name, tw - 76), cx + 10, cy_t + 8)
        local badge = (tpl.ws == "motion") and "LOOP" or tpl.ws:upper()
        UI.pill(badge, cx + tw - 62, cy_t + 6, UI.theme.surface_active, UI.theme.accent or UI.theme.text_dim)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(UI.truncate(UI.fonts.xs, tpl.meta, tw - 20), cx + 10, cy_t + 28)

        if hov and UI.pressed then
            dispatch("project.create_template", { template = tpl.id })
        end
    end
end

function Welcome.handle_text(t)
    if UI.focused_input_id == "wiz_title" then
        Welcome.wizard.title = Welcome.wizard.title .. t
        return true
    end
    return false
end

function Welcome.handle_key(key)
    if UI.focused_input_id == "wiz_title" then
        if key == "backspace" then
            Welcome.wizard.title = UI.utf8_pop(Welcome.wizard.title)
            return true
        elseif key == "escape" or key == "return" then
            UI.focused_input_id = nil
            return true
        end
    end
    return false
end

return Welcome
