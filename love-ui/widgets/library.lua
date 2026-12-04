-- Unified Searchable Library Browser: Dither (53) | Effects (31) | Presets (27) | Motion (11)
-- Replaces the old hardcoded permanent `/DITHERING` drawer (UX-001/002/004, UI-02)!
local UI = require("lib.ui")

local Library = {}

Library.tab = "effects" -- "dither" | "effects" | "presets" | "motion"
Library.query = ""
Library.category = "All"
Library.scroll = 0
Library.thumb_cache = {}

local function matches(q, ...)
    if not q or q == "" then return true end
    local ql = q:lower()
    for i = 1, select("#", ...) do
        local s = select(i, ...)
        if s and tostring(s):lower():find(ql, 1, true) then return true end
    end
    return false
end

function Library.draw(x, y, w, h, state, dispatch)
    local pad = 8
    local iy = y + pad
    local iw = w - pad * 2

    -- Search box
    UI.text_box("lib_search", Library.query, "Search 53 algos, 31 FX, 27 presets…", x + pad, iy, iw, 26)
    iy = iy + 32

    -- Library Sub-tabs
    local tabs = {
        { id = "effects", label = "FX" },
        { id = "dither",  label = "Dither" },
        { id = "presets", label = "Presets" },
        { id = "motion",  label = "Motion" },
    }
    local tw = math.floor((iw - 9) / 4)
    for i, t in ipairs(tabs) do
        local bx = x + pad + (i - 1) * (tw + 3)
        if UI.button("lib_tab_" .. t.id, t.label, bx, iy, tw, 24, { active = Library.tab == t.id, font = UI.fonts.xs, align = "center" }) then
            Library.tab = t.id
            Library.category = "All"
            Library.scroll = 0
        end
    end
    iy = iy + 30

    -- List area with clipping
    local list_y = iy
    local list_h = math.max(60, (y + h) - list_y - 4)
    UI.set_clip(x, list_y, w, list_h)

    local cy = list_y - Library.scroll
    local content_h = 0

    if Library.tab == "effects" then
        local schemas = (state.catalog and state.catalog.effect_schemas) or {}
        for _, sc in ipairs(schemas) do
            if matches(Library.query, sc.label, sc.kind, sc.category) then
                local row_h = 34
                if cy + row_h >= list_y and cy <= list_y + list_h then
                    local hov = UI.in_rect(x + pad, cy, iw, row_h) and UI.active_id == nil
                    UI.set_color(hov and UI.theme.surface_hi or UI.theme.surface)
                    love.graphics.rectangle("fill", x + pad, cy, iw, row_h)
                    UI.dotted_rect(x + pad, cy, iw, row_h)
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, sc.label or sc.kind, iw - 54), x + pad + 8, cy + 4)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print(tostring(sc.category or "FX"), x + pad + 8, cy + 18)
                    if UI.button("lib_add_fx_" .. sc.kind, "+Add", x + pad + iw - 46, cy + 5, 42, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) or (hov and UI.pressed) then
                        dispatch("fx.add_kind", sc.kind)
                    end
                end
                cy = cy + row_h + 4
                content_h = content_h + row_h + 4
            end
        end

    elseif Library.tab == "dither" then
        local algos = (state.catalog and state.catalog.algorithms) or {}
        local cats = { "All", "Ordered", "Diffusion", "Signal", "Artistic" }
        local cx_c = x + pad
        for _, c in ipairs(cats) do
            local cw = UI.fonts.xs:getWidth(c) + 10
            if cx_c + cw > x + pad + iw then break end
            if UI.button("lib_dcat_" .. c, c, cx_c, cy, cw, 20, { active = Library.category == c, font = UI.fonts.xs, align = "center" }) then
                Library.category = c
                Library.scroll = 0
            end
            cx_c = cx_c + cw + 3
        end
        cy = cy + 26
        content_h = content_h + 26

        for _, al in ipairs(algos) do
            if (Library.category == "All" or al.category == Library.category)
                and matches(Library.query, al.name, al.id, al.category, al.description)
            then
                local row_h = 44
                if cy + row_h >= list_y and cy <= list_y + list_h then
                    local hov = UI.in_rect(x + pad, cy, iw, row_h) and UI.active_id == nil
                    UI.set_color(hov and UI.theme.surface_hi or UI.theme.surface)
                    love.graphics.rectangle("fill", x + pad, cy, iw, row_h)
                    UI.dotted_rect(x + pad, cy, iw, row_h)

                    -- Lazy thumbnail preview (max 1 generated per frame to keep UI silky 60fps!)
                    local thumb = Library.thumb_cache[al.id]
                    if thumb == nil and not Library._gen_this_frame and state.bridge then
                        Library._gen_this_frame = true
                        thumb = state.bridge:render_algo_preview(al.id, 48, 34) or false
                        Library.thumb_cache[al.id] = thumb
                    end
                    local tx_off = x + pad + 6
                    if thumb and thumb ~= false then
                        love.graphics.setColor(1, 1, 1, 1)
                        love.graphics.draw(thumb, tx_off, cy + 5, 0, 44 / thumb:getWidth(), 34 / thumb:getHeight())
                        tx_off = tx_off + 50
                    end

                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, al.name or al.id, (x + pad + iw) - tx_off - 46), tx_off, cy + 6)
                    UI.set_color(UI.theme.text_muted)
                    local badge = (al.color_consumer == "emission_gradient") and "Gradient"
                        or ((al.color_consumer == "discrete_palette") and "Palette" or al.category)
                    love.graphics.print(tostring(badge), tx_off, cy + 23)

                    if UI.button("lib_add_alg_" .. al.id, "+Use", x + pad + iw - 44, cy + 10, 40, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                        dispatch("fx.add_dither_algo", al.id)
                    end
                end
                cy = cy + row_h + 4
                content_h = content_h + row_h + 4
            end
        end

    elseif Library.tab == "presets" then
        local presets = state.presets_v2 or {}
        for _, pr in ipairs(presets) do
            if matches(Library.query, pr.name, pr.preset_id, pr.description) then
                local row_h = 40
                if cy + row_h >= list_y and cy <= list_y + list_h then
                    local hov = UI.in_rect(x + pad, cy, iw, row_h) and UI.active_id == nil
                    UI.set_color(hov and UI.theme.surface_hi or UI.theme.surface)
                    love.graphics.rectangle("fill", x + pad, cy, iw, row_h)
                    UI.dotted_rect(x + pad, cy, iw, row_h)

                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, pr.name or pr.preset_id, iw - 60), x + pad + 8, cy + 5)
                    UI.set_color(UI.theme.text_muted)
                    local st_n = pr.stages and #pr.stages or 0
                    love.graphics.print(string.format("%d stage(s)", st_n), x + pad + 8, cy + 21)

                    if UI.button("lib_pr_" .. tostring(pr.preset_id), "Apply", x + pad + iw - 52, cy + 8, 48, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                        dispatch("preset.apply_v2", pr)
                    end
                end
                cy = cy + row_h + 4
                content_h = content_h + row_h + 4
            end
        end

    elseif Library.tab == "motion" then
        local mps = state.motion_presets or {}
        for _, mp in ipairs(mps) do
            if matches(Library.query, mp.name, mp.id, mp.description) then
                local row_h = 44
                if cy + row_h >= list_y and cy <= list_y + list_h then
                    local hov = UI.in_rect(x + pad, cy, iw, row_h) and UI.active_id == nil
                    UI.set_color(hov and UI.theme.surface_hi or UI.theme.surface)
                    love.graphics.rectangle("fill", x + pad, cy, iw, row_h)
                    UI.dotted_rect(x + pad, cy, iw, row_h)

                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(mp.exact_loop and (UI.theme.accent or UI.theme.text) or UI.theme.text)
                    love.graphics.print(UI.truncate(UI.fonts.xs, mp.name or mp.id, iw - 62), x + pad + 8, cy + 5)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print(UI.truncate(UI.fonts.xs, mp.description or "", iw - 62), x + pad + 8, cy + 22)

                    if UI.button("lib_mp_" .. mp.id, "+Loop", x + pad + iw - 52, cy + 10, 48, 24, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                        dispatch("motion.apply_preset", mp)
                    end
                end
                cy = cy + row_h + 4
                content_h = content_h + row_h + 4
            end
        end
    end

    UI.set_clip()
    Library._gen_this_frame = false
    Library._max_scroll = math.max(0, content_h - list_h + 16)
    Library.scroll = math.max(0, math.min(Library._max_scroll, Library.scroll))
    Library._rect = { x = x, y = list_y, w = w, h = list_h }
end

function Library.on_wheel(dy)
    if Library._rect and UI.in_rect(Library._rect.x, Library._rect.y, Library._rect.w, Library._rect.h) then
        Library.scroll = math.max(0, math.min(Library._max_scroll or 0, Library.scroll - dy * 36))
        return true
    end
    return false
end

function Library.handle_text(t)
    if UI.focused_input_id == "lib_search" then
        Library.query = Library.query .. t
        Library.scroll = 0
        return true
    end
    return false
end

function Library.handle_key(key)
    if UI.focused_input_id == "lib_search" then
        if key == "backspace" then
            Library.query = UI.utf8_pop(Library.query)
            Library.scroll = 0
            return true
        elseif key == "escape" then
            UI.focused_input_id = nil
            return true
        end
    end
    return false
end

return Library
