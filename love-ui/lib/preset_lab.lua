-- First-Class Editable Preset Lab Workspace (Doc 3 §4.1–§4.6, P07/P08/P15)
-- Isolated draft workspace: edits, macros, stage reordering and previews NEVER mutate the open Image/Video project!

local UI        = require("lib.ui")
local Inspector = require("lib.inspector")
local Dialogs   = require("lib.dialogs")
local json      = require("lib.json")

local PresetLab = {}

PresetLab.state = {
    records = {},
    filter = "all", -- "all" | "builtin" | "user" | "favorites"
    selected_id = nil,
    draft = nil,           -- deep copy of PresetRecord being edited in isolation
    draft_dirty = false,
    draft_stage_idx = 1,
    draft_img = nil,
    draft_needs_render = true,
    use_current_image = true,
    last_preview_ctx = nil,
    list_scroll = 0,
    insp_scroll = 0,
    loaded = false,
}

local function deep_copy(v)
    return json.deep_copy(v)
end

local function make_draft_inspector_callbacks(st)
    return {
        eval_param = function(layer, key, def)
            local v = layer.params and layer.params[key]
            if v == nil then return def end
            return v
        end,
        kf_state = function() return nil end,
        toggle_kf = function() end,
        on_param_drag = function()
            st.draft_dirty = true
            st.draft_needs_render = true
        end,
    }
end

function PresetLab.reload(engine)
    local reply = engine:get_presets_v2()
    if reply and reply.presets then
        PresetLab.state.records = reply.presets
        PresetLab.state.loaded = true
        if not PresetLab.state.selected_id and #reply.presets > 0 then
            PresetLab.state.selected_id = reply.presets[1].preset_id
        end
    end
end

function PresetLab.open_draft_from_record(rec, fork_copy)
    local st = PresetLab.state
    local d = deep_copy(rec)
    if fork_copy or d.builtin then
        d.builtin = false
        local base_id = rec.preset_id or "custom"
        local stamp = os.time() % 100000
        d.name = (rec.name or "Preset") .. " (Custom)"
        d.preset_id = "usr:" .. (d.name:lower():gsub("[^a-z0-9]+", "_")) .. "_" .. tostring(stamp)
        d.revision = 1
        d.origin = { base_preset_id = base_id, base_revision = rec.revision or 1 }
    end
    st.draft = d
    st.draft_stage_idx = (#(d.stages or {}) > 0) and 1 or 0
    st.draft_dirty = fork_copy or false
    st.draft_needs_render = true
end

function PresetLab.create_draft_from_stack(name, stages)
    local st = PresetLab.state
    local stamp = os.time() % 100000
    local clean_stages = {}
    for i, l in ipairs(stages or {}) do
        clean_stages[#clean_stages + 1] = {
            local_id = "stage_" .. tostring(i),
            layer = deep_copy(l),
        }
    end
    st.draft = {
        format = "undithered.preset",
        schema_version = 2,
        preset_id = "usr:" .. (name:lower():gsub("[^a-z0-9]+", "_")) .. "_" .. tostring(stamp),
        revision = 1,
        name = name,
        description = "Custom multi-pass recipe captured from active stack",
        author = "User",
        kind = (#clean_stages > 1) and "effect_stack" or "effect",
        builtin = false,
        favorite = false,
        tags = { "custom" },
        requires_temporal = false,
        stages = clean_stages,
        macros = {},
    }
    st.draft_stage_idx = (#clean_stages > 0) and 1 or 0
    st.draft_dirty = true
    st.draft_needs_render = true
end

function PresetLab.draw(gx, gy, gw, gh, engine, catalog, cb)
    local st = PresetLab.state
    if not st.loaded then PresetLab.reload(engine) end

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", gx, gy, gw, gh)

    -- Header bar
    local hh = 46
    UI.dotted_hline(gx, gy + hh, gw)
    love.graphics.setFont(UI.fonts.title)
    UI.set_color(UI.theme.text)
    local hdr = st.draft and ("PRESET LAB: " .. (st.draft.name or "Draft") .. (st.draft_dirty and "*" or ""))
        or ("PRESET LIBRARY (" .. tostring(#st.records) .. ")")
    love.graphics.print(hdr, gx + 16, gy + 12)

    local bx = gx + gw - 16
    if st.draft then
        if UI.button("pl_close_d", "Back to Library", bx - 122, gy + 9, 122, 28, { ghost = true, align = "center", font = UI.fonts.xs }) then
            st.draft = nil
            st.draft_dirty = false
        end
        bx = bx - 130
        if UI.button("pl_save_new", "Save Copy", bx - 84, gy + 9, 84, 28, { ghost = true, align = "center", font = UI.fonts.xs }) then
            local copy = deep_copy(st.draft)
            copy.builtin = false
            copy.revision = 1
            copy.name = (copy.name or "Custom") .. " v2"
            copy.preset_id = "usr:" .. (copy.name:lower():gsub("[^a-z0-9]+", "_")) .. "_" .. tostring(os.time() % 10000)
            local res = engine:save_preset_v2(copy)
            if res and res.ok then
                PresetLab.reload(engine)
                st.draft = copy
                st.draft_dirty = false
                cb.notify("saved preset copy: " .. copy.name)
            else
                cb.notify("save failed: " .. tostring(res and res.error), true)
            end
        end
        bx = bx - 90
        if UI.button("pl_save", "Save Preset", bx - 96, gy + 9, 96, 28, { primary = true, align = "center", font = UI.fonts.xs }) then
            st.draft.builtin = false
            st.draft.revision = (st.draft.revision or 0) + 1
            local res = engine:save_preset_v2(st.draft)
            if res and res.ok then
                PresetLab.reload(engine)
                st.draft_dirty = false
                cb.notify("saved preset rev " .. tostring(st.draft.revision))
            else
                cb.notify("save failed: " .. tostring(res and res.error), true)
            end
        end
    else
        if UI.button("pl_imp", "Import .json", bx - 102, gy + 9, 102, 28, { ghost = true, align = "center", font = UI.fonts.xs }) then
            local path, dlg_err = Dialogs.open_file("Import Preset JSON", "Undithered Preset", "*.json")
            if dlg_err then cb.notify(dlg_err, true)
            elseif path then
                local f = io.open(path, "r")
                if f then
                    local raw = f:read("*a"); f:close()
                    local parsed = engine:parse_preset_json(raw)
                    if parsed and parsed.ok and parsed.preset then
                        PresetLab.open_draft_from_record(parsed.preset, true)
                        cb.notify("imported into Preset Lab draft")
                    else
                        cb.notify("import failed: " .. tostring(parsed and parsed.error), true)
                    end
                end
            end
        end
        bx = bx - 110
        if UI.button("pl_from_cur", "+ From Active Stack", bx - 140, gy + 9, 140, 28, { primary = true, align = "center", font = UI.fonts.xs }) then
            local stack = cb.get_active_stack()
            PresetLab.create_draft_from_stack("My Custom Look", stack)
        end
    end

    local body_y = gy + hh + 6
    local body_h = gh - hh - 10

    -- =======================================================================
    -- MODE A: DRAFT EDITOR (3 columns: Effect Stack | Isolated Preview | Inspector)
    -- =======================================================================
    if st.draft then
        local col1_w = 240
        local col3_w = 320
        local col2_w = math.max(200, gw - col1_w - col3_w - 28)
        local c1x = gx + 10
        local c2x = c1x + col1_w + 8
        local c3x = c2x + col2_w + 8

        -- Column 1: Recipe Stages + Macros + Apply
        UI.dotted_rect(c1x, body_y, col1_w, body_h)
        local cy = body_y + 10
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.print("RECIPE STAGES (" .. tostring(#(st.draft.stages or {})) .. ")", c1x + 10, cy)
        cy = cy + 18

        local stages = st.draft.stages or {}
        for i, stage in ipairs(stages) do
            local l = stage.layer or {}
            local is_sel = (st.draft_stage_idx == i)
            local rh = 26
            UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface)
            love.graphics.rectangle("fill", c1x + 8, cy, col1_w - 16, rh)
            if is_sel then UI.solid_rect_outline(c1x + 8, cy, col1_w - 16, rh, UI.theme.kf_active)
            else UI.dotted_rect(c1x + 8, cy, col1_w - 16, rh) end

            if UI.button("pl_en_" .. i, l.enabled and "*" or " ", c1x + 11, cy + 3, 18, 20, { ghost = true, active = l.enabled, font = UI.fonts.xs, align = "center" }) then
                l.enabled = not l.enabled; st.draft_dirty = true; st.draft_needs_render = true
            end
            if UI.in_rect(c1x + 30, cy, col1_w - 86, rh) and UI.pressed then
                st.draft_stage_idx = i
            end
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(is_sel and UI.theme.kf_active or UI.theme.text)
            local lbl = UI.truncate(UI.fonts.xs, (l.name or l.kind or "stage"):lower(), math.max(24, col1_w - 96))
            love.graphics.print(lbl, c1x + 33, cy + 6)
            if UI.button("pl_up_" .. i, "^", c1x + col1_w - 60, cy + 3, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and i > 1 then
                stages[i], stages[i - 1] = stages[i - 1], stages[i]
                st.draft_stage_idx = i - 1; st.draft_dirty = true; st.draft_needs_render = true
            end
            if UI.button("pl_dn_" .. i, "v", c1x + col1_w - 43, cy + 3, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) and i < #stages then
                stages[i], stages[i + 1] = stages[i + 1], stages[i]
                st.draft_stage_idx = i + 1; st.draft_dirty = true; st.draft_needs_render = true
            end
            if UI.button("pl_dl_" .. i, "x", c1x + col1_w - 26, cy + 3, 16, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                table.remove(stages, i)
                st.draft_stage_idx = math.min(st.draft_stage_idx, #stages)
                st.draft_dirty = true; st.draft_needs_render = true
                break
            end
            cy = cy + rh + 4
        end

        cy = cy + 6
        -- Quick add common recipe stages
        local bw = math.floor((col1_w - 22) * 0.5)
        for idx, k in ipairs({ "SpectralPhosphor", "Bloom", "ColorGrade", "FilmGrain", "CrtScanlines", "Dither" }) do
            local col = (idx - 1) % 2
            if UI.button("pl_add_" .. k, "+ " .. k:sub(1, 10):lower(), c1x + 8 + col * (bw + 6), cy, bw, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                local nl = cb.make_default_layer(k)
                stages[#stages + 1] = { local_id = "stage_" .. tostring(#stages + 1) .. "_" .. tostring(os.time() % 999), layer = nl }
                st.draft.stages = stages
                st.draft_stage_idx = #stages
                st.draft_dirty = true; st.draft_needs_render = true
            end
            if col == 1 then cy = cy + 26 end
        end

        -- Macros section with interactive authoring (+ Add Macro / Delete — QA-014!)
        cy = cy + 8
        UI.dotted_hline(c1x + 8, cy, col1_w - 16); cy = cy + 8
        love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.kf_active)
        love.graphics.print("MACRO KNOBS (" .. tostring(#(st.draft.macros or {})) .. ")", c1x + 10, cy)
        if UI.button("pl_mac_add", "+ Macro", c1x + col1_w - 64, cy - 2, 56, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            st.draft.macros = st.draft.macros or json.array()
            local sel_s = stages[st.draft_stage_idx]
            if sel_s and sel_s.layer then
                local sch = cb.find_effect_schema(sel_s.layer.kind)
                local target_p = nil
                for _, ps in ipairs((sch and sch.params) or {}) do
                    if ps.kind == "float" or ps.kind == "int" then target_p = ps; break end
                end
                local midx = #st.draft.macros + 1
                local mmin = (target_p and target_p.min) or 0.0
                local mmax = (target_p and target_p.max) or 1.0
                local mdef = (target_p and target_p.default_num) or 0.5
                st.draft.macros[midx] = json.object({
                    id = "macro_" .. tostring(midx),
                    label = target_p and target_p.label or ("Intensity " .. tostring(midx)),
                    min = mmin,
                    max = mmax,
                    default = mdef,
                    value = mdef,
                    targets = json.array({
                        json.object({
                            stage_local_id = sel_s.local_id or ("stage_" .. tostring(st.draft_stage_idx)),
                            param = target_p and target_p.id or "opacity",
                            scale = 1.0,
                            offset = 0.0,
                        }),
                    }),
                })
                st.draft_dirty = true; st.draft_needs_render = true
            end
        end
        cy = cy + 20
        for mi, m in ipairs(st.draft.macros or {}) do
            local nv, ch, sh = UI.slider("pl_mac_" .. mi, m.label or m.id, m.value ~= nil and m.value or (m.default or 0.5), m.min or 0, m.max or 1, c1x + 8, cy, col1_w - 36, { default = m.default or 0.5 })
            if UI.button("pl_mac_d_" .. mi, "x", c1x + col1_w - 24, cy + 4, 16, 18, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                table.remove(st.draft.macros, mi)
                st.draft_dirty = true; st.draft_needs_render = true
                break
            end
            if ch then m.value = nv; st.draft_dirty = true; st.draft_needs_render = true end
            cy = cy + sh
        end

        -- Bottom Apply to Active Workspace buttons + Explicit Target Breadcrumb (QA-032!)
        local tgt = (cb.get_fx_target and cb.get_fx_target()) or { ok = true, label = "Active FX Stack" }
        local ab_y = body_y + body_h - 88
        UI.dotted_hline(c1x + 8, ab_y - 4, col1_w - 16)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(tgt.ok and UI.theme.text_dim or UI.theme.kf_active)
        local t_lbl = UI.truncate(UI.fonts.xs, (tgt.ok and "TARGET: " or "NO TARGET: ") .. tostring(tgt.label or ""), math.max(24, col1_w - 20))
        love.graphics.print(t_lbl, c1x + 10, ab_y)
        if UI.button("pl_app_append", "Append to Active Stack", c1x + 8, ab_y + 20, col1_w - 16, 26, { primary = tgt.ok, ghost = not tgt.ok, align = "center", font = UI.fonts.xs }) then
            cb.apply_preset_record(st.draft, "append")
        end
        if UI.button("pl_app_rep", "Replace Active Stack", c1x + 8, ab_y + 52, col1_w - 16, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
            cb.apply_preset_record(st.draft, "replace")
        end

        -- Column 2: Isolated Live Preview Canvas (Video-aware current frame or Image or Studio Chart — QA-031!)
        UI.dotted_rect(c2x, body_y, col2_w, body_h)
        local pctx = (cb.get_preview_context and cb.get_preview_context()) or { workspace = "image", frame = 0, source_name = "" }
        local is_vid_ws = (pctx.workspace == "video")
        local ctx_sig = tostring(pctx.workspace) .. ":" .. tostring(pctx.frame or 0) .. ":" .. tostring(pctx.source_name or "") .. ":" .. tostring(pctx.state_rev or 0)
        if st.last_preview_ctx ~= ctx_sig then
            st.last_preview_ctx = ctx_sig
            st.draft_needs_render = true
        end
        local src_t_y = body_y + 8
        local cur_src_lbl = is_vid_ws and ("Video Frame #" .. tostring(pctx.frame or 0)) or "Current Image"
        local cur_btn_w = is_vid_ws and 136 or 110
        if UI.button("pl_src_cur", cur_src_lbl, c2x + 10, src_t_y, cur_btn_w, 22, { active = st.use_current_image, ghost = not st.use_current_image, font = UI.fonts.xs, align = "center" }) then
            st.use_current_image = true; st.draft_needs_render = true
        end
        if UI.button("pl_src_tst", "Studio Test Chart", c2x + 10 + cur_btn_w + 6, src_t_y, 126, 22, { active = not st.use_current_image, ghost = st.use_current_image, font = UI.fonts.xs, align = "center" }) then
            st.use_current_image = false; st.draft_needs_render = true
        end
        if UI.button("pl_exp_json", "Export .undither-preset.json", c2x + col2_w - 196, src_t_y, 186, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            local p, dlg_err = Dialogs.save_file("Export Preset v2", "look.undither-preset.json", "Undithered Preset", "*.json")
            if dlg_err then cb.notify(dlg_err, true)
            elseif p then
                local f = io.open(p, "w")
                if f then f:write(json.encode(st.draft)); f:close(); cb.notify("exported preset json") end
            end
        end

        if st.draft_needs_render then
            st.draft_img = engine:render_preset_draft(st.draft, st.use_current_image, 480, 320)
            st.draft_needs_render = false
        end
        if st.draft_img then
            local pw, ph = st.draft_img:getDimensions()
            local avail_w, avail_h = col2_w - 24, body_h - 72
            local sc = math.min(avail_w / pw, avail_h / ph)
            local dw, dh = pw * sc, ph * sc
            local ix = math.floor(c2x + (col2_w - dw) * 0.5)
            local iy = math.floor(body_y + 38 + (avail_h - dh) * 0.5)
            love.graphics.setColor(1, 1, 1, 1)
            love.graphics.draw(st.draft_img, ix, iy, 0, sc, sc)
            UI.dotted_rect(ix - 1, iy - 1, dw + 2, dh + 2)
        end
        -- Source readout footer under preview canvas (QA-031)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local src_base = (pctx.source_name and pctx.source_name:match("([^/]+)$")) or pctx.source_name or ""
        local src_note = st.use_current_image
            and (is_vid_ws and ("PREVIEW SOURCE: Video Frame #" .. tostring(pctx.frame or 0) .. (src_base ~= "" and (" · " .. src_base) or "") .. " (480x320 draft)")
                 or ("PREVIEW SOURCE: Current Image" .. (src_base ~= "" and (" · " .. src_base) or "") .. " (480x320 draft)"))
            or "PREVIEW SOURCE: Studio Test Chart (480x320 draft)"
        love.graphics.printf(src_note, c2x + 12, body_y + body_h - 22, col2_w - 24, "center")

        -- Column 3: Schema-Driven Inspector for Selected Stage
        UI.dotted_rect(c3x, body_y, col3_w, body_h)
        local sel_stage = stages[st.draft_stage_idx]
        if sel_stage and sel_stage.layer then
            local l = sel_stage.layer
            local schema = cb.find_effect_schema(l.kind)
            UI.set_clip(c3x + 2, body_y + 2, col3_w - 4, body_h - 4)
            local iy = body_y + 10 - st.insp_scroll
            love.graphics.setFont(UI.fonts.sm); UI.set_color(UI.theme.kf_active)
            love.graphics.print("STAGE: " .. (l.name or l.kind), c3x + 10, iy); iy = iy + 22
            local op, cop, hop = UI.slider("pl_op", "stage opacity", l.opacity or 1.0, 0.0, 1.0, c3x + 10, iy, col3_w - 20, { default = 1.0 })
            if cop then l.opacity = op; st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + hop
            local chg, ph = Inspector.draw_layer_params(l, schema, c3x + 10, iy, col3_w - 20, make_draft_inspector_callbacks(st))
            if chg then st.draft_dirty = true; st.draft_needs_render = true end
            iy = iy + ph
            -- Nested Dither Stage Controls right inside Preset Lab (QA-014!)
            if l.kind == "Dither" and l.dither_config and l.dither_config.dither then
                local dc = l.dither_config
                love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_muted)
                love.graphics.print("── DITHER ENGINE (" .. tostring(dc.dither.algorithm) .. ")", c3x + 10, iy + 2); iy = iy + 18
                local algos = (catalog and catalog.algorithms) or {}
                if #algos > 0 then
                    local cur_i = 1
                    for ai, a in ipairs(algos) do if a.id == dc.dither.algorithm then cur_i = ai; break end end
                    local abw = math.floor((col3_w - 26) * 0.5)
                    if UI.button("pl_da_p", "< prev algo", c3x + 10, iy, abw, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                        local ni = ((cur_i - 2) % #algos) + 1
                        dc.dither.algorithm = algos[ni].id
                        if dc.dither.algorithm == "SpectralPhosphor" and not dc.dither.spectral then
                            dc.dither.spectral = Inspector.default_spectral_settings()
                        end
                        st.draft_dirty = true; st.draft_needs_render = true
                    end
                    if UI.button("pl_da_n", "next algo >", c3x + 10 + abw + 6, iy, col3_w - 20 - abw - 6, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
                        local ni = (cur_i % #algos) + 1
                        dc.dither.algorithm = algos[ni].id
                        if dc.dither.algorithm == "SpectralPhosphor" and not dc.dither.spectral then
                            dc.dither.spectral = Inspector.default_spectral_settings()
                        end
                        st.draft_dirty = true; st.draft_needs_render = true
                    end
                    iy = iy + 28
                end
                local spv, csp, hsp = UI.slider("pl_d_sp", "spread", dc.dither.spread or 0.45, 0.0, 2.0, c3x + 10, iy, col3_w - 20, { default = 0.45 })
                if csp then dc.dither.spread = spv; st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + hsp
                local tbv, ctb, htb = UI.slider("pl_d_tb", "threshold bias", dc.dither.threshold_bias or 0.0, -0.5, 0.5, c3x + 10, iy, col3_w - 20, { default = 0.0 })
                if ctb then dc.dither.threshold_bias = tbv; st.draft_dirty = true; st.draft_needs_render = true end; iy = iy + htb
                if dc.dither.algorithm == "SpectralPhosphor" then
                    dc.dither.spectral = dc.dither.spectral or Inspector.default_spectral_settings()
                    local s_sch = cb.find_effect_schema("SpectralPhosphor")
                    local schg, sph = Inspector.draw_spectral_dither(dc.dither.spectral, s_sch, c3x + 10, iy, col3_w - 20, nil)
                    if schg then st.draft_dirty = true; st.draft_needs_render = true end
                    iy = iy + sph
                end
            end
            if schema.supports_gradient then
                local ng, gchg, gh_ed = Inspector.draw_gradient_editor("pl_grad_" .. st.draft_stage_idx, l.gradient, c3x + 10, iy, col3_w - 20, nil)
                if gchg then l.gradient = ng; st.draft_dirty = true; st.draft_needs_render = true end
                iy = iy + gh_ed
            end
            if schema.supports_mask then
                local mchg, mh = Inspector.draw_mask_editor(l, c3x + 10, iy, col3_w - 20)
                if mchg then st.draft_dirty = true; st.draft_needs_render = true end
                iy = iy + mh
            end
            UI.set_clip(nil)
        else
            love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_muted)
            love.graphics.print("Select or add a stage on the left.", c3x + 12, body_y + 16)
        end
        return
    end

    -- =======================================================================
    -- MODE B: PRESET LIBRARY BROWSER
    -- =======================================================================
    local fy = body_y + 4
    local fx = gx + 14
    for _, ftab in ipairs({ { "all", "All" }, { "builtin", "Built-in" }, { "user", "My Presets" }, { "favorites", "Favorites" } }) do
        if UI.button("pl_f_" .. ftab[1], ftab[2], fx, fy, 88, 24, { active = st.filter == ftab[1], ghost = st.filter ~= ftab[1], align = "center", font = UI.fonts.xs }) then
            st.filter = ftab[1]; st.list_scroll = 0
        end
        fx = fx + 94
    end

    local list = {}
    for _, rec in ipairs(st.records) do
        local keep = (st.filter == "all")
            or (st.filter == "builtin" and rec.builtin)
            or (st.filter == "user" and not rec.builtin)
            or (st.filter == "favorites" and rec.favorite)
        if keep then list[#list + 1] = rec end
    end

    local list_y = fy + 32
    local list_h = body_h - 40
    local detail_w = 290
    local grid_w = math.max(220, gw - detail_w - 32)
    local cols = math.max(2, math.floor((grid_w - 16) / 210))
    local gap = 10
    local card_w = math.floor((grid_w - gap * (cols + 1)) / cols)
    local card_h = 98

    UI.set_clip(gx + 10, list_y, grid_w, list_h)
    local sel_rec = nil
    for i, rec in ipairs(list) do
        local r0 = math.floor((i - 1) / cols)
        local c0 = (i - 1) % cols
        local cx = gx + 14 + c0 * (card_w + gap)
        local cy = list_y + 4 + r0 * (card_h + gap) - st.list_scroll
        local is_sel = (st.selected_id == rec.preset_id)
        if is_sel then sel_rec = rec end
        if cy + card_h >= list_y - 20 and cy <= list_y + list_h + 20 then
            local hov = UI.in_rect(cx, cy, card_w, card_h)
            if hov and UI.pressed then st.selected_id = rec.preset_id; sel_rec = rec end
            UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
            love.graphics.rectangle("fill", cx, cy, card_w, card_h)
            if is_sel then UI.solid_rect_outline(cx, cy, card_w, card_h, UI.theme.kf_active) else UI.dotted_rect(cx, cy, card_w, card_h) end
            love.graphics.setFont(UI.fonts.sm)
            UI.set_color(is_sel and UI.theme.kf_active or UI.theme.text)
            local nm = UI.truncate(UI.fonts.sm, rec.name or rec.preset_id, math.max(24, card_w - 20))
            love.graphics.print(nm, cx + 10, cy + 8)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_muted)
            local meta = string.format("%d pass%s · %s · r%d", #(rec.stages or {}), (#(rec.stages or {}) == 1 and "" or "es"), rec.builtin and "factory" or "user", rec.revision or 1)
            love.graphics.print(UI.truncate(UI.fonts.xs, meta, math.max(24, card_w - 20)), cx + 10, cy + 30)
            local desc = UI.truncate(UI.fonts.xs, rec.description or "", math.max(40, (card_w - 20) * 1.9))
            love.graphics.printf(desc, cx + 10, cy + 50, card_w - 20)
        end
    end
    UI.set_clip(nil)

    -- Right Details & Explicit Actions Pane (dynamic wrapped line heights -> zero overlap!)
    local dx = gx + grid_w + 18
    UI.dotted_rect(dx, list_y, detail_w, list_h)
    if not sel_rec and #list > 0 then sel_rec = list[1]; st.selected_id = sel_rec.preset_id end
    if sel_rec then
        local dy = list_y + 12
        local inner_w = detail_w - 24
        love.graphics.setFont(UI.fonts.title); UI.set_color(UI.theme.text)
        local t_str = sel_rec.name or "Preset"
        local _, t_lines = UI.fonts.title:getWrap(t_str, inner_w)
        love.graphics.printf(t_str, dx + 12, dy, inner_w)
        dy = dy + math.max(1, #t_lines) * UI.fonts.title:getHeight() + 8

        love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_dim)
        local d_str = sel_rec.description or ""
        local _, d_lines = UI.fonts.xs:getWrap(d_str, inner_w)
        love.graphics.printf(d_str, dx + 12, dy, inner_w)
        dy = dy + math.max(1, #d_lines) * (UI.fonts.xs:getHeight() + 2) + 10

        UI.set_color(UI.theme.text_muted)
        local id_str = "ID: " .. tostring(sel_rec.preset_id or "")
        local _, id_lines = UI.fonts.xs:getWrap(id_str, inner_w)
        love.graphics.printf(id_str, dx + 12, dy, inner_w)
        dy = dy + math.max(1, #id_lines) * (UI.fonts.xs:getHeight() + 1) + 4
        love.graphics.print(string.format("Stages: %d | Temporal: %s", #(sel_rec.stages or {}), sel_rec.requires_temporal and "yes" or "no"), dx + 12, dy); dy = dy + 22

        for idx, s in ipairs(sel_rec.stages or {}) do
            love.graphics.setColor(0.85, 0.85, 0.85, 1)
            love.graphics.print(string.format("  %d. %s", idx, (s.layer and (s.layer.name or s.layer.kind)) or "?"), dx + 12, dy)
            dy = dy + 16
        end
        dy = dy + 10
        local tgt = (cb.get_fx_target and cb.get_fx_target()) or { ok = true, label = "Active FX Stack" }
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(tgt.ok and UI.theme.text_dim or UI.theme.kf_active)
        local tline = (tgt.ok and "TARGET: " or "NO TARGET: ") .. tostring(tgt.label or "")
        local _, tl_lines = UI.fonts.xs:getWrap(tline, inner_w)
        love.graphics.printf(tline, dx + 12, dy, inner_w)
        dy = dy + math.max(1, #tl_lines) * (UI.fonts.xs:getHeight() + 2) + 8

        if UI.button("pl_act_app", "Append to Active Workspace", dx + 12, dy, detail_w - 24, 28, { primary = tgt.ok, ghost = not tgt.ok, align = "center", font = UI.fonts.xs }) then
            cb.apply_preset_record(sel_rec, "append")
        end; dy = dy + 34
        if UI.button("pl_act_rep", "Replace Active Stack", dx + 12, dy, detail_w - 24, 26, { ghost = true, align = "center", font = UI.fonts.xs }) then
            cb.apply_preset_record(sel_rec, "replace")
        end; dy = dy + 32
        local edit_lbl = sel_rec.builtin and "Fork & Edit Copy in Lab..." or "Edit in Preset Lab..."
        if UI.button("pl_act_ed", edit_lbl, dx + 12, dy, detail_w - 24, 28, { align = "center", font = UI.fonts.xs }) then
            PresetLab.open_draft_from_record(sel_rec, sel_rec.builtin)
        end; dy = dy + 34
        if not sel_rec.builtin then
            if UI.button("pl_act_del", "Delete User Preset", dx + 12, dy, detail_w - 24, 24, { danger = true, align = "center", font = UI.fonts.xs }) then
                if engine:delete_preset_v2(sel_rec.preset_id) then
                    st.selected_id = nil
                    PresetLab.reload(engine)
                    cb.notify("deleted user preset")
                end
            end
        end
    end
end

function PresetLab.on_wheel(wy)
    local st = PresetLab.state
    if st.draft then
        st.insp_scroll = math.max(0, st.insp_scroll - wy * 34)
    else
        st.list_scroll = math.max(0, st.list_scroll - wy * 44)
    end
end

return PresetLab
