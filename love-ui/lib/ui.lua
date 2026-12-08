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
UI.tooltip_delay = 0.45
UI.show_tips = true
UI.compact_spacing = false
UI.reduce_motion = false

-- Opt-in runtime UI control introspection for automated QA harnesses (ENG-T28).
-- ZERO per-frame allocation overhead when `UNDITHERED_QA_INTROSPECT ~= "1"`.
local QA_INTROSPECT = (os.getenv("UNDITHERED_QA_INTROSPECT") == "1")
UI.qa_introspect = QA_INTROSPECT
UI.qa_controls = {}

local function qa_record(id, label, role, x, y, w, h, enabled, val)
    local n = #UI.qa_controls + 1
    UI.qa_controls[n] = {
        id = id,
        label = label,
        role = role,
        x = x,
        y = y,
        w = w,
        h = h,
        enabled = enabled ~= false,
        value = val,
    }
end

function UI.dump_qa_controls()
    return UI.qa_controls
end

local ACCENT_PRESETS = {
    emerald = { 0.16, 0.84, 0.56, 1.0 },
    cyan    = { 0.18, 0.80, 0.92, 1.0 },
    amber   = { 0.96, 0.68, 0.22, 1.0 },
    violet  = { 0.66, 0.44, 0.98, 1.0 },
    rose    = { 0.94, 0.34, 0.52, 1.0 },
    cobalt  = { 0.30, 0.58, 0.98, 1.0 },
}

function UI.apply_theme(name, high_contrast, accent_preset)
    local src = UI.themes[name] or UI.themes.dark
    UI.current_theme_name = UI.themes[name] and name or "dark"
    for k, v in pairs(src) do
        UI.theme[k] = { v[1], v[2], v[3], v[4] }
    end
    local ap = accent_preset and ACCENT_PRESETS[accent_preset]
    if ap then
        UI.theme.accent = { ap[1], ap[2], ap[3], 1.0 }
        UI.theme.accent_bg = { ap[1] * 0.22, ap[2] * 0.22, ap[3] * 0.22, 0.85 }
        UI.theme.kf_active = { ap[1], ap[2], ap[3], 1.0 }
    end
    if high_contrast then
        UI.theme.border_dotted = { UI.theme.border_solid[1], UI.theme.border_solid[2], UI.theme.border_solid[3], 0.75 }
    end
end
UI.apply_theme("dark", false)
UI.invert_scroll_v = false
UI.invert_scroll_h = false
UI.slider_sensitivity = 1.0
UI.fine_drag_multiplier = 0.15

UI.mx = 0
UI.my = 0
UI.down = false
UI.pressed = false
UI.released = false
UI.r_down = false
UI.r_pressed = false
UI.r_released = false
UI.active_id = nil
UI.press_id = nil
UI.hot_id = nil
UI.last_click_id = nil
UI.last_click_time = 0
UI.clip_rect = nil
UI._clip_stack = {}
UI._scroll_regions = {}
UI._visible_inputs = {}
UI._focus_at_frame_start = nil
UI.tooltip = nil
UI._tip_last = nil
UI._tip_since = 0
UI.fonts = {}

-- UX-42: Inline numeric slider entry state
UI.num_edit_id = nil
UI.num_edit_buf = ""
UI.num_edit_committed = nil
UI.num_edit_orig = nil
UI._num_edit_bounds = nil
UI._num_edit_sel_all = false
UI._num_flash_id = nil
UI._num_edit_flash_until = 0
UI._val_press_x = 0
UI._val_press_y = 0

-- UX-44: Per-input caret & selection metadata
UI.text_meta = {}

-- UX-45: Scrollbar drag offset
UI._sb_grab_off = 0

-- FU-08 / FU-T21: Copyable modal error dialog state
UI.error_modal = nil

-- Event-buffered mouse & key state so fast clicks / trackpad taps are NEVER missed between frames
local pending_press = false
local pending_release = false
local pending_r_press = false
local pending_r_release = false
local pending_up = false
local pending_down = false
local pending_escape = false
UI._prev_key_up = false
UI._prev_key_down = false
UI._prev_key_esc = false
UI._step_up = false
UI._step_down = false
UI._esc_pressed = false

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
    elseif button == 2 then
        pending_r_press = true
    end
end

function UI.on_mousereleased(x, y, button)
    if button == 1 then
        pending_release = true
    elseif button == 2 then
        pending_r_release = true
    end
end

function UI.on_keypressed(key)
    if key == "up" then
        pending_up = true
    elseif key == "down" then
        pending_down = true
    elseif key == "escape" then
        pending_escape = true
        UI.press_id = nil
    end
end

function UI.set_tooltip(text)
    if text and text ~= "" then
        UI.tooltip = tostring(text)
    end
end

function UI.set_scale(scale)
    local s = math.max(0.75, math.min(2.0, tonumber(scale) or 1.0))
    if math.abs(s - (UI.ui_scale or 1.0)) > 1e-3 or not UI.fonts.xs then
        UI.init(s)
    end
    return UI.ui_scale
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

    local r_is_down = love.mouse.isDown(2)
    UI.r_pressed = pending_r_press or (r_is_down and not UI.r_down)
    UI.r_released = pending_r_release or ((not r_is_down) and UI.r_down)
    UI.r_down = r_is_down or pending_r_press
    pending_r_press = false
    pending_r_release = false

    local up_down = love.keyboard and love.keyboard.isDown("up") or false
    local down_down = love.keyboard and love.keyboard.isDown("down") or false
    local esc_down = love.keyboard and love.keyboard.isDown("escape") or false
    UI._step_up = pending_up or (up_down and not UI._prev_key_up)
    UI._step_down = pending_down or (down_down and not UI._prev_key_down)
    UI._esc_pressed = pending_escape or (esc_down and not UI._prev_key_esc)
    UI._prev_key_up = up_down or pending_up
    UI._prev_key_down = down_down or pending_down
    UI._prev_key_esc = esc_down or pending_escape
    pending_up = false
    pending_down = false
    pending_escape = false

    -- UX-43: Preserve UI.press_id across press -> intermediate -> release frames!
    -- Only clear on Escape or when mouse is completely up AND not releasing this frame.
    if UI._esc_pressed or ((not UI.down) and (not UI.released)) then
        UI.press_id = nil
    end

    UI.hot_id = nil
    UI.tooltip = nil
    UI._desired_cursor = "arrow"
    UI._cursor_prio = 0
    UI._clip_stack = {}
    UI.clip_rect = nil
    UI._scroll_regions = {}
    UI._visible_inputs = {}
    UI._focus_at_frame_start = UI.focused_input_id
    UI._pressed_raw = UI.pressed
    UI._r_pressed_raw = UI.r_pressed
    UI._text_box_clicked = false
    UI._select_at_frame_start = UI._open_select_id
    UI._select_drawn_this_frame = false
    UI._select_hit_this_frame = false
    if QA_INTROSPECT then
        UI.qa_controls = {}
    end
end

-- Native OS cursor manager ("arrow" | "hand" | "ibeam" | "sizeall" | "sizewe" | "sizens" | "sizenwse" | "sizenesw" | "no")
UI._cursor_cache = {}
UI._applied_cursor = nil
function UI.set_cursor(kind, priority)
    local p = priority or 1
    if p >= (UI._cursor_prio or 0) then
        UI._desired_cursor = kind or "arrow"
        UI._cursor_prio = p
    end
end

local function apply_desired_cursor()
    if not (love and love.mouse and love.mouse.getSystemCursor and love.mouse.setCursor) then return end
    local want = UI._desired_cursor or "arrow"
    if want == UI._applied_cursor then return end
    local cur = UI._cursor_cache[want]
    if cur == nil then
        local ok, c = pcall(love.mouse.getSystemCursor, want)
        cur = ok and c or false
        UI._cursor_cache[want] = cur
    end
    if cur then
        pcall(love.mouse.setCursor, cur)
    else
        pcall(love.mouse.setCursor)
    end
    UI._applied_cursor = want
end

function UI.draw_tooltip(W, H)
    if not UI.show_tips or UI.active_id ~= nil or not UI.tooltip or UI.tooltip == "" then
        UI._tip_last = nil
        return
    end
    local now = love.timer.getTime()
    if UI.tooltip ~= UI._tip_last then
        UI._tip_last = UI.tooltip
        UI._tip_since = now
    end
    if (now - UI._tip_since) < (UI.tooltip_delay or 0.45) then
        return
    end
    local f = UI.fonts.xs
    love.graphics.setFont(f)
    local txt = tostring(UI.tooltip)
    local max_w = math.min(340, math.max(120, W - 24))
    local tw = math.min(max_w, f:getWidth(txt) + 14)
    local _, wrapped = f:getWrap(txt, math.max(40, tw - 12))
    local lines = math.max(1, #wrapped)
    local th = lines * (f:getHeight() + 2) + 8
    local tx = math.floor(math.max(6, math.min(W - tw - 6, UI.mx + 12)))
    local ty = math.floor(UI.my + 18)
    if ty + th > H - 6 then ty = math.max(6, math.floor(UI.my - th - 8)) end
    UI.set_color(UI.theme.surface_active)
    love.graphics.rectangle("fill", tx, ty, tw, th)
    UI.solid_rect_outline(tx, ty, tw, th, UI.theme.border_solid)
    UI.set_color(UI.theme.text)
    love.graphics.printf(txt, tx + 6, ty + 4, math.max(40, tw - 12), "left")
end

-- UX-44 / UX-45: Clear focus automatically if the focused text/numeric input was NOT drawn this frame
function UI.prune_hidden_focus()
    if UI.focused_input_id ~= nil then
        -- Allow 1-frame grace if focus was newly assigned during this frame (e.g. button opening modal)
        if UI.focused_input_id == UI._focus_at_frame_start and not UI._visible_inputs[UI.focused_input_id] then
            if UI.focused_input_id == "__num_edit__" then
                UI.num_edit_id = nil
                UI.num_edit_buf = ""
                UI.num_edit_orig = nil
                UI._num_edit_bounds = nil
                UI._num_edit_sel_all = false
            end
            UI.focused_input_id = nil
        end
    end
end

function UI.end_frame()
    -- Clicking anywhere outside a text input releases keyboard focus immediately!
    if UI._pressed_raw and UI.focused_input_id ~= nil and UI.focused_input_id ~= "__num_edit__"
        and UI.focused_input_id == UI._focus_at_frame_start and not UI._text_box_clicked
    then
        UI.focused_input_id = nil
    end
    -- Clicking anywhere outside an open select_list (left or right click), or switching away from it, closes it!
    if UI._open_select_id ~= nil and UI._open_select_id == UI._select_at_frame_start then
        if not UI._select_drawn_this_frame then
            UI._open_select_id = nil
        elseif (UI._pressed_raw or UI._r_pressed_raw) and not UI._select_hit_this_frame then
            UI._open_select_id = nil
        end
    end
    UI.prune_hidden_focus()
    apply_desired_cursor()
    if UI.released then
        UI.press_id = nil
        UI.active_id = nil
        UI.down = love.mouse.isDown(1)
    end
    if UI.r_released then
        UI.r_down = love.mouse.isDown(2)
    end
    UI._step_up = false
    UI._step_down = false
    UI._esc_pressed = false
end

local function apply_clip_rect(rect)
    if rect then
        local s = UI.ui_scale or 1.0
        UI.clip_rect = rect
        love.graphics.setScissor(
            math.floor(rect.x * s),
            math.floor(rect.y * s),
            math.max(0, math.floor(rect.w * s + 0.5)),
            math.max(0, math.floor(rect.h * s + 0.5))
        )
    else
        UI.clip_rect = nil
        love.graphics.setScissor()
    end
end

-- UX-45: Nested clip stack (intersects with active clip so inner views never clobber outer scissor)
function UI.push_clip(x, y, w, h)
    local prev = UI.clip_rect
    local rw, rh = math.max(0, w or 0), math.max(0, h or 0)
    local rect = { x = x or 0, y = y or 0, w = rw, h = rh }
    if prev then
        local nx = math.max(prev.x, rect.x)
        local ny = math.max(prev.y, rect.y)
        local nr = math.min(prev.x + prev.w, rect.x + rect.w)
        local nb = math.min(prev.y + prev.h, rect.y + rect.h)
        rect = { x = nx, y = ny, w = math.max(0, nr - nx), h = math.max(0, nb - ny) }
    end
    UI._clip_stack[#UI._clip_stack + 1] = { prev = prev, rect = rect }
    apply_clip_rect(rect)
end

function UI.pop_clip()
    local top = table.remove(UI._clip_stack)
    apply_clip_rect(top and top.prev or nil)
end

function UI.set_clip(x, y, w, h)
    UI._clip_stack = {}
    if x then
        apply_clip_rect({ x = x, y = y, w = math.max(0, w or 0), h = math.max(0, h or 0) })
    else
        apply_clip_rect(nil)
    end
end

-- UX-45: Per-frame visible scroll region registry (hidden panels never register and never hijack wheel!)
function UI.register_scroll_region(id, x, y, w, h, z, on_wheel)
    if type(on_wheel) ~= "function" then return end
    local rx, ry, rw, rh = x or 0, y or 0, math.max(0, w or 0), math.max(0, h or 0)
    if rw <= 0 or rh <= 0 then return end
    local n = #UI._scroll_regions + 1
    UI._scroll_regions[n] = {
        id = id,
        x = rx,
        y = ry,
        w = rw,
        h = rh,
        z = tonumber(z) or 0,
        order = n,
        on_wheel = on_wheel,
    }
end

function UI.dispatch_wheel(dx, dy)
    if UI.invert_scroll_v then dy = -(dy or 0) end
    if UI.invert_scroll_h then dx = -(dx or 0) end
    local matches = {}
    local mx, my = UI.mx, UI.my
    for i = 1, #UI._scroll_regions do
        local r = UI._scroll_regions[i]
        if mx >= r.x and mx <= r.x + r.w and my >= r.y and my <= r.y + r.h then
            matches[#matches + 1] = r
        end
    end
    if #matches == 0 then return false end
    table.sort(matches, function(a, b)
        if a.z ~= b.z then return a.z > b.z end
        return a.order > b.order
    end)
    for i = 1, #matches do
        local res = matches[i].on_wheel(dy, dx)
        if res ~= false then
            return true
        end
    end
    return false
end

-- UX-45: Reusable 6px monochrome scrollbar with click/drag thumb
function UI.draw_scrollbar(id, x, y, w, h, scroll, content_h)
    local raw_scroll = tonumber(scroll) or 0
    local max_scroll = math.max(0, (tonumber(content_h) or 0) - (h or 0))
    if max_scroll <= 1 then
        return 0, (math.abs(raw_scroll) > 1e-4)
    end
    local cur_scroll = math.max(0, math.min(max_scroll, raw_scroll))
    local changed = math.abs(cur_scroll - raw_scroll) > 1e-4

    local bar_w = 6
    local bx = math.floor(x + w - bar_w - 1)
    local by = math.floor(y + 2)
    local bh = math.max(12, math.floor(h - 4))
    local ratio = math.max(0.05, math.min(1.0, h / content_h))
    local thumb_h = math.max(20, math.floor(bh * ratio))
    local travel = math.max(1, bh - thumb_h)
    local thumb_y = math.floor(by + (cur_scroll / max_scroll) * travel)

    local hit_x = bx - 3
    local hit_w = bar_w + 4
    local hov_thumb = UI.in_rect(hit_x, thumb_y, hit_w, thumb_h) and (UI.active_id == nil or UI.active_id == id)
    local hov_track = UI.in_rect(hit_x, by, hit_w, bh) and (UI.active_id == nil or UI.active_id == id)
    if hov_track then UI.hot_id = id end

    if hov_thumb and UI.pressed then
        UI.active_id = id
        UI._sb_grab_off = UI.my - thumb_y
    elseif hov_track and UI.pressed then
        UI.active_id = id
        UI._sb_grab_off = thumb_h * 0.5
    end

    local new_scroll = cur_scroll
    if UI.active_id == id and UI.down then
        local grab = UI._sb_grab_off or (thumb_h * 0.5)
        local ny = math.max(0, math.min(travel, (UI.my - grab) - by))
        new_scroll = (ny / travel) * max_scroll
        if math.abs(new_scroll - cur_scroll) > 1e-4 then
            changed = true
        end
        thumb_y = math.floor(by + (new_scroll / max_scroll) * travel)
    end

    UI.set_color(UI.theme.surface_hi, 0.55)
    love.graphics.rectangle("fill", bx, by, bar_w, bh)
    local is_act = (UI.active_id == id)
    UI.set_color(is_act and UI.theme.border_solid or (hov_thumb and UI.theme.text_dim or UI.theme.text_muted))
    love.graphics.rectangle("fill", bx, thumb_y, bar_w, thumb_h)

    return new_scroll, changed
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
    local hovered = UI.in_rect(x, y, w, h) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == id)
    if hovered then
        UI.hot_id = id
        UI.set_cursor("hand", 2)
        if opts.tooltip or opts.help then UI.set_tooltip(opts.tooltip or opts.help) end
    end
    if hovered and UI.pressed then
        UI.press_id = id
    end
    local clicked = hovered and UI.released and UI.press_id == id

    love.graphics.setFont(opts.font or UI.fonts.md)
    local f = love.graphics.getFont()
    local ind = opts.external and "[↗]" or (active and "[*]" or "[ ]")
    local ty = math.floor(y + (h - f:getHeight()) * 0.5)

    UI.set_color(active and UI.theme.text or (hovered and UI.theme.text or UI.theme.text_dim))
    love.graphics.print(ind, math.floor(x), ty)

    local ind_w = f:getWidth(ind .. " ")
    local badge_w = opts.badge and (UI.fonts.xs:getWidth(opts.badge) + 8) or 0
    local lx = math.floor(x + ind_w)
    local disp = UI.truncate(f, tostring(label or ""), math.max(0, w - ind_w - badge_w))
    love.graphics.print(disp, lx, ty)

    if hovered and not active then
        local lw = f:getWidth(disp)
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
    local disabled = opts.disabled == true
    local in_box = UI.in_rect(x, y, w, h)
    local hovered = (not disabled) and in_box and UI.active_id == nil and (UI.press_id == nil or UI.press_id == id)
    if hovered then
        UI.hot_id = id
        UI.set_cursor("hand", 2)
        if opts.tooltip or opts.help then UI.set_tooltip(opts.tooltip or opts.help) end
    elseif disabled and in_box and (opts.tooltip or opts.help) then
        UI.set_tooltip(opts.tooltip or opts.help)
    end

    -- UX-43: Strict click-on-release semantics (press-drag-out cancels cleanly)
    if hovered and UI.pressed then
        UI.press_id = id
    end
    local clicked = (not disabled) and UI.released and (UI.press_id == id) and hovered
    local is_down = (not disabled) and (UI.press_id == id) and hovered
    if QA_INTROSPECT then
        qa_record(id, label, "button", x, y, w, h, not disabled, opts.active == true)
    end

    local variant = opts.primary and "primary"
        or (opts.danger and "danger")
        or (opts.ghost and "ghost")
        or "secondary"

    if variant == "primary" then
        UI.set_color(is_down and UI.theme.text_dim or (hovered and UI.theme.primary_hover or UI.theme.primary_bg))
        love.graphics.rectangle("fill", x, y, w, h)
        UI.solid_rect_outline(x, y, w, h, is_down and UI.theme.border_solid or (hovered and UI.theme.primary_hover or UI.theme.primary_bg))
    elseif variant == "danger" then
        UI.set_color(is_down and UI.theme.surface_active or (hovered and UI.theme.danger or UI.theme.danger_bg))
        love.graphics.rectangle("fill", x, y, w, h)
        UI.solid_rect_outline(x, y, w, h, UI.theme.danger)
    elseif variant == "ghost" then
        if is_down then
            UI.set_color(UI.theme.surface_active)
            love.graphics.rectangle("fill", x, y, w, h)
            UI.solid_rect_outline(x, y, w, h, UI.theme.border_solid)
        elseif opts.active then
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
            UI.set_color(is_down and UI.theme.text_dim or UI.theme.primary_bg)
            love.graphics.rectangle("fill", x, y, w, h)
            UI.solid_rect_outline(x, y, w, h, UI.theme.primary_bg)
        else
            UI.set_color(is_down and UI.theme.surface_active or (hovered and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", x, y, w, h)
            if hovered or is_down then
                UI.solid_rect_outline(x, y, w, h, UI.theme.border_solid)
            else
                UI.dotted_rect(x, y, w, h)
            end
        end
    end

    local is_inverted = (variant == "primary") or (variant == "secondary" and opts.active)
    if opts.progress and opts.progress > 0 then
        local frac = math.max(0, math.min(1, opts.progress))
        local ac = UI.theme.accent or UI.theme.primary_bg
        love.graphics.setColor(ac[1], ac[2], ac[3], is_inverted and 0.28 or 0.24)
        love.graphics.rectangle("fill", x + 1, y + 1, math.floor((w - 2) * frac), math.max(1, h - 2))
    end

    local f = opts.font or UI.fonts.md
    local has_shortcut = false
    local kw, kh = 0, 0
    if opts.shortcut and opts.shortcut ~= "" then
        kw = UI.fonts.xs:getWidth(opts.shortcut) + 10
        kh = math.min(20, math.max(14, h - 4))
        has_shortcut = (kw + 14 <= w)
    end

    local raw_text = tostring(label or "")
    local is_centered = (opts.align == "center" and not has_shortcut)
    local pad_x = (w <= 36) and 2 or (is_centered and 6 or 14)
    local avail_w = has_shortcut and (w - kw - 22) or (w - pad_x)

    -- Never needlessly truncate button labels: relax padding first, then step down font size cleanly.
    if f:getWidth(raw_text) > avail_w then
        local tight_avail = has_shortcut and (w - kw - 14) or (w - 4)
        if f:getWidth(raw_text) <= tight_avail then
            pad_x = 4
            avail_w = tight_avail
        else
            local step_fonts = (f == UI.fonts.lg or f == UI.fonts.md) and { UI.fonts.sm, UI.fonts.xs }
                or ((f == UI.fonts.sm) and { UI.fonts.xs } or {})
            for _, sf in ipairs(step_fonts) do
                if sf:getWidth(raw_text) <= tight_avail then
                    f = sf
                    pad_x = 4
                    avail_w = tight_avail
                    break
                end
            end
        end
    end

    love.graphics.setFont(f)
    UI.set_color(disabled and UI.theme.text_muted or (is_inverted and UI.theme.primary_text or UI.theme.text))
    local th = f:getHeight()
    local ty = math.floor(y + (h - th) * 0.5) + (is_down and 1 or 0)

    local disp = opts.allow_truncate and UI.truncate(f, raw_text, math.max(0, avail_w)) or raw_text
    local clipped = (not opts.allow_truncate) and (f:getWidth(disp) > math.max(0, w - 2))
    if clipped then
        UI.push_clip(x + 1, y, math.max(1, w - 2), h)
    end
    if is_centered then
        local tw = f:getWidth(disp)
        love.graphics.print(disp, math.floor(x + (w - tw) * 0.5), ty)
    else
        local lx = (pad_x <= 4 or w <= 36) and (x + 3) or (x + 9)
        love.graphics.print(disp, lx, ty)
    end
    if clipped then
        UI.pop_clip()
    end

    if has_shortcut then
        love.graphics.setFont(UI.fonts.xs)
        local kx = x + w - kw - 7
        local ky = math.floor(y + (h - kh) * 0.5) + (is_down and 1 or 0)
        UI.set_color(is_inverted and UI.theme.primary_keycap or UI.theme.keycap)
        love.graphics.rectangle("fill", kx, ky, kw, kh)
        UI.set_color(is_inverted and UI.theme.primary_text or UI.theme.text_dim)
        love.graphics.print(opts.shortcut, kx + 5, math.floor(ky + (kh - UI.fonts.xs:getHeight()) * 0.5))
    end

    return clicked
end

function UI.toggle(id, label, value, x, y, w, opts)
    opts = opts or {}
    local disabled = opts.disabled == true
    local h = UI.compact_spacing and 25 or 30
    local in_box = UI.in_rect(x, y, w, h)
    local hovered = (not disabled) and in_box and UI.active_id == nil and (UI.press_id == nil or UI.press_id == id)
    if hovered then
        UI.hot_id = id
        UI.set_cursor("hand", 2)
        if opts.tooltip or opts.help then UI.set_tooltip(opts.tooltip or opts.help) end
    elseif disabled and in_box and (opts.tooltip or opts.help) then
        UI.set_tooltip(opts.tooltip or opts.help)
    end
    if hovered and UI.pressed then
        UI.press_id = id
    end
    local changed = false
    if (not disabled) and UI.released and UI.press_id == id and hovered then
        value = not value
        changed = true
    end
    local is_down = (not disabled) and (UI.press_id == id) and hovered
    if QA_INTROSPECT then
        qa_record(id, label, "toggle", math.floor(x), math.floor(y), math.floor(w), h, not disabled, value == true)
    end

    if is_down then
        UI.set_color(UI.theme.surface_active, 0.55)
        love.graphics.rectangle("fill", math.floor(x - 2), math.floor(y + 1), math.floor(w + 4), h - 2)
    end

    love.graphics.setFont(UI.fonts.md)
    local f = love.graphics.getFont()
    local ty = math.floor(y + (h - f:getHeight()) * 0.5)

    local box = value and "[*]" or "[ ]"
    local bw = f:getWidth(box)
    UI.set_color(disabled and UI.theme.text_muted or (hovered and UI.theme.text or UI.theme.text_dim))
    love.graphics.print(UI.truncate(f, label, math.max(0, w - bw - 8)), math.floor(x), ty)

    UI.set_color(disabled and UI.theme.text_muted or ((value or hovered) and UI.theme.text or UI.theme.text_dim))
    love.graphics.print(box, math.floor(x + w - bw), ty)

    return value, changed, h
end

-- UX-42: Inline numeric slider input handlers
local function plain_num_str(v, opts)
    local num = tonumber(v) or 0
    if opts and opts.int then
        return string.format("%d", math.floor(num + 0.5))
    end
    local s = string.format("%.4f", num)
    s = s:gsub("0+$", ""):gsub("%.$", "")
    if s == "-0" or s == "" then s = "0" end
    return s
end

local function close_numeric_edit(commit)
    local eid = UI.num_edit_id
    if not eid then return end
    if commit then
        local raw = tostring(UI.num_edit_buf or ""):match("^%s*(.-)%s*$") or ""
        local n = tonumber(raw)
        if n ~= nil and n == n and n ~= math.huge and n ~= -math.huge then
            local b = UI._num_edit_bounds
            if b then
                if b.min_v ~= nil and b.max_v ~= nil then
                    n = math.max(b.min_v, math.min(b.max_v, n))
                end
                if b.int then
                    n = math.floor(n + 0.5)
                end
            end
            UI.num_edit_committed = { id = eid, value = n }
        else
            UI._num_flash_id = eid
            UI._num_edit_flash_until = (love.timer and love.timer.getTime() or 0) + 0.35
        end
    end
    UI.num_edit_id = nil
    UI.num_edit_buf = ""
    UI.num_edit_orig = nil
    UI._num_edit_bounds = nil
    UI._num_edit_sel_all = false
    if UI.focused_input_id == "__num_edit__" then
        UI.focused_input_id = nil
    end
end

function UI.handle_numeric_text(t)
    if not UI.num_edit_id then return false end
    local clean = tostring(t or ""):gsub("[^0-9%.%-%+eE]", "")
    if clean ~= "" then
        if UI._num_edit_sel_all then
            UI.num_edit_buf = clean
            UI._num_edit_sel_all = false
        else
            UI.num_edit_buf = (UI.num_edit_buf or "") .. clean
        end
    end
    return true
end

function UI.handle_numeric_key(key)
    if not UI.num_edit_id then return false end
    local ctrl = love.keyboard and (love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl") or love.keyboard.isDown("lgui") or love.keyboard.isDown("rgui"))
    if key == "return" or key == "kpenter" then
        close_numeric_edit(true)
        return true
    elseif key == "escape" then
        close_numeric_edit(false)
        return true
    elseif key == "backspace" then
        if UI._num_edit_sel_all then
            UI.num_edit_buf = ""
            UI._num_edit_sel_all = false
        else
            UI.num_edit_buf = UI.utf8_pop(UI.num_edit_buf or "")
        end
        return true
    elseif ctrl and key == "a" then
        UI._num_edit_sel_all = true
        return true
    elseif ctrl and key == "c" then
        if love.system and love.system.setClipboardText then
            pcall(love.system.setClipboardText, tostring(UI.num_edit_buf or ""))
        end
        return true
    elseif ctrl and key == "v" then
        local ok, clip = pcall(function() return love.system and love.system.getClipboardText and love.system.getClipboardText() or "" end)
        if ok and type(clip) == "string" then
            local clean = clip:gsub("[^0-9%.%-%+eE]", "")
            if UI._num_edit_sel_all then
                UI.num_edit_buf = clean
                UI._num_edit_sel_all = false
            else
                UI.num_edit_buf = (UI.num_edit_buf or "") .. clean
            end
        end
        return true
    end
    return true
end

-- Hairline slider with precision inline numeric entry (UX-42), right-click reset, Up/Down stepping,
-- optional clickable Keyframe Diamond (`opts.kf_state`), Property Driver `f` (`opts.drv_state`),
-- and Live Evaluated Readout Badge (`opts.eval_text`, V1-005).
-- Returns: value, changed, height, kf_clicked, drv_clicked, num_committed
function UI.slider(id, label, value, min_v, max_v, x, y, w, opts)
    opts = opts or {}
    local disabled = opts.disabled == true
    local h = UI.compact_spacing and 34 or 40
    local track_y = math.floor(y + (UI.compact_spacing and 23 or 26))
    local has_kf = opts.kf_state ~= nil
    local has_drv = opts.drv_state ~= nil
    local kf_clicked = false
    local drv_clicked = false
    local changed = false
    local num_committed = false

    -- Consume committed inline numeric edit on this frame
    if UI.num_edit_committed and UI.num_edit_committed.id == id then
        local parsed = UI.num_edit_committed.value
        UI.num_edit_committed = nil
        if type(parsed) == "number" and parsed == parsed and parsed ~= math.huge and parsed ~= -math.huge then
            local nv = math.max(min_v, math.min(max_v, parsed))
            if opts.int then
                nv = math.floor(nv + 0.5)
            end
            value = nv
            changed = true
            num_committed = true
        end
    end

    local is_editing = (UI.num_edit_id == id)
    if is_editing then
        UI._visible_inputs["__num_edit__"] = true
        UI._num_edit_bounds = { min_v = min_v, max_v = max_v, int = opts.int == true, step = opts.step }
    end

    local val_right_x = x + w
    -- Optional Property Driver / F-Curve Modifier trigger (`f`) on far right
    if has_drv then
        local drv_id = id .. "_drv"
        local fx = x + w - 18
        local drv_hov = (not disabled) and UI.in_rect(fx, y, 18, 18) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == drv_id)
        if drv_hov then
            UI.hot_id = drv_id
            UI.set_tooltip("Edit Driver & F-Curve Modifiers for " .. tostring(label))
        end
        if drv_hov and UI.pressed then
            UI.press_id = drv_id
        end
        if drv_hov and UI.released and UI.press_id == drv_id then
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
        local kf_id = id .. "_kf"
        local kx = val_right_x - 8
        local ky = y + 9
        local kf_hov = (not disabled) and (not drv_clicked) and UI.in_rect(val_right_x - 18, y, 18, 18) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == kf_id)
        if kf_hov then
            UI.hot_id = kf_id
            UI.set_tooltip("Toggle Keyframe on " .. tostring(label))
        end
        if kf_hov and UI.pressed then
            UI.press_id = kf_id
        end
        if kf_hov and UI.released and UI.press_id == kf_id then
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

    -- Measure optional [eval] badge and value readout slot (strictly inside [x, val_right_x])
    local readout_right = val_right_x
    local eval_badge = nil
    if opts.eval_text and opts.eval_text ~= "" then
        local raw_et = tostring(opts.eval_text)
        local badge_txt = (raw_et:sub(1, 1) == "[" or raw_et:sub(1, 1) == "(") and raw_et or ("[" .. raw_et .. "]")
        love.graphics.setFont(UI.fonts.xs)
        local bw = UI.fonts.xs:getWidth(badge_txt) + 8
        local bh = UI.fonts.xs:getHeight() + 2
        local bx = math.floor(readout_right - bw)
        local by = math.floor(y + 1)
        if bx > x + 36 then
            eval_badge = { txt = badge_txt, bx = bx, by = by, bw = bw, bh = bh }
            readout_right = bx - 5
        end
    end

    love.graphics.setFont(UI.fonts.sm)
    local fmt = opts.fmt or (opts.int and "%d" or "%.2f")
    local val_str = UI.truncate(UI.fonts.sm, string.format(fmt, value) .. (opts.suffix or ""), math.max(0, readout_right - x))
    local vw = UI.fonts.sm:getWidth(val_str)
    local val_hit_w = math.max(36, vw + 8)
    local val_x = math.max(x, readout_right - val_hit_w)
    local val_w = math.max(0, readout_right - val_x)

    -- Compute edit box rect when active
    local max_edit_w = math.max(24, readout_right - x)
    local edit_w = math.min(max_edit_w, math.max(54, UI.fonts.sm:getWidth((UI.num_edit_buf or "") .. "|") + 12))
    local edit_x = math.max(x, math.floor(readout_right - edit_w))
    local edit_y = math.floor(y)
    local edit_h = 16

    -- Clicking outside an active numeric edit box commits/closes it cleanly
    if is_editing and UI.pressed and not UI.in_rect(edit_x, edit_y, edit_w, edit_h) then
        close_numeric_edit(true)
        is_editing = false
        if UI.num_edit_committed and UI.num_edit_committed.id == id then
            local parsed = UI.num_edit_committed.value
            UI.num_edit_committed = nil
            if type(parsed) == "number" and parsed == parsed and parsed ~= math.huge and parsed ~= -math.huge then
                local nv = math.max(min_v, math.min(max_v, parsed))
                if opts.int then nv = math.floor(nv + 0.5) end
                value = nv
                changed = true
                num_committed = true
            end
        end
    end

    -- Hit regions (track strictly within [x, x+w] so external ◇/f buttons past x+w are NEVER overlapped)
    local val_id = id .. "_val"
    local val_hov = (not disabled) and (not kf_clicked and not drv_clicked) and (val_w > 0)
        and UI.in_rect(val_x, y, val_w, 16)
        and UI.active_id == nil and (UI.press_id == nil or UI.press_id == val_id)
    local track_hov = (not disabled) and (not kf_clicked and not drv_clicked) and (not val_hov)
        and (UI.in_rect(x, y + 16, w, math.max(1, h - 16)) or UI.in_rect(x, y, math.max(0, val_x - x), 16))
    local slider_hov = track_hov or val_hov
    local hovered = slider_hov and (UI.active_id == nil or UI.active_id == id)
    if hovered then
        UI.hot_id = id
        local tip = opts.tooltip or opts.help
        if tip and tip ~= "" then UI.set_tooltip(tip) end
    elseif disabled and UI.in_rect(x, y, w, h) and (opts.tooltip or opts.help) then
        UI.set_tooltip(opts.tooltip or opts.help)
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

    -- Value readout click (without dragging) -> enter inline numeric edit mode
    if is_editing or val_hov then
        UI.set_cursor("ibeam", 3)
    elseif track_hov or UI.active_id == id then
        UI.set_cursor("sizewe", UI.active_id == id and 6 or 2)
    end
    if val_hov and UI.pressed and not is_editing then
        UI.press_id = val_id
        UI._val_press_x = UI.mx
        UI._val_press_y = UI.my
    end
    if UI.press_id == val_id and UI.down then
        if math.abs(UI.mx - UI._val_press_x) > 4 or math.abs(UI.my - UI._val_press_y) > 4 then
            UI.press_id = nil
            UI.active_id = id
        end
    end
    if val_hov and UI.released and UI.press_id == val_id and not is_editing then
        UI.num_edit_id = id
        UI.num_edit_orig = value
        UI.num_edit_buf = plain_num_str(value, opts)
        UI._num_edit_bounds = { min_v = min_v, max_v = max_v, int = opts.int == true, step = opts.step }
        UI._num_edit_sel_all = true
        UI.focused_input_id = "__num_edit__"
        UI._visible_inputs["__num_edit__"] = true
        is_editing = true
    end

    -- Track / label press -> immediate drag (or double-click reset to default)
    if track_hov and hovered and UI.pressed then
        local now = love.timer.getTime()
        if opts.default ~= nil and UI.last_click_id == id and (now - UI.last_click_time) < 0.28 then
            local dv = math.max(min_v, math.min(max_v, opts.default))
            if opts.int then dv = math.floor(dv + 0.5) end
            if math.abs(dv - value) > 1e-6 then
                value = dv
                changed = true
            end
            UI.last_click_id = nil
        else
            UI.active_id = id
            UI.last_click_id = id
            UI.last_click_time = now
        end
    end

    -- Right-click resets slider to opts.default (UX-42)
    if hovered and UI.r_pressed and opts.default ~= nil and not disabled then
        local dv = math.max(min_v, math.min(max_v, opts.default))
        if opts.int then dv = math.floor(dv + 0.5) end
        if math.abs(dv - value) > 1e-6 then
            value = dv
            changed = true
        end
        if is_editing then
            close_numeric_edit(false)
            is_editing = false
        end
    end

    -- Hover + Up/Down arrow precision stepping (Shift = 0.1x fine, Ctrl = 10x coarse)
    if hovered and UI.active_id == nil and UI.focused_input_id == nil and UI.num_edit_id == nil and (UI._step_up or UI._step_down) then
        local dir = UI._step_up and 1 or -1
        UI._step_up = false
        UI._step_down = false
        local shift = love.keyboard and (love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift"))
        local ctrl = love.keyboard and (love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl"))
        local base_step = opts.int and 1 or ((max_v - min_v) * 0.01)
        local mul = ctrl and 10.0 or (shift and 0.1 or 1.0)
        local delta = base_step * mul * dir
        if opts.int then
            if math.abs(delta) < 1 then delta = dir end
            delta = (delta > 0) and math.floor(delta + 0.5) or math.ceil(delta - 0.5)
        end
        local nv = math.max(min_v, math.min(max_v, value + delta))
        if opts.int then nv = math.floor(nv + 0.5) end
        if math.abs(nv - value) > 1e-6 then
            value = nv
            changed = true
        end
    end

    -- Continuous drag scrub
    if (not disabled) and UI.active_id == id and UI.down then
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

    if QA_INTROSPECT then
        qa_record(id, label, "slider", math.floor(x), math.floor(y), math.floor(w), h, not disabled, value)
    end

    local active = (not disabled) and (hovered or UI.active_id == id or is_editing)

    -- Draw optional [eval] badge
    if eval_badge then
        UI.set_color(UI.theme.accent_bg)
        love.graphics.rectangle("fill", eval_badge.bx, eval_badge.by, eval_badge.bw, eval_badge.bh)
        UI.solid_rect_outline(eval_badge.bx, eval_badge.by, eval_badge.bw, eval_badge.bh, UI.theme.accent)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.kf_active)
        love.graphics.print(eval_badge.txt, eval_badge.bx + 4, eval_badge.by + 1)
    end

    -- Draw value readout or inline numeric edit box
    love.graphics.setFont(UI.fonts.sm)
    local now_t = love.timer and love.timer.getTime() or 0
    local is_flash = (UI._num_flash_id == id and now_t < (UI._num_edit_flash_until or 0))
    local readout_left_edge
    if is_editing then
        local buf_disp = (UI.num_edit_buf or "") .. "|"
        local max_edit_w = math.max(24, readout_right - x)
        edit_w = math.min(max_edit_w, math.max(54, UI.fonts.sm:getWidth(buf_disp) + 12))
        edit_x = math.max(x, math.floor(readout_right - edit_w))
        UI.set_color(UI.theme.surface_active)
        love.graphics.rectangle("fill", edit_x, edit_y, edit_w, edit_h)
        if UI._num_edit_sel_all and (UI.num_edit_buf or "") ~= "" then
            local bw_sel = math.min(edit_w - 8, UI.fonts.sm:getWidth(UI.num_edit_buf))
            UI.set_color(UI.theme.accent or UI.theme.border_solid, 0.28)
            love.graphics.rectangle("fill", edit_x + 4, edit_y + 2, bw_sel, edit_h - 4)
        end
        UI.solid_rect_outline(edit_x, edit_y, edit_w, edit_h, UI.theme.accent or UI.theme.border_solid)
        UI.set_color(UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.sm, buf_disp, math.max(0, edit_w - 6)), edit_x + 4, edit_y + 1)
        readout_left_edge = edit_x
    else
        val_str = UI.truncate(UI.fonts.sm, string.format(fmt, value) .. (opts.suffix or ""), math.max(0, readout_right - x))
        vw = UI.fonts.sm:getWidth(val_str)
        if is_flash then
            UI.set_color(UI.theme.danger_bg)
            love.graphics.rectangle("fill", math.floor(readout_right - vw - 4), math.floor(y + 1), vw + 6, 15)
            UI.solid_rect_outline(math.floor(readout_right - vw - 4), math.floor(y + 1), vw + 6, 15, UI.theme.danger)
            UI.set_color(UI.theme.danger)
        else
            if val_hov and not disabled then
                UI.set_color(UI.theme.surface_hi)
                love.graphics.rectangle("fill", math.floor(readout_right - vw - 3), math.floor(y + 1), vw + 5, 15)
            end
            UI.set_color(disabled and UI.theme.text_muted or ((opts.kf_state == "key" or opts.kf_state == "track") and UI.theme.kf_active or (active and UI.theme.text or UI.theme.text_dim)))
        end
        love.graphics.print(val_str, math.floor(readout_right - vw), math.floor(y + 2))
        readout_left_edge = readout_right - vw
    end

    local max_lbl_w = (readout_left_edge - 6) - x
    UI.set_color(disabled and UI.theme.text_muted or (active and UI.theme.text or UI.theme.text_dim))
    if label and label ~= "" and max_lbl_w > 12 then
        love.graphics.print(UI.truncate(UI.fonts.sm, label, max_lbl_w), math.floor(x), math.floor(y + 2))
    end

    UI.set_color(active and UI.theme.track_hi or UI.theme.track_dim)
    love.graphics.rectangle("fill", math.floor(x), track_y, math.floor(w), 1)

    if type(opts.eval_value) == "number" then
        local enorm = val_to_norm(opts.eval_value)
        local etx = math.floor(x + enorm * (w - 1))
        UI.set_color(UI.theme.accent or UI.theme.kf_active)
        love.graphics.rectangle("fill", etx, track_y - 3, 2, 7)
    end

    local norm = val_to_norm(value)
    local tx = math.floor(x + norm * (w - 1))
    UI.set_color(disabled and UI.theme.text_muted or ((opts.kf_state == "key") and UI.theme.kf_active or (active and UI.theme.track_hi or UI.theme.text_dim)))
    love.graphics.rectangle("fill", tx, track_y - 5, active and 2 or 1, 11)

    return value, changed, h, kf_clicked, drv_clicked, num_committed
end

function UI.switcher(id, label, options, current_val, x, y, w, opts)
    opts = opts or {}
    local f = UI.fonts.sm
    love.graphics.setFont(f)
    local changed = false
    local out = current_val
    local orig_y = y
    local top_pad = 0

    if label and label ~= "" then
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(UI.truncate(f, label, math.max(0, w)), math.floor(x), math.floor(y + 2))
        y = y + 18
        top_pad = 18
    end

    local cx = x
    local cy = y + 2
    local line_h = 20
    local rows = 1
    local any_hov = false
    for i, opt in ipairs(options) do
        local disp = UI.truncate(f, tostring(opt.label or ""), math.max(0, w))
        local tw = f:getWidth(disp)
        if cx > x and (cx + tw) > (x + w) then
            cx = x
            cy = cy + line_h
            rows = rows + 1
        end
        local active = (opt.value == current_val)
        local opt_id = id .. "_" .. i
        local hov = UI.in_rect(cx - 2, cy - 2, tw + 4, line_h) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == opt_id)
        if hov then
            any_hov = true
            UI.hot_id = opt_id
            if opt.tooltip or opts.tooltip or opts.help then
                UI.set_tooltip(opt.tooltip or opts.tooltip or opts.help)
            end
        end
        if hov and UI.pressed then
            UI.press_id = opt_id
        end
        if hov and UI.released and UI.press_id == opt_id and not active then
            out = opt.value
            changed = true
        end
        local is_down = (UI.press_id == opt_id and hov)
        UI.set_color((active or hov or is_down) and UI.theme.text or UI.theme.text_muted)
        love.graphics.print(disp, math.floor(cx), math.floor(cy) + (is_down and 1 or 0))
        if active or hov then
            love.graphics.rectangle("fill", math.floor(cx), math.floor(cy + f:getHeight() + 1), tw, 1)
        end
        cx = cx + tw + 11
    end

    local total_h = top_pad + rows * line_h + 8
    if (not any_hov) and UI.in_rect(x, orig_y, w, total_h) and (opts.tooltip or opts.help) then
        UI.set_tooltip(opts.tooltip or opts.help)
    end
    if QA_INTROSPECT then
        qa_record(id, label or "", "switcher", math.floor(x), math.floor(orig_y), math.floor(w), total_h, true, out)
    end
    return out, changed, total_h
end

-- Compact single-row dropdown selector (cycles options on click-on-release; supports QA introspection)
function UI.dropdown(id, label, options, current_val, x, y, w, opts)
    opts = opts or {}
    local disabled = opts.disabled == true
    local h = opts.h or (UI.compact_spacing and 24 or 28)
    local orig_y = y
    local top_pad = 0
    local f = opts.font or UI.fonts.xs
    if label and label ~= "" then
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(disabled and UI.theme.text_muted or UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.sm, label, math.max(0, w)), math.floor(x), math.floor(y + 1))
        y = y + 18
        top_pad = 18
    end
    local rx, ry, rw, rh = math.floor(x), math.floor(y), math.floor(w), math.floor(h)
    local cur_idx, cur_lbl = 1, tostring(current_val or "")
    for i, opt in ipairs(options or {}) do
        local ov = type(opt) == "table" and opt.value or opt
        local ol = type(opt) == "table" and (opt.label or tostring(ov)) or tostring(opt)
        if ov == current_val then cur_idx = i; cur_lbl = ol; break end
    end
    local in_box = UI.in_rect(rx, ry, rw, rh)
    local hov = (not disabled) and in_box and UI.active_id == nil and (UI.press_id == nil or UI.press_id == id)
    if hov then
        UI.hot_id = id
        if opts.tooltip or opts.help then UI.set_tooltip(opts.tooltip or opts.help) end
    elseif disabled and in_box and (opts.tooltip or opts.help) then
        UI.set_tooltip(opts.tooltip or opts.help)
    end
    local out = current_val
    local changed = false
    if hov and UI.pressed then
        UI.press_id = id
    end
    if (not disabled) and UI.released and UI.press_id == id and hov and options and #options > 0 then
        local nxt = (cur_idx % #options) + 1
        local opt = options[nxt]
        out = type(opt) == "table" and opt.value or opt
        cur_lbl = type(opt) == "table" and (opt.label or tostring(out)) or tostring(opt)
        changed = (out ~= current_val)
    end
    local is_down = (not disabled) and (UI.press_id == id) and hov
    UI.set_color(is_down and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
    love.graphics.rectangle("fill", rx, ry, rw, rh)
    if hov or is_down then UI.solid_rect_outline(rx, ry, rw, rh, UI.theme.border_solid) else UI.dotted_rect(rx, ry, rw, rh) end
    love.graphics.setFont(f)
    UI.set_color(disabled and UI.theme.text_muted or UI.theme.text)
    local ty = math.floor(ry + (rh - f:getHeight()) * 0.5)
    love.graphics.print(UI.truncate(f, cur_lbl, math.max(0, rw - 24)), rx + 7, ty)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print("v", rx + rw - 14, ty)
    local total_h = top_pad + rh + 4
    if QA_INTROSPECT then
        qa_record(id, label or cur_lbl, "dropdown", rx, math.floor(orig_y), rw, total_h, not disabled, out)
    end
    return out, changed, total_h
end

-- Clean expandable vertical select list (bordered header + scrollable full-width option rows)
UI._open_select_id = nil
UI._select_scroll = {}
function UI.select_list(id, label, options, current_val, x, y, w, opts)
    opts = opts or {}
    local disabled = opts.disabled == true
    local h = opts.h or (UI.compact_spacing and 24 or 26)
    local row_h = opts.row_h or 23
    local max_list_h = opts.max_h or 240
    local orig_y = y
    local top_pad = 0
    local f = opts.font or UI.fonts.xs
    if label and label ~= "" then
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(disabled and UI.theme.text_muted or UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.sm, label, math.max(0, w)), math.floor(x), math.floor(y + 1))
        y = y + 18
        top_pad = 18
    end
    local rx, ry, rw, rh = math.floor(x), math.floor(y), math.floor(w), math.floor(h)
    local cur_lbl = tostring(current_val or "")
    local cur_idx = 1
    for i, opt in ipairs(options or {}) do
        local ov = type(opt) == "table" and opt.value or opt
        local ol = type(opt) == "table" and (opt.label or tostring(ov)) or tostring(opt)
        if ov == current_val then cur_lbl = ol; cur_idx = i; break end
    end
    local is_open = (not disabled) and (UI._open_select_id == id)
    if UI._esc_pressed and is_open then
        UI._open_select_id = nil
        is_open = false
    end

    local in_hdr = UI.in_rect(rx, ry, rw, rh)
    local hov_hdr = (not disabled) and in_hdr and UI.active_id == nil and (UI.press_id == nil or UI.press_id == id)
    if hov_hdr then
        UI.hot_id = id
        UI.set_cursor("hand", 2)
        if opts.tooltip or opts.help then UI.set_tooltip(opts.tooltip or opts.help) end
    end
    if hov_hdr and UI.pressed then UI.press_id = id end
    if (not disabled) and UI.released and UI.press_id == id and hov_hdr then
        UI._open_select_id = is_open and nil or id
        is_open = (UI._open_select_id == id)
        if is_open and options and #options > 0 then
            local content_h = #options * row_h + 2
            local view_h = math.min(content_h, max_list_h)
            local max_sc = math.max(0, content_h - view_h)
            local target_y = (cur_idx - 1) * row_h - math.floor((view_h - row_h) * 0.5)
            UI._select_scroll[id] = math.max(0, math.min(max_sc, target_y))
        end
    end

    UI.set_color(is_open and UI.theme.surface_active or (hov_hdr and UI.theme.surface_hi or UI.theme.surface))
    love.graphics.rectangle("fill", rx, ry, rw, rh)
    if is_open or hov_hdr then
        UI.solid_rect_outline(rx, ry, rw, rh, is_open and (UI.theme.accent or UI.theme.border_solid) or UI.theme.border_solid)
    else
        UI.dotted_rect(rx, ry, rw, rh)
    end
    love.graphics.setFont(f)
    UI.set_color(disabled and UI.theme.text_muted or UI.theme.text)
    local ty = math.floor(ry + (rh - f:getHeight()) * 0.5)
    love.graphics.print(UI.truncate(f, cur_lbl, math.max(0, rw - 24)), rx + 8, ty)
    UI.set_color(is_open and (UI.theme.accent or UI.theme.text) or UI.theme.text_dim)
    love.graphics.print(is_open and "^" or "v", rx + rw - 14, ty)

    local out = current_val
    local changed = false
    local list_h = 0
    if is_open and options and #options > 0 then
        UI._select_drawn_this_frame = true
        local ly = ry + rh + 2
        local content_h = #options * row_h + 2
        local view_h = math.min(content_h, max_list_h)
        local max_scroll = math.max(0, content_h - view_h)
        local scroll = math.max(0, math.min(max_scroll, UI._select_scroll[id] or 0))
        UI._select_scroll[id] = scroll

        local in_list = UI.in_rect(rx, ly, rw, view_h)
        if in_hdr or in_list then
            UI._select_hit_this_frame = true
        end

        -- High-priority scroll region (z = 220) so wheel scrolls the dropdown instead of the outer sidebar!
        local srx, sry, srw, srh = rx, ly, rw, view_h
        if UI.clip_rect then
            local nx = math.max(UI.clip_rect.x, srx)
            local ny = math.max(UI.clip_rect.y, sry)
            local nr = math.min(UI.clip_rect.x + UI.clip_rect.w, srx + srw)
            local nb = math.min(UI.clip_rect.y + UI.clip_rect.h, sry + srh)
            srx, sry, srw, srh = nx, ny, math.max(0, nr - nx), math.max(0, nb - ny)
        end
        if srw > 0 and srh > 0 then
            UI.register_scroll_region("select_list_" .. tostring(id), srx, sry, srw, srh, 220, function(wdy)
                local cur = UI._select_scroll[id] or 0
                UI._select_scroll[id] = math.max(0, math.min(max_scroll, cur - wdy * (row_h * 2)))
                return true
            end)
        end

        UI.set_color(UI.theme.bg)
        love.graphics.rectangle("fill", rx, ly, rw, view_h)
        UI.solid_rect_outline(rx, ly, rw, view_h, UI.theme.border_solid)

        local sb_pad = (max_scroll > 1) and 8 or 0
        local row_w = math.max(1, rw - 2 - sb_pad)
        local in_rows = UI.in_rect(rx + 1, ly + 1, row_w, math.max(0, view_h - 2))

        UI.push_clip(rx + 1, ly + 1, math.max(0, rw - 2), math.max(0, view_h - 2))
        for i, opt in ipairs(options) do
            local oy = math.floor(ly + 1 + (i - 1) * row_h - scroll)
            if oy + row_h >= ly and oy <= ly + view_h then
                local ov = type(opt) == "table" and opt.value or opt
                local ol = type(opt) == "table" and (opt.label or tostring(ov)) or tostring(opt)
                local sub = type(opt) == "table" and opt.sub or nil
                local oid = id .. "_opt_" .. tostring(i)
                local is_act = (ov == current_val)
                local ohov = in_rows and UI.in_rect(rx + 1, oy, row_w, row_h) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == oid)
                if ohov then
                    UI.hot_id = oid
                    UI.set_cursor("hand", 3)
                end
                if ohov and UI.pressed then UI.press_id = oid end
                if ohov and UI.released and UI.press_id == oid then
                    if ov ~= current_val then
                        out = ov
                        changed = true
                    end
                    UI._open_select_id = nil
                end
                if is_act then
                    UI.set_color(UI.theme.surface_active)
                    love.graphics.rectangle("fill", rx + 1, oy, row_w, row_h)
                elseif ohov then
                    UI.set_color(UI.theme.surface_hi)
                    love.graphics.rectangle("fill", rx + 1, oy, row_w, row_h)
                end
                local rty = math.floor(oy + (row_h - f:getHeight()) * 0.5)
                local prefix = is_act and "[*] " or "    "
                UI.set_color(is_act and (UI.theme.accent or UI.theme.text) or UI.theme.text)
                local sub_disp = (sub and sub ~= "" and row_w >= 120) and UI.truncate(f, sub, math.max(0, math.floor(row_w * 0.42))) or nil
                local sub_w = (sub_disp and sub_disp ~= "") and (f:getWidth(sub_disp) + 10) or 0
                love.graphics.print(UI.truncate(f, prefix .. ol, math.max(0, row_w - 12 - sub_w)), rx + 6, rty)
                if sub_disp and sub_disp ~= "" then
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.print(sub_disp, rx + 1 + row_w - f:getWidth(sub_disp) - 6, rty)
                end
            end
        end
        UI.pop_clip()

        if max_scroll > 1 then
            local ns, sb_chg = UI.draw_scrollbar(id .. "_sb", rx, ly, rw, view_h, scroll, content_h)
            if sb_chg then
                UI._select_scroll[id] = ns
            end
        end

        list_h = view_h + 2
    end
    local total_h = top_pad + rh + list_h + 4
    if QA_INTROSPECT then
        qa_record(id, label or cur_lbl, "select_list", rx, math.floor(orig_y), rw, total_h, not disabled, out)
    end
    return out, changed, total_h
end

function UI.group_header(id, title, expanded, x, y, w)
    local h = UI.compact_spacing and 20 or 24
    local hovered = UI.in_rect(x, y, w, h) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == id)
    if hovered then UI.hot_id = id end
    if hovered and UI.pressed then
        UI.press_id = id
    end
    if hovered and UI.released and UI.press_id == id then
        expanded = not expanded
    end

    local line_y = math.floor(y + h * 0.5)
    UI.dotted_hline(x, line_y, w, hovered and UI.theme.border_solid or UI.theme.border_dotted)

    love.graphics.setFont(UI.fonts.sm)
    local f = UI.fonts.sm
    local btn = expanded and "[-]" or "[+]"
    local bw = f:getWidth(btn)
    local up = UI.truncate(f, tostring(title or ""):upper(), math.max(0, w - bw - 12))
    local tw = f:getWidth(up)
    local ty = math.floor(y + (h - f:getHeight()) * 0.5)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", math.floor(x), ty - 1, tw + 6, f:getHeight() + 2)
    UI.set_color(hovered and UI.theme.text or UI.theme.text_dim)
    love.graphics.print(up, math.floor(x), ty)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", math.floor(x + w - bw - 4), ty - 1, bw + 6, f:getHeight() + 2)
    UI.set_color(hovered and UI.theme.text or UI.theme.text_dim)
    love.graphics.print(btn, math.floor(x + w - bw), ty)

    return expanded, h + 4
end

function UI.color_swatch(id, rgb, x, y, w, h, selected, opts)
    opts = opts or {}
    x, y, w, h = math.floor(x), math.floor(y), math.floor(w), math.floor(h)
    local hovered = UI.in_rect(x, y, w, h) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == id)
    if hovered then
        UI.hot_id = id
        UI.set_cursor("hand", 2)
        if opts.tooltip or opts.help then UI.set_tooltip(opts.tooltip or opts.help) end
    end
    if hovered and UI.pressed then
        UI.press_id = id
    end
    local clicked = hovered and UI.released and UI.press_id == id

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

local function utf8_offsets(str)
    local offs = { 0 }
    local ends = utf8_char_ends(str)
    for i = 1, #ends do
        offs[#offs + 1] = ends[i]
    end
    return offs
end

local function utf8_clamp_pos(str, pos)
    local len = #str
    pos = math.max(0, math.min(len, tonumber(pos) or len))
    if pos == 0 or pos == len then return pos end
    local offs = utf8_offsets(str)
    local best = 0
    for i = 1, #offs do
        if offs[i] <= pos then
            best = offs[i]
        else
            break
        end
    end
    return best
end

local function utf8_prev_pos(str, pos)
    pos = utf8_clamp_pos(str, pos)
    if pos <= 0 then return 0 end
    local i = pos
    while i > 1 do
        local b = str:byte(i)
        if b < 0x80 or b >= 0xC0 then break end
        i = i - 1
    end
    return i - 1
end

local function utf8_next_pos(str, pos)
    local len = #str
    pos = utf8_clamp_pos(str, pos)
    if pos >= len then return len end
    local b = str:byte(pos + 1)
    local step = (b < 0x80) and 1 or ((b < 0xE0) and 2 or ((b < 0xF0) and 3 or 4))
    return math.min(len, pos + step)
end

local function get_text_meta(id, text)
    local m = UI.text_meta[id]
    if not m then
        m = { caret = #text, sel = nil, scroll_x = 0 }
        UI.text_meta[id] = m
    end
    m.caret = utf8_clamp_pos(text, m.caret)
    if m.sel ~= nil then
        m.sel = utf8_clamp_pos(text, m.sel)
        if m.sel == m.caret then m.sel = nil end
    end
    m.scroll_x = m.scroll_x or 0
    return m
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

function UI.button_width(label, font, pad)
    local f = font or UI.fonts.xs
    return math.ceil(f:getWidth(tostring(label or ""))) + (pad or 14)
end

-- Pick the first full, untruncated candidate label that fits inside `max_w` (never adds ellipsis to UI actions)
function UI.fit_label(font, max_w, ...)
    local f = font or UI.fonts.xs
    local n = select("#", ...)
    local last = ""
    for i = 1, n do
        local cand = tostring(select(i, ...) or "")
        last = cand
        if f:getWidth(cand) <= max_w then
            return cand
        end
    end
    return last
end

function UI.truncate(font, str, max_w)
    str = tostring(str or "")
    if str == "" or max_w <= 0 then return "" end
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

-- UX-44: Real UTF-8-aware text input editing (caret, selection, clipboard, Home/End, Delete)
function UI.text_edit_insert(id, text, insert_str)
    text = tostring(text or "")
    insert_str = tostring(insert_str or ""):gsub("[\r\n]+", " ")
    local m = get_text_meta(id, text)
    local lo, hi = m.caret, m.caret
    if m.sel ~= nil and m.sel ~= m.caret then
        lo, hi = math.min(m.caret, m.sel), math.max(m.caret, m.sel)
    end
    local new_text = text:sub(1, lo) .. insert_str .. text:sub(hi + 1)
    m.caret = lo + #insert_str
    m.sel = nil
    return new_text
end

-- Returns: new_text, handled, submitted, cancelled
function UI.text_edit_key(id, text, key)
    text = tostring(text or "")
    local m = get_text_meta(id, text)
    local ctrl = love.keyboard and (love.keyboard.isDown("lctrl") or love.keyboard.isDown("rctrl") or love.keyboard.isDown("lgui") or love.keyboard.isDown("rgui"))
    local shift = love.keyboard and (love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift"))
    local has_sel = (m.sel ~= nil and m.sel ~= m.caret)
    local sel_lo = has_sel and math.min(m.caret, m.sel) or m.caret
    local sel_hi = has_sel and math.max(m.caret, m.sel) or m.caret

    if key == "return" or key == "kpenter" then
        return text, true, true, false
    elseif key == "escape" then
        m.sel = nil
        if UI.focused_input_id == id then UI.focused_input_id = nil end
        return text, true, false, true
    elseif ctrl and key == "a" then
        m.sel = (#text > 0) and 0 or nil
        m.caret = #text
        return text, true, false, false
    elseif ctrl and key == "c" then
        local clip = has_sel and text:sub(sel_lo + 1, sel_hi) or text
        if love.system and love.system.setClipboardText then
            pcall(love.system.setClipboardText, clip)
        end
        return text, true, false, false
    elseif ctrl and key == "x" then
        local clip = has_sel and text:sub(sel_lo + 1, sel_hi) or text
        if love.system and love.system.setClipboardText then
            pcall(love.system.setClipboardText, clip)
        end
        if has_sel then
            text = text:sub(1, sel_lo) .. text:sub(sel_hi + 1)
            m.caret = sel_lo
            m.sel = nil
        else
            text = ""
            m.caret = 0
            m.sel = nil
        end
        return text, true, false, false
    elseif ctrl and key == "v" then
        local ok, clip = pcall(function() return love.system and love.system.getClipboardText and love.system.getClipboardText() or "" end)
        if ok and type(clip) == "string" and clip ~= "" then
            text = UI.text_edit_insert(id, text, clip)
        end
        return text, true, false, false
    elseif key == "left" then
        if shift then
            if not m.sel then m.sel = m.caret end
            m.caret = utf8_prev_pos(text, m.caret)
            if m.sel == m.caret then m.sel = nil end
        else
            if has_sel then
                m.caret = sel_lo
                m.sel = nil
            else
                m.caret = utf8_prev_pos(text, m.caret)
            end
        end
        return text, true, false, false
    elseif key == "right" then
        if shift then
            if not m.sel then m.sel = m.caret end
            m.caret = utf8_next_pos(text, m.caret)
            if m.sel == m.caret then m.sel = nil end
        else
            if has_sel then
                m.caret = sel_hi
                m.sel = nil
            else
                m.caret = utf8_next_pos(text, m.caret)
            end
        end
        return text, true, false, false
    elseif key == "home" then
        if shift then
            if not m.sel then m.sel = m.caret end
            m.caret = 0
            if m.sel == m.caret then m.sel = nil end
        else
            m.caret = 0
            m.sel = nil
        end
        return text, true, false, false
    elseif key == "end" then
        if shift then
            if not m.sel then m.sel = m.caret end
            m.caret = #text
            if m.sel == m.caret then m.sel = nil end
        else
            m.caret = #text
            m.sel = nil
        end
        return text, true, false, false
    elseif key == "backspace" then
        if has_sel then
            text = text:sub(1, sel_lo) .. text:sub(sel_hi + 1)
            m.caret = sel_lo
            m.sel = nil
        elseif m.caret > 0 then
            local prev = utf8_prev_pos(text, m.caret)
            text = text:sub(1, prev) .. text:sub(m.caret + 1)
            m.caret = prev
        end
        return text, true, false, false
    elseif key == "delete" then
        if has_sel then
            text = text:sub(1, sel_lo) .. text:sub(sel_hi + 1)
            m.caret = sel_lo
            m.sel = nil
        elseif m.caret < #text then
            local nxt = utf8_next_pos(text, m.caret)
            text = text:sub(1, m.caret) .. text:sub(nxt + 1)
        end
        return text, true, false, false
    end
    return text, false, false, false
end

-- Single-line text input box with caret positioning, selection highlight, optional [×] clear button,
-- and automatic visibility tracking for hidden-focus pruning (UX-44 / UX-45).
-- Returns: focused, cleared, clicked
function UI.text_box(id, value, placeholder, x, y, w, h, opts)
    opts = opts or {}
    x, y, w, h = math.floor(x), math.floor(y), math.floor(w), math.floor(h)
    local text = tostring(value or "")
    UI._visible_inputs[id] = true
    local m = get_text_meta(id, text)

    local f = opts.font or UI.fonts.sm
    love.graphics.setFont(f)

    local show_clear = (text ~= "" and opts.clearable ~= false and w >= 54)
    local clr_w = show_clear and 20 or 0
    local clr_x = x + w - clr_w
    local clr_id = id .. "_clr"
    local clr_hov = show_clear and UI.in_rect(clr_x, y, clr_w, h) and UI.active_id == nil and (UI.press_id == nil or UI.press_id == clr_id)
    local cleared = false
    if clr_hov then
        UI.hot_id = clr_id
        UI.set_tooltip("Clear")
    end
    if clr_hov and UI.pressed then
        UI.press_id = clr_id
        UI._text_box_clicked = true
    end
    if clr_hov and UI.released and UI.press_id == clr_id then
        cleared = true
        text = ""
        m.caret = 0
        m.sel = nil
        m.scroll_x = 0
        if type(opts.on_change) == "function" then
            opts.on_change("")
        end
    end

    local text_x = x + 7
    local inner_w = math.max(8, w - 14 - clr_w)
    local caret_px = f:getWidth(text:sub(1, m.caret))
    if f:getWidth(text) <= inner_w then
        m.scroll_x = 0
    else
        if caret_px - m.scroll_x > inner_w - 2 then
            m.scroll_x = caret_px - inner_w + 2
        elseif caret_px - m.scroll_x < 0 then
            m.scroll_x = caret_px
        end
    end

    local hovered = (not clr_hov) and UI.in_rect(x, y, w - clr_w, h) and UI.active_id == nil
    if hovered then
        UI.hot_id = id
        UI.set_cursor("ibeam", 3)
        if opts.tooltip or opts.help then UI.set_tooltip(opts.tooltip or opts.help) end
    end
    local clicked = false
    if hovered and UI.pressed then
        UI.focused_input_id = id
        UI._text_box_clicked = true
        clicked = true
        -- Position caret at nearest UTF-8 boundary to click x
        local target_px = UI.mx - text_x + (m.scroll_x or 0)
        local offs = utf8_offsets(text)
        local best_off = 0
        local best_dist = math.abs(target_px)
        for i = 2, #offs do
            local off = offs[i]
            local pw = f:getWidth(text:sub(1, off))
            local d = math.abs(target_px - pw)
            if d <= best_dist then
                best_dist = d
                best_off = off
            else
                break
            end
        end
        local shift = love.keyboard and (love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift"))
        if shift then
            if not m.sel then m.sel = m.caret end
            m.caret = best_off
            if m.sel == m.caret then m.sel = nil end
        else
            m.caret = best_off
            m.sel = nil
        end
        caret_px = f:getWidth(text:sub(1, m.caret))
    end

    local focused = (UI.focused_input_id == id)
    UI.set_color(focused and UI.theme.surface_hi or UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, h)
    if focused then
        UI.solid_rect_outline(x, y, w, h, UI.theme.accent or UI.theme.border_solid)
    elseif hovered or clr_hov then
        UI.solid_rect_outline(x, y, w, h, UI.theme.border_solid)
    else
        UI.dotted_rect(x, y, w, h)
    end

    local ty = math.floor(y + (h - f:getHeight()) * 0.5)
    UI.push_clip(x + 4, y + 1, math.max(1, w - 8 - clr_w), math.max(1, h - 2))
    if text == "" then
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(tostring(placeholder or ""), text_x, ty)
    else
        if focused and m.sel ~= nil and m.sel ~= m.caret then
            local sel_lo = math.min(m.caret, m.sel)
            local sel_hi = math.max(m.caret, m.sel)
            local sx1 = text_x + f:getWidth(text:sub(1, sel_lo)) - m.scroll_x
            local sx2 = text_x + f:getWidth(text:sub(1, sel_hi)) - m.scroll_x
            UI.set_color(UI.theme.accent or UI.theme.border_solid, 0.30)
            love.graphics.rectangle("fill", math.floor(sx1), ty - 1, math.max(2, math.floor(sx2 - sx1 + 0.5)), f:getHeight() + 2)
        end
        UI.set_color(UI.theme.text)
        love.graphics.print(text, math.floor(text_x - m.scroll_x), ty)
    end
    if focused then
        local show_caret = UI.reduce_motion or (math.floor(love.timer.getTime() * 2.4) % 2 == 0)
        if show_caret then
            local cx = math.floor(text_x + caret_px - m.scroll_x)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.rectangle("fill", cx, ty - 1, 2, f:getHeight() + 2)
        end
    end
    UI.pop_clip()

    if show_clear then
        local c_down = (UI.press_id == clr_id and clr_hov)
        if clr_hov then
            UI.set_color(c_down and UI.theme.surface_active or UI.theme.surface_hi)
            love.graphics.rectangle("fill", clr_x, y + 1, clr_w - 1, h - 2)
        end
        love.graphics.setFont(UI.fonts.xs)
        local xw = UI.fonts.xs:getWidth("×")
        UI.set_color(clr_hov and UI.theme.text or UI.theme.text_muted)
        love.graphics.print("×", math.floor(clr_x + (clr_w - xw) * 0.5), math.floor(y + (h - UI.fonts.xs:getHeight()) * 0.5))
    end

    if QA_INTROSPECT then
        qa_record(id, placeholder or "", "text_box", x, y, w, h, true, text)
    end
    return focused, cleared, clicked
end

-- FU-08 / FU-T21: Copyable Readable Modal Error Dialog
function UI.show_error_dialog(title, message, opts)
    opts = opts or {}
    UI.error_modal = {
        title = tostring(title or "Error"),
        message = tostring(message or "An unexpected error occurred."),
        retry_action = opts.retry_action,
        retry_payload = opts.retry_payload,
        scroll = 0,
        copied_until = 0,
    }
end

function UI.is_error_modal_open()
    return UI.error_modal ~= nil
end

function UI.dismiss_error_dialog()
    UI.error_modal = nil
end

function UI.handle_error_dialog_key(key)
    if not UI.error_modal then return false end
    if key == "escape" then
        UI.error_modal = nil
        return true
    end
    return true
end

function UI.draw_error_dialog(W, H, dispatch)
    local m = UI.error_modal
    if not m then return false end

    if UI._esc_pressed then
        UI.error_modal = nil
        return true
    end

    -- Full-screen dim backdrop & scroll blocker
    love.graphics.setColor(0, 0, 0, 0.70)
    love.graphics.rectangle("fill", 0, 0, W, H)
    UI.register_scroll_region("err_modal_backdrop", 0, 0, W, H, 999, function() return true end)

    local mw = math.min(580, math.max(300, W - 40))
    local bw = mw - 24
    local f_body = UI.fonts.sm
    love.graphics.setFont(f_body)
    local wrap_w = math.max(80, bw - 24)
    local _, wrapped = f_body:getWrap(m.message, wrap_w)
    local line_h = f_body:getHeight() + 3
    local content_h = math.max(1, #wrapped) * line_h + 12

    local hdr_h = 34
    local ftr_h = 44
    local max_body_h = math.max(110, H - 170)
    local body_h = math.min(max_body_h, math.max(88, content_h + 8))
    local mh = hdr_h + body_h + ftr_h + 16
    local mx = math.floor((W - mw) * 0.5)
    local my = math.floor((H - mh) * 0.5)

    -- Modal container
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", mx, my, mw, mh)
    UI.solid_rect_outline(mx, my, mw, mh, UI.theme.danger)

    -- Header bar
    UI.set_color(UI.theme.danger_bg)
    love.graphics.rectangle("fill", mx + 1, my + 1, mw - 2, hdr_h - 1)
    UI.dotted_hline(mx + 1, my + hdr_h, mw - 2, UI.theme.danger)
    local f_hdr = UI.fonts.md
    love.graphics.setFont(f_hdr)
    UI.set_color(UI.theme.danger)
    love.graphics.print(UI.truncate(f_hdr, "[!] " .. m.title, mw - 24), mx + 12, math.floor(my + (hdr_h - f_hdr:getHeight()) * 0.5))

    -- Scrollable monospace message box
    local bx = mx + 12
    local by = my + hdr_h + 8
    local bh = body_h
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", bx, by, bw, bh)
    UI.dotted_rect(bx, by, bw, bh, UI.theme.border_dotted)

    local max_scroll = math.max(0, content_h - bh)
    m.scroll = math.max(0, math.min(max_scroll, m.scroll or 0))
    UI.register_scroll_region("err_modal_body", bx, by, bw, bh, 1000, function(dy)
        if max_scroll > 0 then
            m.scroll = math.max(0, math.min(max_scroll, (m.scroll or 0) - dy * 36))
        end
        return true
    end)

    UI.push_clip(bx + 6, by + 4, math.max(1, bw - 20), math.max(1, bh - 8))
    love.graphics.setFont(f_body)
    UI.set_color(UI.theme.text)
    local ly = math.floor(by + 6 - m.scroll)
    for i = 1, #wrapped do
        if ly + line_h >= by and ly <= by + bh then
            love.graphics.print(wrapped[i], bx + 8, ly)
        end
        ly = ly + line_h
    end
    UI.pop_clip()

    local ns, _ = UI.draw_scrollbar("err_modal_sb", bx, by, bw, bh, m.scroll, content_h)
    m.scroll = ns

    -- Footer buttons
    local fy = my + mh - ftr_h + 8
    local bh_btn = 28
    local now_t = love.timer and love.timer.getTime() or 0
    local copy_lbl = (now_t < (m.copied_until or 0)) and "Copied!" or "Copy Error"
    local copy_w, ret_w, dis_w = 118, 96, 104
    local btn_gap = 8
    if mw < 360 then
        local inner_w = math.max(120, mw - 24)
        btn_gap = 6
        if m.retry_action then
            local usable = inner_w - btn_gap * 2
            copy_w = math.floor(usable * 0.37)
            ret_w = math.floor(usable * 0.30)
            dis_w = usable - copy_w - ret_w
        else
            local usable = inner_w - btn_gap
            copy_w = math.min(118, math.floor(usable * 0.52))
            dis_w = math.min(104, usable - copy_w)
        end
    end

    if UI.button("err_modal_copy", copy_lbl, mx + 12, fy, copy_w, bh_btn, { align = "center", tooltip = "Copy full error text to clipboard" }) then
        if love.system and love.system.setClipboardText then
            pcall(love.system.setClipboardText, m.title .. "\n\n" .. m.message)
        end
        m.copied_until = now_t + 1.5
    end

    local dis_x = mx + mw - dis_w - 12
    if UI.button("err_modal_dismiss", "Dismiss", dis_x, fy, dis_w, bh_btn, { primary = true, align = "center", tooltip = "Close dialog (Esc)" }) then
        UI.error_modal = nil
        return true
    end

    if m.retry_action then
        local ret_x = dis_x - ret_w - btn_gap
        if UI.button("err_modal_retry", "Retry", ret_x, fy, ret_w, bh_btn, { align = "center", tooltip = "Retry the failed operation" }) then
            local act, pay = m.retry_action, m.retry_payload
            UI.error_modal = nil
            if type(dispatch) == "function" then
                dispatch(act, pay)
            end
            return true
        end
    end

    return true
end

-- Shared preference-aware studio transparency checkerboard (used by Image, Video & Source viewports)
UI._checker_cache = {}
function UI.draw_checkerboard(x, y, w, h, prefs)
    if w <= 0 or h <= 0 then return end
    local vp = prefs and prefs.viewer
    local sz_key = (vp and vp.checker_size) or "medium"
    local st_key = (vp and vp.checker_style) or "dark"
    local half = (sz_key == "small" and 6) or (sz_key == "large" and 16) or 10
    local tile = half * 2
    local key = st_key .. "_" .. tostring(half)
    local entry = UI._checker_cache[key]
    if not entry then
        local c1, c2
        if st_key == "light" then
            c1 = { 0.86, 0.86, 0.88 }
            c2 = { 0.72, 0.72, 0.75 }
        elseif st_key == "black" then
            c1 = { 0.08, 0.085, 0.10 }
            c2 = { 0.13, 0.135, 0.155 }
        else
            -- Crisp neutral studio checkerboard clearly distinguishable from black artwork
            c1 = { 0.22, 0.23, 0.25 }
            c2 = { 0.31, 0.32, 0.35 }
        end
        local data = love.image.newImageData(tile, tile)
        for py = 0, tile - 1 do
            for px = 0, tile - 1 do
                local even = (math.floor(px / half) + math.floor(py / half)) % 2 == 0
                local c = even and c1 or c2
                data:setPixel(px, py, c[1], c[2], c[3], 1.0)
            end
        end
        local img = love.graphics.newImage(data)
        img:setWrap("repeat", "repeat")
        img:setFilter("nearest", "nearest")
        local quad = love.graphics.newQuad(0, 0, tile, tile, tile, tile)
        entry = { img = img, quad = quad }
        UI._checker_cache[key] = entry
    end
    entry.quad:setViewport(0, 0, math.max(1, w), math.max(1, h))
    love.graphics.setColor(1, 1, 1, 1)
    love.graphics.draw(entry.img, entry.quad, x, y)
end

return UI
