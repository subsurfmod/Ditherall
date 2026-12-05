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

    return false
end

function Modals.is_blocking()
    return Modals.dirty_guard ~= nil or Modals.relink_open
end

return Modals
