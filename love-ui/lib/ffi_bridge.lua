-- LuaJIT FFI bridge to Rust `libdither_core.so` (Image + Shotcut-style Multi-Track NLE + Layered FX)
local ffi = require("ffi")
local json = require("lib.json")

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
]]

local function load_lib()
    local source_dir = love.filesystem.getSource()
    local candidates = {
        source_dir .. "/../rust-core/target/release/libdither_core.so",
        source_dir .. "/../rust-core/target/debug/libdither_core.so",
        source_dir .. "/libdither_core.so",
        "./rust-core/target/release/libdither_core.so",
        "libdither_core.so",
    }
    local errs = {}
    for _, path in ipairs(candidates) do
        local ok, lib = pcall(ffi.load, path)
        if ok and lib then return lib, path
        else errs[#errs + 1] = path .. ": " .. tostring(lib) end
    end
    error("Could not load Rust libdither_core.so!\nTried:\n" .. table.concat(errs, "\n"))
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

function Bridge.new()
    local self = setmetatable({}, Bridge)
    self.ptr = C.ds_engine_new()
    assert(self.ptr ~= nil, "Failed to allocate Rust DitherEngine")
    self.out_data = nil
    self.out_img = nil
    self.orig_data = nil
    self.orig_img = nil
    self.w = 0
    self.h = 0
    self:sync_textures()
    return self
end

function Bridge:destroy()
    if self.ptr ~= nil then
        C.ds_engine_free(self.ptr)
        self.ptr = nil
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

function Bridge:get_catalog() return take_json(C.ds_get_catalog_json()) end
function Bridge:get_config() return take_json(C.ds_get_config_json(self.ptr)) end
function Bridge:get_evaluated_config() return take_json(C.ds_get_evaluated_config_json(self.ptr)) end
function Bridge:set_config(cfg) return C.ds_set_config_json(self.ptr, json.encode(cfg)) == 1 end

function Bridge:get_nle() return take_json(C.ds_get_nle_json(self.ptr)) end
function Bridge:set_nle(nle) return C.ds_set_nle_json(self.ptr, json.encode(nle)) == 1 end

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
    return C.ds_nle_start_export(self.ptr, json.encode(opts)) == 1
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

    local byte_len = w * h * 4
    if w ~= self.w or h ~= self.h or not self.out_data then
        self.w = w
        self.h = h
        self.out_data = love.image.newImageData(w, h)
        self.orig_data = love.image.newImageData(w, h)
        C.ds_copy_output_rgba(self.ptr, ffi.cast("uint8_t*", self.out_data:getFFIPointer()), byte_len)
        C.ds_copy_original_rgba(self.ptr, ffi.cast("uint8_t*", self.orig_data:getFFIPointer()), byte_len)
        self.out_img = love.graphics.newImage(self.out_data)
        self.out_img:setFilter("nearest", "nearest")
        self.orig_img = love.graphics.newImage(self.orig_data)
        self.orig_img:setFilter("linear", "nearest")
    else
        C.ds_copy_output_rgba(self.ptr, ffi.cast("uint8_t*", self.out_data:getFFIPointer()), byte_len)
        C.ds_copy_original_rgba(self.ptr, ffi.cast("uint8_t*", self.orig_data:getFFIPointer()), byte_len)
        self.out_img:replacePixels(self.out_data)
        self.orig_img:replacePixels(self.orig_data)
    end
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
    local ok = C.ds_load_video(self.ptr, path, max_preview_width or 960) == 1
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
function Bridge:start_video_export(opts) return C.ds_start_video_export(self.ptr, json.encode(opts)) == 1 end
function Bridge:cancel_video_export() C.ds_cancel_video_export(self.ptr) end
function Bridge:get_video_export_status() return take_json(C.ds_get_video_export_status_json(self.ptr)) end
function Bridge:get_status() return take_json(C.ds_get_status_json(self.ptr)) end
function Bridge:get_histogram() return take_json(C.ds_get_histogram_json(self.ptr)) end

function Bridge:render_algo_preview(algo_id, w, h)
    w, h = w or 180, h or 114
    local data = love.image.newImageData(w, h)
    local ok = C.ds_render_algo_preview(algo_id, w, h, ffi.cast("uint8_t*", data:getFFIPointer()), w * h * 4) == 1
    if not ok then return nil end
    local img = love.graphics.newImage(data)
    img:setFilter("nearest", "nearest")
    return img
end

return Bridge
