-- Immediate-mode UI Toolkit styled after https://www.tooooools.app/ in Dark Mode
-- Sharp 0px architectural geometry, JetBrains Mono typography, 1px dotted borders,
-- hairline tick-mark sliders with keyframe diamonds, ASCII [ ]/[*] toggles,
-- and event-buffered click handling (zero dropped fast/trackpad clicks).

local UI = {}

UI.theme = {
    bg             = { 0.055, 0.055, 0.059, 1.0 }, -- #0E0E0F dark archival canvas
    surface        = { 0.090, 0.090, 0.096, 1.0 }, -- #171718 secondary button / group fill
    surface_hi     = { 0.145, 0.145, 0.153, 1.0 }, -- #252527 hover fill
    surface_active = { 0.196, 0.196, 0.208, 1.0 }, -- #323235 active fill
    keycap         = { 0.145, 0.145, 0.155, 1.0 }, -- #252527 shortcut hint badge
    border_dotted  = { 0.340, 0.335, 0.320, 1.0 }, -- #575552 1px dotted line
    border_solid   = { 0.918, 0.910, 0.882, 1.0 }, -- #EAE8E1 solid hover border
    text           = { 0.918, 0.910, 0.882, 1.0 }, -- #EAE8E1 warm bone off-white
    text_dim       = { 0.620, 0.612, 0.588, 1.0 }, -- #9E9C96 muted label
    text_muted     = { 0.400, 0.395, 0.380, 1.0 }, -- #666561 subtle metadata
    primary_bg     = { 0.918, 0.910, 0.882, 1.0 }, -- #EAE8E1 inverted CTA
    primary_hover  = { 1.000, 0.996, 0.980, 1.0 }, -- #FFFDF9
    primary_text   = { 0.055, 0.055, 0.059, 1.0 }, -- #0E0E0F
    primary_keycap = { 0.820, 0.810, 0.780, 1.0 }, -- #D1CFC7
    danger         = { 0.878, 0.345, 0.345, 1.0 }, -- #E05858
    danger_bg      = { 0.220, 0.080, 0.080, 1.0 },
    kf_active      = { 0.960, 0.760, 0.280, 1.0 }, -- warm archival gold for active keyframes
    track_dim      = { 0.918, 0.910, 0.882, 0.42 },
    track_hi       = { 0.918, 0.910, 0.882, 1.00 },
}

UI.mx = 0
UI.my = 0
UI.down = false
UI.pressed = false
UI.released = false
UI.active_id = nil
UI.hot_id = nil
UI.last_click_id = nil
UI.last_click_time = 0
UI.clip_rect = nil
UI.tooltip = nil
UI.fonts = {}

-- Event-buffered mouse state so fast clicks / trackpad taps are NEVER missed between frames
local pending_press = false
local pending_release = false

local dot_h_img, dot_v_img, dot_h_quad, dot_v_quad

function UI.init()
    local font_path = "assets/JetBrainsMono.ttf"
    if love.filesystem.getInfo(font_path) then
        UI.fonts.xs    = love.graphics.newFont(font_path, 12)
        UI.fonts.sm    = love.graphics.newFont(font_path, 13)
        UI.fonts.md    = love.graphics.newFont(font_path, 14)
        UI.fonts.lg    = love.graphics.newFont(font_path, 15)
        UI.fonts.title = love.graphics.newFont(font_path, 16)
    else
        UI.fonts.xs    = love.graphics.newFont(12)
        UI.fonts.sm    = love.graphics.newFont(13)
        UI.fonts.md    = love.graphics.newFont(14)
        UI.fonts.lg    = love.graphics.newFont(15)
        UI.fonts.title = love.graphics.newFont(16)
    end

    local hd = love.image.newImageData(3, 1)
    hd:setPixel(0, 0, 1, 1, 1, 1)
    hd:setPixel(1, 0, 0, 0, 0, 0)
    hd:setPixel(2, 0, 0, 0, 0, 0)
    dot_h_img = love.graphics.newImage(hd)
    dot_h_img:setWrap("repeat", "clamp")
    dot_h_img:setFilter("nearest", "nearest")

    local vd = love.image.newImageData(1, 3)
    vd:setPixel(0, 0, 1, 1, 1, 1)
    vd:setPixel(0, 1, 0, 0, 0, 0)
    vd:setPixel(0, 2, 0, 0, 0, 0)
    dot_v_img = love.graphics.newImage(vd)
    dot_v_img:setWrap("clamp", "repeat")
    dot_v_img:setFilter("nearest", "nearest")

    dot_h_quad = love.graphics.newQuad(0, 0, 3, 1, 3, 1)
    dot_v_quad = love.graphics.newQuad(0, 0, 1, 3, 1, 3)
end

function UI.on_mousepressed(x, y, button)
    if button == 1 then
        pending_press = true
    end
end

function UI.on_mousereleased(x, y, button)
    if button == 1 then
        pending_release = true
    end
end

function UI.begin_frame()
    UI.mx, UI.my = love.mouse.getPosition()
    local is_down = love.mouse.isDown(1)
    UI.pressed = pending_press or (is_down and not UI.down)
    UI.released = pending_release or ((not is_down) and UI.down)
    UI.down = is_down or pending_press
    pending_press = false
    pending_release = false
    UI.hot_id = nil
    UI.tooltip = nil
end

function UI.end_frame()
    if UI.released then
        UI.active_id = nil
        UI.down = love.mouse.isDown(1)
    end
end

function UI.set_clip(x, y, w, h)
    if x then
        UI.clip_rect = { x = x, y = y, w = w, h = h }
        love.graphics.setScissor(math.floor(x), math.floor(y), math.max(0, math.floor(w)), math.max(0, math.floor(h)))
    else
        UI.clip_rect = nil
        love.graphics.setScissor()
    end
end

function UI.in_rect(x, y, w, h)
    if UI.clip_rect then
        local c = UI.clip_rect
        if UI.mx < c.x or UI.mx > c.x + c.w or UI.my < c.y or UI.my > c.y + c.h then
            return false
        end
    end
    return UI.mx >= x and UI.mx <= x + w and UI.my >= y and UI.my <= y + h
end

function UI.set_color(c, alpha_mul)
    love.graphics.setColor(c[1], c[2], c[3], (c[4] or 1.0) * (alpha_mul or 1.0))
end

function UI.dotted_hline(x, y, w, col)
    local iw = math.floor(w)
    if iw <= 0 then return end
    UI.set_color(col or UI.theme.border_dotted)
    dot_h_quad:setViewport(0, 0, iw, 1)
    love.graphics.draw(dot_h_img, dot_h_quad, math.floor(x), math.floor(y))
end

function UI.dotted_vline(x, y, h, col)
    local ih = math.floor(h)
    if ih <= 0 then return end
    UI.set_color(col or UI.theme.border_dotted)
    dot_v_quad:setViewport(0, 0, 1, ih)
    love.graphics.draw(dot_v_img, dot_v_quad, math.floor(x), math.floor(y))
end

function UI.dotted_rect(x, y, w, h, col)
    x, y, w, h = math.floor(x), math.floor(y), math.floor(w), math.floor(h)
    UI.dotted_hline(x, y, w, col)
    UI.dotted_hline(x, y + h - 1, w, col)
    UI.dotted_vline(x, y, h, col)
    UI.dotted_vline(x + w - 1, y, h, col)
end

function UI.solid_rect_outline(x, y, w, h, col)
    UI.set_color(col or UI.theme.border_solid)
    love.graphics.rectangle("line", math.floor(x) + 0.5, math.floor(y) + 0.5, math.floor(w) - 1, math.floor(h) - 1)
end

function UI.diamond(cx, cy, r, filled, col)
    UI.set_color(col or UI.theme.text)
    local pts = { cx, cy - r, cx + r, cy, cx, cy + r, cx - r, cy }
    love.graphics.polygon(filled and "fill" or "line", pts)
end

function UI.drawer_link(id, label, active, x, y, w, opts)
    opts = opts or {}
    local h = opts.h or 25
    local hovered = UI.in_rect(x, y, w, h) and UI.active_id == nil
    if hovered then UI.hot_id = id end
    local clicked = hovered and UI.pressed

    love.graphics.setFont(opts.font or UI.fonts.md)
    local f = love.graphics.getFont()
    local ind = opts.external and "[↗]" or (active and "[*]" or "[ ]")
    local ty = math.floor(y + (h - f:getHeight()) * 0.5)

    UI.set_color(active and UI.theme.text or (hovered and UI.theme.text or UI.theme.text_dim))
    love.graphics.print(ind, math.floor(x), ty)

    local ind_w = f:getWidth(ind .. " ")
    local lx = math.floor(x + ind_w)
    love.graphics.print(label, lx, ty)

    if hovered and not active then
        local lw = f:getWidth(label)
        love.graphics.rectangle("fill", lx, ty + f:getHeight(), lw, 1)
    end

    if opts.badge then
        love.graphics.setFont(UI.fonts.xs)
        local bw = UI.fonts.xs:getWidth(opts.badge)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(opts.badge, math.floor(x + w - bw), ty + 2)
    end

    return clicked, h
end

function UI.button(id, label, x, y, w, h, opts)
    opts = opts or {}
    x, y, w, h = math.floor(x), math.floor(y), math.floor(w), math.floor(h)
    local hovered = UI.in_rect(x, y, w, h) and (UI.active_id == nil or UI.active_id == id)
    if hovered then UI.hot_id = id end
    local clicked = false
    if hovered and UI.pressed then
        UI.active_id = id
        -- Instant reliable click on press (handles fast clicks & trackpad taps cleanly!)
        clicked = true
    end
    local is_down = (UI.active_id == id and UI.down)

    local variant = opts.primary and "primary"
        or (opts.danger and "danger")
        or (opts.ghost and "ghost")
        or "secondary"

    if variant == "primary" then
        UI.set_color(is_down and UI.theme.text_dim or (hovered and UI.theme.primary_hover or UI.theme.primary_bg))
        love.graphics.rectangle("fill", x, y, w, h)
        UI.solid_rect_outline(x, y, w, h, hovered and UI.theme.primary_hover or UI.theme.primary_bg)
    elseif variant == "danger" then
        UI.set_color(hovered and UI.theme.danger or UI.theme.danger_bg)
        love.graphics.rectangle("fill", x, y, w, h)
        UI.solid_rect_outline(x, y, w, h, UI.theme.danger)
    elseif variant == "ghost" then
        if opts.active then
            UI.set_color(UI.theme.surface_hi)
            love.graphics.rectangle("fill", x, y, w, h)
            UI.solid_rect_outline(x, y, w, h, UI.theme.border_solid)
        elseif hovered then
            UI.solid_rect_outline(x, y, w, h, UI.theme.border_solid)
        else
            UI.dotted_rect(x, y, w, h)
        end
    else
        if opts.active then
            UI.set_color(UI.theme.primary_bg)
            love.graphics.rectangle("fill", x, y, w, h)
            UI.solid_rect_outline(x, y, w, h, UI.theme.primary_bg)
        else
            UI.set_color(is_down and UI.theme.surface_active or (hovered and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", x, y, w, h)
            if hovered then
                UI.solid_rect_outline(x, y, w, h, UI.theme.border_solid)
            else
                UI.dotted_rect(x, y, w, h)
            end
        end
    end

    local f = opts.font or UI.fonts.md
    love.graphics.setFont(f)
    local is_inverted = (variant == "primary") or (variant == "secondary" and opts.active)
    UI.set_color(is_inverted and UI.theme.primary_text or UI.theme.text)
    local th = f:getHeight()
    local ty = math.floor(y + (h - th) * 0.5)

    if opts.align == "center" and not opts.shortcut then
        local tw = f:getWidth(label)
        love.graphics.print(label, math.floor(x + (w - tw) * 0.5), ty)
    else
        love.graphics.print(label, x + 9, ty)
    end

    if opts.shortcut then
        love.graphics.setFont(UI.fonts.xs)
        local kw = UI.fonts.xs:getWidth(opts.shortcut) + 10
        local kh = 20
        local kx = x + w - kw - 7
        local ky = math.floor(y + (h - kh) * 0.5)
        UI.set_color(is_inverted and UI.theme.primary_keycap or UI.theme.keycap)
        love.graphics.rectangle("fill", kx, ky, kw, kh)
        UI.set_color(is_inverted and UI.theme.primary_text or UI.theme.text_dim)
        love.graphics.print(opts.shortcut, kx + 5, math.floor(ky + (kh - UI.fonts.xs:getHeight()) * 0.5))
    end

    return clicked
end

function UI.toggle(id, label, value, x, y, w)
    local h = 30
    local hovered = UI.in_rect(x, y, w, h) and UI.active_id == nil
    if hovered then UI.hot_id = id end
    local changed = false
    if hovered and UI.pressed then
        value = not value
        changed = true
    end

    love.graphics.setFont(UI.fonts.md)
    local f = love.graphics.getFont()
    local ty = math.floor(y + (h - f:getHeight()) * 0.5)

    UI.set_color(hovered and UI.theme.text or UI.theme.text_dim)
    love.graphics.print(label, math.floor(x), ty)

    local box = value and "[*]" or "[ ]"
    local bw = f:getWidth(box)
    UI.set_color((value or hovered) and UI.theme.text or UI.theme.text_dim)
    love.graphics.print(box, math.floor(x + w - bw), ty)

    return value, changed, h
end

-- Hairline slider with optional clickable Keyframe Diamond (`opts.kf_state`: nil | "none" | "track" | "key")
-- Returns: value, changed, height, kf_clicked
function UI.slider(id, label, value, min_v, max_v, x, y, w, opts)
    opts = opts or {}
    local h = 40
    local track_y = math.floor(y + 26)
    local has_kf = opts.kf_state ~= nil
    local kf_clicked = false

    -- Optional Keyframe Diamond toggle on far right of header row
    local val_right_x = x + w
    if has_kf then
        local kx = x + w - 8
        local ky = y + 9
        local kf_hov = UI.in_rect(x + w - 18, y, 20, 18) and UI.active_id == nil
        if kf_hov then UI.hot_id = id .. "_kf" end
        if kf_hov and UI.pressed then
            kf_clicked = true
        end
        local col = (opts.kf_state == "key") and UI.theme.kf_active
            or (opts.kf_state == "track") and UI.theme.kf_active
            or (kf_hov and UI.theme.text or UI.theme.text_muted)
        local filled = (opts.kf_state == "key")
        UI.diamond(kx, ky, 4.5, filled, col)
        if opts.kf_state == "track" then
            UI.diamond(kx, ky, 1.8, true, col)
        end
        val_right_x = x + w - 20
    end

    local slider_hov = (not kf_clicked) and UI.in_rect(x, y + 14, w, h - 14) or (not kf_clicked and UI.in_rect(x, y, val_right_x - x, 18))
    local hovered = slider_hov and (UI.active_id == nil or UI.active_id == id)
    if hovered then
        UI.hot_id = id
        if opts.help and opts.help ~= "" then UI.tooltip = opts.help end
    end

    local use_log = opts.log and min_v > 0 and max_v > min_v
    local function val_to_norm(v)
        if use_log then
            local clamped = math.max(min_v, math.min(max_v, v))
            return math.log(clamped / min_v) / math.max(1e-6, math.log(max_v / min_v))
        end
        return math.max(0, math.min(1, (v - min_v) / math.max(1e-6, (max_v - min_v))))
    end
    local function norm_to_val(t)
        if use_log then
            return min_v * ((max_v / min_v) ^ t)
        end
        return min_v + t * (max_v - min_v)
    end

    local changed = false
    if hovered and UI.pressed then
        local now = love.timer.getTime()
        if opts.default ~= nil and UI.last_click_id == id and (now - UI.last_click_time) < 0.28 then
            value = opts.default
            changed = true
            UI.last_click_id = nil
        else
            UI.active_id = id
            UI.last_click_id = id
            UI.last_click_time = now
        end
    end

    if UI.active_id == id and UI.down then
        local t = (UI.mx - x) / math.max(1, w)
        t = math.max(0, math.min(1, t))
        local nv = norm_to_val(t)
        if opts.int then
            nv = math.floor(nv + 0.5)
        elseif opts.step then
            nv = math.floor(nv / opts.step + 0.5) * opts.step
        end
        if math.abs(nv - value) > 1e-6 then
            value = nv
            changed = true
        end
    end

    local active = hovered or UI.active_id == id

    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(active and UI.theme.text or UI.theme.text_dim)
    love.graphics.print(label, math.floor(x), math.floor(y + 2))

    local fmt = opts.fmt or (opts.int and "%d" or "%.2f")
    local val_str = string.format(fmt, value) .. (opts.suffix or "")
    local vw = UI.fonts.sm:getWidth(val_str)
    UI.set_color((opts.kf_state == "key" or opts.kf_state == "track") and UI.theme.kf_active or (active and UI.theme.text or UI.theme.text_dim))
    love.graphics.print(val_str, math.floor(val_right_x - vw), math.floor(y + 2))

    UI.set_color(active and UI.theme.track_hi or UI.theme.track_dim)
    love.graphics.rectangle("fill", math.floor(x), track_y, math.floor(w), 1)

    local norm = val_to_norm(value)
    local tx = math.floor(x + norm * (w - 1))
    UI.set_color((opts.kf_state == "key") and UI.theme.kf_active or (active and UI.theme.track_hi or UI.theme.text_dim))
    love.graphics.rectangle("fill", tx, track_y - 5, active and 2 or 1, 11)

    return value, changed, h, kf_clicked
end

function UI.switcher(id, label, options, current_val, x, y, w)
    local f = UI.fonts.sm
    love.graphics.setFont(f)
    local changed = false
    local out = current_val
    local top_pad = 0

    if label and label ~= "" then
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(label, math.floor(x), math.floor(y + 2))
        y = y + 18
        top_pad = 18
    end

    local cx = x
    local cy = y + 2
    local line_h = 20
    local rows = 1
    for i, opt in ipairs(options) do
        local tw = f:getWidth(opt.label)
        if cx > x and (cx + tw) > (x + w) then
            cx = x
            cy = cy + line_h
            rows = rows + 1
        end
        local active = (opt.value == current_val)
        local hov = UI.in_rect(cx - 2, cy - 2, tw + 4, line_h) and UI.active_id == nil
        if hov then UI.hot_id = id .. "_" .. i end
        if hov and UI.pressed and not active then
            out = opt.value
            changed = true
        end
        UI.set_color((active or hov) and UI.theme.text or UI.theme.text_muted)
        love.graphics.print(opt.label, math.floor(cx), math.floor(cy))
        if active or hov then
            love.graphics.rectangle("fill", math.floor(cx), math.floor(cy + f:getHeight() + 1), tw, 1)
        end
        cx = cx + tw + 11
    end

    return out, changed, top_pad + rows * line_h + 8
end

function UI.group_header(id, title, expanded, x, y, w)
    local h = 24
    local hovered = UI.in_rect(x, y, w, h) and UI.active_id == nil
    if hovered then UI.hot_id = id end
    if hovered and UI.pressed then
        expanded = not expanded
    end

    local line_y = math.floor(y + h * 0.5)
    UI.dotted_hline(x, line_y, w, hovered and UI.theme.border_solid or UI.theme.border_dotted)

    love.graphics.setFont(UI.fonts.sm)
    local f = UI.fonts.sm
    local up = title:upper()
    local tw = f:getWidth(up)
    local ty = math.floor(y + (h - f:getHeight()) * 0.5)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", math.floor(x), ty - 1, tw + 6, f:getHeight() + 2)
    UI.set_color(hovered and UI.theme.text or UI.theme.text_dim)
    love.graphics.print(up, math.floor(x), ty)

    local btn = expanded and "[-]" or "[+]"
    local bw = f:getWidth(btn)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", math.floor(x + w - bw - 4), ty - 1, bw + 6, f:getHeight() + 2)
    UI.set_color(hovered and UI.theme.text or UI.theme.text_dim)
    love.graphics.print(btn, math.floor(x + w - bw), ty)

    return expanded, h + 4
end

function UI.color_swatch(id, rgb, x, y, w, h, selected)
    x, y, w, h = math.floor(x), math.floor(y), math.floor(w), math.floor(h)
    local hovered = UI.in_rect(x, y, w, h) and UI.active_id == nil
    if hovered then UI.hot_id = id end
    local clicked = hovered and UI.pressed

    love.graphics.setColor(rgb[1] / 255, rgb[2] / 255, rgb[3] / 255, 1)
    love.graphics.rectangle("fill", x, y, w, h)

    if selected then
        UI.solid_rect_outline(x - 1, y - 1, w + 2, h + 2, UI.theme.text)
    elseif hovered then
        UI.solid_rect_outline(x, y, w, h, UI.theme.text)
    else
        UI.dotted_rect(x, y, w, h)
    end
    return clicked
end

return UI
