-- Contextual Animation Dock embedded inside Video Workspace (ANI-01..10, A06..A25)
-- Tabs inside Video bottom dock: Keyframes | Curves | Drivers & Loop
-- Preserves exact Video rendering mode, sequence/clip/track/FX selection, and shared playback clock.
local UI = require("lib.ui")

local MotionWS = {}

MotionWS.curve_mode = "value" -- "value" | "speed"
MotionWS.only_animated = false -- `U` shortcut toggle
MotionWS.expr_input = "base + sin(loop_t * tau) * 0.5"
MotionWS.selected_key_idx = 1
MotionWS._drag_key = nil
MotionWS._clipboard_ch = nil
MotionWS.driver_scroll = 0
MotionWS.recipe_scroll = 0
MotionWS.loop_cycles = 1
MotionWS.loop_dir = 1 -- 1 = Forward, -1 = Reverse

local REPEAT_MODES = {
    { value = "none",         label = "None" },
    { value = "cycle",        label = "Cycle" },
    { value = "cycle_offset", label = "Offset" },
    { value = "ping_pong",    label = "PingPong" },
    { value = "hold",         label = "Hold" },
}

local function find_effect_by_id(target, fx_id)
    if not target or not target.valid or not target.effects then return nil end
    for _, fx in ipairs(target.effects) do
        if fx.id == fx_id then return fx end
    end
    return nil
end

local function find_channel_on(fx, path)
    if not fx or not fx.animated_channels or not path then return nil end
    for _, ch in ipairs(fx.animated_channels) do
        if ch.path == path then return ch end
    end
    return nil
end

local function find_comp_by_id(state, comp_id)
    if not state or not state.nle or not comp_id then return nil end
    for _, c in ipairs(state.nle.compositions or {}) do
        if c.comp_id == comp_id then return c end
    end
    local d = state.nle.image_doc
    if d and (d.comp_id == comp_id or comp_id == "comp-main") then return d end
    return nil
end

local function find_effect_in_scope(target, state, scope, owner_id, fx_id)
    if target and target.valid and scope == target.scope and (owner_id or 0) == (target.owner_id or 0) then
        return find_effect_by_id(target, fx_id)
    end
    if target and target.valid and target.clip and target.clip.clip_kind == "composition" and target.clip.source_comp_id then
        local comp = find_comp_by_id(state, target.clip.source_comp_id)
        if comp then
            if scope == "image_layer" then
                for _, layer in ipairs(comp.layers or {}) do
                    if layer.id == owner_id then
                        for _, fx in ipairs(layer.effects or {}) do
                            if fx.id == fx_id then return fx end
                        end
                    end
                end
            elseif scope == "image_master" then
                for _, fx in ipairs(comp.master_fx or {}) do
                    if fx.id == fx_id then return fx end
                end
            end
        end
    end
    return nil
end

local function resolve_selected_prop(target, state)
    local sel = state.selected_anim_prop
    if not sel or not target or not target.valid then return nil, nil, nil end
    local fx = find_effect_in_scope(target, state, sel.scope, sel.owner_id, sel.effect_id)
    if not fx then return nil, nil, nil end
    local ch = find_channel_on(fx, sel.path)
    return sel, fx, ch
end

local function read_base_val(fx, path, fallback)
    if not fx or not path then return fallback or 0.0 end
    if path == "opacity" then return fx.opacity or 1.0 end
    if path:sub(1, 7) == "dither." and fx.dither_config then
        local dc = fx.dither_config
        local rest = path:sub(8):gsub("^dither%.", "")
        if rest:sub(1, 9) == "spectral." and dc.dither and dc.dither.spectral then
            local sp = dc.dither.spectral
            local sr = rest:sub(10)
            if sr == "glow.strength" and sp.glow then return sp.glow.strength or 1.2 end
            if sr == "glow.threshold" and sp.glow then return sp.glow.threshold or 0.2 end
            if sr == "glow.knee" and sp.glow then return sp.glow.knee or 0.15 end
            if sr == "glow.exposure_ev" and sp.glow then return sp.glow.exposure_ev or 0.0 end
            if sp[sr] ~= nil then return tonumber(sp[sr]) or (fallback or 0.0) end
        elseif rest:sub(1, 7) == "adjust." and dc.adjust then
            local ar = rest:sub(8)
            if dc.adjust[ar] ~= nil then return tonumber(dc.adjust[ar]) or (fallback or 0.0) end
        elseif dc.dither and dc.dither[rest] ~= nil then
            return tonumber(dc.dither[rest]) or (fallback or 0.0)
        end
    end
    if fx.params and fx.params[path] ~= nil then return tonumber(fx.params[path]) or (fallback or 0.0) end
    return fallback or 0.0
end

local function collect_target_channels(target, state)
    local out = {}
    if not target or not target.valid then return out end
    for _, fx in ipairs(target.effects or {}) do
        for _, ch in ipairs(fx.animated_channels or {}) do
            out[#out + 1] = {
                scope = target.scope,
                owner_id = target.owner_id or 0,
                fx = fx,
                ch = ch,
                label = (fx.name or fx.kind) .. " · " .. tostring(ch.path),
            }
        end
    end
    -- Include linked Composition layer/master animated channels when a Composition clip is selected in Video
    if target.clip and target.clip.clip_kind == "composition" and target.clip.source_comp_id then
        local comp = find_comp_by_id(state, target.clip.source_comp_id)
        if comp then
            for _, layer in ipairs(comp.layers or {}) do
                for _, fx in ipairs(layer.effects or {}) do
                    for _, ch in ipairs(fx.animated_channels or {}) do
                        out[#out + 1] = {
                            scope = "image_layer",
                            owner_id = layer.id,
                            fx = fx,
                            ch = ch,
                            label = "[Comp] " .. (fx.name or fx.kind) .. " · " .. tostring(ch.path),
                        }
                    end
                end
            end
            for _, fx in ipairs(comp.master_fx or {}) do
                for _, ch in ipairs(fx.animated_channels or {}) do
                    out[#out + 1] = {
                        scope = "image_master",
                        owner_id = 0,
                        fx = fx,
                        ch = ch,
                        label = "[Comp Master] " .. (fx.name or fx.kind) .. " · " .. tostring(ch.path),
                    }
                end
            end
        end
    end
    return out
end

-- Sample keyframe curve + PhaseLoop/Oscillator driver preview for Value/Speed Graphs (works with 0 manual keys — A09!)
local function sample_channel_preview(ch, base_v, frame, total_f)
    local keys = ch and ch.keys
    local val = base_v or 0
    if keys and #keys > 0 then
        if #keys == 1 then
            val = keys[1].value or val
        else
            local f0, f1 = keys[1].frame or 0, keys[#keys].frame or 1
            local span = math.max(1e-4, f1 - f0)
            local rep = ch["repeat"] or ch.repeat_mode or "none"
            local eff, off = frame, 0
            if frame < f0 or frame > f1 then
                if rep == "cycle" then eff = f0 + ((frame - f0) % span)
                elseif rep == "cycle_offset" then
                    local cyc = math.floor((frame - f0) / span)
                    eff = f0 + ((frame - f0) - cyc * span)
                    off = cyc * ((keys[#keys].value or 0) - (keys[1].value or 0))
                elseif rep == "ping_pong" then
                    local r = (frame - f0) % (2 * span)
                    eff = (r <= span) and (f0 + r) or (f0 + (2 * span - r))
                else eff = math.max(f0, math.min(f1, frame)) end
            end
            if eff <= f0 then val = (keys[1].value or val) + off
            elseif eff >= f1 then val = (keys[#keys].value or val) + off
            else
                for i = 1, #keys - 1 do
                    local a, b = keys[i], keys[i + 1]
                    if eff >= (a.frame or 0) and eff <= (b.frame or 0) then
                        local dt = math.max(1e-6, (b.frame or 0) - (a.frame or 0))
                        local u = (eff - (a.frame or 0)) / dt
                        local e = (a.interp == "hold") and 0 or ((a.interp == "ease_in_out" or a.interp == "bezier") and (u * u * (3 - 2 * u)) or u)
                        val = (a.value or 0) + ((b.value or 0) - (a.value or 0)) * e + off
                        break
                    end
                end
            end
        end
    end
    if ch and ch.driver then
        local d = ch.driver
        local pf = math.max(1, d.period_frames or total_f or 150)
        local dv = val
        if d.kind == "phase_loop" then
            local turns = ((frame * (d.signed_cycles or 1)) / pf + (d.offset_turns or 0))
            if d.wrap ~= false then turns = turns % 1.0 end
            dv = turns * (d.scale or 1.0)
        elseif d.kind == "oscillator" then
            local u = ((frame * (d.cycles or 1)) / pf + (d.phase_turns or 0)) % 1.0
            dv = (d.offset or 0) + (d.amplitude or 0.5) * math.sin(u * math.pi * 2)
        elseif d.kind == "linear_drift" then
            dv = (d.offset or 0) + (frame / 30.0) * (d.velocity_per_sec or 0.5)
        elseif d.kind == "periodic_noise" then
            local u = (frame / pf) % 1.0
            dv = (d.offset or 0) + (d.amplitude or 0.5) * math.sin(u * math.pi * 2 + 1.1) * 0.7
        end
        if ch.combine == "add" then val = val + dv
        elseif ch.combine == "multiply" then val = val * dv
        else val = dv end
    end
    return val
end

local function commit_channel_cmd(sel, ch_tbl, dispatch)
    dispatch("anim.set_channel", {
        scope = sel.scope,
        owner_id = sel.owner_id or 0,
        effect_id = sel.effect_id,
        channel = ch_tbl,
    })
end

local function make_or_clone_channel(sel, ch)
    if ch then
        local out = {}
        for k, v in pairs(ch) do out[k] = v end
        out.keys = ch.keys or {}
        out.modifiers = ch.modifiers or {}
        out["repeat"] = ch["repeat"] or ch.repeat_mode or "none"
        out.repeat_mode = nil
        return out
    end
    return {
        path = sel.path,
        enabled = true,
        domain = "clip_local",
        ["repeat"] = "none",
        combine = "replace",
        keys = {},
        modifiers = {},
    }
end

-- 1. Keyframes / Dope Sheet Panel (synced to active Video target & shared playhead)
local function draw_keyframes_view(x, y, w, h, target, state, dispatch)
    local st = state.status or {}
    local total_f = math.max(2, st.nle_total_frames or st.active_comp_frames or 150)
    local cur_f = st.current_frame or 0
    local chans = collect_target_channels(target, state)

    local left_w = math.min(280, math.floor(w * 0.34))
    local gx = x + left_w
    local gw = math.max(120, w - left_w)

    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, left_w, h)
    UI.dotted_vline(gx - 1, y, h)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", gx, y, gw, h)

    -- Ruler header
    local hdr_h = 22
    UI.set_color(UI.theme.surface_hi)
    love.graphics.rectangle("fill", x, y, w, hdr_h)
    UI.dotted_hline(x, y + hdr_h - 1, w)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, "KEYFRAMES: " .. ((target and target.breadcrumb) or "No Selection"), left_w - 12), x + 8, y + 4)

    -- Scrubbable frame ruler
    if UI.in_rect(gx, y, gw, hdr_h) and UI.down and UI.active_id == nil then
        local f = math.floor(((UI.mx - gx) / math.max(1, gw)) * (total_f - 1) + 0.5)
        dispatch("playback.seek", math.max(0, math.min(total_f - 1, f)))
    end
    local phx = gx + (cur_f / math.max(1, total_f - 1)) * gw
    UI.set_color(UI.theme.border_solid)
    love.graphics.rectangle("fill", math.floor(phx), y, 2, h)

    local ry = y + hdr_h + 4
    if #chans == 0 then
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("No animated properties on this target yet. Click the diamond (◇) or [f] button on ANY slider in the Inspector to add keyframes or drivers.", x + 12, ry + 16, w - 24, "center")
        return
    end

    for idx, c in ipairs(chans) do
        if ry + 26 > y + h then break end
        local sel_prop = state.selected_anim_prop
        local is_sel = sel_prop and sel_prop.effect_id == c.fx.id and sel_prop.path == c.ch.path
        local hov = UI.in_rect(x + 2, ry, left_w - 6, 24) and UI.active_id == nil
        UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
        love.graphics.rectangle("fill", x + 2, ry, left_w - 5, 24)
        UI.set_color(is_sel and UI.theme.text or UI.theme.text_dim)
        love.graphics.print(UI.truncate(UI.fonts.xs, c.label, left_w - 44), x + 8, ry + 5)
        if hov and UI.pressed then
            dispatch("motion.select_property", {
                scope = c.scope, owner_id = c.owner_id or 0,
                effect_id = c.fx.id, effect_name = c.fx.name or c.fx.kind,
                path = c.ch.path, label = c.ch.path, keep_tab = true,
            })
        end
        if UI.button("kf_rm_" .. idx, "×", x + left_w - 26, ry + 2, 20, 20, { danger = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("anim.remove_channel", {
                scope = c.scope, owner_id = c.owner_id or 0,
                effect_id = c.fx.id, path = c.ch.path,
            })
            return
        end

        -- Dope sheet lane
        UI.dotted_hline(gx, ry + 24, gw)
        if c.ch.driver or (c.ch.modifiers and #c.ch.modifiers > 0) then
            UI.set_color(UI.theme.accent_bg, 0.7)
            love.graphics.rectangle("fill", gx + 2, ry + 5, gw - 4, 14)
            UI.set_color(UI.theme.accent or UI.theme.text)
            local tag = (c.ch.driver and c.ch.driver.kind or "curve")
            if c.ch.modifiers and #c.ch.modifiers > 0 then tag = tag .. " +" .. #c.ch.modifiers .. "mod" end
            love.graphics.print(tag, gx + 8, ry + 5)
        end
        for _, k in ipairs(c.ch.keys or {}) do
            local kx = gx + ((k.frame or 0) / math.max(1, total_f - 1)) * gw
            UI.diamond(kx, ry + 12, 5, true, UI.theme.kf_active)
        end
        ry = ry + 26
    end
end

-- 2. Value & Speed Curves Graph Panel
local function draw_curves_view(x, y, w, h, target, state, dispatch)
    local st = state.status or {}
    local total_f = math.max(2, st.nle_total_frames or st.active_comp_frames or 150)
    local cur_f = st.current_frame or 0

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)

    local sel, fx, ch = resolve_selected_prop(target, state)
    if not ch then
        local chans = collect_target_channels(target, state)
        if chans[1] then
            fx, ch = chans[1].fx, chans[1].ch
            sel = { scope = chans[1].scope, owner_id = chans[1].owner_id or 0, effect_id = fx.id, effect_name = fx.name or fx.kind, path = ch.path, label = ch.path }
        end
    end
    if not ch or not sel then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("Select an animated property or click [◇] / [f] on any Inspector slider to inspect Value & Speed curves.", x + 16, y + h * 0.42, w - 32, "center")
        return
    end

    local is_speed = (MotionWS.curve_mode == "speed")
    local base_v = read_base_val(fx, ch.path, 0)
    local bx, by = x + 8, y + 4
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    local lbl = (sel.effect_name or "") .. " · " .. tostring(ch.path)
    love.graphics.print(UI.truncate(UI.fonts.xs, lbl, 190), bx, by + 4)
    bx = bx + 196

    if UI.button("cg_m_val", "Value", bx, by, 52, 20, { active = not is_speed, ghost = is_speed, font = UI.fonts.xs, align = "center" }) then
        MotionWS.curve_mode = "value"
    end
    bx = bx + 55
    if UI.button("cg_m_spd", "Speed", bx, by, 52, 20, { active = is_speed, ghost = not is_speed, font = UI.fonts.xs, align = "center" }) then
        MotionWS.curve_mode = "speed"
    end
    bx = bx + 58

    if UI.button("cg_addk", "+Key@" .. cur_f, bx, by, 68, 20, { primary = true, font = UI.fonts.xs, align = "center" }) then
        local nc = make_or_clone_channel(sel, ch)
        local v = sample_channel_preview(nc, base_v, cur_f, total_f)
        nc.keys[#nc.keys + 1] = { frame = cur_f, value = v, interp = "ease_in_out", out_tx = 0.42, out_ty = 0.0, in_tx = 0.58, in_ty = 1.0 }
        table.sort(nc.keys, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
        commit_channel_cmd(sel, nc, dispatch)
    end
    bx = bx + 72
    if UI.button("cg_f9", "EasyEase", bx, by, 68, 20, { font = UI.fonts.xs, align = "center" }) then
        local nc = make_or_clone_channel(sel, ch)
        for _, k in ipairs(nc.keys) do
            k.interp = "bezier"; k.out_tx = 0.42; k.out_ty = 0.0; k.in_tx = 0.58; k.in_ty = 1.0
        end
        commit_channel_cmd(sel, nc, dispatch)
    end
    bx = bx + 72
    local cur_rep = ch["repeat"] or ch.repeat_mode or "none"
    for _, rm in ipairs(REPEAT_MODES) do
        local rw = UI.fonts.xs:getWidth(rm.label) + 10
        if bx + rw > x + w - 8 then break end
        if UI.button("cg_rm_" .. rm.value, rm.label, bx, by, rw, 20, { active = cur_rep == rm.value, ghost = true, font = UI.fonts.xs, align = "center" }) then
            local nc = make_or_clone_channel(sel, ch)
            nc["repeat"] = rm.value
            commit_channel_cmd(sel, nc, dispatch)
        end
        bx = bx + rw + 2
    end

    local gx, gy, gw, gh = x + 42, y + 30, math.max(80, w - 54), math.max(50, h - 40)
    UI.dotted_rect(gx, gy, gw, gh)

    local min_v, max_v = 1e9, -1e9
    local samples = {}
    local steps = math.min(180, math.max(40, math.floor(gw / 3)))
    for i = 0, steps do
        local f = (i / steps) * math.max(1, total_f - 1)
        local v = sample_channel_preview(ch, base_v, f, total_f)
        if is_speed then
            v = sample_channel_preview(ch, base_v, f + 0.5, total_f) - sample_channel_preview(ch, base_v, f - 0.5, total_f)
        end
        samples[i + 1] = { f = f, v = v }
        if v < min_v then min_v = v end
        if v > max_v then max_v = v end
    end
    if max_v - min_v < 0.01 then min_v = min_v - 1; max_v = max_v + 1 end
    local pad_v = (max_v - min_v) * 0.12
    min_v, max_v = min_v - pad_v, max_v + pad_v

    local function to_sx(f) return gx + (f / math.max(1, total_f - 1)) * gw end
    local function to_sy(v) return gy + gh - ((v - min_v) / (max_v - min_v)) * gh end

    UI.set_color(UI.theme.text_muted)
    love.graphics.print(string.format("%.2f", max_v), x + 4, gy)
    love.graphics.print(string.format("%.2f", min_v), x + 4, gy + gh - 12)

    local pts = {}
    for _, s in ipairs(samples) do pts[#pts + 1] = to_sx(s.f); pts[#pts + 1] = to_sy(s.v) end
    if #pts >= 4 then
        UI.set_color(is_speed and UI.theme.kf_active or (UI.theme.accent or UI.theme.text))
        love.graphics.setLineWidth(2)
        love.graphics.line(pts)
        love.graphics.setLineWidth(1)
    end

    UI.set_color(UI.theme.border_solid, 0.7)
    love.graphics.rectangle("fill", to_sx(cur_f), gy, 1, gh)

    if not is_speed and ch.keys then
        for i, k in ipairs(ch.keys) do
            local kx, ky = to_sx(k.frame or 0), to_sy(k.value or 0)
            local hov = math.abs(UI.mx - kx) < 8 and math.abs(UI.my - ky) < 8
            UI.diamond(kx, ky, hov and 6 or 5, true, (i == MotionWS.selected_key_idx) and UI.theme.kf_active or UI.theme.text)
            if hov and UI.pressed and UI.active_id == nil then
                MotionWS.selected_key_idx = i
                MotionWS._drag_key = { sel = sel, ch = ch, idx = i }
            end
        end
        if MotionWS._drag_key and MotionWS._drag_key.ch == ch then
            if UI.down then
                local k = ch.keys[MotionWS._drag_key.idx]
                if k then
                    k.frame = math.max(0, math.min(total_f - 1, math.floor(((UI.mx - gx) / gw) * (total_f - 1) + 0.5)))
                    k.value = max_v - ((UI.my - gy) / gh) * (max_v - min_v)
                end
            else
                table.sort(ch.keys, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
                local nc = make_or_clone_channel(sel, ch)
                MotionWS._drag_key = nil
                commit_channel_cmd(sel, nc, dispatch)
            end
        end
    end
end

-- 3. Contextual Property Driver + Blender-like F-Curve Modifiers + Expression + Recipes + Loop Validator
local function draw_drivers_view(x, y, w, h, target, state, dispatch)
    local st = state.status or {}
    local work_in = (state.nle and state.nle.work_in) or 0
    local work_out = (state.nle and state.nle.work_out) or 0
    local total_f = (work_out > work_in) and (work_out - work_in)
        or math.max(2, st.nle_total_frames or st.active_comp_frames or 150)
    local fps = st.nle_fps or st.active_comp_fps or 30
    local cur_f = st.current_frame or 0

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)

    local pad = 8
    local left_w = math.floor((w - pad * 3) * 0.58)
    local right_w = w - pad * 3 - left_w
    local lx, rx = x + pad, x + pad * 2 + left_w

    -- LEFT COLUMN: Selected Property Driver & Blender-like F-Curve Modifier Stack (ANI-02..05, A06..A16)
    UI.set_clip(lx, y + 4, left_w, h - 8)
    local ly = y + 6 - MotionWS.driver_scroll
    local ly0 = ly

    local sel, fx, ch = resolve_selected_prop(target, state)
    love.graphics.setFont(UI.fonts.xs)
    if not sel or not fx then
        UI.set_color(UI.theme.warn)
        love.graphics.print("NO PROPERTY SELECTED", lx, ly)
        ly = ly + 18
        UI.set_color(UI.theme.text_dim)
        local hint = "Click [f] next to any slider in the Inspector to attach a Driver, F-Curve Modifiers, or an Expression."
        love.graphics.printf(hint, lx, ly, left_w - 8, "left")
        local _, hlines = UI.fonts.xs:getWrap(hint, math.max(40, left_w - 8))
        ly = ly + (#hlines * UI.fonts.xs:getHeight()) + 8
        local existing = collect_target_channels(target, state)
        if #existing > 0 then
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print("ACTIVE CHANNELS ON TARGET (click to inspect):", lx, ly)
            ly = ly + 18
            for i, c in ipairs(existing) do
                if UI.button("pdrv_pick_" .. i, UI.truncate(UI.fonts.xs, c.label, left_w - 20), lx, ly, left_w - 10, 21, { ghost = true, font = UI.fonts.xs, align = "left" }) then
                    dispatch("motion.select_property", {
                        scope = c.scope, owner_id = c.owner_id or 0,
                        effect_id = c.fx.id, effect_name = c.fx.name or c.fx.kind,
                        path = c.ch.path, label = c.ch.path, keep_tab = true,
                    })
                end
                ly = ly + 24
            end
        end
    else
        local base_v = read_base_val(fx, sel.path, sel.default or 0)
        local eval_v = ch and sample_channel_preview(ch, base_v, cur_f, total_f) or base_v
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, string.format("PROPERTY: %s / %s  (base=%.3f  cur=%.3f)", sel.effect_name or "", sel.path, base_v, eval_v), left_w - 10), lx, ly)
        ly = ly + 18

        -- Quick Driver Type Bar (Manual | Phase Loop | Sine | Periodic Noise | Linear | Audio)
        local cur_dk = (ch and ch.driver and ch.driver.kind) or "none"
        local is_rad = sel.path:find("rad", 1, true) ~= nil
        local is_deg = sel.path:find("deg", 1, true) ~= nil or sel.path:find("hue", 1, true) ~= nil
        local phase_scale = is_rad and (math.pi * 2) or (is_deg and 360.0 or 1.0)
        local drv_opts = {
            { id = "none",           lbl = "Manual" },
            { id = "phase_loop",     lbl = "Phase Loop" },
            { id = "oscillator",     lbl = "Sine" },
            { id = "periodic_noise", lbl = "Loop Noise" },
            { id = "linear_drift",   lbl = "Linear" },
            { id = "audio_envelope", lbl = "Audio" },
        }
        local bx = lx
        for _, opt in ipairs(drv_opts) do
            local bw = UI.fonts.xs:getWidth(opt.lbl) + 12
            if bx + bw > lx + left_w - 4 then break end
            if UI.button("pdrv_" .. opt.id, opt.lbl, bx, ly, bw, 20, { active = cur_dk == opt.id, ghost = cur_dk ~= opt.id, font = UI.fonts.xs, align = "center" }) then
                local nc = make_or_clone_channel(sel, ch)
                if opt.id == "none" then
                    nc.driver = nil
                elseif opt.id == "phase_loop" then
                    nc.combine = "replace"
                    nc.driver = { kind = "phase_loop", period_frames = total_f, signed_cycles = MotionWS.loop_cycles * MotionWS.loop_dir, offset_turns = 0.0, scale = phase_scale, wrap = not is_deg }
                elseif opt.id == "oscillator" then
                    nc.combine = "add"
                    nc.driver = { kind = "oscillator", wave = "sine", period_frames = total_f, cycles = MotionWS.loop_cycles, amplitude = 0.35, offset = 0.0, phase_turns = 0.0 }
                elseif opt.id == "periodic_noise" then
                    nc.combine = "add"
                    nc.driver = { kind = "periodic_noise", period_frames = total_f, seed = 42, amplitude = 0.35, offset = 0.0, harmonics = 3 }
                elseif opt.id == "linear_drift" then
                    nc.combine = "add"
                    nc.driver = { kind = "linear_drift", velocity_per_sec = 0.5, offset = 0.0 }
                elseif opt.id == "audio_envelope" then
                    nc.combine = "add"
                    nc.driver = { kind = "audio_envelope", band = "bass", depth = 0.8, offset = 0.0 }
                end
                commit_channel_cmd(sel, nc, dispatch)
            end
            bx = bx + bw + 3
        end
        ly = ly + 25

        -- Phase Loop / Driver quick controls + Copy / Paste / Bake / Clear
        local cx2 = lx
        if UI.button("pdrv_cyc_m", "Cyc -", cx2, ly, 48, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            MotionWS.loop_cycles = math.max(1, MotionWS.loop_cycles - 1)
            if ch and ch.driver and ch.driver.kind == "phase_loop" then
                local nc = make_or_clone_channel(sel, ch)
                nc.driver.signed_cycles = MotionWS.loop_cycles * MotionWS.loop_dir
                commit_channel_cmd(sel, nc, dispatch)
            end
        end
        cx2 = cx2 + 51
        if UI.button("pdrv_cyc_p", "Cyc " .. tostring(MotionWS.loop_cycles) .. " +", cx2, ly, 62, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            MotionWS.loop_cycles = math.min(24, MotionWS.loop_cycles + 1)
            if ch and ch.driver and ch.driver.kind == "phase_loop" then
                local nc = make_or_clone_channel(sel, ch)
                nc.driver.signed_cycles = MotionWS.loop_cycles * MotionWS.loop_dir
                commit_channel_cmd(sel, nc, dispatch)
            end
        end
        cx2 = cx2 + 65
        if UI.button("pdrv_dir", MotionWS.loop_dir > 0 and "Fwd" or "Rev", cx2, ly, 38, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            MotionWS.loop_dir = -MotionWS.loop_dir
            if ch and ch.driver and ch.driver.kind == "phase_loop" then
                local nc = make_or_clone_channel(sel, ch)
                nc.driver.signed_cycles = MotionWS.loop_cycles * MotionWS.loop_dir
                commit_channel_cmd(sel, nc, dispatch)
            end
        end
        cx2 = cx2 + 42
        if UI.button("pdrv_bake", "Bake", cx2, ly, 44, 20, { font = UI.fonts.xs, align = "center" }) and ch then
            dispatch("anim.bake_channel", { scope = sel.scope, owner_id = sel.owner_id or 0, effect_id = sel.effect_id, path = sel.path, start_frame = work_in, end_frame = work_in + total_f - 1 })
        end
        cx2 = cx2 + 47
        if UI.button("pdrv_copy", "Copy", cx2, ly, 42, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and ch then
            MotionWS._clipboard_ch = make_or_clone_channel(sel, ch)
        end
        cx2 = cx2 + 45
        if UI.button("pdrv_paste", "Paste", cx2, ly, 46, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and MotionWS._clipboard_ch then
            local nc = make_or_clone_channel(sel, MotionWS._clipboard_ch)
            nc.path = sel.path
            commit_channel_cmd(sel, nc, dispatch)
        end
        cx2 = cx2 + 49
        if UI.button("pdrv_clr", "Clear", cx2, ly, 46, 20, { danger = true, font = UI.fonts.xs, align = "center" }) and ch then
            dispatch("anim.remove_channel", { scope = sel.scope, owner_id = sel.owner_id or 0, effect_id = sel.effect_id, path = sel.path })
        end
        ly = ly + 26

        -- Blender-like F-Curve Modifiers Stack (+Generator, +Function, +Cycles, +Noise, +Limits, +Stepped)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print("F-CURVE MODIFIERS:", lx, ly + 3)
        local mx = lx + 122
        local mod_adds = {
            { id = "generator", lbl = "+Gen",  def = { enabled = true, influence = 1.0, kind = "generator", c0 = 0.0, c1 = 0.25, c2 = 0.0, additive = true } },
            { id = "function",  lbl = "+Wave", def = { enabled = true, influence = 1.0, kind = "function", wave = "sine", amplitude = 0.25, period_frames = total_f, cycles = 1, phase_turns = 0.0, offset = 0.0, additive = true } },
            { id = "cycles",    lbl = "+Cyc",  def = { enabled = true, influence = 1.0, kind = "cycles", before_mode = "cycle", after_mode = "cycle", count_before = 0, count_after = 0 } },
            { id = "noise_p",   lbl = "+LoopN",def = { enabled = true, influence = 1.0, kind = "noise", seed = 42, scale_frames = 12.0, strength = 0.2, offset = 0.0, octaves = 3, periodic = true, period_frames = total_f, additive = true } },
            { id = "noise_f",   lbl = "+Noise",def = { enabled = true, influence = 1.0, kind = "noise", seed = 42, scale_frames = 12.0, strength = 0.2, offset = 0.0, octaves = 3, periodic = false, period_frames = total_f, additive = true } },
            { id = "stepped",   lbl = "+Step", def = { enabled = true, influence = 1.0, kind = "stepped", step_frames = 3.0, offset_frames = 0.0 } },
            { id = "limits",    lbl = "+Lim",  def = { enabled = true, influence = 1.0, kind = "limits", use_min = true, min_val = sel.min or 0.0, use_max = true, max_val = sel.max or 1.0 } },
        }
        for _, ma in ipairs(mod_adds) do
            local bw = UI.fonts.xs:getWidth(ma.lbl) + 8
            if mx + bw > lx + left_w - 4 then break end
            if UI.button("addm_" .. ma.id, ma.lbl, mx, ly, bw, 19, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                local nc = make_or_clone_channel(sel, ch)
                nc.modifiers[#nc.modifiers + 1] = ma.def
                commit_channel_cmd(sel, nc, dispatch)
            end
            mx = mx + bw + 2
        end
        ly = ly + 23

        local mods = (ch and ch.modifiers) or {}
        for i, m in ipairs(mods) do
            local tag = tostring(m.kind or "mod")
            if m.kind == "noise" then tag = tag .. (m.periodic and "(loop)" or "(free)") end
            if m.kind == "stepped" then tag = tag .. "(" .. tostring(m.step_frames or 2) .. "f)" end
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", lx, ly, left_w - 6, 20)
            UI.dotted_rect(lx, ly, left_w - 6, 20)
            UI.set_color(m.enabled ~= false and UI.theme.text or UI.theme.text_muted)
            love.graphics.print(string.format("%d. %s  inf=%.1f", i, tag, m.influence or 1.0), lx + 6, ly + 3)
            if UI.button("mod_en_" .. i, m.enabled ~= false and "ON" or "OFF", lx + left_w - 94, ly + 1, 30, 18, { active = m.enabled ~= false, ghost = true, font = UI.fonts.xs, align = "center" }) then
                local nc = make_or_clone_channel(sel, ch)
                nc.modifiers[i].enabled = not (nc.modifiers[i].enabled ~= false)
                commit_channel_cmd(sel, nc, dispatch)
            end
            if UI.button("mod_up_" .. i, "^", lx + left_w - 62, ly + 1, 18, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) and i > 1 then
                local nc = make_or_clone_channel(sel, ch)
                nc.modifiers[i], nc.modifiers[i - 1] = nc.modifiers[i - 1], nc.modifiers[i]
                commit_channel_cmd(sel, nc, dispatch)
            end
            if UI.button("mod_dn_" .. i, "v", lx + left_w - 42, ly + 1, 18, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) and i < #mods then
                local nc = make_or_clone_channel(sel, ch)
                nc.modifiers[i], nc.modifiers[i + 1] = nc.modifiers[i + 1], nc.modifiers[i]
                commit_channel_cmd(sel, nc, dispatch)
            end
            if UI.button("mod_rm_" .. i, "×", lx + left_w - 22, ly + 1, 18, 18, { danger = true, font = UI.fonts.xs, align = "center" }) then
                local nc = make_or_clone_channel(sel, ch)
                table.remove(nc.modifiers, i)
                commit_channel_cmd(sel, nc, dispatch)
                break
            end
            ly = ly + 22
        end

        -- Selected-Property Sandboxed Expression Editor (real base, real period, real time — ANI-02/03/A13!)
        ly = ly + 3
        UI.set_color(UI.theme.kf_active)
        love.graphics.print("EXPRESSION (target: " .. tostring(sel.path) .. ", base=" .. string.format("%.3f", base_v) .. ")", lx, ly)
        ly = ly + 15
        local eb_w = math.max(120, left_w - 134)
        UI.text_box("mot_expr_box", MotionWS.expr_input, "base + sin(loop_t * tau) * 0.5", lx, ly, eb_w, 22)
        if UI.button("mot_expr_test", "Test", lx + eb_w + 4, ly, 46, 22, { font = UI.fonts.xs, align = "center" }) then
            dispatch("motion.eval_expression", { expr = MotionWS.expr_input, base = base_v, period = total_f, fps = fps })
        end
        if UI.button("mot_expr_attach", "Attach", lx + eb_w + 54, ly, 74, 22, { primary = true, font = UI.fonts.xs, align = "center" }) then
            local nc = make_or_clone_channel(sel, ch)
            nc.combine = "replace"
            nc.driver = { kind = "expression", source = MotionWS.expr_input, period_frames = total_f }
            commit_channel_cmd(sel, nc, dispatch)
        end
        ly = ly + 26
        if state.expr_result then
            local er = state.expr_result
            UI.set_color(er.ok and (UI.theme.accent or UI.theme.text) or UI.theme.danger)
            local txt = er.ok and string.format("Preview @ frame %d: %.6f", cur_f, tonumber(er.value) or 0)
                or ("Error: " .. tostring(er.error))
            love.graphics.print(UI.truncate(UI.fonts.xs, txt, left_w - 8), lx, ly)
            ly = ly + 16
        end
    end
    UI.set_clip()
    MotionWS._drv_rect = { x = lx, y = y, w = left_w, h = h }
    MotionWS._drv_max_scroll = math.max(0, (ly - ly0) - (h - 14))
    MotionWS.driver_scroll = math.max(0, math.min(MotionWS._drv_max_scroll, MotionWS.driver_scroll))

    -- RIGHT COLUMN: Compatible Seamless Loop Recipes (all recipes, filtered by selected FX) + Loop Validator
    UI.dotted_vline(rx - pad * 0.5, y + 4, h - 8)
    UI.set_clip(rx, y + 4, right_w, h - 8)
    local ry = y + 6 - MotionWS.recipe_scroll
    local ry0 = ry
    local sel_fx, sel_scope, sel_owner = fx, sel and sel.scope, sel and sel.owner_id
    if not sel_fx and target and target.valid then
        sel_fx = find_effect_by_id(target, state.selected_fx_id) or (target.effects and target.effects[1])
        if sel_fx then
            sel_scope, sel_owner = target.scope, target.owner_id or 0
        elseif target.clip and target.clip.clip_kind == "composition" and target.clip.source_comp_id then
            local comp = find_comp_by_id(state, target.clip.source_comp_id)
            if comp then
                for _, layer in ipairs(comp.layers or {}) do
                    if layer.effects and layer.effects[1] then
                        sel_fx, sel_scope, sel_owner = layer.effects[1], "image_layer", layer.id
                        break
                    end
                end
                if not sel_fx and comp.master_fx and comp.master_fx[1] then
                    sel_fx, sel_scope, sel_owner = comp.master_fx[1], "image_master", 0
                end
            end
        end
    end

    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, "COMPATIBLE RECIPES (" .. tostring(total_f) .. "f @ " .. string.format("%.2f", fps) .. "fps)", right_w - 6), rx, ry)
    ry = ry + 17

    local mps = state.motion_presets or {}
    local cols = (right_w >= 320) and 2 or 1
    local bw = math.floor((right_w - (cols - 1) * 4 - 4) / cols)
    local shown_i = 0
    for _, mp in ipairs(mps) do
        local compat = false
        if sel_fx then
            for _, k in ipairs(mp.target_kinds or {}) do
                if sel_fx.kind == k then compat = true; break end
            end
        end
        if compat or not sel_fx then
            local c = shown_i % cols
            local r = math.floor(shown_i / cols)
            local bx2 = rx + c * (bw + 4)
            local by2 = ry + r * 24
            if UI.button("mot_mp_" .. mp.id, UI.truncate(UI.fonts.xs, mp.name, bw - 8), bx2, by2, bw, 21, { font = UI.fonts.xs, align = "center" }) then
                if sel_fx then
                    dispatch("anim.apply_recipe", {
                        scope = sel_scope or target.scope, owner_id = sel_owner or target.owner_id or 0,
                        effect_id = sel_fx.id, recipe_id = mp.id,
                        period_frames = total_f, cycles = MotionWS.loop_cycles * MotionWS.loop_dir,
                    })
                else
                    dispatch("motion.apply_preset", mp)
                end
            end
            shown_i = shown_i + 1
        end
    end
    ry = ry + math.ceil(math.max(1, shown_i) / cols) * 24 + 6

    if UI.button("mot_val_btn", "Validate Exact Seamless Loop (" .. tostring(total_f) .. "f)", rx, ry, right_w - 4, 24, { primary = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("motion.validate_loop", { period_frames = total_f, fps = fps })
    end
    ry = ry + 28
    if state.loop_validation then
        local rep = state.loop_validation
        local ok_s = (rep.certification == "exact_seamless")
        UI.set_color(ok_s and UI.theme.accent or UI.theme.warn)
        love.graphics.print("CERT: " .. tostring(rep.certification):upper(), rx, ry)
        UI.set_color(UI.theme.text_dim)
        love.graphics.printf((rep.notes and rep.notes[1]) or "", rx, ry + 14, right_w - 6, "left")
        ry = ry + 42
    end
    UI.set_clip()
    MotionWS._rec_rect = { x = rx, y = y, w = right_w, h = h }
    MotionWS._rec_max_scroll = math.max(0, (ry - ry0) - (h - 14))
    MotionWS.recipe_scroll = math.max(0, math.min(MotionWS._rec_max_scroll, MotionWS.recipe_scroll))
end

-- Embedded Dock Entrypoint inside Video Workspace (`mode`: "keyframes" | "curves" | "drivers")
function MotionWS.draw_dock(x, y, w, h, mode, target, state, dispatch)
    if mode == "keyframes" then
        draw_keyframes_view(x, y, w, h, target, state, dispatch)
    elseif mode == "curves" then
        draw_curves_view(x, y, w, h, target, state, dispatch)
    else
        draw_drivers_view(x, y, w, h, target, state, dispatch)
    end
end

function MotionWS.on_wheel(wy)
    if MotionWS._drv_rect and UI.in_rect(MotionWS._drv_rect.x, MotionWS._drv_rect.y, MotionWS._drv_rect.w, MotionWS._drv_rect.h) then
        MotionWS.driver_scroll = math.max(0, math.min(MotionWS._drv_max_scroll or 0, MotionWS.driver_scroll - wy * 30))
        return true
    end
    if MotionWS._rec_rect and UI.in_rect(MotionWS._rec_rect.x, MotionWS._rec_rect.y, MotionWS._rec_rect.w, MotionWS._rec_rect.h) then
        MotionWS.recipe_scroll = math.max(0, math.min(MotionWS._rec_max_scroll or 0, MotionWS.recipe_scroll - wy * 30))
        return true
    end
    return false
end

function MotionWS.handle_text(t)
    if UI.focused_input_id == "mot_expr_box" then
        MotionWS.expr_input = (MotionWS.expr_input or "") .. t
        return true
    end
    return false
end

function MotionWS.handle_key(key)
    if UI.focused_input_id == "mot_expr_box" then
        if key == "backspace" then
            MotionWS.expr_input = UI.utf8_pop(MotionWS.expr_input or "")
        elseif key == "escape" or key == "return" then
            UI.focused_input_id = nil
        end
        return true
    end
    return false
end

return MotionWS
