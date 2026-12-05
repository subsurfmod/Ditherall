-- Studio Labs Modal Drawer (SYN-037/SG-16, SYN-022/DSP-07/DSP-08, SYN-026, CT-03/05, IO-02/03/05)
-- Single optional dark-studio drawer; all backend calls route through dispatch("labs.<action>", payload).
local UI = require("lib.ui")

local Labs = {
    open = false, tab = "graph", scroll = 0, _max_scroll = 0, status_msg = nil,
    new_node_kind = "Blend", new_node_label = "", edge_from_sock = "out", edge_to_sock = "feedback", edge_delay = 1,
    shader_source = '{"id":"pkg_invert","name":"Invert Luma","version":"1.0","entry_point":"main","wgsl_source":"@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) id: vec3<u32>) { if (id.x >= u.width || id.y >= u.height) { return; } let idx = id.y * u.width + id.x; let p = src_buf[idx]; let r = 255u - (p & 255u); let g = 255u - ((p >> 8u) & 255u); let b = 255u - ((p >> 16u) & 255u); let a = p & 0xFF000000u; dst_buf[idx] = r | (g << 8u) | (b << 16u) | a; }","params":[]}',
    matrix_preset = "bayer4", matrix_csv = "0,8,2,10; 12,4,14,6; 3,11,1,9; 15,7,13,5", glyph_ramp = " .:-=+*#%@",
    diffusion_preset = "floyd", diffusion_csv = "1,0,7; -1,1,3; 0,1,5; 1,1,1", diffusion_serpentine = true,
    brush_enabled = false, brush_mode = "dither", brush_radius = 32, brush_hardness = 0.65, brush_opacity = 0.85,
    auto_armed = false, cue_name = "Cue 1", cue_morph_sec = 1.0, cue_selected = 1, local_cues = {},
    capture_device = "/dev/video0", capture_active = false, shared_monitor = false,
    osc_port = "9000", osc_active = false, osc_learn = false,
}

local NODE_KINDS = { "Source", "Wave", "FractalNoise", "Voronoi", "Plasma", "Blend", "Add", "Composite", "Dither", "Bloom", "CRT", "Probe", "Output" }
local IN_SOCKETS = { "in", "in_a", "in_b", "feedback", "mask", "guide" }
local OUT_SOCKETS = { "out", "image", "luma", "mask" }
local MATRIX_PRESETS = {
    { value = "bayer2", label = "Bayer 2x2", csv = "0,2; 3,1" },
    { value = "bayer4", label = "Bayer 4x4", csv = "0,8,2,10; 12,4,14,6; 3,11,1,9; 15,7,13,5" },
    { value = "halftone4", label = "Halftone 4x4 Dot", csv = "12,5,6,13; 4,0,1,7; 11,3,2,8; 15,10,9,14" },
    { value = "diag4", label = "Diagonal 4x4 Line", csv = "0,4,8,12; 12,0,4,8; 8,12,0,4; 4,8,12,0" },
    { value = "blue4", label = "Blue-Noise 4x4 Tile", csv = "9,3,13,6; 14,0,10,2; 5,11,4,15; 1,8,12,7" },
}
local DIFFUSION_PRESETS = {
    { value = "floyd", label = "Floyd-Steinberg", csv = "1,0,7; -1,1,3; 0,1,5; 1,1,1" },
    { value = "atkinson", label = "Atkinson (Sharp)", csv = "1,0,1; 2,0,1; -1,1,1; 0,1,1; 1,1,1; 0,2,1" },
    { value = "jjn", label = "Jarvis-Judice-Ninke", csv = "1,0,7; 2,0,5; -2,1,3; -1,1,5; 0,1,7; 1,1,5; 2,1,3" },
    { value = "sierra_lite", label = "Sierra Lite", csv = "1,0,2; -1,1,1; 0,1,1" },
}
local BRUSH_MODES = {
    { value = "dither", label = "Dither" }, { value = "effect", label = "Effect" },
    { value = "density", label = "Density" }, { value = "direction", label = "Direction" }, { value = "erase", label = "Erase" },
}
local TEXT_FIELDS = {
    labs_node_lbl = "new_node_label", labs_shader_src = "shader_source", labs_mat_csv = "matrix_csv",
    labs_glyph_ramp = "glyph_ramp", labs_diff_csv = "diffusion_csv", labs_cue_name = "cue_name", labs_osc_port = "osc_port",
}
local TABS = {
    { id = "graph", label = "Signal Graph" }, { id = "matrix", label = "Matrix / DSP" },
    { id = "brush", label = "Brush Mask" },   { id = "live",   label = "Live & Cues" },
}
local VALID_TABS = { graph = true, matrix = true, brush = true, live = true }

local function reset_graph()
    Labs.graph_nodes = {
        { id = "src", kind = "Source", label = "Source" },
        { id = "fx1", kind = "Dither", label = "Dither" },
        { id = "out", kind = "Output", label = "Output" },
    }
    Labs.graph_edges = {
        { from_node = "src", from_socket = "out", to_node = "fx1", to_socket = "in", delay_frames = 0 },
        { from_node = "fx1", from_socket = "out", to_node = "out", to_socket = "in", delay_frames = 0 },
    }
    Labs._next_node_n, Labs.edge_from, Labs.edge_to = 2, "fx1", "fx1"
end
reset_graph()

local function emit(dispatch, action, payload)
    if type(dispatch) == "function" then dispatch(action, payload) end
end
local function btn(id, label, x, y, w, h, opts)
    opts = opts or {}; opts.font = opts.font or UI.fonts.xs
    if opts.align == nil then opts.align = "center" end
    return UI.button(id, label, x, y, w, h, opts)
end
local function field_box(id, field, ph, x, y, w, h, opts)
    local _, cleared = UI.text_box(id, Labs[field], ph, x, y, w, h, opts)
    if cleared then Labs[field] = "" end
end
local function labeled_box(id, field, label, ph, x, y, w)
    love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_dim)
    love.graphics.print(UI.truncate(UI.fonts.xs, label, math.max(0, w)), math.floor(x), math.floor(y))
    field_box(id, field, ph, x, y + 16, w, 26)
    return y + 48
end
local function section(title, x, y, w)
    love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.accent or UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.xs, title, w), math.floor(x), math.floor(y))
    return y + 17
end
local function del_row(id, text, col, x, y, w)
    UI.set_color(UI.theme.surface); love.graphics.rectangle("fill", x, y, w, 24); UI.dotted_rect(x, y, w, 24)
    love.graphics.setFont(UI.fonts.xs); UI.set_color(col)
    love.graphics.print(UI.truncate(UI.fonts.xs, text, w - 60), x + 8, y + 5)
    return btn(id, "Del", x + w - 48, y + 2, 44, 20, { danger = true })
end

local function parse_matrix_csv(raw)
    local rows, cols = {}, nil
    for line in tostring(raw or ""):gmatch("[^;\n|]+") do
        local row = {}
        for tok in line:gmatch("[^,%s]+") do
            local n = tonumber(tok); if not n then return nil, "Non-numeric cell: " .. tok end
            row[#row + 1] = n
        end
        if #row > 0 then
            if cols and #row ~= cols then return nil, "Ragged row width" end
            cols, rows[#rows + 1] = #row, row
        end
    end
    if #rows == 0 or not cols then return nil, "Matrix is empty" end
    return { width = cols, height = #rows, rows = rows }, nil
end

local function parse_causal_taps(raw)
    local taps, wsum = {}, 0
    for seg in tostring(raw or ""):gmatch("[^;\n|]+") do
        local nums = {}
        for tok in seg:gmatch("[^,%s]+") do
            local n = tonumber(tok); if not n then return nil, "Bad token: " .. tok end
            nums[#nums + 1] = n
        end
        if #nums > 0 then
            if #nums ~= 3 then return nil, "Each tap needs dx,dy,weight" end
            local dx, dy, wt = math.floor(nums[1] + 0.5), math.floor(nums[2] + 0.5), nums[3]
            if dy < 0 or (dy == 0 and dx <= 0) then return nil, string.format("Non-causal tap (%d,%d)", dx, dy) end
            if wt <= 0 then return nil, "Weight must be > 0" end
            wsum = wsum + wt; taps[#taps + 1] = { dx = dx, dy = dy, weight = wt }
        end
    end
    if #taps == 0 or wsum <= 1e-6 then return nil, "Need >=1 causal tap with weight > 0" end
    return taps, nil, wsum
end

function Labs.show(tab)
    Labs.open = true; if tab and VALID_TABS[tab] then Labs.tab = tab end; Labs.scroll = 0
end
function Labs.close()
    Labs.open = false; if TEXT_FIELDS[UI.focused_input_id] then UI.focused_input_id = nil end
end
function Labs.handle_text(t)
    if not Labs.open then return false end
    if UI.num_edit_id then return UI.handle_numeric_text(t) end
    local f = TEXT_FIELDS[UI.focused_input_id]
    if f then
        local txt = (f == "osc_port") and tostring(t or ""):gsub("[^0-9]", "") or t
        if txt ~= "" then Labs[f] = UI.text_edit_insert(UI.focused_input_id, Labs[f], txt) end
    end
    return true
end
function Labs.handle_key(key)
    if not Labs.open then return false end
    if UI.num_edit_id then return UI.handle_numeric_key(key) end
    local f = TEXT_FIELDS[UI.focused_input_id]
    if f then
        local nv, handled, sub, can = UI.text_edit_key(UI.focused_input_id, Labs[f], key)
        Labs[f] = nv; if sub or can then UI.focused_input_id = nil end
        if handled then return true end
    end
    if key == "escape" then Labs.close() end
    return true
end

local function draw_graph_tab(x, y, w, dispatch)
    local half, bw3 = math.floor((w - 6) * 0.5), math.floor((w - 12) / 3)
    y = section("SIGNAL GRAPH GROUP (TYPED NODES + DELAYED FEEDBACK)", x, y, w)
    local nk, nch, nh = UI.select_list("labs_nkind", "Node Type", NODE_KINDS, Labs.new_node_kind, x, y, half)
    if nch then Labs.new_node_kind = nk end
    labeled_box("labs_node_lbl", "new_node_label", "Label", "Optional label…", x + half + 6, y + 2, w - half - 6)
    y = y + math.max(nh, 48) + 4

    if btn("labs_add_node", "+ Add Node", x, y, bw3, 26) then
        local id = "n" .. tostring(Labs._next_node_n); Labs._next_node_n = Labs._next_node_n + 1
        local lbl = (Labs.new_node_label ~= "") and Labs.new_node_label or Labs.new_node_kind
        Labs.graph_nodes[#Labs.graph_nodes + 1] = { id = id, kind = Labs.new_node_kind, label = lbl }
        if Labs.edge_from == "" then Labs.edge_from = id end; if Labs.edge_to == "" then Labs.edge_to = id end
        Labs.new_node_label, Labs.status_msg = "", "Added node " .. id .. " (" .. Labs.new_node_kind .. ")"
    end
    if btn("labs_compile_graph", "Compile & Preview", x + bw3 + 6, y, bw3, 26, { primary = true }) then
        emit(dispatch, "labs.compile_graph", { name = "studio_graph", nodes = Labs.graph_nodes, edges = Labs.graph_edges })
        Labs.status_msg = string.format("Compiled graph (%d nodes, %d edges)", #Labs.graph_nodes, #Labs.graph_edges)
    end
    if btn("labs_reset_graph", "Reset Graph", x + (bw3 + 6) * 2, y, w - (bw3 + 6) * 2, 26, { ghost = true }) then
        reset_graph(); Labs.status_msg = "Reset to starter Source -> Dither -> Output graph"
    end
    y = y + 32

    local node_opts = {}
    for i = 1, #Labs.graph_nodes do
        local nd = Labs.graph_nodes[i]
        node_opts[i] = { value = nd.id, label = nd.id .. " · " .. nd.kind }
        if del_row("labs_dn_" .. nd.id, string.format("[%s] %s — %s", nd.id, nd.kind, nd.label), UI.theme.text, x, y, w) then
            local rem = nd.id; table.remove(Labs.graph_nodes, i)
            for j = #Labs.graph_edges, 1, -1 do
                local e = Labs.graph_edges[j]; if e.from_node == rem or e.to_node == rem then table.remove(Labs.graph_edges, j) end
            end
            local fb = Labs.graph_nodes[1] and Labs.graph_nodes[1].id or ""
            if Labs.edge_from == rem then Labs.edge_from = fb end; if Labs.edge_to == rem then Labs.edge_to = fb end
            Labs.status_msg = "Removed node " .. rem; break
        end
        y = y + 26
    end

    y = y + 6; UI.dotted_hline(x, y, w); y = section("CONNECT EDGES (DELAY >= 1 = FEEDBACK)", x, y + 8, w)
    local ef, efch, efh = UI.select_list("labs_ef", "From Node", node_opts, Labs.edge_from, x, y, half)
    if efch then Labs.edge_from = ef end
    local et, etch, eth = UI.select_list("labs_et", "To Node", node_opts, Labs.edge_to, x + half + 6, y, w - half - 6)
    if etch then Labs.edge_to = et end
    y = y + math.max(efh, eth) + 2

    local efs, efsch, efsh = UI.select_list("labs_efs", "Out Socket", OUT_SOCKETS, Labs.edge_from_sock, x, y, half)
    if efsch then Labs.edge_from_sock = efs end
    local ets, etsch, etsh = UI.select_list("labs_ets", "In Socket", IN_SOCKETS, Labs.edge_to_sock, x + half + 6, y, w - half - 6)
    if etsch then Labs.edge_to_sock = ets end
    y = y + math.max(efsh, etsh) + 2

    local dv, dch, dh = UI.slider("labs_edelay", "Delay Frames (0=DAG, >=1=Feedback)", Labs.edge_delay, 0, 8, x, y, w - 116, { int = true, default = 0 })
    if dch then Labs.edge_delay = math.floor(dv) end
    local conn_h = math.min(26, math.max(20, dh - 4))
    local conn_y = math.floor(y + (dh - conn_h) * 0.5)
    if btn("labs_add_edge", "+ Connect", x + w - 108, conn_y, 108, conn_h, { disabled = #Labs.graph_nodes == 0 }) then
        Labs.graph_edges[#Labs.graph_edges + 1] = {
            from_node = Labs.edge_from, from_socket = Labs.edge_from_sock,
            to_node = Labs.edge_to, to_socket = Labs.edge_to_sock, delay_frames = Labs.edge_delay,
        }
        Labs.status_msg = string.format("Edge %s.%s -> %s.%s (z^-%d)", Labs.edge_from, Labs.edge_from_sock, Labs.edge_to, Labs.edge_to_sock, Labs.edge_delay)
    end
    y = y + math.max(dh, conn_h + 4) + 4

    for i = 1, #Labs.graph_edges do
        local e = Labs.graph_edges[i]
        local tag = (e.delay_frames > 0) and string.format(" [z^-%d FB]", e.delay_frames) or " [DAG]"
        if del_row("labs_de_" .. i, string.format("%s.%s -> %s.%s%s", e.from_node, e.from_socket, e.to_node, e.to_socket, tag), e.delay_frames > 0 and UI.theme.warn or UI.theme.text_dim, x, y, w) then
            table.remove(Labs.graph_edges, i); break
        end
        y = y + 26
    end

    y = y + 6; UI.dotted_hline(x, y, w); y = section("CUSTOM SHADER PACKAGE (WGSL / JSON)", x, y + 8, w)
    field_box("labs_shader_src", "shader_source", '{"id":"pkg","name":"Custom","version":"1.0","entry_point":"main","wgsl_source":"...","params":[]}', x, y, w - 124, 26)
    if btn("labs_run_shader", "Run Shader", x + w - 118, y, 118, 26) then
        emit(dispatch, "labs.run_custom_shader", { source = Labs.shader_source })
        Labs.status_msg = "Dispatched custom shader validation & run"
    end
    return y + 32
end

local function draw_matrix_tab(x, y, w, dispatch)
    y = section("THRESHOLD MATRIX & GLYPH RAMP LAB (SYN-022 / DSP-07)", x, y, w)
    local mp, mpch, mph = UI.select_list("labs_mp", "Built-In Matrix Preset", MATRIX_PRESETS, Labs.matrix_preset, x, y, w)
    if mpch then
        Labs.matrix_preset = mp
        for _, p in ipairs(MATRIX_PRESETS) do if p.value == mp then Labs.matrix_csv = p.csv; break end end
    end
    y = labeled_box("labs_mat_csv", "matrix_csv", "Matrix CSV (rows ';', cells ',')", "0,2; 3,1", x, y + mph + 4, w)
    y = labeled_box("labs_glyph_ramp", "glyph_ramp", "Glyph Ramp (dark -> light)", " .:-=+*#%@", x, y, w)

    local mat, merr = parse_matrix_csv(Labs.matrix_csv)
    love.graphics.setFont(UI.fonts.xs); UI.set_color(merr and UI.theme.danger or UI.theme.accent)
    love.graphics.print(UI.truncate(UI.fonts.xs, merr and ("Invalid: " .. merr) or string.format("Valid %dx%d tile (%d glyphs)", mat.width, mat.height, #Labs.glyph_ramp), w), x, y)
    if btn("labs_apply_mat", "Apply Matrix & Glyphs to Selected Dither", x, y + 18, w, 28, { primary = true, disabled = merr ~= nil }) then
        emit(dispatch, "labs.apply_threshold_matrix", { preset = Labs.matrix_preset, csv = Labs.matrix_csv, matrix = mat, glyph_ramp = Labs.glyph_ramp })
        Labs.status_msg = string.format("Applied %dx%d threshold matrix to selected Dither", mat.width, mat.height)
    end

    y = y + 54; UI.dotted_hline(x, y, w); y = section("CAUSAL ERROR-DIFFUSION LAB (DSP-08)", x, y + 10, w)
    local dp, dpch, dph = UI.select_list("labs_dp", "Built-In Diffusion Kernel", DIFFUSION_PRESETS, Labs.diffusion_preset, x, y, w)
    if dpch then
        Labs.diffusion_preset = dp
        for _, p in ipairs(DIFFUSION_PRESETS) do if p.value == dp then Labs.diffusion_csv = p.csv; break end end
    end
    y = labeled_box("labs_diff_csv", "diffusion_csv", "Causal Taps CSV (dx,dy,weight; dy>0 or dy=0,dx>0)", "1,0,7; -1,1,3; 0,1,5; 1,1,1", x, y + dph + 4, w)
    local serp, sch, sh = UI.toggle("labs_diff_serp", "Serpentine Scan (Alternating Rows)", Labs.diffusion_serpentine, x, y, w)
    if sch then Labs.diffusion_serpentine = serp end
    y = y + sh + 4

    local taps, terr, wsum = parse_causal_taps(Labs.diffusion_csv)
    love.graphics.setFont(UI.fonts.xs); UI.set_color(terr and UI.theme.danger or UI.theme.accent)
    love.graphics.print(UI.truncate(UI.fonts.xs, terr and ("Invalid: " .. terr) or string.format("Valid causal kernel: %d taps (sum = %.2f)", #taps, wsum), w), x, y)
    if btn("labs_apply_diff", "Apply Causal Diffusion to Selected Dither", x, y + 18, w, 28, { primary = true, disabled = terr ~= nil }) then
        emit(dispatch, "labs.apply_causal_diffusion", { preset = Labs.diffusion_preset, csv = Labs.diffusion_csv, taps = taps, serpentine = Labs.diffusion_serpentine })
        Labs.status_msg = string.format("Applied %d-tap causal diffusion kernel", #taps)
    end
    return y + 52
end

local function emit_brush(dispatch)
    emit(dispatch, "labs.brush_config", {
        enabled = Labs.brush_enabled, mode = Labs.brush_mode,
        radius = Labs.brush_radius, hardness = Labs.brush_hardness, opacity = Labs.brush_opacity,
    })
end

local function draw_brush_tab(x, y, w, state, dispatch)
    y = section("NON-DESTRUCTIVE BRUSH MASK CONTROLS (SYN-026)", x, y, w)
    local en, ech, eh = UI.toggle("labs_br_en", "Enable Brush Painting on Viewport", Labs.brush_enabled, x, y, w)
    if ech then Labs.brush_enabled = en; emit_brush(dispatch) end
    local bm, bmch, bmh = UI.switcher("labs_br_mode", "Brush Mode", BRUSH_MODES, Labs.brush_mode, x, y + eh + 4, w)
    if bmch then Labs.brush_mode = bm; emit_brush(dispatch) end
    y = y + eh + bmh + 8

    local rv, rch, rh = UI.slider("labs_br_rad", "Radius", Labs.brush_radius, 2, 256, x, y, w, { int = true, suffix = " px", default = 32 })
    if rch then Labs.brush_radius = math.floor(rv); emit_brush(dispatch) end
    local hv, hch, hh = UI.slider("labs_br_hard", "Hardness", Labs.brush_hardness, 0.0, 1.0, x, y + rh + 4, w, { default = 0.65 })
    if hch then Labs.brush_hardness = hv; emit_brush(dispatch) end
    local ov, och, oh = UI.slider("labs_br_op", "Opacity", Labs.brush_opacity, 0.0, 1.0, x, y + rh + hh + 8, w, { default = 0.85 })
    if och then Labs.brush_opacity = ov; emit_brush(dispatch) end
    y = y + rh + hh + oh + 16

    local bw3 = math.floor((w - 12) / 3)
    if btn("labs_br_undo", "Undo Stroke", x, y, bw3, 28) then emit(dispatch, "labs.brush_undo", {}); Labs.status_msg = "Undid last brush stroke" end
    if btn("labs_br_redo", "Redo Stroke", x + bw3 + 6, y, bw3, 28) then emit(dispatch, "labs.brush_redo", {}); Labs.status_msg = "Redid brush stroke" end
    if btn("labs_br_clear", "Clear Mask", x + (bw3 + 6) * 2, y, w - (bw3 + 6) * 2, 28, { danger = true }) then
        emit(dispatch, "labs.brush_clear", { mode = Labs.brush_mode }); Labs.status_msg = "Cleared brush mask"
    end
    local cnt = (state and state.labs and state.labs.brush_strokes) or (state and state.brush and state.brush.stroke_count) or 0
    love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_dim)
    love.graphics.print(UI.truncate(UI.fonts.xs, string.format("Mode: %s  |  Radius: %dpx  |  Strokes: %s", Labs.brush_mode:upper(), Labs.brush_radius, tostring(cnt)), math.max(0, w)), x, y + 36)
    return y + 58
end

local function draw_live_tab(x, y, w, state, dispatch)
    local half, bw3, st_labs = math.floor((w - 6) * 0.5), math.floor((w - 12) / 3), (state and state.labs) or {}
    -- Sync live status flags from authoritative backend state when present
    if st_labs.auto_armed ~= nil then Labs.auto_armed = (st_labs.auto_armed == true) end
    if st_labs.capture_active ~= nil then Labs.capture_active = (st_labs.capture_active == true) end
    if st_labs.osc_active ~= nil then Labs.osc_active = (st_labs.osc_active == true) end
    if st_labs.osc_learn ~= nil then Labs.osc_learn = (st_labs.osc_learn == true) end
    if st_labs.cue_active_idx ~= nil then Labs.cue_selected = st_labs.cue_active_idx + 1 end
    y = section("AUTOMATION RECORDING (CT-03)", x, y, w)
    if btn("labs_auto_rec", Labs.auto_armed and "Disarm Record [REC]" or "Arm Auto Record", x, y, half, 28, { danger = Labs.auto_armed, active = Labs.auto_armed }) then
        emit(dispatch, "labs.auto_record_toggle", { armed = not Labs.auto_armed })
    end
    if btn("labs_auto_bake", "Bake Lanes", x + half + 6, y, w - half - 6, 28) then
        emit(dispatch, "labs.auto_bake", {})
    end

    y = y + 36; UI.dotted_hline(x, y, w); y = section("CUE SHOW RUNNER (CT-05)", x, y + 8, w)
    field_box("labs_cue_name", "cue_name", "Snapshot name…", x, y, w - 134, 26)
    if btn("labs_cue_add", "+ Add Snapshot", x + w - 128, y, 128, 26) then
        local nm = (Labs.cue_name ~= "") and Labs.cue_name or ("Cue " .. tostring(#Labs.local_cues + 1))
        Labs.local_cues[#Labs.local_cues + 1] = { name = nm }
        Labs.cue_selected, Labs.cue_name = #Labs.local_cues, "Cue " .. tostring(#Labs.local_cues + 1)
        emit(dispatch, "labs.cue_capture", { name = nm, morph_sec = Labs.cue_morph_sec }); Labs.status_msg = "Captured cue: " .. nm
    end
    local mv, mch, mh = UI.slider("labs_cue_morph", "Morph Duration", Labs.cue_morph_sec, 0.0, 8.0, x, y + 32, w, { suffix = " s", default = 1.0 })
    if mch then Labs.cue_morph_sec = mv end; y = y + 36 + mh

    local cues = (type(st_labs.cues) == "table" and #st_labs.cues > 0) and st_labs.cues or Labs.local_cues
    local idx0 = math.max(0, (Labs.cue_selected or 1) - 1)
    if btn("labs_cue_prev", "<< Prev", x, y, bw3, 28) then
        emit(dispatch, "labs.cue_prev", { index = idx0, morph_sec = Labs.cue_morph_sec })
    end
    if btn("labs_cue_go", "GO Cue", x + bw3 + 6, y, bw3, 28, { primary = true }) then
        emit(dispatch, "labs.cue_go", { index = idx0, morph_sec = Labs.cue_morph_sec })
    end
    if btn("labs_cue_next", "Next >>", x + (bw3 + 6) * 2, y, w - (bw3 + 6) * 2, 28) then
        emit(dispatch, "labs.cue_next", { index = idx0, morph_sec = Labs.cue_morph_sec })
    end
    y = y + 34
    if #cues == 0 then
        love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_muted)
        love.graphics.print(UI.truncate(UI.fonts.xs, "No cue snapshots yet — capture one above.", math.max(0, w)), x, y); y = y + 18
    else
        for i = 1, math.min(#cues, 8) do
            local c = cues[i]; local cn = type(c) == "table" and (c.name or c.id or ("Cue " .. i)) or tostring(c)
            local act = (Labs.cue_selected == i)
            if btn("labs_cue_r_" .. i, UI.truncate(UI.fonts.xs, string.format("%02d  %s", i, cn), math.max(0, w - 18)), x, y, w, 22, { active = act, ghost = not act, align = "left" }) then Labs.cue_selected = i end
            y = y + 24
        end
    end

    y = y + 6; UI.dotted_hline(x, y, w); y = section("LIVE CAPTURE & SHARED MONITOR (IO-02 / IO-03)", x, y + 8, w)
    local devs = (type(st_labs.capture_devices) == "table" and #st_labs.capture_devices > 0) and st_labs.capture_devices
        or { "/dev/video0", "/dev/video1", "Screen Capture", "Virtual Test Feed" }
    local dv, dvch, dvh = UI.select_list("labs_cap_dev", "Capture Device (Opt-In)", devs, Labs.capture_device, x, y, w)
    if dvch then Labs.capture_device = dv end; y = y + dvh + 4
    if btn("labs_cap_tog", Labs.capture_active and "Stop Live Capture" or "Start Live Capture (Opt-In)", x, y, w, 28, { danger = Labs.capture_active, primary = not Labs.capture_active }) then
        emit(dispatch, "labs.live_capture_toggle", { enabled = not Labs.capture_active, device = Labs.capture_device })
    end
    local sm, smch, smh = UI.toggle("labs_shared_mon", "Shared Clean Monitor Output", Labs.shared_monitor, x, y + 32, w)
    if smch then Labs.shared_monitor = sm; emit(dispatch, "labs.shared_monitor_toggle", { enabled = sm }) end

    y = y + 38 + smh; UI.dotted_hline(x, y, w); y = section("OPT-IN OSC LISTENER & LEARN (IO-05)", x, y + 8, w)
    love.graphics.setFont(UI.fonts.xs); UI.set_color(UI.theme.text_dim); love.graphics.print("UDP Port", x, y + 6)
    field_box("labs_osc_port", "osc_port", "9000", x + 68, y, 88, 26, { clearable = false })
    if btn("labs_osc_tog", Labs.osc_active and "Stop OSC" or "Start OSC (Opt-In)", x + 164, y, w - 164, 26, { danger = Labs.osc_active }) then
        local port = tonumber(Labs.osc_port) or 9000
        emit(dispatch, "labs.osc_toggle", { enabled = not Labs.osc_active, port = port })
    end
    local ol, olch, olh = UI.toggle("labs_osc_learn", "OSC Learn (Map Next Message to Selected Param)", Labs.osc_learn, x, y + 32, w)
    if olch then emit(dispatch, "labs.osc_learn_toggle", { enabled = ol }) end
    return y + 38 + olh
end

function Labs.draw(a, b, c, d)
    if not Labs.open then return false end
    local W, H, state, dispatch
    if type(a) == "number" then W, H, state, dispatch = a, b, c, d
    else W, H = UI.logical_dimensions(); state, dispatch = a, b end
    if UI._esc_pressed and UI.focused_input_id == nil and UI.num_edit_id == nil and UI._open_select_id == nil then
        Labs.close(); return true
    end

    love.graphics.setColor(0, 0, 0, 0.62); love.graphics.rectangle("fill", 0, 0, W, H)
    UI.register_scroll_region("labs_backdrop", 0, 0, W, H, 110, function() return true end)

    local mw, mh = math.min(760, math.max(320, W - 28)), math.min(580, math.max(260, H - 32))
    local mx, my = math.floor((W - mw) * 0.5), math.floor((H - mh) * 0.5)
    UI.set_color(UI.theme.bg); love.graphics.rectangle("fill", mx, my, mw, mh)
    UI.solid_rect_outline(mx, my, mw, mh, UI.theme.border_solid)

    love.graphics.setFont(UI.fonts.md); UI.set_color(UI.theme.text)
    love.graphics.print(UI.truncate(UI.fonts.md, "STUDIO LABS", math.max(80, mw - 120)), mx + 14, my + 11)
    if btn("labs_close_x", "Close [Esc]", mx + mw - 100, my + 7, 88, 26) then Labs.close(); return true end
    UI.dotted_hline(mx, my + 40, mw)

    local tx, ty, tab_h = mx + 14, my + 47, 26
    for _, tab in ipairs(TABS) do
        local tw = math.min(mw - 28, UI.fonts.xs:getWidth(tab.label) + 18)
        if tx > mx + 14 and (tx + tw) > (mx + mw - 14) then tx, ty = mx + 14, ty + tab_h + 4 end
        if btn("labs_tab_" .. tab.id, tab.label, tx, ty, tw, tab_h, { active = Labs.tab == tab.id }) then
            if Labs.tab ~= tab.id then Labs.tab, Labs.scroll, UI._open_select_id = tab.id, 0, nil end
        end
        tx = tx + tw + 6
    end
    local body_top, footer_h = ty + tab_h + 8, 26
    UI.dotted_hline(mx, body_top, mw)

    local pane_x, pane_y = mx + 6, body_top + 6
    local pane_w, pane_h = math.max(120, mw - 12), math.max(96, (my + mh - footer_h) - (body_top + 6) - 4)
    UI.register_scroll_region("labs_body", pane_x, pane_y, pane_w, pane_h, 120, function(dy)
        Labs.scroll = math.max(0, math.min(Labs._max_scroll or 0, (Labs.scroll or 0) - dy * 36))
        return true
    end)

    UI.push_clip(pane_x, pane_y, pane_w, pane_h)
    local cx, cw, y0 = pane_x + 8, math.max(96, pane_w - 22), pane_y + 4
    local cy = y0 - (Labs.scroll or 0)
    if Labs.tab == "graph" then cy = draw_graph_tab(cx, cy, cw, dispatch)
    elseif Labs.tab == "matrix" then cy = draw_matrix_tab(cx, cy, cw, dispatch)
    elseif Labs.tab == "brush" then cy = draw_brush_tab(cx, cy, cw, state, dispatch)
    else cy = draw_live_tab(cx, cy, cw, state, dispatch) end
    local content_h = (cy + (Labs.scroll or 0)) - y0 + 10
    Labs._max_scroll = math.max(0, content_h - pane_h)
    UI.pop_clip()

    Labs.scroll = UI.draw_scrollbar("labs_body_sb", pane_x, pane_y, pane_w, pane_h, Labs.scroll, content_h)

    local fy = my + mh - footer_h
    UI.dotted_hline(mx, fy, mw)
    love.graphics.setFont(UI.fonts.xs)
    local msg = (state and state.labs and state.labs.status) or Labs.status_msg or "Optional Labs Drawer · Esc to close"
    UI.set_color(Labs.status_msg and UI.theme.accent or UI.theme.text_muted)
    love.graphics.print(UI.truncate(UI.fonts.xs, tostring(msg), mw - 24), mx + 12, fy + 6)
    return true
end

return Labs
