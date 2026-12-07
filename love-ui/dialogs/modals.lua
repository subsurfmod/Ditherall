-- Dirty Unsaved Changes Guard + Missing Media Relink Modal + Toast Notifications
-- Studio Redesign Part I §§4.1, 8.5, 9 (ST-06, ST-07, HOME-05, SAVE-04)
local UI = require("lib.ui")

local Modals = {}

-- Dirty confirmation guard (`Save` | `Discard` | `Cancel`)
Modals.dirty_guard = nil -- { reason = string, on_proceed = fn }

-- Missing media relink modal
Modals.relink_open = false
Modals.relink_items = {}
Modals.relink_scroll = 0

-- Stage / Canvas Size modal (supports 1:1 pixel preservation for videos & images)
Modals.stage_open = false
Modals.stage_w_str = "1920"
Modals.stage_h_str = "1080"
Modals.stage_cur_w = 1920
Modals.stage_cur_h = 1080
Modals.stage_media_w = nil
Modals.stage_media_h = nil
Modals.stage_keep_media = true
Modals.stage_err = nil

function Modals.open_stage_size(cur_w, cur_h, media_w, media_h)
    local cw = math.max(64, math.floor(tonumber(cur_w) or 1920))
    local ch = math.max(64, math.floor(tonumber(cur_h) or 1080))
    Modals.stage_cur_w = cw
    Modals.stage_cur_h = ch
    Modals.stage_w_str = tostring(cw)
    Modals.stage_h_str = tostring(ch)
    Modals.stage_media_w = (media_w and media_w >= 64) and math.floor(media_w) or nil
    Modals.stage_media_h = (media_h and media_h >= 64) and math.floor(media_h) or nil
    Modals.stage_keep_media = true
    Modals.stage_err = nil
    Modals.stage_open = true
    UI.focused_input_id = "stage_w_in"
end

local function submit_stage_size(dispatch)
    local nw = math.floor(tonumber(Modals.stage_w_str) or 0)
    local nh = math.floor(tonumber(Modals.stage_h_str) or 0)
    if nw < 64 or nh < 64 or nw > 8192 or nh > 8192 then
        Modals.stage_err = "Width and Height must be between 64 and 8192 px."
        return
    end
    Modals.stage_err = nil
    Modals.stage_open = false
    UI.focused_input_id = nil
    if dispatch then
        dispatch("stage.resize", {
            width = nw,
            height = nh,
            keep_media_size = Modals.stage_keep_media == true,
        })
    end
end

function Modals.handle_text(t)
    if not Modals.stage_open then return false end
    local digits = tostring(t or ""):gsub("[^0-9]", "")
    if UI.focused_input_id == "stage_w_in" then
        if digits ~= "" then
            Modals.stage_w_str = UI.text_edit_insert("stage_w_in", Modals.stage_w_str, digits):sub(1, 5)
            Modals.stage_err = nil
        end
        return true
    elseif UI.focused_input_id == "stage_h_in" then
        if digits ~= "" then
            Modals.stage_h_str = UI.text_edit_insert("stage_h_in", Modals.stage_h_str, digits):sub(1, 5)
            Modals.stage_err = nil
        end
        return true
    end
    return true
end

function Modals.handle_key(key, dispatch)
    if not Modals.stage_open then return false end
    if key == "escape" then
        Modals.stage_open = false
        UI.focused_input_id = nil
        return true
    elseif key == "tab" then
        UI.focused_input_id = (UI.focused_input_id == "stage_w_in") and "stage_h_in" or "stage_w_in"
        return true
    elseif key == "return" or key == "kpenter" then
        submit_stage_size(dispatch)
        return true
    elseif UI.focused_input_id == "stage_w_in" then
        local nv = UI.text_edit_key("stage_w_in", Modals.stage_w_str, key)
        Modals.stage_w_str = nv
        Modals.stage_err = nil
        return true
    elseif UI.focused_input_id == "stage_h_in" then
        local nv = UI.text_edit_key("stage_h_in", Modals.stage_h_str, key)
        Modals.stage_h_str = nv
        Modals.stage_err = nil
        return true
    end
    return true
end

function Modals.request_dirty_guard(is_dirty, reason, on_proceed)
    if not is_dirty then
        if on_proceed then on_proceed() end
        return
    end
    Modals.dirty_guard = {
        reason = reason or "Continue with unsaved changes?",
        on_proceed = on_proceed,
    }
end

function Modals.open_relink(items)
    Modals.relink_items = items or {}
    Modals.relink_scroll = 0
    Modals.relink_open = true
end

function Modals.draw(W, H, state, dispatch)
    -- 1. Dirty Unsaved Changes Guard Modal
    if Modals.dirty_guard then
        if UI._esc_pressed then
            Modals.dirty_guard = nil
            return true
        end
        love.graphics.setColor(0, 0, 0, 0.62)
        love.graphics.rectangle("fill", 0, 0, W, H)
        UI.register_scroll_region("dg_backdrop", 0, 0, W, H, 160, function() return true end)

        local mw = math.min(440, math.max(340, W - 24))
        local msg = tostring(Modals.dirty_guard.reason or "Continue with unsaved changes?") .. "\nSave your .dith project before continuing?"
        local f_sm = UI.fonts.sm
        local _, msg_lines = f_sm:getWrap(msg, math.max(100, mw - 32))
        local msg_h = math.max(1, #msg_lines) * (f_sm:getHeight() + 2)
        local mh = math.min(math.max(152, 44 + msg_h + 18 + 42), math.max(152, H - 24))
        local mx = math.floor((W - mw) * 0.5)
        local my = math.floor((H - mh) * 0.5)
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", mx, my, mw, mh)
        UI.solid_rect_outline(mx, my, mw, mh, UI.theme.warn or UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.md)
        UI.set_color(UI.theme.warn or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.md, "UNSAVED CHANGES", math.max(0, mw - 32)), mx + 16, my + 16)
        love.graphics.setFont(f_sm)
        UI.set_color(UI.theme.text)
        love.graphics.printf(msg, mx + 16, my + 44, math.max(100, mw - 32), "left")

        local by = my + mh - 42
        local btn_w = math.min(96, math.floor((mw - 48) / 3))
        if UI.button("dg_cancel", "Cancel", mx + 16, by, btn_w, 28, { font = UI.fonts.xs, align = "center" }) then
            Modals.dirty_guard = nil
        end
        if UI.button("dg_discard", "Discard", mx + mw - btn_w * 2 - 24, by, btn_w, 28, { danger = true, font = UI.fonts.xs, align = "center" }) then
            local cb = Modals.dirty_guard.on_proceed
            Modals.dirty_guard = nil
            if cb then cb() end
        end
        if UI.button("dg_save", "Save .dith", mx + mw - btn_w - 16, by, btn_w, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            local cb = Modals.dirty_guard.on_proceed
            Modals.dirty_guard = nil
            dispatch("project.save_then", cb)
        end
        return true
    end

    -- 2. Missing Media Relink Modal (SAVE-04)
    if Modals.relink_open then
        love.graphics.setColor(0, 0, 0, 0.60)
        love.graphics.rectangle("fill", 0, 0, W, H)
        UI.register_scroll_region("relink_backdrop", 0, 0, W, H, 160, function() return true end)

        local mw = math.min(680, math.max(300, W - 40))
        local mh = math.min(420, math.max(220, H - 60))
        local mx = math.floor((W - mw) * 0.5)
        local my = math.floor((H - mh) * 0.5)
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", mx, my, mw, mh)
        UI.solid_rect_outline(mx, my, mw, mh, UI.theme.danger or UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.md)
        UI.set_color(UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.md, "RELINK MISSING MEDIA", math.max(0, mw - 32)), mx + 16, my + 14)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        local sub_msg = "Offline assets stay explicitly marked as placeholders until relinked."
        local _, sub_lines = UI.fonts.xs:getWrap(sub_msg, math.max(80, mw - 32))
        love.graphics.printf(sub_msg, mx + 16, my + 38, math.max(80, mw - 32), "left")
        local hline_y = my + 38 + math.max(1, #sub_lines) * (UI.fonts.xs:getHeight() + 2) + 6
        UI.dotted_hline(mx + 12, hline_y, mw - 24)

        local items = state.missing_media or Modals.relink_items or {}
        local list_x = mx + 14
        local list_y = hline_y + 10
        local list_w = mw - 28
        local list_h = math.max(48, (my + mh - 46) - list_y)
        local row_h = 42
        local row_step = 48
        local content_h = (#items == 0) and 48 or (#items * row_step + 4)
        local max_scroll = math.max(0, content_h - list_h)
        Modals.relink_scroll = math.max(0, math.min(max_scroll, Modals.relink_scroll or 0))

        UI.register_scroll_region("relink_list", list_x, list_y, list_w, list_h, 161, function(dy)
            if max_scroll > 0 then
                Modals.relink_scroll = math.max(0, math.min(max_scroll, (Modals.relink_scroll or 0) - dy * 36))
            end
            return true
        end)

        UI.push_clip(list_x, list_y, list_w, list_h)
        local need_sb = content_h > list_h
        local row_w = need_sb and math.max(80, list_w - 10) or list_w
        local iy = list_y - Modals.relink_scroll

        if #items == 0 then
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.printf("All project media files are online and resolved.", list_x + 2, list_y + 12, math.max(80, list_w - 4), "left")
        else
            local text_max_w = math.max(0, math.min(mw - 146, row_w - 118))
            for i, it in ipairs(items) do
                if iy + row_h >= list_y and iy <= list_y + list_h then
                    UI.set_color(UI.theme.surface)
                    love.graphics.rectangle("fill", list_x, iy, row_w, row_h)
                    UI.dotted_rect(list_x, iy, row_w, row_h)

                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.danger)
                    local title_str = "[" .. tostring(it.kind or "media"):upper() .. "] " .. tostring(it.name or "")
                    love.graphics.print(UI.truncate(UI.fonts.xs, title_str, text_max_w), list_x + 8, iy + 6)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print(UI.truncate(UI.fonts.xs, it.last_path or "", text_max_w), list_x + 8, iy + 22)

                    if UI.button("relink_pick_" .. i, "Locate…", list_x + row_w - 100, iy + 8, 92, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
                        dispatch("media.relink_one", it.last_path)
                    end
                end
                iy = iy + row_step
            end
        end
        UI.pop_clip()

        local ns = UI.draw_scrollbar("relink_list_sb", list_x, list_y, list_w, list_h, Modals.relink_scroll, content_h)
        Modals.relink_scroll = math.max(0, math.min(max_scroll, ns))

        if UI.button("relink_close", "Close", mx + mw - 104, my + mh - 38, 88, 26, { font = UI.fonts.xs, align = "center" }) then
            Modals.relink_open = false
        end
        return true
    end

    -- 3. Stage / Canvas Size Modal (preserves media at 1:1 pixel dimensions when enabled!)
    if Modals.stage_open then
        love.graphics.setColor(0, 0, 0, 0.62)
        love.graphics.rectangle("fill", 0, 0, W, H)
        UI.register_scroll_region("stage_backdrop", 0, 0, W, H, 160, function() return true end)

        local mw = math.min(480, math.max(340, W - 28))
        local mh = 318
        local mx = math.floor((W - mw) * 0.5)
        local my = math.floor((H - mh) * 0.5)
        local ix = mx + 16
        local iw = mw - 32

        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", mx, my, mw, mh)
        UI.solid_rect_outline(mx, my, mw, mh, UI.theme.accent or UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.md)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print("STAGE / CANVAS SIZE", ix, my + 14)

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        local sub = string.format("Current stage: %dx%d", Modals.stage_cur_w or 0, Modals.stage_cur_h or 0)
        if Modals.stage_media_w and Modals.stage_media_h then
            sub = sub .. string.format("   ·   Native media: %dx%d", Modals.stage_media_w, Modals.stage_media_h)
        end
        love.graphics.print(UI.truncate(UI.fonts.xs, sub, iw), ix, my + 38)
        UI.dotted_hline(mx + 12, my + 56, mw - 24)

        -- Quick Stage Presets (2 clean rows, never truncated!)
        local py = my + 66
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("PRESETS", ix, py)
        py = py + 16

        local presets = {
            { lbl = "1920x1080", w = 1920, h = 1080, tip = "16:9 Full HD" },
            { lbl = "1080x1920", w = 1080, h = 1920, tip = "9:16 Vertical / Shorts" },
            { lbl = "1080x1080", w = 1080, h = 1080, tip = "1:1 Square" },
            { lbl = "1080x1350", w = 1080, h = 1350, tip = "4:5 Portrait" },
            { lbl = "1280x720",  w = 1280, h = 720,  tip = "16:9 720p" },
            { lbl = "3840x2160", w = 3840, h = 2160, tip = "16:9 4K UHD" },
        }
        if Modals.stage_media_w and Modals.stage_media_h then
            presets[#presets + 1] = {
                lbl = "Match Media",
                w = Modals.stage_media_w,
                h = Modals.stage_media_h,
                tip = string.format("Match native media size (%dx%d)", Modals.stage_media_w, Modals.stage_media_h),
            }
        end
        local cx_p = ix
        for idx, pr in ipairs(presets) do
            local bw = UI.button_width(pr.lbl, UI.fonts.xs, 12)
            if cx_p > ix and cx_p + bw > ix + iw then
                cx_p = ix
                py = py + 24
            end
            local is_cur = (tonumber(Modals.stage_w_str) == pr.w and tonumber(Modals.stage_h_str) == pr.h)
            if UI.button("stg_pre_" .. idx, pr.lbl, cx_p, py, bw, 20, { active = is_cur, ghost = not is_cur, font = UI.fonts.xs, align = "center", tooltip = pr.tip }) then
                Modals.stage_w_str = tostring(pr.w)
                Modals.stage_h_str = tostring(pr.h)
                Modals.stage_err = nil
            end
            cx_p = cx_p + bw + 4
        end
        py = py + 32

        -- Width x Height inputs + Swap button
        local swap_w = UI.button_width("Swap", UI.fonts.xs, 14)
        local in_w = math.floor((iw - swap_w - 28) * 0.5)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("Width (px)", ix, py)
        love.graphics.print("Height (px)", ix + in_w + 20, py)
        py = py + 15

        UI.text_box("stage_w_in", Modals.stage_w_str, "1920", ix, py, in_w, 26, { font = UI.fonts.sm })
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print("×", ix + in_w + 6, py + 5)
        UI.text_box("stage_h_in", Modals.stage_h_str, "1080", ix + in_w + 20, py, in_w, 26, { font = UI.fonts.sm })
        if UI.button("stage_swap", "Swap", ix + in_w * 2 + 28, py, swap_w, 26, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Swap width and height" }) then
            Modals.stage_w_str, Modals.stage_h_str = Modals.stage_h_str, Modals.stage_w_str
            Modals.stage_err = nil
        end
        py = py + 36

        -- Keep Media 1:1 toggle
        local km, kmch, kmh = UI.toggle("stage_keep_1to1", "Keep Media Size (1:1 pixels)", Modals.stage_keep_media == true, ix, py, iw)
        if kmch then Modals.stage_keep_media = km end
        py = py + kmh + 2

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(Modals.stage_err and UI.theme.danger or UI.theme.text_muted)
        local hint = Modals.stage_err
            or (Modals.stage_keep_media
                and "Video & image clips keep their exact pixel dimensions centered on the new stage."
                or "Video & image clips will scale to fit the new stage dimensions.")
        love.graphics.printf(hint, ix, py, iw, "left")

        -- Footer Cancel / Apply
        local by = my + mh - 38
        local can_w = UI.button_width("Cancel", UI.fonts.xs, 20)
        local app_w = UI.button_width("Apply Stage Size", UI.fonts.xs, 22)
        if UI.button("stage_cancel", "Cancel", ix, by, can_w, 26, { font = UI.fonts.xs, align = "center" }) then
            Modals.stage_open = false
            UI.focused_input_id = nil
        end
        if UI.button("stage_apply", "Apply Stage Size", mx + mw - app_w - 16, by, app_w, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
            submit_stage_size(dispatch)
        end
        return true
    end

    return false
end

function Modals.is_blocking()
    return Modals.dirty_guard ~= nil or Modals.relink_open or Modals.stage_open
end

return Modals
