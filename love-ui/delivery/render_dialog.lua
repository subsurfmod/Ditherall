-- Unified Deliver / Export Screen + Live Snapshot Render Queue (UX-37, UX-38, UX-47, ST-11, DEL-01)
-- Opened ONLY by the single top-bar [Export...] button or File > Export (Ctrl+E).
-- Both Left Export Spec & Right Render Queue panes are independently scrollable (z=120) so nothing
-- clips at 1040x660 or 200% UI scale and 30+ render jobs remain fully reachable & inspectable.
local UI = require("lib.ui")
local Dialogs = require("lib.dialogs")

local Deliver = {}

Deliver.open = false
Deliver.mode = "image" -- "image" | "loop" | "video" | "precomp"
Deliver.img_fmt = "png" -- "png" | "jpeg" | "webp"
Deliver.img_quality = 92
Deliver.img_flatten = false
Deliver.img_bg = { 0, 0, 0 }
Deliver.loop_profile = "gif_loop" -- "gif_loop" | "webp_loop" | "web_h264" | "high444_h264" | "png_sequence"
Deliver.vid_profile = "web_h264"  -- "web_h264" | "high444_h264" | "pixel_perfect_master_ffv1" | "png_sequence" | "audio_wav_only"
Deliver.precomp_profile = "web_h264"
Deliver.precomp_selected = {} -- { [clip_id] = true }
Deliver.precomp_use_range = false
Deliver.precomp_start = 0
Deliver.precomp_end = 0
Deliver.precomp_fps = 0 -- 0 = Sequence FPS
Deliver.precomp_hw = "auto" -- "auto" | "cpu"
Deliver.precomp_keep_audio = false
Deliver._last_single_pc_id = nil
Deliver.crf = 18
Deliver.keep_audio = true
Deliver.use_work_area = false
Deliver.transparent_bg = false
Deliver.res_preset = "native" -- "native" | "4k" | "1440p" | "1080p" | "720p" | "480p" | "vert_1080" | "square_1080" | "half" | "double" | "custom"
Deliver.custom_w = 1920
Deliver.custom_h = 1080
Deliver.lock_aspect = true
Deliver.fit_mode = "fit"      -- "fit" | "fill" | "crop" | "stretch"
Deliver.sampling = "smooth"   -- "smooth" | "nearest"
Deliver.last_loop_report = nil
Deliver.last_vid_flash_report = nil
Deliver.last_export_msg = nil

-- Scroll & Queue inspection state (UX-37, UX-38)
Deliver.spec_scroll = 0
Deliver._spec_max_scroll = 0
Deliver.queue_scroll = 0
Deliver._queue_max_scroll = 0
Deliver.detail_scroll = 0
Deliver._detail_max_scroll = 0
Deliver.queue_filter = "all" -- "all" | "active" | "failed" | "done"
Deliver.selected_job_id = nil
Deliver._copied_until = 0

local ALPHA_PROFILES = {
    webm_vp9_alpha = true,
    prores_4444_alpha = true,
    ffv1_alpha_mkv = true,
    png_sequence = true,
    webp_loop = true,
    gif_loop = true,
}

local ALPHA_DEDICATED_PROFILES = {
    webm_vp9_alpha = true,
    prores_4444_alpha = true,
    ffv1_alpha_mkv = true,
}

local LOOP_PROFILES = {
    { value = "gif_loop",          label = "Animated GIF (Alpha)", ext = "gif" },
    { value = "webp_loop",         label = "Animated WebP (Alpha)",ext = "webp" },
    { value = "webm_vp9_alpha",    label = "WebM VP9 + Alpha",     ext = "webm" },
    { value = "prores_4444_alpha", label = "ProRes 4444 + Alpha",  ext = "mov" },
    { value = "ffv1_alpha_mkv",    label = "FFV1 Lossless + Alpha",ext = "mkv" },
    { value = "png_sequence",      label = "PNG Seq RGBA (0..N-1)",ext = "png" },
    { value = "web_h264",          label = "MP4 H.264 Loop",       ext = "mp4" },
    { value = "high444_h264",      label = "MP4 4:4:4 Sharp",      ext = "mp4" },
}

local VID_PROFILES = {
    { value = "web_h264",                  label = "Web H.264 (4:2:0)",     ext = "mp4" },
    { value = "high444_h264",              label = "Sharp Lines (4:4:4)",   ext = "mp4" },
    { value = "webm_vp9_alpha",            label = "WebM VP9 + Alpha",      ext = "webm" },
    { value = "prores_4444_alpha",         label = "ProRes 4444 + Alpha",   ext = "mov" },
    { value = "ffv1_alpha_mkv",            label = "FFV1 Lossless + Alpha", ext = "mkv" },
    { value = "pixel_perfect_master_ffv1", label = "FFV1 Lossless MKV",     ext = "mkv" },
    { value = "png_sequence",              label = "PNG Sequence RGBA",     ext = "png" },
    { value = "audio_wav_only",            label = "Audio Mixdown WAV",     ext = "wav" },
}

local PRECOMP_PROFILES = {
    { value = "web_h264",                  label = "Web H.264 (4:2:0)",     ext = "mp4" },
    { value = "high444_h264",              label = "Sharp Lines (4:4:4)",   ext = "mp4" },
    { value = "webm_vp9_alpha",            label = "WebM VP9 + Alpha",      ext = "webm" },
    { value = "prores_4444_alpha",         label = "ProRes 4444 + Alpha",   ext = "mov" },
    { value = "ffv1_alpha_mkv",            label = "FFV1 Lossless + Alpha", ext = "mkv" },
    { value = "pixel_perfect_master_ffv1", label = "FFV1 Lossless MKV",     ext = "mkv" },
    { value = "png_sequence",              label = "PNG Sequence RGBA",     ext = "png" },
    { value = "gif_loop",                  label = "Animated GIF (Alpha)",  ext = "gif" },
    { value = "webp_loop",                 label = "Animated WebP (Alpha)", ext = "webp" },
    { value = "audio_wav_only",            label = "Audio Mixdown WAV",     ext = "wav" },
}

local function precomp_clip_dur(c)
    local raw = math.max(1, (tonumber(c.out_frame) or 0) - (tonumber(c.in_frame) or 0))
    local spd = math.max(0.01, tonumber(c.speed) or 1.0)
    return math.max(1, math.floor(raw / spd + 0.5))
end

local function precomp_nested_stats(tracks)
    local max_end = 0
    local clip_count = 0
    local track_count = (type(tracks) == "table") and #tracks or 0
    for _, tr in ipairs(tracks or {}) do
        for _, c in ipairs(tr.clips or {}) do
            clip_count = clip_count + 1
            local e = (tonumber(c.timeline_start) or 0) + precomp_clip_dur(c)
            if e > max_end then max_end = e end
        end
    end
    return max_end, track_count, clip_count
end

local function collect_precomps(nle)
    local out = {}
    local function walk(tracks, prefix)
        for _, tr in ipairs(tracks or {}) do
            for _, c in ipairs(tr.clips or {}) do
                local is_pc = (c.clip_kind == "precomp") or (type(c.nested_tracks) == "table" and #c.nested_tracks > 0)
                if is_pc and c.id then
                    local max_end, tc, cc = precomp_nested_stats(c.nested_tracks)
                    local clip_span = math.max(0, (tonumber(c.out_frame) or 0) - (tonumber(c.in_frame) or 0))
                    local dur = math.max(1, max_end, clip_span)
                    local cname = (c.name and c.name ~= "") and tostring(c.name) or ("Pre-Comp #" .. tostring(c.id))
                    local path_lbl = prefix and (prefix .. " / " .. cname) or cname
                    out[#out + 1] = {
                        id = c.id,
                        name = cname,
                        path_label = path_lbl,
                        is_nested = (prefix ~= nil),
                        duration = dur,
                        track_count = tc,
                        clip_count = cc,
                        timeline_start = tonumber(c.timeline_start) or 0,
                    }
                    if type(c.nested_tracks) == "table" and #c.nested_tracks > 0 then
                        walk(c.nested_tracks, path_lbl)
                    end
                end
            end
        end
    end
    if nle and type(nle.tracks) == "table" then
        walk(nle.tracks, nil)
    end
    return out
end

local RES_PRESETS = {
    { value = "native",      label = "Native (Source Resolution)", sub = "1:1" },
    { value = "4k",          label = "4K Ultra HD",                sub = "3840x2160" },
    { value = "1440p",       label = "1440p Quad HD",              sub = "2560x1440" },
    { value = "1080p",       label = "1080p Full HD",              sub = "1920x1080" },
    { value = "720p",        label = "720p HD",                    sub = "1280x720" },
    { value = "480p",        label = "480p Standard",              sub = "854x480" },
    { value = "vert_1080",   label = "Vertical 9:16 (Reels/Shorts)", sub = "1080x1920" },
    { value = "square_1080", label = "Square 1:1 (Social)",        sub = "1080x1080" },
    { value = "half",        label = "Half Scale",                 sub = "50%" },
    { value = "double",      label = "Double Scale",               sub = "200%" },
    { value = "custom",      label = "Custom Width x Height…",     sub = "Manual" },
}

local FIT_MODES = {
    { value = "fit",     label = "Fit (Downscale / Upscale)", sub = "Keep full frame" },
    { value = "fill",    label = "Fill (Scale + Center Crop)", sub = "No black bars" },
    { value = "crop",    label = "Crop (1:1 Center Window)",  sub = "Zero scaling" },
    { value = "stretch", label = "Stretch to Target",         sub = "Exact WxH" },
}

local SAMPLING_MODES = {
    { value = "smooth",  label = "Smooth (Anti-Aliased)",     sub = "Area / Bilinear" },
    { value = "nearest", label = "Crisp Pixel (Nearest)",     sub = "Sharp dither" },
}

local function snap_dim(v, force_even)
    local n = math.max(16, math.min(7680, math.floor((tonumber(v) or 16) + 0.5)))
    if force_even then
        n = math.max(16, math.floor(n / 2) * 2)
    end
    return n
end

local function resolve_output_dims(src_w, src_h, force_even)
    local sw = math.max(16, math.floor(tonumber(src_w) or 1920))
    local sh = math.max(16, math.floor(tonumber(src_h) or 1080))
    local p = Deliver.res_preset or "native"
    local w, h = sw, sh
    if p == "4k" then w, h = 3840, 2160
    elseif p == "1440p" then w, h = 2560, 1440
    elseif p == "1080p" then w, h = 1920, 1080
    elseif p == "720p" then w, h = 1280, 720
    elseif p == "480p" then w, h = 854, 480
    elseif p == "vert_1080" then w, h = 1080, 1920
    elseif p == "square_1080" then w, h = 1080, 1080
    elseif p == "half" then w, h = sw * 0.5, sh * 0.5
    elseif p == "double" then w, h = sw * 2.0, sh * 2.0
    elseif p == "custom" then w, h = Deliver.custom_w or sw, Deliver.custom_h or sh
    end
    return snap_dim(w, force_even), snap_dim(h, force_even)
end

local function describe_scaling_action(src_w, src_h, out_w, out_h, fit_mode, sampling)
    if out_w == src_w and out_h == src_h then
        return "Native 1:1 (No Rescaling)"
    end
    local fm = fit_mode or "fit"
    local sm = (sampling == "nearest") and "Nearest" or "Smooth"
    if fm == "crop" then
        if out_w <= src_w and out_h <= src_h then
            return string.format("Center Crop 1:1 (from %dx%d)", src_w, src_h)
        end
        return string.format("Center Pad/Crop 1:1 (from %dx%d)", src_w, src_h)
    end
    local ratio = math.sqrt((out_w * out_h) / math.max(1, src_w * src_h))
    local dir = (ratio < 0.995) and "Downscale" or ((ratio > 1.005) and "Upscale" or "Reframe")
    local mode_lbl = (fm == "fill" and "Fill+Crop") or (fm == "stretch" and "Stretch") or "Fit"
    return string.format("%s %.2fx (%s · %s)", dir, ratio, mode_lbl, sm)
end

local function draw_resolution_controls(prefix, src_w, src_h, force_even, lx, ly, lw)
    local sw = math.max(16, math.floor(tonumber(src_w) or 1920))
    local sh = math.max(16, math.floor(tonumber(src_h) or 1080))
    local opts_dyn = {}
    for i, o in ipairs(RES_PRESETS) do
        if o.value == "native" then
            opts_dyn[i] = { value = "native", label = "Native (Source)", sub = string.format("%dx%d", sw, sh) }
        elseif o.value == "half" then
            opts_dyn[i] = { value = "half", label = "Half Scale (50%)", sub = string.format("%dx%d", snap_dim(sw * 0.5, force_even), snap_dim(sh * 0.5, force_even)) }
        elseif o.value == "double" then
            opts_dyn[i] = { value = "double", label = "Double Scale (200%)", sub = string.format("%dx%d", snap_dim(sw * 2.0, force_even), snap_dim(sh * 2.0, force_even)) }
        else
            opts_dyn[i] = o
        end
    end
    local v, ch, hh = UI.select_list(prefix .. "_res", string.format("Output Resolution (Source %dx%d)", sw, sh), opts_dyn, Deliver.res_preset, lx, ly, lw)
    if ch then
        Deliver.res_preset = v
        if v == "custom" then
            Deliver.custom_w = snap_dim(sw, force_even)
            Deliver.custom_h = snap_dim(sh, force_even)
        end
    end
    ly = ly + hh + 4

    if Deliver.res_preset == "custom" then
        local aspect = sw / math.max(1, sh)
        local la, lch, lhh = UI.toggle(prefix .. "_lock_ar", "Lock Source Aspect Ratio", Deliver.lock_aspect, lx, ly, lw)
        if lch then
            Deliver.lock_aspect = la
            if la then
                Deliver.custom_h = snap_dim((Deliver.custom_w or sw) / aspect, force_even)
            end
        end
        ly = ly + lhh + 4

        local cw, cw_ch, cw_h = UI.slider(prefix .. "_cw", "Width (px — click value to type)", Deliver.custom_w or sw, 64, 7680, lx, ly, lw, { int = true, default = sw, suffix = "px" })
        if cw_ch then
            Deliver.custom_w = snap_dim(cw, force_even)
            if Deliver.lock_aspect then
                Deliver.custom_h = snap_dim(Deliver.custom_w / aspect, force_even)
            end
        end
        ly = ly + cw_h + 4

        local chv, ch_ch, ch_h = UI.slider(prefix .. "_ch", "Height (px — click value to type)", Deliver.custom_h or sh, 64, 4320, lx, ly, lw, { int = true, default = sh, suffix = "px" })
        if ch_ch then
            Deliver.custom_h = snap_dim(chv, force_even)
            if Deliver.lock_aspect then
                Deliver.custom_w = snap_dim(Deliver.custom_h * aspect, force_even)
            end
        end
        ly = ly + ch_h + 6
    end

    local out_w, out_h = resolve_output_dims(sw, sh, force_even)
    if out_w ~= sw or out_h ~= sh then
        local fm, fch, fhh = UI.select_list(prefix .. "_fit", "Scaling / Cropping Mode", FIT_MODES, Deliver.fit_mode, lx, ly, lw)
        if fch then Deliver.fit_mode = fm end
        ly = ly + fhh + 4

        if Deliver.fit_mode ~= "crop" then
            local sm, sch, shh = UI.select_list(prefix .. "_samp", "Resample Filter", SAMPLING_MODES, Deliver.sampling, lx, ly, lw)
            if sch then Deliver.sampling = sm end
            ly = ly + shh + 4
        end
    end

    return ly, out_w, out_h, describe_scaling_action(sw, sh, out_w, out_h, Deliver.fit_mode, Deliver.sampling)
end

local PROFILE_CHROMA_NOTE = {
    png                       = "RGBA Lossless · Full alpha preserved (unless flattened)",
    webp                      = "WebP RGBA · Supports full straight alpha transparency",
    tiff                      = "TIFF RGBA Lossless · Full alpha channel preserved",
    jpeg                      = "YUV 4:2:0 Lossy · Flattened matte, no transparency",
    gif_loop                  = "PAL8 256-color palette · Supports transparent background",
    webp_loop                 = "YUVA 4:2:0 · High-color animated WebP with alpha",
    webm_vp9_alpha            = "VP9 yuva420p (.webm) · Web-ready transparent video + Opus audio",
    prores_4444_alpha         = "ProRes 4444 yuva444p10le (.mov) · 10-bit alpha broadcast master",
    ffv1_alpha_mkv            = "FFV1 BGRA (.mkv) · Bit-exact lossless RGBA archive with alpha",
    web_h264                  = "H.264 yuv420p (4:2:0) · Opaque (use WebM VP9/ProRes 4444 for alpha)",
    high444_h264              = "H.264 yuv444p (4:4:4) · Full chroma crisp lines (opaque)",
    pixel_perfect_master_ffv1 = "FFV1 BGR0 Bit-Exact Lossless · Zero chroma subsampling",
    png_sequence              = "PNG RGBA Sequence · Bit-exact lossless per frame with alpha",
    audio_wav_only            = "PCM S16LE 48 kHz Stereo · Lossless audio mixdown",
}

local function format_job_log(j)
    local lines = {
        "Job #" .. tostring(j.job_id or "?") .. " — " .. tostring(j.label or "Export"),
        "Status: " .. tostring(j.status or "unknown") .. " (Phase: " .. tostring(j.phase or "") .. ")",
        "Profile: " .. tostring(j.profile or "unknown"),
        "Output Path: " .. tostring(j.output_path or ""),
        string.format("Dimensions: %dx%d (%s/%s) @ %.2f fps · Range [%d..%d] · Elapsed %.2fs",
            tonumber(j.width) or 0, tonumber(j.height) or 0,
            tostring(j.fit_mode or "fit"), tostring(j.sampling or "smooth"),
            tonumber(j.fps) or 0,
            tonumber(j.start_frame) or 0, tonumber(j.end_frame) or 0, tonumber(j.elapsed_sec) or 0),
    }
    if j.verification then
        local v = j.verification
        lines[#lines + 1] = string.format(
            "Verification: %s | codec=%s | pix_fmt=%s | frames=%d | %dx%d | %.2fs | audio=%s",
            tostring(v.status or (v.verified and "verified" or "unverified")),
            tostring(v.codec or "?"),
            tostring(v.pix_fmt or "?"),
            tonumber(v.frame_count) or 0,
            tonumber(v.width) or 0,
            tonumber(v.height) or 0,
            tonumber(v.duration_sec) or 0,
            v.has_audio and "yes" or "no"
        )
        if v.notes and #v.notes > 0 then
            lines[#lines + 1] = "Notes: " .. table.concat(v.notes, "; ")
        end
    end
    if j.error and j.error ~= "" then
        lines[#lines + 1] = "Error: " .. tostring(j.error)
    end
    return table.concat(lines, "\n")
end

local function job_matches_filter(j, flt)
    if flt == "all" then return true end
    local st = tostring(j.status or ""):lower()
    if flt == "active" then return st == "queued" or st == "running" end
    if flt == "failed" then return st == "failed" or st == "cancelled" end
    if flt == "done" then return st == "done" end
    return true
end

function Deliver.show(state)
    Deliver.open = true
    Deliver.last_export_msg = nil
    Deliver.spec_scroll = 0
    Deliver.queue_scroll = 0
    Deliver.detail_scroll = 0
    local is_tr = (state.nle and state.nle.transparent_stage == true)
        or (state.nle and state.nle.image_doc and state.nle.image_doc.background_rgba and (state.nle.image_doc.background_rgba[4] or 0) == 0)
    Deliver.transparent_bg = (is_tr == true)
    if state.workspace_tab == "video" and state.nle and state.nle.tracks then
        local has_clips = false
        for _, tr in ipairs(state.nle.tracks) do
            if tr.clips and #tr.clips > 0 then has_clips = true; break end
        end
        if state.nle.loop_work_area then
            Deliver.mode = "loop"
        else
            Deliver.mode = has_clips and "video" or "image"
        end
    else
        Deliver.mode = "image"
    end
end

function Deliver.open_precomp(clip_id)
    Deliver.open = true
    Deliver.mode = "precomp"
    Deliver.last_export_msg = nil
    Deliver.spec_scroll = 0
    Deliver.queue_scroll = 0
    Deliver.detail_scroll = 0
    Deliver.precomp_selected = {}
    if clip_id and tonumber(clip_id) and tonumber(clip_id) > 0 then
        Deliver.precomp_selected[tonumber(clip_id)] = true
    end
    Deliver.precomp_use_range = false
    Deliver._last_single_pc_id = nil
end

function Deliver.close()
    Deliver.open = false
end

local function build_pipeline_summary(state, preserves_alpha)
    local gi = state and state.gpu_info or {}
    local st = state and state.status or {}
    local backend
    if gi.active_backend == "gpu" then
        local api = tostring(gi.active_api or "Vulkan")
        backend = "GPU " .. api
    else
        backend = "CPU Deterministic"
    end
    local precision = "8-bit RGBA"
    if st.src_is_hdr == true then
        precision = "Linear f32 HDR"
    elseif (tonumber(st.src_bit_depth) or 8) >= 16 then
        precision = "16-bit"
    else
        -- Check if an HDR-capable linear effect (ModulationStudio / SpectralPhosphor / ElectronicMaterial / Bloom) is active
        local nle = state and state.nle
        local has_hdr_fx = false
        local function scan_hdr(list)
            for _, fx in ipairs(list or {}) do
                if type(fx) == "table" and fx.enabled ~= false then
                    if fx.kind == "ModulationStudio" or fx.kind == "SpectralPhosphor" or fx.kind == "ElectronicMaterial" then
                        has_hdr_fx = true
                        return
                    end
                end
            end
        end
        if nle then
            scan_hdr(nle.effect_layers)
            scan_hdr(nle.image_effect_layers)
            if not has_hdr_fx and nle.image_doc then
                scan_hdr(nle.image_doc.master_fx)
                for _, l in ipairs(nle.image_doc.layers or {}) do
                    if not has_hdr_fx then scan_hdr(l.effects) end
                end
            end
        end
        if has_hdr_fx then
            precision = "Linear f32 HDR"
        end
    end
    local alpha_txt = preserves_alpha and "Straight RGBA Alpha" or "Flattened Opaque"
    return backend .. " · " .. precision .. " · " .. alpha_txt
end

local function draw_preflight_summary(x, y, w, info)
    local f = UI.fonts.xs
    love.graphics.setFont(f)
    local lh = f:getHeight() + 3

    local rows = {
        { k = "Source: ",   v = info.source,   col = UI.theme.text },
        { k = "Output: ",   v = info.output,   col = UI.theme.accent or UI.theme.text },
        { k = "Range: ",    v = info.range,    col = UI.theme.text },
        { k = "Frames: ",   v = info.frames,   col = UI.theme.text },
        { k = "Format: ",   v = info.chroma,   col = info.chroma_warn and UI.theme.warn or UI.theme.text_dim },
        { k = "Pipeline: ", v = info.pipeline, col = info.pipeline_col or UI.theme.accent or UI.theme.text_dim },
        { k = "Media: ",    v = info.media,    col = info.media_err and UI.theme.danger or UI.theme.accent },
        { k = "Loop Cert: ",v = info.loop,     col = info.loop_col or UI.theme.text_dim },
    }
    if info.flash and info.flash ~= "" then
        rows[#rows + 1] = { k = "Flash QA: ", v = info.flash, col = info.flash_col or UI.theme.text_dim }
    end

    local box_h = 24
    local measured = {}
    for _, r in ipairs(rows) do
        local line = r.k .. tostring(r.v or "")
        local _, wrapped = f:getWrap(line, math.max(60, w - 16))
        local rh = math.max(1, #wrapped) * lh
        measured[#measured + 1] = { text = line, col = r.col, h = rh }
        box_h = box_h + rh + 2
    end
    box_h = box_h + 6

    UI.set_color(UI.theme.surface)
    love.graphics.rectangle("fill", x, y, w, box_h)
    UI.solid_rect_outline(x, y, w, box_h, info.media_err and UI.theme.danger or UI.theme.border_dotted)

    UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print("PREFLIGHT SUMMARY", x + 8, y + 6)
    UI.dotted_hline(x + 6, y + 21, w - 12)

    local cy = y + 25
    for _, m in ipairs(measured) do
        UI.set_color(m.col)
        love.graphics.printf(m.text, x + 8, cy, math.max(60, w - 16), "left")
        cy = cy + m.h + 2
    end
    return box_h
end

function Deliver.draw(W, H, state, dispatch)
    if not Deliver.open then return false end

    -- Modal backdrop dim & scroll blocker (z = 110) so background workspace NEVER scrolls
    love.graphics.setColor(0, 0, 0, 0.62)
    love.graphics.rectangle("fill", 0, 0, W, H)
    UI.register_scroll_region("deliver_backdrop", 0, 0, W, H, 110, function() return true end)

    local mw = math.min(920, math.max(320, W - 28))
    local mh = math.min(620, math.max(260, H - 32))
    local mx = math.floor((W - mw) * 0.5)
    local my = math.floor((H - mh) * 0.5)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", mx, my, mw, mh)
    UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_solid)

    -- Header
    love.graphics.setFont(UI.fonts.md)
    UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.md, "DELIVER / EXPORT", math.max(0, mw - 128)), mx + 14, my + 11)
    if UI.button("del_close_x", "Close [Esc]", mx + mw - 108, my + 7, 96, 26, { font = UI.fonts.xs, align = "center" }) then
        Deliver.close()
        return true
    end
    UI.dotted_hline(mx, my + 40, mw)

    -- Mode selector tabs (wraps cleanly at 200% scale / narrow windows)
    local all_precomps = collect_precomps(state.nle)
    local pc_tab_lbl = (#all_precomps > 0)
        and string.format("Pre-Comps (%d)", #all_precomps)
        or "Pre-Comps"
    local mode_tabs = {
        { id = "image",   label = (mw < 690) and "Still Image" or "Image Still (PNG / WebP / TIFF)" },
        { id = "loop",    label = (mw < 690) and "Seamless Loop" or "Seamless Loop (0..N-1)" },
        { id = "video",   label = (mw < 690) and "Video Sequence" or "Video Sequence (Multi-Track)" },
        { id = "precomp", label = pc_tab_lbl },
    }
    local tx = mx + 14
    local ty = my + 47
    local tab_h = 26
    for _, tab in ipairs(mode_tabs) do
        local tw = math.min(mw - 28, UI.fonts.xs:getWidth(tab.label) + 18)
        if tx > mx + 14 and (tx + tw) > (mx + mw - 14) then
            tx = mx + 14
            ty = ty + tab_h + 4
        end
        if UI.button("del_mode_" .. tab.id, tab.label, tx, ty, tw, tab_h, { active = Deliver.mode == tab.id, font = UI.fonts.xs, align = "center" }) then
            Deliver.mode = tab.id
            Deliver.spec_scroll = 0
        end
        tx = tx + tw + 6
    end
    local body_top = ty + tab_h + 8
    UI.dotted_hline(mx, body_top, mw)

    local pane_y = body_top + 6
    local pane_h = math.max(100, (my + mh) - pane_y - 8)
    local left_w = math.floor(mw * 0.52)
    local right_w = mw - left_w - 2

    UI.dotted_vline(mx + left_w, body_top + 2, mh - (body_top - my) - 4)

    local st = state.status or {}
    local nle = state.nle or {}
    local comp_frames = st.active_comp_frames or 150
    local comp_fps = st.active_comp_fps or nle.fps or 30
    local seq_fps = st.nle_fps or nle.fps or 30
    local missing_n = tonumber(st.missing_media_count) or 0
    local rep = state.loop_validation or Deliver.last_loop_report

    -- =========================================================================
    -- LEFT PANE: Scrollable Export Spec + Explicit Preflight Summary (UX-38, UX-47)
    -- =========================================================================
    local lx_box = mx + 6
    local lw_box = math.max(120, left_w - 10)
    UI.register_scroll_region("deliver_spec", lx_box, pane_y, lw_box, pane_h, 120, function(dy)
        Deliver.spec_scroll = math.max(0, math.min(Deliver._spec_max_scroll or 0, (Deliver.spec_scroll or 0) - dy * 36))
        return true
    end)

    UI.push_clip(lx_box, pane_y, lw_box, pane_h)
    local lx = lx_box + 8
    local lw = math.max(96, lw_box - 22)
    local ly0 = pane_y + 4
    local ly = ly0 - (Deliver.spec_scroll or 0)

    local preflight = {
        source = "",
        output = "",
        range = "",
        frames = "",
        chroma = "",
        chroma_warn = false,
        media = (missing_n > 0) and (tostring(missing_n) .. " offline file(s) — Relink before export!") or "All media online (0 missing)",
        media_err = (missing_n > 0),
        loop = "N/A (Still/Sequence)",
        loop_col = UI.theme.text_muted,
    }

    if Deliver.mode == "image" then
        local v, ch, hh = UI.switcher("del_ifmt", "Still Image Format", {
            { value = "png",  label = "PNG (Alpha)" },
            { value = "webp", label = "WebP (Alpha)" },
            { value = "tiff", label = "TIFF (Alpha)" },
            { value = "jpeg", label = "JPEG (Matte)" },
        }, Deliver.img_fmt, lx, ly, lw)
        if ch then Deliver.img_fmt = v end
        ly = ly + hh + 6

        if Deliver.img_fmt == "jpeg" then
            local qv, qch, qhh = UI.slider("del_jq", "JPEG Quality", Deliver.img_quality, 40, 100, lx, ly, lw, { int = true, default = 92, suffix = "%" })
            if qch then Deliver.img_quality = math.floor(qv) end
            ly = ly + qhh + 6
        end
        if Deliver.img_fmt == "jpeg" or Deliver.img_fmt == "png" or Deliver.img_fmt == "webp" or Deliver.img_fmt == "tiff" then
            local fv, fch, fhh = UI.toggle("del_flat", "Flatten Transparency onto Matte BG", Deliver.img_flatten or Deliver.img_fmt == "jpeg", lx, ly, lw)
            if fch and Deliver.img_fmt ~= "jpeg" then Deliver.img_flatten = fv end
            ly = ly + fhh + 4
            if Deliver.img_flatten or Deliver.img_fmt == "jpeg" then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print("Matte BG:", lx, ly + 4)
                local sx = lx + 78
                for idx, bg in ipairs({ { 0, 0, 0 }, { 255, 255, 255 }, { 18, 20, 26 }, { 244, 238, 224 } }) do
                    local sel = (Deliver.img_bg[1] == bg[1] and Deliver.img_bg[2] == bg[2] and Deliver.img_bg[3] == bg[3])
                    if UI.color_swatch("del_bg_" .. idx, bg, sx, ly, 24, 22, sel) then
                        Deliver.img_bg = { bg[1], bg[2], bg[3] }
                    end
                    sx = sx + 30
                end
                ly = ly + 30
            end
        end

        local img_src_w = (nle.image_doc and nle.image_doc.canvas_width and nle.image_doc.canvas_width > 0 and nle.image_doc.canvas_width) or st.out_w or 1920
        local img_src_h = (nle.image_doc and nle.image_doc.canvas_height and nle.image_doc.canvas_height > 0 and nle.image_doc.canvas_height) or st.out_h or 1080
        local out_w, out_h, scale_desc
        ly, out_w, out_h, scale_desc = draw_resolution_controls("del_img", img_src_w, img_src_h, false, lx, ly, lw)

        preflight.source = string.format("Active Canvas (%dx%d · Guide layers excluded)", img_src_w, img_src_h)
        preflight.output = string.format("%dx%d · %s", out_w, out_h, scale_desc)
        preflight.range = string.format("Current Frame #%d", tonumber(st.current_frame) or 0)
        preflight.frames = "1 still frame"
        preflight.chroma = PROFILE_CHROMA_NOTE[Deliver.img_fmt] or Deliver.img_fmt:upper()
        preflight.chroma_warn = (Deliver.img_fmt == "jpeg")
        local img_alpha = not (Deliver.img_flatten or Deliver.img_fmt == "jpeg")
        preflight.pipeline = build_pipeline_summary(state, img_alpha)

        ly = ly + 4
        ly = ly + draw_preflight_summary(lx, ly, lw, preflight) + 10

        if UI.button("del_export_still", "Export Still Image…", lx, ly, lw, 32, { primary = true, font = UI.fonts.sm, align = "center" }) then
            dispatch("delivery.export_image", {
                format = Deliver.img_fmt,
                quality = Deliver.img_quality,
                flatten_alpha = Deliver.img_flatten or (Deliver.img_fmt == "jpeg"),
                flatten_bg = Deliver.img_bg,
                width = (Deliver.res_preset ~= "native") and out_w or 0,
                height = (Deliver.res_preset ~= "native") and out_h or 0,
                fit_mode = Deliver.fit_mode,
                sampling = Deliver.sampling,
            })
        end
        ly = ly + 40

        -- Vector SVG, Risograph Print Plates & 16-bit / Linear HDR Masters (SYN-036)
        UI.dotted_hline(lx, ly, lw); ly = ly + 8
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, "VECTOR SVG, PRINT PLATES & HDR MASTERS", math.max(0, lw)), lx, ly)
        ly = ly + 18

        Deliver.svg_mode = Deliver.svg_mode or "flow_engraving"
        local sv_m, sv_ch, sv_h = UI.select_list("del_svg_mode", "Vector SVG Mode", {
            { value = "composition_geometry", label = "Composition Geometry (Native .svg)" },
            { value = "flow_engraving",       label = "Flow-Field Engraving (.svg)" },
            { value = "contours",             label = "Topographic Contours (.svg)" },
            { value = "stipple",              label = "Weighted Stipple Dots (.svg)" },
            { value = "halftone",             label = "Halftone Dot Grid (.svg)" },
        }, Deliver.svg_mode, lx, ly, lw)
        if sv_ch then Deliver.svg_mode = sv_m end
        ly = ly + sv_h + 4

        local title_stem = ((state.status and state.status.title) or "ditherall"):gsub("[^%w%-%_]", "_")
        local stack_exp = (lw < 300)
        local half_bw = math.floor((lw - 6) * 0.5)
        local svg_w = stack_exp and lw or half_bw
        if UI.button("del_exp_svg", "Export SVG Vector…", lx, ly, svg_w, 26, { font = UI.fonts.xs, align = "center", tooltip = "Export physically dimensioned SVG with 300 PPI & crop marks" }) then
            if state.bridge and state.bridge.export_svg then
                local outp, dlg_err = Dialogs.save_file("Export SVG Vector", title_stem .. "_" .. tostring(Deliver.svg_mode) .. ".svg", "SVG Vector", "*.svg")
                if dlg_err then
                    dispatch("ui.notify_err", dlg_err)
                elseif outp then
                    local r = state.bridge:export_svg({ path = outp, mode = Deliver.svg_mode, ppi = 300, bleed_mm = 3.0, crop_marks = true })
                    if r and r.ok then
                        Deliver.last_master_note = string.format("SVG saved (%d prims) -> %s", (r.report and r.report.primitive_count) or 0, outp)
                        dispatch("ui.notify_ok", Deliver.last_master_note)
                    else
                        dispatch("ui.notify_err", "SVG export failed: " .. tostring(r and r.error or "unknown"))
                    end
                end
            end
        end
        if stack_exp then ly = ly + 30 end
        local riso_x = stack_exp and lx or (lx + half_bw + 6)
        local riso_w = stack_exp and lw or (lw - half_bw - 6)
        if UI.button("del_exp_riso", "Export Riso Plates…", riso_x, ly, riso_w, 26, { font = UI.fonts.xs, align = "center", tooltip = "Export separate grayscale Risograph ink plates + composite PNG" }) then
            if state.bridge and state.bridge.export_riso_plates then
                local outd, dlg_err = Dialogs.select_directory("Choose Directory for Riso Ink Plates")
                if dlg_err then
                    dispatch("ui.notify_err", dlg_err)
                elseif outd then
                    local r = state.bridge:export_riso_plates({ dir = outd, ink_set = "pink_blue_yellow", screen_px = 5.0 })
                    if r and r.ok then
                        Deliver.last_master_note = string.format("Exported %d Riso plates -> %s", #(r.files or {}), outd)
                        dispatch("ui.notify_ok", Deliver.last_master_note)
                    else
                        dispatch("ui.notify_err", "Riso export failed: " .. tostring(r and r.error or "unknown"))
                    end
                end
            end
        end
        ly = ly + 30
        local png16_w = stack_exp and lw or half_bw
        if UI.button("del_exp_png16", "Export 16-Bit PNG…", lx, ly, png16_w, 26, { font = UI.fonts.xs, align = "center", tooltip = "Export 16-bit RGBA print master" }) then
            if state.bridge and state.bridge.export_high_bitdepth then
                local outp, dlg_err = Dialogs.save_file("Export 16-Bit PNG Master", title_stem .. "_16bit.png", "16-Bit PNG", "*.png")
                if dlg_err then
                    dispatch("ui.notify_err", dlg_err)
                elseif outp then
                    local r = state.bridge:export_high_bitdepth({ path = outp, format = "png16" })
                    if r and r.ok then
                        local note_tag = (r.precision_preserved == true) and "16-bit precision preserved" or tostring(r.quantization_barrier or "8-bit stage active")
                        Deliver.last_master_note = "16-bit PNG (" .. note_tag .. ") -> " .. outp
                        dispatch("ui.notify_ok", Deliver.last_master_note)
                    else
                        dispatch("ui.notify_err", "16-bit export failed: " .. tostring(r and r.error or "unknown"))
                    end
                end
            end
        end
        if stack_exp then ly = ly + 30 end
        local hdr_x = stack_exp and lx or (lx + half_bw + 6)
        local hdr_w = stack_exp and lw or (lw - half_bw - 6)
        if UI.button("del_exp_hdr", "Export Linear HDR…", hdr_x, ly, hdr_w, 26, { font = UI.fonts.xs, align = "center", tooltip = "Export linear-light 32-bit RGBE Radiance .hdr file" }) then
            if state.bridge and state.bridge.export_high_bitdepth then
                local outp, dlg_err = Dialogs.save_file("Export Linear HDR", title_stem .. "_linear.hdr", "Radiance HDR", "*.hdr")
                if dlg_err then
                    dispatch("ui.notify_err", dlg_err)
                elseif outp then
                    local r = state.bridge:export_high_bitdepth({ path = outp, format = "hdr" })
                    if r and r.ok then
                        local note_tag = (r.precision_preserved == true) and "float HDR preserved" or tostring(r.quantization_barrier or "LDR 8-bit stage")
                        Deliver.last_master_note = "Linear HDR (" .. note_tag .. ") -> " .. outp
                        dispatch("ui.notify_ok", Deliver.last_master_note)
                    else
                        dispatch("ui.notify_err", "HDR export failed: " .. tostring(r and r.error or "unknown"))
                    end
                end
            end
        end
        ly = ly + 30
        if UI.button("del_exp_exr", "Export OpenEXR (.exr)…", lx, ly, lw, 26, { font = UI.fonts.xs, align = "center", tooltip = "Export scene-linear 32-bit float RGBA OpenEXR (.exr) master" }) then
            if state.bridge and state.bridge.export_high_bitdepth then
                local outp, dlg_err = Dialogs.save_file("Export OpenEXR Master", title_stem .. "_linear.exr", "OpenEXR", "*.exr")
                if dlg_err then
                    dispatch("ui.notify_err", dlg_err)
                elseif outp then
                    local r = state.bridge:export_high_bitdepth({ path = outp, format = "exr" })
                    if r and r.ok then
                        local note_tag = (r.precision_preserved == true) and "32-bit EXR float preserved" or tostring(r.quantization_barrier or "LDR 8-bit stage")
                        Deliver.last_master_note = "OpenEXR (" .. note_tag .. ") -> " .. outp
                        dispatch("ui.notify_ok", Deliver.last_master_note)
                    else
                        dispatch("ui.notify_err", "OpenEXR export failed: " .. tostring(r and r.error or "unknown"))
                    end
                end
            end
        end
        ly = ly + 32
        if Deliver.last_master_note then
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text_dim)
            love.graphics.print(UI.truncate(UI.fonts.xs, Deliver.last_master_note, lw), lx, ly)
            ly = ly + 18
        end
        if UI.button("del_sig_stats", "Inspect Signal & Quantization Diagnostics", lx, ly, lw, 24, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Compute mean luma, std-dev, Pearson r, RMSE, MAE, and unique palette count" }) then
            if state.bridge and state.bridge.get_signal_stats then
                local r = state.bridge:get_signal_stats()
                if r and r.ok and r.stats then
                    local pr = r.stats.pearson_valid and string.format("%.3f", r.stats.pearson_r or 0) or "N/A"
                    if r.quantization then
                        Deliver.last_master_note = string.format(
                            "μ=%.2f σ=%.2f r=%s · RMSE=%.3f · %d colors",
                            r.stats.mean_luma or 0, r.stats.std_dev or 0, pr, r.quantization.rmse or 0, r.quantization.unique_colors or 0
                        )
                    else
                        Deliver.last_master_note = string.format(
                            "μ=%.2f σ=%.2f r=%s (no source comparison)",
                            r.stats.mean_luma or 0, r.stats.std_dev or 0, pr
                        )
                    end
                    dispatch("ui.notify_ok", Deliver.last_master_note)
                end
            end
        end
        ly = ly + 30

    elseif Deliver.mode == "loop" then
        local v, ch, hh = UI.select_list("del_lprof", "Loop Delivery Format", LOOP_PROFILES, Deliver.loop_profile, lx, ly, lw)
        if ch then
            Deliver.loop_profile = v
            if ALPHA_DEDICATED_PROFILES[v] then Deliver.transparent_bg = true end
        end
        ly = ly + hh + 6

        local l_can_alpha = ALPHA_PROFILES[Deliver.loop_profile] == true
        local l_alpha_val = ALPHA_DEDICATED_PROFILES[Deliver.loop_profile] or (Deliver.transparent_bg and l_can_alpha)
        local ltv, ltch, lth = UI.toggle("del_lalpha", "Transparent Background (Preserve Alpha)", l_alpha_val, lx, ly, lw)
        if ltch then
            Deliver.transparent_bg = ltv
            if ltv and not l_can_alpha then
                Deliver.loop_profile = "webm_vp9_alpha"
            end
        end
        ly = ly + lth + 4

        local cv, cch, chh = UI.slider("del_lcrf", "Quality (CRF — lower is sharper)", Deliver.crf, 8, 32, lx, ly, lw, { int = true, default = 18 })
        if cch then Deliver.crf = math.floor(cv) end
        ly = ly + chh + 6

        local loop_src_w = (nle.image_doc and nle.image_doc.canvas_width and nle.image_doc.canvas_width > 0 and nle.image_doc.canvas_width) or nle.width or st.out_w or 1920
        local loop_src_h = (nle.image_doc and nle.image_doc.canvas_height and nle.image_doc.canvas_height > 0 and nle.image_doc.canvas_height) or nle.height or st.out_h or 1080
        local out_w, out_h, scale_desc
        ly, out_w, out_h, scale_desc = draw_resolution_controls("del_loop", loop_src_w, loop_src_h, true, lx, ly, lw)

        local half_lw = math.floor((lw - 6) * 0.5)
        if UI.button("del_val_loop", "Certify Loop Seam", lx, ly, half_lw, 26, { font = UI.fonts.xs, align = "center", tooltip = "Compare frame 0 vs period frame for honest seamless loop certification" }) then
            dispatch("motion.validate_loop")
            if state.bridge and state.bridge.certify_loop then
                local r = state.bridge:certify_loop(comp_frames)
                if r and r.ok and r.report then
                    Deliver.last_qa_note = "LOOP: " .. tostring(r.report.note or r.report.status)
                end
            end
        end
        if UI.button("del_chk_flash", "Check Flash Safety", lx + half_lw + 6, ly, lw - half_lw - 6, 26, { font = UI.fonts.xs, align = "center", tooltip = "Analyze full loop duration for WCAG 2.3.1 / ITU-R BT.1702 luminance flashes (<= 3 flashes/s)" }) then
            if state.bridge and state.bridge.analyze_flash then
                local r = state.bridge:analyze_flash(comp_frames)
                if r and r.ok and r.report then
                    Deliver.last_qa_note = tostring(r.report.note)
                    if r.report.safe then
                        dispatch("ui.notify_ok", Deliver.last_qa_note)
                    else
                        dispatch("ui.notify_err", Deliver.last_qa_note)
                    end
                end
            end
        end
        ly = ly + 32
        if Deliver.last_qa_note then
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text_dim)
            love.graphics.print(UI.truncate(UI.fonts.xs, Deliver.last_qa_note, lw), lx, ly)
            ly = ly + 18
        end

        local loop_cert = "Not validated yet (click Validate above)"
        local loop_col = UI.theme.warn
        if rep then
            local ok_seam = (rep.certification == "exact_seamless")
            loop_cert = tostring(rep.certification or "unknown"):upper()
            if rep.notes and rep.notes[1] and rep.notes[1] ~= "" then
                loop_cert = loop_cert .. " · " .. tostring(rep.notes[1])
            end
            loop_col = ok_seam and UI.theme.accent or UI.theme.warn
        end

        local work_in = nle.work_in or 0
        local work_out = nle.work_out or 0
        local use_wa = (work_out > work_in)
        local sf = use_wa and work_in or 0
        local ef = use_wa and work_out or comp_frames
        local est_f = math.max(1, ef - sf)

        preflight.source = string.format("Seamless Loop (%dx%d @ %.2f fps)", loop_src_w, loop_src_h, comp_fps)
        preflight.output = string.format("%dx%d · %s", out_w, out_h, scale_desc)
        preflight.range = string.format("[%d .. %d) (%.2fs)", sf, ef, est_f / math.max(1, comp_fps))
        preflight.frames = string.format("%d frames", est_f)
        preflight.chroma = PROFILE_CHROMA_NOTE[Deliver.loop_profile] or Deliver.loop_profile
        preflight.chroma_warn = (Deliver.loop_profile == "web_h264")
        local loop_alpha = ALPHA_DEDICATED_PROFILES[Deliver.loop_profile] or (Deliver.transparent_bg and ALPHA_PROFILES[Deliver.loop_profile] == true)
        preflight.pipeline = build_pipeline_summary(state, loop_alpha)
        preflight.loop = loop_cert
        preflight.loop_col = loop_col

        ly = ly + draw_preflight_summary(lx, ly, lw, preflight) + 10

        if UI.button("del_enqueue_loop", "Add Seamless Loop to Render Queue…", lx, ly, lw, 32, { primary = true, font = UI.fonts.sm, align = "center" }) then
            dispatch("delivery.enqueue_video", {
                source_mode = "loop",
                profile = Deliver.loop_profile,
                width = out_w,
                height = out_h,
                fit_mode = Deliver.fit_mode,
                sampling = Deliver.sampling,
                crf = Deliver.crf,
                start_frame = sf,
                end_frame = ef,
                fps = comp_fps,
                keep_audio = false,
                transparent_background = ALPHA_DEDICATED_PROFILES[Deliver.loop_profile] or (Deliver.transparent_bg and ALPHA_PROFILES[Deliver.loop_profile] == true),
            })
        end
        ly = ly + 38

    elseif Deliver.mode == "precomp" then
        -- Isolated Pre-Comp Single & Batch Export (ignores all outer tracks, outer Adj. layers & outer Master FX)
        if #all_precomps == 0 then
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text_dim)
            local empty_pc = "No Pre-Comps in this timeline yet.\n\nSelect one or more clips in the Video Timeline and press Ctrl+Shift+C (or right-click -> Precompose) to create an isolated Pre-Comp. Each Pre-Comp can then be rendered alone or batch-queued here."
            local _, el = UI.fonts.xs:getWrap(empty_pc, lw)
            love.graphics.printf(empty_pc, lx, ly + 6, lw, "left")
            ly = ly + math.max(60, #el * (UI.fonts.xs:getHeight() + 3) + 20)
        else
            -- Prune stale IDs and auto-select first Pre-Comp if nothing checked yet
            local valid_ids = {}
            local selected_list = {}
            for _, pc in ipairs(all_precomps) do
                valid_ids[pc.id] = true
            end
            for k in pairs(Deliver.precomp_selected) do
                if not valid_ids[k] then Deliver.precomp_selected[k] = nil end
            end
            for _, pc in ipairs(all_precomps) do
                if Deliver.precomp_selected[pc.id] then
                    selected_list[#selected_list + 1] = pc
                end
            end

            -- Header row with Select All / None quick buttons
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.accent or UI.theme.text)
            love.graphics.print(
                UI.truncate(UI.fonts.xs, string.format("SELECT PRE-COMPS (%d/%d)", #selected_list, #all_precomps), math.max(40, lw - 106)),
                lx, ly + 4
            )
            if UI.button("del_pc_all", "All", lx + lw - 96, ly, 44, 21, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Select all Pre-Comps for batch export" }) then
                for _, pc in ipairs(all_precomps) do Deliver.precomp_selected[pc.id] = true end
            end
            if UI.button("del_pc_none", "None", lx + lw - 48, ly, 48, 21, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Clear Pre-Comp selection" }) then
                Deliver.precomp_selected = {}
            end
            ly = ly + 25

            -- Pre-Comp checklist rows
            local row_h = 26
            for _, pc in ipairs(all_precomps) do
                local is_chk = (Deliver.precomp_selected[pc.id] == true)
                local dur_sec = pc.duration / math.max(1, seq_fps)
                local meta = string.format("%df (%.1fs) · %dT/%dC", pc.duration, dur_sec, pc.track_count, pc.clip_count)
                local lbl = (is_chk and "[x] " or "[ ] ") .. (pc.is_nested and pc.path_label or pc.name)
                local meta_w = UI.fonts.xs:getWidth(meta) + 12
                local hov = UI.in_rect(lx, ly, lw, row_h) and UI.active_id == nil and UI.press_id == nil
                UI.set_color(is_chk and (UI.theme.accent_bg or UI.theme.surface_active) or (hov and UI.theme.surface_hi or UI.theme.surface))
                love.graphics.rectangle("fill", lx, ly, lw, row_h)
                UI.solid_rect_outline(lx, ly, lw, row_h, is_chk and (UI.theme.accent or UI.theme.border_solid) or UI.theme.border_dotted)
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(is_chk and (UI.theme.accent or UI.theme.text) or UI.theme.text)
                love.graphics.print(UI.truncate(UI.fonts.xs, lbl, math.max(40, lw - meta_w - 10)), lx + 6, ly + 6)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(meta, lx + lw - meta_w + 4, ly + 6)
                if hov and UI.pressed then
                    if is_chk then
                        Deliver.precomp_selected[pc.id] = nil
                    else
                        Deliver.precomp_selected[pc.id] = true
                    end
                end
                ly = ly + row_h + 3
            end
            ly = ly + 5
            UI.dotted_hline(lx, ly, lw)
            ly = ly + 7

            -- Recompute selected_list after clicks above
            selected_list = {}
            for _, pc in ipairs(all_precomps) do
                if Deliver.precomp_selected[pc.id] then
                    selected_list[#selected_list + 1] = pc
                end
            end

            -- Full Export Controls for single or batch Pre-Comp render
            local pprof, pch, phh = UI.select_list("del_pc_prof", "Output Format / Profile", PRECOMP_PROFILES, Deliver.precomp_profile, lx, ly, lw)
            if pch then
                Deliver.precomp_profile = pprof
                if ALPHA_DEDICATED_PROFILES[pprof] then Deliver.transparent_bg = true end
            end
            ly = ly + phh + 6

            if Deliver.precomp_profile ~= "audio_wav_only" then
                local pc_can_alpha = ALPHA_PROFILES[Deliver.precomp_profile] == true
                local pc_alpha_val = ALPHA_DEDICATED_PROFILES[Deliver.precomp_profile] or (Deliver.transparent_bg and pc_can_alpha)
                local ptv, ptch, pth = UI.toggle("del_pc_alpha", "Transparent Background (Preserve Alpha)", pc_alpha_val, lx, ly, lw)
                if ptch then
                    Deliver.transparent_bg = ptv
                    if ptv and not pc_can_alpha then
                        Deliver.precomp_profile = "webm_vp9_alpha"
                    end
                end
                ly = ly + pth + 4
            end

            if Deliver.precomp_profile == "web_h264" or Deliver.precomp_profile == "high444_h264" or Deliver.precomp_profile == "webp_loop" or Deliver.precomp_profile == "webm_vp9_alpha" then
                local cv, cch, chh = UI.slider("del_pc_crf", "Encoder Quality (CRF — lower is sharper)", Deliver.crf, 8, 34, lx, ly, lw, { int = true, default = 18 })
                if cch then Deliver.crf = math.floor(cv) end
                ly = ly + chh + 6
            end

            local seq_src_w = nle.width or 1920
            local seq_src_h = nle.height or 1080
            local out_w, out_h, scale_desc = seq_src_w, seq_src_h, "Audio Only"
            local is_audio_only = (Deliver.precomp_profile == "audio_wav_only")
            if not is_audio_only then
                local force_even = (Deliver.precomp_profile == "web_h264" or Deliver.precomp_profile == "high444_h264")
                ly, out_w, out_h, scale_desc = draw_resolution_controls("del_pc", seq_src_w, seq_src_h, force_even, lx, ly, lw)
            end

            local fps_val, fps_ch, fps_h = UI.slider("del_pc_fps", "FPS Override (0 = Sequence FPS)", Deliver.precomp_fps or 0, 0, 120, lx, ly, lw, { int = true, default = 0, suffix = " fps" })
            if fps_ch then Deliver.precomp_fps = math.floor(fps_val) end
            ly = ly + fps_h + 5

            local eff_fps = ((Deliver.precomp_fps or 0) >= 1) and Deliver.precomp_fps or seq_fps

            if Deliver.precomp_profile == "web_h264" then
                local hwv, hwch, hwh = UI.switcher("del_pc_hw", "H.264 Encoder", {
                    { value = "auto", label = "Auto (GPU NVENC / CPU)" },
                    { value = "cpu",  label = "CPU Software (x264)" },
                }, Deliver.precomp_hw or "auto", lx, ly, lw)
                if hwch then Deliver.precomp_hw = hwv end
                ly = ly + hwh + 5
            end

            if Deliver.precomp_profile ~= "png_sequence" and Deliver.precomp_profile ~= "gif_loop" and Deliver.precomp_profile ~= "webp_loop" then
                local ka, kch, khh = UI.toggle("del_pc_ka", "Include Internal Clip Audio (outer timeline audio ignored)", Deliver.precomp_keep_audio or is_audio_only, lx, ly, lw)
                if kch and not is_audio_only then Deliver.precomp_keep_audio = ka end
                ly = ly + khh + 4
            end

            -- Per-Pre-Comp Frame Range (single mode) vs automatic full duration (batch mode)
            local single_pc = (#selected_list == 1) and selected_list[1] or nil
            local sf, ef = 0, single_pc and single_pc.duration or 0
            if single_pc then
                if Deliver._last_single_pc_id ~= single_pc.id then
                    Deliver._last_single_pc_id = single_pc.id
                    Deliver.precomp_start = 0
                    Deliver.precomp_end = single_pc.duration
                end
                local ur, urch, urh = UI.toggle("del_pc_rng", "Custom Local Frame Range", Deliver.precomp_use_range, lx, ly, lw)
                if urch then
                    Deliver.precomp_use_range = ur
                    if ur then
                        Deliver.precomp_start = math.max(0, math.min(Deliver.precomp_start or 0, math.max(0, single_pc.duration - 1)))
                        Deliver.precomp_end = math.max(Deliver.precomp_start + 1, math.min(Deliver.precomp_end or single_pc.duration, single_pc.duration))
                    end
                end
                ly = ly + urh + 4
                if Deliver.precomp_use_range then
                    local max_s = math.max(0, single_pc.duration - 1)
                    local s_v, s_ch, s_h = UI.slider("del_pc_sf", "Start Frame (Pre-Comp Local)", Deliver.precomp_start or 0, 0, max_s, lx, ly, lw, { int = true, default = 0 })
                    if s_ch then
                        Deliver.precomp_start = math.floor(s_v)
                        if (Deliver.precomp_end or single_pc.duration) <= Deliver.precomp_start then
                            Deliver.precomp_end = math.min(single_pc.duration, Deliver.precomp_start + 1)
                        end
                    end
                    ly = ly + s_h + 4
                    local e_v, e_ch, e_h = UI.slider("del_pc_ef", "End Frame (Exclusive)", Deliver.precomp_end or single_pc.duration, math.min(single_pc.duration, (Deliver.precomp_start or 0) + 1), single_pc.duration, lx, ly, lw, { int = true, default = single_pc.duration })
                    if e_ch then Deliver.precomp_end = math.floor(e_v) end
                    ly = ly + e_h + 6
                    sf = math.max(0, math.min(Deliver.precomp_start or 0, max_s))
                    ef = math.max(sf + 1, math.min(Deliver.precomp_end or single_pc.duration, single_pc.duration))
                else
                    sf = 0
                    ef = single_pc.duration
                end
            elseif #selected_list > 1 then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, "Batch mode renders each Pre-Comp's full local range [0..dur).", lw), lx, ly)
                ly = ly + 18
            end

            -- Preflight summary
            local total_sel_frames = 0
            if single_pc then
                total_sel_frames = math.max(1, ef - sf)
            else
                for _, pc in ipairs(selected_list) do
                    total_sel_frames = total_sel_frames + pc.duration
                end
            end

            if #selected_list == 0 then
                preflight.source = "No Pre-Comps selected"
                preflight.range = "—"
                preflight.frames = "0 frames"
            elseif single_pc then
                preflight.source = string.format("Isolated Pre-Comp '%s' (outer clips, Adj. layers & Master FX ignored)", single_pc.name)
                preflight.range = string.format("[%d .. %d) (%.2fs @ %.2f fps)", sf, ef, total_sel_frames / math.max(1, eff_fps), eff_fps)
                preflight.frames = string.format("%d frames", total_sel_frames)
            else
                preflight.source = string.format("%d Isolated Pre-Comps (outer clips, Adj. layers & Master FX ignored)", #selected_list)
                preflight.range = string.format("Each Pre-Comp full duration @ %.2f fps", eff_fps)
                preflight.frames = string.format("%d total frames across %d jobs", total_sel_frames, #selected_list)
            end
            preflight.output = is_audio_only
                and "48 kHz Stereo PCM WAV"
                or string.format("%dx%d · %s", out_w, out_h, scale_desc)
            preflight.chroma = PROFILE_CHROMA_NOTE[Deliver.precomp_profile] or Deliver.precomp_profile
            preflight.chroma_warn = (Deliver.precomp_profile == "web_h264")
            local pc_alpha = ALPHA_DEDICATED_PROFILES[Deliver.precomp_profile] or (Deliver.transparent_bg and ALPHA_PROFILES[Deliver.precomp_profile] == true)
            preflight.pipeline = build_pipeline_summary(state, pc_alpha)
            preflight.loop = "Isolated Pre-Comp (Self-Contained)"
            preflight.loop_col = UI.theme.accent

            ly = ly + draw_preflight_summary(lx, ly, lw, preflight) + 10

            local items_payload = {}
            for _, pc in ipairs(selected_list) do
                items_payload[#items_payload + 1] = {
                    id = pc.id,
                    name = pc.name,
                    start_frame = single_pc and sf or 0,
                    end_frame = single_pc and ef or pc.duration,
                }
            end

            local cta_lbl
            if #selected_list == 0 then
                cta_lbl = "Select Pre-Comp(s) Above to Queue"
            elseif single_pc then
                cta_lbl = "Add '" .. single_pc.name .. "' to Render Queue…"
            else
                cta_lbl = string.format("Batch Queue %d Pre-Comps to Folder…", #selected_list)
            end

            if UI.button("del_enqueue_pc", cta_lbl, lx, ly, lw, 32, {
                primary = (#selected_list > 0),
                disabled = (#selected_list == 0),
                font = UI.fonts.sm,
                align = "center",
                tooltip = (#selected_list > 1)
                    and "Choose one output folder and queue all checked Pre-Comps with these settings"
                    or "Choose output file and queue this isolated Pre-Comp with these settings (you can queue multiple Pre-Comps with different settings)",
            }) then
                dispatch("delivery.enqueue_precomps", {
                    items = items_payload,
                    batch = (#selected_list > 1),
                    profile = Deliver.precomp_profile,
                    width = (not is_audio_only) and out_w or 0,
                    height = (not is_audio_only) and out_h or 0,
                    fit_mode = Deliver.fit_mode,
                    sampling = Deliver.sampling,
                    crf = Deliver.crf,
                    fps = eff_fps,
                    keep_audio = Deliver.precomp_keep_audio or is_audio_only,
                    hardware_encoder = Deliver.precomp_hw or "auto",
                    transparent_background = ALPHA_DEDICATED_PROFILES[Deliver.precomp_profile] or (Deliver.transparent_bg and ALPHA_PROFILES[Deliver.precomp_profile] == true),
                })
            end
            ly = ly + 38
        end

    else -- "video"
        local v, ch, hh = UI.select_list("del_vprof", "Video Delivery Profile", VID_PROFILES, Deliver.vid_profile, lx, ly, lw)
        if ch then
            Deliver.vid_profile = v
            if ALPHA_DEDICATED_PROFILES[v] then Deliver.transparent_bg = true end
        end
        ly = ly + hh + 6

        if Deliver.vid_profile ~= "audio_wav_only" then
            local v_can_alpha = ALPHA_PROFILES[Deliver.vid_profile] == true
            local v_alpha_val = ALPHA_DEDICATED_PROFILES[Deliver.vid_profile] or (Deliver.transparent_bg and v_can_alpha)
            local vtv, vtch, vth = UI.toggle("del_valpha", "Transparent Background (Preserve Alpha)", v_alpha_val, lx, ly, lw)
            if vtch then
                Deliver.transparent_bg = vtv
                if vtv and not v_can_alpha then
                    Deliver.vid_profile = "webm_vp9_alpha"
                end
            end
            ly = ly + vth + 4
        end

        if Deliver.vid_profile == "web_h264" or Deliver.vid_profile == "high444_h264" or Deliver.vid_profile == "webm_vp9_alpha" then
            local cv, cch, chh = UI.slider("del_vcrf", "Encoder Quality (CRF)", Deliver.crf, 8, 34, lx, ly, lw, { int = true, default = 18 })
            if cch then Deliver.crf = math.floor(cv) end
            ly = ly + chh + 6
        end

        local seq_src_w = nle.width or 1920
        local seq_src_h = nle.height or 1080
        local out_w, out_h, scale_desc = seq_src_w, seq_src_h, "Audio Only"
        if Deliver.vid_profile ~= "audio_wav_only" then
            ly, out_w, out_h, scale_desc = draw_resolution_controls("del_vid", seq_src_w, seq_src_h, true, lx, ly, lw)
        end

        local ka, kch, khh = UI.toggle("del_ka", "Include Mixed 48 kHz Stereo Audio", Deliver.keep_audio, lx, ly, lw)
        if kch then Deliver.keep_audio = ka end
        ly = ly + khh + 2
        local wa, wch, whh = UI.toggle("del_wa", "Render Work Area (In / Out) Only", Deliver.use_work_area, lx, ly, lw)
        if wch then Deliver.use_work_area = wa end
        ly = ly + whh + 6

        local total_f = math.max(1, st.nle_total_frames or 150)
        local valid_wa = Deliver.use_work_area and nle.work_out and nle.work_in and (nle.work_out > nle.work_in)
        local sf = valid_wa and nle.work_in or 0
        local ef = valid_wa and nle.work_out or total_f
        local est_f = math.max(1, ef - sf)

        -- Full-duration Photosensitivity / Flash Safety check for Video delivery (§17.4, GLT-066)
        if UI.button("del_vid_chk_flash", "Check Flash Safety", lx, ly, lw, 26, {
            font = UI.fonts.xs,
            align = "center",
            tooltip = string.format("Analyze video export range (%d frames @ %.2f fps) for WCAG 2.3.1 / ITU-R BT.1702 luminance flashes (<= 3 flashes/s)", est_f, seq_fps),
        }) then
            if state.bridge and state.bridge.analyze_flash then
                local r = state.bridge:analyze_flash(est_f)
                if r and r.ok and r.report then
                    local analyzed_n = tonumber(r.analyzed_frames) or est_f
                    local total_n = tonumber(r.total_comp_frames) or total_f
                    local full_cov = (r.full_duration == true) and (analyzed_n >= est_f)
                    Deliver.last_vid_flash_report = {
                        report = r.report,
                        analyzed_frames = analyzed_n,
                        total_comp_frames = total_n,
                        requested_frames = est_f,
                        full_duration = full_cov,
                        fps = seq_fps,
                    }
                    Deliver.last_qa_note = tostring(r.report.note or "")
                    if r.report.safe then
                        dispatch("ui.notify_ok", Deliver.last_qa_note)
                    else
                        dispatch("ui.notify_err", Deliver.last_qa_note)
                    end
                elseif r and r.error then
                    dispatch("ui.notify_err", "Flash safety check failed: " .. tostring(r.error))
                end
            end
        end
        ly = ly + 32

        if Deliver.last_vid_flash_report and Deliver.last_vid_flash_report.report then
            local vr = Deliver.last_vid_flash_report
            local rep_f = vr.report
            local is_safe = (rep_f.safe == true)
            local f_xs = UI.fonts.xs
            love.graphics.setFont(f_xs)
            local lh_f = f_xs:getHeight() + 2
            local status_hdr = is_safe
                and string.format("FLASH SAFETY: PASS (%d flashes/s <= 3/s · peak ΔL=%.2f)", tonumber(rep_f.max_flashes_per_sec) or 0, tonumber(rep_f.peak_luma_delta) or 0)
                or  string.format("FLASH SAFETY: WARNING (%d flashes/s > 3/s · peak ΔL=%.2f)", tonumber(rep_f.max_flashes_per_sec) or 0, tonumber(rep_f.peak_luma_delta) or 0)
            local cov_note = vr.full_duration
                and string.format("Coverage: FULL DURATION (%d/%d frames @ %.2f fps — export is NOT attenuated)", vr.analyzed_frames, vr.requested_frames, vr.fps)
                or  string.format("Coverage: PARTIAL (%d/%d frames scanned — preview cap 600f; narrow Work Area to inspect rest)", vr.analyzed_frames, vr.requested_frames)
            local detail_note = tostring(rep_f.note or "")
            local tw_f = math.max(60, lw - 16)
            local _, l1 = f_xs:getWrap(status_hdr, tw_f)
            local _, l2 = f_xs:getWrap(cov_note, tw_f)
            local _, l3 = f_xs:getWrap(detail_note, tw_f)
            local box_h = 12 + (#l1 + #l2 + (#detail_note > 0 and #l3 or 0)) * lh_f + 4
            UI.set_color(is_safe and (UI.theme.accent_bg or UI.theme.surface) or UI.theme.danger_bg)
            love.graphics.rectangle("fill", lx, ly, lw, box_h)
            UI.solid_rect_outline(lx, ly, lw, box_h, is_safe and (UI.theme.accent or UI.theme.border_solid) or UI.theme.danger)
            local cy_f = ly + 5
            UI.set_color(is_safe and (UI.theme.accent or UI.theme.text) or UI.theme.danger)
            love.graphics.printf(status_hdr, lx + 8, cy_f, tw_f, "left")
            cy_f = cy_f + #l1 * lh_f + 2
            UI.set_color(vr.full_duration and UI.theme.text or UI.theme.warn)
            love.graphics.printf(cov_note, lx + 8, cy_f, tw_f, "left")
            cy_f = cy_f + #l2 * lh_f + 2
            if #detail_note > 0 then
                UI.set_color(UI.theme.text_dim)
                love.graphics.printf(detail_note, lx + 8, cy_f, tw_f, "left")
            end
            ly = ly + box_h + 6

            preflight.flash = (is_safe and "PASS" or "WARNING") .. " · " .. (vr.full_duration and ("Full (" .. tostring(vr.analyzed_frames) .. "f)") or ("Partial (" .. tostring(vr.analyzed_frames) .. "/" .. tostring(vr.requested_frames) .. "f)"))
            preflight.flash_col = is_safe and (vr.full_duration and UI.theme.accent or UI.theme.warn) or UI.theme.danger
        else
            preflight.flash = "Not checked yet (click Check Flash Safety above)"
            preflight.flash_col = UI.theme.text_muted
        end

        preflight.source = string.format("Video Sequence (%dx%d @ %.2f fps)", seq_src_w, seq_src_h, seq_fps)
        preflight.output = (Deliver.vid_profile == "audio_wav_only")
            and "48 kHz Stereo PCM WAV"
            or string.format("%dx%d · %s", out_w, out_h, scale_desc)
        preflight.range = string.format("[%d .. %d) (%.2fs · %s)", sf, ef, est_f / math.max(1, seq_fps), Deliver.use_work_area and "Work Area" or "Full Sequence")
        preflight.frames = string.format("%d frames", est_f)
        preflight.chroma = PROFILE_CHROMA_NOTE[Deliver.vid_profile] or Deliver.vid_profile
        preflight.chroma_warn = (Deliver.vid_profile == "web_h264")
        local vid_alpha = ALPHA_DEDICATED_PROFILES[Deliver.vid_profile] or (Deliver.transparent_bg and ALPHA_PROFILES[Deliver.vid_profile] == true)
        preflight.pipeline = build_pipeline_summary(state, vid_alpha)
        if rep then
            preflight.loop = tostring(rep.certification or "unknown"):upper()
            preflight.loop_col = (rep.certification == "exact_seamless") and UI.theme.accent or UI.theme.warn
        end

        ly = ly + draw_preflight_summary(lx, ly, lw, preflight) + 10

        if UI.button("del_enqueue_vid", "Add Video Sequence to Render Queue…", lx, ly, lw, 32, { primary = true, font = UI.fonts.sm, align = "center" }) then
            dispatch("delivery.enqueue_video", {
                source_mode = "sequence",
                profile = Deliver.vid_profile,
                width = (Deliver.vid_profile ~= "audio_wav_only") and out_w or 0,
                height = (Deliver.vid_profile ~= "audio_wav_only") and out_h or 0,
                fit_mode = Deliver.fit_mode,
                sampling = Deliver.sampling,
                crf = Deliver.crf,
                start_frame = sf,
                end_frame = ef,
                fps = seq_fps,
                keep_audio = Deliver.keep_audio,
                transparent_background = ALPHA_DEDICATED_PROFILES[Deliver.vid_profile] or (Deliver.transparent_bg and ALPHA_PROFILES[Deliver.vid_profile] == true),
            })
        end
        ly = ly + 38
    end

    if Deliver.last_export_msg then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        local _, ml = UI.fonts.xs:getWrap(Deliver.last_export_msg, lw)
        love.graphics.printf(Deliver.last_export_msg, lx, ly + 4, lw, "left")
        ly = ly + math.max(20, #ml * (UI.fonts.xs:getHeight() + 2) + 8)
    end

    local spec_content_h = (ly + (Deliver.spec_scroll or 0)) - ly0 + 12
    UI.pop_clip()

    Deliver._spec_max_scroll = math.max(0, spec_content_h - pane_h)
    local ns_spec = UI.draw_scrollbar("deliver_spec_sb", lx_box, pane_y, lw_box, pane_h, Deliver.spec_scroll, spec_content_h)
    Deliver.spec_scroll = math.max(0, math.min(Deliver._spec_max_scroll, ns_spec))

    -- =========================================================================
    -- RIGHT PANE: Filterable, Scrollable Render Queue + Selected Job Inspector (UX-37)
    -- =========================================================================
    local rx = mx + left_w + 10
    local rw = math.max(120, right_w - 18)
    local qy = pane_y + 2

    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text)
    local q_hdr = (rw < 300) and "RENDER QUEUE" or "RENDER QUEUE (SNAPSHOTS)"
    love.graphics.print(UI.truncate(UI.fonts.sm, q_hdr, math.max(0, rw - 86)), rx, qy + 1)
    if UI.button("del_clear_q", "Clear Done", rx + rw - 82, qy - 2, 82, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("delivery.clear_queue")
    end
    qy = qy + 24

    local jobs = state.export_queue or {}
    local c_all, c_act, c_fail, c_done = #jobs, 0, 0, 0
    for _, j in ipairs(jobs) do
        local jst = tostring(j.status or ""):lower()
        if jst == "queued" or jst == "running" then c_act = c_act + 1
        elseif jst == "failed" or jst == "cancelled" then c_fail = c_fail + 1
        elseif jst == "done" then c_done = c_done + 1 end
    end

    -- Status filter chips (All | Active | Failed | Done)
    local flts = {
        { id = "all",    label = string.format("All (%d)", c_all) },
        { id = "active", label = string.format("Active (%d)", c_act) },
        { id = "failed", label = string.format("Failed (%d)", c_fail) },
        { id = "done",   label = string.format("Done (%d)", c_done) },
    }
    local fx_c = rx
    local fy_c = qy
    for _, fl in ipairs(flts) do
        local fw = UI.fonts.xs:getWidth(fl.label) + 10
        if fx_c > rx and (fx_c + fw) > (rx + rw) then
            fx_c = rx
            fy_c = fy_c + 22
        end
        if UI.button("del_qflt_" .. fl.id, fl.label, fx_c, fy_c, fw, 19, { active = Deliver.queue_filter == fl.id, ghost = Deliver.queue_filter ~= fl.id, font = UI.fonts.xs, align = "center" }) then
            Deliver.queue_filter = fl.id
            Deliver.queue_scroll = 0
        end
        fx_c = fx_c + fw + 4
    end
    qy = fy_c + 23
    UI.dotted_hline(rx, qy, rw)
    qy = qy + 6

    -- Filter job list (newest first) & resolve selected job
    local filtered = {}
    local sel_job = nil
    for i = #jobs, 1, -1 do
        local j = jobs[i]
        if job_matches_filter(j, Deliver.queue_filter) then
            filtered[#filtered + 1] = j
        end
        if Deliver.selected_job_id ~= nil and j.job_id == Deliver.selected_job_id then
            sel_job = j
        end
    end
    if not sel_job and #filtered > 0 then
        sel_job = filtered[1]
        Deliver.selected_job_id = sel_job.job_id
    end

    -- Reserve bottom inspector area when a job is selected (always fits within modal bottom border)
    local q_list_y = qy
    local avail_q = math.max(70, (pane_y + pane_h) - q_list_y)
    local det_h = 0
    local q_list_h = avail_q
    if sel_job then
        local max_det = math.max(48, avail_q - 6 - 48)
        det_h = math.min(max_det, math.min(168, math.max(96, math.floor(avail_q * 0.44))))
        if det_h > avail_q - 6 - 36 then
            det_h = math.max(0, avail_q - 6 - 36)
        end
        q_list_h = math.max(36, avail_q - det_h - 6)
    end

    -- Register high-z scroll region on Render Queue list (UX-37, z = 120)
    UI.register_scroll_region("deliver_queue", rx, q_list_y, rw, q_list_h, 120, function(dy)
        Deliver.queue_scroll = math.max(0, math.min(Deliver._queue_max_scroll or 0, (Deliver.queue_scroll or 0) - dy * 36))
        return true
    end)

    UI.push_clip(rx, q_list_y, rw, q_list_h)
    local q_inner_w = math.max(80, rw - 10)
    local row_y0 = q_list_y
    local row_y = row_y0 - (Deliver.queue_scroll or 0)

    if #filtered == 0 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        local empty_msg = (#jobs == 0)
            and "No queued jobs.\nQueued jobs snapshot the exact project revision so you can keep editing safely while exporting."
            or ("No jobs match filter '" .. tostring(Deliver.queue_filter) .. "'.")
        local _, elines = UI.fonts.xs:getWrap(empty_msg, q_inner_w)
        love.graphics.printf(empty_msg, rx, q_list_y + 8, q_inner_w, "left")
        row_y = row_y + math.max(1, #elines) * (UI.fonts.xs:getHeight() + 2) + 16
    else
        for _, j in ipairs(filtered) do
            local row_h = 66
            local is_sel = (sel_job and sel_job.job_id == j.job_id)
            if row_y + row_h >= q_list_y and row_y <= q_list_y + q_list_h then
                local jst = tostring(j.status or ""):lower()
                local is_active = (jst == "running" or jst == "queued")
                local is_failed = (jst == "failed" or jst == "cancelled")
                local btn_reserve = (is_active or is_failed) and 64 or 4
                local hov_row = UI.in_rect(rx, row_y, q_inner_w - btn_reserve, row_h) and UI.active_id == nil and UI.press_id == nil

                UI.set_color(is_sel and UI.theme.surface_active or (hov_row and UI.theme.surface_hi or UI.theme.surface))
                love.graphics.rectangle("fill", rx, row_y, q_inner_w, row_h)
                if is_sel then
                    UI.solid_rect_outline(rx, row_y, q_inner_w, row_h, UI.theme.accent or UI.theme.border_solid)
                else
                    UI.dotted_rect(rx, row_y, q_inner_w, row_h)
                end

                if hov_row and UI.pressed then
                    Deliver.selected_job_id = j.job_id
                    Deliver.detail_scroll = 0
                end

                love.graphics.setFont(UI.fonts.xs)
                local st_col = (jst == "done") and UI.theme.accent or (is_failed and UI.theme.danger or UI.theme.warn)
                local badge = tostring(j.phase or j.status or ""):upper()
                local bw = UI.fonts.xs:getWidth(badge)
                UI.set_color(UI.theme.text)
                local title = "#" .. tostring(j.job_id or "?") .. ((j.source_mode == "precomp") and " [PC] " or " ") .. tostring(j.label or "Export")
                love.graphics.print(UI.truncate(UI.fonts.xs, title, math.max(0, q_inner_w - bw - 20)), rx + 8, row_y + 6)
                UI.set_color(st_col)
                love.graphics.print(badge, rx + q_inner_w - bw - 8, row_y + 6)

                -- Progress bar
                local p = math.max(0, math.min(1, tonumber(j.progress) or 0))
                UI.set_color(UI.theme.bg)
                love.graphics.rectangle("fill", rx + 8, row_y + 25, q_inner_w - 16, 7)
                UI.set_color(st_col)
                love.graphics.rectangle("fill", rx + 8, row_y + 25, math.floor((q_inner_w - 16) * p), 7)

                local info_txt = string.format("%dx%d · %.0f%% · %.1fs", j.width or 0, j.height or 0, p * 100, j.elapsed_sec or 0)
                if j.verification and j.verification.frame_count and j.verification.frame_count > 0 then
                    info_txt = string.format("%df · %s/%s · %.1fs", j.verification.frame_count, tostring(j.verification.codec or ""), tostring(j.verification.pix_fmt or ""), j.elapsed_sec or 0)
                end
                if j.error and j.error ~= "" then
                    info_txt = "ERR: " .. tostring(j.error)
                end
                UI.set_color(is_failed and UI.theme.danger or UI.theme.text_muted)
                love.graphics.print(UI.truncate(UI.fonts.xs, info_txt, math.max(0, q_inner_w - btn_reserve - 12)), rx + 8, row_y + 41)

                if is_active then
                    if UI.button("del_can_" .. tostring(j.job_id), "Cancel", rx + q_inner_w - 60, row_y + 38, 54, 21, { danger = true, font = UI.fonts.xs, align = "center" }) then
                        dispatch("delivery.cancel_job", j.job_id)
                    end
                elseif is_failed then
                    if UI.button("del_ret_" .. tostring(j.job_id), "Retry", rx + q_inner_w - 60, row_y + 38, 54, 21, { font = UI.fonts.xs, align = "center" }) then
                        dispatch("delivery.retry_job", j)
                    end
                end
            end
            row_y = row_y + row_h + 6
        end
    end

    local q_content_h = (row_y + (Deliver.queue_scroll or 0)) - row_y0 + 6
    UI.pop_clip()

    Deliver._queue_max_scroll = math.max(0, q_content_h - q_list_h)
    local ns_q = UI.draw_scrollbar("deliver_queue_sb", rx, q_list_y, rw, q_list_h, Deliver.queue_scroll, q_content_h)
    Deliver.queue_scroll = math.max(0, math.min(Deliver._queue_max_scroll, ns_q))

    -- Selected Job Detail Inspector (full path, verified codec/pix_fmt/frames, full copyable error, Cancel/Retry/Copy Log)
    if sel_job and det_h >= 36 then
        local dy = q_list_y + q_list_h + 6
        UI.set_color(UI.theme.surface)
        love.graphics.rectangle("fill", rx, dy, rw, det_h)
        UI.solid_rect_outline(rx, dy, rw, det_h, UI.theme.border_solid)

        local jst = tostring(sel_job.status or ""):lower()
        local is_active = (jst == "running" or jst == "queued")
        local is_failed = (jst == "failed" or jst == "cancelled")

        -- Detail Header + Action Buttons
        local now_t = love.timer and love.timer.getTime() or 0
        local copy_lbl = (now_t < (Deliver._copied_until or 0)) and "Copied!" or "Copy Log"
        local bx_r = rx + rw - 6
        bx_r = bx_r - 68
        if UI.button("del_det_copy", copy_lbl, bx_r, dy + 4, 68, 20, { ghost = true, font = UI.fonts.xs, align = "center", tooltip = "Copy full job details & error log" }) then
            if love.system and love.system.setClipboardText then
                pcall(love.system.setClipboardText, format_job_log(sel_job))
            end
            Deliver._copied_until = now_t + 1.5
        end
        if is_active then
            bx_r = bx_r - 58
            if UI.button("del_det_can", "Cancel", bx_r, dy + 4, 54, 20, { danger = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("delivery.cancel_job", sel_job.job_id)
            end
        elseif is_failed then
            bx_r = bx_r - 56
            if UI.button("del_det_ret", "Retry", bx_r, dy + 4, 52, 20, { primary = true, font = UI.fonts.xs, align = "center" }) then
                dispatch("delivery.retry_job", sel_job)
            end
        end

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.print(UI.truncate(UI.fonts.xs, "JOB #" .. tostring(sel_job.job_id or "?") .. " DETAILS", math.max(0, bx_r - rx - 10)), rx + 8, dy + 6)
        UI.dotted_hline(rx + 4, dy + 27, rw - 8)

        -- Scrollable detail body
        local dby = dy + 30
        local dbh = math.max(1, det_h - 34)
        UI.register_scroll_region("deliver_job_detail", rx + 4, dby, rw - 8, dbh, 121, function(wdy)
            Deliver.detail_scroll = math.max(0, math.min(Deliver._detail_max_scroll or 0, (Deliver.detail_scroll or 0) - wdy * 30))
            return true
        end)

        UI.push_clip(rx + 4, dby, rw - 14, dbh)
        local d_w = math.max(60, rw - 22)
        local dcy0 = dby + 2
        local dcy = dcy0 - (Deliver.detail_scroll or 0)
        local f = UI.fonts.xs
        love.graphics.setFont(f)
        local lh = f:getHeight() + 2

        local function print_block(txt, col)
            UI.set_color(col)
            local _, lines = f:getWrap(txt, d_w)
            love.graphics.printf(txt, rx + 8, dcy, d_w, "left")
            dcy = dcy + math.max(1, #lines) * lh + 3
        end

        print_block("Path: " .. tostring(sel_job.output_path or "(unspecified)"), UI.theme.text)
        if sel_job.source_mode == "precomp" then
            print_block("Source: Isolated Pre-Comp #" .. tostring(sel_job.precomp_clip_id or "?") .. " (outer clips & FX excluded)", UI.theme.accent or UI.theme.text)
        end
        print_block(string.format("Spec: %s · %dx%d @ %.2ffps · Frames [%d..%d]",
            tostring(sel_job.profile or ""),
            tonumber(sel_job.width) or 0, tonumber(sel_job.height) or 0, tonumber(sel_job.fps) or 0,
            tonumber(sel_job.start_frame) or 0, tonumber(sel_job.end_frame) or 0), UI.theme.text_dim)

        if sel_job.verification then
            local v = sel_job.verification
            local v_col = v.verified and UI.theme.accent or UI.theme.warn
            print_block(string.format("Verified: %s · %d frames · codec=%s · pix_fmt=%s · %.2fs · audio=%s",
                tostring(v.status or (v.verified and "verified" or "partial")),
                tonumber(v.frame_count) or 0,
                tostring(v.codec or "?"),
                tostring(v.pix_fmt or "?"),
                tonumber(v.duration_sec) or 0,
                v.has_audio and "yes" or "no"), v_col)
            if v.notes and #v.notes > 0 then
                print_block("Notes: " .. table.concat(v.notes, " | "), UI.theme.text_muted)
            end
        end

        if sel_job.error and sel_job.error ~= "" then
            print_block("ERROR: " .. tostring(sel_job.error), UI.theme.danger)
        end

        local det_content_h = (dcy + (Deliver.detail_scroll or 0)) - dcy0 + 6
        UI.pop_clip()

        Deliver._detail_max_scroll = math.max(0, det_content_h - dbh)
        local ns_d = UI.draw_scrollbar("deliver_det_sb", rx + 4, dby, rw - 6, dbh, Deliver.detail_scroll, det_content_h)
        Deliver.detail_scroll = math.max(0, math.min(Deliver._detail_max_scroll, ns_d))
    end

    return true
end

return Deliver
