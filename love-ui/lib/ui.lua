-- Immediate-mode UI Toolkit styled after https://www.tooooools.app/ in Dark Mode
-- Sharp 0px architectural geometry, JetBrains Mono typography, 1px dotted borders,
-- hairline tick-mark sliders with keyframe diamonds, ASCII [ ]/[*] toggles,
-- and event-buffered click handling (zero dropped fast/trackpad clicks).

local UI = {}

UI.themes = {
    dark = {
        bg             = { 0.055, 0.055, 0.059, 1.0 },
        surface        = { 0.090, 0.090, 0.096, 1.0 },
        surface_hi     = { 0.145, 0.145, 0.153, 1.0 },
        surface_active = { 0.196, 0.196, 0.208, 1.0 },
        keycap         = { 0.145, 0.145, 0.155, 1.0 },
        border_dotted  = { 0.340, 0.335, 0.320, 1.0 },
        border_solid   = { 0.918, 0.910, 0.882, 1.0 },
        text           = { 0.918, 0.910, 0.882, 1.0 },
        text_dim       = { 0.620, 0.612, 0.588, 1.0 },
        text_muted     = { 0.420, 0.415, 0.400, 1.0 },
        primary_bg     = { 0.918, 0.910, 0.882, 1.0 },
        primary_hover  = { 1.000, 0.996, 0.980, 1.0 },
        primary_text   = { 0.055, 0.055, 0.059, 1.0 },
        primary_keycap = { 0.820, 0.810, 0.780, 1.0 },
        danger         = { 0.878, 0.345, 0.345, 1.0 },
        danger_bg      = { 0.220, 0.080, 0.080, 1.0 },
        accent         = { 0.360, 0.820, 0.740, 1.0 },
        accent_bg      = { 0.080, 0.200, 0.190, 1.0 },
        warn           = { 0.960, 0.720, 0.260, 1.0 },
        warn_bg        = { 0.220, 0.160, 0.060, 1.0 },
        kf_active      = { 0.960, 0.760, 0.280, 1.0 },
        track_dim      = { 0.918, 0.910, 0.882, 0.42 },
        track_hi       = { 0.918, 0.910, 0.882, 1.00 },
    },
    terminal = {
        bg             = { 0.032, 0.048, 0.042, 1.0 },
        surface        = { 0.058, 0.088, 0.076, 1.0 },
        surface_hi     = { 0.095, 0.145, 0.125, 1.0 },
        surface_active = { 0.130, 0.200, 0.172, 1.0 },
        keycap         = { 0.080, 0.130, 0.110, 1.0 },
        border_dotted  = { 0.210, 0.460, 0.360, 1.0 },
        border_solid   = { 0.560, 0.960, 0.780, 1.0 },
        text           = { 0.740, 0.980, 0.860, 1.0 },
        text_dim       = { 0.440, 0.720, 0.590, 1.0 },
        text_muted     = { 0.280, 0.490, 0.400, 1.0 },
        primary_bg     = { 0.440, 0.940, 0.720, 1.0 },
        primary_hover  = { 0.640, 1.000, 0.840, 1.0 },
        primary_text   = { 0.032, 0.048, 0.042, 1.0 },
        primary_keycap = { 0.300, 0.740, 0.540, 1.0 },
        danger         = { 0.960, 0.360, 0.360, 1.0 },
        danger_bg      = { 0.240, 0.070, 0.070, 1.0 },
        accent         = { 0.440, 0.940, 0.720, 1.0 },
        accent_bg      = { 0.080, 0.220, 0.160, 1.0 },
        warn           = { 0.980, 0.800, 0.300, 1.0 },
        warn_bg        = { 0.220, 0.180, 0.060, 1.0 },
        kf_active      = { 0.980, 0.820, 0.320, 1.0 },
        track_dim      = { 0.440, 0.940, 0.720, 0.40 },
        track_hi       = { 0.640, 1.000, 0.840, 1.00 },
    },
    light = {
        bg             = { 0.945, 0.940, 0.922, 1.0 },
        surface        = { 0.895, 0.888, 0.868, 1.0 },
        surface_hi     = { 0.835, 0.828, 0.805, 1.0 },
        surface_active = { 0.780, 0.772, 0.748, 1.0 },
        keycap         = { 0.825, 0.818, 0.795, 1.0 },
        border_dotted  = { 0.560, 0.550, 0.525, 1.0 },
        border_solid   = { 0.120, 0.120, 0.130, 1.0 },
        text           = { 0.095, 0.095, 0.105, 1.0 },
        text_dim       = { 0.320, 0.315, 0.300, 1.0 },
        text_muted     = { 0.490, 0.482, 0.465, 1.0 },
        primary_bg     = { 0.110, 0.115, 0.130, 1.0 },
        primary_hover  = { 0.200, 0.205, 0.225, 1.0 },
        primary_text   = { 0.960, 0.955, 0.940, 1.0 },
        primary_keycap = { 0.240, 0.245, 0.265, 1.0 },
        danger         = { 0.780, 0.180, 0.180, 1.0 },
        danger_bg      = { 0.960, 0.840, 0.840, 1.0 },
        accent         = { 0.080, 0.540, 0.480, 1.0 },
        accent_bg      = { 0.820, 0.930, 0.910, 1.0 },
        warn           = { 0.720, 0.460, 0.040, 1.0 },
        warn_bg        = { 0.960, 0.910, 0.780, 1.0 },
        kf_active      = { 0.780, 0.480, 0.020, 1.0 },
        track_dim      = { 0.120, 0.120, 0.130, 0.38 },
        track_hi       = { 0.095, 0.095, 0.105, 1.00 },
    },
}

UI.theme = {}
UI.current_theme_name = "dark"
UI.ui_scale = 1.0
UI.focused_input_id = nil

function UI.apply_theme(name, high_contrast)
    local src = UI.themes[name] or UI.themes.dark
    UI.current_theme_name = UI.themes[name] and name or "dark"
    for k, v in pairs(src) do
        UI.theme[k] = { v[1], v[2], v[3], v[4] }
    end
    if high_contrast then
        UI.theme.border_dotted = { UI.theme.border_solid[1], UI.theme.border_solid[2], UI.theme.border_solid[3], 0.75 }
    end
end
UI.apply_theme("dark", false)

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

function UI.init(scale)
    UI.ui_scale = math.max(0.75, math.min(2.0, scale or UI.ui_scale or 1.0))
    -- Logical coordinate scaling (`love.graphics.scale(UI.ui_scale, UI.ui_scale)` in love.draw)
    -- keeps fonts, row heights, docks, and hit-rectangles 100% proportional at 1.0x..2.0x (S04-014)!
    local font_path = "assets/JetBrainsMono.ttf"
    if love.filesystem.getInfo(font_path) then
        UI.fonts.xs    = love.graphics.newFont(font_path, 12)
        UI.fonts.sm    = love.graphics.newFont(font_path, 13)
        UI.fonts.md    = love.graphics.newFont(font_path, 14)
        UI.fonts.lg    = love.graphics.newFont(font_path, 15)
        UI.fonts.title = love.graphics.newFont(font_path, 17)
    else
        UI.fonts.xs    = love.graphics.newFont(12)
        UI.fonts.sm    = love.graphics.newFont(13)
        UI.fonts.md    = love.graphics.newFont(14)
        UI.fonts.lg    = love.graphics.newFont(15)
        UI.fonts.title = love.graphics.newFont(17)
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

function UI.logical_dimensions()
    local pw, ph = love.graphics.getDimensions()
    local s = UI.ui_scale or 1.0
    return math.floor(pw / s + 0.5), math.floor(ph / s + 0.5)
end

function UI.begin_frame()
    local rx, ry = love.mouse.getPosition()
    local s = UI.ui_scale or 1.0
    UI.mx, UI.my = rx / s, ry / s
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
        local s = UI.ui_scale or 1.0
        UI.clip_rect = { x = x, y = y, w = w, h = h }
        love.graphics.setScissor(
            math.floor(x * s),
            math.floor(y * s),
            math.max(0, math.floor(w * s + 0.5)),
            math.max(0, math.floor(h * s + 0.5))
        )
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

-- Hairline slider with optional clickable Keyframe Diamond (`opts.kf_state`) & Property Driver `f` (`opts.drv_state`)
-- Returns: value, changed, height, kf_clicked, drv_clicked
function UI.slider(id, label, value, min_v, max_v, x, y, w, opts)
    opts = opts or {}
    local h = 40
    local track_y = math.floor(y + 26)
    local has_kf = opts.kf_state ~= nil
    local has_drv = opts.drv_state ~= nil
    local kf_clicked = false
    local drv_clicked = false

    local val_right_x = x + w
    -- Optional Property Driver / F-Curve Modifier trigger (`f`) on far right
    if has_drv then
        local fx = x + w - 18
        local drv_hov = UI.in_rect(fx, y, 18, 18) and UI.active_id == nil
        if drv_hov then
            UI.hot_id = id .. "_drv"
            UI.tooltip = "Edit Driver & F-Curve Modifiers for " .. tostring(label)
        end
        if drv_hov and UI.pressed then
            drv_clicked = true
        end
        local d_act = (opts.drv_state == "active")
        if d_act or drv_hov then
            UI.set_color(d_act and UI.theme.accent_bg or UI.theme.surface_hi)
            love.graphics.rectangle("fill", math.floor(fx), math.floor(y + 1), 17, 15)
            UI.solid_rect_outline(fx, y + 1, 17, 15, d_act and UI.theme.accent or UI.theme.border_dotted)
        end
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(d_act and (UI.theme.accent or UI.theme.kf_active) or (drv_hov and UI.theme.text or UI.theme.text_muted))
        love.graphics.print("f", math.floor(fx + 5), math.floor(y + 1))
        val_right_x = fx - 4
    end

    -- Optional Keyframe Diamond toggle immediately left of `f` (or far right if no driver button)
    if has_kf then
        local kx = val_right_x - 8
        local ky = y + 9
        local kf_hov = (not drv_clicked) and UI.in_rect(val_right_x - 18, y, 18, 18) and UI.active_id == nil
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
        val_right_x = val_right_x - 20
    end

    local slider_hov = (not kf_clicked and not drv_clicked)
        and (UI.in_rect(x, y + 14, w, h - 14) or UI.in_rect(x, y, val_right_x - x, 18))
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

    return value, changed, h, kf_clicked, drv_clicked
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

-- UTF-8 safe helpers: NEVER slice inside a multi-byte UTF-8 sequence (prevents LÖVE font:getWidth crash!)
local function utf8_char_ends(str)
    local ends = {}
    local i, len = 1, #str
    while i <= len do
        local b = str:byte(i)
        local step = (b < 0x80) and 1 or ((b < 0xE0) and 2 or ((b < 0xF0) and 3 or 4))
        local nxt = math.min(len, i + step - 1)
        ends[#ends + 1] = nxt
        i = nxt + 1
    end
    return ends
end

function UI.utf8_pop(str)
    str = tostring(str or "")
    local i = #str
    if i == 0 then return "" end
    -- Walk back past UTF-8 continuation bytes (0x80..0xBF) to remove one full codepoint
    while i > 1 do
        local b = str:byte(i)
        if b < 0x80 or b >= 0xC0 then break end
        i = i - 1
    end
    return str:sub(1, i - 1)
end

function UI.truncate(font, str, max_w)
    str = tostring(str or "")
    if str == "" then return "" end
    if max_w <= 12 then return "" end
    if font:getWidth(str) <= max_w then return str end
    local ell = "…"
    local ew = font:getWidth(ell)
    if ew >= max_w then return "" end
    local ends = utf8_char_ends(str)
    local lo, hi = 0, #ends
    while lo < hi do
        local mid = math.floor((lo + hi + 1) * 0.5)
        if font:getWidth(str:sub(1, ends[mid])) + ew <= max_w then lo = mid else hi = mid - 1 end
    end
    if lo == 0 then return ell end
    return str:sub(1, ends[lo]) .. ell
end

function UI.pill(text, x, y, bg, fg, font)
    local f = font or UI.fonts.xs
    love.graphics.setFont(f)
    local tw = f:getWidth(text)
    local pw = tw + 10
    local ph = f:getHeight() + 4
    UI.set_color(bg or UI.theme.surface_hi)
    love.graphics.rectangle("fill", math.floor(x), math.floor(y), pw, ph)
    UI.set_color(fg or UI.theme.text)
    love.graphics.print(text, math.floor(x + 5), math.floor(y + 2))
    return pw, ph
end

-- Simple single-line text input box (keyboard handled centrally via `UI.focused_input_id`)
function UI.text_box(id, value, placeholder, x, y, w, h)
    x, y, w, h = math.floor(x), math.floor(y), math.floor(w), math.floor(h)
    local hovered = UI.in_rect(x, y, w, h) and UI.active_id == nil
    if hovered then UI.hot_id = id end
    local clicked = false
    if hovered and UI.pressed then
        UI.focused_input_id = id
        clicked = true
    end
    local focused = (UI.focused_input_id == id)
    UI.set_color(focused and UI.theme.surface_hi or UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, h)
    if focused then
        UI.solid_rect_outline(x, y, w, h, UI.theme.accent or UI.theme.border_solid)
    elseif hovered then
        UI.solid_rect_outline(x, y, w, h, UI.theme.border_solid)
    else
        UI.dotted_rect(x, y, w, h)
    end
    local f = UI.fonts.sm
    love.graphics.setFont(f)
    local display = (value and value ~= "") and value or (placeholder or "")
    local is_ph = (not value or value == "")
    UI.set_color(is_ph and UI.theme.text_muted or UI.theme.text)
    local caret = (focused and (math.floor(love.timer.getTime() * 2.4) % 2 == 0)) and "_" or ""
    local shown = UI.truncate(f, is_ph and display or (display .. caret), w - 14)
    love.graphics.print(shown, x + 7, math.floor(y + (h - f:getHeight()) * 0.5))
    return focused, clicked
end

return UI
