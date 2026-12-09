-- Procedural Electronic Material Synthesis Contextual Inspector (EM-19, §15.2)
-- Matches Ditherall's exact dark monochrome monospace UI (`lib/ui.lua`).
-- Exposes non-destructive Master controls (synced to animatable `fx.params`),
-- Preset selector, 13 Live Output Probes, Quality Tier, Material Mode,
-- all 10 collapsible advanced foldouts, plus Reset / Make Variation / Freeze Frame actions.

local UI = require("lib.ui")

local EmInspector = {}

EmInspector._foldouts = {} -- [fx_id .. ":" .. sec] = bool

local PRESET_OPTS = {
    { value = "electronic_material.spectral_orb.v1",              label = "Spectral Sequence (576f)" },
    { value = "electronic_material.seamless_orb.v1",              label = "Seamless Spectral (120f)" },
    { value = "electronic_material.granular_spectral_surface.v1", label = "Granular Spectral" },
    { value = "electronic_material.raster_weave_chromatic.v1",    label = "Raster Weave Chromatic" },
    { value = "electronic_material.spectral_silhouette.v1",       label = "Spectral Silhouette" },
    { value = "electronic_material.analog_raster_breakdown.v1",   label = "Analog Breakdown" },
    { value = "electronic_material.optical_rescan_material.v1",   label = "Optical Rescan" },
    { value = "electronic_material.optical_feedback_orb.v1",      label = "Optical Feedback" },
    { value = "electronic_material.red_green_electronic.v1",      label = "Red-Green Material" },
    { value = "electronic_material.clean_spectral_display.v1",    label = "Clean Display" },
}

local PROBE_OPTS = {
    { value = "combined",       label = "Combined" },
    { value = "foreground",     label = "FG" },
    { value = "background",     label = "BG" },
    { value = "mask",           label = "Mask" },
    { value = "sdf",            label = "SDF" },
    { value = "fg_phase",       label = "FG Phase" },
    { value = "grain",          label = "Grain" },
    { value = "quant_error",    label = "Q-Err" },
    { value = "silhouettes",    label = "Rims" },
    { value = "raster_weave",   label = "Weave" },
    { value = "beam_emission",  label = "Beam" },
    { value = "analog_signal",  label = "Analog" },
    { value = "pre_rescan_hdr", label = "HDR" },
}

local QUALITY_OPTS = {
    { value = "draft",  label = "Draft" },
    { value = "normal", label = "Normal" },
    { value = "high",   label = "High" },
}

local MODE_OPTS = {
    { value = "generate",     label = "Generate" },
    { value = "replace_fill", label = "ReplaceFill" },
    { value = "recolor",      label = "Recolor" },
    { value = "blend",        label = "Blend" },
}

local SHAPE_OPTS = {
    { value = "circle_sdf",       label = "Circle" },
    { value = "rounded_rect_sdf", label = "Rect" },
    { value = "ellipse_sdf",      label = "Ellipse" },
    { value = "ring_sdf",         label = "Ring" },
    { value = "source_alpha",     label = "SrcAlpha" },
    { value = "source_luma",      label = "SrcLuma" },
}

local FIELD_OPTS = {
    { value = "linear",          label = "Linear" },
    { value = "radial",          label = "Radial" },
    { value = "angular",         label = "Angular" },
    { value = "diamond",         label = "Diamond" },
    { value = "spiral",          label = "Spiral" },
    { value = "distance_driven", label = "SDF" },
    { value = "source_driven",   label = "Source" },
}

local SHAPER_OPTS = {
    { value = "none",    label = "None" },
    { value = "soft",    label = "Soft" },
    { value = "clip",    label = "Clip" },
    { value = "fold",    label = "Fold" },
    { value = "wrap",    label = "Wrap" },
    { value = "rectify", label = "Rect" },
}

local INTERP_OPTS = {
    { value = "ok_lab",     label = "OKLab (Perceptual)" },
    { value = "ncs",        label = "NCS (Natural / Novel)" },
    { value = "munsell",    label = "Munsell (H V/C)" },
    { value = "ostwald",    label = "Ostwald (24-Hue)" },
    { value = "pccs",       label = "PCCS (12-Tone)" },
    { value = "din6164",    label = "DIN 6164 (T:S:D)" },
    { value = "cie_lab",    label = "CIELAB (L*a*b*)" },
    { value = "cie_luv",    label = "CIELUV (L*u*v*)" },
    { value = "jz_az_bz",   label = "JzAzBz (HDR)" },
    { value = "hsluv",      label = "HSLuv (Uniform)" },
    { value = "ryb",        label = "RYB (Painter Wheel)" },
    { value = "linear_rgb", label = "Linear RGB" },
    { value = "srgb",       label = "sRGB" },
}

local TIME_MODE_OPTS = {
    { value = "locked",              label = "Locked" },
    { value = "drift",               label = "Drift" },
    { value = "evolve",              label = "Evolve" },
    { value = "periodic_quadrature", label = "LoopQuad" },
    { value = "frame_static",        label = "Static" },
}

local QUANT_STAGE_OPTS = {
    { value = "before_palette", label = "Pre-Pal" },
    { value = "after_palette",  label = "Post-Pal" },
}

local WEAVE_INTF_OPTS = {
    { value = "add",        label = "Add" },
    { value = "multiply",   label = "Mul" },
    { value = "difference", label = "Diff" },
    { value = "cross_pm",   label = "X-PM" },
    { value = "weave",      label = "Weave" },
    { value = "beat",       label = "Beat" },
}

local ALIAS_OPTS = {
    { value = "clean",     label = "Clean" },
    { value = "optical",   label = "Optical" },
    { value = "raw_alias", label = "Raw" },
}

local RASTER_MODE_OPTS = {
    { value = "inverse_phase_field",   label = "PhaseField" },
    { value = "forward_scan_geometry", label = "ForwardGeo" },
}

local function draw_foldout_header(fid, sec_id, label, x, cy, w)
    local key = tostring(fid) .. ":" .. sec_id
    local open = EmInspector._foldouts[key] == true
    UI.set_color(UI.theme.bg_elev or UI.theme.bg)
    love.graphics.rectangle("fill", x, cy, w, 20)
    UI.dotted_rect(x, cy, w, 20)
    local hov = UI.in_rect(x, cy, w, 20) and UI.active_id == nil
    if hov and UI.pressed then
        open = not open
        EmInspector._foldouts[key] = open
    end
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(open and (UI.theme.accent or UI.theme.text) or UI.theme.text)
    love.graphics.print((open and "▾ " or "▸ ") .. label, x + 5, cy + 3)
    return cy + 22, open
end

local function ensure_em_table(fx)
    if type(fx.electronic_material) ~= "table" then
        fx.electronic_material = {
            version = 1,
            preset_id = (fx.string_params and fx.string_params.preset_id) or "electronic_material.granular_spectral_surface.v1",
            seed = 871263,
            mode = "recolor",
            quality = "normal",
            probe = "combined",
            shape = { kind = "source_alpha", center_u = 0.54, center_v = 0.49, radius_width = 0.395, feather_ref_px = 1.5, enable_background = false, invert_mask = false, aspect = 1.0, rotation_deg = 0.0, ring_inner_ratio = 0.55, source_guide_phase_depth = 0.18, recolor_mix = 0.72 },
            fg = { field_kind = "linear", angle_deg = -28, frequency = 1.12, phase0 = 0.16, rate_tps = 0.5, shaper = "none", fold_gain = 1.0, fold_mix = 0.0, interp_space = "ok_lab", saturation = 1.1, emission_gain = 1.0, time_mode = "evolve", quant_stage = "before_palette", quant_levels = 20, quant_mix = 0.55, gabor_wavelength_px = 4.0, gabor_angle_deg = 12.0, spark_intensity = 0.28, pit_depth = 0.18, grain_scale = 1.0 },
            bg = { field_kind = "linear", angle_deg = 64, frequency = 0.74, phase0 = 0.54, rate_tps = -0.323, shaper = "none", fold_gain = 1.0, fold_mix = 0.0, interp_space = "ok_lab", saturation = 1.04, emission_gain = 0.85, palette_mix_b = 0.22, palette_mix_c = 0.0, time_mode = "evolve", quant_stage = "before_palette", quant_levels = 13, quant_mix = 0.50, gabor_wavelength_px = 5.5, gabor_angle_deg = 8.0, spark_intensity = 0.04, pit_depth = 0.68, grain_scale = 1.0, top_band_opacity = 0.0 },
            silhouette = { enabled = true, spatial_recursion_count = 0, recursion_scale_step = 1.015, recursion_alpha_decay = 0.72 },
            weave = { enabled = true, grid_a_pitch_px = 5.2, grid_a_angle_deg = 0.0, grid_b_pitch_px = 5.8, grid_b_angle_deg = 4.0, cross_pitch_px = 11.0, interference = "multiply", alias_mode = "clean", beat_weave_mix = 0.32, post_mask_amount = 0.0 },
            deflection = { enabled = true, render_mode = "inverse_phase_field", constant_output_width = false, pitch_px = 76.0, width_px = 4.0, angle_deg = 90.0, beam_gain = 1.7, beam_mix = 0.0, guide_px = 16.0, column_px = 24.0, ripple_px = 5.0, jitter_px = 1.8, invert_guide = false },
            analog = { enabled = true, overdrive_mix = 0.02, overdrive_gain = 1.55, shoulder_k = 0.18, ringing_gain = 0.25, slew_limit_per_px = 0.0, bandwidth_radius_px = 0.3, crosstalk = 0.12 },
            optical = { enabled = true, fine_radius_px = 1.8, fine_strength = 0.18, fine_threshold = 0.65, wide_radius_px = 18.0, wide_strength = 0.03, wide_threshold = 1.0, exposure_ev = 0.0 },
            rescan = { enabled = true, border_enabled = true, triad_pitch_px = 5.4, mask_amount = 0.16, scan_strength = 0.04, sensor_angle_deg = 0.32, optical_blur_px = 0.45, camera_exposure_ev = 0.0, sensor_noise = 0.015 },
            collapse = { enabled = true, scale_y = 1.0, center_y = 0.48, source_visibility = 1.0, residual_gain = 0.0, horiz_jitter_px = 0.0 },
            feedback = { enabled = false, retention = 0.28, scale = 1.006, rotate_deg = 0.3, translate_x_px = 1.0, color_fold = 0.10, soft_limit = 2.5 },
            envelopes = { use_envelopes = true, seamless_loop = false, loop_period_frames = 576 },
            masters = {
                material_amount = 1.0, fg_phase_offset = 0.0, bg_phase_offset = 0.0,
                fg_speed_multiplier = 1.0, bg_speed_multiplier = 1.0,
                texture_amount = 1.0, texture_directional = 1.0,
                silhouette_distance = 1.0, silhouette_visibility = 1.0,
                raster_amount = 1.0, breakdown_amount = 1.0,
                glare_amount = 1.0, rescan_amount = 1.0,
                intro_enabled = true, outro_enabled = true, freeze_frame = -1,
            },
        }
    end
    local em = fx.electronic_material
    em.masters = em.masters or {}
    em.shape = em.shape or {}
    em.fg = em.fg or {}
    em.bg = em.bg or {}
    em.silhouette = em.silhouette or {}
    em.weave = em.weave or {}
    em.deflection = em.deflection or {}
    em.analog = em.analog or {}
    em.optical = em.optical or {}
    em.rescan = em.rescan or {}
    em.collapse = em.collapse or {}
    em.feedback = em.feedback or {}
    em.envelopes = em.envelopes or {}
    return em
end

function EmInspector.draw(fx, fx_ctx, x, cy, w, state, dispatch, anim_slider, open_prop_driver)
    local em = ensure_em_table(fx)
    local fid = fx.id or 0
    local uid = "em_" .. tostring(fid) .. "_"
    local dirty = false
    fx.params = fx.params or {}
    fx.string_params = fx.string_params or {}

    local function sync_master(key, val)
        em.masters[key] = val
        fx.params[key] = val
        dirty = true
    end

    local function draw_master_slider(key, label, def, lo, hi, opts)
        local cur = fx.params[key]
        if cur == nil then cur = em.masters[key] end
        if cur == nil then cur = def end
        if anim_slider then
            local nv, ch, h = anim_slider(uid .. key, label, key, cur, lo, hi, x, cy, w, opts or {})
            if ch then sync_master(key, nv) end
            cy = cy + (h or 22)
        else
            local nv, ch, h = UI.slider(uid .. key, label, cur, lo, hi, x, cy, w, opts or {})
            if ch then sync_master(key, nv) end
            cy = cy + (h or 22)
        end
    end

    -- Header bar: Preset + Output Probe + Quality + Mode
    local pr_v, pr_ch, pr_h = UI.switcher(uid .. "preset", "Preset", PRESET_OPTS, em.preset_id or PRESET_OPTS[1].value, x, cy, w)
    if pr_ch and pr_v ~= em.preset_id then
        em.preset_id = pr_v
        fx.string_params.preset_id = pr_v
        if dispatch then
            dispatch("em.apply_preset", {
                comp_id = fx_ctx and fx_ctx.comp_id,
                scope = fx_ctx and fx_ctx.scope or "image",
                owner_id = fx_ctx and fx_ctx.owner_id or 0,
                effect_id = fid,
                preset_id = pr_v,
            })
        end
    end
    cy = cy + (pr_h or 24)

    local pb_v, pb_ch, pb_h = UI.switcher(uid .. "probe", "Output / Probe", PROBE_OPTS, em.probe or "combined", x, cy, w)
    if pb_ch then
        em.probe = pb_v
        fx.string_params.probe = pb_v
        dirty = true
    end
    cy = cy + (pb_h or 24)

    local half_w = math.floor((w - 4) * 0.5)
    local q_v, q_ch, q_h = UI.switcher(uid .. "qual", "Quality", QUALITY_OPTS, em.quality or "normal", x, cy, half_w)
    if q_ch then
        em.quality = q_v
        fx.string_params.quality = q_v
        dirty = true
    end
    local m_v, m_ch, m_h = UI.switcher(uid .. "mode", "Mode", MODE_OPTS, em.mode or "generate", x + half_w + 4, cy, w - half_w - 4)
    if m_ch then
        em.mode = m_v
        fx.string_params.mode = m_v
        dirty = true
    end
    cy = cy + math.max(q_h or 24, m_h or 24) + 2

    -- Quick Action Strip (§15.2 & §16.5): Reset | Variation | Freeze/Live
    local btn_w = math.floor((w - 8) / 3)
    if UI.button(uid .. "reset_btn", "Reset", x, cy, btn_w, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Reset all Electronic Material controls to the selected preset defaults" }) then
        if dispatch then
            dispatch("em.apply_preset", {
                comp_id = fx_ctx and fx_ctx.comp_id,
                scope = fx_ctx and fx_ctx.scope or "image",
                owner_id = fx_ctx and fx_ctx.owner_id or 0,
                effect_id = fid,
                preset_id = em.preset_id or "electronic_material.spectral_orb.v1",
            })
        end
    end
    if UI.button(uid .. "var_btn", "Variation", x + btn_w + 4, cy, btn_w, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Deterministically advance branch seeds for a fresh tactile variation" }) then
        if dispatch then
            dispatch("em.make_variation", {
                comp_id = fx_ctx and fx_ctx.comp_id,
                scope = fx_ctx and fx_ctx.scope or "image",
                owner_id = fx_ctx and fx_ctx.owner_id or 0,
                effect_id = fid,
            })
        end
    end
    local is_frozen = (em.masters.freeze_frame or -1) >= 0
    local frz_lbl = is_frozen and ("Unfreeze (" .. tostring(math.floor(em.masters.freeze_frame)) .. "f)") or "Freeze Frame"
    if UI.button(uid .. "frz_btn", frz_lbl, x + (btn_w + 4) * 2, cy, w - (btn_w + 4) * 2, 20, { active = is_frozen, ghost = not is_frozen, font = UI.fonts.xs, align = "center", tooltip = "Freeze or unfreeze material synthesis at current playhead frame" }) then
        if dispatch then
            dispatch("em.freeze_frame", {
                comp_id = fx_ctx and fx_ctx.comp_id,
                scope = fx_ctx and fx_ctx.scope or "image",
                owner_id = fx_ctx and fx_ctx.owner_id or 0,
                effect_id = fid,
                frame = is_frozen and -1 or math.floor((state and state.current_frame) or 165),
            })
        end
    end
    cy = cy + 24

    -- Non-Destructive Master Controls (§15.2 & §16.5)
    draw_master_slider("material_amount",       "Material Amount",      1.0, 0.0, 1.0, { default = 1.0 })
    draw_master_slider("fg_phase_offset",       "Foreground Phase",     0.0, -2.0, 2.0, { default = 0.0, suffix = " t" })
    draw_master_slider("fg_speed_multiplier",   "Foreground Rate",      1.0, -2.0, 2.0, { default = 1.0, suffix = "x" })
    draw_master_slider("bg_phase_offset",       "Background Phase",     0.0, -2.0, 2.0, { default = 0.0, suffix = " t" })
    draw_master_slider("bg_speed_multiplier",   "Background Rate",      1.0, -2.0, 2.0, { default = 1.0, suffix = "x" })
    draw_master_slider("texture_amount",        "Texture Character",    1.0, 0.0, 2.0, { default = 1.0 })
    draw_master_slider("texture_directional",   "Directional Gabor",    1.0, 0.0, 2.0, { default = 1.0 })
    draw_master_slider("silhouette_distance",   "Rim Displacement",     1.0, 0.0, 2.0, { default = 1.0, suffix = "x" })
    draw_master_slider("silhouette_visibility", "Rim Visibility",       1.0, 0.0, 1.0, { default = 1.0 })
    draw_master_slider("raster_amount",         "Raster Interference",  1.0, 0.0, 2.0, { default = 1.0 })
    draw_master_slider("breakdown_amount",      "Breakdown Amount",     1.0, 0.0, 1.0, { default = 1.0 })
    draw_master_slider("glare_amount",          "Optical Glare",        1.0, 0.0, 2.0, { default = 1.0 })
    draw_master_slider("rescan_amount",         "Virtual Rescan",       1.0, 0.0, 1.0, { default = 1.0 })

    local in_v, in_ch, in_h = UI.toggle(uid .. "intro", "Intro Overload (Tables A/B)", em.masters.intro_enabled ~= false, x, cy, half_w)
    if in_ch then em.masters.intro_enabled = in_v; dirty = true end
    local ou_v, ou_ch, ou_h = UI.toggle(uid .. "outro", "Outro Collapse (Table D)", em.masters.outro_enabled ~= false, x + half_w + 4, cy, w - half_w - 4)
    if ou_ch then em.masters.outro_enabled = ou_v; dirty = true end
    cy = cy + math.max(in_h or 20, ou_h or 20) + 4

    local ix, iw = x + 6, math.max(40, w - 6)
    local open

    -- 1. Geometry & Mask
    cy, open = draw_foldout_header(fid, "geom", "Geometry & Mask", x, cy, w)
    if open then
        local sk, skc, skh = UI.switcher(uid .. "sk", "Shape", SHAPE_OPTS, em.shape.kind or "circle_sdf", ix, cy, iw)
        if skc then em.shape.kind = sk; dirty = true end; cy = cy + (skh or 24)
        local cu, cuc, cuh = UI.slider(uid .. "cu", "Center X", em.shape.center_u or 0.54, 0.0, 1.0, ix, cy, iw, { default = 0.54 })
        if cuc then em.shape.center_u = cu; dirty = true end; cy = cy + (cuh or 22)
        local cv, cvc, cvh = UI.slider(uid .. "cv", "Center Y", em.shape.center_v or 0.49, 0.0, 1.0, ix, cy, iw, { default = 0.49 })
        if cvc then em.shape.center_v = cv; dirty = true end; cy = cy + (cvh or 22)
        local rw, rwc, rwh = UI.slider(uid .. "rw", "Radius", em.shape.radius_width or 0.395, 0.05, 1.0, ix, cy, iw, { default = 0.395 })
        if rwc then em.shape.radius_width = rw; dirty = true end; cy = cy + (rwh or 22)
        local fp, fpc, fph = UI.slider(uid .. "fp", "Edge Feather", em.shape.feather_ref_px or 1.5, 0.0, 32.0, ix, cy, iw, { default = 1.5, suffix = " px" })
        if fpc then em.shape.feather_ref_px = fp; dirty = true end; cy = cy + (fph or 22)
        local eb, ebc, ebh = UI.toggle(uid .. "eb", "Generate Background", em.shape.enable_background ~= false, ix, cy, iw)
        if ebc then em.shape.enable_background = eb; dirty = true end; cy = cy + (ebh or 20)
        local iv, ivc, ivh = UI.toggle(uid .. "iv", "Invert Mask", em.shape.invert_mask == true, ix, cy, iw)
        if ivc then em.shape.invert_mask = iv; dirty = true end; cy = cy + (ivh or 20) + 2
    end

    -- 2. Foreground Color Carriers
    cy, open = draw_foldout_header(fid, "fg", "Foreground Color Carriers", x, cy, w)
    if open then
        local fk, fkc, fkh = UI.switcher(uid .. "fg_fk", "Field", FIELD_OPTS, em.fg.field_kind or "linear", ix, cy, iw)
        if fkc then em.fg.field_kind = fk; dirty = true end; cy = cy + (fkh or 24)
        local an, anc, anh = UI.slider(uid .. "fg_an", "Angle", em.fg.angle_deg or -28, -180, 180, ix, cy, iw, { default = -28, suffix = "°" })
        if anc then em.fg.angle_deg = an; dirty = true end; cy = cy + (anh or 22)
        local fr, frc, frh = UI.slider(uid .. "fg_fr", "Frequency", em.fg.frequency or 1.12, 0.05, 8.0, ix, cy, iw, { default = 1.12 })
        if frc then em.fg.frequency = fr; dirty = true end; cy = cy + (frh or 22)
        local rt, rtc, rth = UI.slider(uid .. "fg_rt", "Rate", em.fg.rate_tps or 0.50, -3.0, 3.0, ix, cy, iw, { default = 0.50, suffix = " t/s" })
        if rtc then em.fg.rate_tps = rt; dirty = true end; cy = cy + (rth or 22)
        local sa, sac, sah = UI.slider(uid .. "fg_sa", "Saturation", em.fg.saturation or 1.10, 0.0, 2.0, ix, cy, iw, { default = 1.10 })
        if sac then em.fg.saturation = sa; dirty = true end; cy = cy + (sah or 22)
        local sh, shc, shh = UI.switcher(uid .. "fg_sh", "Shaper", SHAPER_OPTS, em.fg.shaper or "none", ix, cy, iw)
        if shc then em.fg.shaper = sh; dirty = true end; cy = cy + (shh or 24)
        local sp, spc, sph = UI.select_list(uid .. "fg_sp", "Color System", INTERP_OPTS, em.fg.interp_space or "ok_lab", ix, cy, iw)
        if spc then em.fg.interp_space = sp; em.bg.interp_space = sp; dirty = true end; cy = cy + (sph or 24) + 2
    end

    -- 3. Background Color Carriers
    cy, open = draw_foldout_header(fid, "bg", "Background Color Carriers", x, cy, w)
    if open then
        local fk, fkc, fkh = UI.switcher(uid .. "bg_fk", "Field", FIELD_OPTS, em.bg.field_kind or "linear", ix, cy, iw)
        if fkc then em.bg.field_kind = fk; dirty = true end; cy = cy + (fkh or 24)
        local an, anc, anh = UI.slider(uid .. "bg_an", "Angle", em.bg.angle_deg or 64, -180, 180, ix, cy, iw, { default = 64, suffix = "°" })
        if anc then em.bg.angle_deg = an; dirty = true end; cy = cy + (anh or 22)
        local fr, frc, frh = UI.slider(uid .. "bg_fr", "Frequency", em.bg.frequency or 0.74, 0.05, 8.0, ix, cy, iw, { default = 0.74 })
        if frc then em.bg.frequency = fr; dirty = true end; cy = cy + (frh or 22)
        local mb, mbc, mbh = UI.slider(uid .. "bg_mb", "Palette B Morph", em.bg.palette_mix_b or 0.22, 0.0, 1.0, ix, cy, iw, { default = 0.22 })
        if mbc then em.bg.palette_mix_b = mb; dirty = true end; cy = cy + (mbh or 22)
        local mc, mcc, mch = UI.slider(uid .. "bg_mc", "Palette C Warm", em.bg.palette_mix_c or 0.0, 0.0, 1.0, ix, cy, iw, { default = 0.0 })
        if mcc then em.bg.palette_mix_c = mc; dirty = true end; cy = cy + (mch or 22)
        local rb, rbc, rbh = UI.slider(uid .. "bg_rb", "Red Top Band", em.bg.top_band_opacity or 0.0, 0.0, 1.0, ix, cy, iw, { default = 0.0 })
        if rbc then em.bg.top_band_opacity = rb; dirty = true end; cy = cy + (rbh or 22) + 2
    end

    -- 4. Structured Noise & Quantization
    cy, open = draw_foldout_header(fid, "noise", "Structured Noise & Quantization", x, cy, w)
    if open then
        local tm, tmc, tmh = UI.switcher(uid .. "ntm", "Time Mode", TIME_MODE_OPTS, em.fg.time_mode or "evolve", ix, cy, iw)
        if tmc then em.fg.time_mode = tm; em.bg.time_mode = tm; dirty = true end; cy = cy + (tmh or 24)
        local qs, qsc, qsh = UI.switcher(uid .. "nqs", "Quant Stage", QUANT_STAGE_OPTS, em.fg.quant_stage or "before_palette", ix, cy, iw)
        if qsc then em.fg.quant_stage = qs; em.bg.quant_stage = qs; dirty = true end; cy = cy + (qsh or 24)
        local ql, qlc, qlh = UI.slider(uid .. "fg_ql", "FG Levels", em.fg.quant_levels or 20, 2, 64, ix, cy, iw, { int = true, default = 20 })
        if qlc then em.fg.quant_levels = math.floor(ql + 0.5); dirty = true end; cy = cy + (qlh or 22)
        local qm, qmc, qmh = UI.slider(uid .. "fg_qm", "FG Quant Mix", em.fg.quant_mix or 0.72, 0.0, 1.0, ix, cy, iw, { default = 0.72 })
        if qmc then em.fg.quant_mix = qm; dirty = true end; cy = cy + (qmh or 22)
        local ld, ldc, ldh = UI.slider(uid .. "fg_ld", "Adaptive Levels", em.fg.local_levels_depth or 0.0, 0.0, 1.0, ix, cy, iw, { default = 0.0 })
        if ldc then em.fg.local_levels_depth = ld; em.bg.local_levels_depth = ld; dirty = true end; cy = cy + (ldh or 22)
        local sp, spc, sph = UI.slider(uid .. "fg_sp", "FG Sparkles", em.fg.spark_intensity or 0.28, 0.0, 2.0, ix, cy, iw, { default = 0.28 })
        if spc then em.fg.spark_intensity = sp; dirty = true end; cy = cy + (sph or 22)
        local pt, ptc, pth = UI.slider(uid .. "bg_pt", "BG Pit Depth", em.bg.pit_depth or 0.68, 0.0, 1.0, ix, cy, iw, { default = 0.68 })
        if ptc then em.bg.pit_depth = pt; dirty = true end; cy = cy + (pth or 22)
        local gw, gwc, gwh = UI.slider(uid .. "bg_gw", "Gabor Wavelength", em.bg.gabor_wavelength_px or 5.5, 1.5, 32.0, ix, cy, iw, { default = 5.5, suffix = " px" })
        if gwc then em.bg.gabor_wavelength_px = gw; dirty = true end; cy = cy + (gwh or 22) + 2
    end

    -- 5. Silhouettes & Recursion
    cy, open = draw_foldout_header(fid, "sil", "Silhouettes & Recursion", x, cy, w)
    if open then
        local en, enc, enh = UI.toggle(uid .. "sil_en", "Enable Silhouettes", em.silhouette.enabled ~= false, ix, cy, iw)
        if enc then em.silhouette.enabled = en; dirty = true end; cy = cy + (enh or 20)
        local rc, rcc, rch = UI.slider(uid .. "sil_rc", "Spatial Recursion", em.silhouette.spatial_recursion_count or 0, 0, 12, ix, cy, iw, { int = true, default = 0 })
        if rcc then em.silhouette.spatial_recursion_count = math.floor(rc + 0.5); dirty = true end; cy = cy + (rch or 22)
        local rs, rsc, rsh = UI.slider(uid .. "sil_rs", "Recursion Scale", em.silhouette.recursion_scale_step or 1.015, 0.90, 1.15, ix, cy, iw, { default = 1.015 })
        if rsc then em.silhouette.recursion_scale_step = rs; dirty = true end; cy = cy + (rsh or 22)
        local rd, rdc, rdh = UI.slider(uid .. "sil_rd", "Alpha Decay", em.silhouette.recursion_alpha_decay or 0.72, 0.1, 0.98, ix, cy, iw, { default = 0.72 })
        if rdc then em.silhouette.recursion_alpha_decay = rd; dirty = true end; cy = cy + (rdh or 22) + 2
    end

    -- 6. Raster Weave
    cy, open = draw_foldout_header(fid, "weave", "Raster Weave", x, cy, w)
    if open then
        local en, enc, enh = UI.toggle(uid .. "wv_en", "Enable Raster Weave", em.weave.enabled ~= false, ix, cy, iw)
        if enc then em.weave.enabled = en; dirty = true end; cy = cy + (enh or 20)
        local wi, wic, wih = UI.switcher(uid .. "wv_in", "Interference", WEAVE_INTF_OPTS, em.weave.interference or "multiply", ix, cy, iw)
        if wic then em.weave.interference = wi; dirty = true end; cy = cy + (wih or 24)
        local al, alc, alh = UI.switcher(uid .. "wv_al", "Aliasing", ALIAS_OPTS, em.weave.alias_mode or "clean", ix, cy, iw)
        if alc then em.weave.alias_mode = al; dirty = true end; cy = cy + (alh or 24)
        local pa, pac, pah = UI.slider(uid .. "wv_pa", "Grid A Pitch", em.weave.grid_a_pitch_px or 5.2, 1.5, 48.0, ix, cy, iw, { default = 5.2, suffix = " px" })
        if pac then em.weave.grid_a_pitch_px = pa; dirty = true end; cy = cy + (pah or 22)
        local pb, pbc, pbh = UI.slider(uid .. "wv_pb", "Grid B Pitch", em.weave.grid_b_pitch_px or 5.8, 1.5, 48.0, ix, cy, iw, { default = 5.8, suffix = " px" })
        if pbc then em.weave.grid_b_pitch_px = pb; dirty = true end; cy = cy + (pbh or 22)
        local pm, pmc, pmh = UI.slider(uid .. "wv_pm", "Post Mask", em.weave.post_mask_amount or 0.0, 0.0, 1.0, ix, cy, iw, { default = 0.0 })
        if pmc then em.weave.post_mask_amount = pm; dirty = true end; cy = cy + (pmh or 22) + 2
    end

    -- 7. Beam Deflection & Sync
    cy, open = draw_foldout_header(fid, "beam", "Beam Deflection & Sync", x, cy, w)
    if open then
        local en, enc, enh = UI.toggle(uid .. "bm_en", "Enable Emissive Beam", em.deflection.enabled ~= false, ix, cy, iw)
        if enc then em.deflection.enabled = en; dirty = true end; cy = cy + (enh or 20)
        local rm, rmc, rmh = UI.switcher(uid .. "bm_rm", "Renderer", RASTER_MODE_OPTS, em.deflection.render_mode or "inverse_phase_field", ix, cy, iw)
        if rmc then em.deflection.render_mode = rm; dirty = true end; cy = cy + (rmh or 24)
        local mx, mxc, mxh = UI.slider(uid .. "bm_mx", "Beam Mix", em.deflection.beam_mix or 0.0, 0.0, 1.0, ix, cy, iw, { default = 0.0 })
        if mxc then em.deflection.beam_mix = mx; dirty = true end; cy = cy + (mxh or 22)
        local gn, gnc, gnh = UI.slider(uid .. "bm_gn", "Beam HDR Gain", em.deflection.beam_gain or 1.7, 0.0, 6.0, ix, cy, iw, { default = 1.7 })
        if gnc then em.deflection.beam_gain = gn; dirty = true end; cy = cy + (gnh or 22)
        local pt, ptc, pth = UI.slider(uid .. "bm_pt", "Line Pitch", em.deflection.pitch_px or 76.0, 4.0, 160.0, ix, cy, iw, { default = 76.0, suffix = " px" })
        if ptc then em.deflection.pitch_px = pt; dirty = true end; cy = cy + (pth or 22)
        local cw, cwc, cwh = UI.toggle(uid .. "bm_cw", "Constant Output Width", em.deflection.constant_output_width == true, ix, cy, iw)
        if cwc then em.deflection.constant_output_width = cw; dirty = true end; cy = cy + (cwh or 20)
        local ig, igc, igh = UI.toggle(uid .. "bm_ig", "Invert Guide", em.deflection.invert_guide == true, ix, cy, iw)
        if igc then em.deflection.invert_guide = ig; dirty = true end; cy = cy + (igh or 20) + 2
    end

    -- 8. Analog Circuit Stages
    cy, open = draw_foldout_header(fid, "analog", "Analog Circuit Stages", x, cy, w)
    if open then
        local en, enc, enh = UI.toggle(uid .. "an_en", "Enable Analog Network", em.analog.enabled ~= false, ix, cy, iw)
        if enc then em.analog.enabled = en; dirty = true end; cy = cy + (enh or 20)
        local od, odc, odh = UI.slider(uid .. "an_od", "Overdrive Mix", em.analog.overdrive_mix or 0.02, 0.0, 1.0, ix, cy, iw, { default = 0.02 })
        if odc then em.analog.overdrive_mix = od; dirty = true end; cy = cy + (odh or 22)
        local rg, rgc, rgh = UI.slider(uid .. "an_rg", "Ringing Gain", em.analog.ringing_gain or 0.25, 0.0, 1.5, ix, cy, iw, { default = 0.25 })
        if rgc then em.analog.ringing_gain = rg; dirty = true end; cy = cy + (rgh or 22)
        local sl, slc, slh = UI.slider(uid .. "an_sl", "Slew Limit", em.analog.slew_limit_per_px or 0.0, 0.0, 1.0, ix, cy, iw, { default = 0.0 })
        if slc then em.analog.slew_limit_per_px = sl; dirty = true end; cy = cy + (slh or 22)
        local bw, bwc, bwh = UI.slider(uid .. "an_bw", "Bandwidth Radius", em.analog.bandwidth_radius_px or 0.3, 0.0, 4.0, ix, cy, iw, { default = 0.3, suffix = " px" })
        if bwc then em.analog.bandwidth_radius_px = bw; dirty = true end; cy = cy + (bwh or 22)
        local xt, xtc, xth = UI.slider(uid .. "an_xt", "Cross-Talk", em.analog.crosstalk or 0.12, 0.0, 0.45, ix, cy, iw, { default = 0.12 })
        if xtc then em.analog.crosstalk = xt; dirty = true end; cy = cy + (xth or 22) + 2
    end

    -- 9. Optical Glow & Rescan
    cy, open = draw_foldout_header(fid, "opt", "Optical Glow & Rescan", x, cy, w)
    if open then
        local oe, oec, oeh = UI.toggle(uid .. "op_en", "Shared HDR Glare", em.optical.enabled ~= false, ix, cy, iw)
        if oec then em.optical.enabled = oe; dirty = true end; cy = cy + (oeh or 20)
        local fs, fsc, fsh = UI.slider(uid .. "op_fs", "Fine Glare", em.optical.fine_strength or 0.18, 0.0, 2.0, ix, cy, iw, { default = 0.18 })
        if fsc then em.optical.fine_strength = fs; dirty = true end; cy = cy + (fsh or 22)
        local ws, wsc, wsh = UI.slider(uid .. "op_ws", "Wide Bloom", em.optical.wide_strength or 0.03, 0.0, 2.0, ix, cy, iw, { default = 0.03 })
        if wsc then em.optical.wide_strength = ws; dirty = true end; cy = cy + (wsh or 22)
        local re, rec, reh = UI.toggle(uid .. "rs_en", "Virtual Display Rescan", em.rescan.enabled ~= false, ix, cy, iw)
        if rec then em.rescan.enabled = re; dirty = true end; cy = cy + (reh or 20)
        local be, bec, beh = UI.toggle(uid .. "rs_be", "Skewed Screen Border", em.rescan.border_enabled ~= false, ix, cy, iw)
        if bec then em.rescan.border_enabled = be; dirty = true end; cy = cy + (beh or 20)
        local ma, mac, mah = UI.slider(uid .. "rs_ma", "Phosphor Triad Mask", em.rescan.mask_amount or 0.16, 0.0, 1.0, ix, cy, iw, { default = 0.16 })
        if mac then em.rescan.mask_amount = ma; dirty = true end; cy = cy + (mah or 22)
        local tp, tpc, tph = UI.slider(uid .. "rs_tp", "Triad Pitch", em.rescan.triad_pitch_px or 5.4, 2.0, 24.0, ix, cy, iw, { default = 5.4, suffix = " px" })
        if tpc then em.rescan.triad_pitch_px = tp; dirty = true end; cy = cy + (tph or 22) + 2
    end

    -- 10. Timing, Loop & Feedback
    cy, open = draw_foldout_header(fid, "time", "Timing, Loop & Feedback", x, cy, w)
    if open then
        local ue, uec, ueh = UI.toggle(uid .. "tm_ue", "Timeline Envelopes", em.envelopes.use_envelopes == true, ix, cy, iw)
        if uec then em.envelopes.use_envelopes = ue; dirty = true end; cy = cy + (ueh or 20)
        local sl, slc, slh = UI.toggle(uid .. "tm_sl", "Seamless Loop Mode", em.envelopes.seamless_loop == true, ix, cy, iw)
        if slc then em.envelopes.seamless_loop = sl; dirty = true end; cy = cy + (slh or 20)
        local fe, fec, feh = UI.toggle(uid .. "fb_en", "Optical Feedback Delay(1)", em.feedback.enabled == true, ix, cy, iw)
        if fec then em.feedback.enabled = fe; dirty = true end; cy = cy + (feh or 20)
        if em.feedback.enabled then
            local fr, frc, frh = UI.slider(uid .. "fb_rt", "Retention", em.feedback.retention or 0.28, 0.0, 0.92, ix, cy, iw, { default = 0.28 })
            if frc then em.feedback.retention = fr; dirty = true end; cy = cy + (frh or 22)
            local fs, fsc, fsh = UI.slider(uid .. "fb_sc", "Zoom Scale", em.feedback.scale or 1.006, 0.95, 1.05, ix, cy, iw, { default = 1.006 })
            if fsc then em.feedback.scale = fs; dirty = true end; cy = cy + (fsh or 22)
        end
        local cs, csc, csh = UI.slider(uid .. "cl_sy", "Collapse Scale Y", em.collapse.scale_y or 1.0, 0.0, 1.0, ix, cy, iw, { default = 1.0 })
        if csc then em.collapse.scale_y = cs; dirty = true end; cy = cy + (csh or 22) + 2
    end

    return cy, dirty
end

return EmInspector
