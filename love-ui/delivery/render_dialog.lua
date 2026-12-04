-- Unified Deliver / Export Screen + Live Snapshot Render Queue (Studio Redesign Part I §11, ST-11, UI-01, DEL-01)
-- Opened ONLY by the single top-bar [Export...] button or File > Export (Ctrl+E).
-- Eliminates all duplicate export controls across Image, Video, and Timeline!
local UI = require("lib.ui")

local Deliver = {}

Deliver.open = false
Deliver.mode = "image" -- "image" | "loop" | "video"
Deliver.img_fmt = "png" -- "png" | "jpeg" | "webp"
Deliver.img_quality = 92
Deliver.img_flatten = false
Deliver.img_bg = { 0, 0, 0 }
Deliver.loop_profile = "gif_loop" -- "gif_loop" | "webp_loop" | "web_h264" | "png_sequence"
Deliver.vid_profile = "web_h264"  -- "web_h264" | "high444_h264" | "pixel_perfect_master_ffv1" | "png_sequence" | "audio_wav_only"
Deliver.crf = 18
Deliver.keep_audio = true
Deliver.use_work_area = false
Deliver.last_loop_report = nil
Deliver.last_export_msg = nil

local LOOP_PROFILES = {
    { value = "gif_loop",     label = "Animated GIF",   ext = "gif" },
    { value = "webp_loop",    label = "Animated WebP",  ext = "webp" },
    { value = "web_h264",     label = "MP4 H.264 Loop", ext = "mp4" },
    { value = "high444_h264", label = "MP4 4:4:4 Sharp",ext = "mp4" },
    { value = "png_sequence", label = "PNG Seq (0..N-1)",ext = "png" },
}

local VID_PROFILES = {
    { value = "web_h264",                  label = "Web H.264 (4:2:0)",  ext = "mp4" },
    { value = "high444_h264",              label = "Sharp Lines (4:4:4)",ext = "mp4" },
    { value = "pixel_perfect_master_ffv1", label = "FFV1 Lossless MKV",  ext = "mkv" },
    { value = "png_sequence",              label = "PNG Sequence RGBA",  ext = "png" },
    { value = "audio_wav_only",            label = "Audio Mixdown WAV",  ext = "wav" },
}

function Deliver.show(state)
    Deliver.open = true
    Deliver.last_export_msg = nil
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

function Deliver.close()
    Deliver.open = false
end

function Deliver.draw(W, H, state, dispatch)
    if not Deliver.open then return false end

    love.graphics.setColor(0, 0, 0, 0.62)
    love.graphics.rectangle("fill", 0, 0, W, H)

    local mw = math.min(860, W - 36)
    local mh = math.min(580, H - 48)
    local mx = math.floor((W - mw) * 0.5)
    local my = math.floor((H - mh) * 0.5)

    UI.set_color(UI.theme.bg)
    love.graphics.rectangle("fill", mx, my, mw, mh)
    UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_solid)

    -- Header
    love.graphics.setFont(UI.fonts.md)
    UI.set_color(UI.theme.text)
    love.graphics.print("DELIVER / EXPORT", mx + 16, my + 12)
    if UI.button("del_close_x", "Close [Esc]", mx + mw - 104, my + 8, 90, 26, { font = UI.fonts.xs, align = "center" }) then
        Deliver.close()
    end
    UI.dotted_hline(mx, my + 42, mw)

    -- Mode selector tabs
    local tx = mx + 16
    for _, tab in ipairs({
        { id = "image", label = "Image Still (PNG / JPEG / WebP)" },
        { id = "loop",  label = "Seamless Loop (0..N-1)" },
        { id = "video", label = "Video Sequence (Multi-Track)" },
    }) do
        local tw = UI.fonts.xs:getWidth(tab.label) + 22
        if UI.button("del_mode_" .. tab.id, tab.label, tx, my + 50, tw, 28, { active = Deliver.mode == tab.id, font = UI.fonts.xs, align = "center" }) then
            Deliver.mode = tab.id
        end
        tx = tx + tw + 6
    end
    UI.dotted_hline(mx, my + 86, mw)

    -- Split Left: Export Spec (54%) | Right: Preflight & Render Queue (46%)
    local left_w = math.floor(mw * 0.54)
    local lx = mx + 16
    local ly = my + 98
    local lw = left_w - 28

    local rx = mx + left_w + 12
    local rw = mw - left_w - 26
    UI.dotted_vline(mx + left_w, my + 88, mh - 94)

    local st = state.status or {}
    local comp_frames = st.active_comp_frames or 150
    local comp_fps = st.active_comp_fps or (state.nle and state.nle.fps or 30)

    if Deliver.mode == "image" then
        local v, ch, hh = UI.switcher("del_ifmt", "Still Image Format", {
            { value = "png",  label = "PNG (Alpha)" },
            { value = "jpeg", label = "JPEG (Flattened)" },
            { value = "webp", label = "WebP" },
        }, Deliver.img_fmt, lx, ly, lw)
        if ch then Deliver.img_fmt = v end
        ly = ly + hh + 8

        if Deliver.img_fmt == "jpeg" then
            local qv, qch, qhh = UI.slider("del_jq", "JPEG Quality", Deliver.img_quality, 40, 100, lx, ly, lw, { int = true, default = 92, suffix = "%" })
            if qch then Deliver.img_quality = math.floor(qv) end
            ly = ly + qhh + 6
        end
        if Deliver.img_fmt == "jpeg" or Deliver.img_fmt == "png" then
            local fv, fch, fhh = UI.toggle("del_flat", "Flatten Transparency onto Matte BG", Deliver.img_flatten or Deliver.img_fmt == "jpeg", lx, ly, lw)
            if fch and Deliver.img_fmt ~= "jpeg" then Deliver.img_flatten = fv end
            ly = ly + fhh + 4
            if Deliver.img_flatten or Deliver.img_fmt == "jpeg" then
                love.graphics.setFont(UI.fonts.xs)
                UI.set_color(UI.theme.text_dim)
                love.graphics.print("Flatten Background:", lx, ly + 4)
                local sx = lx + 148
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

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf(
            string.format("Output: %dx%d · Guide layers automatically excluded during export.", st.out_w or 0, st.out_h or 0),
            lx, ly + 6, lw, "left"
        )
        ly = ly + 42

        if UI.button("del_export_still", "Export Still Image…", lx, ly, lw, 34, { primary = true, font = UI.fonts.sm, align = "center" }) then
            dispatch("delivery.export_image", {
                format = Deliver.img_fmt,
                quality = Deliver.img_quality,
                flatten_alpha = Deliver.img_flatten or (Deliver.img_fmt == "jpeg"),
                flatten_bg = Deliver.img_bg,
            })
        end

    elseif Deliver.mode == "loop" then
        local v, ch, hh = UI.switcher("del_lprof", "Loop Delivery Format", LOOP_PROFILES, Deliver.loop_profile, lx, ly, lw)
        if ch then Deliver.loop_profile = v end
        ly = ly + hh + 8

        local cv, cch, chh = UI.slider("del_lcrf", "Quality (CRF — lower is sharper)", Deliver.crf, 8, 32, lx, ly, lw, { int = true, default = 18 })
        if cch then Deliver.crf = math.floor(cv) end
        ly = ly + chh + 6

        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(string.format("Exact Loop Range: frames 0 .. %d (%d frames @ %.2f fps · %.2fs)", math.max(0, comp_frames - 1), comp_frames, comp_fps, comp_frames / math.max(1, comp_fps)), lx, ly)
        ly = ly + 22

        if UI.button("del_val_loop", "Validate Seamless Loop Seam", lx, ly, lw, 28, { font = UI.fonts.xs, align = "center" }) then
            dispatch("motion.validate_loop")
        end
        ly = ly + 34

        local rep = state.loop_validation or Deliver.last_loop_report
        if rep then
            local ok_seam = (rep.certification == "exact_seamless")
            UI.set_color(ok_seam and UI.theme.accent_bg or UI.theme.warn_bg)
            love.graphics.rectangle("fill", lx, ly, lw, 46)
            UI.solid_rect_outline(lx, ly, lw, 46, ok_seam and UI.theme.accent or UI.theme.warn)
            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(ok_seam and UI.theme.accent or UI.theme.warn)
            love.graphics.print("LOOP STATUS: " .. tostring(rep.certification or "unknown"):upper(), lx + 8, ly + 6)
            UI.set_color(UI.theme.text)
            local note = (rep.notes and rep.notes[1]) or ""
            love.graphics.print(UI.truncate(UI.fonts.xs, note, lw - 16), lx + 8, ly + 24)
            ly = ly + 54
        end

        if UI.button("del_enqueue_loop", "Add Seamless Loop to Render Queue…", lx, ly + 4, lw, 34, { primary = true, font = UI.fonts.sm, align = "center" }) then
            dispatch("delivery.enqueue_video", {
                source_mode = "loop",
                profile = Deliver.loop_profile,
                crf = Deliver.crf,
                start_frame = 0,
                end_frame = comp_frames,
                fps = comp_fps,
                keep_audio = false,
            })
        end

    else -- "video"
        local v, ch, hh = UI.switcher("del_vprof", "Video Delivery Profile", VID_PROFILES, Deliver.vid_profile, lx, ly, lw)
        if ch then Deliver.vid_profile = v end
        ly = ly + hh + 8

        if Deliver.vid_profile == "web_h264" or Deliver.vid_profile == "high444_h264" then
            local cv, cch, chh = UI.slider("del_vcrf", "Encoder Quality (CRF)", Deliver.crf, 8, 34, lx, ly, lw, { int = true, default = 18 })
            if cch then Deliver.crf = math.floor(cv) end
            ly = ly + chh + 6
        end
        local ka, kch, khh = UI.toggle("del_ka", "Include Mixed 48 kHz Stereo Audio", Deliver.keep_audio, lx, ly, lw)
        if kch then Deliver.keep_audio = ka end
        ly = ly + khh + 2
        local wa, wch, whh = UI.toggle("del_wa", "Render Work Area (In / Out) Only", Deliver.use_work_area, lx, ly, lw)
        if wch then Deliver.use_work_area = wa end
        ly = ly + whh + 10

        local total_f = st.nle_total_frames or 150
        local sf = (Deliver.use_work_area and state.nle and state.nle.work_in) or 0
        local ef = (Deliver.use_work_area and state.nle and state.nle.work_out) or total_f
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_dim)
        love.graphics.print(string.format("Sequence: %dx%d @ %.2f fps · Frames %d..%d", state.nle and state.nle.width or 1920, state.nle and state.nle.height or 1080, state.nle and state.nle.fps or 30, sf, ef), lx, ly)
        ly = ly + 26

        if UI.button("del_enqueue_vid", "Add Video Sequence to Render Queue…", lx, ly, lw, 34, { primary = true, font = UI.fonts.sm, align = "center" }) then
            dispatch("delivery.enqueue_video", {
                source_mode = "sequence",
                profile = Deliver.vid_profile,
                crf = Deliver.crf,
                start_frame = sf,
                end_frame = ef,
                keep_audio = Deliver.keep_audio,
            })
        end
    end

    if Deliver.last_export_msg then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.accent or UI.theme.text)
        love.graphics.printf(Deliver.last_export_msg, lx, my + mh - 46, lw, "left")
    end

    -- Right Pane: Preflight Warnings + Snapshot Render Queue
    local qy = my + 98
    love.graphics.setFont(UI.fonts.sm)
    UI.set_color(UI.theme.text)
    love.graphics.print("RENDER QUEUE (IMMUTABLE SNAPSHOTS)", rx, qy)
    if UI.button("del_clear_q", "Clear Done", rx + rw - 82, qy - 3, 82, 22, { ghost = true, font = UI.fonts.xs, align = "center" }) then
        dispatch("delivery.clear_queue")
    end
    qy = qy + 26
    UI.dotted_hline(rx, qy, rw)
    qy = qy + 8

    -- Preflight offline warning
    if (st.missing_media_count or 0) > 0 then
        UI.set_color(UI.theme.danger_bg)
        love.graphics.rectangle("fill", rx, qy, rw, 30)
        UI.solid_rect_outline(rx, qy, rw, 30, UI.theme.danger)
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.danger)
        love.graphics.print("Preflight: " .. tostring(st.missing_media_count) .. " missing media file(s) — relink first!", rx + 8, qy + 8)
        qy = qy + 38
    end

    local jobs = state.export_queue or {}
    if #jobs == 0 then
        love.graphics.setFont(UI.fonts.xs)
        UI.set_color(UI.theme.text_muted)
        love.graphics.printf("No queued jobs.\nQueued jobs snapshot the exact project revision so you can keep editing safely while exporting.", rx, qy + 8, rw, "left")
    else
        for i = #jobs, 1, -1 do
            local j = jobs[i]
            if qy + 68 > my + mh - 10 then break end
            UI.set_color(UI.theme.surface)
            love.graphics.rectangle("fill", rx, qy, rw, 64)
            UI.dotted_rect(rx, qy, rw, 64)

            love.graphics.setFont(UI.fonts.xs)
            UI.set_color(UI.theme.text)
            love.graphics.print(UI.truncate(UI.fonts.xs, j.label or "Export", rw - 92), rx + 8, qy + 6)
            local st_col = (j.status == "done") and UI.theme.accent or ((j.status == "failed" or j.status == "cancelled") and UI.theme.danger or UI.theme.warn)
            UI.set_color(st_col)
            love.graphics.print(tostring(j.phase or j.status):upper(), rx + rw - 84, qy + 6)

            -- Progress bar
            local p = math.max(0, math.min(1, tonumber(j.progress) or 0))
            UI.set_color(UI.theme.surface_active)
            love.graphics.rectangle("fill", rx + 8, qy + 26, rw - 16, 8)
            UI.set_color(st_col)
            love.graphics.rectangle("fill", rx + 8, qy + 26, math.floor((rw - 16) * p), 8)

            local info_txt = string.format("%dx%d · %.0f%% · %.1fs", j.width or 0, j.height or 0, p * 100, j.elapsed_sec or 0)
            if j.error and j.error ~= "" then info_txt = "ERR: " .. j.error end
            UI.set_color(UI.theme.text_muted)
            love.graphics.print(UI.truncate(UI.fonts.xs, info_txt, rw - 80), rx + 8, qy + 42)

            if j.status == "running" or j.status == "queued" then
                if UI.button("del_can_" .. tostring(j.job_id), "Cancel", rx + rw - 66, qy + 38, 58, 20, { danger = true, font = UI.fonts.xs, align = "center" }) then
                    dispatch("delivery.cancel_job", j.job_id)
                end
            end
            qy = qy + 70
        end
    end

    return true
end

return Deliver
