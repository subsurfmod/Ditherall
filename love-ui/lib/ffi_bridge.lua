-- LuaJIT FFI bridge to Rust `libdither_core.so` (Image + Shotcut-style Multi-Track NLE + Layered FX)
local ffi = require("ffi")
local json = require("lib.json")

-- On POSIX (Linux/macOS), Love2D does not ignore SIGPIPE (unlike standalone Rust binaries).
-- Ignoring SIGPIPE ensures broken FFmpeg export pipes (e.g. unwritable directory) return EPIPE
-- to the Rust worker so the GUI reports a clean structured export failure instead of exit 141 (`GLT-083`).
if ffi.os ~= "Windows" then
    pcall(function()
        ffi.cdef[[
            typedef void (*ds_sighandler_t)(int);
            ds_sighandler_t signal(int signum, ds_sighandler_t handler);
        ]]
        ffi.C.signal(13, ffi.cast("ds_sighandler_t", 1))
    end)
end

ffi.cdef[[
    typedef struct DitherEngine DitherEngine;

    void ds_free_string(char* ptr);
    DitherEngine* ds_engine_new(void);
    void ds_engine_free(DitherEngine* engine);

    int ds_set_workspace_mode(DitherEngine* engine, uint32_t mode);
    int ds_reset_project(DitherEngine* engine, uint32_t width, uint32_t height, double fps, uint32_t workspace_mode);
    int ds_load_test_pattern(DitherEngine* engine, uint32_t w, uint32_t h);
    int ds_load_image(DitherEngine* engine, const char* path);
    int ds_load_video(DitherEngine* engine, const char* path, uint32_t max_preview_width);
    int ds_seek_video_frame(DitherEngine* engine, uint32_t frame_idx);
    int ds_load_custom_pattern(DitherEngine* engine, const char* path);

    char* ds_get_nle_json(DitherEngine* engine);
    int ds_set_nle_json(DitherEngine* engine, const char* json);
    uint64_t ds_nle_add_track(DitherEngine* engine);
    int ds_nle_delete_track(DitherEngine* engine, uint32_t track_idx);
    uint64_t ds_nle_add_clip(DitherEngine* engine, uint32_t track_idx, const char* path, uint32_t timeline_start);
    uint64_t ds_nle_split_clip(DitherEngine* engine, uint32_t track_idx, uint64_t clip_id, uint32_t playhead);
    int ds_nle_delete_clip(DitherEngine* engine, uint32_t track_idx, uint64_t clip_id, int ripple);
    int ds_nle_start_export(DitherEngine* engine, const char* opts_json);

    char* ds_get_config_json(DitherEngine* engine);
    char* ds_get_evaluated_config_json(DitherEngine* engine);
    int ds_set_config_json(DitherEngine* engine, const char* json);
    int ds_render(DitherEngine* engine);

    uint32_t ds_get_output_width(DitherEngine* engine);
    uint32_t ds_get_output_height(DitherEngine* engine);
    int ds_copy_output_rgba(DitherEngine* engine, uint8_t* dst_ptr, size_t dst_len);
    int ds_copy_original_rgba(DitherEngine* engine, uint8_t* dst_ptr, size_t dst_len);

    int ds_extract_palette(DitherEngine* engine, uint32_t count, int use_kmeans);
    int ds_import_palette_file(DitherEngine* engine, const char* path);
    int ds_export_palette_gpl(DitherEngine* engine, const char* path, const char* name);
    int ds_save_image(DitherEngine* engine, const char* path);

    int ds_start_video_export(DitherEngine* engine, const char* opts_json);
    void ds_cancel_video_export(DitherEngine* engine);
    char* ds_get_video_export_status_json(DitherEngine* engine);

    char* ds_get_status_json(DitherEngine* engine);
    char* ds_get_histogram_json(DitherEngine* engine);
    int ds_render_algo_preview(const char* algo_id, uint32_t w, uint32_t h, uint8_t* dst_ptr, size_t dst_len);
    char* ds_get_catalog_json(void);

    // Studio v2 services
    uint64_t ds_push_undo(DitherEngine* engine, const char* label);
    char* ds_undo(DitherEngine* engine);
    char* ds_redo(DitherEngine* engine);
    char* ds_nle_command_json(DitherEngine* engine, const char* cmd_json);
    char* ds_get_presets_v2_json(DitherEngine* engine);
    char* ds_save_preset_v2_json(DitherEngine* engine, const char* preset_json);
    int ds_toggle_preset_favorite(DitherEngine* engine, const char* preset_id);
    int ds_delete_preset_v2(DitherEngine* engine, const char* preset_id);
    char* ds_parse_preset_json(const char* preset_json);
    char* ds_instantiate_preset_v2_json(DitherEngine* engine, const char* preset_json);
    char* ds_probe_audio_json(const char* path);
    int ds_render_preset_draft(DitherEngine* engine, const char* preset_json, int use_current_image, uint32_t w, uint32_t h, uint8_t* dst_ptr, size_t dst_len);
    int ds_render_scope_rgba(DitherEngine* engine, int kind_idx, uint32_t w, uint32_t h, uint8_t* dst_ptr, size_t dst_len);
    char* ds_format_timecode(uint32_t frame, const char* fps_rat, int drop_frame);
    int64_t ds_parse_timecode(const char* tc, const char* fps_rat);
    char* ds_get_audio_peaks_json(DitherEngine* engine, const char* path);
    uint64_t ds_enqueue_export_json(DitherEngine* engine, const char* req_json);
    char* ds_get_export_queue_json(DitherEngine* engine);
    int ds_cancel_export_job(DitherEngine* engine, uint64_t job_id);
    void ds_clear_finished_exports(DitherEngine* engine);

    // Studio v3 services (Redesign)
    char* ds_new_project_from_template(DitherEngine* engine, const char* req_json);
    char* ds_save_project_dith(DitherEngine* engine, const char* path, const char* workspace_tab);
    char* ds_load_project_dith(DitherEngine* engine, const char* path);
    char* ds_collect_project_json(DitherEngine* engine, const char* dest_dir, const char* workspace_tab);
    char* ds_relink_media_json(DitherEngine* engine, const char* mapping_json);
    char* ds_get_missing_media_json(DitherEngine* engine);
    char* ds_write_autosave_snapshot(DitherEngine* engine, const char* workspace_tab);
    char* ds_scan_recovery_json(DitherEngine* engine);
    char* ds_recover_session_json(DitherEngine* engine, const char* snapshot_path);
    int ds_dismiss_recovery(DitherEngine* engine, const char* project_id, const char* session_id);
    void ds_mark_clean_exit(DitherEngine* engine);
    char* ds_get_recent_projects_json(DitherEngine* engine);
    int ds_recent_project_action(DitherEngine* engine, const char* action, const char* path);
    char* ds_get_preferences_json(DitherEngine* engine);
    char* ds_set_preferences_json(DitherEngine* engine, const char* prefs_json);
    char* ds_reset_preferences_category(DitherEngine* engine, const char* cat);
    char* ds_export_preferences_to(DitherEngine* engine, const char* path);
    char* ds_import_preferences_from(DitherEngine* engine, const char* path);
    int ds_mix_audio_samples(DitherEngine* engine, int64_t start_sample, uint32_t num_samples, uint32_t sample_rate, float* out_f32, float* out_peak_l, float* out_peak_r);
    int ds_generate_test_tone(uint32_t sample_rate, float* out_f32, uint32_t num_samples);
    char* ds_get_cache_stats_json(DitherEngine* engine);
    char* ds_purge_caches(DitherEngine* engine, const char* which);
    char* ds_get_gpu_info_json(DitherEngine* engine);
    char* ds_rescan_gpu_json(DitherEngine* engine);
    char* ds_composition_command_json(DitherEngine* engine, const char* cmd_json);
    char* ds_get_motion_presets_json(uint32_t period_frames, int32_t cycles);
    char* ds_validate_loop_json(DitherEngine* engine, uint32_t period_frames, double fps);
    char* ds_validate_loop_range_json(DitherEngine* engine, const char* req_json);
    char* ds_eval_expression_json(const char* expr, const char* ctx_json);
    char* ds_animation_command_json(DitherEngine* engine, const char* cmd_json);
    char* ds_extract_palette_scoped_json(DitherEngine* engine, uint32_t count, int use_kmeans);
    char* ds_export_image_spec_json(DitherEngine* engine, const char* spec_json);
    int ds_render_source_preview(DitherEngine* engine, const char* source_id_or_path, uint32_t frame_idx, uint32_t w, uint32_t h, uint8_t* dst_ptr, size_t dst_len);
    uint32_t ds_get_orig_width(DitherEngine* engine);
    uint32_t ds_get_orig_height(DitherEngine* engine);
    uint64_t ds_get_orig_rev(DitherEngine* engine);
    void ds_set_preview_cap(DitherEngine* engine, uint32_t max_w);
    void ds_set_interactive_drag(DitherEngine* engine, int dragging);
    char* ds_export_svg_json(DitherEngine* engine, const char* req_json);
    char* ds_export_riso_plates_json(DitherEngine* engine, const char* req_json);
    char* ds_export_high_bitdepth_json(DitherEngine* engine, const char* req_json);
    char* ds_certify_loop_json(DitherEngine* engine, uint32_t period_frames);
    char* ds_analyze_flash_json(DitherEngine* engine, uint32_t sample_frames);
    char* ds_validate_shader_pkg_json(const char* pkg_json);
    char* ds_execute_custom_shader_json(DitherEngine* engine, const char* pkg_json);
    char* ds_compile_signal_graph_json(const char* graph_json);
    char* ds_signal_stats_json(DitherEngine* engine);
    char* ds_export_diagnostics_json(DitherEngine* engine);
    char* ds_studio_labs_command_json(DitherEngine* engine, const char* cmd_json);

    // Advanced Glitch & Signal Corruption services (G-013 / G-026)
    char* ds_glitch_command_json(DitherEngine* engine, const char* cmd_json);
    // Procedural Electronic Material Synthesis services (EM-01..EM-24)
    char* ds_em_command_json(DitherEngine* engine, const char* cmd_json);
    int ds_render_preset_draft_at_frame(DitherEngine* engine, const char* preset_json, int use_current_image, uint32_t frame_idx, uint32_t w, uint32_t h, uint8_t* dst_ptr, size_t dst_len);

    // Active RAM Preview Frame Cache (Video Editor smooth high-res playback)
    int ds_cache_next_frame(DitherEngine* engine, uint32_t range_start, uint32_t range_end);
    void ds_clear_preview_cache(DitherEngine* engine);
    // Multi-Color-Systems notation inspector (NCS, Munsell, Ostwald, PCCS, DIN 6164, OSA-UCS, RAL, etc.)
    char* ds_inspect_color_systems_json(uint8_t r, uint8_t g, uint8_t b);
    // Automatic compiled-release updater & Programmable Modulation Studio
    char* ds_updater_command_json(DitherEngine* engine, const char* cmd_json);
    char* ds_modulation_studio_command_json(DitherEngine* engine, const char* cmd_json);
]]

local function load_lib()
    local source_dir = love.filesystem.getSource()
    local base_dir = love.filesystem.getSourceBaseDirectory and love.filesystem.getSourceBaseDirectory() or ""
    local is_win = (ffi.os == "Windows")
    local lib_name = is_win and "dither_core.dll" or "libdither_core.so"
    local candidates = {}
    local env_lib = os.getenv("DITHERALL_LIB_PATH") or os.getenv("UNDITHERED_LIB_PATH")
    if env_lib and env_lib ~= "" then candidates[#candidates + 1] = env_lib end
    if is_win then
        if base_dir ~= "" then
            candidates[#candidates + 1] = base_dir .. "\\dither_core.dll"
            candidates[#candidates + 1] = base_dir .. "/dither_core.dll"
        end
        for _, p in ipairs({
            source_dir .. "/dither_core.dll",
            source_dir .. "/../rust-core/target/x86_64-pc-windows-gnu/release/dither_core.dll",
            source_dir .. "/../rust-core/target/release/dither_core.dll",
            "./dither_core.dll",
            "dither_core.dll",
        }) do
            candidates[#candidates + 1] = p
        end
    else
        local appdir = os.getenv("APPDIR")
        if appdir and appdir ~= "" then candidates[#candidates + 1] = appdir .. "/usr/lib/libdither_core.so" end
        for _, p in ipairs({
            source_dir .. "/../rust-core/target/release/libdither_core.so",
            source_dir .. "/../rust-core/target/debug/libdither_core.so",
            source_dir .. "/libdither_core.so",
            "./rust-core/target/release/libdither_core.so",
            "/app/lib/ditherall/libdither_core.so",
            "/usr/lib64/ditherall/libdither_core.so",
            "/usr/lib/ditherall/libdither_core.so",
            "/app/lib/undithered/libdither_core.so",
            "/app/lib/libdither_core.so",
            "/usr/lib64/undithered/libdither_core.so",
            "/usr/lib/undithered/libdither_core.so",
            "libdither_core.so",
        }) do
            candidates[#candidates + 1] = p
        end
    end
    local errs = {}
    for _, path in ipairs(candidates) do
        local ok, lib = pcall(ffi.load, path)
        if ok and lib then return lib, path
        else errs[#errs + 1] = path .. ": " .. tostring(lib) end
    end
    error("Could not load Rust " .. lib_name .. "!\nTried:\n" .. table.concat(errs, "\n"))
end

local C, lib_path = load_lib()

local function take_json(ptr)
    if ptr == nil then return nil end
    local s = ffi.string(ptr)
    C.ds_free_string(ptr)
    local ok, decoded = pcall(json.decode, s)
    if ok then return decoded end
    return nil
end

local Bridge = {}
Bridge.__index = Bridge
Bridge.lib_path = lib_path

local function release_obj(obj)
    if obj and obj.release then pcall(obj.release, obj) end
end

function Bridge.new()
    local self = setmetatable({}, Bridge)
    local ptr = C.ds_engine_new()
    assert(ptr ~= nil, "Failed to allocate Rust DitherEngine")
    self.ptr = ffi.gc(ptr, C.ds_engine_free)
    self.out_data = nil
    self.out_img = nil
    self._out_pool = {}
    self.orig_data = nil
    self.orig_img = nil
    self.orig_w = 0
    self.orig_h = 0
    self.orig_rev = -1
    self.w = 0
    self.h = 0
    self.preview_max_width = 960
    self:sync_textures()
    return self
end

function Bridge:set_preview_cap(max_w)
    self.preview_max_width = math.max(240, math.min(4096, math.floor(tonumber(max_w) or 960)))
    if self.ptr ~= nil then
        C.ds_set_preview_cap(self.ptr, self.preview_max_width)
    end
    return self.preview_max_width
end

function Bridge:set_interactive_drag(dragging)
    if self.ptr ~= nil then
        C.ds_set_interactive_drag(self.ptr, dragging and 1 or 0)
    end
end

function Bridge:destroy()
    if self._out_pool then
        for _, slot in pairs(self._out_pool) do
            release_obj(slot.img)
            release_obj(slot.data)
        end
        self._out_pool = {}
    end
    self.out_img, self.out_data = nil, nil
    release_obj(self.orig_img); release_obj(self.orig_data)
    self.orig_img, self.orig_data = nil, nil
    release_obj(self.scope_img); release_obj(self.scope_data)
    self.scope_img, self.scope_data = nil, nil
    release_obj(self.src_prev_img); release_obj(self.src_prev_data)
    self.src_prev_img, self.src_prev_data = nil, nil
    if self.ptr ~= nil then
        local ptr = self.ptr
        self.ptr = nil
        ffi.gc(ptr, nil)
        C.ds_engine_free(ptr)
    end
end

function Bridge:set_workspace_mode(is_video)
    local ok = C.ds_set_workspace_mode(self.ptr, is_video and 1 or 0) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:reset_project(w, h, fps, is_video)
    local ok = C.ds_reset_project(self.ptr, w or 1920, h or 1080, fps or 30.0, is_video and 1 or 0) == 1
    if ok then self:sync_textures() end
    return ok
end

local function normalize_channel(ch)
    if type(ch) ~= "table" then return end
    if type(ch.keys) == "table" then json.array(ch.keys) end
    if type(ch.modifiers) == "table" then
        json.array(ch.modifiers)
        for _, m in ipairs(ch.modifiers) do
            if type(m) == "table" and type(m.points) == "table" then
                json.array(m.points)
            end
        end
    end
end

local function normalize_glitch_module(m)
    if type(m) ~= "table" then return end
    if type(m.params) == "table" then json.object(m.params) end
    if type(m.string_params) == "table" then json.object(m.string_params) end
    if type(m.palette_srgb) == "table" then json.array(m.palette_srgb) end
    if type(m.fields) == "table" then json.array(m.fields) end
end

local function normalize_glitch_group(g)
    if type(g) ~= "table" then return end
    if type(g.reference_extent) == "table" then json.array(g.reference_extent) end
    if type(g.modules) == "table" then
        json.array(g.modules)
        for _, m in ipairs(g.modules) do
            normalize_glitch_module(m)
        end
    end
    if type(g.event_tracks) == "table" then
        json.array(g.event_tracks)
        for _, tr in ipairs(g.event_tracks) do
            if type(tr) == "table" then
                if type(tr.events) == "table" then
                    json.array(tr.events)
                    for _, ev in ipairs(tr.events) do
                        if type(ev) == "table" then
                            if type(ev.overrides) == "table" then json.object(ev.overrides) end
                            if type(ev.color) == "table" then json.array(ev.color) end
                        end
                    end
                end
                if type(tr.bindings) == "table" then json.array(tr.bindings) end
            end
        end
    end
    if type(g.failure_stages) == "table" then json.array(g.failure_stages) end
    if type(g.macros) == "table" then
        json.array(g.macros)
        for _, mac in ipairs(g.macros) do
            if type(mac) == "table" and type(mac.targets) == "table" then
                json.array(mac.targets)
            end
        end
    end
end

local function normalize_response_curve(rc)
    if type(rc) ~= "table" then return end
    if type(rc.knots) == "table" then json.array(rc.knots) end
end

local function normalize_field_bindings(list)
    if type(list) ~= "table" then return end
    json.array(list)
    for _, fb in ipairs(list) do
        if type(fb) == "table" then
            if type(fb.response_curve) == "table" then
                normalize_response_curve(fb.response_curve)
            end
            if type(fb.target_ref) == "table" and type(fb.target_ref.subobject) == "table" then
                json.array(fb.target_ref.subobject)
            end
        end
    end
end

local function normalize_modulation_studio(ms)
    if type(ms) ~= "table" then return end
    if type(ms.carriers) == "table" then
        json.array(ms.carriers)
        for _, c in ipairs(ms.carriers) do
            if type(c) == "table" then
                if type(c.color_srgb) == "table" then json.array(c.color_srgb) end
                if type(c.response_curve) == "table" then normalize_response_curve(c.response_curve) end
            end
        end
    end
    if type(ms.macros) == "table" then
        json.array(ms.macros)
        for _, m in ipairs(ms.macros) do
            if type(m) == "table" and type(m.targets) == "table" then
                json.array(m.targets)
                for _, t in ipairs(m.targets) do
                    if type(t) == "table" then
                        if type(t.curve) == "table" then normalize_response_curve(t.curve) end
                        if type(t.target) == "table" and type(t.target.subobject) == "table" then
                            json.array(t.target.subobject)
                        end
                    end
                end
            end
        end
    end
    if type(ms.routes) == "table" then normalize_field_bindings(ms.routes) end
    if type(ms.sampling) == "table" then json.object(ms.sampling) end
    if type(ms.glare) == "table" then json.object(ms.glare) end
end

local function normalize_transition(tr)
    if type(tr) ~= "table" then return end
    if type(tr.color) == "table" then json.array(tr.color) end
    if type(tr.glitch_group) == "table" then normalize_glitch_group(tr.glitch_group) end
end

-- Belt-and-suspenders guard: guarantee every EffectLayer's typed map/array fields
-- (`params`, `string_params`, `field_bindings`, `glitch_group`, `modulation_studio`) serialize with exact JSON shape (QA-002 / G-013 / CC-10).
local function normalize_effect_list(list)
    if type(list) ~= "table" then return end
    for _, l in ipairs(list) do
        if type(l) == "table" then
            if type(l.params) == "table" then json.object(l.params) end
            if type(l.string_params) == "table" then json.object(l.string_params) end
            if type(l.keyframes) == "table" then json.array(l.keyframes) end
            if type(l.gradient) == "table" then json.array(l.gradient) end
            if type(l.field_bindings) == "table" then normalize_field_bindings(l.field_bindings) end
            if type(l.animated_channels) == "table" then
                json.array(l.animated_channels)
                for _, ch in ipairs(l.animated_channels) do
                    normalize_channel(ch)
                end
            end
            if type(l.glitch_group) == "table" then
                normalize_glitch_group(l.glitch_group)
            end
            if type(l.modulation_studio) == "table" then
                normalize_modulation_studio(l.modulation_studio)
            end
        end
    end
end

local function normalize_image_layers(layers)
    if type(layers) ~= "table" then return end
    json.array(layers)
    for _, il in ipairs(layers) do
        if type(il) == "table" then
            normalize_effect_list(il.effects)
            if type(il.content) == "table" then
                if il.content.type == "group" and type(il.content.children) == "table" then
                    normalize_image_layers(il.content.children)
                elseif il.content.type == "generator" then
                    if type(il.content.params) == "table" then json.object(il.content.params) end
                    if type(il.content.string_params) == "table" then json.object(il.content.string_params) end
                end
            end
        end
    end
end

local function normalize_doc_shapes(doc)
    if type(doc) ~= "table" then return end
    normalize_effect_list(doc.master_fx)
    normalize_image_layers(doc.layers)
end

local function normalize_nle_shapes(nle)
    if type(nle) ~= "table" then return end
    normalize_effect_list(nle.effect_layers)
    normalize_effect_list(nle.image_effect_layers)
    if type(nle.tracks) == "table" then
        for _, tr in ipairs(nle.tracks) do
            if type(tr) == "table" then
                normalize_effect_list(tr.effects)
                if type(tr.clips) == "table" then
                    for _, c in ipairs(tr.clips) do
                        if type(c) == "table" then
                            normalize_effect_list(c.effects)
                            if type(c.transition_in) == "table" then
                                normalize_transition(c.transition_in)
                            end
                            if type(c.generator_params) == "table" then json.object(c.generator_params) end
                            if type(c.generator_string_params) == "table" then json.object(c.generator_string_params) end
                            if type(c.content) == "table" then
                                if type(c.content.params) == "table" then json.object(c.content.params) end
                                if type(c.content.string_params) == "table" then json.object(c.content.string_params) end
                            end
                        end
                    end
                end
            end
        end
    end
    normalize_doc_shapes(nle.image_doc)
    if type(nle.compositions) == "table" then
        json.array(nle.compositions)
        for _, c in ipairs(nle.compositions) do normalize_doc_shapes(c) end
    end
end

local function normalize_preset_shapes(preset)
    if type(preset) ~= "table" then return end
    if type(preset.tags) == "table" then json.array(preset.tags) end
    if type(preset.macros) == "table" then
        json.array(preset.macros)
        for _, m in ipairs(preset.macros) do
            if type(m) == "table" and type(m.bindings) == "table" then
                json.array(m.bindings)
            end
        end
    end
    if type(preset.stages) == "table" then
        json.array(preset.stages)
        for _, st in ipairs(preset.stages) do
            if type(st) == "table" and type(st.layer) == "table" then
                local l = st.layer
                if type(l.params) == "table" then json.object(l.params) end
                if type(l.string_params) == "table" then json.object(l.string_params) end
                if type(l.keyframes) == "table" then json.array(l.keyframes) end
                if type(l.gradient) == "table" then json.array(l.gradient) end
                if type(l.field_bindings) == "table" then normalize_field_bindings(l.field_bindings) end
                if type(l.animated_channels) == "table" then
                    json.array(l.animated_channels)
                    for _, ch in ipairs(l.animated_channels) do normalize_channel(ch) end
                end
                if type(l.glitch_group) == "table" then
                    normalize_glitch_group(l.glitch_group)
                end
                if type(l.modulation_studio) == "table" then
                    normalize_modulation_studio(l.modulation_studio)
                end
            end
        end
    end
end

local function safe_encode(tbl)
    local ok, encoded = pcall(json.encode, tbl)
    if not ok then return nil, tostring(encoded) end
    return encoded, nil
end

local function safe_encode_obj(tbl)
    local t = (type(tbl) == "table") and tbl or {}
    if next(t) == nil then json.object(t) end
    return safe_encode(t)
end

function Bridge:get_catalog() return take_json(C.ds_get_catalog_json()) end
function Bridge:get_config() return take_json(C.ds_get_config_json(self.ptr)) end
function Bridge:get_evaluated_config() return take_json(C.ds_get_evaluated_config_json(self.ptr)) end

function Bridge:set_config(cfg)
    local payload, enc_err = safe_encode(cfg)
    if not payload then
        self.last_error = "Config encode error: " .. tostring(enc_err)
        return false, self.last_error
    end
    local ok = C.ds_set_config_json(self.ptr, payload) == 1
    if not ok then
        local st = self:get_status()
        self.last_error = (st and st.last_error and st.last_error ~= "") and st.last_error or "Config rejected by backend"
        return false, self.last_error
    end
    self.last_error = nil
    return true, nil
end

local function alias_active_comp(nle)
    if type(nle) ~= "table" or type(nle.image_doc) ~= "table" or type(nle.compositions) ~= "table" then
        return nle
    end
    local cid = nle.image_doc.comp_id
    if not cid or cid == "" then cid = nle.active_comp_id end
    if not cid or cid == "" then return nle end
    for i, c in ipairs(nle.compositions) do
        if type(c) == "table" and c.comp_id == cid then
            nle.compositions[i] = nle.image_doc
            break
        end
    end
    return nle
end

function Bridge:get_nle() return alias_active_comp(take_json(C.ds_get_nle_json(self.ptr))) end

function Bridge:set_nle(nle)
    normalize_nle_shapes(nle)
    local payload, enc_err = safe_encode(nle)
    if not payload then
        self.last_error = "NLE encode error: " .. tostring(enc_err)
        return false, self.last_error
    end
    local ok = C.ds_set_nle_json(self.ptr, payload) == 1
    if not ok then
        local st = self:get_status()
        self.last_error = (st and st.last_error and st.last_error ~= "") and st.last_error or "NLE JSON rejected by backend"
        return false, self.last_error
    end
    self.last_error = nil
    return true, nil
end

function Bridge:nle_add_track() return tonumber(C.ds_nle_add_track(self.ptr)) end

function Bridge:nle_delete_track(track_idx_0)
    local ok = C.ds_nle_delete_track(self.ptr, track_idx_0) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:nle_add_clip(track_idx_0, path, start_frame)
    local id = tonumber(C.ds_nle_add_clip(self.ptr, track_idx_0, path, start_frame or 0))
    if id > 0 then self:sync_textures() end
    return id
end

function Bridge:nle_split_clip(track_idx_0, clip_id, playhead)
    local nid = tonumber(C.ds_nle_split_clip(self.ptr, track_idx_0, clip_id, playhead))
    if nid > 0 then self:sync_textures() end
    return nid
end

function Bridge:nle_delete_clip(track_idx_0, clip_id, ripple)
    local ok = C.ds_nle_delete_clip(self.ptr, track_idx_0, clip_id, ripple and 1 or 0) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:nle_start_export(opts)
    local payload = safe_encode_obj(opts)
    if not payload then return false end
    return C.ds_nle_start_export(self.ptr, payload) == 1
end

function Bridge:render()
    local ok = C.ds_render(self.ptr) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:sync_textures()
    local w = tonumber(C.ds_get_output_width(self.ptr))
    local h = tonumber(C.ds_get_output_height(self.ptr))
    if w <= 0 or h <= 0 then return end

    -- Reuse up to 2 cached (ImageData, Image) pairs (e.g. full-res + drag proxy) to avoid reallocating 33+ MB textures!
    local byte_len = w * h * 4
    local key = tostring(w) .. "x" .. tostring(h)
    local slot = self._out_pool and self._out_pool[key]
    if not slot then
        local data = love.image.newImageData(w, h)
        if C.ds_copy_output_rgba(self.ptr, ffi.cast("uint8_t*", data:getFFIPointer()), byte_len) ~= 1 then
            release_obj(data)
            return
        end
        local img = love.graphics.newImage(data)
        img:setFilter("nearest", "nearest")
        if self._out_pool then
            local n = 0
            for _ in pairs(self._out_pool) do n = n + 1 end
            if n >= 2 then
                for _, old in pairs(self._out_pool) do
                    release_obj(old.img)
                    release_obj(old.data)
                end
                self._out_pool = {}
            end
        else
            self._out_pool = {}
        end
        slot = { data = data, img = img }
        self._out_pool[key] = slot
    else
        if C.ds_copy_output_rgba(self.ptr, ffi.cast("uint8_t*", slot.data:getFFIPointer()), byte_len) ~= 1 then
            return
        end
        slot.img:replacePixels(slot.data)
    end
    self.w = w
    self.h = h
    self.out_data = slot.data
    self.out_img = slot.img
end

-- Lazily sync `orig_img` ONLY when Compare mode is active (cuts OpenGL upload bandwidth in half during editing & video playback!)
function Bridge:ensure_orig_texture()
    local orev = tonumber(C.ds_get_orig_rev(self.ptr)) or 0
    local ow = tonumber(C.ds_get_orig_width(self.ptr)) or 0
    local oh = tonumber(C.ds_get_orig_height(self.ptr)) or 0
    if ow > 0 and oh > 0 and (orev ~= self.orig_rev or ow ~= self.orig_w or oh ~= self.orig_h or not self.orig_img) then
        local obytes = ow * oh * 4
        if ow ~= self.orig_w or oh ~= self.orig_h or not self.orig_data then
            release_obj(self.orig_img)
            release_obj(self.orig_data)
            self.orig_img, self.orig_data = nil, nil
            local ndata = love.image.newImageData(ow, oh)
            if C.ds_copy_original_rgba(self.ptr, ffi.cast("uint8_t*", ndata:getFFIPointer()), obytes) ~= 1 then
                release_obj(ndata)
                return self.orig_img
            end
            self.orig_w = ow
            self.orig_h = oh
            self.orig_data = ndata
            self.orig_img = love.graphics.newImage(ndata)
            self.orig_img:setFilter("linear", "nearest")
        else
            if C.ds_copy_original_rgba(self.ptr, ffi.cast("uint8_t*", self.orig_data:getFFIPointer()), obytes) ~= 1 then
                return self.orig_img
            end
            self.orig_img:replacePixels(self.orig_data)
        end
        self.orig_rev = orev
    end
    return self.orig_img
end

function Bridge:load_test_pattern(w, h)
    local ok = C.ds_load_test_pattern(self.ptr, w or 960, h or 640) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:load_image(path)
    local ok = C.ds_load_image(self.ptr, path) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:load_video(path, max_preview_width)
    local cap = max_preview_width or self.preview_max_width or 960
    local ok = C.ds_load_video(self.ptr, path, cap) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:seek_video_frame(idx)
    local ok = C.ds_seek_video_frame(self.ptr, idx) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:load_custom_pattern(path)
    local ok = C.ds_load_custom_pattern(self.ptr, path) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:extract_palette(count, use_kmeans)
    local ok = C.ds_extract_palette(self.ptr, count or 16, use_kmeans and 1 or 0) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:import_palette(path)
    local ok = C.ds_import_palette_file(self.ptr, path) == 1
    if ok then self:sync_textures() end
    return ok
end

function Bridge:export_palette_gpl(path, name) return C.ds_export_palette_gpl(self.ptr, path, name or "DitherStudio") == 1 end
function Bridge:save_image(path) return C.ds_save_image(self.ptr, path) == 1 end
function Bridge:start_video_export(opts)
    local payload = safe_encode_obj(opts)
    if not payload then return false end
    return C.ds_start_video_export(self.ptr, payload) == 1
end
function Bridge:cancel_video_export() C.ds_cancel_video_export(self.ptr) end
function Bridge:get_video_export_status() return take_json(C.ds_get_video_export_status_json(self.ptr)) end
function Bridge:get_status() return take_json(C.ds_get_status_json(self.ptr)) end
function Bridge:get_histogram() return take_json(C.ds_get_histogram_json(self.ptr)) end

function Bridge:render_algo_preview(algo_id, w, h)
    w = math.max(16, math.min(2048, math.floor(tonumber(w) or 180)))
    h = math.max(16, math.min(2048, math.floor(tonumber(h) or 114)))
    local data = love.image.newImageData(w, h)
    local ok = C.ds_render_algo_preview(algo_id, w, h, ffi.cast("uint8_t*", data:getFFIPointer()), w * h * 4) == 1
    if not ok then release_obj(data); return nil end
    local img = love.graphics.newImage(data)
    release_obj(data)
    img:setFilter("nearest", "nearest")
    return img
end

-- Studio v2 Bridge methods
local function take_str(ptr)
    if ptr == nil then return "" end
    local s = ffi.string(ptr)
    C.ds_free_string(ptr)
    return s
end

function Bridge:push_undo(label)
    return tonumber(C.ds_push_undo(self.ptr, label or "Edit"))
end

function Bridge:undo()
    local lbl = take_str(C.ds_undo(self.ptr))
    if lbl ~= "" then self:sync_textures() end
    return lbl
end

function Bridge:redo()
    local lbl = take_str(C.ds_redo(self.ptr))
    if lbl ~= "" then self:sync_textures() end
    return lbl
end

function Bridge:nle_command(cmd_tbl)
    if type(cmd_tbl) == "table" then
        if type(cmd_tbl.transition) == "table" then normalize_transition(cmd_tbl.transition) end
        if type(cmd_tbl.clip) == "table" then
            normalize_effect_list(cmd_tbl.clip.effects)
            if type(cmd_tbl.clip.transition_in) == "table" then
                normalize_transition(cmd_tbl.clip.transition_in)
            end
        end
    end
    local payload, enc_err = safe_encode_obj(cmd_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    local res = take_json(C.ds_nle_command_json(self.ptr, payload))
    if res and res.ok then self:sync_textures() end
    return res
end

function Bridge:get_presets_v2()
    return take_json(C.ds_get_presets_v2_json(self.ptr))
end

function Bridge:save_preset_v2(preset_tbl)
    normalize_preset_shapes(preset_tbl)
    local payload, enc_err = safe_encode(preset_tbl)
    if not payload then return { ok = false, error = enc_err } end
    return take_json(C.ds_save_preset_v2_json(self.ptr, payload))
end

function Bridge:toggle_preset_favorite(preset_id)
    if not self.ptr or not preset_id or preset_id == "" then return nil end
    local r = tonumber(C.ds_toggle_preset_favorite(self.ptr, tostring(preset_id)))
    if r == 1 then return true elseif r == 0 then return false end
    return nil
end

function Bridge:delete_preset_v2(preset_id)
    return C.ds_delete_preset_v2(self.ptr, preset_id) == 1
end

function Bridge:parse_preset_json(raw_str)
    return take_json(C.ds_parse_preset_json(raw_str))
end

function Bridge:instantiate_preset_v2(preset_tbl)
    normalize_preset_shapes(preset_tbl)
    local payload, enc_err = safe_encode(preset_tbl)
    if not payload then return { ok = false, error = enc_err } end
    return take_json(C.ds_instantiate_preset_v2_json(self.ptr, payload))
end

function Bridge:probe_audio(path)
    return take_json(C.ds_probe_audio_json(path or ""))
end

function Bridge:render_preset_draft(preset_tbl, use_current_image, w, h)
    w = math.max(16, math.min(2048, math.floor(tonumber(w) or 480)))
    h = math.max(16, math.min(2048, math.floor(tonumber(h) or 320)))
    normalize_preset_shapes(preset_tbl)
    local payload = safe_encode(preset_tbl)
    if not payload then return nil end
    local data = love.image.newImageData(w, h)
    local ok = C.ds_render_preset_draft(
        self.ptr, payload, use_current_image and 1 or 0,
        w, h, ffi.cast("uint8_t*", data:getFFIPointer()), w * h * 4
    ) == 1
    if not ok then release_obj(data); return nil end
    local img = love.graphics.newImage(data)
    release_obj(data)
    img:setFilter("nearest", "nearest")
    return img
end

function Bridge:render_preset_draft_at_frame(preset_tbl, use_current_image, frame_idx, w, h)
    w = math.max(16, math.min(2048, math.floor(tonumber(w) or 480)))
    h = math.max(16, math.min(2048, math.floor(tonumber(h) or 320)))
    local fi = math.max(0, math.floor(tonumber(frame_idx) or 0))
    normalize_preset_shapes(preset_tbl)
    local payload = safe_encode(preset_tbl)
    if not payload then return nil end
    local data = love.image.newImageData(w, h)
    local ok_sym, ok_res = pcall(function()
        return C.ds_render_preset_draft_at_frame(
            self.ptr, payload, use_current_image and 1 or 0,
            fi, w, h, ffi.cast("uint8_t*", data:getFFIPointer()), w * h * 4
        ) == 1
    end)
    local ok = ok_sym and ok_res
    if not ok_sym then
        ok = C.ds_render_preset_draft(
            self.ptr, payload, use_current_image and 1 or 0,
            w, h, ffi.cast("uint8_t*", data:getFFIPointer()), w * h * 4
        ) == 1
    end
    if not ok then release_obj(data); return nil end
    local img = love.graphics.newImage(data)
    release_obj(data)
    img:setFilter("nearest", "nearest")
    return img
end

function Bridge:render_scope(kind_idx, w, h, rev_key)
    w = math.max(16, math.min(2048, math.floor(tonumber(w) or 220)))
    h = math.max(16, math.min(2048, math.floor(tonumber(h) or 110)))
    local sig = tostring(rev_key or "") .. ":" .. tostring(kind_idx or 0) .. ":" .. tostring(w) .. "x" .. tostring(h)
    if rev_key ~= nil and self.scope_img and self._scope_sig == sig then
        return self.scope_img
    end
    if not self.scope_data or self.scope_w ~= w or self.scope_h ~= h then
        release_obj(self.scope_img)
        release_obj(self.scope_data)
        self.scope_w, self.scope_h = w, h
        self.scope_data = love.image.newImageData(w, h)
        self.scope_img = nil
    end
    local ok = C.ds_render_scope_rgba(self.ptr, kind_idx or 0, w, h, ffi.cast("uint8_t*", self.scope_data:getFFIPointer()), w * h * 4) == 1
    if not ok then return nil end
    if not self.scope_img then
        self.scope_img = love.graphics.newImage(self.scope_data)
        self.scope_img:setFilter("nearest", "nearest")
    else
        self.scope_img:replacePixels(self.scope_data)
    end
    self._scope_sig = sig
    return self.scope_img
end

function Bridge:format_timecode(frame, fps_rat, drop_frame)
    return take_str(C.ds_format_timecode(frame or 0, fps_rat or "30/1", drop_frame and 1 or 0))
end

function Bridge:parse_timecode(tc_str, fps_rat)
    return tonumber(C.ds_parse_timecode(tc_str or "0", fps_rat or "30/1"))
end

function Bridge:get_audio_peaks(path)
    return take_json(C.ds_get_audio_peaks_json(self.ptr, path or "")) or {}
end

function Bridge:enqueue_export(req_tbl)
    local payload = safe_encode_obj(req_tbl)
    if not payload then return 0 end
    return tonumber(C.ds_enqueue_export_json(self.ptr, payload))
end

function Bridge:get_export_queue()
    return take_json(C.ds_get_export_queue_json(self.ptr)) or {}
end

function Bridge:cancel_export_job(job_id)
    return C.ds_cancel_export_job(self.ptr, job_id) == 1
end

function Bridge:clear_finished_exports()
    C.ds_clear_finished_exports(self.ptr)
end

-- Studio v3 Bridge methods (Redesign)
function Bridge:new_project_from_template(req_tbl)
    local payload, enc_err = safe_encode_obj(req_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    local res = take_json(C.ds_new_project_from_template(self.ptr, payload))
    if res and res.ok then self:sync_textures() end
    return res
end

function Bridge:save_project_dith(path, workspace_tab)
    return take_json(C.ds_save_project_dith(self.ptr, path or "", workspace_tab or "image"))
end

function Bridge:load_project_dith(path)
    local res = take_json(C.ds_load_project_dith(self.ptr, path or ""))
    if res and res.ok then self:sync_textures() end
    return res
end

function Bridge:collect_project(dest_dir, workspace_tab)
    return take_json(C.ds_collect_project_json(self.ptr, dest_dir or "", workspace_tab or "image"))
end

function Bridge:relink_media(mapping_tbl)
    local tbl = mapping_tbl or {}
    json.object(tbl)
    local payload, enc_err = safe_encode(tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    local res = take_json(C.ds_relink_media_json(self.ptr, payload))
    if res and res.ok then self:sync_textures() end
    return res
end

function Bridge:get_missing_media()
    return take_json(C.ds_get_missing_media_json(self.ptr)) or {}
end

function Bridge:write_autosave_snapshot(workspace_tab)
    return take_json(C.ds_write_autosave_snapshot(self.ptr, workspace_tab or "image"))
end

function Bridge:scan_recovery()
    return take_json(C.ds_scan_recovery_json(self.ptr)) or {}
end

function Bridge:recover_session(snapshot_path)
    local res = take_json(C.ds_recover_session_json(self.ptr, snapshot_path or ""))
    if res and res.ok then self:sync_textures() end
    return res
end

function Bridge:dismiss_recovery(project_id, session_id)
    return C.ds_dismiss_recovery(self.ptr, project_id or "", session_id or "") == 1
end

function Bridge:mark_clean_exit()
    C.ds_mark_clean_exit(self.ptr)
end

function Bridge:get_recent_projects()
    return take_json(C.ds_get_recent_projects_json(self.ptr)) or {}
end

function Bridge:recent_project_action(action, path)
    return C.ds_recent_project_action(self.ptr, action or "", path or "") == 1
end

function Bridge:get_preferences()
    return take_json(C.ds_get_preferences_json(self.ptr)) or {}
end

function Bridge:set_preferences(prefs_tbl)
    if type(prefs_tbl) == "table" then
        if type(prefs_tbl.shortcuts) == "table" and type(prefs_tbl.shortcuts.custom_bindings) == "table" then
            json.object(prefs_tbl.shortcuts.custom_bindings)
        end
        if type(prefs_tbl.appearance) == "table" and type(prefs_tbl.appearance.clip_colors) == "table" then
            json.object(prefs_tbl.appearance.clip_colors)
        end
    end
    local payload, enc_err = safe_encode_obj(prefs_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    return take_json(C.ds_set_preferences_json(self.ptr, payload))
end

function Bridge:reset_preferences_category(cat)
    return take_json(C.ds_reset_preferences_category(self.ptr, cat or "all"))
end

function Bridge:export_preferences_to(path)
    return take_json(C.ds_export_preferences_to(self.ptr, path or ""))
end

function Bridge:import_preferences_from(path)
    return take_json(C.ds_import_preferences_from(self.ptr, path or ""))
end

function Bridge:mix_audio_samples(start_sample, num_samples, sample_rate, out_f32, out_peak_l, out_peak_r)
    return tonumber(C.ds_mix_audio_samples(
        self.ptr,
        ffi.cast("int64_t", math.floor(start_sample or 0)),
        math.max(0, math.floor(num_samples or 0)),
        math.max(8000, math.floor(sample_rate or 48000)),
        out_f32,
        out_peak_l,
        out_peak_r
    )) or 0
end

function Bridge:generate_test_tone(sample_rate, out_f32, num_samples)
    return tonumber(C.ds_generate_test_tone(
        math.max(8000, math.floor(sample_rate or 48000)),
        out_f32,
        math.max(0, math.floor(num_samples or 0))
    )) or 0
end

function Bridge:get_cache_stats()
    local ok, res = pcall(function() return take_json(C.ds_get_cache_stats_json(self.ptr)) end)
    return (ok and res) or {}
end

function Bridge:purge_caches(which)
    local ok, res = pcall(function() return take_json(C.ds_purge_caches(self.ptr, which or "ram")) end)
    return (ok and res) or { ok = false }
end

function Bridge:get_gpu_info()
    return take_json(C.ds_get_gpu_info_json(self.ptr)) or {}
end

function Bridge:rescan_gpu()
    local ok, ptr = pcall(function() return C.ds_rescan_gpu_json(self.ptr) end)
    if ok then return take_json(ptr) or {} end
    return self:get_gpu_info()
end

function Bridge:composition_command(cmd_tbl)
    local payload, enc_err = safe_encode_obj(cmd_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    local res = take_json(C.ds_composition_command_json(self.ptr, payload))
    if res and res.ok then self:sync_textures() end
    return res
end

function Bridge:get_motion_presets(period_frames, cycles)
    return take_json(C.ds_get_motion_presets_json(period_frames or 150, cycles or 1)) or {}
end

function Bridge:validate_loop(period_frames, fps)
    return take_json(C.ds_validate_loop_json(self.ptr, period_frames or 150, fps or 30.0))
end

function Bridge:validate_loop_range(req_tbl)
    local payload, enc_err = safe_encode(req_tbl or {})
    if not payload then
        return { certification = "not_certified", error = "Loop validation encode error: " .. tostring(enc_err) }
    end
    return take_json(C.ds_validate_loop_range_json(self.ptr, payload))
end

function Bridge:eval_expression(expr, ctx_tbl)
    local payload, enc_err = safe_encode_obj(ctx_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    return take_json(C.ds_eval_expression_json(expr or "", payload))
end

local READONLY_ANIM_OPS = {
    list_animatable_properties = true,
    check_recipe_compat = true,
    eval_effect_channels = true,
}

function Bridge:animation_command(cmd_tbl)
    local cmd = {}
    if type(cmd_tbl) == "table" then
        for k, v in pairs(cmd_tbl) do
            cmd[k] = v
        end
    end
    if cmd.comp_id ~= nil then
        local cid = tostring(cmd.comp_id)
        if cid ~= "" then
            cmd.comp_id = cid
        else
            cmd.comp_id = nil
        end
    end
    if cmd.clip_id ~= nil then
        local cid_num = tonumber(cmd.clip_id)
        if cid_num and cid_num > 0 then
            cmd.clip_id = math.floor(cid_num)
        else
            cmd.clip_id = nil
        end
    end
    if type(cmd.channel) == "table" then
        normalize_channel(cmd.channel)
    end
    json.object(cmd)
    local payload, enc_err = safe_encode(cmd)
    if not payload then
        return { ok = false, error = "Animation command encode error: " .. tostring(enc_err) }
    end
    local res = take_json(C.ds_animation_command_json(self.ptr, payload))
    if res and res.ok and not READONLY_ANIM_OPS[cmd.op] then
        self:sync_textures()
    end
    return res
end

function Bridge:list_animatable_properties(req_tbl)
    local cmd = {}
    if type(req_tbl) == "table" then
        for k, v in pairs(req_tbl) do
            cmd[k] = v
        end
    end
    cmd.op = "list_animatable_properties"
    return self:animation_command(cmd)
end

function Bridge:change_dither_algorithm(req_tbl)
    local cmd = {}
    if type(req_tbl) == "table" then
        for k, v in pairs(req_tbl) do
            cmd[k] = v
        end
    end
    cmd.op = "change_dither_algorithm"
    return self:animation_command(cmd)
end

function Bridge:extract_palette_scoped(count, use_kmeans)
    return take_json(C.ds_extract_palette_scoped_json(self.ptr, count or 16, use_kmeans and 1 or 0))
end

function Bridge:export_image_spec(spec_tbl)
    local payload, enc_err = safe_encode_obj(spec_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    return take_json(C.ds_export_image_spec_json(self.ptr, payload))
end

function Bridge:inspect_color_systems(r, g, b)
    local rr = math.max(0, math.min(255, math.floor((tonumber(r) or 0) + 0.5)))
    local gg = math.max(0, math.min(255, math.floor((tonumber(g) or 0) + 0.5)))
    local bb = math.max(0, math.min(255, math.floor((tonumber(b) or 0) + 0.5)))
    return take_json(C.ds_inspect_color_systems_json(rr, gg, bb))
end

function Bridge:render_source_preview(source_key, frame_idx, w, h, rev_key)
    w = math.max(16, math.min(2048, math.floor(tonumber(w) or 480)))
    h = math.max(16, math.min(2048, math.floor(tonumber(h) or 270)))
    local sig = tostring(source_key or "") .. ":" .. tostring(frame_idx or 0) .. ":" .. tostring(rev_key or 0) .. ":" .. tostring(w) .. "x" .. tostring(h)
    if self.src_prev_img and self._src_prev_sig == sig then
        return self.src_prev_img
    end
    if not self.src_prev_data or self.src_prev_w ~= w or self.src_prev_h ~= h then
        release_obj(self.src_prev_img)
        release_obj(self.src_prev_data)
        self.src_prev_w, self.src_prev_h = w, h
        self.src_prev_data = love.image.newImageData(w, h)
        self.src_prev_img = nil
    end
    local ok = C.ds_render_source_preview(
        self.ptr, source_key or "", frame_idx or 0, w, h,
        ffi.cast("uint8_t*", self.src_prev_data:getFFIPointer()), w * h * 4
    ) == 1
    if not ok then return nil end
    if not self.src_prev_img then
        self.src_prev_img = love.graphics.newImage(self.src_prev_data)
        self.src_prev_img:setFilter("linear", "linear")
    else
        self.src_prev_img:replacePixels(self.src_prev_data)
    end
    self._src_prev_sig = sig
    return self.src_prev_img
end

function Bridge:export_svg(req_tbl)
    local payload, enc_err = safe_encode_obj(req_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    return take_json(C.ds_export_svg_json(self.ptr, payload))
end

function Bridge:export_riso_plates(req_tbl)
    local payload, enc_err = safe_encode_obj(req_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    return take_json(C.ds_export_riso_plates_json(self.ptr, payload))
end

function Bridge:export_high_bitdepth(req_tbl)
    local payload, enc_err = safe_encode_obj(req_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    return take_json(C.ds_export_high_bitdepth_json(self.ptr, payload))
end

function Bridge:certify_loop(period_frames)
    return take_json(C.ds_certify_loop_json(self.ptr, period_frames or 60))
end

function Bridge:analyze_flash(sample_frames)
    return take_json(C.ds_analyze_flash_json(self.ptr, sample_frames or 24))
end

function Bridge:validate_shader_pkg(raw_json)
    return take_json(C.ds_validate_shader_pkg_json(raw_json or ""))
end

function Bridge:execute_custom_shader(raw_json)
    local res = take_json(C.ds_execute_custom_shader_json(self.ptr, raw_json or ""))
    if res and res.ok then self:sync_textures() end
    return res
end

function Bridge:labs_command(cmd_tbl)
    local payload, enc_err = safe_encode_obj(cmd_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    local res = take_json(C.ds_studio_labs_command_json(self.ptr, payload))
    if res and res.rendered then self:sync_textures() end
    return res
end

function Bridge:compile_signal_graph(graph_tbl)
    local payload, enc_err = safe_encode_obj(graph_tbl)
    if not payload then return { ok = false, error = "Encode error: " .. tostring(enc_err) } end
    return take_json(C.ds_compile_signal_graph_json(payload))
end

function Bridge:get_signal_stats()
    return take_json(C.ds_signal_stats_json(self.ptr))
end

local READONLY_GLITCH_OPS = {
    catalog = true,
    validate = true,
    presets = true,
    inspect = true,
}

function Bridge:glitch_command(cmd_tbl)
    local cmd = {}
    if type(cmd_tbl) == "table" then
        for k, v in pairs(cmd_tbl) do
            cmd[k] = v
        end
    end
    if cmd.comp_id ~= nil then
        local cid = tostring(cmd.comp_id)
        cmd.comp_id = (cid ~= "") and cid or nil
    end
    if cmd.clip_id ~= nil then
        local cid_num = tonumber(cmd.clip_id)
        cmd.clip_id = (cid_num and cid_num > 0) and math.floor(cid_num) or nil
    end
    if type(cmd.group) == "table" then normalize_glitch_group(cmd.group) end
    if type(cmd.glitch_group) == "table" then normalize_glitch_group(cmd.glitch_group) end
    if type(cmd.module) == "table" then normalize_glitch_module(cmd.module) end
    local payload, enc_err = safe_encode_obj(cmd)
    if not payload then
        return { ok = false, error = "Glitch command encode error: " .. tostring(enc_err) }
    end
    local ok_sym, ptr = pcall(function()
        return C.ds_glitch_command_json(self.ptr, payload)
    end)
    if not ok_sym then
        return { ok = false, error = "Glitch backend symbol unavailable: " .. tostring(ptr) }
    end
    local res = take_json(ptr)
    if res and res.ok and (res.rendered == true or not READONLY_GLITCH_OPS[cmd.op]) then
        self:sync_textures()
    end
    return res
end

local READONLY_EM_OPS = {
    list_presets = true,
    get_settings = true,
    get_telemetry = true,
    benchmark = true,
    render_frame_png = true,
}

function Bridge:em_command(cmd)
    if type(cmd) ~= "table" then
        return { ok = false, error = "Invalid Electronic Material command payload" }
    end
    local payload, enc_err = safe_encode_obj(cmd)
    if not payload then
        return { ok = false, error = "EM command encode error: " .. tostring(enc_err) }
    end
    local ok_sym, ptr = pcall(function()
        return C.ds_em_command_json(self.ptr, payload)
    end)
    if not ok_sym then
        return { ok = false, error = "EM backend symbol unavailable: " .. tostring(ptr) }
    end
    local res = take_json(ptr)
    if res and res.ok and not READONLY_EM_OPS[cmd.op] then
        self:sync_textures()
    end
    return res
end

function Bridge:cache_next_frame(range_start, range_end)
    local ok, ret = pcall(function()
        return C.ds_cache_next_frame(self.ptr, math.max(0, math.floor(range_start or 0)), math.max(0, math.floor(range_end or 0)))
    end)
    return ok and (ret == 1)
end

function Bridge:clear_preview_cache()
    pcall(function() C.ds_clear_preview_cache(self.ptr) end)
end

function Bridge:export_diagnostics()
    return take_json(C.ds_export_diagnostics_json(self.ptr))
end

function Bridge:updater_command(cmd)
    local payload, enc_err = safe_encode_obj(cmd or { op = "status" })
    if not payload then
        return { ok = false, error = "Updater encode error: " .. tostring(enc_err) }
    end
    local ok_sym, ptr = pcall(function()
        return C.ds_updater_command_json(self.ptr, payload)
    end)
    if not ok_sym then
        return { ok = false, error = "Updater backend symbol unavailable: " .. tostring(ptr) }
    end
    return take_json(ptr) or { ok = false, error = "Empty updater response" }
end

local READONLY_MS_OPS = {
    list_presets = true,
    get_preset = true,
    benchmark = true,
    render_png = true,
}

function Bridge:modulation_studio_command(cmd)
    if type(cmd) ~= "table" then
        return { ok = false, error = "Invalid Modulation Studio command payload" }
    end
    local payload, enc_err = safe_encode_obj(cmd)
    if not payload then
        return { ok = false, error = "Modulation Studio encode error: " .. tostring(enc_err) }
    end
    local ok_sym, ptr = pcall(function()
        return C.ds_modulation_studio_command_json(self.ptr, payload)
    end)
    if not ok_sym then
        return { ok = false, error = "Modulation Studio backend symbol unavailable: " .. tostring(ptr) }
    end
    local res = take_json(ptr)
    if res and res.ok and not READONLY_MS_OPS[cmd.op] then
        self:sync_textures()
    end
    return res
end

return Bridge
