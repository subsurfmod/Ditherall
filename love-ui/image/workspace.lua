-- Approved 3-Pane Image Workspace (Studio Redesign Part I §5 & Part II §§1–6, IMG-01..04)
-- Left resizable dock: Layers | Assets | Effects
-- Center viewport: Composition tabs, slim tool strip, fit/1:1/compare/scopes, on-canvas transform drag
-- Right resizable dock: Universal Contextual Inspector (strict palette vs gradient separation!)
local UI = require("lib.ui")
local Library = require("widgets.library")
local Inspector = require("widgets.inspector")

local ImageWS = {}

ImageWS.left_tab = "layers" -- "layers" | "assets" | "effects"
ImageWS.left_w = 256
ImageWS.right_w = 340
ImageWS.tool = "select" -- "select" | "hand"
ImageWS.selected_layer_id = nil -- nil or "master" or numeric layer id
ImageWS.zoom = 1.0
ImageWS.fit_mode = true
ImageWS.pan_x = 0
ImageWS.pan_y = 0
ImageWS.compare_mode = false
ImageWS.compare_split = 0.5
ImageWS.show_scopes = false
ImageWS.scope_kind = 0
ImageWS.layer_scroll = 0
ImageWS._drag_mode = nil -- nil | "pan" | "split" | "transform" | "resize_l" | "resize_r"
ImageWS._drag_mx = 0
ImageWS._drag_my = 0
ImageWS._drag_orig_x = 0
ImageWS._drag_orig_y = 0

function ImageWS.reset_view()
    ImageWS.fit_mode = true
    ImageWS.pan_x = 0
    ImageWS.pan_y = 0
end

function ImageWS.resolve_target(state)
    local doc = state.nle and state.nle.image_doc
    if not doc or not state.nle.image_doc_enabled then
        -- Legacy fallback explicit stack
        return {
            valid = true,
            scope = "image_legacy",
            owner_id = 0,
            breadcrumb = "Image Stack (Global)",
            effects = (state.nle and state.nle.image_effect_layers) or {},
            layer = nil,
        }
    end
    local cname = doc.name or "Composition"
    if ImageWS.selected_layer_id == "master" then
        doc.master_fx = doc.master_fx or {}
        return {
            valid = true,
            scope = "image_master",
            owner_id = 0,
            breadcrumb = cname .. " > Master FX",
            effects = doc.master_fx,
            layer = nil,
        }
    end
    local layers = doc.layers or {}
    local sel = nil
    for _, l in ipairs(layers) do
        if l.id == ImageWS.selected_layer_id then sel = l; break end
    end
    if not sel and layers[1] then
        sel = layers[#layers]
        ImageWS.selected_layer_id = sel.id
    end
    if sel then
        sel.effects = sel.effects or {}
        return {
            valid = true,
            scope = "image_layer",
            owner_id = sel.id,
            breadcrumb = cname .. " > Layer: " .. (sel.name or "Layer"),
            effects = sel.effects,
            layer = sel,
        }
    end
    doc.master_fx = doc.master_fx or {}
    return {
        valid = true,
        scope = "image_master",
        owner_id = 0,
        breadcrumb = cname .. " > Master FX",
        effects = doc.master_fx,
        layer = nil,
    }
end

local function draw_layers_panel(x, y, w, h, state, dispatch)
    local pad = 8
    local ix = x + pad
    local iw = w - pad * 2
    local cy = y + pad

    -- Add Layer compact row
    local add_btns = {
        { id = "media",      lbl = "+Img" },
        { id = "text",       lbl = "+Txt" },
        { id = "shape",      lbl = "+Shp" },
        { id = "adjustment", lbl = "+Adj" },
        { id = "solid",      lbl = "+Sol" },
        { id = "null",       lbl = "+Nul" },
    }
    local bw = math.floor((iw - 10) / 3)
    for i, b in ipairs(add_btns) do
        local col = (i - 1) % 3
        local row = math.floor((i - 1) / 3)
        local bx = ix + col * (bw + 5)
        local by = cy + row * 26
        if UI.button("img_addl_" .. b.id, b.lbl, bx, by, bw, 22, { font = UI.fonts.xs, align = "center" }) then
            dispatch("layer.add_kind", b.id)
        end
    end
    cy = cy + 56
    UI.dotted_hline(x, cy, w)
    cy = cy + 6

    local doc = state.nle and state.nle.image_doc
    if not doc then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("Open an image or create a blank canvas to author non-destructive layers.", ix, cy + 8, iw, "left")
        return
    end

    -- Explicit Master FX row at top of layer hierarchy
    local is_master = (ImageWS.selected_layer_id == "master")
    local mhov = UI.in_rect(ix, cy, iw, 28) and UI.active_id == nil
    UI.set_color(is_master and UI.theme.surface_active or (mhov and UI.theme.surface_hi or UI.theme.bg))
    love.graphics.rectangle("fill", ix, cy, iw, 28)
    if is_master then UI.solid_rect_outline(ix, cy, iw, 28, UI.theme.accent or UI.theme.border_solid) else UI.dotted_rect(ix, cy, iw, 28) end
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    local mcnt = doc.master_fx and #doc.master_fx or 0
    love.graphics.print(string.format("[M] MASTER FX  (%d)", mcnt), ix + 8, cy + 7)
    if mhov and UI.pressed then
        ImageWS.selected_layer_id = "master"
        state.selected_fx_id = nil
    end
    cy = cy + 34

    -- Layer list (top-to-bottom visual stacking order: iterate from #layers down to 1)
    local layers = doc.layers or {}
    local list_y = cy
    local list_h = math.max(60, (y + h) - list_y - 36)
    UI.set_clip(x, list_y, w, list_h)
    local ly = list_y - ImageWS.layer_scroll
    local changed = false
    for idx = #layers, 1, -1 do
        local l = layers[idx]
        local is_sel = (ImageWS.selected_layer_id == l.id)
        local row_h = 34
        if ly + row_h >= list_y and ly <= list_y + list_h then
            local hov = UI.in_rect(ix + 24, ly, iw - 82, row_h) and UI.active_id == nil
            UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", ix, ly, iw, row_h)
            if is_sel then UI.solid_rect_outline(ix, ly, iw, row_h, UI.theme.accent or UI.theme.border_solid) else UI.dotted_rect(ix, ly, iw, row_h) end

            -- Eye toggle
            if UI.button("ly_vis_" .. tostring(l.id), l.visible ~= false and "V" or "-", ix + 3, ly + 6, 20, 22, { active = l.visible ~= false, ghost = true, font = UI.fonts.xs, align = "center" }) then
                l.visible = not (l.visible ~= false)
                changed = true
            end

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(l.visible ~= false and UI.theme.text or UI.theme.text_muted)
            local kind_tag = (l.content and l.content.type) or "layer"
            local fx_n = (l.effects and #l.effects) or 0
            love.graphics.print(UI.truncate(UI.fonts.xs, l.name or "Layer", iw - 96), ix + 26, ly + 4)
            UI.set_color(UI.theme.text_muted)
            local meta = kind_tag .. (fx_n > 0 and (" · " .. fx_n .. " FX") or "") .. (l.guide_layer and " · GUIDE" or "")
            love.graphics.print(UI.truncate(UI.fonts.xs, meta, iw - 96), ix + 26, ly + 18)

            if hov and UI.pressed then
                ImageWS.selected_layer_id = l.id
                state.selected_fx_id = nil
            end

            -- Reorder & Delete buttons
            if UI.button("ly_up_" .. tostring(l.id), "↑", ix + iw - 68, ly + 6, 20, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) and idx < #layers then
                layers[idx], layers[idx + 1] = layers[idx + 1], layers[idx]
                changed = true
            end
            if UI.button("ly_dn_" .. tostring(l.id), "↓", ix + iw - 46, ly + 6, 20, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) and idx > 1 then
                layers[idx], layers[idx - 1] = layers[idx - 1], layers[idx]
                changed = true
            end
            if UI.button("ly_rm_" .. tostring(l.id), "×", ix + iw - 24, ly + 6, 21, 22, { danger = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("layer.delete", l.id)
                break
            end
        end
        ly = ly + row_h + 4
    end
    UI.set_clip()

    -- Bottom handoff button: Send Editable Artwork to Video Sequence (ST-09, responsive at 150% scale — S04-014!)
    local by = y + h - 32
    local send_lbl = (iw < 210) and "Send -> Video" or "Send Editable Artwork -> Video"
    if UI.button("img_send_vid", UI.truncate(UI.fonts.xs, send_lbl, iw - 10), ix, by, iw, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("comp.add_editable")
    end

    if changed then dispatch("nle.commit_live") end
end

local function draw_assets_panel(x, y, w, h, state, dispatch)
    local pad = 8
    local ix = x + pad
    local iw = w - pad * 2
    local cy = y + pad

    if UI.button("bin_imp", "+ Import Media to Bin…", ix, cy, iw, 26, { primary = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("media.import_bin")
    end
    cy = cy + 32

    -- Shared Editable Compositions
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print("COMPOSITIONS", ix, cy)
    cy = cy + 16
    local comps = (state.nle and state.nle.compositions) or {}
    for _, c in ipairs(comps) do
        local act = (state.status and state.status.active_comp_id == c.comp_id)
        UI.set_color(act and UI.theme.surface_active or UI.theme.surface)
        love.graphics.rectangle("fill", ix, cy, iw, 34)
        UI.dotted_rect(ix, cy, iw, 34)
        UI.set_color(UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, c.name or c.comp_id, iw - 68), ix + 6, cy + 4)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print(string.format("%dx%d · %dL", c.canvas_width or 0, c.canvas_height or 0, c.layers and #c.layers or 0), ix + 6, cy + 18)
        if UI.button("bin_op_c_" .. tostring(c.comp_id), "Open", ix + iw - 58, cy + 6, 52, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("comp.select", c.comp_id)
        end
        cy = cy + 38
    end

    cy = cy + 6
    UI.set_color(UI.theme.text_dim)
    love.graphics.print("PROJECT BIN ASSETS (" .. tostring(state.nle and state.nle.assets and #state.nle.assets or 0) .. ")", ix, cy)
    cy = cy + 16
    local assets = (state.nle and state.nle.assets) or {}
    if #assets == 0 then
        UI.set_color(UI.theme.text_muted)
        love.graphics.print("No media assets registered yet.", ix, cy + 4)
    else
        for _, a in ipairs(assets) do
            if cy + 36 > y + h - 4 then break end
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", ix, cy, iw, 34)
            UI.dotted_rect(ix, cy, iw, 34)
            UI.set_color(a.offline and UI.theme.danger or UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, (a.offline and "[OFF] " or "") .. (a.name or "Asset"), iw - 64), ix + 6, cy + 4)
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(string.format("%s · %dx%d", tostring(a.kind or "media"), a.width or 0, a.height or 0), ix + 6, cy + 18)
            if UI.button("bin_use_a_" .. tostring(a.id), "+Layer", ix + iw - 56, cy + 6, 50, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("layer.add_media_path", a.path)
            end
            cy = cy + 38
        end
    end
end

function ImageWS.draw(x, y, w, h, state, dispatch)
    -- Clamp dock widths cleanly for any logical viewport (including 1280x720 @ 150% -> 853x480! S04-014)
    local lw = math.max(176, math.min(math.floor(w * 0.26), ImageWS.left_w))
    local rw = math.max(224, math.min(math.floor(w * 0.33), ImageWS.right_w))
    local cx = x + lw
    local cw = math.max(220, w - lw - rw)
    local rx = cx + cw

    -- 1. Left Resizable Dock: Layers | Assets | Effects
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, lw, h)
    UI.dotted_vline(cx - 1, y, h)

    local tab_w = math.floor((lw - 16) / 3)
    for i, t in ipairs({ { "layers", "Layers" }, { "assets", "Assets" }, { "effects", "Effects" } }) do
        if UI.button("img_ltab_" .. t[1], t[2], x + 6 + (i - 1) * (tab_w + 2), y + 6, tab_w, 24, { active = ImageWS.left_tab == t[1], font = UI.fonts.xs, align = "center" }) then
            ImageWS.left_tab = t[1]
        end
    end
    UI.dotted_hline(x, y + 34, lw)
    if ImageWS.left_tab == "layers" then
        draw_layers_panel(x, y + 36, lw - 1, h - 36, state, dispatch)
    elseif ImageWS.left_tab == "assets" then
        draw_assets_panel(x, y + 36, lw - 1, h - 36, state, dispatch)
    else
        Library.draw(x, y + 36, lw - 1, h - 36, state, dispatch)
    end

    -- 2. Center Viewport (Composition strip + Canvas + Bottom Viewport Toolbar)
    local top_strip_h = 30
    local bot_strip_h = 32
    local vx, vy, vw, vh = cx, y + top_strip_h, cw, h - top_strip_h - bot_strip_h

    -- Top composition/tool strip
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", cx, y, cw, top_strip_h)
    UI.dotted_hline(cx, y + top_strip_h - 1, cw)
    local tx = cx + 8
    for _, tool in ipairs({ { "select", "Select" }, { "hand", "Hand" } }) do
        if UI.button("itool_" .. tool[1], tool[2], tx, y + 4, 58, 22, { active = ImageWS.tool == tool[1], font = UI.fonts.xs, align = "center" }) then
            ImageWS.tool = tool[1]
        end
        tx = tx + 62
    end
    -- Composition tabs
    local comps = (state.nle and state.nle.compositions) or {}
    for _, comp in ipairs(comps) do
        local act = (state.status and state.status.active_comp_id == comp.comp_id)
        local tw = math.min(130, UI.fonts.xs:getWidth(comp.name or comp.comp_id) + 16)
        if tx + tw > cx + cw - 8 then break end
        if UI.button("ctab_" .. tostring(comp.comp_id), UI.truncate(UI.fonts.xs, comp.name or comp.comp_id, tw - 10), tx, y + 4, tw, 22, { active = act, ghost = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("comp.select", comp.comp_id)
        end
        tx = tx + tw + 4
    end

    -- Canvas Viewport Background
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", vx, vy, vw, vh)

    local st = state.status or {}
    local target = ImageWS.resolve_target(state)

    if not st.has_user_media then
        -- Clean Empty Canvas State (HOME-01: zero hidden demo sphere!)
        local bx, by = math.floor(vx + vw * 0.5 - 170), math.floor(vy + vh * 0.5 - 64)
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", bx, by, 340, 128)
        UI.dotted_rect(bx, by, 340, 128)
        love.graphics.setFont(UI.fonts.sm)
        UI.set_color(UI.theme.text)
        love.graphics.printf("No Image Loaded", bx, by + 16, 340, "center")
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.printf("Drop an image onto the window or pick an action:", bx + 12, by + 40, 316, "center")
        if UI.button("emp_open", "Open Image…", bx + 16, by + 76, 100, 28, { primary = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("media.open_image")
        end
        if UI.button("emp_new", "New Canvas", bx + 122, by + 76, 96, 28, { font = UI.fonts.xs, align = "center" }) then
            dispatch("project.create_template", { template = "blank" })
        end
        if UI.button("emp_smp", "Load Sample", bx + 224, by + 76, 100, 28, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            dispatch("help.load_sample")
        end
    else
        local out_img = state.bridge and state.bridge.out_img
        local orig_img = state.bridge and state.bridge.orig_img
        if out_img then
            local iw, ih = out_img:getWidth(), out_img:getHeight()
            if ImageWS.fit_mode then
                ImageWS.zoom = math.min((vw - 32) / math.max(1, iw), (vh - 32) / math.max(1, ih))
            end
            local dw = iw * ImageWS.zoom
            local dh = ih * ImageWS.zoom
            local dx = math.floor(vx + (vw - dw) * 0.5 + ImageWS.pan_x)
            local dy = math.floor(vy + (vh - dh) * 0.5 + ImageWS.pan_y)

            UI.set_clip(vx, vy, vw, vh)
            -- Subtle transparency checkerboard behind image
            love.graphics.setColor(0.14, 0.14, 0.16, 1)
            love.graphics.rectangle("fill", dx, dy, dw, dh)
            love.graphics.setColor(1, 1, 1, 1)

            if ImageWS.compare_mode and orig_img then
                local sx = math.floor(dx + dw * ImageWS.compare_split)
                UI.set_clip(vx, vy, math.max(0, sx - vx), vh)
                love.graphics.draw(orig_img, dx, dy, 0, ImageWS.zoom, ImageWS.zoom)
                UI.set_clip(sx, vy, math.max(0, (vx + vw) - sx), vh)
                love.graphics.draw(out_img, dx, dy, 0, ImageWS.zoom, ImageWS.zoom)
                UI.set_clip(vx, vy, vw, vh)
                UI.set_color(UI.theme.accent or UI.theme.border_solid)
                love.graphics.rectangle("fill", sx - 1, dy, 2, dh)
                UI.pill("BEFORE", dx + 8, dy + 8, UI.theme.bg, UI.theme.text)
                UI.pill("AFTER", sx + 8, dy + 8, UI.theme.bg, UI.theme.accent or UI.theme.text)
            else
                love.graphics.draw(out_img, dx, dy, 0, ImageWS.zoom, ImageWS.zoom)
            end
            UI.dotted_rect(dx, dy, dw, dh)

            -- Viewport pointer interactions: compare divider, hand pan, or on-canvas layer transform drag!
            local in_vp = UI.in_rect(vx, vy, vw, vh)
            if in_vp and UI.pressed and UI.active_id == nil then
                local split_x = dx + dw * ImageWS.compare_split
                if ImageWS.compare_mode and math.abs(UI.mx - split_x) < 12 then
                    ImageWS._drag_mode = "split"
                elseif ImageWS.tool == "hand" or love.keyboard.isDown("space") then
                    ImageWS._drag_mode = "pan"
                    ImageWS._drag_mx, ImageWS._drag_my = UI.mx, UI.my
                    ImageWS._drag_orig_x, ImageWS._drag_orig_y = ImageWS.pan_x, ImageWS.pan_y
                elseif ImageWS.tool == "select" and target and target.layer then
                    target.layer.transform = target.layer.transform or { pos_x = 0, pos_y = 0, scale_x = 1, scale_y = 1, rotation_deg = 0 }
                    ImageWS._drag_mode = "transform"
                    ImageWS._drag_mx, ImageWS._drag_my = UI.mx, UI.my
                    ImageWS._drag_orig_x = target.layer.transform.pos_x or 0
                    ImageWS._drag_orig_y = target.layer.transform.pos_y or 0
                end
            end
            if ImageWS._drag_mode and UI.down then
                if ImageWS._drag_mode == "split" then
                    ImageWS.compare_split = math.max(0.05, math.min(0.95, (UI.mx - dx) / math.max(1, dw)))
                elseif ImageWS._drag_mode == "pan" then
                    ImageWS.fit_mode = false
                    ImageWS.pan_x = ImageWS._drag_orig_x + (UI.mx - ImageWS._drag_mx)
                    ImageWS.pan_y = ImageWS._drag_orig_y + (UI.my - ImageWS._drag_my)
                elseif ImageWS._drag_mode == "transform" and target and target.layer and target.layer.transform then
                    target.layer.transform.pos_x = ImageWS._drag_orig_x + (UI.mx - ImageWS._drag_mx) / math.max(1, dw)
                    target.layer.transform.pos_y = ImageWS._drag_orig_y + (UI.my - ImageWS._drag_my) / math.max(1, dh)
                    dispatch("nle.commit_live")
                end
            elseif ImageWS._drag_mode and not UI.down then
                ImageWS._drag_mode = nil
            end

            -- Optional Live Video/Image Scopes HUD (cached by rendered_revision!)
            if ImageWS.show_scopes and state.bridge then
                local sc_img = state.bridge:render_scope(ImageWS.scope_kind, 220, 110, st.rendered_revision or 0)
                if sc_img then
                    local sx_o, sy_o = vx + vw - 232, vy + vh - 134
                    UI.set_color(UI.theme.bg, 0.88)
                    love.graphics.rectangle("fill", sx_o - 4, sy_o - 20, 228, 134)
                    UI.solid_rect_outline(sx_o - 4, sy_o - 20, 228, 134, UI.theme.border_dotted)
                    local names = { "Histogram", "Luma Wave", "RGB Parade", "Vectorscope" }
                    love.graphics.setFont(UI.fonts.xs)
                    UI.set_color(UI.theme.text_dim)
                    love.graphics.print(names[ImageWS.scope_kind + 1] or "Scope", sx_o, sy_o - 17)
                    if UI.button("img_sc_next", "Next", sx_o + 178, sy_o - 19, 42, 16, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                        ImageWS.scope_kind = (ImageWS.scope_kind + 1) % 4
                    end
                    love.graphics.setColor(1, 1, 1, 1)
                    love.graphics.draw(sc_img, sx_o, sy_o)
                end
            end
            UI.set_clip()
        end
    end

    -- Viewport Bottom Bar: Fit | 1:1 | Compare | Scopes | Animate... (responsive for 150% scale — S04-014!)
    local by = vy + vh
    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", cx, by, cw, bot_strip_h)
    UI.dotted_hline(cx, by, cw)
    local compact_vp = (cw < 480)
    local bx = cx + 6
    if UI.button("vp_fit", "Fit", bx, by + 5, 34, 22, { active = ImageWS.fit_mode, font = UI.fonts.xs, align = "center" }) then
        ImageWS.reset_view()
    end
    bx = bx + 38
    if UI.button("vp_100", "1:1", bx, by + 5, 34, 22, { active = (not ImageWS.fit_mode and math.abs(ImageWS.zoom - 1.0) < 0.02), font = UI.fonts.xs, align = "center" }) then
        ImageWS.fit_mode = false; ImageWS.zoom = 1.0; ImageWS.pan_x = 0; ImageWS.pan_y = 0
    end
    bx = bx + 38
    local cmp_w = compact_vp and 46 or 64
    if UI.button("vp_cmp", compact_vp and "Cmp" or "Compare", bx, by + 5, cmp_w, 22, { active = ImageWS.compare_mode, font = UI.fonts.xs, align = "center" }) then
        ImageWS.compare_mode = not ImageWS.compare_mode
    end
    bx = bx + cmp_w + 4
    local scp_w = compact_vp and 46 or 58
    if UI.button("vp_scp", compact_vp and "Scp" or "Scopes", bx, by + 5, scp_w, 22, { active = ImageWS.show_scopes, font = UI.fonts.xs, align = "center" }) then
        ImageWS.show_scopes = not ImageWS.show_scopes
    end
    bx = bx + scp_w + 6

    local anim_w = compact_vp and 86 or 130
    local anim_lbl = compact_vp and "Animate…" or "Animate Artwork…"
    local info_avail = (cx + cw - anim_w - 12) - bx
    if info_avail > 64 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local info_s = string.format("%dx%d · %.0f%% · %.1fms", st.out_w or 0, st.out_h or 0, ImageWS.zoom * 100, st.last_render_ms or 0)
        love.graphics.print(UI.truncate(UI.fonts.xs, info_s, info_avail), bx, by + 9)
    end

    if UI.button("vp_anim_art", anim_lbl, cx + cw - anim_w - 6, by + 5, anim_w, 22, { primary = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("comp.animate_artwork")
    end

    -- 3. Right Resizable Dock: Universal Contextual Inspector
    Inspector.draw(rx, y, rw, h, target, state, dispatch)

    -- Dock splitter handles (resize left & right docks smoothly)
    local l_split_hov = UI.in_rect(cx - 4, y, 8, h) and UI.active_id == nil
    local r_split_hov = UI.in_rect(rx - 4, y, 8, h) and UI.active_id == nil
    if l_split_hov and UI.pressed then ImageWS._drag_mode = "resize_l" end
    if r_split_hov and UI.pressed then ImageWS._drag_mode = "resize_r" end
    if ImageWS._drag_mode == "resize_l" and UI.down then
        ImageWS.left_w = math.max(210, math.min(420, UI.mx - x))
    elseif ImageWS._drag_mode == "resize_r" and UI.down then
        ImageWS.right_w = math.max(280, math.min(520, (x + w) - UI.mx))
    end
    ImageWS._vp_rect = { x = vx, y = vy, w = vw, h = vh }
end

function ImageWS.on_wheel(wx, wy)
    if Library.on_wheel(wy) then return true end
    if Inspector.on_wheel(wy) then return true end
    if ImageWS._vp_rect and UI.in_rect(ImageWS._vp_rect.x, ImageWS._vp_rect.y, ImageWS._vp_rect.w, ImageWS._vp_rect.h) then
        ImageWS.fit_mode = false
        local f = wy > 0 and 1.15 or (1 / 1.15)
        ImageWS.zoom = math.max(0.1, math.min(16.0, ImageWS.zoom * f))
        return true
    end
    return false
end

return ImageWS
