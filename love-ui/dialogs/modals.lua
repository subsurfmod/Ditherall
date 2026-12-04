-- Dirty Unsaved Changes Guard + Missing Media Relink Modal + Toast Notifications
-- Studio Redesign Part I §§4.1, 8.5, 9 (ST-06, ST-07, HOME-05, SAVE-04)
local UI = require("lib.ui")

local Modals = {}

-- Dirty confirmation guard (`Save` | `Discard` | `Cancel`)
Modals.dirty_guard = nil -- { reason = string, on_proceed = fn }

-- Missing media relink modal
Modals.relink_open = false
Modals.relink_items = {}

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
    Modals.relink_open = true
end

function Modals.draw(W, H, state, dispatch)
    -- 1. Dirty Unsaved Changes Guard Modal
    if Modals.dirty_guard then
        love.graphics.setColor(0, 0, 0, 0.62)
        love.graphics.rectangle("fill", 0, 0, W, H)

        local mw, mh = 440, 152
        local mx = math.floor((W - mw) * 0.5)
        local my = math.floor((H - mh) * 0.5)
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", mx, my, mw, mh)
        UI.solid_rect_outline(mx, my, mw, mh, UI.theme.warn or UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.md)
        UI.set_color(UI.theme.warn or UI.theme.text)
        love.graphics.print("UNSAVED CHANGES", mx + 16, my + 16)
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.text)
        love.graphics.printf(Modals.dirty_guard.reason .. "\nSave your .dith project before continuing?", mx + 16, my + 44, mw - 32, "left")

        local by = my + mh - 42
        if UI.button("dg_cancel", "Cancel", mx + 16, by, 96, 28, { font = UI.fonts.xs, align = "center" }) then
            Modals.dirty_guard = nil
        end
        if UI.button("dg_discard", "Discard", mx + mw - 216, by, 96, 28, { danger = true, font = UI.fonts.xs, align = "center" }) then
            local cb = Modals.dirty_guard.on_proceed
            Modals.dirty_guard = nil
            if cb then cb() end
        end
        if UI.button("dg_save", "Save .dith", mx + mw - 112, by, 96, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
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

        local mw = math.min(680, W - 40)
        local mh = math.min(420, H - 60)
        local mx = math.floor((W - mw) * 0.5)
        local my = math.floor((H - mh) * 0.5)
        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", mx, my, mw, mh)
        UI.solid_rect_outline(mx, my, mw, mh, UI.theme.danger or UI.theme.border_solid)

        love.graphics.setFont(UI.fonts.md)
        UI.set_color(UI.theme.text)
        love.graphics.print("RELINK MISSING MEDIA", mx + 16, my + 14)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("Offline assets stay explicitly marked as placeholders until relinked.", mx + 16, my + 38)
        UI.dotted_hline(mx + 12, my + 58, mw - 24)

        local items = state.missing_media or Modals.relink_items or {}
        local iy = my + 68
        if #items == 0 then
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print("All project media files are online and resolved.", mx + 16, iy + 12)
        else
            for i, it in ipairs(items) do
                if iy + 46 > my + mh - 50 then break end
                UI.set_color(UI.theme.surface)
                love.graphics.rectangle("fill", mx + 14, iy, mw - 28, 42)
                UI.dotted_rect(mx + 14, iy, mw - 28, 42)

                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.danger)
                love.graphics.print("[" .. tostring(it.kind or "media"):upper() .. "] " .. UI.truncate(UI.fonts.xs, it.name or "", mw - 230), mx + 22, iy + 6)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, it.last_path or "", mw - 160), mx + 22, iy + 22)

                if UI.button("relink_pick_" .. i, "Locate…", mx + mw - 114, iy + 8, 92, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
                    dispatch("media.relink_one", it.last_path)
                end
                iy = iy + 48
            end
        end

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
