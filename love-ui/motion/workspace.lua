-- Contextual Animation Dock embedded inside Video Workspace (ANI-01..10, V1-003..005, V1-009, FU-02/04/06, UX-26..32/41/44)
-- Tabs inside Video bottom dock: Timeline | Keyframes | Curves | Drivers & Loop
-- Uses authoritative Rust FFI evaluation (`sample_property_curve`, `eval_effect_channels`,
-- `check_recipe_compat`, `list_animatable_properties`) with canonical `comp_id`/`clip_id` routing.
local UI        = require("lib.ui")
local json      = require("lib.json")
local Popovers  = require("widgets.popovers")
local KTimeline = require("editor.timeline")

local MotionWS = {}

MotionWS.curve_mode = "value" -- "value" | "speed"
MotionWS.curve_unwrap = false -- UX-30: Unwrap periodic/angular modulo jumps when wrap_period present
MotionWS.curve_view = nil     -- UX-31: Optional { start_f, end_f } zoom window (nil = auto Fit)
MotionWS.only_animated = false -- UX-41: `U` shortcut toggle (only animated channels vs all eligible properties of selected effect)
MotionWS.pinned = false        -- FU-06: Explicit Pin toggle so Inspector switches don't hijack Animation dock
MotionWS.pinned_ref = nil      -- { comp_id, clip_id, scope, owner_id, effect_id, owner_label, effect_name, is_source }
MotionWS.active_fx_ref = nil
MotionWS._last_synced_fx_key = nil
MotionWS.expr_input = "base + sin(loop_t * tau) * 0.5"
MotionWS._expr_sync_sig = nil
MotionWS.selected_key_idx = 1
MotionWS._drag_key = nil
MotionWS._clipboard_ch = nil
MotionWS._sel_clip_kf = nil        -- { clip_id, param, frame }
MotionWS._sel_clip_param = nil     -- { clip_id, param }
MotionWS._drag_clip_kf = nil       -- active drag state for clip keyframes (dopesheet or curve)
MotionWS._clip_kf_clipboard = nil  -- { param, value, easing }
MotionWS._curves_target_mode = nil -- "clip" | "effect" | nil
MotionWS._curves_tree_scroll = 0
MotionWS._curves_tree_max_scroll = 0
MotionWS._curves_tree_rect = nil
MotionWS.driver_scroll = 0
MotionWS.recipe_scroll = 0
MotionWS.keyframes_scroll = 0
MotionWS.loop_cycles = 1
MotionWS.loop_dir = 1 -- 1 = Forward, -1 = Reverse
MotionWS.validate_native = false -- V1-009: false = Fast 384p, true = Native Exact
MotionWS.show_incompat_recipes = false

MotionWS._mod_expanded = {}
MotionWS._mod_expr_inputs = {}
MotionWS._mod_expr_results = {}
MotionWS._active_mod_expr_map = {}
MotionWS._drv_expr_result = nil
MotionWS._link_param_input = ""
MotionWS._link_sync_sig = nil
MotionWS._last_error = nil
MotionWS._last_error_sig = nil
MotionWS._curve_cache = {}
MotionWS._curve_cache_rev = nil
MotionWS._eval_cache = {}
MotionWS._eval_cache_rev = nil
MotionWS._recipe_cache = {}
MotionWS._recipe_cache_rev = nil
MotionWS._props_cache = {}
MotionWS._props_cache_rev = nil

local CLIP_KEYFRAME_PROPS = {
    { param = "opacity",      label = "Opacity",    min = 0.0,    max = 1.0,   default = 1.0, fmt = "%.2f", unit = "" },
    { param = "pos_x",        label = "Position X", min = -1.0,   max = 1.0,   default = 0.0, fmt = "%.3f", unit = "" },
    { param = "pos_y",        label = "Position Y", min = -1.0,   max = 1.0,   default = 0.0, fmt = "%.3f", unit = "" },
    { param = "scale",        label = "Scale",      min = 0.1,    max = 4.0,   default = 1.0, fmt = "%.2f", unit = "x" },
    { param = "scale_x",      label = "Scale X",    min = 0.1,    max = 4.0,   default = 1.0, fmt = "%.2f", unit = "x" },
    { param = "scale_y",      label = "Scale Y",    min = 0.1,    max = 4.0,   default = 1.0, fmt = "%.2f", unit = "x" },
    { param = "rotation_deg", label = "Rotation",   min = -360.0, max = 360.0, default = 0.0, fmt = "%.1f", unit = "°" },
    { param = "anchor_x",     label = "Anchor X",   min = 0.0,    max = 1.0,   default = 0.5, fmt = "%.2f", unit = "" },
    { param = "anchor_y",     label = "Anchor Y",   min = 0.0,    max = 1.0,   default = 0.5, fmt = "%.2f", unit = "" },
}

local CLIP_PROP_BY_PARAM = {}
for _, cp in ipairs(CLIP_KEYFRAME_PROPS) do
    CLIP_PROP_BY_PARAM[cp.param] = cp
end

local function resolve_selected_video_clip(state)
    local nle = state and state.nle
    local cid = KTimeline.selected_clip_id
    if not nle or cid == nil then return nil, nil end
    local tracks = KTimeline.get_active_tracks(nle)
    for _, tr in ipairs(tracks) do
        for _, cl in ipairs(tr.clips or {}) do
            if cl.id == cid then return cl, tr end
        end
    end
    return nil, nil
end

local function find_clip_kf_track(clip, param, create)
    if not clip or not param then return nil, nil end
    if type(clip.keyframes) == "table" then
        for ti, ktr in ipairs(clip.keyframes) do
            if ktr.param == param then
                ktr.keyframes = ktr.keyframes or json.array({})
                json.array(ktr.keyframes)
                return ktr, ti
            end
        end
    end
    if not create then return nil, nil end
    clip.keyframes = clip.keyframes or json.array({})
    json.array(clip.keyframes)
    local ktr = { param = param, keyframes = json.array({}) }
    clip.keyframes[#clip.keyframes + 1] = ktr
    return ktr, #clip.keyframes
end

local function cleanup_empty_clip_kf_tracks(clip)
    if not clip or type(clip.keyframes) ~= "table" then return end
    for i = #clip.keyframes, 1, -1 do
        local ktr = clip.keyframes[i]
        if not ktr or type(ktr.keyframes) ~= "table" or #ktr.keyframes == 0 then
            table.remove(clip.keyframes, i)
        end
    end
    json.array(clip.keyframes)
end

local function sort_clip_keyframes(ktr)
    if not ktr or type(ktr.keyframes) ~= "table" then return end
    table.sort(ktr.keyframes, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
    json.array(ktr.keyframes)
end

local function eval_clip_kf_easing(raw_t, easing)
    local t = math.max(0.0, math.min(1.0, raw_t))
    if easing == "Step" then
        return 0.0
    elseif easing == "Linear" then
        return t
    elseif easing == "EaseIn" then
        return t * t * t
    elseif easing == "EaseOut" then
        local inv = 1.0 - t
        return 1.0 - inv * inv * inv
    else
        -- EaseInOut / Bezier default smooth S-curve matching rust-core/src/keyframes.rs
        if t < 0.5 then
            return 4.0 * t * t * t
        else
            local inv = -2.0 * t + 2.0
            return 1.0 - (inv * inv * inv) * 0.5
        end
    end
end

local function eval_clip_param_at(clip, param, frame)
    local pdef = CLIP_PROP_BY_PARAM[param]
    local base_v = (clip and tonumber(clip[param])) or (pdef and pdef.default) or 0.0
    local ktr = find_clip_kf_track(clip, param, false)
    if not ktr or not ktr.keyframes or #ktr.keyframes == 0 then
        return base_v
    end
    local sorted = {}
    for i, k in ipairs(ktr.keyframes) do sorted[i] = k end
    table.sort(sorted, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
    if frame <= (sorted[1].frame or 0) then return tonumber(sorted[1].value) or base_v end
    local last = sorted[#sorted]
    if frame >= (last.frame or 0) then return tonumber(last.value) or base_v end
    for i = 1, #sorted - 1 do
        local a, b = sorted[i], sorted[i + 1]
        local af, bf = a.frame or 0, b.frame or 0
        if frame >= af and frame <= bf then
            if bf <= af then return tonumber(b.value) or base_v end
            if a.easing == "Step" then
                return (frame >= bf) and (tonumber(b.value) or base_v) or (tonumber(a.value) or base_v)
            end
            local raw_t = (frame - af) / (bf - af)
            local et = eval_clip_kf_easing(raw_t, a.easing or "EaseInOut")
            local av = tonumber(a.value) or base_v
            local bv = tonumber(b.value) or base_v
            return av + (bv - av) * et
        end
    end
    return tonumber(last.value) or base_v
end

local function find_active_clip_kf(clip, cur_f, preferred_param)
    if not clip then return nil, nil, nil, nil end
    local sk = MotionWS._sel_clip_kf
    if sk and sk.clip_id == clip.id and (not preferred_param or sk.param == preferred_param) then
        local ktr = find_clip_kf_track(clip, sk.param, false)
        if ktr and ktr.keyframes then
            for ki, k in ipairs(ktr.keyframes) do
                if math.abs((k.frame or 0) - (sk.frame or -1)) < 0.5 then
                    return ktr, ki, k, sk.param
                end
            end
        end
    end
    local check_param = preferred_param or (MotionWS._sel_clip_param and MotionWS._sel_clip_param.clip_id == clip.id and MotionWS._sel_clip_param.param) or nil
    if check_param then
        local ktr = find_clip_kf_track(clip, check_param, false)
        if ktr and ktr.keyframes then
            for ki, k in ipairs(ktr.keyframes) do
                if math.abs((k.frame or 0) - cur_f) < 0.5 then
                    return ktr, ki, k, check_param
                end
            end
        end
    end
    if not preferred_param and type(clip.keyframes) == "table" then
        for _, ktr in ipairs(clip.keyframes) do
            for ki, k in ipairs(ktr.keyframes or {}) do
                if math.abs((k.frame or 0) - cur_f) < 0.5 then
                    return ktr, ki, k, ktr.param
                end
            end
        end
    end
    return nil, nil, nil, nil
end

local function toggle_clip_kf_at(clip, param, frame, dispatch)
    if not clip or not param then return end
    local f_int = math.max(0, math.floor((frame or 0) + 0.5))
    local ktr = find_clip_kf_track(clip, param, false)
    if ktr and ktr.keyframes then
        for ki, k in ipairs(ktr.keyframes) do
            if math.abs((k.frame or 0) - f_int) < 0.5 then
                table.remove(ktr.keyframes, ki)
                cleanup_empty_clip_kf_tracks(clip)
                if MotionWS._sel_clip_kf and MotionWS._sel_clip_kf.clip_id == clip.id
                    and MotionWS._sel_clip_kf.param == param
                    and math.abs((MotionWS._sel_clip_kf.frame or -1) - f_int) < 0.5
                then
                    MotionWS._sel_clip_kf = nil
                end
                dispatch("nle.commit_live")
                return
            end
        end
    end
    local val = eval_clip_param_at(clip, param, f_int)
    local trk = find_clip_kf_track(clip, param, true)
    trk.keyframes[#trk.keyframes + 1] = {
        frame = f_int,
        value = val,
        easing = "EaseInOut",
    }
    sort_clip_keyframes(trk)
    MotionWS._sel_clip_kf = { clip_id = clip.id, param = param, frame = f_int }
    MotionWS._sel_clip_param = { clip_id = clip.id, param = param }
    dispatch("nle.commit_live")
end

local CLIP_CORE_PARAMS = {
    opacity      = true,
    pos_x        = true,
    pos_y        = true,
    scale        = true,
    rotation_deg = true,
}

local function clip_allows_param(clip, param)
    if not clip or not param then return false end
    if clip.clip_kind == "adjustment" then
        return param == "opacity"
    end
    return CLIP_PROP_BY_PARAM[param] ~= nil
end

local function clip_has_kf_at(ktr, frame)
    if not ktr or type(ktr.keyframes) ~= "table" then return false end
    local f_int = math.max(0, math.floor((frame or 0) + 0.5))
    for _, k in ipairs(ktr.keyframes) do
        if math.abs((k.frame or 0) - f_int) < 0.5 then
            return true
        end
    end
    return false
end

local function get_visible_clip_props(clip, only_animated)
    local out = {}
    local keyed_count = 0
    if not clip then return out, 0 end
    for _, cp in ipairs(CLIP_KEYFRAME_PROPS) do
        if clip_allows_param(clip, cp.param) then
            local ktr = find_clip_kf_track(clip, cp.param, false)
            local cnt = (ktr and ktr.keyframes) and #ktr.keyframes or 0
            if cnt > 0 then keyed_count = keyed_count + 1 end
            if only_animated then
                if cnt > 0 then
                    out[#out + 1] = { cp = cp, ktr = ktr, key_count = cnt }
                end
            else
                if CLIP_CORE_PARAMS[cp.param] or cnt > 0 then
                    out[#out + 1] = { cp = cp, ktr = ktr, key_count = cnt }
                end
            end
        end
    end
    return out, keyed_count
end

local function first_keyed_clip_param(clip)
    if not clip then return nil end
    for _, cp in ipairs(CLIP_KEYFRAME_PROPS) do
        if clip_allows_param(clip, cp.param) then
            local ktr = find_clip_kf_track(clip, cp.param, false)
            if ktr and ktr.keyframes and #ktr.keyframes > 0 then
                return cp.param
            end
        end
    end
    return nil
end

local function apply_clip_kf_toolbar_action(act, clip, cur_f, preferred_param, state, dispatch)
    if not act or not clip then return false end
    if act == "prev" then
        MotionWS.jump_keyframe(state, dispatch, -1)
        return true
    elseif act == "next" then
        MotionWS.jump_keyframe(state, dispatch, 1)
        return true
    elseif act == "Linear" or act == "EaseIn" or act == "EaseOut" or act == "EaseInOut" or act == "Step" then
        local ktr, _, k, param = find_active_clip_kf(clip, cur_f, preferred_param)
        if ktr and k then
            k.easing = act
            MotionWS._sel_clip_kf = { clip_id = clip.id, param = param, frame = k.frame }
            MotionWS._sel_clip_param = { clip_id = clip.id, param = param }
            dispatch("nle.commit_live")
            return true
        elseif act == "EaseInOut" then
            return MotionWS.apply_easy_ease(state, dispatch)
        end
        return false
    elseif act == "copy" then
        local _, _, k, param = find_active_clip_kf(clip, cur_f, preferred_param)
        if k then
            MotionWS._clip_kf_clipboard = {
                param = param,
                value = k.value,
                easing = k.easing or "EaseInOut",
            }
            return true
        end
        return false
    elseif act == "paste" then
        local cb = MotionWS._clip_kf_clipboard
        if not cb then return false end
        local target_param = preferred_param
        if not target_param and MotionWS._sel_clip_param and MotionWS._sel_clip_param.clip_id == clip.id then
            target_param = MotionWS._sel_clip_param.param
        end
        if not target_param or not clip_allows_param(clip, target_param) then
            target_param = cb.param
        end
        if not target_param or not clip_allows_param(clip, target_param) then
            return false
        end
        local cp = CLIP_PROP_BY_PARAM[target_param]
        local f_int = math.max(0, math.floor((cur_f or 0) + 0.5))
        local val = tonumber(cb.value) or (cp and cp.default) or 0.0
        if cp then
            val = math.max(cp.min, math.min(cp.max, val))
        end
        local ktr = find_clip_kf_track(clip, target_param, true)
        local replaced = false
        for _, k in ipairs(ktr.keyframes) do
            if math.abs((k.frame or 0) - f_int) < 0.5 then
                k.value = val
                k.easing = cb.easing or "EaseInOut"
                replaced = true
                break
            end
        end
        if not replaced then
            ktr.keyframes[#ktr.keyframes + 1] = {
                frame = f_int,
                value = val,
                easing = cb.easing or "EaseInOut",
            }
        end
        sort_clip_keyframes(ktr)
        MotionWS._sel_clip_kf = { clip_id = clip.id, param = target_param, frame = f_int }
        MotionWS._sel_clip_param = { clip_id = clip.id, param = target_param }
        MotionWS._curves_target_mode = "clip"
        dispatch("nle.commit_live")
        return true
    elseif act == "del" then
        local ktr, ki = find_active_clip_kf(clip, cur_f, preferred_param)
        if ktr and ki then
            table.remove(ktr.keyframes, ki)
            cleanup_empty_clip_kf_tracks(clip)
            MotionWS._sel_clip_kf = nil
            MotionWS._drag_clip_kf = nil
            dispatch("nle.commit_live")
            return true
        end
        return false
    end
    return false
end

-- Exact serde enum definitions verified against `rust-core/src/animation.rs`
local DOMAIN_OPTS = {
    { value = "sequence",    label = "Sequence" },
    { value = "clip_local",  label = "ClipLocal" },
    { value = "source",      label = "Source" },
    { value = "composition", label = "Composition" },
    { value = "loop_local",  label = "LoopLocal" },
}

local DOMAIN_LABEL = {}
for _, d in ipairs(DOMAIN_OPTS) do DOMAIN_LABEL[d.value] = d.label end

local REPEAT_MODES = {
    { value = "none",         label = "None" },
    { value = "cycle",        label = "Cycle" },
    { value = "cycle_offset", label = "Offset" },
    { value = "ping_pong",    label = "PingPong" },
    { value = "hold",         label = "Hold" },
}

local KEY_INTERP_OPTS = {
    { value = "hold",        label = "Hold" },
    { value = "linear",      label = "Linear" },
    { value = "ease_in",     label = "EaseIn" },
    { value = "ease_out",    label = "EaseOut" },
    { value = "ease_in_out", label = "EaseInOut" },
    { value = "bezier",      label = "Bezier" },
}

local COMBINE_OPTS = {
    { value = "replace",  label = "Replace" },
    { value = "add",      label = "Add" },
    { value = "multiply", label = "Multiply" },
}

local WAVE_OPTS = {
    { value = "sine",     label = "Sine" },
    { value = "cosine",   label = "Cosine" },
    { value = "triangle", label = "Triangle" },
    { value = "saw",      label = "Saw" },
    { value = "square",   label = "Square" },
}

local AUDIO_BAND_OPTS = {
    { value = "bass",  label = "Bass" },
    { value = "mid",   label = "Mid" },
    { value = "high",  label = "High" },
    { value = "rms",   label = "RMS" },
    { value = "peak",  label = "Peak" },
    { value = "onset", label = "Onset" },
}

local DRIVER_TYPES = {
    { value = "none",           label = "None" },
    { value = "phase_loop",     label = "PhaseLoop" },
    { value = "oscillator",     label = "Oscillator" },
    { value = "linear_drift",   label = "LinearDrift" },
    { value = "periodic_noise", label = "PeriodicNoise" },
    { value = "audio_envelope", label = "AudioEnvelope" },
    { value = "expression",     label = "Expression" },
}

local MODIFIER_KINDS = {
    { kind = "generator",  label = "+Generator" },
    { kind = "function",   label = "+Function" },
    { kind = "cycles",     label = "+Cycles" },
    { kind = "noise",      label = "+Noise" },
    { kind = "envelope",   label = "+Envelope" },
    { kind = "limits",     label = "+Limits" },
    { kind = "stepped",    label = "+Stepped" },
    { kind = "expression", label = "+Expression" },
}

local MOD_TITLE = {
    generator  = "Generator",
    ["function"] = "Function",
    cycles     = "Cycles",
    noise      = "Noise",
    envelope   = "Envelope",
    limits     = "Limits",
    stepped    = "Stepped",
    expression = "Expression",
}

-- Defensive UI helpers (compatible with full lib/ui.lua stack)
local function push_clip(x, y, w, h)
    if UI.push_clip then
        UI.push_clip(x, y, w, h)
    else
        UI.set_clip(x, y, w, h)
    end
end

local function pop_clip()
    if UI.pop_clip then
        UI.pop_clip()
    else
        UI.set_clip()
    end
end

local function register_scroll(id, x, y, w, h, z, on_wheel)
    if UI.register_scroll_region then
        UI.register_scroll_region(id, x, y, w, h, z, on_wheel)
    end
end

local function draw_scrollbar(id, x, y, w, h, scroll, content_h)
    if UI.draw_scrollbar then
        return UI.draw_scrollbar(id, x, y, w, h, scroll, content_h)
    end
    local max_s = math.max(0, (content_h or 0) - (h or 0))
    local cur = math.max(0, math.min(max_s, scroll or 0))
    return cur, false
end

local function text_insert(id, text, t)
    if UI.text_edit_insert then
        return UI.text_edit_insert(id, text or "", t)
    end
    return (text or "") .. (t or "")
end

local function text_key(id, text, key)
    if UI.text_edit_key then
        return UI.text_edit_key(id, text or "", key)
    end
    local cur = text or ""
    if key == "backspace" then
        return UI.utf8_pop(cur), true, false, false
    elseif key == "return" or key == "kpenter" then
        return cur, true, true, false
    elseif key == "escape" then
        return cur, true, false, true
    end
    return cur, false, false, false
end

local function state_rev(state)
    if state and state.status and state.status.state_revision ~= nil then
        return state.status.state_revision
    end
    return (state and state.nle_state_rev) or 0
end

local function is_finite(v)
    return type(v) == "number" and v == v and v ~= math.huge and v ~= -math.huge
end

local function finite_or(v, fb)
    local n = tonumber(v)
    if is_finite(n) then return n end
    return fb
end

local function int_clamped(v, lo, hi, fb)
    local n = math.floor(finite_or(v, fb) + 0.5)
    if lo and n < lo then n = lo end
    if hi and n > hi then n = hi end
    return n
end

local function norm_scope(sc)
    if sc == "comp_layer" then return "image_layer" end
    if sc == "comp_master" then return "image_master" end
    if sc == "video_clip" then return "clip" end
    if sc == "video_track" then return "track" end
    if sc == "video_master" or sc == "sequence_master" then return "master" end
    return tostring(sc or "")
end

local function is_source_scope(sc)
    local ns = norm_scope(sc)
    return ns == "image_layer" or ns == "image_master" or ns == "image_legacy"
end

local function scope_badge(ref)
    if not ref then return "[FX]" end
    local ns = norm_scope(ref.scope)
    if ref.is_source or ns == "image_layer" or ns == "image_master" or ns == "image_legacy" then
        return "[Source]"
    elseif ns == "clip" then
        return "[Clip]"
    elseif ns == "track" then
        return "[Track]"
    elseif ns == "master" then
        return "[Master]"
    end
    return "[FX]"
end

local function fx_ref_key(ref)
    if type(ref) ~= "table" or not ref.effect_id then return nil end
    return string.format("%s|%s|%s|%s",
        tostring(ref.comp_id or ""),
        norm_scope(ref.scope),
        tostring(ref.owner_id or 0),
        tostring(ref.effect_id))
end

local function fx_refs_same(a, b)
    if type(a) ~= "table" or type(b) ~= "table" then return false end
    if not a.effect_id or a.effect_id ~= b.effect_id then return false end
    if norm_scope(a.scope) ~= norm_scope(b.scope) then return false end
    if (a.owner_id or 0) ~= (b.owner_id or 0) then return false end
    if a.comp_id and b.comp_id and a.comp_id ~= "" and b.comp_id ~= "" and a.comp_id ~= b.comp_id then
        return false
    end
    return true
end

local function clone_fx_ref(ref)
    if type(ref) ~= "table" then return nil end
    return {
        comp_id     = ref.comp_id,
        clip_id     = ref.clip_id,
        scope       = ref.scope,
        owner_id    = ref.owner_id or 0,
        effect_id   = ref.effect_id,
        owner_label = ref.owner_label or "",
        effect_name = ref.effect_name or "Effect",
        is_source   = (ref.is_source == true) or is_source_scope(ref.scope),
    }
end

local function format_fx_ref_label(ref)
    if not ref then return "None" end
    local tag = scope_badge(ref)
    local owner = (ref.owner_label and ref.owner_label ~= "") and (tostring(ref.owner_label) .. " > ") or ""
    return tag .. " " .. owner .. tostring(ref.effect_name or "Effect")
end

local function find_effect_by_id(target, fx_id)
    if not target or not target.valid or not target.effects or not fx_id then return nil end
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
    if not state or not state.nle or not comp_id or comp_id == "" then return nil end
    local comps = state.nle.compositions
    if type(comps) == "table" then
        if comps[comp_id] and type(comps[comp_id]) == "table" then
            return comps[comp_id]
        end
        for _, c in ipairs(comps) do
            if c.comp_id == comp_id then return c end
        end
    end
    local d = state.nle.image_doc
    if d and (d.comp_id == comp_id or comp_id == "comp-main") then return d end
    return nil
end

local function find_layer_effect_recursive(layers, owner_id, fx_id)
    for _, layer in ipairs(layers or {}) do
        if owner_id == nil or layer.id == owner_id then
            for _, fx in ipairs(layer.effects or {}) do
                if fx.id == fx_id then return fx, layer end
            end
        end
        if layer.content and type(layer.content) == "table" and type(layer.content.children) == "table" then
            local found, flayer = find_layer_effect_recursive(layer.content.children, owner_id, fx_id)
            if found then return found, flayer end
        end
    end
    return nil, nil
end

local function find_effect_by_ref(state, ref)
    if not state or not state.nle or type(ref) ~= "table" or not ref.effect_id then return nil end
    local nle = state.nle
    local ns = norm_scope(ref.scope)
    local oid = ref.owner_id or 0
    local eid = ref.effect_id

    if ns == "image_layer" then
        if ref.comp_id and ref.comp_id ~= "" then
            local comp = find_comp_by_id(state, ref.comp_id)
            if comp then
                local fx = find_layer_effect_recursive(comp.layers, oid, eid)
                if fx then return fx end
            end
        end
        if nle.image_doc then
            local fx = find_layer_effect_recursive(nle.image_doc.layers, oid, eid)
            if fx then return fx end
        end
        for _, comp in ipairs(nle.compositions or {}) do
            local fx = find_layer_effect_recursive(comp.layers, oid, eid)
            if fx then return fx end
        end
    elseif ns == "image_master" then
        if ref.comp_id and ref.comp_id ~= "" then
            local comp = find_comp_by_id(state, ref.comp_id)
            if comp then
                for _, fx in ipairs(comp.master_fx or {}) do
                    if fx.id == eid then return fx end
                end
            end
        end
        if nle.image_doc then
            for _, fx in ipairs(nle.image_doc.master_fx or {}) do
                if fx.id == eid then return fx end
            end
        end
        for _, comp in ipairs(nle.compositions or {}) do
            for _, fx in ipairs(comp.master_fx or {}) do
                if fx.id == eid then return fx end
            end
        end
    elseif ns == "image_legacy" then
        for _, fx in ipairs(nle.image_effect_layers or {}) do
            if fx.id == eid then return fx end
        end
    elseif ns == "clip" then
        local cid = (oid ~= 0) and oid or ref.clip_id
        for _, tr in ipairs(KTimeline.get_active_tracks(nle)) do
            for _, cl in ipairs(tr.clips or {}) do
                if (not cid) or cl.id == cid then
                    for _, fx in ipairs(cl.effects or {}) do
                        if fx.id == eid then return fx end
                    end
                end
            end
        end
        for _, tr in ipairs(nle.tracks or {}) do
            for _, cl in ipairs(tr.clips or {}) do
                if (not cid) or cl.id == cid then
                    for _, fx in ipairs(cl.effects or {}) do
                        if fx.id == eid then return fx end
                    end
                end
            end
        end
    elseif ns == "track" then
        for _, tr in ipairs(KTimeline.get_active_tracks(nle)) do
            if tr.id == oid then
                for _, fx in ipairs(tr.effects or {}) do
                    if fx.id == eid then return fx end
                end
            end
        end
        for _, tr in ipairs(nle.tracks or {}) do
            if tr.id == oid then
                for _, fx in ipairs(tr.effects or {}) do
                    if fx.id == eid then return fx end
                end
            end
        end
    elseif ns == "master" then
        for _, fx in ipairs(nle.effect_layers or {}) do
            if fx.id == eid then return fx end
        end
    end
    return nil
end

local function glitch_has_procedural_event_tracks(fx)
    if not fx or fx.kind ~= "AdvancedGlitch" or type(fx.glitch_group) ~= "table" then
        return false
    end
    for _, tr in ipairs(fx.glitch_group.event_tracks or {}) do
        if type(tr) == "table" and tr.mode ~= nil and tr.mode ~= "authored" then
            return true
        end
    end
    return false
end

local function format_glitch_channel_label(fx, path)
    local p = tostring(path or "")
    if not fx or fx.kind ~= "AdvancedGlitch" or type(fx.glitch_group) ~= "table" then
        return p
    end
    local gg = fx.glitch_group
    if p == "master_mix" then return "Master Mix" end
    if p == "sequence_time_scale" then return "Sequence Time Scale" end
    if p:sub(1, 6) == "macro." then
        local mid = p:sub(7)
        for _, m in ipairs(gg.macros or {}) do
            if m.id == mid then
                return "Macro: " .. tostring(m.label or mid)
            end
        end
        return "Macro: " .. mid
    end
    if p:sub(1, 4) == "mod." then
        local mod_id, param_id = p:match("^mod%.([^%.]+)%.(.+)$")
        if mod_id and param_id then
            for _, m in ipairs(gg.modules or {}) do
                if m.id == mod_id then
                    return tostring(m.name or m.kind or mod_id) .. " · " .. param_id
                end
            end
            return mod_id .. " · " .. param_id
        end
    end
    return p
end

local function infer_glitch_param_bounds(param_id, val)
    local pid = tostring(param_id or ""):lower()
    local v = finite_or(val, 0.0)
    local lo, hi = 0.0, 1.0
    if pid == "master_mix" or pid == "amount" or pid == "coverage" or pid == "severity"
        or pid == "clustering" or pid == "variation" or pid == "probability"
        or pid:find("prob", 1, true) or pid:find("frac", 1, true) or pid:find("attenuation", 1, true)
    then
        lo, hi = 0.0, 1.0
    elseif pid:find("deg", 1, true) or pid:find("angle", 1, true) or pid:find("rotation", 1, true) then
        lo, hi = -180.0, 180.0
    elseif pid == "dx" or pid == "dy" or pid:find("shift", 1, true) or pid:find("offset", 1, true) or pid:find("drift", 1, true) then
        lo, hi = -128.0, 128.0
    elseif pid:find("gain", 1, true) or pid:find("strength", 1, true) then
        lo, hi = 0.0, 8.0
    elseif pid:find("count", 1, true) or pid:find("thickness", 1, true) or pid:find("block_", 1, true) or pid:find("size", 1, true) or pid:find("frames", 1, true) then
        lo, hi = 0.0, 128.0
    else
        lo = math.min(0.0, v - 1.0)
        hi = math.max(1.0, v + 1.0)
    end
    if v < lo then lo = v end
    if v > hi then hi = v end
    return lo, hi
end

local function build_glitch_animatable_props(fx)
    if not fx or fx.kind ~= "AdvancedGlitch" or type(fx.glitch_group) ~= "table" then
        return {}
    end
    local gg = fx.glitch_group
    local out = {}
    local mm = finite_or(gg.master_mix, 1.0)
    out[#out + 1] = {
        path = "master_mix",
        label = "Master Mix",
        group = "Glitch Group",
        unit = "",
        min = 0.0,
        max = 1.0,
        base = mm,
        evaluated = mm,
    }
    if gg.timing_mode == "sequence" or (type(gg.failure_stages) == "table" and #gg.failure_stages > 0) then
        local sts = finite_or(gg.sequence_time_scale, 1.0)
        out[#out + 1] = {
            path = "sequence_time_scale",
            label = "Sequence Time Scale",
            group = "Glitch Group",
            unit = "x",
            min = 0.05,
            max = 8.0,
            base = sts,
            evaluated = sts,
        }
    end
    for _, mac in ipairs(gg.macros or {}) do
        if type(mac) == "table" and type(mac.id) == "string" and mac.id ~= "" then
            local mv = finite_or(mac.value ~= nil and mac.value or mac.default_value, 0.5)
            out[#out + 1] = {
                path = "macro." .. mac.id,
                label = "Macro: " .. tostring(mac.label or mac.id),
                group = "Glitch Macros",
                unit = "",
                min = 0.0,
                max = 1.0,
                base = mv,
                evaluated = mv,
            }
        end
    end
    for _, m in ipairs(gg.modules or {}) do
        if type(m) == "table" and type(m.id) == "string" and m.id ~= "" and type(m.params) == "table" then
            local keys = {}
            for k, v in pairs(m.params) do
                if type(k) == "string" and type(v) == "number" and is_finite(v) then
                    keys[#keys + 1] = k
                end
            end
            table.sort(keys)
            local mname = tostring(m.name or m.kind or m.id)
            for _, pid in ipairs(keys) do
                local pv = m.params[pid]
                local lo, hi = infer_glitch_param_bounds(pid, pv)
                out[#out + 1] = {
                    path = "mod." .. m.id .. "." .. pid,
                    label = mname .. " · " .. pid,
                    group = mname,
                    unit = "",
                    min = lo,
                    max = hi,
                    base = pv,
                    evaluated = pv,
                }
            end
        end
    end
    return out
end

-- FU-02 / FU-T08: Collect ALL eligible effects for the current Video target
-- (linked Source Artwork layer effects + Composition Master FX + Clip FX + Track/Master FX)
-- returning items of `{ comp_id, clip_id, scope, owner_id, effect_id, owner_label, effect_name, effect_kind, is_glitch, is_source, fx }`.
local function collect_eligible_effects(target, state)
    local out = {}
    local seen = {}
    local function push_fx(item)
        if not item or not item.effect_id then return end
        local k = fx_ref_key(item)
        if seen[k] then return end
        seen[k] = true
        if item.fx then
            item.effect_kind = item.effect_kind or item.fx.kind
            item.is_glitch = (item.fx.kind == "AdvancedGlitch")
            if not item.effect_name or item.effect_name == "" then
                item.effect_name = (item.fx.kind == "AdvancedGlitch") and "Advanced Glitch" or (item.fx.kind or "Effect")
            end
        end
        out[#out + 1] = item
    end

    local nle = state and state.nle
    local clip_id = (target and target.clip and target.clip.id)
        or (target and target.clip_id)
        or (target and norm_scope(target.scope) == "clip" and target.owner_id)
        or nil

    local function push_comp_effects(comp, c_clip_id)
        if not comp then return end
        local comp_id = comp.comp_id
        local function walk_layers(layers)
            for _, layer in ipairs(layers or {}) do
                local l_lbl = (layer.name and layer.name ~= "") and layer.name or ("Layer " .. tostring(layer.id))
                for _, fx in ipairs(layer.effects or {}) do
                    push_fx({
                        comp_id     = comp_id,
                        clip_id     = c_clip_id,
                        scope       = "image_layer",
                        owner_id    = layer.id,
                        effect_id   = fx.id,
                        owner_label = l_lbl,
                        effect_name = fx.name or fx.kind or "Effect",
                        is_source   = true,
                        fx          = fx,
                    })
                end
                if layer.content and type(layer.content) == "table" and type(layer.content.children) == "table" then
                    walk_layers(layer.content.children)
                end
            end
        end
        walk_layers(comp.layers)
        local m_lbl = ((comp.name and comp.name ~= "") and comp.name or (comp_id or "Source")) .. " Master"
        for _, fx in ipairs(comp.master_fx or {}) do
            push_fx({
                comp_id     = comp_id,
                clip_id     = c_clip_id,
                scope       = "image_master",
                owner_id    = 0,
                effect_id   = fx.id,
                owner_label = m_lbl,
                effect_name = fx.name or fx.kind or "Effect",
                is_source   = true,
                fx          = fx,
            })
        end
    end

    if target and target.valid then
        -- 1. Linked Source Artwork Composition layer FX + composition Master FX
        if target.clip and target.clip.source_comp_id and target.clip.source_comp_id ~= "" then
            local comp = find_comp_by_id(state, target.clip.source_comp_id)
            push_comp_effects(comp, clip_id)
        end

        -- 2. Primary Target effects (Clip FX, Track FX, Master FX, or Image layer/master FX)
        local t_ns = norm_scope(target.scope)
        local t_src = is_source_scope(target.scope)
        local t_comp = target.comp_id or (t_src and nle and nle.active_comp_id) or nil
        local owner_lbl = ""
        if t_ns == "clip" then
            owner_lbl = (target.clip and target.clip.name and target.clip.name ~= "") and target.clip.name or "Clip FX"
        elseif t_ns == "track" then
            owner_lbl = target.breadcrumb or "Track FX"
        elseif t_ns == "master" then
            owner_lbl = "Sequence Master"
        else
            owner_lbl = target.breadcrumb or ""
        end
        for _, fx in ipairs(target.effects or {}) do
            push_fx({
                comp_id     = t_comp,
                clip_id     = clip_id,
                scope       = target.scope,
                owner_id    = target.owner_id or 0,
                effect_id   = fx.id,
                owner_label = owner_lbl,
                effect_name = fx.name or fx.kind or "Effect",
                is_source   = t_src,
                fx          = fx,
            })
        end

        -- 2b. Optional Clip-Only Override FX when a linked clip also has per-clip overrides
        if target.clip and t_ns ~= "clip" then
            local cl_lbl = (target.clip.name and target.clip.name ~= "") and target.clip.name or "Clip Override"
            for _, fx in ipairs(target.clip_effects or target.clip.effects or {}) do
                push_fx({
                    comp_id     = nil,
                    clip_id     = clip_id,
                    scope       = "clip",
                    owner_id    = target.clip.id,
                    effect_id   = fx.id,
                    owner_label = cl_lbl,
                    effect_name = fx.name or fx.kind or "Effect",
                    is_source   = false,
                    fx          = fx,
                })
            end
        end

        -- 3. Parent Track FX when a Clip is selected
        if (t_ns == "clip" or target.clip ~= nil) and target.track_id and nle then
            for _, tr in ipairs(nle.tracks or {}) do
                if tr.id == target.track_id then
                    local tr_lbl = "Track " .. ((tr.name and tr.name ~= "") and tr.name or tostring(tr.id))
                    for _, fx in ipairs(tr.effects or {}) do
                        push_fx({
                            comp_id     = nil,
                            clip_id     = nil,
                            scope       = "track",
                            owner_id    = tr.id,
                            effect_id   = fx.id,
                            owner_label = tr_lbl,
                            effect_name = fx.name or fx.kind or "Effect",
                            is_source   = false,
                            fx          = fx,
                        })
                    end
                    break
                end
            end
        end
    end

    -- 4. Sequence Master FX (always eligible in Video workspace)
    if nle and nle.effect_layers then
        for _, fx in ipairs(nle.effect_layers) do
            push_fx({
                comp_id     = nil,
                clip_id     = nil,
                scope       = "master",
                owner_id    = 0,
                effect_id   = fx.id,
                owner_label = "Sequence Master",
                effect_name = fx.name or fx.kind or "Effect",
                is_source   = false,
                fx          = fx,
            })
        end
    end

    return out
end

local function make_popover_effect_list(eligible_effects)
    local list = {}
    for _, ef in ipairs(eligible_effects or {}) do
        list[#list + 1] = {
            comp_id     = ef.comp_id,
            clip_id     = ef.clip_id,
            scope       = ef.scope,
            owner_id    = ef.owner_id or 0,
            effect_id   = ef.effect_id,
            owner_label = ef.owner_label or "",
            effect_name = ef.effect_name or "Effect",
            effect_kind = ef.effect_kind,
            is_glitch   = ef.is_glitch == true,
            is_source   = ef.is_source == true,
        }
    end
    return list
end

-- FU-06: Resolve the currently selected Inspector effect ref (NO implicit first-effect guess!)
local function resolve_inspector_fx_ref(target, state, eligible_effects)
    local raw = state and state.selected_fx_ref
    if type(raw) == "table" and raw.effect_id then
        -- Match against eligible_effects first to inherit accurate clip_id/owner_label
        for _, ef in ipairs(eligible_effects or {}) do
            if fx_refs_same(raw, ef) then
                return clone_fx_ref(ef)
            end
        end
        local fx = find_effect_by_ref(state, raw)
        if fx then
            local ref = clone_fx_ref(raw)
            ref.effect_name = (ref.effect_name and ref.effect_name ~= "" and ref.effect_name ~= "Effect")
                and ref.effect_name or (fx.name or fx.kind or "Effect")
            if not ref.clip_id and target and target.clip and target.clip.source_comp_id
                and ref.comp_id and target.clip.source_comp_id == ref.comp_id then
                ref.clip_id = target.clip.id
            end
            return ref
        end
    end

    local sel_id = state and state.selected_fx_id
    if sel_id ~= nil then
        -- Prefer match on primary target scope first
        if target and target.valid then
            for _, ef in ipairs(eligible_effects or {}) do
                if ef.effect_id == sel_id and norm_scope(ef.scope) == norm_scope(target.scope)
                    and (ef.owner_id or 0) == (target.owner_id or 0) then
                    return clone_fx_ref(ef)
                end
            end
        end
        for _, ef in ipairs(eligible_effects or {}) do
            if ef.effect_id == sel_id then
                return clone_fx_ref(ef)
            end
        end
    end
    return nil
end

-- FU-06 / FU-T07: Sync Animation Dock to Inspector selected effect unless pinned!
local function sync_animation_dock_target(target, state, eligible_effects)
    if MotionWS.pinned then
        if MotionWS.pinned_ref and find_effect_by_ref(state, MotionWS.pinned_ref) then
            local pref = MotionWS.pinned_ref
            if not pref.clip_id and target and target.clip and target.clip.source_comp_id
                and pref.comp_id and target.clip.source_comp_id == pref.comp_id then
                pref.clip_id = target.clip.id
            end
            MotionWS.active_fx_ref = pref
            -- Keep selected_anim_prop constrained to pinned effect if it drifts
            if state.selected_anim_prop and not fx_refs_same(state.selected_anim_prop, pref) then
                local pfx = find_effect_by_ref(state, pref)
                if pfx and pfx.animated_channels and pfx.animated_channels[1] then
                    local ch = pfx.animated_channels[1]
                    state.selected_anim_prop = {
                        comp_id = pref.comp_id, clip_id = pref.clip_id,
                        scope = pref.scope, owner_id = pref.owner_id or 0,
                        effect_id = pref.effect_id, effect_name = pref.effect_name,
                        owner_label = pref.owner_label, is_source = pref.is_source,
                        path = ch.path, label = ch.path, keep_tab = true,
                    }
                else
                    state.selected_anim_prop = nil
                end
                MotionWS._drag_key = nil
                MotionWS.selected_key_idx = 1
            end
            return
        else
            -- Pinned effect was deleted; cleanly unpin
            MotionWS.pinned = false
            MotionWS.pinned_ref = nil
            MotionWS._last_synced_fx_key = nil
        end
    end

    local insp_ref = resolve_inspector_fx_ref(target, state, eligible_effects)
    local new_key = fx_ref_key(insp_ref)
    if new_key ~= MotionWS._last_synced_fx_key then
        MotionWS._last_synced_fx_key = new_key
        MotionWS.active_fx_ref = insp_ref
        MotionWS._drag_key = nil
        MotionWS.selected_key_idx = 1
        MotionWS.curve_view = nil
        MotionWS._last_error = nil

        if insp_ref then
            local sel = state.selected_anim_prop
            if sel and fx_refs_same(sel, insp_ref) then
                -- Enrich missing comp_id/clip_id on already-matching property selection
                sel.comp_id = sel.comp_id or insp_ref.comp_id
                sel.clip_id = sel.clip_id or insp_ref.clip_id
                sel.owner_label = sel.owner_label or insp_ref.owner_label
                sel.is_source = (sel.is_source == true) or (insp_ref.is_source == true)
            else
                -- Select first animated channel on new effect, or clear selection so user NEVER edits old effect!
                local nfx = find_effect_by_ref(state, insp_ref)
                if nfx and nfx.animated_channels and nfx.animated_channels[1] then
                    local ch = nfx.animated_channels[1]
                    state.selected_anim_prop = {
                        comp_id = insp_ref.comp_id,
                        clip_id = insp_ref.clip_id,
                        scope = insp_ref.scope,
                        owner_id = insp_ref.owner_id or 0,
                        effect_id = insp_ref.effect_id,
                        effect_name = insp_ref.effect_name,
                        owner_label = insp_ref.owner_label,
                        is_source = insp_ref.is_source,
                        path = ch.path,
                        label = ch.path,
                        keep_tab = true,
                    }
                else
                    state.selected_anim_prop = nil
                end
            end
        else
            -- No Inspector effect selected: drop stale prop if it no longer resolves
            if state.selected_anim_prop and not find_effect_by_ref(state, state.selected_anim_prop) then
                state.selected_anim_prop = nil
            end
        end
    else
        MotionWS.active_fx_ref = insp_ref
        if state.selected_anim_prop and insp_ref and fx_refs_same(state.selected_anim_prop, insp_ref) then
            state.selected_anim_prop.comp_id = state.selected_anim_prop.comp_id or insp_ref.comp_id
            state.selected_anim_prop.clip_id = state.selected_anim_prop.clip_id or insp_ref.clip_id
            state.selected_anim_prop.owner_label = state.selected_anim_prop.owner_label or insp_ref.owner_label
        end
    end
end

local function enrich_sel_with_context(sel, target, eligible_effects)
    if not sel then return nil end
    for _, ef in ipairs(eligible_effects or {}) do
        if fx_refs_same(sel, ef) then
            sel.comp_id = sel.comp_id or ef.comp_id
            sel.clip_id = sel.clip_id or ef.clip_id
            sel.owner_label = sel.owner_label or ef.owner_label
            sel.effect_name = sel.effect_name or ef.effect_name
            sel.is_source = (sel.is_source == true) or (ef.is_source == true)
            break
        end
    end
    if not sel.clip_id and target and target.clip then
        local ns = norm_scope(sel.scope)
        if ns == "clip" and (sel.owner_id or 0) == target.clip.id then
            sel.clip_id = target.clip.id
        elseif is_source_scope(sel.scope) and target.clip.source_comp_id
            and (not sel.comp_id or sel.comp_id == target.clip.source_comp_id) then
            sel.clip_id = target.clip.id
            sel.comp_id = sel.comp_id or target.clip.source_comp_id
        end
    end
    return sel
end

local function resolve_selected_prop(target, state, eligible_effects)
    local sel = state and state.selected_anim_prop
    if not sel then return nil, nil, nil end
    enrich_sel_with_context(sel, target, eligible_effects)
    local fx = find_effect_by_ref(state, sel)
    if not fx then return nil, nil, nil end
    local ch = find_channel_on(fx, sel.path)
    return sel, fx, ch
end

local function read_base_fallback(fx, path, fallback)
    if not fx or not path then return fallback or 0.0 end
    if path == "opacity" then return fx.opacity or 1.0 end
    if fx.kind == "AdvancedGlitch" and type(fx.glitch_group) == "table" then
        local gg = fx.glitch_group
        if path == "master_mix" then
            return finite_or(gg.master_mix, 1.0)
        elseif path == "sequence_time_scale" then
            return finite_or(gg.sequence_time_scale, 1.0)
        elseif path:sub(1, 6) == "macro." then
            local mid = path:sub(7)
            for _, mac in ipairs(gg.macros or {}) do
                if mac.id == mid then
                    return finite_or(mac.value ~= nil and mac.value or mac.default_value, fallback or 0.5)
                end
            end
        elseif path:sub(1, 4) == "mod." then
            local mod_id, param_id = path:match("^mod%.([^%.]+)%.(.+)$")
            if mod_id and param_id then
                for _, m in ipairs(gg.modules or {}) do
                    if m.id == mod_id and type(m.params) == "table" and m.params[param_id] ~= nil then
                        return finite_or(m.params[param_id], fallback or 0.0)
                    end
                end
            end
        end
    end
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

local function collect_target_channels(target, state, eligible_effects, restrict_ref)
    local out = {}
    local list = eligible_effects or collect_eligible_effects(target, state)
    local function push_fx_channels(ref_info, fx)
        if not fx then return end
        local tag = scope_badge(ref_info)
        local owner = (ref_info.owner_label and ref_info.owner_label ~= "")
            and (ref_info.owner_label .. " > ") or ""
        local fx_lbl = fx.name or (fx.kind == "AdvancedGlitch" and "Advanced Glitch") or fx.kind or "Effect"
        for _, ch in ipairs(fx.animated_channels or {}) do
            local prop_lbl = format_glitch_channel_label(fx, ch.path)
            out[#out + 1] = {
                comp_id     = ref_info.comp_id,
                clip_id     = ref_info.clip_id,
                scope       = ref_info.scope,
                owner_id    = ref_info.owner_id or 0,
                owner_label = ref_info.owner_label or "",
                is_source   = ref_info.is_source == true,
                is_glitch   = (fx.kind == "AdvancedGlitch"),
                effect_kind = fx.kind,
                badge       = tag,
                fx          = fx,
                ch          = ch,
                label       = owner .. fx_lbl .. " · " .. prop_lbl,
            }
        end
    end
    if restrict_ref then
        local rfx = find_effect_by_ref(state, restrict_ref)
        push_fx_channels(restrict_ref, rfx)
        return out
    end
    for _, ef in ipairs(list) do
        local fx = ef.fx or find_effect_by_ref(state, ef)
        push_fx_channels(ef, fx)
    end
    return out
end

-- ---------------------------------------------------------------------------
-- Authoritative Rust FFI Caches (V1-003, V1-005 / ENG-T10 / FU-06 comp_id+clip_id)
-- ---------------------------------------------------------------------------

local function fetch_effect_eval_cached(state, comp_id, clip_id, scope, owner_id, effect_id, frame)
    if not state or not state.bridge or not state.bridge.animation_command then return nil end
    local rev = state_rev(state)
    if MotionWS._eval_cache_rev ~= rev then
        MotionWS._eval_cache = {}
        MotionWS._eval_cache_rev = rev
    end
    local key = string.format("%s|%s|%s|%s|%s|%s|%.3f",
        tostring(rev), tostring(comp_id or ""), tostring(clip_id or ""),
        tostring(scope), tostring(owner_id or 0), tostring(effect_id), tonumber(frame) or 0)
    local cached = MotionWS._eval_cache[key]
    if cached ~= nil then
        return cached ~= false and cached or nil
    end
    local res = state.bridge:animation_command({
        op = "eval_effect_channels",
        comp_id = comp_id,
        clip_id = clip_id,
        scope = scope,
        owner_id = owner_id or 0,
        effect_id = effect_id,
        frame = frame or 0,
    })
    if res and res.ok then
        MotionWS._eval_cache[key] = res
        return res
    end
    MotionWS._eval_cache[key] = false
    return nil
end

local function fetch_curve_samples_cached(state, comp_id, clip_id, scope, owner_id, effect_id, path, start_f, end_f, step, sample_count)
    if not state or not state.bridge or not state.bridge.animation_command then return nil end
    local rev = state_rev(state)
    if MotionWS._curve_cache_rev ~= rev then
        MotionWS._curve_cache = {}
        MotionWS._curve_cache_rev = rev
    end
    local sc = math.max(2, math.min(512, math.floor(sample_count or 160)))
    local stp = step or ((end_f - start_f) / math.max(1, sc - 1))
    local key = string.format("%s|%s|%s|%s|%s|%s|%s|%.3f|%.3f|%.4f|%d",
        tostring(rev), tostring(comp_id or ""), tostring(clip_id or ""),
        tostring(scope), tostring(owner_id or 0), tostring(effect_id),
        tostring(path), start_f, end_f, stp, sc)
    local cached = MotionWS._curve_cache[key]
    if cached ~= nil then
        return cached ~= false and cached or nil
    end
    local res = state.bridge:animation_command({
        op = "sample_property_curve",
        comp_id = comp_id,
        clip_id = clip_id,
        scope = scope,
        owner_id = owner_id or 0,
        effect_id = effect_id,
        path = path,
        start_frame = start_f,
        end_frame = end_f,
        step = stp,
        samples = sc,
    })
    if res and res.ok and type(res.samples) == "table" then
        MotionWS._curve_cache[key] = res
        return res
    end
    MotionWS._curve_cache[key] = false
    return nil
end

local function fetch_point_eval_cached(state, comp_id, clip_id, scope, owner_id, effect_id, path, cur_f, fx, fallback_base)
    -- 1. Try fast batched `eval_effect_channels` first (covers all animated channels on effect in 1 call)
    local ev = fetch_effect_eval_cached(state, comp_id, clip_id, scope, owner_id, effect_id, cur_f)
    if ev and ev.values and ev.values[path] ~= nil then
        return {
            base = tonumber(ev.base_values and ev.base_values[path]) or fallback_base or 0.0,
            evaluated = tonumber(ev.values[path]) or fallback_base or 0.0,
            domain_frame = tonumber(ev.domain_frames and ev.domain_frames[path]) or cur_f,
            authoritative = true,
        }
    end
    -- 2. Single-frame `sample_property_curve` works even before a channel is created or for canonical aliases
    if state and state.bridge and state.bridge.animation_command then
        local rev = state_rev(state)
        if MotionWS._eval_cache_rev ~= rev then
            MotionWS._eval_cache = {}
            MotionWS._eval_cache_rev = rev
        end
        local pkey = string.format("pt|%s|%s|%s|%s|%s|%s|%s|%.3f",
            tostring(rev), tostring(comp_id or ""), tostring(clip_id or ""),
            tostring(scope), tostring(owner_id or 0), tostring(effect_id),
            tostring(path), tonumber(cur_f) or 0)
        local cached = MotionWS._eval_cache[pkey]
        if cached ~= nil then
            if cached ~= false then return cached end
        else
            local res = state.bridge:animation_command({
                op = "sample_property_curve",
                comp_id = comp_id,
                clip_id = clip_id,
                scope = scope,
                owner_id = owner_id or 0,
                effect_id = effect_id,
                path = path,
                frames = { cur_f or 0 },
            })
            if res and res.ok and res.samples and res.samples[1] then
                local s = res.samples[1]
                local pt = {
                    base = tonumber(s.base) or tonumber(res.base) or fallback_base or 0.0,
                    evaluated = tonumber(s.evaluated) or fallback_base or 0.0,
                    domain_frame = tonumber(s.domain_frame) or cur_f or 0,
                    derivative = tonumber(s.derivative) or 0.0,
                    authoritative = true,
                }
                MotionWS._eval_cache[pkey] = pt
                return pt
            end
            MotionWS._eval_cache[pkey] = false
        end
    end
    local b = read_base_fallback(fx, path, fallback_base)
    return { base = b, evaluated = b, domain_frame = cur_f or 0, authoritative = false }
end

local function fetch_recipe_compat_cached(state, comp_id, clip_id, scope, owner_id, effect_id, period_f, cycles)
    if not state or not state.bridge or not state.bridge.animation_command then return nil end
    local rev = state_rev(state)
    if MotionWS._recipe_cache_rev ~= rev then
        MotionWS._recipe_cache = {}
        MotionWS._recipe_cache_rev = rev
    end
    local key = string.format("%s|%s|%s|%s|%s|%s|%d|%d",
        tostring(rev), tostring(comp_id or ""), tostring(clip_id or ""),
        tostring(scope), tostring(owner_id or 0), tostring(effect_id),
        math.max(2, math.floor(period_f or 150)), math.floor(cycles or 1))
    local cached = MotionWS._recipe_cache[key]
    if cached ~= nil then
        return cached ~= false and cached or nil
    end
    local res = state.bridge:animation_command({
        op = "check_recipe_compat",
        comp_id = comp_id,
        clip_id = clip_id,
        scope = scope,
        owner_id = owner_id or 0,
        effect_id = effect_id,
        period_frames = math.max(2, math.floor(period_f or 150)),
        cycles = math.floor(cycles or 1),
    })
    if res and res.ok and type(res.recipes) == "table" then
        MotionWS._recipe_cache[key] = res.recipes
        return res.recipes
    end
    MotionWS._recipe_cache[key] = false
    return nil
end

local function fetch_animatable_props_cached(state, comp_id, clip_id, scope, owner_id, effect_id, frame)
    if not state or not state.bridge or not state.bridge.animation_command or not effect_id then return nil end
    local rev = state_rev(state)
    if MotionWS._props_cache_rev ~= rev then
        MotionWS._props_cache = {}
        MotionWS._props_cache_rev = rev
    end
    local key = string.format("%s|%s|%s|%s|%s|%s|%.1f",
        tostring(rev), tostring(comp_id or ""), tostring(clip_id or ""),
        tostring(scope), tostring(owner_id or 0), tostring(effect_id),
        math.floor((tonumber(frame) or 0) + 0.5))
    local cached = MotionWS._props_cache[key]
    if cached ~= nil then
        return cached ~= false and cached or nil
    end
    local res = state.bridge:animation_command({
        op = "list_animatable_properties",
        comp_id = comp_id,
        clip_id = clip_id,
        scope = scope,
        owner_id = owner_id or 0,
        effect_id = effect_id,
        frame = frame or 0,
    })
    if res and res.ok and type(res.properties) == "table" then
        MotionWS._props_cache[key] = res.properties
        return res.properties
    end
    MotionWS._props_cache[key] = false
    return nil
end

-- ---------------------------------------------------------------------------
-- Channel Deep-Copy, Sanitization & Authoritative Commit
-- ---------------------------------------------------------------------------

local function sel_sig(sel)
    if not sel then return "" end
    return tostring(sel.comp_id or "") .. ":" .. tostring(sel.scope) .. ":" .. tostring(sel.owner_id or 0) .. ":" .. tostring(sel.effect_id) .. ":" .. tostring(sel.path)
end

local function make_or_clone_channel(sel, ch)
    local out
    if ch then
        out = json.deep_copy(ch)
        out.keys = json.array(out.keys or {})
        out.modifiers = json.array(out.modifiers or {})
        out["repeat"] = out["repeat"] or out.repeat_mode or "none"
        out.repeat_mode = nil
        out.orphan_reason = nil
        if out.enabled == nil then out.enabled = true end
        out.domain = out.domain or ((sel.scope == "clip" or sel.scope == "video_clip") and "clip_local" or "sequence")
        out.combine = out.combine or "replace"
    else
        out = {
            path = sel.path,
            enabled = true,
            domain = (sel.scope == "clip" or sel.scope == "video_clip") and "clip_local" or "sequence",
            ["repeat"] = "none",
            combine = "replace",
            keys = json.array({}),
            modifiers = json.array({}),
        }
    end
    return out
end

local function sanitize_channel(ch)
    if ch.clamp_min ~= nil and ch.clamp_max ~= nil and ch.clamp_min > ch.clamp_max then
        ch.clamp_max = ch.clamp_min
    end
    if ch.driver then
        local d = ch.driver
        if d.kind == "phase_loop" then
            d.period_frames = int_clamped(d.period_frames, 1, 100000, 150)
            d.signed_cycles = int_clamped(d.signed_cycles, -64, 64, 1)
            d.offset_turns = finite_or(d.offset_turns, 0.0)
            d.scale = finite_or(d.scale, 1.0)
            d.wrap = (d.wrap ~= false)
        elseif d.kind == "oscillator" then
            d.period_frames = int_clamped(d.period_frames, 1, 100000, 150)
            d.cycles = int_clamped(d.cycles, -64, 64, 1)
            d.amplitude = finite_or(d.amplitude, 0.25)
            d.offset = finite_or(d.offset, 0.0)
            d.phase_turns = finite_or(d.phase_turns, 0.0)
            d.wave = d.wave or "sine"
        elseif d.kind == "linear_drift" then
            d.velocity_per_sec = finite_or(d.velocity_per_sec, 0.5)
            d.offset = finite_or(d.offset, 0.0)
        elseif d.kind == "periodic_noise" then
            d.period_frames = int_clamped(d.period_frames, 1, 100000, 150)
            d.seed = int_clamped(d.seed, 0, 2147483647, 42)
            d.harmonics = int_clamped(d.harmonics, 1, 8, 3)
            d.amplitude = finite_or(d.amplitude, 0.25)
            d.offset = finite_or(d.offset, 0.0)
        elseif d.kind == "audio_envelope" then
            d.band = d.band or "bass"
            d.depth = finite_or(d.depth, 0.8)
            d.offset = finite_or(d.offset, 0.0)
        elseif d.kind == "expression" then
            d.source = tostring(d.source or "base")
            d.period_frames = int_clamped(d.period_frames, 1, 100000, 150)
        elseif d.kind == "link_param" then
            d.source_layer_id = int_clamped(d.source_layer_id, 0, 2147483647, 0)
            d.source_param = tostring(d.source_param or "")
            d.scale = finite_or(d.scale, 1.0)
            d.offset = finite_or(d.offset, 0.0)
        end
    end
    for _, m in ipairs(ch.modifiers or {}) do
        m.enabled = (m.enabled ~= false)
        m.influence = math.max(0.0, math.min(1.0, finite_or(m.influence, 1.0)))
        if m.restrict_start ~= nil and m.restrict_end ~= nil and m.restrict_start > m.restrict_end then
            m.restrict_end = m.restrict_start
        end
        if m.kind == "generator" then
            m.c0 = finite_or(m.c0, 0.0)
            m.c1 = finite_or(m.c1, 0.0)
            m.c2 = finite_or(m.c2, 0.0)
            m.additive = (m.additive == true)
        elseif m.kind == "function" then
            m.wave = m.wave or "sine"
            m.amplitude = finite_or(m.amplitude, 0.25)
            m.period_frames = int_clamped(m.period_frames, 1, 100000, 150)
            m.cycles = int_clamped(m.cycles, -64, 64, 1)
            m.phase_turns = finite_or(m.phase_turns, 0.0)
            m.offset = finite_or(m.offset, 0.0)
            m.additive = (m.additive ~= false)
        elseif m.kind == "cycles" then
            m.before_mode = m.before_mode or "none"
            m.after_mode = m.after_mode or "none"
            m.count_before = int_clamped(m.count_before, 0, 9999, 0)
            m.count_after = int_clamped(m.count_after, 0, 9999, 0)
        elseif m.kind == "noise" then
            m.seed = int_clamped(m.seed, 0, 2147483647, 42)
            m.scale_frames = math.max(0.25, finite_or(m.scale_frames, 12.0))
            m.strength = finite_or(m.strength, 0.2)
            m.offset = finite_or(m.offset, 0.0)
            m.octaves = int_clamped(m.octaves, 1, 8, 3)
            m.periodic = (m.periodic == true)
            m.period_frames = int_clamped(m.period_frames, 1, 100000, 150)
            m.additive = (m.additive ~= false)
        elseif m.kind == "envelope" then
            m.reference = finite_or(m.reference, 0.0)
            m.min_val = finite_or(m.min_val, -1.0)
            m.max_val = finite_or(m.max_val, 1.0)
        elseif m.kind == "limits" then
            m.use_min = (m.use_min == true)
            m.use_max = (m.use_max == true)
            m.min_val = finite_or(m.min_val, 0.0)
            m.max_val = finite_or(m.max_val, 1.0)
            if m.use_min and m.use_max and m.min_val > m.max_val then
                m.max_val = m.min_val
            end
        elseif m.kind == "stepped" then
            m.step_frames = math.max(0.25, finite_or(m.step_frames, 2.0))
            m.offset_frames = finite_or(m.offset_frames, 0.0)
            if m.start_frame ~= nil and m.end_frame ~= nil and m.start_frame > m.end_frame then
                m.end_frame = m.start_frame
            end
        elseif m.kind == "expression" then
            m.source = tostring(m.source or "base")
            m.period_frames = int_clamped(m.period_frames, 1, 100000, 150)
            m.additive = (m.additive == true)
        end
    end
    return ch
end

local function commit_channel_cmd(sel, ch_tbl, dispatch, state)
    sanitize_channel(ch_tbl)
    local prev_toast = state and state.toast_msg
    local prev_err = state and state.toast_err
    local res = dispatch("anim.set_channel", {
        comp_id = sel.comp_id,
        clip_id = sel.clip_id,
        scope = sel.scope,
        owner_id = sel.owner_id or 0,
        effect_id = sel.effect_id,
        channel = ch_tbl,
    })
    -- Invalidate local caches so immediate redraw queries fresh Rust state
    MotionWS._curve_cache_rev = nil
    MotionWS._eval_cache_rev = nil
    MotionWS._props_cache_rev = nil
    local sig = sel_sig(sel)
    if type(res) == "table" and res.ok == false then
        MotionWS._last_error = tostring(res.error or "Animation update rejected")
        MotionWS._last_error_sig = sig
        return false, MotionWS._last_error
    elseif state and state.toast_err and state.toast_msg and (state.toast_msg ~= prev_toast or not prev_err) then
        MotionWS._last_error = tostring(state.toast_msg)
        MotionWS._last_error_sig = sig
        return false, MotionWS._last_error
    else
        MotionWS._last_error = nil
        MotionWS._last_error_sig = nil
        return true, nil
    end
end

-- ---------------------------------------------------------------------------
-- Responsive Layout Helpers (Zero Clipping / Overlap at 1280x720 @ 100%-200%)
-- ---------------------------------------------------------------------------

-- Wrapping row of clickable buttons/chips; returns clicked item (or nil) and total height consumed.
local function wrap_chip_row(id_prefix, items, active_val, x, y, w, opts)
    opts = opts or {}
    local f = opts.font or UI.fonts.xs
    local bh = opts.h or 20
    local gap_x = opts.gap_x or 3
    local gap_y = opts.gap_y or 3
    local pad_x = opts.pad_x or 10
    local cx, cy = x, y
    local clicked_val = nil
    local max_right = x + math.max(60, w)
    for idx, item in ipairs(items) do
        local lbl = item.label or tostring(item.value or item.id or idx)
        local val = (item.value ~= nil) and item.value or item.id
        local bw = math.min(max_right - x, f:getWidth(lbl) + pad_x)
        if cx > x and (cx + bw) > max_right then
            cx = x
            cy = cy + bh + gap_y
        end
        local is_act = (active_val ~= nil and active_val == val) or (item.active == true)
        local bopts = {
            active = is_act,
            ghost = (not item.primary) and (not item.danger) and (not is_act),
            primary = item.primary,
            danger = item.danger,
            disabled = item.disabled == true,
            tooltip = item.tooltip,
            font = f,
            align = "center",
        }
        if UI.button(id_prefix .. "_" .. tostring(val or idx), lbl, cx, cy, bw, bh, bopts) then
            clicked_val = val
        end
        cx = cx + bw + gap_x
    end
    return clicked_val, (cy - y) + bh + gap_y
end

-- Compact inline numeric slider with auto-expanding display range if value sits outside nominal bounds.
local function param_slider(id, label, value, lo, hi, x, y, w, opts)
    opts = opts or {}
    local v = finite_or(value, lo)
    local d_lo, d_hi = lo, hi
    if v < d_lo then d_lo = v - math.max(1.0, math.abs(v) * 0.25) end
    if v > d_hi then d_hi = v + math.max(1.0, math.abs(v) * 0.25) end
    if d_hi <= d_lo then d_hi = d_lo + 1.0 end
    local nv, chg, hh = UI.slider(id, label, v, d_lo, d_hi, x, y, w, opts)
    return nv, chg, hh
end

-- Compact integer slider + [-] / [+] steppers + optional quick action button (e.g. [Work] or [Flip] or [Rand])
local function int_slider_with_steppers(id, label, value, lo, hi, x, y, w, extra_btn_lbl, extra_btn_val)
    local v = int_clamped(value, lo, hi, lo)
    local btn_w = 22
    local extra_w = extra_btn_lbl and (UI.fonts.xs:getWidth(extra_btn_lbl) + 10) or 0
    local right_w = btn_w * 2 + 4 + (extra_w > 0 and (extra_w + 3) or 0)
    local sl_w = math.max(40, w - right_w - 4)
    local nv, chg, hh = UI.slider(id .. "_sl", label, v, lo, hi, x, y, sl_w, { int = true, fmt = "%d" })
    local bx = x + sl_w + 4
    local by = y + 14
    if UI.button(id .. "_dec", "-", bx, by, btn_w, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        nv = math.max(lo, v - 1)
        chg = (nv ~= v)
    end
    bx = bx + btn_w + 2
    if UI.button(id .. "_inc", "+", bx, by, btn_w, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        nv = math.min(hi, v + 1)
        chg = (nv ~= v)
    end
    if extra_btn_lbl and extra_w > 0 then
        bx = bx + btn_w + 3
        if UI.button(id .. "_ex", extra_btn_lbl, bx, by, extra_w, 20, { ghost = true, font = UI.fonts.xs, align = "center" }) then
            nv = int_clamped(extra_btn_val, lo, hi, v)
            chg = true
        end
    end
    return nv, chg, hh
end

local function compute_prop_bounds(sel, base_v)
    local p_min = tonumber(sel and sel.min)
    local p_max = tonumber(sel and sel.max)
    if not is_finite(p_min) or not is_finite(p_max) or p_max <= p_min then
        local b = finite_or(base_v, 0.0)
        local span = math.max(1.0, math.abs(b) * 2.0)
        p_min = math.min(0.0, b - span)
        p_max = math.max(1.0, b + span)
    end
    local span = math.max(1.0, p_max - p_min)
    return p_min, p_max, span
end

local function active_work_range(state)
    local st = (state and state.status) or {}
    local seq_total = math.max(2, st.nle_total_frames or st.active_comp_frames or 150)
    local work_in = (state and state.nle and state.nle.work_in) or 0
    local work_out = (state and state.nle and state.nle.work_out) or 0
    local has_work = (work_out > work_in + 1)
    local start_f = has_work and work_in or 0
    local period_f = has_work and (work_out - work_in) or seq_total
    local fps = st.nle_fps or st.active_comp_fps or 30.0
    local cur_f = st.current_frame or 0
    return start_f, period_f, seq_total, fps, cur_f, has_work
end

local function draw_orphan_banner(id, reason, x, y, w, on_remove)
    local f = UI.fonts.xs
    love.graphics.setFont(f)
    local msg = "ORPHAN CHANNEL: " .. tostring(reason)
    local btn_w = 64
    local text_w = math.max(60, w - btn_w - 18)
    local _, lines = f:getWrap(msg, text_w)
    local h = math.max(26, #lines * f:getHeight() + 10)
    UI.set_color(UI.theme.warn_bg or UI.theme.danger_bg)
    love.graphics.rectangle("fill", x, y, w, h)
    UI.solid_rect_outline(x, y, w, h, UI.theme.warn)
    UI.set_color(UI.theme.warn)
    love.graphics.printf(msg, x + 6, y + 5, text_w, "left")
    if UI.button(id, "Remove", x + w - btn_w - 4, y + math.floor((h - 20) * 0.5), btn_w, 20, { danger = true, font = f, align = "center" }) then
        on_remove()
    end
    return h + 4
end

-- ---------------------------------------------------------------------------
-- 1. Keyframes / Dope Sheet Panel (100+ Virtualized Rows, Source/Clip Grouping, Real `U` Filter)
-- ---------------------------------------------------------------------------
local function build_keyframes_rows(target, state, eligible_effects, cur_f)
    local restrict_ref = (MotionWS.pinned and MotionWS.pinned_ref) or nil
    local chans = collect_target_channels(target, state, eligible_effects, restrict_ref)

    local rows = {}
    local seen_prop = {}
    local clip_keyed_count = 0

    local sel_clip = resolve_selected_video_clip(state)
    if sel_clip then
        local cprops, keyed_cnt = get_visible_clip_props(sel_clip, MotionWS.only_animated == true)
        clip_keyed_count = keyed_cnt
        if #cprops > 0 then
            rows[#rows + 1] = {
                kind = "header",
                is_clip = true,
                title = string.format("CLIP PROPERTIES — %s (%d keyed)", tostring(sel_clip.name or "Clip"), keyed_cnt),
            }
            for _, item in ipairs(cprops) do
                rows[#rows + 1] = {
                    kind = "clip_prop",
                    clip = sel_clip,
                    cp = item.cp,
                    ktr = item.ktr,
                    key_count = item.key_count,
                }
            end
        end
    end

    local src_chans, clip_chans = {}, {}
    for _, c in ipairs(chans) do
        local pk = string.format("%s|%s|%s|%s|%s",
            tostring(c.comp_id or ""), norm_scope(c.scope), tostring(c.owner_id or 0),
            tostring(c.fx.id), tostring(c.ch.path))
        seen_prop[pk] = true
        if c.is_source then
            src_chans[#src_chans + 1] = c
        else
            clip_chans[#clip_chans + 1] = c
        end
    end

    if #src_chans > 0 then
        rows[#rows + 1] = {
            kind = "header",
            is_source = true,
            title = string.format("[Source] Linked Artwork Animated Channels (%d)", #src_chans),
        }
        for _, c in ipairs(src_chans) do
            rows[#rows + 1] = { kind = "channel", c = c }
        end
    end

    if #clip_chans > 0 then
        rows[#rows + 1] = {
            kind = "header",
            is_source = false,
            title = string.format("[Clip / Seq] Timeline Animated Channels (%d)", #clip_chans),
        }
        for _, c in ipairs(clip_chans) do
            rows[#rows + 1] = { kind = "channel", c = c }
        end
    end

    -- UX-41: When `only_animated == false`, also list ALL eligible unanimated properties of the selected/active effect!
    if not MotionWS.only_animated then
        local active_ref = MotionWS.active_fx_ref
        if active_ref then
            local rust_props = fetch_animatable_props_cached(
                state, active_ref.comp_id, active_ref.clip_id,
                active_ref.scope, active_ref.owner_id or 0, active_ref.effect_id, cur_f
            ) or {}
            local afx = find_effect_by_ref(state, active_ref)
            -- Merge AdvancedGlitch group/macro/module properties (`master_mix`, `macro.<id>`, `mod.<module_id>.<param_id>`)
            local props = {}
            local seen_p = {}
            for _, pr in ipairs(rust_props) do
                if pr and pr.path and not seen_p[pr.path] then
                    seen_p[pr.path] = true
                    props[#props + 1] = pr
                end
            end
            if afx and afx.kind == "AdvancedGlitch" then
                for _, gpr in ipairs(build_glitch_animatable_props(afx)) do
                    if not seen_p[gpr.path] then
                        seen_p[gpr.path] = true
                        props[#props + 1] = gpr
                    end
                end
            end
            if #props > 0 and afx then
                local unan = {}
                for _, pr in ipairs(props) do
                    local pk = string.format("%s|%s|%s|%s|%s",
                        tostring(active_ref.comp_id or ""), norm_scope(active_ref.scope),
                        tostring(active_ref.owner_id or 0), tostring(active_ref.effect_id),
                        tostring(pr.path))
                    if not seen_prop[pk] then
                        unan[#unan + 1] = pr
                    end
                end
                if #unan > 0 then
                    rows[#rows + 1] = {
                        kind = "header",
                        is_source = active_ref.is_source == true,
                        title = string.format("%s Eligible Properties on %s (%d)",
                            scope_badge(active_ref), format_fx_ref_label(active_ref), #unan),
                    }
                    for _, pr in ipairs(unan) do
                        rows[#rows + 1] = {
                            kind = "eligible",
                            ref = active_ref,
                            fx = afx,
                            pr = pr,
                        }
                    end
                end
            end
        end
    end

    return rows, #chans + clip_keyed_count, sel_clip
end

local function draw_keyframes_view(x, y, w, h, target, state, dispatch, eligible_effects)
    local _, _, total_f, _, cur_f = active_work_range(state)
    local rows, anim_count, sel_clip = build_keyframes_rows(target, state, eligible_effects, cur_f)

    -- Compact clip keyframe toolbar strip above the dopesheet when a Video clip is selected
    if sel_clip then
        local _, _, active_k = find_active_clip_kf(sel_clip, cur_f, nil)
        local cur_easing = active_k and (active_k.easing or "EaseInOut") or nil
        local has_act = (active_k ~= nil)
        local tb_items = {
            { id = "Linear",    label = "Linear",          active = (cur_easing == "Linear"),    disabled = not has_act, tooltip = "Linear interpolation on selected clip keyframe" },
            { id = "EaseIn",    label = "Ease In",         active = (cur_easing == "EaseIn"),    disabled = not has_act, tooltip = "Cubic Ease In on selected clip keyframe" },
            { id = "EaseOut",   label = "Ease Out",        active = (cur_easing == "EaseOut"),   disabled = not has_act, tooltip = "Cubic Ease Out on selected clip keyframe" },
            { id = "EaseInOut", label = "Easy Ease (F9)",  active = (cur_easing == "EaseInOut"), disabled = not has_act, tooltip = "Smooth Easy Ease (EaseInOut) on selected clip keyframe (F9)" },
            { id = "Step",      label = "Hold",            active = (cur_easing == "Step"),      disabled = not has_act, tooltip = "Hold / Step keyframe (no interpolation)" },
            { id = "copy",      label = "Copy KF",         disabled = not has_act,               tooltip = "Copy selected clip keyframe value & easing" },
            { id = "paste",     label = "Paste KF",        active = (MotionWS._clip_kf_clipboard ~= nil), disabled = (MotionWS._clip_kf_clipboard == nil), tooltip = "Paste copied clip keyframe at playhead" },
            { id = "del",       label = "Del KF",          danger = true, disabled = not has_act, tooltip = "Delete selected clip keyframe" },
            { id = "prev",      label = "< Prev",          tooltip = "Jump to previous keyframe" },
            { id = "next",      label = "Next >",          tooltip = "Jump to next keyframe" },
        }
        UI.set_color(UI.theme.surface)
        -- Pre-paint background after measuring height cleanly via a compact top strip
        local pad_tb = 6
        local f_tb = UI.fonts.xs
        love.graphics.setFont(f_tb)
        local sim_x, sim_y, max_r = x + pad_tb, y + 3, x + math.max(60, w - pad_tb)
        for _, item in ipairs(tb_items) do
            local bw = math.min(max_r - (x + pad_tb), f_tb:getWidth(item.label) + 12)
            if sim_x > x + pad_tb and (sim_x + bw) > max_r then
                sim_x = x + pad_tb
                sim_y = sim_y + 19 + 3
            end
            sim_x = sim_x + bw + 3
        end
        local tb_h = (sim_y - y) + 19 + 4
        love.graphics.rectangle("fill", x, y, w, tb_h)
        UI.dotted_hline(x, y + tb_h - 1, w)
        local tb_clicked = wrap_chip_row("kf_clip_tb", tb_items, nil, x + pad_tb, y + 3, w - pad_tb * 2, { h = 19, pad_x = 12, gap_x = 3, gap_y = 3 })
        if tb_clicked then
            apply_clip_kf_toolbar_action(tb_clicked, sel_clip, cur_f, nil, state, dispatch)
        end
        y = y + tb_h
        h = math.max(40, h - tb_h)
    end

    local sb_pad = 8
    local left_w = math.min(340, math.max(185, math.floor(w * 0.43)))
    local gx = x + left_w
    local gw = math.max(96, w - left_w - sb_pad)

    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, left_w, h)
    UI.dotted_vline(gx - 1, y, h)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", gx, y, w - left_w, h)

    local hdr_h = 22
    UI.set_color(UI.theme.surface_hi)
    love.graphics.rectangle("fill", x, y, w, hdr_h)
    UI.dotted_hline(x, y + hdr_h - 1, w)
    love.graphics.setFont(UI.fonts.xs)
    UI.set_color(UI.theme.accent or UI.theme.text)
    local kf_hdr = string.format("KEYFRAMES (%d ch%s)", anim_count, MotionWS.only_animated and " · U" or " · All")
    love.graphics.print(UI.truncate(UI.fonts.xs, kf_hdr, left_w - 12), x + 8, y + 4)

    -- Scrubbable frame ruler
    if UI.in_rect(gx, y, gw, hdr_h) and UI.down and UI.active_id == nil and MotionWS._drag_clip_kf == nil then
        local f = math.floor(((UI.mx - gx) / math.max(1, gw)) * (total_f - 1) + 0.5)
        dispatch("playback.seek", math.max(0, math.min(total_f - 1, f)))
    end
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("F:%d / %d", cur_f, total_f - 1), math.max(20, gw - 10)), gx + 6, y + 4)

    local phx = math.floor(math.max(gx, math.min(gx + gw - 2, gx + (cur_f / math.max(1, total_f - 1)) * gw)))
    local hov_kph = UI.in_rect(phx - 10, y - 2, 20, hdr_h + 4) and UI.active_id == nil
    if hov_kph then
        UI.set_cursor("hand", 5)
        UI.set_tooltip("Drag playhead handle or click ruler to scrub")
    end
    UI.set_color(hov_kph and UI.theme.text or (UI.theme.accent or UI.theme.border_solid))
    love.graphics.rectangle("fill", phx, y + hdr_h, 2, math.max(0, h - hdr_h))
    -- Matching grabbable inverted-pentagon playhead handle on the Keyframes ruler
    local khx = phx + 1
    local kpoly = { khx - 7, y + 1, khx + 7, y + 1, khx + 7, y + 12, khx, y + hdr_h, khx - 7, y + 12 }
    love.graphics.polygon("fill", kpoly)
    UI.set_color(UI.theme.bg, 0.85)
    love.graphics.setLineWidth(1)
    love.graphics.polygon("line", kpoly)
    love.graphics.rectangle("fill", khx - 1, y + 3, 2, 6)

    local body_y = y + hdr_h + 2
    local body_h = math.max(20, h - hdr_h - 4)
    if #rows == 0 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local msg = MotionWS.only_animated
            and "No animated channels on this target (Animated Only [U] is active). Click [+ Add Property…] or toggle [Animated Only (U)] to view all properties."
            or "No animated properties on this target yet. Click [+ Add Property…] above to animate any effect parameter."
        local msg_w = math.max(80, w - 32)
        local _, mlines = UI.fonts.xs:getWrap(msg, msg_w)
        local msg_h = math.max(1, #mlines) * UI.fonts.xs:getHeight()
        local top_m = (body_h < 100) and 4 or 12
        love.graphics.printf(msg, x + 16, body_y + top_m, msg_w, "center")
        local btn_w = math.min(200, math.max(140, w - 40))
        local bx = math.floor(x + (w - btn_w) * 0.5)
        local by = body_y + top_m + msg_h + ((body_h < 100) and 6 or 10)
        if by + 24 < y + h then
            if UI.button("kf_empty_add", "+ Add Property…", bx, by, btn_w, 24, { primary = true, font = UI.fonts.xs, align = "center" }) then
                Popovers.open_add_anim_prop({ x = bx, y = by, w = btn_w, h = 24 }, make_popover_effect_list(eligible_effects), state)
            end
        end
        MotionWS._kf_rect = nil
        MotionWS._kf_max_scroll = 0
        return
    end

    local row_h = 38
    local hdr_row_h = 20
    local total_content_h = 4
    for _, r in ipairs(rows) do
        total_content_h = total_content_h + ((r.kind == "header") and (hdr_row_h + 2) or (row_h + 2))
    end
    local max_scroll = math.max(0, total_content_h - body_h)
    MotionWS._kf_max_scroll = max_scroll
    MotionWS.keyframes_scroll = math.max(0, math.min(max_scroll, MotionWS.keyframes_scroll or 0))
    MotionWS._kf_rect = { x = x, y = body_y, w = w, h = body_h }

    register_scroll("mot_kf_scroll", x, body_y, w, body_h, 20, function(dy)
        MotionWS.keyframes_scroll = math.max(0, math.min(max_scroll, (MotionWS.keyframes_scroll or 0) - dy * 34))
        return true
    end)

    push_clip(x, body_y, w - sb_pad, body_h)
    local ry = body_y + 2 - MotionWS.keyframes_scroll
    local f_xs = UI.fonts.xs
    local sel_prop = state.selected_anim_prop

    for idx, r in ipairs(rows) do
        if r.kind == "header" then
            if ry + hdr_row_h >= body_y and ry <= body_y + body_h then
                UI.set_color(UI.theme.surface_hi)
                love.graphics.rectangle("fill", x + 2, ry, w - sb_pad - 4, hdr_row_h)
                UI.dotted_hline(x + 2, ry + hdr_row_h - 1, w - sb_pad - 4)
                love.graphics.setFont(f_xs)
                UI.set_color((r.is_clip and UI.theme.kf_active) or (r.is_source and (UI.theme.accent or UI.theme.text)) or UI.theme.text_dim)
                love.graphics.print(UI.truncate(f_xs, r.title, w - sb_pad - 16), x + 8, ry + 3)
            end
            ry = ry + hdr_row_h + 2

        elseif r.kind == "clip_prop" then
            if ry + row_h >= body_y and ry <= body_y + body_h then
                local clip = r.clip
                local cp = r.cp
                local ktr = r.ktr
                local is_sel = (MotionWS._sel_clip_param ~= nil
                    and MotionWS._sel_clip_param.clip_id == clip.id
                    and MotionWS._sel_clip_param.param == cp.param)
                local has_kf_here = clip_has_kf_at(ktr, cur_f)
                local has_any_kf = (ktr ~= nil and ktr.keyframes ~= nil and #ktr.keyframes > 0)
                local eval_v = eval_clip_param_at(clip, cp.param, cur_f)

                local kbtn_w = 24
                local hov = UI.in_rect(x + 2, ry, left_w - kbtn_w - 10, row_h)
                    and UI.in_rect(x, body_y, w - sb_pad, body_h)
                    and UI.active_id == nil and MotionWS._drag_clip_kf == nil
                UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
                love.graphics.rectangle("fill", x + 2, ry, left_w - 5, row_h)
                if is_sel then
                    UI.solid_rect_outline(x + 2, ry, left_w - 5, row_h, UI.theme.kf_active or UI.theme.accent or UI.theme.border_solid)
                end

                love.graphics.setFont(f_xs)
                local bw_pill = UI.pill("Clip", x + 5, ry + 2, UI.theme.surface_hi, has_any_kf and UI.theme.kf_active or UI.theme.text_dim, f_xs)
                UI.set_color(is_sel and UI.theme.text or UI.theme.text_dim)
                love.graphics.print(UI.truncate(f_xs, cp.label, math.max(30, left_w - kbtn_w - bw_pill - 18)), x + 8 + bw_pill, ry + 3)

                UI.set_color(has_any_kf and UI.theme.text_dim or UI.theme.text_muted)
                local val_str = string.format(cp.fmt, eval_v) .. tostring(cp.unit or "")
                local cnt = (ktr and ktr.keyframes) and #ktr.keyframes or 0
                local sub_txt = (cnt > 0)
                    and string.format("%s · %d %s", val_str, cnt, cnt == 1 and "key" or "keys")
                    or string.format("%s · static", val_str)
                love.graphics.print(UI.truncate(f_xs, sub_txt, left_w - kbtn_w - 14), x + 7, ry + 22)

                if hov and UI.pressed then
                    MotionWS._sel_clip_param = { clip_id = clip.id, param = cp.param }
                    MotionWS._curves_target_mode = "clip"
                end

                -- ◇ Toggle keyframe button at playhead
                local kbx = x + left_w - kbtn_w - 5
                local kby = ry + 8
                if UI.button("kf_cp_tog_" .. cp.param, "", kbx, kby, kbtn_w, 22, {
                    active = has_kf_here,
                    ghost = not has_kf_here,
                    font = f_xs,
                    align = "center",
                    tooltip = has_kf_here
                        and ("Remove " .. cp.label .. " keyframe at frame " .. cur_f)
                        or ("Add " .. cp.label .. " keyframe at frame " .. cur_f),
                }) then
                    MotionWS._sel_clip_param = { clip_id = clip.id, param = cp.param }
                    MotionWS._curves_target_mode = "clip"
                    toggle_clip_kf_at(clip, cp.param, cur_f, dispatch)
                end
                local dcol = has_kf_here and UI.theme.kf_active
                    or (has_any_kf and UI.theme.kf_active or UI.theme.text_muted)
                UI.diamond(kbx + kbtn_w * 0.5, kby + 11, 4.5, has_kf_here, dcol)
                if has_any_kf and not has_kf_here then
                    UI.diamond(kbx + kbtn_w * 0.5, kby + 11, 1.8, true, dcol)
                end

                -- Dope sheet lane: gold keyframe diamonds (clickable & horizontally draggable)
                UI.dotted_hline(gx, ry + row_h, gw)
                if has_any_kf then
                    -- Subtle span bar between first and last keyframe
                    if #ktr.keyframes >= 2 then
                        local f_first = ktr.keyframes[1].frame or 0
                        local f_last  = ktr.keyframes[#ktr.keyframes].frame or 0
                        local x1 = math.max(gx, gx + (f_first / math.max(1, total_f - 1)) * gw)
                        local x2 = math.min(gx + gw, gx + (f_last / math.max(1, total_f - 1)) * gw)
                        if x2 > x1 then
                            UI.set_color(UI.theme.kf_active, 0.16)
                            love.graphics.rectangle("fill", x1, ry + math.floor(row_h * 0.5) - 3, x2 - x1, 6)
                        end
                    end
                    for _, k in ipairs(ktr.keyframes) do
                        local kf = k.frame or 0
                        local kx = gx + (kf / math.max(1, total_f - 1)) * gw
                        if kx >= gx - 6 and kx <= gx + gw + 6 then
                            local is_sel_k = (MotionWS._sel_clip_kf ~= nil
                                and MotionWS._sel_clip_kf.clip_id == clip.id
                                and MotionWS._sel_clip_kf.param == cp.param
                                and math.abs((MotionWS._sel_clip_kf.frame or -1) - kf) < 0.5)
                            local khov = UI.in_rect(kx - 7, ry + 7, 14, row_h - 14)
                                and UI.in_rect(gx - 6, body_y, gw + 12, body_h)
                                and UI.active_id == nil and MotionWS._drag_clip_kf == nil
                            if khov then
                                UI.set_cursor("sizewe", 5)
                                UI.set_tooltip(string.format("%s @ F:%d = %s (%s) — Drag to move",
                                    cp.label, math.floor(kf + 0.5), string.format(cp.fmt, tonumber(k.value) or cp.default) .. tostring(cp.unit or ""), tostring(k.easing or "EaseInOut")))
                            end
                            local kcol = is_sel_k and UI.theme.text or UI.theme.kf_active
                            UI.diamond(kx, ry + row_h * 0.5, (khov or is_sel_k) and 6.5 or 5, true, kcol)
                            if is_sel_k then
                                UI.diamond(kx, ry + row_h * 0.5, 8.5, false, UI.theme.kf_active)
                            end
                            if khov and UI.pressed then
                                MotionWS._sel_clip_kf = { clip_id = clip.id, param = cp.param, frame = kf }
                                MotionWS._sel_clip_param = { clip_id = clip.id, param = cp.param }
                                MotionWS._curves_target_mode = "clip"
                                MotionWS._drag_clip_kf = {
                                    mode = "dopesheet",
                                    clip_id = clip.id,
                                    param = cp.param,
                                    ktr = ktr,
                                    key_ref = k,
                                    orig_frame = kf,
                                    orig_value = k.value,
                                    last_frame = kf,
                                    dispatch = dispatch,
                                }
                            end
                        end
                    end
                else
                    UI.set_color(UI.theme.text_muted, 0.45)
                    love.graphics.print(UI.truncate(f_xs, "click ◇ to keyframe " .. cp.label, gw - 16), gx + 8, ry + 11)
                end
            end
            ry = ry + row_h + 2

        elseif r.kind == "channel" then
            if ry + row_h >= body_y and ry <= body_y + body_h then
                local c = r.c
                local is_orphan = (c.ch.orphan_reason ~= nil and c.ch.orphan_reason ~= "")
                local is_sel = sel_prop and sel_prop.effect_id == c.fx.id and sel_prop.path == c.ch.path
                    and norm_scope(sel_prop.scope) == norm_scope(c.scope)
                    and (sel_prop.owner_id or 0) == (c.owner_id or 0)
                local ev = fetch_point_eval_cached(state, c.comp_id, c.clip_id, c.scope, c.owner_id, c.fx.id, c.ch.path, cur_f, c.fx, 0.0)
                local dom_lbl = DOMAIN_LABEL[c.ch.domain or "sequence"] or tostring(c.ch.domain or "Sequence")
                local dom_offset = cur_f - (ev.domain_frame or cur_f)

                local rm_w = is_orphan and 54 or 20
                local hov = UI.in_rect(x + 2, ry, left_w - rm_w - 8, row_h) and UI.active_id == nil
                UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
                love.graphics.rectangle("fill", x + 2, ry, left_w - 5, row_h)
                if is_orphan then
                    UI.solid_rect_outline(x + 2, ry, left_w - 5, row_h, UI.theme.warn)
                elseif is_sel then
                    UI.solid_rect_outline(x + 2, ry, left_w - 5, row_h, UI.theme.accent or UI.theme.border_solid)
                end

                love.graphics.setFont(f_xs)
                local badge_txt = c.badge or scope_badge(c)
                local badge_bg = c.is_source and (UI.theme.accent_bg or UI.theme.surface_hi) or UI.theme.surface_hi
                local badge_fg = c.is_source and (UI.theme.accent or UI.theme.text) or UI.theme.text_dim
                local bw_pill = UI.pill(badge_txt, x + 5, ry + 2, badge_bg, badge_fg, f_xs)

                UI.set_color(is_orphan and UI.theme.warn or (is_sel and UI.theme.text or UI.theme.text_dim))
                local title_txt = is_orphan and ("[ORPHAN] " .. c.label) or c.label
                love.graphics.print(UI.truncate(f_xs, title_txt, math.max(30, left_w - rm_w - bw_pill - 16)), x + 8 + bw_pill, ry + 3)

                UI.set_color(is_orphan and UI.theme.warn or UI.theme.text_muted)
                local sub_txt
                if is_orphan then
                    sub_txt = tostring(c.ch.orphan_reason)
                    if hov then UI.tooltip = "Orphan channel: " .. tostring(c.ch.orphan_reason) end
                else
                    sub_txt = string.format("B:%.3f E:%.3f | %s(f=%.1f)", ev.base, ev.evaluated, dom_lbl, ev.domain_frame or cur_f)
                end
                love.graphics.print(UI.truncate(f_xs, sub_txt, left_w - rm_w - 14), x + 7, ry + 22)

                if hov and UI.pressed then
                    MotionWS._curves_target_mode = "effect"
                    dispatch("motion.select_property", {
                        comp_id = c.comp_id, clip_id = c.clip_id,
                        scope = c.scope, owner_id = c.owner_id or 0,
                        owner_label = c.owner_label, is_source = c.is_source,
                        effect_id = c.fx.id, effect_name = c.fx.name or c.fx.kind,
                        path = c.ch.path, label = c.ch.path, keep_tab = true,
                    })
                end

                if UI.button("kf_rm_" .. idx, is_orphan and "Remove" or "×", x + left_w - rm_w - 5, ry + 8, rm_w, 22, { danger = true, font = f_xs, align = "center", tooltip = "Remove animated channel" }) then
                    dispatch("anim.remove_channel", {
                        comp_id = c.comp_id, clip_id = c.clip_id,
                        scope = c.scope, owner_id = c.owner_id or 0,
                        effect_id = c.fx.id, path = c.ch.path,
                    })
                    MotionWS._eval_cache_rev = nil
                    MotionWS._curve_cache_rev = nil
                    MotionWS._props_cache_rev = nil
                    pop_clip()
                    return
                end

                -- Dope sheet lane
                UI.dotted_hline(gx, ry + row_h, gw)
                if is_orphan then
                    UI.set_color(UI.theme.warn_bg or UI.theme.danger_bg, 0.7)
                    love.graphics.rectangle("fill", gx + 2, ry + 6, gw - 4, row_h - 12)
                    UI.set_color(UI.theme.warn)
                    love.graphics.print(UI.truncate(f_xs, "ORPHAN (not evaluated): " .. tostring(c.ch.orphan_reason), gw - 14), gx + 8, ry + 10)
                else
                    if c.ch.driver or (c.ch.modifiers and #c.ch.modifiers > 0) then
                        UI.set_color(UI.theme.accent_bg, 0.7)
                        love.graphics.rectangle("fill", gx + 2, ry + 8, gw - 4, 18)
                        UI.set_color(UI.theme.accent or UI.theme.text)
                        local tag = (c.ch.driver and c.ch.driver.kind or "curve") .. " · " .. dom_lbl
                        if c.ch.modifiers and #c.ch.modifiers > 0 then tag = tag .. " +" .. #c.ch.modifiers .. "mod" end
                        love.graphics.print(UI.truncate(f_xs, tag, gw - 14), gx + 8, ry + 10)
                    end
                    for ki, k in ipairs(c.ch.keys or {}) do
                        local seq_k = (k.frame or 0) + dom_offset
                        local kx = gx + (seq_k / math.max(1, total_f - 1)) * gw
                        if kx >= gx - 6 and kx <= gx + gw + 6 then
                            local khov = UI.in_rect(kx - 6, ry + 10, 12, 14) and UI.active_id == nil
                            UI.diamond(kx, ry + row_h * 0.5, khov and 6 or 5, true, UI.theme.kf_active)
                            if khov and UI.pressed then
                                MotionWS.selected_key_idx = ki
                                MotionWS._curves_target_mode = "effect"
                                dispatch("motion.select_property", {
                                    comp_id = c.comp_id, clip_id = c.clip_id,
                                    scope = c.scope, owner_id = c.owner_id or 0,
                                    owner_label = c.owner_label, is_source = c.is_source,
                                    effect_id = c.fx.id, effect_name = c.fx.name or c.fx.kind,
                                    path = c.ch.path, label = c.ch.path, keep_tab = true,
                                })
                                dispatch("playback.seek", math.max(0, math.min(total_f - 1, math.floor(seq_k + 0.5))))
                            end
                        end
                    end
                end
            end
            ry = ry + row_h + 2

        elseif r.kind == "eligible" then
            if ry + row_h >= body_y and ry <= body_y + body_h then
                local ref, pr = r.ref, r.pr
                local is_sel = sel_prop and sel_prop.effect_id == ref.effect_id and sel_prop.path == pr.path
                    and norm_scope(sel_prop.scope) == norm_scope(ref.scope)
                    and (sel_prop.owner_id or 0) == (ref.owner_id or 0)
                local act_w = 72 -- [+K](36) + [f](28) + gaps
                local hov = UI.in_rect(x + 2, ry, left_w - act_w - 8, row_h) and UI.active_id == nil
                UI.set_color(is_sel and UI.theme.surface_active or (hov and UI.theme.surface_hi or UI.theme.surface))
                love.graphics.rectangle("fill", x + 2, ry, left_w - 5, row_h)
                if is_sel then
                    UI.solid_rect_outline(x + 2, ry, left_w - 5, row_h, UI.theme.accent or UI.theme.border_solid)
                end

                love.graphics.setFont(f_xs)
                local badge_txt = scope_badge(ref)
                local bw_pill = UI.pill(badge_txt, x + 5, ry + 2, UI.theme.surface_hi, UI.theme.text_muted, f_xs)
                UI.set_color(is_sel and UI.theme.text or UI.theme.text_dim)
                love.graphics.print(UI.truncate(f_xs, tostring(pr.label or pr.path), math.max(30, left_w - act_w - bw_pill - 16)), x + 8 + bw_pill, ry + 3)

                UI.set_color(UI.theme.text_muted)
                local bval = tonumber(pr.evaluated or pr.base) or 0.0
                local sub = string.format("Static: %.3f%s · %s", bval, tostring(pr.unit or ""), tostring(pr.path))
                love.graphics.print(UI.truncate(f_xs, sub, left_w - act_w - 12), x + 7, ry + 22)

                local spec = {
                    comp_id = ref.comp_id, clip_id = ref.clip_id,
                    scope = ref.scope, owner_id = ref.owner_id or 0,
                    owner_label = ref.owner_label, is_source = ref.is_source,
                    effect_id = ref.effect_id, effect_name = ref.effect_name,
                    path = pr.path, label = pr.label or pr.path,
                    min = pr.min, max = pr.max, default = pr.base, base = pr.base, unit = pr.unit,
                    keep_tab = true,
                }
                if hov and UI.pressed then
                    MotionWS._curves_target_mode = "effect"
                    dispatch("motion.select_property", spec)
                end

                local fx_bx = x + left_w - 30
                local ky_bx = fx_bx - 40
                if UI.button("kf_el_k_" .. idx, "+Key", ky_bx, ry + 8, 36, 22, { ghost = true, font = f_xs, align = "center", tooltip = "Add keyframe at playhead" }) then
                    dispatch("anim.toggle_keyframe", {
                        comp_id = ref.comp_id, clip_id = ref.clip_id,
                        scope = ref.scope, owner_id = ref.owner_id or 0,
                        effect_id = ref.effect_id, path = pr.path,
                        value = bval, default = pr.base or 0.0, frame = cur_f,
                    })
                    dispatch("motion.select_property", spec)
                    MotionWS._props_cache_rev = nil
                    pop_clip()
                    return
                end
                if UI.button("kf_el_f_" .. idx, "f", fx_bx, ry + 8, 24, 22, { ghost = true, font = f_xs, align = "center", tooltip = "Open property driver popover" }) then
                    dispatch("motion.select_property", spec)
                    Popovers.open_prop_driver({ x = fx_bx, y = ry + 8, w = 24, h = 22 }, spec, state)
                end

                UI.dotted_hline(gx, ry + row_h, gw)
                UI.set_color(UI.theme.text_muted, 0.55)
                love.graphics.print(UI.truncate(f_xs, "unanimated — click +Key or f to animate", gw - 16), gx + 8, ry + 10)
            end
            ry = ry + row_h + 2
        end
    end
    pop_clip()

    -- Active horizontal drag for clip keyframe diamonds in dopesheet
    local drag = MotionWS._drag_clip_kf
    if drag and drag.mode == "dopesheet" then
        if sel_clip and drag.clip_id == sel_clip.id and drag.key_ref then
            local ktr = find_clip_kf_track(sel_clip, drag.param, false) or drag.ktr
            if UI._esc_pressed then
                drag.key_ref.frame = drag.orig_frame
                if ktr then sort_clip_keyframes(ktr) end
                MotionWS._sel_clip_kf = { clip_id = sel_clip.id, param = drag.param, frame = drag.orig_frame }
                MotionWS._drag_clip_kf = nil
                dispatch("nle.commit_live")
            elseif UI.down then
                local new_f = math.max(0, math.min(total_f - 1, math.floor(((UI.mx - gx) / math.max(1, gw)) * (total_f - 1) + 0.5)))
                if new_f ~= drag.last_frame then
                    drag.key_ref.frame = new_f
                    drag.last_frame = new_f
                    if ktr then sort_clip_keyframes(ktr) end
                    MotionWS._sel_clip_kf = { clip_id = sel_clip.id, param = drag.param, frame = new_f }
                    dispatch("nle.commit_live")
                end
                local d_txt = string.format("F:%d (Esc=cancel)", new_f)
                love.graphics.setFont(UI.fonts.xs)
                local dw = UI.fonts.xs:getWidth(d_txt) + 10
                local dx = math.max(gx + 2, math.min(gx + gw - dw - 2, UI.mx + 10))
                local dy = math.max(body_y + 2, UI.my - 22)
                UI.set_color(UI.theme.surface_active)
                love.graphics.rectangle("fill", dx, dy, dw, 18)
                UI.solid_rect_outline(dx, dy, dw, 18, UI.theme.kf_active)
                UI.set_color(UI.theme.kf_active)
                love.graphics.print(d_txt, dx + 5, dy + 2)
            else
                if ktr then sort_clip_keyframes(ktr) end
                MotionWS._sel_clip_kf = { clip_id = sel_clip.id, param = drag.param, frame = drag.key_ref.frame }
                MotionWS._drag_clip_kf = nil
                dispatch("nle.commit_live")
            end
        else
            MotionWS._drag_clip_kf = nil
        end
    end

    local new_s = draw_scrollbar("mot_kf_sb", x, body_y, w, body_h, MotionWS.keyframes_scroll, total_content_h)
    MotionWS.keyframes_scroll = math.max(0, math.min(max_scroll, new_s))
end

-- ---------------------------------------------------------------------------
-- 2. Authoritative Value & Speed Curves Graph Panel (V1-005 / ENG-T10)
-- ---------------------------------------------------------------------------
local function channel_has_stepped_or_hold(ch)
    if not ch then return false end
    for _, k in ipairs(ch.keys or {}) do
        if k.interp == "hold" then return true end
    end
    if ch.driver and ch.driver.kind == "oscillator" and (ch.driver.wave == "saw" or ch.driver.wave == "square") then
        return true
    end
    for _, m in ipairs(ch.modifiers or {}) do
        if m.enabled ~= false and (m.influence or 1.0) > 0.0 then
            if m.kind == "stepped" then return true end
            if m.kind == "function" and (m.wave == "saw" or m.wave == "square") then return true end
        end
    end
    return false
end

local function infer_wrap_period(curve_res, ch, path)
    local wp = curve_res and tonumber(curve_res.wrap_period)
    if is_finite(wp) and wp > 1e-6 then return wp end
    if ch and ch.driver and ch.driver.kind == "phase_loop" and ch.driver.wrap ~= false then
        local sc = math.abs(tonumber(ch.driver.scale) or 1.0)
        if sc > 1e-6 then return sc end
    end
    local p = tostring(path or ""):lower()
    if p:find("phase_offset_rad", 1, true) or p:find("fine_phase_offset_rad", 1, true) then
        return math.pi * 2.0
    elseif p:find("phase_turns", 1, true) then
        return 1.0
    elseif p:find("hue_shift", 1, true) or p:find("hue_rot_deg", 1, true) or p:find("angle_deg", 1, true)
        or p:find("rotation_deg", 1, true) or p:find("direction_deg", 1, true)
    then
        return 360.0
    end
    return nil
end

local function draw_clip_curve_pane(x, y, w, h, clip, param, total_f, cur_f, state, dispatch)
    local cp = CLIP_PROP_BY_PARAM[param]
    if not cp then return end
    local ktr = find_clip_kf_track(clip, param, false)
    local keys = (ktr and ktr.keyframes) or {}
    local eval_now = eval_clip_param_at(clip, param, cur_f)

    local full_start_f = 0
    local full_end_f = math.max(1, total_f - 1)
    local view_sig = "clip|" .. tostring(clip.id) .. "|" .. tostring(param)
    local start_f, end_f = full_start_f, full_end_f
    if MotionWS.curve_view and MotionWS.curve_view.sig == view_sig then
        start_f = math.max(full_start_f, math.min(full_end_f - 1, MotionWS.curve_view.start_f or full_start_f))
        end_f = math.max(start_f + 1, math.min(full_end_f, MotionWS.curve_view.end_f or full_end_f))
    end

    local pad = 8
    local axis_w = 58
    local ty = y + 4
    local tw_avail = math.max(100, w - pad * 2)
    love.graphics.setFont(UI.fonts.xs)

    -- Header line
    local val_str = string.format(cp.fmt, eval_now) .. tostring(cp.unit or "")
    local hdr_txt = string.format("CLIP: %s · %s  |  Eval: %s  |  Keys: %d  |  F:%d",
        tostring(clip.name or "Clip"), cp.label, val_str, #keys, cur_f)
    UI.set_color(UI.theme.kf_active or UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, hdr_txt, tw_avail), x + pad, ty + 2)
    ty = ty + 18

    -- Compact toolbar: +Key, Linear, EaseIn, EaseOut, EaseInOut, Step, < Prev, Next >, Del KF, Fit
    local _, _, active_k = find_active_clip_kf(clip, cur_f, param)
    local has_act = (active_k ~= nil)
    local cur_easing = active_k and (active_k.easing or "EaseInOut") or nil
    local has_kf_here = clip_has_kf_at(ktr, cur_f)

    local tb_items = {
        { id = "toggle_k",  label = has_kf_here and ("-Key@" .. cur_f) or ("+Key@" .. cur_f), primary = not has_kf_here, active = has_kf_here, tooltip = "Toggle clip keyframe at playhead" },
        { id = "Linear",    label = "Linear",    active = (cur_easing == "Linear"),    disabled = not has_act, tooltip = "Linear interpolation" },
        { id = "EaseIn",    label = "EaseIn",    active = (cur_easing == "EaseIn"),    disabled = not has_act, tooltip = "Cubic Ease In" },
        { id = "EaseOut",   label = "EaseOut",   active = (cur_easing == "EaseOut"),   disabled = not has_act, tooltip = "Cubic Ease Out" },
        { id = "EaseInOut", label = "EaseInOut", active = (cur_easing == "EaseInOut"), disabled = not has_act, tooltip = "Easy Ease (EaseInOut / F9)" },
        { id = "Step",      label = "Step",      active = (cur_easing == "Step"),      disabled = not has_act, tooltip = "Hold / Step keyframe" },
        { id = "prev",      label = "< Prev",    tooltip = "Jump to previous keyframe" },
        { id = "next",      label = "Next >",    tooltip = "Jump to next keyframe" },
        { id = "del",       label = "Del KF",    danger = true, disabled = not has_act, tooltip = "Delete selected keyframe" },
        { id = "fit",       label = "Fit",       tooltip = "Reset horizontal curve zoom" },
    }
    local act_clicked, tb_h = wrap_chip_row("cg_clip_act", tb_items, nil, x + pad, ty, tw_avail, { h = 19, pad_x = 8 })
    ty = ty + tb_h

    if act_clicked == "toggle_k" then
        toggle_clip_kf_at(clip, param, cur_f, dispatch)
        ktr = find_clip_kf_track(clip, param, false)
        keys = (ktr and ktr.keyframes) or {}
    elseif act_clicked == "fit" then
        MotionWS.curve_view = nil
    elseif act_clicked then
        apply_clip_kf_toolbar_action(act_clicked, clip, cur_f, param, state, dispatch)
        ktr = find_clip_kf_track(clip, param, false)
        keys = (ktr and ktr.keyframes) or {}
    end

    local gx = x + axis_w
    local gy = ty + 2
    local gw = math.max(64, w - axis_w - pad)
    local gh = math.max(28, (y + h) - gy - 6)
    UI.dotted_rect(gx, gy, gw, gh)

    -- Wheel zoom on clip curve graph (Fit resets)
    register_scroll("mot_clip_curve_graph", gx, gy, gw, gh, 20, function(dy)
        if dy == 0 or full_end_f <= full_start_f + 1 then return false end
        local span = end_f - start_f
        local factor = (dy > 0) and 0.8 or 1.25
        local new_span = math.max(4, math.min(full_end_f - full_start_f, span * factor))
        if new_span >= (full_end_f - full_start_f) - 0.5 then
            MotionWS.curve_view = nil
        else
            local rel = math.max(0.0, math.min(1.0, (UI.mx - gx) / math.max(1, gw)))
            local pivot = start_f + rel * span
            local ns = math.max(full_start_f, math.min(full_end_f - new_span, pivot - rel * new_span))
            MotionWS.curve_view = { sig = view_sig, start_f = ns, end_f = ns + new_span }
        end
        return true
    end)

    -- Y-axis range covering [cp.min, cp.max] with subtle visual padding so endpoints are easy to drag
    local lo_v, hi_v = cp.min, cp.max
    for _, k in ipairs(keys) do
        local kv = tonumber(k.value)
        if kv then
            if kv < lo_v then lo_v = kv end
            if kv > hi_v then hi_v = kv end
        end
    end
    local v_span = math.max(0.01, hi_v - lo_v)
    local pad_v = v_span * 0.08
    local min_v, max_v = lo_v - pad_v, hi_v + pad_v

    local function to_sx(f) return gx + ((f - start_f) / math.max(1e-4, end_f - start_f)) * gw end
    local function to_sy(v)
        local clamped = math.max(min_v, math.min(max_v, v))
        return gy + gh - ((clamped - min_v) / (max_v - min_v)) * gh
    end

    -- Guides & Y-axis labels
    if min_v < 0.0 and max_v > 0.0 then
        UI.dotted_hline(gx, to_sy(0.0), gw, UI.theme.border_dotted)
    end
    UI.dotted_hline(gx, to_sy(cp.max), gw, UI.theme.surface_hi)
    UI.dotted_hline(gx, to_sy(cp.min), gw, UI.theme.surface_hi)
    UI.dotted_hline(gx, gy + gh * 0.5, gw, UI.theme.surface_hi)

    local f_axis = UI.fonts.xs
    love.graphics.setFont(f_axis)
    local axis_txt_w = math.max(20, axis_w - 6)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(UI.truncate(f_axis, string.format(cp.fmt, cp.max), axis_txt_w), x + 4, math.max(gy, to_sy(cp.max) - 5))
    if gh >= 52 then
        love.graphics.print(UI.truncate(f_axis, string.format(cp.fmt, (cp.min + cp.max) * 0.5), axis_txt_w), x + 4, gy + gh * 0.5 - 6)
    end
    love.graphics.print(UI.truncate(f_axis, string.format(cp.fmt, cp.min), axis_txt_w), x + 4, math.min(gy + gh - f_axis:getHeight(), to_sy(cp.min) - 5))

    -- Plot curve using eval_clip_kf_easing
    local line_col = UI.theme.kf_active or UI.theme.accent or UI.theme.text
    push_clip(gx, gy, gw, gh)
    if #keys == 0 then
        local sy = to_sy(eval_now)
        UI.set_color(line_col, 0.45)
        love.graphics.setLineWidth(1.5)
        love.graphics.line(gx, sy, gx + gw, sy)
        love.graphics.setLineWidth(1)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("No keyframes on " .. cp.label .. " — click [+Key@" .. cur_f .. "] to animate",
            gx + 10, gy + math.max(6, gh * 0.4 - 6), math.max(40, gw - 20), "center")
    elseif #keys == 1 then
        local sy = to_sy(tonumber(keys[1].value) or cp.default)
        UI.set_color(line_col, 0.7)
        love.graphics.setLineWidth(2)
        love.graphics.line(gx, sy, gx + gw, sy)
        love.graphics.setLineWidth(1)
    else
        local sorted = {}
        for i, k in ipairs(keys) do sorted[i] = k end
        table.sort(sorted, function(a, b) return (a.frame or 0) < (b.frame or 0) end)

        -- Pre-hold line before first key
        local f1, v1 = sorted[1].frame or 0, tonumber(sorted[1].value) or cp.default
        if f1 > start_f then
            UI.set_color(line_col, 0.45)
            love.graphics.setLineWidth(1.5)
            love.graphics.line(to_sx(start_f), to_sy(v1), to_sx(f1), to_sy(v1))
        end

        -- Segments between adjacent keyframes
        for i = 1, #sorted - 1 do
            local a, b = sorted[i], sorted[i + 1]
            local af, bf = a.frame or 0, b.frame or 0
            local av, bv = tonumber(a.value) or cp.default, tonumber(b.value) or cp.default
            if a.easing == "Step" then
                UI.set_color(line_col)
                love.graphics.setLineWidth(2)
                love.graphics.line(to_sx(af), to_sy(av), to_sx(bf), to_sy(av))
                UI.set_color(line_col, 0.35)
                love.graphics.setLineWidth(1)
                love.graphics.line(to_sx(bf), to_sy(av), to_sx(bf), to_sy(bv))
            else
                local pts = {}
                local steps = 28
                for s = 0, steps do
                    local raw_t = s / steps
                    local et = eval_clip_kf_easing(raw_t, a.easing or "EaseInOut")
                    local sf = af + (bf - af) * raw_t
                    local sv = av + (bv - av) * et
                    pts[#pts + 1] = to_sx(sf)
                    pts[#pts + 1] = to_sy(sv)
                end
                UI.set_color(line_col)
                love.graphics.setLineWidth(2)
                if #pts >= 4 then
                    love.graphics.line(pts)
                end
            end
        end

        -- Post-hold line after last key
        local fn, vn = sorted[#sorted].frame or 0, tonumber(sorted[#sorted].value) or cp.default
        if fn < end_f then
            UI.set_color(line_col, 0.45)
            love.graphics.setLineWidth(1.5)
            love.graphics.line(to_sx(fn), to_sy(vn), to_sx(end_f), to_sy(vn))
        end
        love.graphics.setLineWidth(1)
    end

    -- Playhead line + evaluated dot
    local phx = to_sx(cur_f)
    if phx >= gx and phx <= gx + gw then
        UI.set_color(UI.theme.border_solid, 0.7)
        love.graphics.rectangle("fill", math.floor(phx), gy, 1, gh)
        UI.set_color(line_col)
        love.graphics.circle("fill", phx, to_sy(eval_now), 3.5)
    end
    pop_clip()

    -- Draggable keyframe diamonds (X = frame, Y = value clamped to [cp.min, cp.max])
    local hit_key = false
    for _, k in ipairs(keys) do
        local kf = k.frame or 0
        local kv = tonumber(k.value) or cp.default
        local kx, ky = to_sx(kf), to_sy(kv)
        if kx >= gx - 8 and kx <= gx + gw + 8 then
            local is_sel_k = (MotionWS._sel_clip_kf ~= nil
                and MotionWS._sel_clip_kf.clip_id == clip.id
                and MotionWS._sel_clip_kf.param == param
                and math.abs((MotionWS._sel_clip_kf.frame or -1) - kf) < 0.5)
            local hov = math.abs(UI.mx - kx) < 8 and math.abs(UI.my - ky) < 8
                and UI.in_rect(gx - 8, gy - 8, gw + 16, gh + 16)
                and UI.active_id == nil and MotionWS._drag_clip_kf == nil
            if hov then
                UI.set_cursor("sizeall", 5)
                UI.set_tooltip(string.format("%s @ F:%d = %s (%s) — Drag X/Y",
                    cp.label, math.floor(kf + 0.5), string.format(cp.fmt, kv) .. tostring(cp.unit or ""), tostring(k.easing or "EaseInOut")))
            end
            UI.diamond(kx, ky, (hov or is_sel_k) and 6.5 or 5, true, is_sel_k and UI.theme.kf_active or UI.theme.text)
            if is_sel_k then
                UI.diamond(kx, ky, 8.5, false, UI.theme.kf_active)
            end
            if hov and UI.pressed then
                hit_key = true
                MotionWS._sel_clip_kf = { clip_id = clip.id, param = param, frame = kf }
                MotionWS._sel_clip_param = { clip_id = clip.id, param = param }
                MotionWS._drag_clip_kf = {
                    mode = "curve",
                    clip_id = clip.id,
                    param = param,
                    ktr = ktr,
                    key_ref = k,
                    orig_frame = kf,
                    orig_value = kv,
                    last_frame = kf,
                    last_value = kv,
                    dispatch = dispatch,
                }
            end
        end
    end

    -- Active curve drag handler
    local drag = MotionWS._drag_clip_kf
    if drag and drag.mode == "curve" and drag.clip_id == clip.id and drag.param == param and drag.key_ref then
        local dktr = find_clip_kf_track(clip, param, false) or drag.ktr
        if UI._esc_pressed then
            drag.key_ref.frame = drag.orig_frame
            drag.key_ref.value = drag.orig_value
            if dktr then sort_clip_keyframes(dktr) end
            MotionWS._sel_clip_kf = { clip_id = clip.id, param = param, frame = drag.orig_frame }
            MotionWS._drag_clip_kf = nil
            dispatch("nle.commit_live")
        elseif UI.down then
            local new_f = start_f + ((UI.mx - gx) / math.max(1, gw)) * (end_f - start_f)
            new_f = math.max(full_start_f, math.min(full_end_f, math.floor(new_f + 0.5)))
            local new_v = max_v - ((UI.my - gy) / math.max(1, gh)) * (max_v - min_v)
            new_v = math.max(cp.min, math.min(cp.max, new_v))
            if new_f ~= drag.last_frame or math.abs(new_v - (drag.last_value or 0)) > 1e-5 then
                drag.key_ref.frame = new_f
                drag.key_ref.value = new_v
                drag.last_frame = new_f
                drag.last_value = new_v
                if dktr then sort_clip_keyframes(dktr) end
                MotionWS._sel_clip_kf = { clip_id = clip.id, param = param, frame = new_f }
                dispatch("nle.commit_live")
            end
            local d_txt = string.format("F:%d  v=%s%s  (Esc=cancel)", new_f, string.format(cp.fmt, new_v), tostring(cp.unit or ""))
            love.graphics.setFont(UI.fonts.xs)
            local dw = UI.fonts.xs:getWidth(d_txt) + 10
            local dx = math.max(gx + 2, math.min(gx + gw - dw - 2, UI.mx + 10))
            local dy = math.max(gy + 2, UI.my - 22)
            UI.set_color(UI.theme.surface_active)
            love.graphics.rectangle("fill", dx, dy, dw, 18)
            UI.solid_rect_outline(dx, dy, dw, 18, UI.theme.kf_active)
            UI.set_color(UI.theme.kf_active)
            love.graphics.print(d_txt, dx + 5, dy + 2)
        else
            if dktr then sort_clip_keyframes(dktr) end
            MotionWS._sel_clip_kf = { clip_id = clip.id, param = param, frame = drag.key_ref.frame }
            MotionWS._drag_clip_kf = nil
            dispatch("nle.commit_live")
        end
    end

    -- Scrub empty graph area to seek playhead
    if (not hit_key) and (not MotionWS._drag_clip_kf) and UI.in_rect(gx, gy, gw, gh) and UI.down and UI.active_id == nil then
        local f = math.floor(start_f + ((UI.mx - gx) / math.max(1, gw)) * (end_f - start_f) + 0.5)
        dispatch("playback.seek", math.max(0, math.min(total_f - 1, f)))
    end
end

local function draw_curves_view(x, y, w, h, target, state, dispatch, eligible_effects)
    local _, _, total_f, fps, cur_f = active_work_range(state)

    push_clip(x, y, w, h)
    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)

    local sel_clip = resolve_selected_video_clip(state)
    local clip_props = sel_clip and get_visible_clip_props(sel_clip, false) or {}
    local first_clip_kp = sel_clip and first_keyed_clip_param(sel_clip) or nil

    local restrict_tree = (MotionWS.pinned and MotionWS.pinned_ref) or nil
    local effect_chans = collect_target_channels(target, state, eligible_effects, restrict_tree)

    local sel, fx, ch = resolve_selected_prop(target, state, eligible_effects)
    -- FU-06: Only auto-select a channel from the currently synced/pinned effect (never steal from a different effect!)
    if not sel then
        local restrict_ref = MotionWS.active_fx_ref
        if restrict_ref then
            local chans = collect_target_channels(target, state, eligible_effects, restrict_ref)
            if chans[1] then
                fx, ch = chans[1].fx, chans[1].ch
                sel = {
                    comp_id = chans[1].comp_id, clip_id = chans[1].clip_id,
                    scope = chans[1].scope, owner_id = chans[1].owner_id or 0,
                    owner_label = chans[1].owner_label, is_source = chans[1].is_source,
                    effect_id = fx.id, effect_name = fx.name or fx.kind,
                    path = ch.path, label = ch.path,
                }
            end
        elseif not MotionWS.pinned then
            local chans = collect_target_channels(target, state, eligible_effects, nil)
            if chans[1] then
                fx, ch = chans[1].fx, chans[1].ch
                sel = {
                    comp_id = chans[1].comp_id, clip_id = chans[1].clip_id,
                    scope = chans[1].scope, owner_id = chans[1].owner_id or 0,
                    owner_label = chans[1].owner_label, is_source = chans[1].is_source,
                    effect_id = fx.id, effect_name = fx.name or fx.kind,
                    path = ch.path, label = ch.path,
                }
            end
        end
    end

    -- Resolve active clip parameter & whether Curves displays Clip Property vs Effect Channel
    local active_clip_param = nil
    if sel_clip then
        if MotionWS._sel_clip_param and MotionWS._sel_clip_param.clip_id == sel_clip.id
            and clip_allows_param(sel_clip, MotionWS._sel_clip_param.param)
        then
            active_clip_param = MotionWS._sel_clip_param.param
        elseif first_clip_kp then
            active_clip_param = first_clip_kp
        elseif #clip_props > 0 then
            active_clip_param = clip_props[1].cp.param
        end
    end

    local use_clip_curve = false
    if sel_clip and active_clip_param then
        if MotionWS._curves_target_mode == "clip" then
            use_clip_curve = true
        elseif (not sel or not fx) and first_clip_kp ~= nil then
            use_clip_curve = true
        elseif MotionWS._curves_target_mode == nil and (not sel or not fx)
            and MotionWS._sel_clip_param and MotionWS._sel_clip_param.clip_id == sel_clip.id
        then
            use_clip_curve = true
        end
    end

    -- Left Channel Tree (CLIP PROPERTIES at top, EFFECT CHANNELS underneath)
    local show_tree = (w >= 320) and (#clip_props > 0 or #effect_chans > 0)
    if show_tree then
        local tree_w = math.min(200, math.max(138, math.floor(w * 0.24)))
        local tree_sb = 6
        local tx, ty_top, th = x, y, h

        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", tx, ty_top, tree_w, th)
        UI.dotted_vline(tx + tree_w - 1, ty_top, th)

        local tree_rows = {}
        if #clip_props > 0 then
            tree_rows[#tree_rows + 1] = { kind = "hdr", title = "CLIP PROPERTIES", is_clip = true }
            for _, item in ipairs(clip_props) do
                tree_rows[#tree_rows + 1] = { kind = "clip", item = item }
            end
        end
        if #effect_chans > 0 then
            tree_rows[#tree_rows + 1] = { kind = "hdr", title = "EFFECT CHANNELS", is_clip = false }
            for _, c in ipairs(effect_chans) do
                tree_rows[#tree_rows + 1] = { kind = "fx", c = c }
            end
        end

        local hdr_h = 19
        local item_h = 22
        local total_th = 4
        for _, tr in ipairs(tree_rows) do
            total_th = total_th + ((tr.kind == "hdr") and (hdr_h + 2) or (item_h + 1))
        end
        local max_ts = math.max(0, total_th - th)
        MotionWS._curves_tree_max_scroll = max_ts
        MotionWS._curves_tree_scroll = math.max(0, math.min(max_ts, MotionWS._curves_tree_scroll or 0))
        MotionWS._curves_tree_rect = { x = tx, y = ty_top, w = tree_w, h = th }

        register_scroll("mot_curves_tree_scroll", tx, ty_top, tree_w, th, 20, function(dy)
            MotionWS._curves_tree_scroll = math.max(0, math.min(max_ts, (MotionWS._curves_tree_scroll or 0) - dy * 28))
            return true
        end)

        push_clip(tx, ty_top, tree_w - tree_sb, th)
        local cy = ty_top + 2 - MotionWS._curves_tree_scroll
        local f_xs = UI.fonts.xs
        love.graphics.setFont(f_xs)
        local row_w = tree_w - tree_sb - 4

        for _, tr in ipairs(tree_rows) do
            if tr.kind == "hdr" then
                if cy + hdr_h >= ty_top and cy <= ty_top + th then
                    UI.set_color(UI.theme.surface_hi)
                    love.graphics.rectangle("fill", tx + 2, cy, row_w, hdr_h)
                    UI.dotted_hline(tx + 2, cy + hdr_h - 1, row_w)
                    UI.set_color(tr.is_clip and UI.theme.kf_active or (UI.theme.accent or UI.theme.text_dim))
                    love.graphics.print(UI.truncate(f_xs, tr.title, row_w - 8), tx + 6, cy + 3)
                end
                cy = cy + hdr_h + 2
            elseif tr.kind == "clip" then
                if cy + item_h >= ty_top and cy <= ty_top + th then
                    local cp = tr.item.cp
                    local cnt = tr.item.key_count or 0
                    local is_sel = use_clip_curve and (active_clip_param == cp.param)
                    local hov = UI.in_rect(tx + 2, cy, row_w, item_h)
                        and UI.in_rect(tx, ty_top, tree_w - tree_sb, th)
                        and UI.active_id == nil and MotionWS._drag_clip_kf == nil
                    if is_sel or hov then
                        UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface_hi)
                        love.graphics.rectangle("fill", tx + 2, cy, row_w, item_h)
                    end
                    if is_sel then
                        UI.solid_rect_outline(tx + 2, cy, row_w, item_h, UI.theme.kf_active or UI.theme.accent or UI.theme.border_solid)
                    end
                    local has_here = clip_has_kf_at(tr.item.ktr, cur_f)
                    local dcol = (cnt > 0) and UI.theme.kf_active or UI.theme.text_muted
                    UI.diamond(tx + 10, cy + item_h * 0.5, 3.5, has_here or cnt > 0, dcol)
                    UI.set_color(is_sel and UI.theme.text or (cnt > 0 and UI.theme.text_dim or UI.theme.text_muted))
                    local tag = (cnt > 0) and (" (" .. cnt .. ")") or ""
                    love.graphics.print(UI.truncate(f_xs, cp.label .. tag, row_w - 20), tx + 18, cy + 4)
                    if hov and UI.pressed then
                        MotionWS._sel_clip_param = { clip_id = sel_clip.id, param = cp.param }
                        MotionWS._curves_target_mode = "clip"
                        MotionWS._drag_clip_kf = nil
                        active_clip_param = cp.param
                        use_clip_curve = true
                    end
                end
                cy = cy + item_h + 1
            elseif tr.kind == "fx" then
                if cy + item_h >= ty_top and cy <= ty_top + th then
                    local c = tr.c
                    local is_sel = (not use_clip_curve) and sel ~= nil
                        and sel.effect_id == c.fx.id and sel.path == c.ch.path
                        and norm_scope(sel.scope) == norm_scope(c.scope)
                        and (sel.owner_id or 0) == (c.owner_id or 0)
                    local hov = UI.in_rect(tx + 2, cy, row_w, item_h)
                        and UI.in_rect(tx, ty_top, tree_w - tree_sb, th)
                        and UI.active_id == nil and MotionWS._drag_clip_kf == nil
                    if is_sel or hov then
                        UI.set_color(is_sel and UI.theme.surface_active or UI.theme.surface_hi)
                        love.graphics.rectangle("fill", tx + 2, cy, row_w, item_h)
                    end
                    if is_sel then
                        UI.solid_rect_outline(tx + 2, cy, row_w, item_h, UI.theme.accent or UI.theme.border_solid)
                    end
                    UI.set_color(is_sel and UI.theme.text or UI.theme.text_dim)
                    love.graphics.print(UI.truncate(f_xs, c.label, row_w - 10), tx + 6, cy + 4)
                    if hov and UI.pressed then
                        MotionWS._curves_target_mode = "effect"
                        MotionWS._drag_clip_kf = nil
                        use_clip_curve = false
                        dispatch("motion.select_property", {
                            comp_id = c.comp_id, clip_id = c.clip_id,
                            scope = c.scope, owner_id = c.owner_id or 0,
                            owner_label = c.owner_label, is_source = c.is_source,
                            effect_id = c.fx.id, effect_name = c.fx.name or c.fx.kind,
                            path = c.ch.path, label = c.ch.path, keep_tab = true,
                        })
                    end
                end
                cy = cy + item_h + 1
            end
        end
        pop_clip()

        local new_ts = draw_scrollbar("mot_curves_tree_sb", tx, ty_top, tree_w, th, MotionWS._curves_tree_scroll, total_th)
        MotionWS._curves_tree_scroll = math.max(0, math.min(max_ts, new_ts))

        x = x + tree_w
        w = math.max(120, w - tree_w)
    else
        MotionWS._curves_tree_rect = nil
        MotionWS._curves_tree_max_scroll = 0
    end

    if use_clip_curve and sel_clip and active_clip_param then
        MotionWS._sel_clip_param = { clip_id = sel_clip.id, param = active_clip_param }
        draw_clip_curve_pane(x, y, w, h, sel_clip, active_clip_param, total_f, cur_f, state, dispatch)
        pop_clip()
        return
    end

    if not sel or not fx then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local empty_txt = MotionWS.active_fx_ref
            and ("No animated properties on " .. format_fx_ref_label(MotionWS.active_fx_ref) .. " yet. Click [+ Add Property…] to animate any parameter and inspect Value & Speed curves.")
            or "Select an animated property or click [+ Add Property…] to inspect authoritative Value & Speed curves."
        local msg_w = math.max(80, w - 32)
        local _, mlines = UI.fonts.xs:getWrap(empty_txt, msg_w)
        local msg_h = math.max(1, #mlines) * UI.fonts.xs:getHeight()
        local top_m = (h < 100) and 6 or math.max(12, math.floor(h * 0.24))
        love.graphics.printf(empty_txt, x + 16, y + top_m, msg_w, "center")
        local btn_w = math.min(200, math.max(140, w - 40))
        local bx = math.floor(x + (w - btn_w) * 0.5)
        local by = math.floor(y + top_m + msg_h + ((h < 100) and 6 or 10))
        if by + 24 < y + h then
            if UI.button("cg_empty_add", "+ Add Property…", bx, by, btn_w, 24, { primary = true, font = UI.fonts.xs, align = "center" }) then
                Popovers.open_add_anim_prop({ x = bx, y = by, w = btn_w, h = 24 }, make_popover_effect_list(eligible_effects), state)
            end
        end
        pop_clip()
        return
    end

    local prop_path = (ch and ch.path) or sel.path
    local is_speed = (MotionWS.curve_mode == "speed")
    local cur_pt = fetch_point_eval_cached(state, sel.comp_id, sel.clip_id, sel.scope, sel.owner_id, sel.effect_id, prop_path, cur_f, fx, sel.default or 0.0)
    local dom_lbl = DOMAIN_LABEL[(ch and ch.domain) or ((norm_scope(sel.scope) == "clip") and "clip_local" or "sequence")] or "Sequence"
    local dom_offset = cur_f - (cur_pt.domain_frame or cur_f)

    -- Compute view window (supports Fit + wheel zoom)
    local full_start_f = 0
    local full_end_f = math.max(1, total_f - 1)
    local start_f = full_start_f
    local end_f = full_end_f
    if MotionWS.curve_view and MotionWS.curve_view.sig == sel_sig(sel) then
        start_f = math.max(full_start_f, math.min(full_end_f - 1, MotionWS.curve_view.start_f or full_start_f))
        end_f = math.max(start_f + 1, math.min(full_end_f, MotionWS.curve_view.end_f or full_end_f))
    end

    local pad = 8
    local axis_w = 64
    local est_gw = math.max(80, w - axis_w - pad)
    local sample_count = math.min(256, math.max(64, math.floor(est_gw / 2)))
    local step = (end_f - start_f) / math.max(1, sample_count - 1)
    local curve_res = fetch_curve_samples_cached(state, sel.comp_id, sel.clip_id, sel.scope, sel.owner_id, sel.effect_id, prop_path, start_f, end_f, step, sample_count)
    local samples = (curve_res and curve_res.samples) or {}
    local wrap_period = infer_wrap_period(curve_res, ch, prop_path)
    local can_unwrap = (wrap_period ~= nil and wrap_period > 1e-6)
    local use_unwrap = can_unwrap and (MotionWS.curve_unwrap == true) and (not is_speed)

    -- Wrapping toolbar (never clips at 1280x720 @ 100%-200%!)
    local ty = y + 4
    local tw_avail = math.max(120, w - pad * 2)
    love.graphics.setFont(UI.fonts.xs)

    -- Header line: Property + authoritative Base / Evaluated / Speed (units/s) / Domain readout
    local hdr_txt
    if is_speed then
        local cur_spd = (cur_pt.derivative or 0.0) * fps
        hdr_txt = string.format("%s %s · %s  |  Speed: %.3f units/s  |  Eval: %.3f  |  %s (f=%.1f)",
            scope_badge(sel), sel.effect_name or "", tostring(prop_path), cur_spd, cur_pt.evaluated, dom_lbl, cur_pt.domain_frame or cur_f)
    else
        local uw_tag = use_unwrap and string.format("  |  UNWRAPPED (P=%.2f)", wrap_period) or ""
        hdr_txt = string.format("%s %s · %s  |  Base: %.3f  Eval: %.3f%s  |  %s (f=%.1f)",
            scope_badge(sel), sel.effect_name or "", tostring(prop_path), cur_pt.base, cur_pt.evaluated, uw_tag, dom_lbl, cur_pt.domain_frame or cur_f)
    end
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, hdr_txt, tw_avail), x + pad, ty + 2)
    ty = ty + 18

    -- Action chips row (wraps cleanly; ZERO dropped options!)
    local has_keys = (ch ~= nil and ch.keys ~= nil and #ch.keys > 0)
    local action_items = {
        { id = "val",    label = "Value",         active = not is_speed },
        { id = "spd",    label = "Speed (u/s)",   active = is_speed },
        { id = "addk",   label = "+Key@" .. cur_f, primary = true },
    }
    if has_keys then
        action_items[#action_items + 1] = { id = "delk", label = "Del Key", danger = true }
    end
    if can_unwrap then
        action_items[#action_items + 1] = { id = "unwrap", label = MotionWS.curve_unwrap and "Unwrap: ON" or "Unwrap", active = MotionWS.curve_unwrap == true }
    end
    action_items[#action_items + 1] = { id = "ease", label = "EasyEase" }
    action_items[#action_items + 1] = { id = "fit",  label = "Fit" }

    local cur_rep = (ch and (ch["repeat"] or ch.repeat_mode)) or "none"
    for _, rm in ipairs(REPEAT_MODES) do
        action_items[#action_items + 1] = {
            id = "rm_" .. rm.value,
            label = rm.label,
            active = (cur_rep == rm.value),
        }
    end
    local act_clicked, row_h = wrap_chip_row("cg_act", action_items, nil, x + pad, ty, tw_avail, { h = 19, pad_x = 8 })
    ty = ty + row_h

    if act_clicked == "val" then
        MotionWS.curve_mode = "value"
    elseif act_clicked == "spd" then
        MotionWS.curve_mode = "speed"
    elseif act_clicked == "unwrap" then
        MotionWS.curve_unwrap = not MotionWS.curve_unwrap
    elseif act_clicked == "fit" then
        MotionWS.curve_view = nil
    elseif act_clicked == "addk" then
        local nc = make_or_clone_channel(sel, ch)
        local key_f = cur_pt.domain_frame or cur_f
        local placed_idx = nil
        for i, k in ipairs(nc.keys) do
            if math.abs((k.frame or 0) - key_f) < 0.5 then
                k.value = cur_pt.evaluated
                placed_idx = i
                break
            end
        end
        if not placed_idx then
            nc.keys[#nc.keys + 1] = {
                frame = key_f, value = cur_pt.evaluated,
                interp = "ease_in_out", out_tx = 0.42, out_ty = 0.0, in_tx = 0.58, in_ty = 1.0,
            }
        end
        table.sort(nc.keys, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
        for i, k in ipairs(nc.keys) do
            if math.abs((k.frame or 0) - key_f) < 0.5 then MotionWS.selected_key_idx = i; break end
        end
        commit_channel_cmd(sel, nc, dispatch, state)
    elseif act_clicked == "delk" and has_keys then
        local nc = make_or_clone_channel(sel, ch)
        local kidx = math.max(1, math.min(#nc.keys, MotionWS.selected_key_idx or 1))
        table.remove(nc.keys, kidx)
        MotionWS.selected_key_idx = math.max(1, math.min(#nc.keys, kidx))
        MotionWS._drag_key = nil
        commit_channel_cmd(sel, nc, dispatch, state)
    elseif act_clicked == "ease" and ch then
        local nc = make_or_clone_channel(sel, ch)
        for _, k in ipairs(nc.keys) do
            k.interp = "bezier"; k.out_tx = 0.42; k.out_ty = 0.0; k.in_tx = 0.58; k.in_ty = 1.0
        end
        commit_channel_cmd(sel, nc, dispatch, state)
    elseif act_clicked and act_clicked:sub(1, 3) == "rm_" then
        local nc = make_or_clone_channel(sel, ch)
        nc["repeat"] = act_clicked:sub(4)
        commit_channel_cmd(sel, nc, dispatch, state)
    end

    -- Selected keyframe interpolation switcher (when keys exist: Hold | Linear | EaseIn | EaseOut | EaseInOut | Bezier)
    if has_keys then
        local kidx = math.max(1, math.min(#ch.keys, MotionWS.selected_key_idx or 1))
        local sk = ch.keys[kidx]
        if sk then
            local k_lbl = string.format("Key #%d (f=%.1f, v=%.3f):", kidx, sk.frame or 0, sk.value or 0)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            local klw = math.min(tw_avail, UI.fonts.xs:getWidth(k_lbl) + 8)
            if tw_avail - klw >= 260 then
                love.graphics.print(k_lbl, x + pad, ty + 2)
                local k_clicked, kh = wrap_chip_row("cg_ki", KEY_INTERP_OPTS, sk.interp or "linear", x + pad + klw, ty, tw_avail - klw, { h = 18, pad_x = 8 })
                ty = ty + kh
                if k_clicked then
                    local nc = make_or_clone_channel(sel, ch)
                    if nc.keys[kidx] then
                        nc.keys[kidx].interp = k_clicked
                        commit_channel_cmd(sel, nc, dispatch, state)
                    end
                end
            else
                love.graphics.print(UI.truncate(UI.fonts.xs, k_lbl, tw_avail), x + pad, ty + 1)
                ty = ty + 15
                local k_clicked, kh = wrap_chip_row("cg_ki", KEY_INTERP_OPTS, sk.interp or "linear", x + pad, ty, tw_avail, { h = 18, pad_x = 8 })
                ty = ty + kh
                if k_clicked then
                    local nc = make_or_clone_channel(sel, ch)
                    if nc.keys[kidx] then
                        nc.keys[kidx].interp = k_clicked
                        commit_channel_cmd(sel, nc, dispatch, state)
                    end
                end
            end
        end
    end

    -- Orphan banner if channel is orphaned
    if ch and ch.orphan_reason and ch.orphan_reason ~= "" then
        ty = ty + draw_orphan_banner("cg_orp_rm", ch.orphan_reason, x + pad, ty, tw_avail, function()
            dispatch("anim.remove_channel", {
                comp_id = sel.comp_id, clip_id = sel.clip_id,
                scope = sel.scope, owner_id = sel.owner_id or 0,
                effect_id = sel.effect_id, path = ch.path,
            })
        end)
    end

    local gx = x + axis_w
    local gy = ty + 2
    local gw = math.max(80, w - axis_w - pad)
    local gh = math.max(24, (y + h) - gy - 6)
    UI.dotted_rect(gx, gy, gw, gh)

    -- Wheel zoom on curve graph (Fit button resets)
    register_scroll("mot_curve_graph", gx, gy, gw, gh, 20, function(dy)
        if dy == 0 or full_end_f <= full_start_f + 1 then return false end
        local span = end_f - start_f
        local factor = (dy > 0) and 0.8 or 1.25
        local new_span = math.max(4, math.min(full_end_f - full_start_f, span * factor))
        if new_span >= (full_end_f - full_start_f) - 0.5 then
            MotionWS.curve_view = nil
        else
            local rel = math.max(0.0, math.min(1.0, (UI.mx - gx) / math.max(1, gw)))
            local pivot = start_f + rel * span
            local ns = math.max(full_start_f, math.min(full_end_f - new_span, pivot - rel * new_span))
            MotionWS.curve_view = { sig = sel_sig(sel), start_f = ns, end_f = ns + new_span }
        end
        return true
    end)

    if #samples < 2 then
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("No curve samples returned from Rust evaluator.", gx + 8, gy + gh * 0.4, gw - 16, "center")
        pop_clip()
        return
    end

    -- Build plotted Y array (handles UX-30 Unwrapped Phase mode and Speed units/s conversion!)
    local plot_vals = {}
    local unwrap_offsets = {}
    if use_unwrap then
        local off = 0.0
        plot_vals[1] = finite_or(samples[1].evaluated, 0.0)
        unwrap_offsets[1] = 0.0
        for i = 2, #samples do
            local prev_raw = finite_or(samples[i - 1].evaluated, 0.0)
            local cur_raw = finite_or(samples[i].evaluated, 0.0)
            local delta = cur_raw - prev_raw
            if delta > wrap_period * 0.5 then
                off = off - wrap_period
            elseif delta < -wrap_period * 0.5 then
                off = off + wrap_period
            end
            unwrap_offsets[i] = off
            plot_vals[i] = cur_raw + off
        end
    else
        for i, pt in ipairs(samples) do
            plot_vals[i] = is_speed and (finite_or(pt.derivative, 0.0) * fps) or finite_or(pt.evaluated, 0.0)
            unwrap_offsets[i] = 0.0
        end
    end

    -- Precompute discontinuity breaks across adjacent authoritative samples
    local has_step_mod = channel_has_stepped_or_hold(ch)
    local val_min, val_max = 1e9, -1e9
    for _, pt in ipairs(samples) do
        local ev = finite_or(pt.evaluated, 0.0)
        if ev < val_min then val_min = ev end
        if ev > val_max then val_max = ev end
    end
    local val_span = math.max(1e-4, val_max - val_min)

    local disc = {}
    local step_jump = {}
    for i = 2, #samples do
        local a, b = samples[i - 1], samples[i]
        local va, vb = finite_or(a.evaluated, 0.0), finite_or(b.evaluated, 0.0)
        local da, db = finite_or(a.derivative, 0.0), finite_or(b.derivative, 0.0)
        local df = math.max(1e-4, (b.frame or 0) - (a.frame or 0))
        local dv = math.abs(vb - va)

        local is_disc = (b.discontinuous == true) and (not use_unwrap)
        local is_wrap = (not use_unwrap) and (wrap_period ~= nil and wrap_period > 1e-6 and dv > wrap_period * 0.45)
        local is_flat_step = has_step_mod and dv > math.max(1e-4, val_span * 0.015) and math.abs(da) < 1e-3 and math.abs(db) < 1e-3
        local is_sharp_jump = has_step_mod and dv > val_span * 0.22 and dv > (math.max(math.abs(da), math.abs(db)) * df * 3.5 + 1e-4)

        if is_disc or is_wrap or is_sharp_jump then
            disc[i] = true
        elseif is_flat_step then
            disc[i] = true
            step_jump[i] = true
        end
    end

    -- Compute Y bounds (include keyframe values in Value mode; in Speed mode ignore impulse spikes on discontinuities)
    local raw_min, raw_max = 1e9, -1e9
    for i, pt in ipairs(samples) do
        local v = plot_vals[i]
        local skip_spike = is_speed and (pt.discontinuous == true or disc[i] or disc[i + 1]) and math.abs(v) > val_span * fps * 15.0
        if not skip_spike then
            if v < raw_min then raw_min = v end
            if v > raw_max then raw_max = v end
        end
    end
    if not is_speed and ch and ch.keys then
        local draw_keys = (MotionWS._drag_key and MotionWS._drag_key.sig == sel_sig(sel) and MotionWS._drag_key.draft_keys) or ch.keys
        for _, k in ipairs(draw_keys) do
            local kv = finite_or(k.value, 0.0)
            if not use_unwrap then
                if kv < raw_min then raw_min = kv end
                if kv > raw_max then raw_max = kv end
            end
        end
    end
    if raw_min > raw_max then raw_min, raw_max = -1.0, 1.0 end
    if raw_max - raw_min < 0.01 then raw_min = raw_min - 1.0; raw_max = raw_max + 1.0 end
    local pad_v = (raw_max - raw_min) * 0.12
    local min_v, max_v = raw_min - pad_v, raw_max + pad_v

    local function to_sx(f) return gx + ((f - start_f) / math.max(1e-4, end_f - start_f)) * gw end
    local function to_sy(v)
        local clamped = math.max(min_v, math.min(max_v, v))
        return gy + gh - ((clamped - min_v) / (max_v - min_v)) * gh
    end

    -- Zero line & subtle horizontal guide
    if min_v < 0.0 and max_v > 0.0 then
        UI.dotted_hline(gx, to_sy(0.0), gw, UI.theme.border_dotted)
    end
    UI.dotted_hline(gx, gy + gh * 0.5, gw, UI.theme.surface_hi)

    -- Y-axis labels (with explicit `units/s` label in Speed mode)
    local f_axis = UI.fonts.xs
    love.graphics.setFont(f_axis)
    local axis_txt_w = math.max(20, axis_w - 6)
    UI.set_color(UI.theme.text_muted)
    love.graphics.print(UI.truncate(f_axis, string.format("%.2f", max_v), axis_txt_w), x + 4, gy)
    if is_speed and gh >= 64 then
        UI.set_color(UI.theme.kf_active)
        love.graphics.print(UI.truncate(f_axis, "units/s", axis_txt_w), x + 4, gy + 13)
        UI.set_color(UI.theme.text_muted)
    end
    if gh >= 52 then
        love.graphics.print(UI.truncate(f_axis, string.format("%.2f", (min_v + max_v) * 0.5), axis_txt_w), x + 4, gy + gh * 0.5 - 6)
    end
    love.graphics.print(UI.truncate(f_axis, string.format("%.2f", min_v), axis_txt_w), x + 4, gy + gh - f_axis:getHeight())

    -- Plot curve segments, breaking cleanly across every discontinuity (no false diagonals!)
    local line_col = is_speed and UI.theme.kf_active or (UI.theme.accent or UI.theme.text)
    UI.set_color(line_col)
    love.graphics.setLineWidth(2)
    local seg = {}
    local function flush_seg()
        if #seg >= 4 then
            love.graphics.line(seg)
        end
        seg = {}
    end

    push_clip(gx, gy, gw, gh)
    for i, pt in ipairs(samples) do
        local sx = to_sx(pt.frame or 0)
        local sy = to_sy(plot_vals[i])
        if i > 1 and disc[i] then
            if (not is_speed) and step_jump[i] and #seg >= 2 then
                local prev_sy = seg[#seg]
                seg[#seg + 1] = sx
                seg[#seg + 1] = prev_sy
                flush_seg()
                UI.set_color(line_col, 0.35)
                love.graphics.setLineWidth(1)
                love.graphics.line(sx, prev_sy, sx, sy)
                UI.set_color(line_col)
                love.graphics.setLineWidth(2)
            else
                flush_seg()
            end
        end
        seg[#seg + 1] = sx
        seg[#seg + 1] = sy
    end
    flush_seg()
    love.graphics.setLineWidth(1)

    -- Playhead line + current evaluated dot
    local phx = to_sx(cur_f)
    if phx >= gx and phx <= gx + gw then
        UI.set_color(UI.theme.border_solid, 0.7)
        love.graphics.rectangle("fill", math.floor(phx), gy, 1, gh)
        local ph_v = cur_pt.evaluated
        if is_speed then
            if cur_pt.derivative ~= nil then
                ph_v = cur_pt.derivative * fps
            else
                local best_d, best_v = 1e9, 0.0
                for i, pt in ipairs(samples) do
                    local df = math.abs((pt.frame or 0) - cur_f)
                    if df < best_d then best_d = df; best_v = plot_vals[i] end
                end
                ph_v = best_v
            end
        elseif use_unwrap then
            local best_d, best_off = 1e9, 0.0
            for i, pt in ipairs(samples) do
                local df = math.abs((pt.frame or 0) - cur_f)
                if df < best_d then best_d = df; best_off = unwrap_offsets[i] or 0.0 end
            end
            ph_v = cur_pt.evaluated + best_off
        end
        UI.set_color(line_col)
        love.graphics.circle("fill", phx, to_sy(ph_v), 3.5)
    end
    pop_clip()

    -- Helper to look up local unwrap offset at any sequence frame
    local function unwrap_offset_at(seq_f)
        if not use_unwrap then return 0.0 end
        local best_d, best_off = 1e9, 0.0
        for i, pt in ipairs(samples) do
            local df = math.abs((pt.frame or 0) - seq_f)
            if df < best_d then best_d = df; best_off = unwrap_offsets[i] or 0.0 end
        end
        return best_off
    end

    -- Interactive keyframe diamonds in Value mode (draft copy during drag; Escape cancels; mouse release commits!)
    local hit_key = false
    if not is_speed and ch and ch.keys then
        local sig = sel_sig(sel)
        if MotionWS._drag_key and MotionWS._drag_key.sig == sig and UI._esc_pressed then
            MotionWS._drag_key = nil
        end
        local draw_keys = (MotionWS._drag_key and MotionWS._drag_key.sig == sig and MotionWS._drag_key.draft_keys) or ch.keys
        for i, k in ipairs(draw_keys) do
            local seq_k = (k.frame or 0) + dom_offset
            local u_off = unwrap_offset_at(seq_k)
            local kx, ky = to_sx(seq_k), to_sy((k.value or 0) + u_off)
            if kx >= gx - 8 and kx <= gx + gw + 8 then
                local hov = math.abs(UI.mx - kx) < 8 and math.abs(UI.my - ky) < 8 and UI.in_rect(gx - 8, gy - 8, gw + 16, gh + 16)
                local is_sel_k = (i == MotionWS.selected_key_idx)
                UI.diamond(kx, ky, (hov or is_sel_k) and 6 or 5, true, is_sel_k and UI.theme.kf_active or UI.theme.text)
                if hov and UI.pressed and UI.active_id == nil then
                    hit_key = true
                    MotionWS.selected_key_idx = i
                    MotionWS._drag_key = {
                        sel = sel,
                        sig = sig,
                        idx = i,
                        dom_offset = dom_offset,
                        u_off = u_off,
                        draft_keys = json.deep_copy(ch.keys),
                    }
                end
            end
        end
        if MotionWS._drag_key and MotionWS._drag_key.sig == sig then
            if UI._esc_pressed then
                MotionWS._drag_key = nil
            elseif UI.down then
                local k = MotionWS._drag_key.draft_keys[MotionWS._drag_key.idx]
                if k then
                    local new_seq = start_f + ((UI.mx - gx) / math.max(1, gw)) * (end_f - start_f)
                    new_seq = math.max(full_start_f, math.min(full_end_f, math.floor(new_seq + 0.5)))
                    k.frame = new_seq - MotionWS._drag_key.dom_offset
                    local new_plot_v = max_v - ((UI.my - gy) / math.max(1, gh)) * (max_v - min_v)
                    k.value = new_plot_v - (MotionWS._drag_key.u_off or 0.0)
                    -- Live drag readout tag
                    local d_txt = string.format("f=%.0f  v=%.3f  (Esc=cancel)", k.frame, k.value)
                    local dw = UI.fonts.xs:getWidth(d_txt) + 10
                    local dx = math.max(gx + 2, math.min(gx + gw - dw - 2, UI.mx + 10))
                    local dy = math.max(gy + 2, UI.my - 22)
                    UI.set_color(UI.theme.surface_active)
                    love.graphics.rectangle("fill", dx, dy, dw, 18)
                    UI.solid_rect_outline(dx, dy, dw, 18, UI.theme.kf_active)
                    UI.set_color(UI.theme.kf_active)
                    love.graphics.print(d_txt, dx + 5, dy + 2)
                end
            else
                local moved = MotionWS._drag_key.draft_keys[MotionWS._drag_key.idx]
                local nc = make_or_clone_channel(sel, ch)
                nc.keys = json.array(MotionWS._drag_key.draft_keys)
                table.sort(nc.keys, function(a, b) return (a.frame or 0) < (b.frame or 0) end)
                if moved then
                    for ni, k in ipairs(nc.keys) do
                        if k == moved then MotionWS.selected_key_idx = ni; break end
                    end
                end
                MotionWS._drag_key = nil
                commit_channel_cmd(sel, nc, dispatch, state)
            end
        end
    end

    -- Click/scrub empty graph area to seek playhead
    if (not hit_key) and (not MotionWS._drag_key) and UI.in_rect(gx, gy, gw, gh) and UI.down and UI.active_id == nil then
        local f = math.floor(start_f + ((UI.mx - gx) / math.max(1, gw)) * (end_f - start_f) + 0.5)
        dispatch("playback.seek", math.max(0, math.min(total_f - 1, f)))
    end
    pop_clip()
end

-- ---------------------------------------------------------------------------
-- 3. Complete In-Place Driver & F-Curve Modifier Editors (V1-004 / ENG-T12)
-- ---------------------------------------------------------------------------

local function make_default_driver(kind, sel, period_f)
    local is_rad = sel.path:find("rad", 1, true) ~= nil
    local is_deg = sel.path:find("deg", 1, true) ~= nil or sel.path:find("hue", 1, true) ~= nil or sel.path:find("angle", 1, true) ~= nil
    local phase_scale = is_rad and (math.pi * 2) or (is_deg and 360.0 or 1.0)
    local pf = math.max(2, math.floor(period_f or 150))
    if kind == "phase_loop" then
        return "replace", {
            kind = "phase_loop",
            period_frames = pf,
            signed_cycles = MotionWS.loop_cycles * MotionWS.loop_dir,
            offset_turns = 0.0,
            scale = phase_scale,
            wrap = not is_deg,
        }
    elseif kind == "oscillator" then
        return "add", {
            kind = "oscillator",
            wave = "sine",
            period_frames = pf,
            cycles = MotionWS.loop_cycles * MotionWS.loop_dir,
            amplitude = 0.25,
            offset = 0.0,
            phase_turns = 0.0,
        }
    elseif kind == "linear_drift" then
        return "add", {
            kind = "linear_drift",
            velocity_per_sec = 0.5,
            offset = 0.0,
        }
    elseif kind == "periodic_noise" then
        return "add", {
            kind = "periodic_noise",
            period_frames = pf,
            seed = 42,
            amplitude = 0.25,
            offset = 0.0,
            harmonics = 3,
        }
    elseif kind == "audio_envelope" then
        return "add", {
            kind = "audio_envelope",
            band = "bass",
            depth = 0.8,
            offset = 0.0,
        }
    elseif kind == "expression" then
        return "replace", {
            kind = "expression",
            source = (MotionWS.expr_input and MotionWS.expr_input ~= "") and MotionWS.expr_input or "base + sin(loop_t * tau) * 0.5",
            period_frames = pf,
        }
    end
    return nil, nil
end

local function make_default_modifier(kind, period_f, p_min, p_max)
    local pf = math.max(2, math.floor(period_f or 150))
    if kind == "generator" then
        return { enabled = true, influence = 1.0, kind = "generator", c0 = 0.0, c1 = 0.25, c2 = 0.0, additive = true }
    elseif kind == "function" then
        return { enabled = true, influence = 1.0, kind = "function", wave = "sine", amplitude = 0.25, period_frames = pf, cycles = 1, phase_turns = 0.0, offset = 0.0, additive = true }
    elseif kind == "cycles" then
        return { enabled = true, influence = 1.0, kind = "cycles", before_mode = "cycle", after_mode = "cycle", count_before = 0, count_after = 0 }
    elseif kind == "noise" then
        return { enabled = true, influence = 1.0, kind = "noise", seed = 42, scale_frames = 12.0, strength = 0.2, offset = 0.0, octaves = 3, periodic = true, period_frames = pf, additive = true }
    elseif kind == "envelope" then
        return { enabled = true, influence = 1.0, kind = "envelope", reference = 0.0, min_val = p_min, max_val = p_max }
    elseif kind == "limits" then
        return { enabled = true, influence = 1.0, kind = "limits", use_min = true, min_val = p_min, use_max = true, max_val = p_max }
    elseif kind == "stepped" then
        return { enabled = true, influence = 1.0, kind = "stepped", step_frames = 3.0, offset_frames = 0.0 }
    elseif kind == "expression" then
        return { enabled = true, influence = 1.0, kind = "expression", source = "base", period_frames = pf, additive = false }
    end
    return nil
end

local function draw_driver_editor_section(lx, ly, col_w, sel, fx, ch, cur_pt, work_in, period_f, seq_total, fps, cur_f, state, dispatch)
    local p_min, p_max, p_span = compute_prop_bounds(sel, cur_pt.base)
    local sig = sel_sig(sel)
    local f = UI.fonts.xs
    love.graphics.setFont(f)

    -- Sync expression draft when user selects a different property/channel
    if MotionWS._expr_sync_sig ~= sig then
        MotionWS._expr_sync_sig = sig
        MotionWS._drv_expr_result = nil
        if ch and ch.driver and ch.driver.kind == "expression" and ch.driver.source then
            MotionWS.expr_input = tostring(ch.driver.source)
        else
            MotionWS.expr_input = "base + sin(loop_t * tau) * 0.5"
        end
    end

    -- 1. Property header with authoritative Rust Base / Evaluated / Domain readout
    local dom_val = (ch and ch.domain) or ((norm_scope(sel.scope) == "clip") and "clip_local" or "sequence")
    local dom_lbl = DOMAIN_LABEL[dom_val] or tostring(dom_val)
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(f, string.format("PROPERTY: %s %s / %s", scope_badge(sel), sel.effect_name or "", tostring(sel.path)), col_w - 6), lx, ly)
    ly = ly + 15
    UI.set_color(UI.theme.text_dim)
    love.graphics.print(UI.truncate(f, string.format("Base: %.4f  |  Eval: %.4f  |  %s (f=%.1f)", cur_pt.base, cur_pt.evaluated, dom_lbl, cur_pt.domain_frame or cur_f), col_w - 6), lx, ly)
    ly = ly + 17

    -- Orphan warning banner
    if ch and ch.orphan_reason and ch.orphan_reason ~= "" then
        ly = ly + draw_orphan_banner("drv_orp_rm", ch.orphan_reason, lx, ly, col_w - 4, function()
            dispatch("anim.remove_channel", {
                comp_id = sel.comp_id, clip_id = sel.clip_id,
                scope = sel.scope, owner_id = sel.owner_id or 0,
                effect_id = sel.effect_id, path = sel.path,
            })
        end)
    end

    -- Inline Rust error banner if last commit failed
    if MotionWS._last_error and MotionWS._last_error_sig == sig then
        local _, elines = f:getWrap(MotionWS._last_error, math.max(60, col_w - 36))
        local eh = math.max(22, #elines * f:getHeight() + 8)
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", lx, ly, col_w - 4, eh)
        UI.solid_rect_outline(lx, ly, col_w - 4, eh, UI.theme.danger)
        UI.set_color(UI.theme.danger)
        love.graphics.printf(MotionWS._last_error, lx + 6, ly + 4, math.max(60, col_w - 36), "left")
        if UI.button("drv_err_clr", "×", lx + col_w - 24, ly + 2, 18, 18, { danger = true, font = f, align = "center" }) then
            MotionWS._last_error = nil
        end
        ly = ly + eh + 4
    end

    -- Channel actions row (Enable, Bake, Copy, Paste, Clear + Bake Events -> Keys for AdvancedGlitch procedural tracks!)
    local ch_actions = {
        { id = "en",    label = (not ch or ch.enabled ~= false) and "Ch: ON" or "Ch: OFF", active = (ch ~= nil and ch.enabled ~= false) },
        { id = "bake",  label = "Bake" },
        { id = "copy",  label = "Copy" },
        { id = "paste", label = "Paste", active = (MotionWS._clipboard_ch ~= nil) },
        { id = "clear", label = "Clear", danger = true },
    }
    if glitch_has_procedural_event_tracks(fx) then
        ch_actions[#ch_actions + 1] = { id = "bake_glitch_events", label = "Bake Events -> Keys", primary = true }
    end
    local ca, ca_h = wrap_chip_row("pdrv_act", ch_actions, nil, lx, ly, col_w - 4, { h = 20, pad_x = 10 })
    ly = ly + ca_h
    if ca == "en" and ch then
        local nc = make_or_clone_channel(sel, ch)
        nc.enabled = not (nc.enabled ~= false)
        commit_channel_cmd(sel, nc, dispatch, state)
    elseif ca == "bake" and ch then
        dispatch("anim.bake_channel", {
            comp_id = sel.comp_id, clip_id = sel.clip_id,
            scope = sel.scope, owner_id = sel.owner_id or 0,
            effect_id = sel.effect_id, path = sel.path,
            start_frame = work_in, end_frame = work_in + period_f - 1,
        })
    elseif ca == "bake_glitch_events" then
        dispatch("glitch.bake_events", {
            comp_id = sel.comp_id, clip_id = sel.clip_id,
            scope = sel.scope, owner_id = sel.owner_id or 0,
            effect_id = sel.effect_id, path = sel.path,
            start_frame = work_in, end_frame = work_in + period_f - 1,
            bake_to_keys = true,
        })
        MotionWS._eval_cache_rev = nil
        MotionWS._curve_cache_rev = nil
        MotionWS._props_cache_rev = nil
    elseif ca == "copy" and ch then
        MotionWS._clipboard_ch = make_or_clone_channel(sel, ch)
    elseif ca == "paste" and MotionWS._clipboard_ch then
        local nc = make_or_clone_channel(sel, MotionWS._clipboard_ch)
        nc.path = sel.path
        commit_channel_cmd(sel, nc, dispatch, state)
    elseif ca == "clear" and ch then
        dispatch("anim.remove_channel", {
            comp_id = sel.comp_id, clip_id = sel.clip_id,
            scope = sel.scope, owner_id = sel.owner_id or 0,
            effect_id = sel.effect_id, path = sel.path,
        })
    end

    -- 2. Time Domain selector (wrapping row)
    UI.set_color(UI.theme.text_dim)
    love.graphics.print("TIME DOMAIN:", lx, ly + 1)
    ly = ly + 15
    local new_dom, dom_h = wrap_chip_row("pdrv_dom", DOMAIN_OPTS, dom_val, lx, ly, col_w - 4, { h = 19, pad_x = 8 })
    ly = ly + dom_h
    if new_dom and new_dom ~= dom_val then
        local nc = make_or_clone_channel(sel, ch)
        nc.domain = new_dom
        commit_channel_cmd(sel, nc, dispatch, state)
    end

    -- 3. Channel Clamp / Bounds (`clamp_min`, `clamp_max`)
    local has_cmin = (ch and ch.clamp_min ~= nil)
    local has_cmax = (ch and ch.clamp_max ~= nil)
    local clamp_chips = {
        { id = "cmin", label = has_cmin and ("Clamp Min: " .. string.format("%.2f", ch.clamp_min)) or "Clamp Min [OFF]", active = has_cmin },
        { id = "cmax", label = has_cmax and ("Clamp Max: " .. string.format("%.2f", ch.clamp_max)) or "Clamp Max [OFF]", active = has_cmax },
    }
    local c_clk, c_h = wrap_chip_row("pdrv_clmp", clamp_chips, nil, lx, ly, col_w - 4, { h = 19, pad_x = 8 })
    ly = ly + c_h
    if c_clk == "cmin" then
        local nc = make_or_clone_channel(sel, ch)
        if nc.clamp_min ~= nil then nc.clamp_min = nil else nc.clamp_min = p_min end
        commit_channel_cmd(sel, nc, dispatch, state)
    elseif c_clk == "cmax" then
        local nc = make_or_clone_channel(sel, ch)
        if nc.clamp_max ~= nil then nc.clamp_max = nil else nc.clamp_max = p_max end
        commit_channel_cmd(sel, nc, dispatch, state)
    end
    if has_cmin then
        local nv, chg, sh = param_slider("pdrv_cmin_sl", "Clamp Min", ch.clamp_min, p_min - p_span * 0.5, p_max + p_span * 0.5, lx, ly, col_w - 6, { fmt = "%.3f" })
        ly = ly + sh
        if chg then
            local nc = make_or_clone_channel(sel, ch)
            nc.clamp_min = nv
            if nc.clamp_max ~= nil and nc.clamp_min > nc.clamp_max then nc.clamp_max = nc.clamp_min end
            commit_channel_cmd(sel, nc, dispatch, state)
        end
    end
    if has_cmax then
        local nv, chg, sh = param_slider("pdrv_cmax_sl", "Clamp Max", ch.clamp_max, p_min - p_span * 0.5, p_max + p_span * 0.5, lx, ly, col_w - 6, { fmt = "%.3f" })
        ly = ly + sh
        if chg then
            local nc = make_or_clone_channel(sel, ch)
            nc.clamp_max = nv
            if nc.clamp_min ~= nil and nc.clamp_max < nc.clamp_min then nc.clamp_min = nc.clamp_max end
            commit_channel_cmd(sel, nc, dispatch, state)
        end
    end

    -- 4. Driver Editor
    UI.dotted_hline(lx, ly + 1, col_w - 6)
    ly = ly + 6
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print("DRIVER:", lx, ly)
    ly = ly + 15

    local cur_dk = (ch and ch.driver and ch.driver.kind) or "none"
    local drv_opts = DRIVER_TYPES
    if cur_dk == "link_param" then
        drv_opts = json.deep_copy(DRIVER_TYPES)
        drv_opts[#drv_opts + 1] = { value = "link_param", label = "LinkParam" }
    end
    local new_dk, dk_h = wrap_chip_row("pdrv_kind", drv_opts, cur_dk, lx, ly, col_w - 4, { h = 20, pad_x = 9 })
    ly = ly + dk_h
    if new_dk and new_dk ~= cur_dk then
        local nc = make_or_clone_channel(sel, ch)
        if new_dk == "none" then
            nc.driver = nil
        else
            local comb, drv = make_default_driver(new_dk, sel, period_f)
            if drv then
                nc.combine = comb or nc.combine or "replace"
                nc.driver = drv
            end
        end
        commit_channel_cmd(sel, nc, dispatch, state)
        return ly
    end

    -- Driver Combine mode + per-kind parameter controls
    if ch and ch.driver then
        local d = ch.driver
        local cur_comb = ch.combine or "replace"
        local new_comb, cb_h = wrap_chip_row("pdrv_comb", COMBINE_OPTS, cur_comb, lx, ly, col_w - 4, { h = 18, pad_x = 8 })
        ly = ly + cb_h
        if new_comb and new_comb ~= cur_comb then
            local nc = make_or_clone_channel(sel, ch)
            nc.combine = new_comb
            commit_channel_cmd(sel, nc, dispatch, state)
        end

        local sl_w = math.max(110, col_w - 8)
        if d.kind == "phase_loop" then
            local pf_v, pf_chg, h1 = int_slider_with_steppers("drv_pl_pf", "Period Frames", d.period_frames or period_f, 2, math.max(600, seq_total), lx, ly, sl_w, "Work", period_f)
            ly = ly + h1
            if pf_chg then
                local nc = make_or_clone_channel(sel, ch); nc.driver.period_frames = pf_v
                commit_channel_cmd(sel, nc, dispatch, state)
            end

            local cyc_v, cyc_chg, h2 = int_slider_with_steppers("drv_pl_cyc", "Signed Cycles", d.signed_cycles or 1, -16, 16, lx, ly, sl_w, "Flip", -(d.signed_cycles or 1))
            ly = ly + h2
            if cyc_chg then
                if cyc_v ~= 0 then
                    MotionWS.loop_cycles = math.abs(cyc_v)
                    MotionWS.loop_dir = (cyc_v < 0) and -1 or 1
                end
                local nc = make_or_clone_channel(sel, ch); nc.driver.signed_cycles = cyc_v
                commit_channel_cmd(sel, nc, dispatch, state)
            end

            local off_v, off_chg, h3 = param_slider("drv_pl_off", "Offset Turns", d.offset_turns or 0.0, 0.0, 1.0, lx, ly, sl_w, { step = 0.005, fmt = "%.3f", default = 0.0 })
            ly = ly + h3
            if off_chg then
                local nc = make_or_clone_channel(sel, ch); nc.driver.offset_turns = off_v
                commit_channel_cmd(sel, nc, dispatch, state)
            end

            local sc_v, sc_chg, h4 = param_slider("drv_pl_sc", "Scale", d.scale or 1.0, -360.0, 360.0, lx, ly, sl_w, { fmt = "%.3f", default = 1.0 })
            ly = ly + h4
            if sc_chg then
                local nc = make_or_clone_channel(sel, ch); nc.driver.scale = sc_v
                commit_channel_cmd(sel, nc, dispatch, state)
            end

            -- Quick Scale presets + Wrap toggle
            local sc_chips = {
                { id = "1",   label = "1 Turns", active = math.abs((d.scale or 1) - 1.0) < 1e-3 },
                { id = "tau", label = "2π Rad",  active = math.abs((d.scale or 1) - math.pi * 2) < 1e-2 },
                { id = "deg", label = "360°",    active = math.abs((d.scale or 1) - 360.0) < 1e-2 },
                { id = "wrp", label = (d.wrap ~= false) and "Wrap: ON" or "Wrap: OFF", active = (d.wrap ~= false) },
            }
            local sc_c, sch = wrap_chip_row("drv_pl_u", sc_chips, nil, lx, ly, sl_w, { h = 18, pad_x = 8 })
            ly = ly + sch
            if sc_c then
                local nc = make_or_clone_channel(sel, ch)
                if sc_c == "1" then nc.driver.scale = 1.0
                elseif sc_c == "tau" then nc.driver.scale = math.pi * 2
                elseif sc_c == "deg" then nc.driver.scale = 360.0
                elseif sc_c == "wrp" then nc.driver.wrap = not (nc.driver.wrap ~= false) end
                commit_channel_cmd(sel, nc, dispatch, state)
            end

        elseif d.kind == "oscillator" then
            local nw, wh = wrap_chip_row("drv_osc_w", WAVE_OPTS, d.wave or "sine", lx, ly, sl_w, { h = 18, pad_x = 8 })
            ly = ly + wh
            if nw and nw ~= d.wave then
                local nc = make_or_clone_channel(sel, ch); nc.driver.wave = nw
                commit_channel_cmd(sel, nc, dispatch, state)
            end

            local amp_v, amp_c, h1 = param_slider("drv_osc_amp", "Amplitude", d.amplitude or 0.25, -p_span, p_span, lx, ly, sl_w, { fmt = "%.3f", default = 0.25 })
            ly = ly + h1
            if amp_c then local nc = make_or_clone_channel(sel, ch); nc.driver.amplitude = amp_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local off_v, off_c, h2 = param_slider("drv_osc_off", "Offset", d.offset or 0.0, p_min - p_span * 0.5, p_max + p_span * 0.5, lx, ly, sl_w, { fmt = "%.3f", default = 0.0 })
            ly = ly + h2
            if off_c then local nc = make_or_clone_channel(sel, ch); nc.driver.offset = off_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local cyc_v, cyc_c, h3 = int_slider_with_steppers("drv_osc_cyc", "Cycles", d.cycles or 1, -16, 16, lx, ly, sl_w, "Flip", -(d.cycles or 1))
            ly = ly + h3
            if cyc_c then local nc = make_or_clone_channel(sel, ch); nc.driver.cycles = cyc_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local pf_v, pf_c, h4 = int_slider_with_steppers("drv_osc_pf", "Period Frames", d.period_frames or period_f, 2, math.max(600, seq_total), lx, ly, sl_w, "Work", period_f)
            ly = ly + h4
            if pf_c then local nc = make_or_clone_channel(sel, ch); nc.driver.period_frames = pf_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local ph_v, ph_c, h5 = param_slider("drv_osc_ph", "Phase Turns", d.phase_turns or 0.0, 0.0, 1.0, lx, ly, sl_w, { step = 0.005, fmt = "%.3f", default = 0.0 })
            ly = ly + h5
            if ph_c then local nc = make_or_clone_channel(sel, ch); nc.driver.phase_turns = ph_v; commit_channel_cmd(sel, nc, dispatch, state) end

        elseif d.kind == "linear_drift" then
            local vel_v, vel_c, h1 = param_slider("drv_ld_vel", "Velocity / sec", d.velocity_per_sec or 0.5, -p_span * 2.0, p_span * 2.0, lx, ly, sl_w, { fmt = "%.3f", suffix = " /s", default = 0.5 })
            ly = ly + h1
            if vel_c then local nc = make_or_clone_channel(sel, ch); nc.driver.velocity_per_sec = vel_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local off_v, off_c, h2 = param_slider("drv_ld_off", "Offset", d.offset or 0.0, p_min - p_span * 0.5, p_max + p_span * 0.5, lx, ly, sl_w, { fmt = "%.3f", default = 0.0 })
            ly = ly + h2
            if off_c then local nc = make_or_clone_channel(sel, ch); nc.driver.offset = off_v; commit_channel_cmd(sel, nc, dispatch, state) end

        elseif d.kind == "periodic_noise" then
            local pf_v, pf_c, h1 = int_slider_with_steppers("drv_pn_pf", "Period Frames", d.period_frames or period_f, 2, math.max(600, seq_total), lx, ly, sl_w, "Work", period_f)
            ly = ly + h1
            if pf_c then local nc = make_or_clone_channel(sel, ch); nc.driver.period_frames = pf_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local sd_v, sd_c, h2 = int_slider_with_steppers("drv_pn_sd", "Seed", d.seed or 42, 0, 9999, lx, ly, sl_w, "Rand", math.random(1, 9999))
            ly = ly + h2
            if sd_c then local nc = make_or_clone_channel(sel, ch); nc.driver.seed = sd_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local hm_v, hm_c, h3 = int_slider_with_steppers("drv_pn_hm", "Harmonics", d.harmonics or 3, 1, 8, lx, ly, sl_w)
            ly = ly + h3
            if hm_c then local nc = make_or_clone_channel(sel, ch); nc.driver.harmonics = hm_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local amp_v, amp_c, h4 = param_slider("drv_pn_amp", "Amplitude", d.amplitude or 0.25, -p_span, p_span, lx, ly, sl_w, { fmt = "%.3f", default = 0.25 })
            ly = ly + h4
            if amp_c then local nc = make_or_clone_channel(sel, ch); nc.driver.amplitude = amp_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local off_v, off_c, h5 = param_slider("drv_pn_off", "Offset", d.offset or 0.0, p_min - p_span * 0.5, p_max + p_span * 0.5, lx, ly, sl_w, { fmt = "%.3f", default = 0.0 })
            ly = ly + h5
            if off_c then local nc = make_or_clone_channel(sel, ch); nc.driver.offset = off_v; commit_channel_cmd(sel, nc, dispatch, state) end

        elseif d.kind == "audio_envelope" then
            local nb, bh = wrap_chip_row("drv_aud_b", AUDIO_BAND_OPTS, d.band or "bass", lx, ly, sl_w, { h = 18, pad_x = 8 })
            ly = ly + bh
            if nb and nb ~= d.band then
                local nc = make_or_clone_channel(sel, ch); nc.driver.band = nb
                commit_channel_cmd(sel, nc, dispatch, state)
            end

            local dp_v, dp_c, h1 = param_slider("drv_aud_dp", "Depth", d.depth or 0.8, -p_span * 2.0, p_span * 2.0, lx, ly, sl_w, { fmt = "%.3f", default = 0.8 })
            ly = ly + h1
            if dp_c then local nc = make_or_clone_channel(sel, ch); nc.driver.depth = dp_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local off_v, off_c, h2 = param_slider("drv_aud_off", "Offset", d.offset or 0.0, p_min - p_span * 0.5, p_max + p_span * 0.5, lx, ly, sl_w, { fmt = "%.3f", default = 0.0 })
            ly = ly + h2
            if off_c then local nc = make_or_clone_channel(sel, ch); nc.driver.offset = off_v; commit_channel_cmd(sel, nc, dispatch, state) end

        elseif d.kind == "expression" then
            local hint = "Expression Source (vars: base, frame, time, loop_t, tau, sin, cos, clamp, noise_periodic):"
            local hw = math.max(40, sl_w)
            local _, hlines = f:getWrap(hint, hw)
            love.graphics.setFont(f)
            UI.set_color(UI.theme.kf_active)
            love.graphics.printf(hint, lx, ly, hw, "left")
            ly = ly + math.max(1, #hlines) * f:getHeight() + 3
            UI.text_box("mot_expr_box", MotionWS.expr_input, "base + sin(loop_t * tau) * 0.5", lx, ly, sl_w, 22, {
                on_change = function(v) MotionWS.expr_input = v end,
            })
            ly = ly + 25

            local pf_v, pf_c, h1 = int_slider_with_steppers("drv_ex_pf", "Period Frames", d.period_frames or period_f, 2, math.max(600, seq_total), lx, ly, sl_w, "Work", period_f)
            ly = ly + h1
            if pf_c then local nc = make_or_clone_channel(sel, ch); nc.driver.period_frames = pf_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local ex_btns = {
                { id = "apply", label = "Apply & Test", primary = true },
                { id = "test",  label = "Test Only" },
                { id = "revert", label = "Revert Draft" },
            }
            local eb, ebh = wrap_chip_row("drv_ex_b", ex_btns, nil, lx, ly, sl_w, { h = 21, pad_x = 10 })
            ly = ly + ebh
            if eb == "test" or eb == "apply" then
                local dur_pf = math.max(1, d.period_frames or period_f)
                if state and state.bridge and state.bridge.eval_expression then
                    local dom_f = cur_pt.domain_frame or cur_f
                    MotionWS._drv_expr_result = state.bridge:eval_expression(MotionWS.expr_input or "", {
                        frame = dom_f, time = cur_f / math.max(1, fps), local_time = dom_f / math.max(1, fps),
                        period = dur_pf / math.max(1, fps), loop_t = (dom_f % dur_pf) / dur_pf,
                        base = cur_pt.base, seed = (state.nle and state.nle.project_seed) or 42,
                    })
                else
                    dispatch("motion.eval_expression", { expr = MotionWS.expr_input, base = cur_pt.base, period = dur_pf, fps = fps })
                    MotionWS._drv_expr_result = state.expr_result
                end
                if eb == "apply" then
                    local nc = make_or_clone_channel(sel, ch)
                    nc.driver = { kind = "expression", source = MotionWS.expr_input or "", period_frames = dur_pf }
                    local ok, err = commit_channel_cmd(sel, nc, dispatch, state)
                    if not ok and err then
                        MotionWS._drv_expr_result = { ok = false, error = err }
                    end
                end
            elseif eb == "revert" then
                MotionWS.expr_input = tostring(d.source or "base")
                MotionWS._drv_expr_result = nil
            end

            local er = MotionWS._drv_expr_result or state.expr_result
            if er then
                UI.set_color(er.ok and (UI.theme.accent or UI.theme.text) or UI.theme.danger)
                local txt = er.ok and string.format("OK @ frame %d: %.6f", cur_f, tonumber(er.value) or 0)
                    or ("Error: " .. tostring(er.error))
                local _, elines = f:getWrap(txt, sl_w)
                love.graphics.printf(txt, lx, ly, sl_w, "left")
                ly = ly + #elines * f:getHeight() + 4
            end

        elseif d.kind == "link_param" then
            if MotionWS._link_sync_sig ~= sig then
                MotionWS._link_sync_sig = sig
                MotionWS._link_param_input = tostring(d.source_param or "")
            end
            local lid_v, lid_c, h1 = int_slider_with_steppers("drv_lk_id", "Source Layer ID", d.source_layer_id or 0, 0, 10000, lx, ly, sl_w)
            ly = ly + h1
            if lid_c then local nc = make_or_clone_channel(sel, ch); nc.driver.source_layer_id = lid_v; commit_channel_cmd(sel, nc, dispatch, state) end

            UI.text_box("mot_link_param_box", MotionWS._link_param_input, "source_param path", lx, ly, sl_w - 58, 20, {
                on_change = function(v) MotionWS._link_param_input = v end,
            })
            if UI.button("drv_lk_apply", "Apply", lx + sl_w - 54, ly, 54, 20, { primary = true, font = f, align = "center" }) then
                local nc = make_or_clone_channel(sel, ch); nc.driver.source_param = MotionWS._link_param_input
                commit_channel_cmd(sel, nc, dispatch, state)
            end
            ly = ly + 24

            local sc_v, sc_c, h2 = param_slider("drv_lk_sc", "Scale", d.scale or 1.0, -10.0, 10.0, lx, ly, sl_w, { fmt = "%.3f", default = 1.0 })
            ly = ly + h2
            if sc_c then local nc = make_or_clone_channel(sel, ch); nc.driver.scale = sc_v; commit_channel_cmd(sel, nc, dispatch, state) end

            local off_v, off_c, h3 = param_slider("drv_lk_off", "Offset", d.offset or 0.0, -p_span, p_span, lx, ly, sl_w, { fmt = "%.3f", default = 0.0 })
            ly = ly + h3
            if off_c then local nc = make_or_clone_channel(sel, ch); nc.driver.offset = off_v; commit_channel_cmd(sel, nc, dispatch, state) end
        end
    end

    -- 5. F-Curve Modifier Stack Editor (ALL 8 kinds, full CRUD + reorder + shared restrict/influence)
    UI.dotted_hline(lx, ly + 2, col_w - 6)
    ly = ly + 7
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print("F-CURVE MODIFIERS (+ Add):", lx, ly)
    ly = ly + 15

    local add_items = {}
    for _, mk in ipairs(MODIFIER_KINDS) do
        add_items[#add_items + 1] = { id = mk.kind, label = mk.label }
    end
    local add_kind, add_h = wrap_chip_row("pdrv_addm", add_items, nil, lx, ly, col_w - 4, { h = 19, pad_x = 8 })
    ly = ly + add_h
    if add_kind then
        local def = make_default_modifier(add_kind, period_f, p_min, p_max)
        if def then
            local nc = make_or_clone_channel(sel, ch)
            nc.modifiers[#nc.modifiers + 1] = def
            local new_idx = #nc.modifiers
            MotionWS._mod_expanded[sig .. ":" .. tostring(new_idx)] = true
            commit_channel_cmd(sel, nc, dispatch, state)
            return ly
        end
    end

    local mods = (ch and ch.modifiers) or {}
    MotionWS._active_mod_expr_map = {}
    local sl_w = math.max(100, col_w - 16)

    for i, m in ipairs(mods) do
        local mkey = sig .. ":" .. tostring(i)
        local exp = (MotionWS._mod_expanded[mkey] == true)
        local kind_name = MOD_TITLE[m.kind] or tostring(m.kind or "Modifier")
        local hdr_y = ly

        -- Modifier header bar
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", lx, ly, col_w - 6, 22)
        UI.dotted_rect(lx, ly, col_w - 6, 22)

        local ctrl_w = 96 -- ON(30) + ^(18) + v(18) + x(18) + gaps
        local title_w = math.max(50, (col_w - 6) - ctrl_w - 24)
        if UI.button("mod_exp_" .. i, exp and "v" or ">", lx + 2, ly + 2, 18, 18, { ghost = true, font = f, align = "center" }) then
            MotionWS._mod_expanded[mkey] = not exp
            exp = not exp
        end
        UI.set_color(m.enabled ~= false and UI.theme.text or UI.theme.text_muted)
        local tag = string.format("%d. %s (%.0f%%)", i, kind_name, (m.influence or 1.0) * 100)
        if m.restrict_start ~= nil or m.restrict_end ~= nil then tag = tag .. " [R]" end
        love.graphics.print(UI.truncate(f, tag, title_w), lx + 24, ly + 4)

        local rx_b = lx + (col_w - 6) - 92
        if UI.button("mod_en_" .. i, m.enabled ~= false and "ON" or "OFF", rx_b, ly + 2, 30, 18, { active = m.enabled ~= false, ghost = true, font = f, align = "center" }) then
            local nc = make_or_clone_channel(sel, ch)
            nc.modifiers[i].enabled = not (nc.modifiers[i].enabled ~= false)
            commit_channel_cmd(sel, nc, dispatch, state)
        end
        if UI.button("mod_up_" .. i, "^", rx_b + 32, ly + 2, 18, 18, { ghost = true, font = f, align = "center" }) and i > 1 then
            local nc = make_or_clone_channel(sel, ch)
            nc.modifiers[i], nc.modifiers[i - 1] = nc.modifiers[i - 1], nc.modifiers[i]
            local a_k, b_k = sig .. ":" .. tostring(i), sig .. ":" .. tostring(i - 1)
            MotionWS._mod_expanded[a_k], MotionWS._mod_expanded[b_k] = MotionWS._mod_expanded[b_k], MotionWS._mod_expanded[a_k]
            commit_channel_cmd(sel, nc, dispatch, state)
            break
        end
        if UI.button("mod_dn_" .. i, "v", rx_b + 52, ly + 2, 18, 18, { ghost = true, font = f, align = "center" }) and i < #mods then
            local nc = make_or_clone_channel(sel, ch)
            nc.modifiers[i], nc.modifiers[i + 1] = nc.modifiers[i + 1], nc.modifiers[i]
            local a_k, b_k = sig .. ":" .. tostring(i), sig .. ":" .. tostring(i + 1)
            MotionWS._mod_expanded[a_k], MotionWS._mod_expanded[b_k] = MotionWS._mod_expanded[b_k], MotionWS._mod_expanded[a_k]
            commit_channel_cmd(sel, nc, dispatch, state)
            break
        end
        if UI.button("mod_rm_" .. i, "×", rx_b + 72, ly + 2, 18, 18, { danger = true, font = f, align = "center" }) then
            local nc = make_or_clone_channel(sel, ch)
            table.remove(nc.modifiers, i)
            MotionWS._mod_expanded[mkey] = nil
            MotionWS._mod_expr_inputs[mkey] = nil
            MotionWS._mod_expr_results[mkey] = nil
            commit_channel_cmd(sel, nc, dispatch, state)
            break
        end
        ly = ly + 23

        -- Expanded modifier body
        if exp then
            local bx = lx + 6
            local bw = sl_w
            local body_y0 = ly

            -- Shared: Influence slider (0..1)
            local inf_v, inf_c, ih = UI.slider("mod_inf_" .. i, "Influence", finite_or(m.influence, 1.0), 0.0, 1.0, bx, ly, bw, { fmt = "%.2f", default = 1.0 })
            ly = ly + ih
            if inf_c then
                local nc = make_or_clone_channel(sel, ch)
                nc.modifiers[i].influence = inf_v
                commit_channel_cmd(sel, nc, dispatch, state)
            end

            -- Shared: Restrict Range toggle + restrict_start / restrict_end
            local has_res = (m.restrict_start ~= nil or m.restrict_end ~= nil)
            local res_c, rh = wrap_chip_row("mod_res_" .. i, {
                { id = "tog", label = has_res and "Restrict Frame Range: ON" or "Restrict Frame Range: OFF", active = has_res },
            }, nil, bx, ly, bw, { h = 18, pad_x = 8 })
            ly = ly + rh
            if res_c == "tog" then
                local nc = make_or_clone_channel(sel, ch)
                if has_res then
                    nc.modifiers[i].restrict_start = nil
                    nc.modifiers[i].restrict_end = nil
                else
                    nc.modifiers[i].restrict_start = work_in
                    nc.modifiers[i].restrict_end = work_in + period_f - 1
                end
                commit_channel_cmd(sel, nc, dispatch, state)
            end
            if has_res then
                local rs_v, rs_c, rsh = int_slider_with_steppers("mod_rs_" .. i, "Restrict Start", m.restrict_start or 0, 0, math.max(600, seq_total), bx, ly, bw)
                ly = ly + rsh
                if rs_c then
                    local nc = make_or_clone_channel(sel, ch)
                    nc.modifiers[i].restrict_start = rs_v
                    if nc.modifiers[i].restrict_end ~= nil and rs_v > nc.modifiers[i].restrict_end then
                        nc.modifiers[i].restrict_end = rs_v
                    end
                    commit_channel_cmd(sel, nc, dispatch, state)
                end
                local re_v, re_c, reh = int_slider_with_steppers("mod_re_" .. i, "Restrict End", m.restrict_end or (seq_total - 1), 0, math.max(600, seq_total), bx, ly, bw)
                ly = ly + reh
                if re_c then
                    local nc = make_or_clone_channel(sel, ch)
                    nc.modifiers[i].restrict_end = re_v
                    if nc.modifiers[i].restrict_start ~= nil and re_v < nc.modifiers[i].restrict_start then
                        nc.modifiers[i].restrict_start = re_v
                    end
                    commit_channel_cmd(sel, nc, dispatch, state)
                end
            end

            -- Kind-specific modifier parameters (100% matched to `FCurveModifierKind` in `animation.rs`)
            if m.kind == "generator" then
                local c0, c0c, h1 = param_slider("mgen_c0_" .. i, "c0 (const)", m.c0 or 0.0, -p_span, p_span, bx, ly, bw, { fmt = "%.3f", default = 0.0 })
                ly = ly + h1
                if c0c then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].c0 = c0; commit_channel_cmd(sel, nc, dispatch, state) end

                local c1, c1c, h2 = param_slider("mgen_c1_" .. i, "c1 (t)", m.c1 or 0.0, -p_span * 2.0, p_span * 2.0, bx, ly, bw, { fmt = "%.3f", default = 0.25 })
                ly = ly + h2
                if c1c then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].c1 = c1; commit_channel_cmd(sel, nc, dispatch, state) end

                local c2, c2c, h3 = param_slider("mgen_c2_" .. i, "c2 (t²)", m.c2 or 0.0, -p_span * 2.0, p_span * 2.0, bx, ly, bw, { fmt = "%.3f", default = 0.0 })
                ly = ly + h3
                if c2c then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].c2 = c2; commit_channel_cmd(sel, nc, dispatch, state) end

                local av, ac, h4 = UI.toggle("mgen_add_" .. i, "Additive", m.additive == true, bx, ly, bw)
                ly = ly + h4
                if ac then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].additive = av; commit_channel_cmd(sel, nc, dispatch, state) end

            elseif m.kind == "function" then
                local nw, wh = wrap_chip_row("mfn_w_" .. i, WAVE_OPTS, m.wave or "sine", bx, ly, bw, { h = 18, pad_x = 8 })
                ly = ly + wh
                if nw and nw ~= m.wave then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].wave = nw; commit_channel_cmd(sel, nc, dispatch, state) end

                local amp, ampc, h1 = param_slider("mfn_a_" .. i, "Amplitude", m.amplitude or 0.25, -p_span, p_span, bx, ly, bw, { fmt = "%.3f", default = 0.25 })
                ly = ly + h1
                if ampc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].amplitude = amp; commit_channel_cmd(sel, nc, dispatch, state) end

                local pf, pfc, h2 = int_slider_with_steppers("mfn_pf_" .. i, "Period Frames", m.period_frames or period_f, 2, math.max(600, seq_total), bx, ly, bw, "Work", period_f)
                ly = ly + h2
                if pfc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].period_frames = pf; commit_channel_cmd(sel, nc, dispatch, state) end

                local cyc, cycc, h3 = int_slider_with_steppers("mfn_cy_" .. i, "Cycles", m.cycles or 1, -16, 16, bx, ly, bw, "Flip", -(m.cycles or 1))
                ly = ly + h3
                if cycc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].cycles = cyc; commit_channel_cmd(sel, nc, dispatch, state) end

                local ph, phc, h4 = param_slider("mfn_ph_" .. i, "Phase Turns", m.phase_turns or 0.0, 0.0, 1.0, bx, ly, bw, { step = 0.005, fmt = "%.3f", default = 0.0 })
                ly = ly + h4
                if phc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].phase_turns = ph; commit_channel_cmd(sel, nc, dispatch, state) end

                local off, offc, h5 = param_slider("mfn_off_" .. i, "Offset", m.offset or 0.0, -p_span, p_span, bx, ly, bw, { fmt = "%.3f", default = 0.0 })
                ly = ly + h5
                if offc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].offset = off; commit_channel_cmd(sel, nc, dispatch, state) end

                local av, ac, h6 = UI.toggle("mfn_add_" .. i, "Additive", m.additive ~= false, bx, ly, bw)
                ly = ly + h6
                if ac then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].additive = av; commit_channel_cmd(sel, nc, dispatch, state) end

            elseif m.kind == "cycles" then
                UI.set_color(UI.theme.text_dim); love.graphics.print("Before Mode:", bx, ly); ly = ly + 14
                local bm, bmh = wrap_chip_row("mcyc_bm_" .. i, REPEAT_MODES, m.before_mode or "none", bx, ly, bw, { h = 18, pad_x = 8 })
                ly = ly + bmh
                if bm and bm ~= m.before_mode then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].before_mode = bm; commit_channel_cmd(sel, nc, dispatch, state) end

                local cb, cbc, h1 = int_slider_with_steppers("mcyc_cb_" .. i, "Before Count (0=Inf)", m.count_before or 0, 0, 32, bx, ly, bw, "Inf", 0)
                ly = ly + h1
                if cbc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].count_before = cb; commit_channel_cmd(sel, nc, dispatch, state) end

                UI.set_color(UI.theme.text_dim); love.graphics.print("After Mode:", bx, ly); ly = ly + 14
                local am, amh = wrap_chip_row("mcyc_am_" .. i, REPEAT_MODES, m.after_mode or "none", bx, ly, bw, { h = 18, pad_x = 8 })
                ly = ly + amh
                if am and am ~= m.after_mode then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].after_mode = am; commit_channel_cmd(sel, nc, dispatch, state) end

                local ca2, cac, h2 = int_slider_with_steppers("mcyc_ca_" .. i, "After Count (0=Inf)", m.count_after or 0, 0, 32, bx, ly, bw, "Inf", 0)
                ly = ly + h2
                if cac then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].count_after = ca2; commit_channel_cmd(sel, nc, dispatch, state) end

            elseif m.kind == "noise" then
                local sd, sdc, h1 = int_slider_with_steppers("mnoi_sd_" .. i, "Seed", m.seed or 42, 0, 9999, bx, ly, bw, "Rand", math.random(1, 9999))
                ly = ly + h1
                if sdc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].seed = sd; commit_channel_cmd(sel, nc, dispatch, state) end

                local sc, scc, h2 = param_slider("mnoi_sc_" .. i, "Scale (frames)", m.scale_frames or 12.0, 0.25, 120.0, bx, ly, bw, { fmt = "%.2f", default = 12.0 })
                ly = ly + h2
                if scc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].scale_frames = math.max(0.25, sc); commit_channel_cmd(sel, nc, dispatch, state) end

                local str, strc, h3 = param_slider("mnoi_st_" .. i, "Strength", m.strength or 0.2, -p_span, p_span, bx, ly, bw, { fmt = "%.3f", default = 0.2 })
                ly = ly + h3
                if strc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].strength = str; commit_channel_cmd(sel, nc, dispatch, state) end

                local off, offc, h4 = param_slider("mnoi_of_" .. i, "Offset", m.offset or 0.0, -p_span, p_span, bx, ly, bw, { fmt = "%.3f", default = 0.0 })
                ly = ly + h4
                if offc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].offset = off; commit_channel_cmd(sel, nc, dispatch, state) end

                local oct, octc, h5 = int_slider_with_steppers("mnoi_oc_" .. i, "Octaves", m.octaves or 3, 1, 8, bx, ly, bw)
                ly = ly + h5
                if octc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].octaves = oct; commit_channel_cmd(sel, nc, dispatch, state) end

                local per, perc, h6 = UI.toggle("mnoi_per_" .. i, "Periodic Seamless Loop", m.periodic == true, bx, ly, bw)
                ly = ly + h6
                if perc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].periodic = per; commit_channel_cmd(sel, nc, dispatch, state) end

                if m.periodic == true then
                    local pf, pfc, h7 = int_slider_with_steppers("mnoi_pf_" .. i, "Period Frames", m.period_frames or period_f, 2, math.max(600, seq_total), bx, ly, bw, "Work", period_f)
                    ly = ly + h7
                    if pfc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].period_frames = pf; commit_channel_cmd(sel, nc, dispatch, state) end
                end

                local av, ac, h8 = UI.toggle("mnoi_add_" .. i, "Additive", m.additive ~= false, bx, ly, bw)
                ly = ly + h8
                if ac then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].additive = av; commit_channel_cmd(sel, nc, dispatch, state) end

            elseif m.kind == "envelope" then
                local ref, refc, h1 = param_slider("menv_ref_" .. i, "Reference", m.reference or 0.0, p_min - p_span * 0.5, p_max + p_span * 0.5, bx, ly, bw, { fmt = "%.3f", default = 0.0 })
                ly = ly + h1
                if refc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].reference = ref; commit_channel_cmd(sel, nc, dispatch, state) end

                local mn, mnc, h2 = param_slider("menv_mn_" .. i, "Min Value", m.min_val ~= nil and m.min_val or -1.0, p_min - p_span * 0.5, p_max + p_span * 0.5, bx, ly, bw, { fmt = "%.3f", default = p_min })
                ly = ly + h2
                if mnc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].min_val = mn; commit_channel_cmd(sel, nc, dispatch, state) end

                local mx, mxc, h3 = param_slider("menv_mx_" .. i, "Max Value", m.max_val ~= nil and m.max_val or 1.0, p_min - p_span * 0.5, p_max + p_span * 0.5, bx, ly, bw, { fmt = "%.3f", default = p_max })
                ly = ly + h3
                if mxc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].max_val = mx; commit_channel_cmd(sel, nc, dispatch, state) end

            elseif m.kind == "limits" then
                local umn, umnc, h1 = UI.toggle("mlim_umn_" .. i, "Use Min Limit", m.use_min == true, bx, ly, bw)
                ly = ly + h1
                if umnc then
                    local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].use_min = umn
                    if umn and nc.modifiers[i].use_max and (nc.modifiers[i].min_val or 0) > (nc.modifiers[i].max_val or 1) then
                        nc.modifiers[i].max_val = nc.modifiers[i].min_val
                    end
                    commit_channel_cmd(sel, nc, dispatch, state)
                end
                if m.use_min == true then
                    local mn, mnc, h2 = param_slider("mlim_mn_" .. i, "Min Val", m.min_val or 0.0, p_min - p_span * 0.5, p_max + p_span * 0.5, bx, ly, bw, { fmt = "%.3f" })
                    ly = ly + h2
                    if mnc then
                        local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].min_val = mn
                        if nc.modifiers[i].use_max and mn > (nc.modifiers[i].max_val or mn) then nc.modifiers[i].max_val = mn end
                        commit_channel_cmd(sel, nc, dispatch, state)
                    end
                end

                local umx, umxc, h3 = UI.toggle("mlim_umx_" .. i, "Use Max Limit", m.use_max == true, bx, ly, bw)
                ly = ly + h3
                if umxc then
                    local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].use_max = umx
                    if umx and nc.modifiers[i].use_min and (nc.modifiers[i].max_val or 1) < (nc.modifiers[i].min_val or 0) then
                        nc.modifiers[i].min_val = nc.modifiers[i].max_val
                    end
                    commit_channel_cmd(sel, nc, dispatch, state)
                end
                if m.use_max == true then
                    local mx, mxc, h4 = param_slider("mlim_mx_" .. i, "Max Val", m.max_val ~= nil and m.max_val or 1.0, p_min - p_span * 0.5, p_max + p_span * 0.5, bx, ly, bw, { fmt = "%.3f" })
                    ly = ly + h4
                    if mxc then
                        local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].max_val = mx
                        if nc.modifiers[i].use_min and mx < (nc.modifiers[i].min_val or mx) then nc.modifiers[i].min_val = mx end
                        commit_channel_cmd(sel, nc, dispatch, state)
                    end
                end

            elseif m.kind == "stepped" then
                local stp, stpc, h1 = param_slider("mstp_sf_" .. i, "Step Frames", m.step_frames or 2.0, 0.5, 60.0, bx, ly, bw, { step = 0.5, fmt = "%.1f", default = 2.0 })
                ly = ly + h1
                if stpc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].step_frames = math.max(0.25, stp); commit_channel_cmd(sel, nc, dispatch, state) end

                local qc, qh = wrap_chip_row("mstp_q_" .. i, {
                    { id = "2", label = "On 2s", active = math.abs((m.step_frames or 2) - 2) < 0.01 },
                    { id = "3", label = "On 3s", active = math.abs((m.step_frames or 2) - 3) < 0.01 },
                    { id = "4", label = "On 4s", active = math.abs((m.step_frames or 2) - 4) < 0.01 },
                    { id = "6", label = "On 6s", active = math.abs((m.step_frames or 2) - 6) < 0.01 },
                }, nil, bx, ly, bw, { h = 18, pad_x = 8 })
                ly = ly + qh
                if qc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].step_frames = tonumber(qc); commit_channel_cmd(sel, nc, dispatch, state) end

                local off, offc, h2 = param_slider("mstp_of_" .. i, "Offset Frames", m.offset_frames or 0.0, -30.0, 30.0, bx, ly, bw, { step = 0.5, fmt = "%.1f", default = 0.0 })
                ly = ly + h2
                if offc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].offset_frames = off; commit_channel_cmd(sel, nc, dispatch, state) end

                local has_sr = (m.start_frame ~= nil or m.end_frame ~= nil)
                local sr_v, sr_c, h3 = UI.toggle("mstp_sr_" .. i, "Use Stepped Frame Window", has_sr, bx, ly, bw)
                ly = ly + h3
                if sr_c then
                    local nc = make_or_clone_channel(sel, ch)
                    if sr_v then nc.modifiers[i].start_frame = work_in; nc.modifiers[i].end_frame = work_in + period_f - 1
                    else nc.modifiers[i].start_frame = nil; nc.modifiers[i].end_frame = nil end
                    commit_channel_cmd(sel, nc, dispatch, state)
                end
                if has_sr then
                    local s0, s0c, hs0 = int_slider_with_steppers("mstp_s0_" .. i, "Start Frame", m.start_frame or 0, 0, math.max(600, seq_total), bx, ly, bw)
                    ly = ly + hs0
                    if s0c then
                        local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].start_frame = s0
                        if nc.modifiers[i].end_frame ~= nil and s0 > nc.modifiers[i].end_frame then nc.modifiers[i].end_frame = s0 end
                        commit_channel_cmd(sel, nc, dispatch, state)
                    end
                    local s1, s1c, hs1 = int_slider_with_steppers("mstp_s1_" .. i, "End Frame", m.end_frame or (seq_total - 1), 0, math.max(600, seq_total), bx, ly, bw)
                    ly = ly + hs1
                    if s1c then
                        local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].end_frame = s1
                        if nc.modifiers[i].start_frame ~= nil and s1 < nc.modifiers[i].start_frame then nc.modifiers[i].start_frame = s1 end
                        commit_channel_cmd(sel, nc, dispatch, state)
                    end
                end

            elseif m.kind == "expression" then
                if MotionWS._mod_expr_inputs[mkey] == nil then
                    MotionWS._mod_expr_inputs[mkey] = tostring(m.source or "base")
                end
                local box_id = "mot_mod_expr_" .. tostring(i)
                MotionWS._active_mod_expr_map[box_id] = mkey
                UI.text_box(box_id, MotionWS._mod_expr_inputs[mkey], "base + sin(loop_t * tau) * 0.25", bx, ly, bw, 22, {
                    on_change = function(v) MotionWS._mod_expr_inputs[mkey] = v end,
                })
                ly = ly + 25

                local pf, pfc, h1 = int_slider_with_steppers("mex_pf_" .. i, "Period Frames", m.period_frames or period_f, 2, math.max(600, seq_total), bx, ly, bw, "Work", period_f)
                ly = ly + h1
                if pfc then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].period_frames = pf; commit_channel_cmd(sel, nc, dispatch, state) end

                local av, ac, h2 = UI.toggle("mex_add_" .. i, "Additive", m.additive == true, bx, ly, bw)
                ly = ly + h2
                if ac then local nc = make_or_clone_channel(sel, ch); nc.modifiers[i].additive = av; commit_channel_cmd(sel, nc, dispatch, state) end

                local mb, mbh = wrap_chip_row("mex_b_" .. i, {
                    { id = "apply", label = "Apply & Test", primary = true },
                    { id = "revert", label = "Revert" },
                }, nil, bx, ly, bw, { h = 20, pad_x = 10 })
                ly = ly + mbh
                if mb == "apply" then
                    local dur_pf = math.max(1, m.period_frames or period_f)
                    if state and state.bridge and state.bridge.eval_expression then
                        local dom_f = cur_pt.domain_frame or cur_f
                        MotionWS._mod_expr_results[mkey] = state.bridge:eval_expression(MotionWS._mod_expr_inputs[mkey] or "", {
                            frame = dom_f, time = cur_f / math.max(1, fps), local_time = dom_f / math.max(1, fps),
                            period = dur_pf / math.max(1, fps), loop_t = (dom_f % dur_pf) / dur_pf,
                            base = cur_pt.evaluated, seed = (state.nle and state.nle.project_seed) or 42,
                        })
                    end
                    local nc = make_or_clone_channel(sel, ch)
                    nc.modifiers[i].source = MotionWS._mod_expr_inputs[mkey] or ""
                    local ok, err = commit_channel_cmd(sel, nc, dispatch, state)
                    if not ok and err then
                        MotionWS._mod_expr_results[mkey] = { ok = false, error = err }
                    end
                elseif mb == "revert" then
                    MotionWS._mod_expr_inputs[mkey] = tostring(m.source or "base")
                    MotionWS._mod_expr_results[mkey] = nil
                end

                local mer = MotionWS._mod_expr_results[mkey]
                if mer then
                    UI.set_color(mer.ok and (UI.theme.accent or UI.theme.text) or UI.theme.danger)
                    local mtxt = mer.ok and string.format("OK @ frame %d: %.6f", cur_f, tonumber(mer.value) or 0)
                        or ("Error: " .. tostring(mer.error))
                    local _, mlines = f:getWrap(mtxt, bw)
                    love.graphics.printf(mtxt, bx, ly, bw, "left")
                    ly = ly + #mlines * f:getHeight() + 4
                end
            end

            -- Subtle left accent rail for expanded modifier
            UI.set_color(UI.theme.border_dotted)
            love.graphics.rectangle("fill", lx + 1, body_y0, 2, math.max(4, ly - body_y0))
            ly = ly + 4
        end
    end

    return ly
end

-- ---------------------------------------------------------------------------
-- 4. Authoritative Compatible Recipes (FU-04, V1-003) & Honest Loop Validator (UX-32, V1-009)
-- ---------------------------------------------------------------------------
local function classify_loop_report(rep)
    local cert = tostring((rep and rep.certification) or ""):lower()
    local has_stateful = (rep and type(rep.stateful_layers) == "table" and #rep.stateful_layers > 0)
        or cert == "stateful" or cert == "stateful_unverified"
    local is_static = (rep and (rep.is_static == true or rep.has_motion == false))

    if has_stateful then
        return "STATEFUL (UNVERIFIED)", UI.theme.warn, UI.theme.warn_bg or UI.theme.danger_bg, false
    elseif is_static then
        return "STATIC (NO MOTION)", UI.theme.warn, UI.theme.warn_bg or UI.theme.danger_bg, false
    elseif cert == "exact_seamless" then
        return "EXACT SEAMLESS", UI.theme.accent or UI.theme.text, UI.theme.accent_bg or UI.theme.surface_hi, true
    elseif cert == "approximate_crossfade" or cert == "finite_history_wrapped" or cert == "approximate" then
        return "APPROXIMATE", UI.theme.warn, UI.theme.warn_bg or UI.theme.surface_hi, false
    else
        return "FAILED", UI.theme.danger, UI.theme.danger_bg or UI.theme.surface, false
    end
end

local function draw_recipes_and_validator_section(rx, ry, col_w, target, sel, fx, work_in, period_f, fps, state, dispatch, eligible_effects)
    local f = UI.fonts.xs
    love.graphics.setFont(f)

    -- FU-04: STRICT explicit recipe target — NEVER silently guess the first layer/effect!
    local recipe_ref = nil
    if MotionWS.pinned and MotionWS.pinned_ref then
        recipe_ref = MotionWS.pinned_ref
    elseif MotionWS.active_fx_ref then
        recipe_ref = MotionWS.active_fx_ref
    elseif sel and fx then
        recipe_ref = {
            comp_id = sel.comp_id, clip_id = sel.clip_id,
            scope = sel.scope, owner_id = sel.owner_id or 0,
            effect_id = sel.effect_id,
            owner_label = sel.owner_label or "",
            effect_name = sel.effect_name or (fx.name or fx.kind or "Effect"),
            is_source = (sel.is_source == true) or is_source_scope(sel.scope),
        }
    end
    local recipe_fx = recipe_ref and find_effect_by_ref(state, recipe_ref) or nil
    if not recipe_fx then recipe_ref = nil end

    -- Recipe cycle/direction quick controls
    local cyc_signed = MotionWS.loop_cycles * MotionWS.loop_dir
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(f, string.format("LOOP RECIPES (%df @ %.2ffps, cyc=%+d)", period_f, fps, cyc_signed), col_w - 4), rx, ry)
    ry = ry + 16

    local cyc_act, ch_cy = wrap_chip_row("rec_cyc", {
        { id = "dec", label = "Cyc -" },
        { id = "inc", label = "Cyc " .. tostring(MotionWS.loop_cycles) .. " +" },
        { id = "dir", label = MotionWS.loop_dir > 0 and "Dir: Fwd" or "Dir: Rev", active = (MotionWS.loop_dir < 0) },
    }, nil, rx, ry, col_w - 4, { h = 19, pad_x = 8 })
    ry = ry + ch_cy
    if cyc_act == "dec" then MotionWS.loop_cycles = math.max(1, MotionWS.loop_cycles - 1)
    elseif cyc_act == "inc" then MotionWS.loop_cycles = math.min(16, MotionWS.loop_cycles + 1)
    elseif cyc_act == "dir" then MotionWS.loop_dir = -MotionWS.loop_dir end
    cyc_signed = MotionWS.loop_cycles * MotionWS.loop_dir

    if not recipe_ref or not recipe_fx then
        -- Explicit effect selector list (ZERO implicit first-effect targeting!)
        UI.set_color(UI.theme.warn)
        love.graphics.print(UI.truncate(f, "RECIPE TARGET: None selected", col_w - 4), rx, ry)
        ry = ry + 16
        if eligible_effects and #eligible_effects > 0 then
            UI.set_color(UI.theme.text_dim)
            love.graphics.print(UI.truncate(f, "Select an effect to target recipes:", col_w - 4), rx, ry)
            ry = ry + 16
            for i, ef in ipairs(eligible_effects) do
                local lbl = format_fx_ref_label(ef)
                if UI.button("rec_pick_fx_" .. i, lbl, rx, ry, col_w - 4, 21, { ghost = true, font = f, align = "left", allow_truncate = true, tooltip = lbl }) then
                    local picked = clone_fx_ref(ef)
                    state.selected_fx_ref = picked
                    state.selected_fx_id = picked.effect_id
                    MotionWS.active_fx_ref = picked
                    MotionWS._last_synced_fx_key = fx_ref_key(picked)
                    if ef.fx and ef.fx.animated_channels and ef.fx.animated_channels[1] then
                        local ch0 = ef.fx.animated_channels[1]
                        state.selected_anim_prop = {
                            comp_id = picked.comp_id, clip_id = picked.clip_id,
                            scope = picked.scope, owner_id = picked.owner_id or 0,
                            owner_label = picked.owner_label, is_source = picked.is_source,
                            effect_id = picked.effect_id, effect_name = picked.effect_name,
                            path = ch0.path, label = ch0.path, keep_tab = true,
                        }
                    else
                        state.selected_anim_prop = nil
                    end
                end
                ry = ry + 24
            end
        else
            UI.set_color(UI.theme.text_muted)
            local hmsg = "No effects on this clip/source yet. Add an effect in the Inspector to view compatible seamless recipes."
            love.graphics.printf(hmsg, rx, ry, col_w - 6, "left")
            local _, hlines = f:getWrap(hmsg, math.max(40, col_w - 6))
            ry = ry + #hlines * f:getHeight() + 8
        end
    else
        -- Unmistakable explicit RECIPE TARGET banner directly above the Loop Recipes list
        local rt_txt = "RECIPE TARGET: " .. format_fx_ref_label(recipe_ref)
        UI.set_color(recipe_ref.is_source and (UI.theme.accent_bg or UI.theme.surface_hi) or UI.theme.surface_hi)
        love.graphics.rectangle("fill", rx, ry, col_w - 4, 20)
        UI.solid_rect_outline(rx, ry, col_w - 4, 20, recipe_ref.is_source and (UI.theme.accent or UI.theme.border_solid) or UI.theme.border_dotted)
        UI.set_color(recipe_ref.is_source and (UI.theme.accent or UI.theme.text) or UI.theme.text)
        love.graphics.print(UI.truncate(f, rt_txt, col_w - 14), rx + 5, ry + 3)
        ry = ry + 24

        local recipes = fetch_recipe_compat_cached(
            state, recipe_ref.comp_id, recipe_ref.clip_id,
            recipe_ref.scope, recipe_ref.owner_id or 0, recipe_ref.effect_id,
            period_f, cyc_signed
        )
        local compat_list, incompat_list = {}, {}
        if recipes then
            for _, r in ipairs(recipes) do
                if r.compatible then compat_list[#compat_list + 1] = r
                else incompat_list[#incompat_list + 1] = r end
            end
        end

        if #compat_list == 0 then
            UI.set_color(UI.theme.text_muted)
            local msg = "No built-in recipes apply to " .. tostring(recipe_fx.name or recipe_fx.kind) .. "."
            love.graphics.printf(msg, rx, ry, col_w - 6, "left")
            local _, ml = f:getWrap(msg, math.max(40, col_w - 6))
            ry = ry + #ml * f:getHeight() + 6
        else
            local cols = (col_w >= 320) and 2 or 1
            local bw = math.floor((col_w - (cols - 1) * 4 - 4) / cols)
            local btn_h = 34
            for idx, r in ipairs(compat_list) do
                local c = (idx - 1) % cols
                local row = math.floor((idx - 1) / cols)
                local bx2 = rx + c * (bw + 4)
                local by2 = ry + row * (btn_h + 4)
                local paths_str = (type(r.paths) == "table" and #r.paths > 0) and table.concat(r.paths, ", ") or ""
                if UI.in_rect(bx2, by2, bw, btn_h) then
                    UI.tooltip = tostring(r.name) .. (paths_str ~= "" and (" -> " .. paths_str) or "")
                end
                if UI.button("mot_mp_" .. tostring(r.id), "", bx2, by2, bw, btn_h, { font = f }) then
                    dispatch("anim.apply_recipe", {
                        comp_id = recipe_ref.comp_id,
                        clip_id = recipe_ref.clip_id,
                        scope = recipe_ref.scope,
                        owner_id = recipe_ref.owner_id or 0,
                        effect_id = recipe_ref.effect_id,
                        recipe_id = r.id,
                        period_frames = period_f,
                        cycles = cyc_signed,
                    })
                    MotionWS._eval_cache_rev = nil
                    MotionWS._curve_cache_rev = nil
                    MotionWS._props_cache_rev = nil
                end
                UI.set_color(UI.theme.text)
                love.graphics.print(UI.truncate(f, tostring(r.name), bw - 12), bx2 + 6, by2 + 3)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(f, paths_str ~= "" and ("-> " .. paths_str) or tostring(r.description or ""), bw - 12), bx2 + 6, by2 + 17)
            end
            ry = ry + math.ceil(#compat_list / cols) * (btn_h + 4) + 2
        end

        -- Collapsed / dimmed Incompatible (N) drawer showing exact Rust `reason`
        if #incompat_list > 0 then
            local pfx_inc = MotionWS.show_incompat_recipes and "[-] " or "[+] "
            local toggle_lbl = UI.fit_label(f, col_w - 14, pfx_inc .. "Incompatible (" .. tostring(#incompat_list) .. ")", pfx_inc .. "Incompat (" .. tostring(#incompat_list) .. ")")
            if UI.button("mot_inc_tog", toggle_lbl, rx, ry, col_w - 4, 20, { ghost = true, font = f, align = "left" }) then
                MotionWS.show_incompat_recipes = not MotionWS.show_incompat_recipes
            end
            ry = ry + 23
            if MotionWS.show_incompat_recipes then
                for _, r in ipairs(incompat_list) do
                    local line = tostring(r.name) .. " — " .. tostring(r.reason or "Incompatible with selected effect/algorithm")
                    local _, rlines = f:getWrap(line, math.max(50, col_w - 14))
                    local rh = #rlines * f:getHeight() + 6
                    UI.set_color(UI.theme.surface)
                    love.graphics.rectangle("fill", rx, ry, col_w - 4, rh)
                    UI.dotted_rect(rx, ry, col_w - 4, rh)
                    UI.set_color(UI.theme.text_muted)
                    love.graphics.printf(line, rx + 5, ry + 3, math.max(50, col_w - 14), "left")
                    ry = ry + rh + 3
                end
            end
        end
    end

    -- V1-009 / UX-32: Work-Area Range & Honest Loop Certification
    UI.dotted_hline(rx, ry + 3, col_w - 4)
    ry = ry + 9
    local req_dur_sec = period_f / math.max(1.0, fps)
    local last_inc = work_in + period_f - 1
    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(f, string.format("LOOP VALIDATOR [%d..%d]", work_in, last_inc), col_w - 4), rx, ry)
    ry = ry + 15
    UI.set_color(UI.theme.text_dim)
    local spec_line = string.format("Duration: %.2fs  |  %d frames @ %.2f fps  |  Export [%d..%d]",
        req_dur_sec, period_f, fps, work_in, last_inc)
    local _, slines = f:getWrap(spec_line, math.max(50, col_w - 6))
    love.graphics.printf(spec_line, rx, ry, math.max(50, col_w - 6), "left")
    ry = ry + #slines * f:getHeight() + 4

    local mode_clk, mh = wrap_chip_row("mot_val_mode", {
        { id = "fast",   label = "Fast 384p",    active = not MotionWS.validate_native },
        { id = "native", label = "Native Exact", active = MotionWS.validate_native },
    }, nil, rx, ry, col_w - 4, { h = 20, pad_x = 10 })
    ry = ry + mh
    if mode_clk == "fast" then MotionWS.validate_native = false
    elseif mode_clk == "native" then MotionWS.validate_native = true end

    local vbtn_full = string.format("Validate Loop [%d..%d] (%s)", work_in, last_inc, MotionWS.validate_native and "Native" or "384p")
    local vbtn_lbl = UI.fit_label(f, col_w - 12, vbtn_full, string.format("Validate [%d..%d]", work_in, last_inc), "Validate Loop")
    if UI.button("mot_val_btn", vbtn_lbl, rx, ry, col_w - 4, 24, { primary = true, font = f, align = "center", tooltip = vbtn_full }) then
        dispatch("motion.validate_loop", {
            start_frame = work_in,
            period_frames = period_f,
            fps = fps,
            full_resolution = MotionWS.validate_native,
        })
    end
    ry = ry + 28

    if state.loop_validation then
        local rep = state.loop_validation
        local status_lbl, status_fg, status_bg = classify_loop_report(rep)
        local r_start = math.floor(tonumber(rep.start_frame) or work_in)
        local r_period = math.max(2, math.floor(tonumber(rep.period_frames) or period_f))
        local r_end = math.floor(tonumber(rep.end_frame) or (r_start + r_period))
        local r_last = math.max(r_start, r_end - 1)
        local r_fps = tonumber(rep.fps) or fps
        local r_dur = tonumber(rep.actual_duration_sec) or (r_period / math.max(1.0, r_fps))

        local mode_str = (rep.resolution_mode == "native_exact") and "Native Exact" or "Preview 384p"
        if rep.validated_width and rep.validated_height then
            mode_str = string.format("%s (%dx%d)", mode_str, rep.validated_width, rep.validated_height)
        end
        local diff_pct = rep.diff_pct
        if diff_pct == nil then
            diff_pct = (tonumber(rep.endpoint_mae) or 0.0) / 255.0 * 100.0
        end
        local mid_pct = rep.midpoint_diff_pct
        if mid_pct == nil then
            local m_mae = math.max(tonumber(rep.step_0_to_1_mae) or 0.0, tonumber(rep.step_last_to_0_mae) or 0.0)
            mid_pct = m_mae / 255.0 * 100.0
        end
        local is_static = (rep.is_static == true) or (rep.has_motion == false)
        local has_stateful = (type(rep.stateful_layers) == "table" and #rep.stateful_layers > 0)

        -- Honest certification badge banner
        local badge_txt = string.format("STATUS: %s  [%d..%d]", status_lbl, r_start, r_last)
        local _, blines = f:getWrap(badge_txt, math.max(50, col_w - 14))
        local bh = math.max(22, #blines * f:getHeight() + 8)
        UI.set_color(status_bg)
        love.graphics.rectangle("fill", rx, ry, col_w - 4, bh)
        UI.solid_rect_outline(rx, ry, col_w - 4, bh, status_fg)
        UI.set_color(status_fg)
        love.graphics.printf(badge_txt, rx + 6, ry + 4, math.max(50, col_w - 14), "left")
        ry = ry + bh + 4

        UI.set_color(UI.theme.text_dim)
        local m0 = string.format("%.2fs  |  %d frames @ %.2f fps  |  Seam f[%d]==f[%d]",
            r_dur, r_period, r_fps, r_start, r_end)
        local _, m0l = f:getWrap(m0, math.max(50, col_w - 6))
        love.graphics.printf(m0, rx, ry, math.max(50, col_w - 6), "left")
        ry = ry + #m0l * f:getHeight() + 3

        local m1 = string.format("Mode: %s  |  Seam diff: %.3f%%  |  Motion: %.3f%%", mode_str, diff_pct, mid_pct)
        local _, m1l = f:getWrap(m1, math.max(50, col_w - 6))
        love.graphics.printf(m1, rx, ry, math.max(50, col_w - 6), "left")
        ry = ry + #m1l * f:getHeight() + 4

        if has_stateful then
            local smsg = "STATEFUL LAYERS (cannot certify exact loop): " .. table.concat(rep.stateful_layers, ", ")
            local _, sl = f:getWrap(smsg, math.max(50, col_w - 14))
            local sh = #sl * f:getHeight() + 6
            UI.set_color(UI.theme.warn_bg or UI.theme.danger_bg)
            love.graphics.rectangle("fill", rx, ry, col_w - 4, sh)
            UI.solid_rect_outline(rx, ry, col_w - 4, sh, UI.theme.warn)
            UI.set_color(UI.theme.warn)
            love.graphics.printf(smsg, rx + 5, ry + 3, math.max(50, col_w - 14), "left")
            ry = ry + sh + 4
        elseif is_static then
            local wmsg = "STATIC OUTPUT: No frame-to-frame motion detected across loop; cannot certify as seamless motion."
            local _, wl = f:getWrap(wmsg, math.max(50, col_w - 14))
            local wh = #wl * f:getHeight() + 6
            UI.set_color(UI.theme.warn_bg or UI.theme.danger_bg)
            love.graphics.rectangle("fill", rx, ry, col_w - 4, wh)
            UI.solid_rect_outline(rx, ry, col_w - 4, wh, UI.theme.warn)
            UI.set_color(UI.theme.warn)
            love.graphics.printf(wmsg, rx + 5, ry + 3, math.max(50, col_w - 14), "left")
            ry = ry + wh + 4
        end

        for _, note in ipairs(rep.notes or {}) do
            if note and note ~= "" then
                UI.set_color(UI.theme.text_muted)
                local _, nl = f:getWrap(tostring(note), math.max(50, col_w - 6))
                love.graphics.printf(tostring(note), rx, ry, math.max(50, col_w - 6), "left")
                ry = ry + #nl * f:getHeight() + 3
            end
        end
        ry = ry + 6
    end

    return ry
end

-- ---------------------------------------------------------------------------
-- 5. Drivers & Loop Dock View (2-Column when wide, stacked single-scroll when narrow)
-- ---------------------------------------------------------------------------
local function draw_drivers_view(x, y, w, h, target, state, dispatch, eligible_effects)
    local work_in, period_f, seq_total, fps, cur_f = active_work_range(state)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", x, y, w, h)

    local pad = 8
    local sb_pad = 8
    local sel, fx, ch = resolve_selected_prop(target, state, eligible_effects)
    local cur_pt = (sel and fx) and fetch_point_eval_cached(
        state, sel.comp_id, sel.clip_id, sel.scope, sel.owner_id, sel.effect_id,
        sel.path, cur_f, fx, sel.default or 0.0
    ) or nil

    local function draw_left_body(lx, ly, col_w)
        local f = UI.fonts.xs
        love.graphics.setFont(f)
        if not sel or not fx then
            UI.set_color(UI.theme.warn)
            love.graphics.print("NO PROPERTY SELECTED", lx, ly)
            ly = ly + 17
            UI.set_color(UI.theme.text_dim)
            local hint = "Click [+ Add Property…] above or [f] next to any Inspector slider to edit Time Domain, Drivers, F-Curve Modifiers, or Expressions."
            love.graphics.printf(hint, lx, ly, math.max(50, col_w - 6), "left")
            local _, hlines = f:getWrap(hint, math.max(50, col_w - 6))
            ly = ly + (#hlines * f:getHeight()) + 8

            local add_w = math.min(180, math.max(120, col_w - 8))
            if UI.button("pdrv_empty_add", "+ Add Property…", lx, ly, add_w, 22, { primary = true, font = f, align = "center" }) then
                Popovers.open_add_anim_prop({ x = lx, y = ly, w = add_w, h = 22 }, make_popover_effect_list(eligible_effects), state)
            end
            local active_afx = MotionWS.active_fx_ref and find_effect_by_ref(state, MotionWS.active_fx_ref) or nil
            if active_afx and glitch_has_procedural_event_tracks(active_afx) then
                local bake_w = math.min(170, math.max(120, col_w - add_w - 14))
                local bx_b = (lx + add_w + 6 + bake_w <= lx + col_w - 4) and (lx + add_w + 6) or lx
                local by_b = (bx_b == lx) and (ly + 26) or ly
                if UI.button("pdrv_empty_bake_ev", "Bake Events -> Keys", bx_b, by_b, bake_w, 22, { font = f, align = "center", tooltip = "Bake procedural AdvancedGlitch event tracks into editable keyframes" }) then
                    dispatch("glitch.bake_events", {
                        comp_id = MotionWS.active_fx_ref.comp_id,
                        clip_id = MotionWS.active_fx_ref.clip_id,
                        scope = MotionWS.active_fx_ref.scope,
                        owner_id = MotionWS.active_fx_ref.owner_id or 0,
                        effect_id = MotionWS.active_fx_ref.effect_id,
                        start_frame = work_in,
                        end_frame = work_in + period_f - 1,
                        bake_to_keys = true,
                    })
                    MotionWS._eval_cache_rev = nil
                    MotionWS._curve_cache_rev = nil
                    MotionWS._props_cache_rev = nil
                end
                ly = by_b + 28
            else
                ly = ly + 28
            end

            local restrict_ref = MotionWS.active_fx_ref
            local existing = collect_target_channels(target, state, eligible_effects, restrict_ref)
            if #existing > 0 then
                UI.set_color(UI.theme.accent or UI.theme.text)
                local ch_hdr = restrict_ref
                    and ("ACTIVE CHANNELS ON " .. format_fx_ref_label(restrict_ref) .. ":")
                    or "ACTIVE CHANNELS ON TARGET (click to edit):"
                love.graphics.print(UI.truncate(f, ch_hdr, col_w - 6), lx, ly)
                ly = ly + 17
                for i, c in ipairs(existing) do
                    local is_orp = (c.ch.orphan_reason ~= nil and c.ch.orphan_reason ~= "")
                    local lbl = (c.badge or scope_badge(c)) .. " " .. (is_orp and ("[ORPHAN] " .. c.label) or c.label)
                    if UI.button("pdrv_pick_" .. i, lbl, lx, ly, col_w - 8, 21, { ghost = true, danger = is_orp, font = f, align = "left", allow_truncate = true, tooltip = lbl }) then
                        dispatch("motion.select_property", {
                            comp_id = c.comp_id, clip_id = c.clip_id,
                            scope = c.scope, owner_id = c.owner_id or 0,
                            owner_label = c.owner_label, is_source = c.is_source,
                            effect_id = c.fx.id, effect_name = c.fx.name or c.fx.kind,
                            path = c.ch.path, label = c.ch.path, keep_tab = true,
                        })
                    end
                    ly = ly + 24
                end
            elseif active_afx and active_afx.kind == "AdvancedGlitch" then
                local gprops = build_glitch_animatable_props(active_afx)
                if #gprops > 0 then
                    UI.set_color(UI.theme.accent or UI.theme.text)
                    love.graphics.print(UI.truncate(f, "GLITCH PROPERTIES (click to animate/drive):", col_w - 6), lx, ly)
                    ly = ly + 17
                    local max_show = math.min(#gprops, 12)
                    for i = 1, max_show do
                        local pr = gprops[i]
                        local lbl = string.format("%s  (%s)", pr.label, pr.path)
                        if UI.button("pdrv_gpick_" .. i, lbl, lx, ly, col_w - 8, 21, { ghost = true, font = f, align = "left", allow_truncate = true, tooltip = lbl }) then
                            dispatch("motion.select_property", {
                                comp_id = restrict_ref.comp_id, clip_id = restrict_ref.clip_id,
                                scope = restrict_ref.scope, owner_id = restrict_ref.owner_id or 0,
                                owner_label = restrict_ref.owner_label, is_source = restrict_ref.is_source,
                                effect_id = restrict_ref.effect_id, effect_name = restrict_ref.effect_name,
                                path = pr.path, label = pr.label, min = pr.min, max = pr.max, default = pr.base, base = pr.base,
                                keep_tab = true,
                            })
                        end
                        ly = ly + 23
                    end
                end
            end
            return ly
        end
        return draw_driver_editor_section(lx, ly, col_w, sel, fx, ch, cur_pt, work_in, period_f, seq_total, fps, cur_f, state, dispatch)
    end

    if w >= 540 then
        local left_w = math.floor((w - pad * 3) * 0.58)
        local right_w = w - pad * 3 - left_w
        local lx, rx = x + pad, x + pad * 2 + left_w
        local pane_y, pane_h = y + 4, math.max(24, h - 8)

        -- Left scrollable column: Driver & F-Curve Modifiers
        local drv_max_prev = MotionWS._drv_max_scroll or 0
        register_scroll("mot_drv_scroll", lx, pane_y, left_w, pane_h, 20, function(dy)
            MotionWS.driver_scroll = math.max(0, math.min(MotionWS._drv_max_scroll or drv_max_prev, (MotionWS.driver_scroll or 0) - dy * 34))
            return true
        end)
        push_clip(lx, pane_y, math.max(40, left_w - sb_pad), pane_h)
        local ly0 = pane_y + 2 - (MotionWS.driver_scroll or 0)
        local ly_end = draw_left_body(lx, ly0, math.max(80, left_w - sb_pad))
        pop_clip()
        local drv_content_h = (ly_end - ly0) + 12
        MotionWS._drv_rect = { x = lx, y = pane_y, w = left_w, h = pane_h }
        MotionWS._drv_max_scroll = math.max(0, drv_content_h - pane_h)
        local ns_drv = draw_scrollbar("mot_drv_sb", lx, pane_y, left_w, pane_h, MotionWS.driver_scroll, drv_content_h)
        MotionWS.driver_scroll = math.max(0, math.min(MotionWS._drv_max_scroll, ns_drv))

        -- Right scrollable column: Compatible Recipes + Loop Validator
        UI.dotted_vline(rx - pad * 0.5, pane_y, pane_h)
        local rec_max_prev = MotionWS._rec_max_scroll or 0
        register_scroll("mot_rec_scroll", rx, pane_y, right_w, pane_h, 20, function(dy)
            MotionWS.recipe_scroll = math.max(0, math.min(MotionWS._rec_max_scroll or rec_max_prev, (MotionWS.recipe_scroll or 0) - dy * 34))
            return true
        end)
        push_clip(rx, pane_y, math.max(40, right_w - sb_pad), pane_h)
        local ry0 = pane_y + 2 - (MotionWS.recipe_scroll or 0)
        local ry_end = draw_recipes_and_validator_section(rx, ry0, math.max(80, right_w - sb_pad), target, sel, fx, work_in, period_f, fps, state, dispatch, eligible_effects)
        pop_clip()
        local rec_content_h = (ry_end - ry0) + 12
        MotionWS._rec_rect = { x = rx, y = pane_y, w = right_w, h = pane_h }
        MotionWS._rec_max_scroll = math.max(0, rec_content_h - pane_h)
        local ns_rec = draw_scrollbar("mot_rec_sb", rx, pane_y, right_w, pane_h, MotionWS.recipe_scroll, rec_content_h)
        MotionWS.recipe_scroll = math.max(0, math.min(MotionWS._rec_max_scroll, ns_rec))
    else
        -- Narrow dock (e.g. 1280x720 at 150%/200% UI scale): stack cleanly in one full-width scroll region (zero clipping!)
        local full_w = math.max(120, w - pad * 2)
        local lx = x + pad
        local pane_y, pane_h = y + 4, math.max(24, h - 8)
        register_scroll("mot_drv_scroll", lx, pane_y, full_w, pane_h, 20, function(dy)
            MotionWS.driver_scroll = math.max(0, math.min(MotionWS._drv_max_scroll or 0, (MotionWS.driver_scroll or 0) - dy * 34))
            return true
        end)
        push_clip(lx, pane_y, math.max(60, full_w - sb_pad), pane_h)
        local ly0 = pane_y + 2 - (MotionWS.driver_scroll or 0)
        local inner_w = math.max(80, full_w - sb_pad)
        local ly = draw_left_body(lx, ly0, inner_w)
        UI.dotted_hline(lx, ly + 4, inner_w - 4)
        ly = ly + 10
        local ly_end = draw_recipes_and_validator_section(lx, ly, inner_w, target, sel, fx, work_in, period_f, fps, state, dispatch, eligible_effects)
        pop_clip()
        local drv_content_h = (ly_end - ly0) + 12
        MotionWS._drv_rect = { x = lx, y = pane_y, w = full_w, h = pane_h }
        MotionWS._drv_max_scroll = math.max(0, drv_content_h - pane_h)
        local ns_drv = draw_scrollbar("mot_drv_sb", lx, pane_y, full_w, pane_h, MotionWS.driver_scroll, drv_content_h)
        MotionWS.driver_scroll = math.max(0, math.min(MotionWS._drv_max_scroll, ns_drv))
        MotionWS._rec_rect = nil
        MotionWS._rec_max_scroll = 0
    end
end

-- ---------------------------------------------------------------------------
-- Shared Animation Dock Context Bar (FU-02 [+ Add Property…], FU-06 [Pin]/[Pinned] + Reveal, UX-41 [Animated Only (U)])
-- ---------------------------------------------------------------------------
local function draw_dock_context_bar(x, y, w, mode, target, state, dispatch, eligible_effects)
    local f = UI.fonts.xs
    love.graphics.setFont(f)
    local pad = 8
    local bh = 20
    local cx = x + pad
    local cy = y + 3
    local max_r = x + w - pad

    local function place_w(bw)
        if cx > x + pad and (cx + bw) > max_r then
            cx = x + pad
            cy = cy + bh + 4
        end
        local ox, oy = cx, cy
        cx = cx + bw + 5
        return ox, oy
    end

    -- Measure exact wrapped row count BEFORE painting background so 1/2/3-row layouts never clip at 200% scale
    local add_lbl = "+ Add Property…"
    local add_w = f:getWidth(add_lbl) + 14
    local pin_lbl = MotionWS.pinned and "Pinned" or "Pin"
    local pin_w = f:getWidth(pin_lbl) + 14
    local ua_lbl = MotionWS.only_animated and "Animated Only (U): ON" or "Animated Only (U)"
    local ua_w = (mode == "keyframes") and (f:getWidth(ua_lbl) + 14) or 0
    local rev_lbl = "Reveal in Inspector"
    local rev_w = MotionWS.pinned and (f:getWidth(rev_lbl) + 14) or 0
    local status_txt = (MotionWS.pinned and MotionWS.pinned_ref)
        and ("PINNED: " .. format_fx_ref_label(MotionWS.pinned_ref))
        or (MotionWS.active_fx_ref and ("SYNCED: " .. format_fx_ref_label(MotionWS.active_fx_ref)) or "No effect selected")
    local min_status_w = math.min(220, f:getWidth(status_txt) + 14)

    local sim_x, sim_y = x + pad, y + 3
    local function sim_place(bw)
        if sim_x > x + pad and (sim_x + bw) > max_r then
            sim_x = x + pad
            sim_y = sim_y + bh + 4
        end
        sim_x = sim_x + bw + 5
    end
    sim_place(add_w)
    sim_place(pin_w)
    if ua_w > 0 then sim_place(ua_w) end
    if MotionWS.pinned and MotionWS.pinned_ref then
        local rem = max_r - sim_x
        local bw_est = math.min(f:getWidth(status_txt) + 12, math.max(100, rem - rev_w - 6))
        if sim_x > x + pad and (sim_x + bw_est + rev_w + 5) > max_r then
            sim_x = x + pad
            sim_y = sim_y + bh + 4
            bw_est = math.min(f:getWidth(status_txt) + 12, math.max(100, (max_r - sim_x) - rev_w - 6))
        end
        sim_x = sim_x + bw_est + 5
        sim_place(rev_w)
    else
        if (max_r - sim_x) < 80 then
            sim_x = x + pad
            sim_y = sim_y + bh + 4
        end
        sim_x = sim_x + min_status_w
    end
    local bar_h = (sim_y - y) + bh + 3

    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, bar_h)
    UI.dotted_hline(x, y + bar_h - 1, w)

    -- 1. [+ Add Property…] button (FU-02 / FU-T08 — works even with 0 existing channels!)
    local ax, ay = place_w(add_w)
    if UI.button("mot_add_prop_btn", add_lbl, ax, ay, add_w, bh, {
        primary = true, font = f, align = "center",
        tooltip = "Search & animate any eligible property on this clip or linked Source Artwork",
    }) then
        Popovers.open_add_anim_prop({ x = ax, y = ay, w = add_w, h = bh }, make_popover_effect_list(eligible_effects), state)
    end

    -- 2. [Pin] / [Pinned] toggle button (FU-06 / FU-T07)
    local can_pin = (MotionWS.pinned == true) or (MotionWS.active_fx_ref ~= nil) or (state.selected_anim_prop ~= nil)
    local px, py = place_w(pin_w)
    if UI.button("mot_pin_btn", pin_lbl, px, py, pin_w, bh, {
        active = MotionWS.pinned == true,
        ghost = not MotionWS.pinned,
        disabled = not can_pin,
        font = f, align = "center",
        tooltip = MotionWS.pinned
            and "Unpin Animation Dock so it follows Inspector selection again"
            or "Pin current effect so Inspector changes do not switch the Animation Dock",
    }) then
        if MotionWS.pinned then
            MotionWS.pinned = false
            MotionWS.pinned_ref = nil
            MotionWS._last_synced_fx_key = nil
        else
            local ref_to_pin = MotionWS.active_fx_ref
            if not ref_to_pin and state.selected_anim_prop then
                ref_to_pin = clone_fx_ref(state.selected_anim_prop)
            end
            if ref_to_pin then
                MotionWS.pinned = true
                MotionWS.pinned_ref = clone_fx_ref(ref_to_pin)
                MotionWS.active_fx_ref = MotionWS.pinned_ref
            end
        end
    end

    -- 3. [Animated Only (U)] toggle chip on Keyframes tab (UX-41)
    if mode == "keyframes" then
        local ux, uy = place_w(ua_w)
        if UI.button("mot_kf_only_anim", ua_lbl, ux, uy, ua_w, bh, {
            active = MotionWS.only_animated == true,
            ghost = not MotionWS.only_animated,
            font = f, align = "center",
            tooltip = "Toggle between showing only animated channels vs all eligible properties of the selected effect (Shortcut: U)",
        }) then
            MotionWS.only_animated = not MotionWS.only_animated
            MotionWS.keyframes_scroll = 0
        end
    end

    -- 4. Pinned amber/accent badge + [Reveal in Inspector] OR synced indicator
    if MotionWS.pinned and MotionWS.pinned_ref then
        local remain = max_r - cx
        local badge_w = math.min(f:getWidth(status_txt) + 12, math.max(100, remain - rev_w - 6))
        if cx > x + pad and (cx + badge_w + rev_w + 5) > max_r then
            cx = x + pad
            cy = cy + bh + 4
            badge_w = math.min(f:getWidth(status_txt) + 12, math.max(100, (max_r - cx) - rev_w - 6))
        end
        local bx, by = cx, cy
        cx = cx + badge_w + 5
        UI.set_color(UI.theme.warn_bg or UI.theme.accent_bg)
        love.graphics.rectangle("fill", bx, by, badge_w, bh)
        UI.solid_rect_outline(bx, by, badge_w, bh, UI.theme.warn)
        UI.set_color(UI.theme.warn)
        love.graphics.print(UI.truncate(f, status_txt, badge_w - 10), bx + 5, by + 3)

        local rvx, rvy = place_w(rev_w)
        if UI.button("mot_pin_reveal", rev_lbl, rvx, rvy, rev_w, bh, {
            ghost = true, font = f, align = "center",
            tooltip = "Select this pinned effect in the Inspector",
        }) then
            local rev_ref = clone_fx_ref(MotionWS.pinned_ref)
            state.selected_fx_ref = rev_ref
            state.selected_fx_id = rev_ref.effect_id
            dispatch("fx.reveal_in_inspector", rev_ref)
        end
    else
        local remain = max_r - cx
        if remain < 80 then
            cx = x + pad
            cy = cy + bh + 4
            remain = max_r - cx
        end
        if remain >= 60 then
            UI.set_color(MotionWS.active_fx_ref and (UI.theme.accent or UI.theme.text_dim) or UI.theme.text_muted)
            love.graphics.print(UI.truncate(f, status_txt, remain), cx, cy + 3)
        end
    end

    local actual_h = (cy - y) + bh + 3
    return math.max(bar_h, actual_h)
end

-- Embedded Dock Entrypoint inside Video Workspace (`mode`: "keyframes" | "curves" | "drivers")
function MotionWS.draw_dock(x, y, w, h, mode, target, state, dispatch)
    local eligible_effects = collect_eligible_effects(target, state)
    sync_animation_dock_target(target, state, eligible_effects)

    local bar_h = draw_dock_context_bar(x, y, w, mode, target, state, dispatch, eligible_effects)
    local body_y = y + bar_h
    local body_h = math.max(48, h - bar_h)

    if mode == "keyframes" then
        MotionWS._drv_rect = nil
        MotionWS._rec_rect = nil
        MotionWS._curves_tree_rect = nil
        draw_keyframes_view(x, body_y, w, body_h, target, state, dispatch, eligible_effects)
    elseif mode == "curves" then
        MotionWS._kf_rect = nil
        MotionWS._drv_rect = nil
        MotionWS._rec_rect = nil
        draw_curves_view(x, body_y, w, body_h, target, state, dispatch, eligible_effects)
    else
        MotionWS._kf_rect = nil
        MotionWS._curves_tree_rect = nil
        draw_drivers_view(x, body_y, w, body_h, target, state, dispatch, eligible_effects)
    end
end

-- Public shortcut helper (F9): apply "EaseInOut" to selected clip keyframe, or clip keyframe(s) at playhead.
function MotionWS.apply_easy_ease(state, dispatch)
    local clip = resolve_selected_video_clip(state)
    if not clip then return false end
    local _, _, _, _, cur_f = active_work_range(state)

    local sk = MotionWS._sel_clip_kf
    if sk and sk.clip_id == clip.id then
        local ktr, _, k, param = find_active_clip_kf(clip, cur_f, sk.param)
        if ktr and k then
            k.easing = "EaseInOut"
            MotionWS._sel_clip_kf = { clip_id = clip.id, param = param, frame = k.frame }
            MotionWS._sel_clip_param = { clip_id = clip.id, param = param }
            if dispatch then dispatch("nle.commit_live") end
            return true
        end
    end

    local sp = MotionWS._sel_clip_param
    if sp and sp.clip_id == clip.id then
        local ktr, _, k, param = find_active_clip_kf(clip, cur_f, sp.param)
        if ktr and k then
            k.easing = "EaseInOut"
            MotionWS._sel_clip_kf = { clip_id = clip.id, param = param, frame = k.frame }
            if dispatch then dispatch("nle.commit_live") end
            return true
        end
    end

    local applied = false
    if type(clip.keyframes) == "table" then
        for _, ktr in ipairs(clip.keyframes) do
            for _, k in ipairs(ktr.keyframes or {}) do
                if math.abs((k.frame or 0) - cur_f) < 0.5 then
                    k.easing = "EaseInOut"
                    applied = true
                end
            end
        end
    end
    if applied then
        if dispatch then dispatch("nle.commit_live") end
        return true
    end
    return false
end

-- Public shortcut helper: jump playhead to nearest previous (dir < 0) or next (dir > 0) keyframe across clip & active effect channels.
function MotionWS.jump_keyframe(state, dispatch, dir)
    if not state or not dir or dir == 0 then return nil end
    local _, _, total_f, _, cur_f = active_work_range(state)
    local frames = {}
    local seen = {}
    local function add_frame(f)
        if not is_finite(f) then return end
        local fi = math.max(0, math.min(total_f - 1, math.floor(f + 0.5)))
        if not seen[fi] then
            seen[fi] = true
            frames[#frames + 1] = fi
        end
    end

    local clip = resolve_selected_video_clip(state)
    if clip and type(clip.keyframes) == "table" then
        for _, ktr in ipairs(clip.keyframes) do
            for _, k in ipairs(ktr.keyframes or {}) do
                add_frame(k.frame or 0)
            end
        end
    end

    local visited_fx = {}
    local function collect_fx_frames(fx, ref, clip_start)
        if not fx or visited_fx[fx] then return end
        visited_fx[fx] = true
        for _, ch in ipairs(fx.animated_channels or {}) do
            local dom_offset = 0
            if ref then
                local pt = fetch_point_eval_cached(
                    state, ref.comp_id, ref.clip_id, ref.scope, ref.owner_id,
                    fx.id, ch.path, cur_f, fx, 0.0
                )
                dom_offset = cur_f - (pt.domain_frame or cur_f)
            elseif ch.domain == "clip_local" and clip_start then
                dom_offset = clip_start
            end
            for _, k in ipairs(ch.keys or {}) do
                add_frame((k.frame or 0) + dom_offset)
            end
        end
    end

    local refs = { MotionWS.active_fx_ref, state.selected_anim_prop }
    for _, ref in ipairs(refs) do
        if type(ref) == "table" and ref.effect_id then
            local fx = find_effect_by_ref(state, ref)
            collect_fx_frames(fx, ref, clip and clip.start_frame or 0)
        end
    end
    if clip and type(clip.effects) == "table" then
        for _, fx in ipairs(clip.effects) do
            collect_fx_frames(fx, nil, clip.start_frame or 0)
        end
    end

    if #frames == 0 then return nil end
    table.sort(frames)

    local target_frame = nil
    if dir < 0 then
        for i = #frames, 1, -1 do
            if frames[i] < cur_f then
                target_frame = frames[i]
                break
            end
        end
    else
        for i = 1, #frames do
            if frames[i] > cur_f then
                target_frame = frames[i]
                break
            end
        end
    end

    if target_frame ~= nil and dispatch then
        dispatch("playback.seek", target_frame)
    end
    return target_frame
end

function MotionWS.on_wheel(wy)
    if MotionWS._kf_rect and UI.in_rect(MotionWS._kf_rect.x, MotionWS._kf_rect.y, MotionWS._kf_rect.w, MotionWS._kf_rect.h) then
        MotionWS.keyframes_scroll = math.max(0, math.min(MotionWS._kf_max_scroll or 0, MotionWS.keyframes_scroll - wy * 34))
        return true
    end
    if MotionWS._curves_tree_rect and UI.in_rect(MotionWS._curves_tree_rect.x, MotionWS._curves_tree_rect.y, MotionWS._curves_tree_rect.w, MotionWS._curves_tree_rect.h) then
        MotionWS._curves_tree_scroll = math.max(0, math.min(MotionWS._curves_tree_max_scroll or 0, (MotionWS._curves_tree_scroll or 0) - wy * 28))
        return true
    end
    if MotionWS._drv_rect and UI.in_rect(MotionWS._drv_rect.x, MotionWS._drv_rect.y, MotionWS._drv_rect.w, MotionWS._drv_rect.h) then
        MotionWS.driver_scroll = math.max(0, math.min(MotionWS._drv_max_scroll or 0, MotionWS.driver_scroll - wy * 34))
        return true
    end
    if MotionWS._rec_rect and UI.in_rect(MotionWS._rec_rect.x, MotionWS._rec_rect.y, MotionWS._rec_rect.w, MotionWS._rec_rect.h) then
        MotionWS.recipe_scroll = math.max(0, math.min(MotionWS._rec_max_scroll or 0, MotionWS.recipe_scroll - wy * 34))
        return true
    end
    return false
end

-- UX-44: Real caret, selection, Home/End, Delete & clipboard editing via UI.text_edit_insert / UI.text_edit_key
function MotionWS.handle_text(t)
    local fid = UI.focused_input_id
    if not fid then return false end
    if fid == "mot_expr_box" then
        MotionWS.expr_input = text_insert(fid, MotionWS.expr_input or "", t)
        return true
    elseif fid == "mot_link_param_box" then
        MotionWS._link_param_input = text_insert(fid, MotionWS._link_param_input or "", t)
        return true
    elseif MotionWS._active_mod_expr_map and MotionWS._active_mod_expr_map[fid] then
        local mkey = MotionWS._active_mod_expr_map[fid]
        MotionWS._mod_expr_inputs[mkey] = text_insert(fid, MotionWS._mod_expr_inputs[mkey] or "", t)
        return true
    end
    return false
end

function MotionWS.handle_key(key)
    -- UX-31: Escape cancels active Curve / Clip keyframe drag cleanly without committing
    if key == "escape" and MotionWS._drag_clip_kf ~= nil then
        local d = MotionWS._drag_clip_kf
        if d.key_ref then
            d.key_ref.frame = d.orig_frame
            if d.orig_value ~= nil then d.key_ref.value = d.orig_value end
            if d.ktr then sort_clip_keyframes(d.ktr) end
            MotionWS._sel_clip_kf = { clip_id = d.clip_id, param = d.param, frame = d.orig_frame }
            if d.dispatch then d.dispatch("nle.commit_live") end
        end
        MotionWS._drag_clip_kf = nil
        return true
    end
    if key == "escape" and MotionWS._drag_key ~= nil then
        MotionWS._drag_key = nil
        return true
    end

    local fid = UI.focused_input_id
    if not fid then return false end
    if fid == "mot_expr_box" then
        local nxt, handled, submitted, cancelled = text_key(fid, MotionWS.expr_input or "", key)
        MotionWS.expr_input = nxt
        if submitted or cancelled then UI.focused_input_id = nil end
        return handled or true
    elseif fid == "mot_link_param_box" then
        local nxt, handled, submitted, cancelled = text_key(fid, MotionWS._link_param_input or "", key)
        MotionWS._link_param_input = nxt
        if submitted or cancelled then UI.focused_input_id = nil end
        return handled or true
    elseif MotionWS._active_mod_expr_map and MotionWS._active_mod_expr_map[fid] then
        local mkey = MotionWS._active_mod_expr_map[fid]
        local nxt, handled, submitted, cancelled = text_key(fid, MotionWS._mod_expr_inputs[mkey] or "", key)
        MotionWS._mod_expr_inputs[mkey] = nxt
        if submitted or cancelled then UI.focused_input_id = nil end
        return handled or true
    end
    return false
end

return MotionWS
