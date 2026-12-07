-- Live Real-Time Audio Playback & Hot-Swappable Output Device Engine (SDL2 FFI + Rust PCM Mixer)
-- Uses SDL2 already linked in the LÖVE 11.5 process — zero extra dependencies, works on PipeWire,
-- PulseAudio, ALSA, JACK, WASAPI, and CoreAudio with live runtime device switching & A/V sync!
local ffi = require("ffi")

pcall(ffi.cdef, [[
    typedef uint32_t SDL_AudioDeviceID;
    typedef uint16_t SDL_AudioFormat;
    typedef void (*SDL_AudioCallback)(void* userdata, uint8_t* stream, int len);

    typedef struct SDL_AudioSpec {
        int freq;
        SDL_AudioFormat format;
        uint8_t channels;
        uint8_t silence;
        uint16_t samples;
        uint16_t padding;
        uint32_t size;
        SDL_AudioCallback callback;
        void* userdata;
    } SDL_AudioSpec;

    int SDL_InitSubSystem(uint32_t flags);
    void SDL_QuitSubSystem(uint32_t flags);
    uint32_t SDL_WasInit(uint32_t flags);
    int SDL_AudioInit(const char* driver_name);
    void SDL_AudioQuit(void);
    int SDL_GetNumAudioDrivers(void);
    const char* SDL_GetAudioDriver(int index);
    const char* SDL_GetCurrentAudioDriver(void);
    int SDL_GetNumAudioDevices(int iscapture);
    const char* SDL_GetAudioDeviceName(int index, int iscapture);
    SDL_AudioDeviceID SDL_OpenAudioDevice(
        const char* device,
        int iscapture,
        const SDL_AudioSpec* desired,
        SDL_AudioSpec* obtained,
        int allowed_changes
    );
    void SDL_PauseAudioDevice(SDL_AudioDeviceID dev, int pause_on);
    int SDL_QueueAudio(SDL_AudioDeviceID dev, const void* data, uint32_t len);
    uint32_t SDL_GetQueuedAudioSize(SDL_AudioDeviceID dev);
    void SDL_ClearQueuedAudio(SDL_AudioDeviceID dev);
    void SDL_CloseAudioDevice(SDL_AudioDeviceID dev);
    const char* SDL_GetError(void);
]])

local SDL_INIT_AUDIO = 0x00000010
local AUDIO_F32LSB   = 0x8120 -- IEEE 32-bit float little-endian (native on x86_64/arm64)

local sdl = nil
local function load_sdl()
    if sdl ~= nil then return sdl end
    -- Prefer already-loaded process symbols (`ffi.C`) first inside LÖVE2D, then shared libs
    local ok_c = pcall(function() return ffi.C.SDL_GetNumAudioDrivers end)
    if ok_c then
        sdl = ffi.C
        return sdl
    end
    for _, libname in ipairs({ "SDL2-2.0.so.0", "SDL2", "libSDL2.dylib", "SDL2.dll" }) do
        local ok, lib = pcall(ffi.load, libname)
        if ok and lib then
            sdl = lib
            return sdl
        end
    end
    sdl = false
    return false
end

local AudioEngine = {
    initialized = false,
    dev_id = 0,
    active_driver = "none",
    active_device = "System Default",
    sample_rate = 48000,
    buffer_size = 1024,
    last_error = nil,
    drivers = {},
    output_devices = {},
    input_devices = {},
    muted_by_focus = false,
    _playing = false,
    _cursor_sample = 0,
    _last_frame = -1,
    _pcm_buf = nil,
    _pcm_cap_frames = 0,
    _peak_l = ffi.new("float[1]"),
    _peak_r = ffi.new("float[1]"),
    meter_l = 0.0,
    meter_r = 0.0,
    meter_peak_hold_l = 0.0,
    meter_peak_hold_r = 0.0,
    _peak_hold_t_l = 0.0,
    _peak_hold_t_r = 0.0,
    _cfg_sig = "",
    _last_scrub_frame = -1,
    _last_scrub_t = 0.0,
}

local function ensure_pcm_buf(frames)
    local need = math.max(1024, frames)
    if AudioEngine._pcm_buf == nil or AudioEngine._pcm_cap_frames < need then
        AudioEngine._pcm_buf = ffi.new("float[?]", need * 2)
        AudioEngine._pcm_cap_frames = need
    end
    return AudioEngine._pcm_buf
end

local function close_device()
    local S = load_sdl()
    if S and AudioEngine.dev_id and AudioEngine.dev_id > 0 then
        pcall(S.SDL_ClearQueuedAudio, AudioEngine.dev_id)
        pcall(S.SDL_CloseAudioDevice, AudioEngine.dev_id)
    end
    AudioEngine.dev_id = 0
end

function AudioEngine.rescan()
    local S = load_sdl()
    AudioEngine.drivers = {}
    AudioEngine.output_devices = {}
    AudioEngine.input_devices = {}
    if not S then
        AudioEngine.last_error = "SDL2 audio library unavailable"
        return AudioEngine.get_info()
    end

    local ndrv = tonumber(S.SDL_GetNumAudioDrivers()) or 0
    for i = 0, ndrv - 1 do
        local p = S.SDL_GetAudioDriver(i)
        if p ~= nil then
            local name = ffi.string(p)
            if name ~= "disk" and name ~= "dummy" then
                AudioEngine.drivers[#AudioEngine.drivers + 1] = name
            end
        end
    end

    if not AudioEngine.initialized then
        local rc = S.SDL_InitSubSystem(SDL_INIT_AUDIO)
        if rc == 0 then
            AudioEngine.initialized = true
        else
            local err_p = S.SDL_GetError()
            AudioEngine.last_error = err_p ~= nil and ffi.string(err_p) or "SDL_InitSubSystem(AUDIO) failed"
            return AudioEngine.get_info()
        end
    end

    local cur_p = S.SDL_GetCurrentAudioDriver()
    AudioEngine.active_driver = (cur_p ~= nil) and ffi.string(cur_p) or "none"

    local nout = tonumber(S.SDL_GetNumAudioDevices(0)) or 0
    for i = 0, nout - 1 do
        local p = S.SDL_GetAudioDeviceName(i, 0)
        if p ~= nil then
            AudioEngine.output_devices[#AudioEngine.output_devices + 1] = ffi.string(p)
        end
    end

    local nin = tonumber(S.SDL_GetNumAudioDevices(1)) or 0
    for i = 0, nin - 1 do
        local p = S.SDL_GetAudioDeviceName(i, 1)
        if p ~= nil then
            AudioEngine.input_devices[#AudioEngine.input_devices + 1] = ffi.string(p)
        end
    end

    return AudioEngine.get_info()
end

function AudioEngine.configure(audio_prefs, force_reopen)
    local S = load_sdl()
    if not S then
        AudioEngine.last_error = "SDL2 audio unavailable"
        return false
    end
    local ap = audio_prefs or {}
    local backend = tostring(ap.backend or "auto")
    local dev_name = tostring(ap.output_device or "default")
    local sr = tonumber(ap.sample_rate) or 48000
    local buf = tonumber(ap.buffer_size) or 1024
    local sig = string.format("%s|%s|%d|%d", backend, dev_name, sr, buf)

    if not force_reopen and sig == AudioEngine._cfg_sig and (backend == "disabled" or AudioEngine.dev_id > 0) then
        return true
    end
    AudioEngine._cfg_sig = sig
    AudioEngine.last_error = nil
    close_device()

    if backend == "disabled" then
        AudioEngine.active_device = "Disabled"
        return true
    end

    -- Switch SDL2 driver if requested explicitly
    local want_drv = (backend ~= "auto") and backend or nil
    if AudioEngine.initialized then
        local cur_p = S.SDL_GetCurrentAudioDriver()
        local cur_drv = (cur_p ~= nil) and ffi.string(cur_p) or ""
        if want_drv and cur_drv ~= want_drv then
            pcall(S.SDL_AudioQuit)
            AudioEngine.initialized = false
        end
    end
    if not AudioEngine.initialized then
        local rc
        if want_drv then
            rc = S.SDL_AudioInit(want_drv)
            if rc ~= 0 then
                -- Fallback gracefully to default auto driver if requested driver isn't present on this OS
                rc = S.SDL_InitSubSystem(SDL_INIT_AUDIO)
            end
        else
            rc = S.SDL_InitSubSystem(SDL_INIT_AUDIO)
        end
        if rc ~= 0 then
            local err_p = S.SDL_GetError()
            AudioEngine.last_error = err_p ~= nil and ffi.string(err_p) or "Failed to initialize audio driver"
            return false
        end
        AudioEngine.initialized = true
    end

    AudioEngine.rescan()

    local desired = ffi.new("SDL_AudioSpec[1]")
    local obtained = ffi.new("SDL_AudioSpec[1]")
    desired[0].freq = sr
    desired[0].format = AUDIO_F32LSB
    desired[0].channels = 2
    desired[0].samples = buf
    desired[0].callback = nil
    desired[0].userdata = nil

    local target_dev = (dev_name ~= "" and dev_name ~= "default") and dev_name or nil
    local did = S.SDL_OpenAudioDevice(target_dev, 0, desired, obtained, 0)
    if did == 0 and target_dev ~= nil then
        -- Requested device unplugged -> fall back automatically to System Default!
        did = S.SDL_OpenAudioDevice(nil, 0, desired, obtained, 0)
        if did > 0 then
            AudioEngine.last_error = "Device '" .. target_dev .. "' unavailable; fell back to System Default"
            target_dev = nil
        end
    end
    if did == 0 then
        local err_p = S.SDL_GetError()
        AudioEngine.last_error = err_p ~= nil and ffi.string(err_p) or "SDL_OpenAudioDevice failed"
        return false
    end

    AudioEngine.dev_id = tonumber(did) or 0
    AudioEngine.sample_rate = tonumber(obtained[0].freq) or sr
    AudioEngine.buffer_size = tonumber(obtained[0].samples) or buf
    AudioEngine.active_device = target_dev or ("System Default (" .. (AudioEngine.output_devices[1] or AudioEngine.active_driver) .. ")")
    S.SDL_PauseAudioDevice(AudioEngine.dev_id, 0)
    return true
end

function AudioEngine.stop()
    local S = load_sdl()
    AudioEngine._playing = false
    if S and AudioEngine.dev_id > 0 then
        pcall(S.SDL_ClearQueuedAudio, AudioEngine.dev_id)
    end
    AudioEngine.meter_l = 0.0
    AudioEngine.meter_r = 0.0
end

function AudioEngine.set_focus(focused, audio_prefs)
    local mute_bg = audio_prefs and (audio_prefs.mute_on_focus_lost == true)
    AudioEngine.muted_by_focus = (not focused) and mute_bg
    if AudioEngine.muted_by_focus then
        local S = load_sdl()
        if S and AudioEngine.dev_id > 0 then
            pcall(S.SDL_ClearQueuedAudio, AudioEngine.dev_id)
        end
    end
end

function AudioEngine.play_test_tone(bridge, audio_prefs)
    if not bridge then return false, "Engine not ready" end
    if AudioEngine.dev_id == 0 then
        AudioEngine.configure(audio_prefs, true)
    end
    local S = load_sdl()
    if not S or AudioEngine.dev_id == 0 then
        return false, AudioEngine.last_error or "No active audio device"
    end
    local sr = AudioEngine.sample_rate or 48000
    local n = math.floor(sr * 0.80)
    local buf = ensure_pcm_buf(n)
    local got = bridge:generate_test_tone(sr, buf, n)
    if got > 0 then
        S.SDL_ClearQueuedAudio(AudioEngine.dev_id)
        S.SDL_PauseAudioDevice(AudioEngine.dev_id, 0)
        S.SDL_QueueAudio(AudioEngine.dev_id, buf, got * 2 * 4)
        return true, "Playing stereo L -> R -> Center test tone on " .. tostring(AudioEngine.active_device)
    end
    return false, "Failed to synthesize test tone"
end

function AudioEngine.play_chime(bridge, audio_prefs)
    if not bridge or not audio_prefs then return end
    if tostring(audio_prefs.backend or "auto") == "disabled" then return end
    if AudioEngine.dev_id == 0 then
        AudioEngine.configure(audio_prefs, false)
    end
    local S = load_sdl()
    if not S or AudioEngine.dev_id == 0 then return end
    local sr = AudioEngine.sample_rate or 48000
    local n = math.floor(sr * 0.32)
    local buf = ensure_pcm_buf(n)
    local got = bridge:generate_test_tone(sr, buf, n)
    if got > 0 then
        S.SDL_PauseAudioDevice(AudioEngine.dev_id, 0)
        S.SDL_QueueAudio(AudioEngine.dev_id, buf, got * 2 * 4)
    end
end

-- Play a short scrubbed audio snippet when dragging the playhead across the timeline!
function AudioEngine.scrub_frame(bridge, frame_idx, fps, audio_prefs)
    if not bridge or AudioEngine.muted_by_focus then return end
    local ap = audio_prefs or {}
    local mode = ap.scrub_mode or "on"
    if mode == "off" then return end
    if mode == "shift_only" and not (love.keyboard.isDown("lshift") or love.keyboard.isDown("rshift")) then
        return
    end
    if tostring(ap.backend or "auto") == "disabled" then return end
    local fi = math.floor(frame_idx or 0)
    local now = love.timer and love.timer.getTime() or 0
    if fi == AudioEngine._last_scrub_frame and (now - AudioEngine._last_scrub_t) < 0.045 then
        return
    end
    AudioEngine._last_scrub_frame = fi
    AudioEngine._last_scrub_t = now

    if AudioEngine.dev_id == 0 then
        AudioEngine.configure(ap, false)
    end
    local S = load_sdl()
    if not S or AudioEngine.dev_id == 0 then return end

    local sr = AudioEngine.sample_rate or 48000
    local scrub_ms = math.max(20, math.min(120, tonumber(ap.scrub_ms) or 55))
    local n = math.max(256, math.floor(sr * (scrub_ms / 1000.0)))
    local start_sample = math.floor((fi / math.max(1.0, fps or 30.0)) * sr)
    local buf = ensure_pcm_buf(n)
    local got = bridge:mix_audio_samples(start_sample, n, sr, buf, AudioEngine._peak_l, AudioEngine._peak_r)
    if got > 0 then
        -- Apply quick 5ms fade-in/out to prevent scrub clicks
        local fade = math.min(math.floor(sr * 0.005), math.floor(got * 0.3))
        for i = 0, fade - 1 do
            local g = i / math.max(1, fade)
            buf[i * 2] = buf[i * 2] * g
            buf[i * 2 + 1] = buf[i * 2 + 1] * g
            local j = got - 1 - i
            buf[j * 2] = buf[j * 2] * g
            buf[j * 2 + 1] = buf[j * 2 + 1] * g
        end
        S.SDL_ClearQueuedAudio(AudioEngine.dev_id)
        S.SDL_PauseAudioDevice(AudioEngine.dev_id, 0)
        S.SDL_QueueAudio(AudioEngine.dev_id, buf, got * 2 * 4)
        AudioEngine.meter_l = tonumber(AudioEngine._peak_l[0]) or 0.0
        AudioEngine.meter_r = tonumber(AudioEngine._peak_r[0]) or 0.0
    end
end

-- Pump real-time audio blocks synced to the NLE playhead during playback/shuttle
function AudioEngine.update(dt, bridge, playing, cur_frame, fps, shuttle_speed, audio_prefs)
    local ap = audio_prefs or {}
    local hold_sec = tonumber(ap.meter_peak_hold_sec) or 1.5
    local now = love.timer and love.timer.getTime() or 0

    -- Decay meters smoothly
    local decay = math.exp(-math.max(0.001, dt or 0.016) * 8.0)
    AudioEngine.meter_l = AudioEngine.meter_l * decay
    AudioEngine.meter_r = AudioEngine.meter_r * decay
    if hold_sec > 0 then
        if now > AudioEngine._peak_hold_t_l then
            AudioEngine.meter_peak_hold_l = AudioEngine.meter_peak_hold_l * decay
        end
        if now > AudioEngine._peak_hold_t_r then
            AudioEngine.meter_peak_hold_r = AudioEngine.meter_peak_hold_r * decay
        end
    end

    local spd = tonumber(shuttle_speed) or 1.0
    local mute_shuttle = (math.abs(spd - 1.0) > 0.05) and (
        ap.shuttle_audio == false
        or (ap.shuttle_mute_above_2x ~= false and math.abs(spd) > 2.05)
        or spd < 0
    )

    if not playing or not bridge or AudioEngine.muted_by_focus or mute_shuttle or tostring(ap.backend or "auto") == "disabled" then
        if AudioEngine._playing then
            AudioEngine.stop()
        end
        return
    end

    if AudioEngine.dev_id == 0 then
        if not AudioEngine.configure(ap, false) then return end
    end
    local S = load_sdl()
    if not S or AudioEngine.dev_id == 0 then return end

    local sr = AudioEngine.sample_rate or 48000
    local offset_samples = math.floor(((tonumber(ap.av_sync_offset_ms) or 0) / 1000.0) * sr)
    local expected_sample = math.floor(((cur_frame or 0) / math.max(1.0, fps or 30.0)) * sr) + offset_samples
    if expected_sample < 0 then expected_sample = 0 end

    local bytes_per_frame = 8 -- 2ch * f32
    local queued_bytes = tonumber(S.SDL_GetQueuedAudioSize(AudioEngine.dev_id)) or 0
    local queued_frames = math.floor(queued_bytes / bytes_per_frame)

    -- Re-anchor immediately on play start, loop wrap, or >120ms A/V drift
    local play_pos_sample = AudioEngine._cursor_sample - queued_frames
    local drift_frames = math.abs(play_pos_sample - expected_sample)
    local max_drift = math.floor(sr * 0.12)
    if (not AudioEngine._playing) or (drift_frames > max_drift) then
        S.SDL_ClearQueuedAudio(AudioEngine.dev_id)
        AudioEngine._cursor_sample = expected_sample
        queued_frames = 0
        AudioEngine._playing = true
    end

    -- Keep 2..3 chunks queued ahead (~55..90ms) for zero underruns while staying tight to playhead
    local chunk = math.max(512, AudioEngine.buffer_size or 1024)
    local target_queue = math.max(chunk * 3, math.floor(sr * 0.085))
    local max_iters = 4
    while queued_frames < target_queue and max_iters > 0 do
        max_iters = max_iters - 1
        local buf = ensure_pcm_buf(chunk)
        local got = bridge:mix_audio_samples(AudioEngine._cursor_sample, chunk, sr, buf, AudioEngine._peak_l, AudioEngine._peak_r)
        if got <= 0 then break end
        S.SDL_QueueAudio(AudioEngine.dev_id, buf, got * bytes_per_frame)
        AudioEngine._cursor_sample = AudioEngine._cursor_sample + got
        queued_frames = queued_frames + got

        local pl = tonumber(AudioEngine._peak_l[0]) or 0.0
        local pr = tonumber(AudioEngine._peak_r[0]) or 0.0
        if pl > AudioEngine.meter_l then AudioEngine.meter_l = pl end
        if pr > AudioEngine.meter_r then AudioEngine.meter_r = pr end
        if pl >= AudioEngine.meter_peak_hold_l then
            AudioEngine.meter_peak_hold_l = pl
            AudioEngine._peak_hold_t_l = now + hold_sec
        end
        if pr >= AudioEngine.meter_peak_hold_r then
            AudioEngine.meter_peak_hold_r = pr
            AudioEngine._peak_hold_t_r = now + hold_sec
        end
    end
end

function AudioEngine.get_info()
    local sr = AudioEngine.sample_rate or 48000
    local bs = AudioEngine.buffer_size or 1024
    return {
        available = (load_sdl() ~= false),
        initialized = AudioEngine.initialized,
        active = (AudioEngine.dev_id > 0),
        active_driver = AudioEngine.active_driver,
        active_device = AudioEngine.active_device,
        sample_rate = sr,
        buffer_size = bs,
        latency_ms = (bs / math.max(1, sr)) * 1000.0,
        drivers = AudioEngine.drivers,
        output_devices = AudioEngine.output_devices,
        input_devices = AudioEngine.input_devices,
        last_error = AudioEngine.last_error,
        meter_l = AudioEngine.meter_l,
        meter_r = AudioEngine.meter_r,
    }
end

function AudioEngine.shutdown()
    close_device()
    local S = load_sdl()
    if S and AudioEngine.initialized then
        pcall(S.SDL_QuitSubSystem, SDL_INIT_AUDIO)
        AudioEngine.initialized = false
    end
end

return AudioEngine
