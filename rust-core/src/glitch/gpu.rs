// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Rust/`wgpu 23.0` HDR compute acceleration for Undithered's Advanced Glitch & Signal
//! Corruption engine (`G-012`, §3.4, §3.5, §16, `GLT-006`, `GLT-007`, `GLT-018`, `GLT-020`,
//! `GLT-021`, `GLT-025`, `GLT-027`, `GLT-028`, `GLT-029`, `GLT-031`, `GLT-044`, `GLT-080`,
//! `GLT-081`).
//!
//! Architecture:
//! - Maintains its own lazy `OnceLock<Mutex<Option<GlitchGpuState>>>` device, respecting the global
//!   backend policy from `crate::gpu::get_gpu_status()` (`"software"` forces clean CPU fallback).
//! - Processes true `f32` scene-linear premultiplied HDR storage buffers (`array<vec4<f32>>`) with
//!   ZERO 8-bit quantization between modules (`GLT-021`).
//! - Validates WGSL shaders through `wgpu::naga` before pipeline creation (`GLT-044`).
//! - Mirrors `super::hash32`, `super::mix_hash`, and `super::unit_f32` bit-for-bit in WGSL (`GLT-006`).
//! - Pools and reuses GPU buffers across frames and preset switches with zero VRAM leak (`GLT-081`).

use std::sync::{Arc, Mutex, OnceLock};

use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use super::region::{
    build_region_map, scale_ref_px, RegionGpu, RegionLayoutKind, RegionLayoutParams,
};
use super::settings::{
    EdgePolicy, GlitchModuleInstance, GlitchModuleKind, SampleFilter, MAX_GLITCH_REGIONS,
};
use super::{
    mix_hash, parse_edge, parse_filter, parse_hex_srgb_linear, signed_f32, unit_f32, GlitchFrame,
};

/// Maximum pixels processed on GPU (4K UHD = 8,294,400 px; larger multi-MP still photos use
/// our low-RAM Rayon CPU path to avoid allocating >1 GiB of Vulkan + pinned staging buffers!).
const MAX_GPU_PIXELS: usize = 3840 * 2160;
/// Minimum pixel count for GPU dispatch (`< 64` px uses CPU directly without PCIe overhead).
const MIN_GPU_PIXELS: usize = 64;
/// Maximum WGSL source bytes accepted by `validate_glitch_wgsl` (`GLT-044`).
const MAX_WGSL_SOURCE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum number of GPU compute passes batched into one VRAM upload/submission/readback cycle.
const MAX_BATCH_PASSES: usize = 32;
/// Maximum total concatenated regions across a single GPU batch.
const MAX_BATCH_REGIONS: usize = MAX_GLITCH_REGIONS * 4;
/// Required entry points inside `GLITCH_WGSL`.
const REQUIRED_ENTRY_POINTS: &[&str] = &[
    "hash_golden_main",
    "fragment_gather_main",
    "signal_inject_main",
    "channel_desync_main",
    "overload_main",
    "source_gate_main",
    "static_main",
    "pixel_stream_main",
    "disintegrate_main",
];

/// Public status summary for the Advanced Glitch GPU backend (`G-012`, `GLT-080`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GlitchGpuStatus {
    pub available: bool,
    pub adapter_name: String,
    pub backend: String,
    pub supports_f32_storage: bool,
    pub supported_modules: Vec<String>,
}

/// 256-byte 16-byte-aligned uniform parameter block shared across all 7 WGSL compute passes.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
struct GlitchUniforms {
    u0: [u32; 4],
    u1: [u32; 4],
    u2: [u32; 4],
    u3: [u32; 4],
    f0: [f32; 4],
    f1: [f32; 4],
    f2: [f32; 4],
    f3: [f32; 4],
    f4: [f32; 4],
    f5: [f32; 4],
    f6: [f32; 4],
    f7: [f32; 4],
    f8: [f32; 4],
    f9: [f32; 4],
    f10: [f32; 4],
    f11: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<GlitchUniforms>() == 256);
const _: () = assert!(std::mem::align_of::<GlitchUniforms>() == 16);

impl Default for GlitchUniforms {
    fn default() -> Self {
        Self::zeroed()
    }
}

/// Pooled GPU storage/staging buffers and cached ping-pong bind groups (`GLT-081`: zero reallocation per frame).
struct GlitchGpuPool {
    pixel_cap: usize,
    region_cap: usize,
    src_rgba: wgpu::Buffer,
    dst_rgba: wgpu::Buffer,
    em_buf: wgpu::Buffer,
    sig_buf: wgpu::Buffer,
    region_ids: wgpu::Buffer,
    regions: wgpu::Buffer,
    staging_rgba: wgpu::Buffer,
    staging_em: wgpu::Buffer,
    staging_sig: wgpu::Buffer,
    staging_u32: wgpu::Buffer,
    /// Pass direction `src_rgba -> dst_rgba` (even pass index in a batch).
    bg_a_to_b: wgpu::BindGroup,
    /// Pass direction `dst_rgba -> src_rgba` (odd pass index in a batch; zero intermediate RGBA copy!).
    bg_b_to_a: wgpu::BindGroup,
}

struct GlitchGpuState {
    adapter_name: String,
    backend_name: String,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    bgl: wgpu::BindGroupLayout,
    uniform_buf: wgpu::Buffer,
    uniform_stride: u64,
    pool: Option<GlitchGpuPool>,
    p_hash_golden: wgpu::ComputePipeline,
    p_fragment_gather: wgpu::ComputePipeline,
    p_signal_inject: wgpu::ComputePipeline,
    p_channel_desync: wgpu::ComputePipeline,
    p_overload: wgpu::ComputePipeline,
    p_source_gate: wgpu::ComputePipeline,
    p_static: wgpu::ComputePipeline,
    p_pixel_stream: wgpu::ComputePipeline,
    p_disintegrate: wgpu::ComputePipeline,
}

#[derive(Default)]
struct GlitchGpuCache {
    generation: u64,
    state: Option<GlitchGpuState>,
}

static GLITCH_GPU: OnceLock<Mutex<GlitchGpuCache>> = OnceLock::new();

fn supported_module_list() -> Vec<String> {
    vec![
        "fragment".into(),
        "signal_inject".into(),
        "channel_desync".into(),
        "overload".into(),
        "source_gate".into(),
        "static".into(),
        "pixel_stream".into(),
        "disintegrate".into(),
    ]
}

fn is_software_forced() -> bool {
    let st = crate::gpu::get_gpu_status();
    let cfg = st.configured_backend.to_ascii_lowercase();
    cfg == "software" || cfg == "cpu"
}

/// Validate arbitrary WGSL source via `wgpu::naga` (`GLT-044`).
/// Rejects syntax errors, Naga semantic validation failures, missing `@compute` entry points,
/// invalid workgroup dimensions, and duplicate or out-of-range resource bindings.
pub fn validate_glitch_wgsl(wgsl_src: &str) -> Result<(), String> {
    if wgsl_src.trim().is_empty() {
        return Err("WGSL source is empty".into());
    }
    if wgsl_src.len() > MAX_WGSL_SOURCE_BYTES {
        return Err(format!(
            "WGSL source size {} exceeds limit {}",
            wgsl_src.len(),
            MAX_WGSL_SOURCE_BYTES
        ));
    }

    let module = wgpu::naga::front::wgsl::parse_str(wgsl_src).map_err(|err| {
        let first_line = err
            .emit_to_string(wgsl_src)
            .lines()
            .next()
            .unwrap_or("WGSL parse error")
            .to_string();
        format!("WGSL parse error: {first_line}")
    })?;

    let mut validator = wgpu::naga::valid::Validator::new(
        wgpu::naga::valid::ValidationFlags::all(),
        wgpu::naga::valid::Capabilities::all(),
    );
    validator
        .validate(&module)
        .map_err(|err| format!("WGSL validation error: {}", err.as_inner()))?;

    let mut compute_count = 0usize;
    for ep in &module.entry_points {
        if ep.stage == wgpu::naga::ShaderStage::Compute {
            compute_count += 1;
            let [wx, wy, wz] = ep.workgroup_size;
            let total = (wx as u64) * (wy as u64) * (wz as u64);
            if wx == 0 || wy == 0 || wz == 0 || total > 1024 {
                return Err(format!(
                    "Compute entry point '{}' has invalid workgroup_size({}, {}, {})",
                    ep.name, wx, wy, wz
                ));
            }
        }
    }
    if compute_count == 0 {
        return Err("WGSL module contains no @compute entry points".into());
    }

    let mut seen_bindings = std::collections::HashSet::<(u32, u32)>::new();
    for (_handle, gv) in module.global_variables.iter() {
        if let Some(ref rb) = gv.binding {
            if rb.group > 3 || rb.binding > 15 {
                return Err(format!(
                    "Binding @group({}) @binding({}) exceeds safe limits",
                    rb.group, rb.binding
                ));
            }
            if !seen_bindings.insert((rb.group, rb.binding)) {
                return Err(format!(
                    "Duplicate resource binding @group({}) @binding({})",
                    rb.group, rb.binding
                ));
            }
        }
    }

    Ok(())
}

fn validate_builtin_glitch_wgsl() -> Result<(), String> {
    validate_glitch_wgsl(GLITCH_WGSL)?;
    let module = wgpu::naga::front::wgsl::parse_str(GLITCH_WGSL)
        .map_err(|e| format!("Built-in GLITCH_WGSL parse error: {e}"))?;
    for &req in REQUIRED_ENTRY_POINTS {
        let found = module
            .entry_points
            .iter()
            .any(|ep| ep.name == req && ep.stage == wgpu::naga::ShaderStage::Compute);
        if !found {
            return Err(format!("Built-in GLITCH_WGSL missing @compute entry point '{req}'"));
        }
    }
    Ok(())
}

fn init_glitch_gpu_state_from_shared(shared: crate::gpu::SharedGpuDevice) -> Option<GlitchGpuState> {
    if validate_builtin_glitch_wgsl().is_err() {
        return None;
    }
    if shared.limits.max_storage_buffers_per_shader_stage < 6 {
        return None;
    }

    let device = shared.device;
    let queue = shared.queue;

    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("undithered_glitch_wgsl"),
            source: wgpu::ShaderSource::Wgsl(GLITCH_WGSL.into()),
        });

        let storage_entry = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glitch_gpu_bgl"),
            entries: &[
                storage_entry(0, true),  // src_rgba: array<vec4<f32>>
                storage_entry(1, false), // dst_rgba: array<vec4<f32>>
                storage_entry(2, false), // em_buf: array<vec4<f32>> (.xyz=emission, .w=damage_mask)
                storage_entry(3, false), // sig_buf: array<vec4<f32>> (.xyz=signal, .w=edge_dist)
                storage_entry(4, false), // region_ids: array<u32>
                storage_entry(5, true),  // regions: array<RegionGpu>
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<GlitchUniforms>() as u64,
                        ),
                    },
                    count: None,
                },
            ],
        });

        let pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glitch_gpu_pl"),
            bind_group_layouts: &[&bgl],
            push_constant_ranges: &[],
        });

        let mk_pipe = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pl_layout),
                module: &shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let p_hash_golden = mk_pipe("hash_golden_main");
        let p_fragment_gather = mk_pipe("fragment_gather_main");
        let p_signal_inject = mk_pipe("signal_inject_main");
        let p_channel_desync = mk_pipe("channel_desync_main");
        let p_overload = mk_pipe("overload_main");
        let p_source_gate = mk_pipe("source_gate_main");
        let p_static = mk_pipe("static_main");
        let p_pixel_stream = mk_pipe("pixel_stream_main");
        let p_disintegrate = mk_pipe("disintegrate_main");

        // Respect device's dynamic uniform offset alignment universally (Vulkan, DX12, Metal)
        let u_size = std::mem::size_of::<GlitchUniforms>() as u64;
        let min_align = (shared.limits.min_uniform_buffer_offset_alignment as u64).max(256);
        let uniform_stride = u_size.div_ceil(min_align) * min_align;
        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glitch_gpu_uniforms_ring"),
            size: uniform_stride * (MAX_BATCH_PASSES as u64),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        if pollster::block_on(device.pop_error_scope()).is_some() {
            return None;
        }

        Some(GlitchGpuState {
            adapter_name: shared.adapter_name,
            backend_name: shared.backend_name,
            device,
            queue,
            bgl,
            uniform_buf,
            uniform_stride,
            pool: None,
            p_hash_golden,
            p_fragment_gather,
            p_signal_inject,
            p_channel_desync,
            p_overload,
            p_source_gate,
            p_static,
            p_pixel_stream,
            p_disintegrate,
        })
    }))
    .ok()
    .flatten()
}

impl GlitchGpuState {
    /// Ensure pooled buffers can fit `pixels` and `region_count` without reallocating on repeat frames (`GLT-081`).
    fn ensure_pool(&mut self, pixels: usize, region_count: usize) -> bool {
        let req_px = pixels.max(64);
        let req_reg = region_count.clamp(16, MAX_BATCH_REGIONS.max(64));
        let vec4_bytes = (req_px as u64).saturating_mul(16);
        let reg_bytes = (req_reg as u64).saturating_mul(std::mem::size_of::<RegionGpu>() as u64);

        let limits = self.device.limits();
        let max_ok = (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size);
        if vec4_bytes > max_ok || reg_bytes > max_ok {
            return false;
        }

        if let Some(ref p) = self.pool {
            if p.pixel_cap >= req_px && p.region_cap >= req_reg {
                return true;
            }
        }

        let new_px = self
            .pool
            .as_ref()
            .map(|p| p.pixel_cap.max(req_px))
            .unwrap_or(req_px);
        let new_reg = self
            .pool
            .as_ref()
            .map(|p| p.region_cap.max(req_reg))
            .unwrap_or(req_reg);

        let new_vec4_bytes = (new_px as u64).saturating_mul(16);
        let new_u32_bytes = (new_px as u64).saturating_mul(4);
        let new_reg_bytes =
            (new_reg as u64).saturating_mul(std::mem::size_of::<RegionGpu>() as u64);
        if new_vec4_bytes > max_ok || new_reg_bytes > max_ok {
            return false;
        }

        let mk_storage = |label: &str, size: u64| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.max(64),
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let mk_staging = |label: &str, size: u64| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: size.max(64),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };

        let src_rgba = mk_storage("glitch_src_rgba", new_vec4_bytes);
        let dst_rgba = mk_storage("glitch_dst_rgba", new_vec4_bytes);
        let em_buf = mk_storage("glitch_em_buf", new_vec4_bytes);
        let sig_buf = mk_storage("glitch_sig_buf", new_vec4_bytes);
        let region_ids = mk_storage("glitch_region_ids", new_u32_bytes);
        let regions = mk_storage("glitch_regions", new_reg_bytes);

        let staging_rgba = mk_staging("glitch_staging_rgba", new_vec4_bytes);
        let staging_em = mk_staging("glitch_staging_em", new_vec4_bytes);
        let staging_sig = mk_staging("glitch_staging_sig", new_vec4_bytes);
        let staging_u32 = mk_staging("glitch_staging_u32", new_u32_bytes);

        let u_binding_size =
            wgpu::BufferSize::new(std::mem::size_of::<GlitchUniforms>() as u64);

        let mk_bg = |label: &str, read_buf: &wgpu::Buffer, write_buf: &wgpu::Buffer| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: read_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: write_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: em_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: sig_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: region_ids.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: regions.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.uniform_buf,
                            offset: 0,
                            size: u_binding_size,
                        }),
                    },
                ],
            })
        };

        let bg_a_to_b = mk_bg("glitch_gpu_bg_a_to_b", &src_rgba, &dst_rgba);
        let bg_b_to_a = mk_bg("glitch_gpu_bg_b_to_a", &dst_rgba, &src_rgba);

        self.pool = Some(GlitchGpuPool {
            pixel_cap: new_px,
            region_cap: new_reg,
            src_rgba,
            dst_rgba,
            em_buf,
            sig_buf,
            region_ids,
            regions,
            staging_rgba,
            staging_em,
            staging_sig,
            staging_u32,
            bg_a_to_b,
            bg_b_to_a,
        });
        true
    }

    fn readback_bytes(&self, staging: &wgpu::Buffer, byte_len: u64) -> Option<Vec<u8>> {
        let slice = staging.slice(0..byte_len);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device.poll(wgpu::Maintain::Wait);
        if rx.recv().ok()?.is_err() {
            return None;
        }
        let mapped = slice.get_mapped_range();
        let out = mapped.to_vec();
        drop(mapped);
        staging.unmap();
        Some(out)
    }
}

fn gpu_lock() -> &'static Mutex<GlitchGpuCache> {
    GLITCH_GPU.get_or_init(|| Mutex::new(GlitchGpuCache::default()))
}

fn sync_glitch_gpu_cache(cache: &mut GlitchGpuCache) {
    let Some(shared) = crate::gpu::clone_shared_device() else {
        cache.state = None;
        cache.generation = 0;
        return;
    };
    if cache.generation != shared.generation || cache.state.is_none() {
        let gen = shared.generation;
        cache.state = init_glitch_gpu_state_from_shared(shared);
        cache.generation = gen;
    }
}

/// Query availability, adapter metadata, f32 storage support, and GPU-capable modules (`G-012`).
pub fn glitch_gpu_status() -> GlitchGpuStatus {
    if is_software_forced() {
        return GlitchGpuStatus {
            available: false,
            adapter_name: "CPU (Software Backend Configured)".into(),
            backend: "Software".into(),
            supports_f32_storage: false,
            supported_modules: supported_module_list(),
        };
    }

    let mut guard = gpu_lock().lock().unwrap_or_else(|e| e.into_inner());
    sync_glitch_gpu_cache(&mut guard);
    match guard.state.as_ref() {
        Some(st) => GlitchGpuStatus {
            available: true,
            adapter_name: st.adapter_name.clone(),
            backend: st.backend_name.clone(),
            supports_f32_storage: true,
            supported_modules: supported_module_list(),
        },
        None => GlitchGpuStatus {
            available: false,
            adapter_name: "None (CPU Fallback)".into(),
            backend: "CPU".into(),
            supports_f32_storage: false,
            supported_modules: supported_module_list(),
        },
    }
}

/// Execute WGSL `hash32` on the GPU over `inputs` so `GLT-006` can verify exact bit-for-bit
/// parity against `super::hash32`.
pub fn gpu_hash32_golden_test(inputs: &[u32]) -> Result<Vec<u32>, String> {
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    if is_software_forced() {
        return Err("GPU backend disabled (configured_backend == software)".into());
    }
    if inputs.len() > MAX_GPU_PIXELS {
        return Err("Input slice exceeds MAX_GPU_PIXELS".into());
    }

    let mut guard = gpu_lock().lock().unwrap_or_else(|e| e.into_inner());
    sync_glitch_gpu_cache(&mut guard);
    let st = guard
        .state
        .as_mut()
        .ok_or_else(|| "No hardware GPU adapter available for glitch compute".to_string())?;
    if !st.ensure_pool(inputs.len(), 16) {
        return Err("Failed to allocate GPU pool buffers for hash golden test".into());
    }

    let mut u = GlitchUniforms::default();
    u.u0[0] = inputs.len() as u32;
    st.queue.write_buffer(&st.uniform_buf, 0, bytemuck::bytes_of(&u));

    let pool = st
        .pool
        .as_ref()
        .ok_or_else(|| "Missing GPU buffer pool".to_string())?;
    let byte_len = (inputs.len() * std::mem::size_of::<u32>()) as u64;
    st.queue
        .write_buffer(&pool.region_ids, 0, bytemuck::cast_slice(inputs));

    let mut encoder = st
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("glitch_hash_golden_enc"),
        });
    {
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("glitch_hash_golden_pass"),
            timestamp_writes: None,
        });
        cpass.set_pipeline(&st.p_hash_golden);
        cpass.set_bind_group(0, &pool.bg_a_to_b, &[0]);
        cpass.dispatch_workgroups(((inputs.len() as u32) + 63) / 64, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&pool.region_ids, 0, &pool.staging_u32, 0, byte_len);
    st.queue.submit(Some(encoder.finish()));

    let raw = st
        .readback_bytes(&pool.staging_u32, byte_len)
        .ok_or_else(|| "Failed to read back GPU hash buffer".to_string())?;
    let out: Vec<u32> = bytemuck::cast_slice(&raw).to_vec();
    Ok(out)
}

#[inline]
fn filter_code(f: SampleFilter) -> u32 {
    match f {
        SampleFilter::Nearest => 0,
        SampleFilter::Linear => 1,
    }
}

#[inline]
fn edge_code(e: EdgePolicy) -> u32 {
    match e {
        EdgePolicy::Clamp => 0,
        EdgePolicy::Wrap => 1,
        EdgePolicy::Mirror => 2,
        EdgePolicy::Transparent => 3,
    }
}

fn palette_3_linear(palette_srgb: &[String], defaults: [&str; 3]) -> [[f32; 3]; 3] {
    let c0 = palette_srgb
        .first()
        .map(|s| parse_hex_srgb_linear(s))
        .unwrap_or_else(|| parse_hex_srgb_linear(defaults[0]));
    let c1 = palette_srgb
        .get(1)
        .map(|s| parse_hex_srgb_linear(s))
        .unwrap_or_else(|| {
            if palette_srgb.len() == 1 {
                c0
            } else {
                parse_hex_srgb_linear(defaults[1])
            }
        });
    let c2 = palette_srgb
        .get(2)
        .map(|s| parse_hex_srgb_linear(s))
        .unwrap_or_else(|| {
            if palette_srgb.len() == 1 {
                c0
            } else if palette_srgb.len() == 2 {
                c1
            } else {
                parse_hex_srgb_linear(defaults[2])
            }
        });
    [c0, c1, c2]
}

fn pack_em_dmg(frame: &GlitchFrame) -> Vec<[f32; 4]> {
    let n = frame.rgba.len();
    let mut out = vec![[0.0f32; 4]; n];
    out.par_iter_mut()
        .zip(frame.emission.par_iter())
        .zip(frame.damage_mask.par_iter())
        .for_each(|((dst, &e), &dm)| {
            *dst = [e[0], e[1], e[2], dm];
        });
    out
}

fn pack_sig_edge(frame: &GlitchFrame, edge_dist: Option<&[f32]>) -> Vec<[f32; 4]> {
    let n = frame.rgba.len();
    let mut out = vec![[0.0f32; 4]; n];
    out.par_iter_mut()
        .zip(frame.signal.par_iter())
        .enumerate()
        .for_each(|(i, (dst, &s))| {
            let ed = edge_dist.and_then(|v| v.get(i).copied()).unwrap_or(1e6);
            *dst = [s[0], s[1], s[2], ed];
        });
    out
}

fn unpack_em_dmg(bytes: &[u8], frame: &mut GlitchFrame) {
    let packed: &[[f32; 4]] = bytemuck::cast_slice(bytes);
    frame
        .emission
        .par_iter_mut()
        .zip(frame.damage_mask.par_iter_mut())
        .zip(packed.par_iter())
        .for_each(|((em, dm), &p)| {
            *em = [p[0], p[1], p[2]];
            *dm = p[3];
        });
}

fn unpack_sig(bytes: &[u8], frame: &mut GlitchFrame) {
    let packed: &[[f32; 4]] = bytemuck::cast_slice(bytes);
    frame
        .signal
        .par_iter_mut()
        .zip(packed.par_iter())
        .for_each(|(sig, &p)| {
            *sig = [p[0], p[1], p[2]];
        });
}

#[inline]
fn to_out_px(module: &GlitchModuleInstance, v: f32, out_h: u32, ref_h: u32) -> f32 {
    match module.str_param("size_units", "reference_px") {
        "absolute_px" | "px" | "output_px" => v,
        "normalized" | "uv" => v * out_h.max(1) as f32,
        _ => scale_ref_px(v, out_h, ref_h),
    }
}

/// Build deterministic GPU region descriptors for `Fragment` (sample_displacement mode).
fn build_fragment_gpu_data(
    frame: &GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    ref_h: u32,
) -> Option<(Vec<u32>, Vec<f32>, Vec<RegionGpu>)> {
    let w = frame.width;
    let h = frame.height;
    let layout_params = RegionLayoutParams {
        kind: RegionLayoutKind::from_str(module.str_param("layout", "horizontal")),
        count: module.param("count", 20.0).round().clamp(1.0, 512.0) as u32,
        min_thickness: module.param("min_thickness", 3.0).round().clamp(1.0, 512.0) as u32,
        max_thickness: module.param("max_thickness", 22.0).round().clamp(1.0, 512.0) as u32,
        block_w: module.param("block_w", 32.0).round().clamp(1.0, 512.0) as u32,
        block_h: module.param("block_h", 16.0).round().clamp(1.0, 512.0) as u32,
        angle_deg: module.param("angle_deg", 0.0),
        center_x: module.param("center_x", 0.5),
        center_y: module.param("center_y", 0.5),
        coverage: module.param("coverage", 0.20),
        clustering: module.param("clustering", 0.35),
        exact_area_budget: module.param("exact_area_budget", 0.0) > 0.5,
        seed: mod_seed,
        epoch,
        ref_height: ref_h,
    };

    let luma = if matches!(
        layout_params.kind,
        RegionLayoutKind::AdaptiveQuadtree | RegionLayoutKind::LumaEdge
    ) {
        Some(frame.compute_luma_plane())
    } else {
        None
    };

    let rmap = build_region_map(w, h, &layout_params, luma.as_deref(), None);
    if rmap.regions.len() > MAX_GLITCH_REGIONS {
        return None;
    }

    let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
    let severity = module.param("severity", 0.35).clamp(0.0, 4.0);
    let dx_max = to_out_px(module, module.param("dx", 24.0), h, ref_h);
    let dy_max = to_out_px(module, module.param("dy", 2.0), h, ref_h);
    let variation = module.param("variation", 0.70).clamp(0.0, 1.0);
    let rot_deg = module.param("rotation_deg", 0.0).clamp(-180.0, 180.0);
    let sx_base = module.param("scale_x", 1.0).clamp(0.125, 8.0);
    let sy_base = module.param("scale_y", 1.0).clamp(0.125, 8.0);
    let kx = module.param("shear_x", 0.0).clamp(-2.0, 2.0);
    let ky = module.param("shear_y", 0.0).clamp(-2.0, 2.0);
    let flip_prob = module.param("flip_prob", 0.0).clamp(0.0, 1.0);
    let feather_px = to_out_px(module, module.param("feather", 0.0).max(0.0), h, ref_h);

    let mut gpu_regions = Vec::with_capacity(rmap.regions.len().max(1));
    for r in &rmap.regions {
        if !r.selected {
            gpu_regions.push(RegionGpu {
                rect: [r.x0, r.y0, r.w, r.h],
                transform0: [1.0, 0.0, 0.0, 1.0],
                transform1: [0.0; 4],
                meta: [0, 0, r.id, 0],
                params: [0.0; 4],
            });
            continue;
        }

        let mag_x = signed_f32(mix_hash(&[mod_seed, epoch, r.id, 0x4458_0001]));
        let mag_y = signed_f32(mix_hash(&[mod_seed, epoch, r.id, 0x4459_0002]));
        let dx = dx_max * severity * ((1.0 - variation) + variation * mag_x);
        let dy = dy_max * severity * ((1.0 - variation) + variation * mag_y);

        let r_ang = (rot_deg
            * ((1.0 - variation)
                + variation * signed_f32(mix_hash(&[mod_seed, epoch, r.id, 0x524F_5403]))))
        .to_radians();
        let flip_h = unit_f32(mix_hash(&[mod_seed, epoch, r.id, 0x464C_5004])) < flip_prob;
        let sx = if flip_h { -sx_base } else { sx_base };
        let sy = sy_base;

        // Forward M = R(theta) * Shear(kx, ky) * Scale(sx, sy), then invert analytically (§5.3)
        let (s, c) = r_ang.sin_cos();
        let sh00 = sx;
        let sh01 = kx * sy;
        let sh10 = ky * sx;
        let sh11 = sy;
        let m00 = c * sh00 - s * sh10;
        let m01 = c * sh01 - s * sh11;
        let m10 = s * sh00 + c * sh10;
        let m11 = s * sh01 + c * sh11;
        let det = m00 * m11 - m01 * m10;
        let inv = if det.abs() > 1e-5 && det.is_finite() {
            let inv_d = 1.0 / det;
            [m11 * inv_d, -m01 * inv_d, -m10 * inv_d, m00 * inv_d]
        } else {
            [1.0, 0.0, 0.0, 1.0]
        };

        let pivot_x = r.x0 as f32 + r.w as f32 * 0.5;
        let pivot_y = r.y0 as f32 + r.h as f32 * 0.5;
        let flags = 1u32 | if flip_h { 2u32 } else { 0u32 };

        gpu_regions.push(RegionGpu {
            rect: [r.x0, r.y0, r.w, r.h],
            transform0: inv,
            transform1: [pivot_x, pivot_y, dx, dy],
            meta: [flags, 0, r.id, 0],
            params: [amount, feather_px, 1.0, 0.0],
        });
    }

    if gpu_regions.is_empty() {
        gpu_regions.push(RegionGpu::default());
    }
    Some((rmap.ids, rmap.edge_dist, gpu_regions))
}

/// Build deterministic primary bands, detached fragments, and vertical line family descriptors
/// packed into `Vec<RegionGpu>` for `signal_inject_main` (§7.2–§7.4).
fn build_signal_inject_items(
    w: u32,
    h: u32,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    ref_h: u32,
) -> Vec<RegionGpu> {
    let orient = module.str_param("orientation", "horizontal");
    let dist = module.str_param("distribution", "clustered");
    let band_count = module.param("band_count", 2.0).round().clamp(1.0, 128.0) as u32;
    let center_y = module.param("center_y", 0.36).clamp(0.0, 1.0);
    let center_jitter = module.param("center_jitter", 0.15).clamp(0.0, 0.5);
    let mut min_t = to_out_px(module, module.param("min_thickness", 12.0).max(0.5), h, ref_h).max(0.5);
    let mut max_t = to_out_px(module, module.param("max_thickness", 64.0).max(0.5), h, ref_h).max(min_t);
    let len_frac = module.param("length_frac", 1.0).clamp(0.01, 1.5);
    let edge_jitter = to_out_px(module, module.param("edge_jitter", 3.0).max(0.0), h, ref_h);
    let drift_px = to_out_px(module, module.param("drift_px_s", 0.0), h, ref_h) * (clock_f as f32 / 30.0);

    let (axis_x, axis_y, normal_x, normal_y, axis_span, norm_span) = match orient {
        "vertical" => (0.0f32, 1.0f32, 1.0f32, 0.0f32, h as f32, w as f32),
        "diagonal" => {
            let rad = module.param("angle_deg", 30.0).to_radians();
            let (s, c) = rad.sin_cos();
            let diag = (w as f32).hypot(h as f32);
            (c, s, -s, c, diag, diag)
        }
        _ => (1.0f32, 0.0f32, 0.0f32, 1.0f32, w as f32, h as f32),
    };

    if let Some(&cov_t) = module.params.get("coverage_target") {
        let ct = cov_t.clamp(0.0, 1.0);
        if ct <= 1e-4 {
            return vec![RegionGpu::default()];
        }
        let target_per_band = (ct * norm_span) / (band_count.max(1) as f32 * 0.72);
        min_t = min_t.max(target_per_band * 0.55).min(norm_span);
        max_t = max_t.max(target_per_band * 1.15).min(norm_span).max(min_t);
    }

    let det_count = module
        .param("detached_count", 18.0)
        .round()
        .clamp(0.0, 2048.0) as u32;
    let det_min_l = to_out_px(module, module.param("detached_min_len", 8.0).max(1.0), h, ref_h).max(1.0);
    let det_max_l =
        to_out_px(module, module.param("detached_max_len", 60.0).max(1.0), h, ref_h).max(det_min_l);
    let det_min_t =
        to_out_px(module, module.param("detached_min_thick", 1.0).max(0.5), h, ref_h).max(0.5);
    let det_max_t =
        to_out_px(module, module.param("detached_max_thick", 5.0).max(0.5), h, ref_h).max(det_min_t);
    let det_spread = module.param("detached_spread", 0.20).clamp(0.0, 1.0);

    let vline_count = module.param("vline_count", 0.0).round().clamp(0.0, 512.0) as u32;
    let vline_w = to_out_px(module, module.param("vline_width", 1.5).max(0.25), h, ref_h).max(0.5);
    let vline_len = module.param("vline_length", 0.60).clamp(0.02, 1.5);

    let total_cap = ((band_count + det_count + vline_count) as usize).min(MAX_GLITCH_REGIONS);
    let mut items = Vec::with_capacity(total_cap.max(1));

    // Track primary band centers so detached fragments stay anchored to parent bands (§7.3)
    let mut band_centers: Vec<(f32, f32, f32)> = Vec::with_capacity(band_count as usize);

    for bi in 0..band_count {
        if items.len() >= MAX_GLITCH_REGIONS {
            break;
        }
        let bh = mix_hash(&[mod_seed, epoch, bi, 0x4241_4E44]);
        let u_pos = unit_f32(mix_hash(&[bh, 1]));
        let u_len = unit_f32(mix_hash(&[bh, 2]));
        let u_thk = unit_f32(mix_hash(&[bh, 3]));
        let u_bias = signed_f32(mix_hash(&[bh, 4])) * 0.16;
        let u_phase = unit_f32(mix_hash(&[bh, 5]));

        let norm_frac = match dist {
            "fixed" => center_y,
            "even" => (bi as f32 + 0.5) / band_count.max(1) as f32,
            "random" => 0.05 + 0.90 * u_pos,
            // "clustered" default: anchored around center_y with bounded jitter
            _ => {
                if bi == 0 {
                    (center_y + (u_pos * 2.0 - 1.0) * center_jitter * 0.35).clamp(0.04, 0.96)
                } else {
                    (center_y + (u_pos * 2.0 - 1.0) * center_jitter * 1.45).clamp(0.04, 0.96)
                }
            }
        };

        let thick = min_t + (max_t - min_t) * u_thk;
        let half_thick = (thick * 0.5).max(0.5);
        let half_len = (axis_span * len_frac * (0.75 + 0.25 * u_len) * 0.5).max(1.0);
        let axis_off = if len_frac >= 0.99 {
            0.5
        } else {
            0.15 + 0.70 * unit_f32(mix_hash(&[bh, 6]))
        };

        let (cx, cy) = match orient {
            "vertical" => (
                (norm_frac * w as f32 + drift_px).rem_euclid(w.max(1) as f32),
                axis_off * h as f32,
            ),
            "diagonal" => (
                w as f32 * 0.5 + (norm_frac - 0.5) * norm_span * normal_x,
                h as f32 * 0.5 + (norm_frac - 0.5) * norm_span * normal_y,
            ),
            _ => (
                axis_off * w as f32,
                (norm_frac * h as f32 + drift_px).rem_euclid(h.max(1) as f32),
            ),
        };

        band_centers.push((cx, cy, half_thick));
        items.push(RegionGpu {
            rect: [0, 0, w, h],
            transform0: [cx, cy, half_len, half_thick],
            transform1: [axis_x, axis_y, normal_x, normal_y],
            meta: [0, bh, bi + 1, 0], // item_kind = 0 (primary band)
            params: [1.0, u_bias, u_phase, edge_jitter],
        });
    }

    // Detached fragments anchored to parent bands (§7.3)
    for di in 0..det_count {
        if items.len() >= MAX_GLITCH_REGIONS {
            break;
        }
        let dh = mix_hash(&[mod_seed, epoch, di, 0x4445_5441]);
        let parent_idx = (dh as usize) % band_centers.len().max(1);
        let (pcx, pcy, pht) = band_centers.get(parent_idx).copied().unwrap_or((
            w as f32 * 0.5,
            h as f32 * center_y,
            min_t * 0.5,
        ));
        let u_ax = unit_f32(mix_hash(&[dh, 1]));
        let u_nm = signed_f32(mix_hash(&[dh, 2]));
        let u_l = unit_f32(mix_hash(&[dh, 3]));
        let u_t = unit_f32(mix_hash(&[dh, 4]));
        let u_bias = signed_f32(mix_hash(&[dh, 5])) * 0.22;
        let u_op = 0.65 + 0.35 * unit_f32(mix_hash(&[dh, 6]));

        let half_len = ((det_min_l + (det_max_l - det_min_l) * u_l) * 0.5).max(0.5);
        let half_thick = ((det_min_t + (det_max_t - det_min_t) * u_t) * 0.5).max(0.5);
        let spread_px = pht + det_spread * norm_span * 0.5;
        let n_off = u_nm * spread_px;

        let (cx, cy) = match orient {
            "vertical" => ((pcx + n_off).clamp(0.0, w as f32), u_ax * h as f32),
            "diagonal" => (
                (pcx + normal_x * n_off + axis_x * (u_ax - 0.5) * axis_span * 0.8)
                    .clamp(0.0, w as f32),
                (pcy + normal_y * n_off + axis_y * (u_ax - 0.5) * axis_span * 0.8)
                    .clamp(0.0, h as f32),
            ),
            _ => (u_ax * w as f32, (pcy + n_off).clamp(0.0, h as f32)),
        };

        items.push(RegionGpu {
            rect: [0, 0, w, h],
            transform0: [cx, cy, half_len, half_thick],
            transform1: [axis_x, axis_y, normal_x, normal_y],
            meta: [1, dh, band_count + di + 1, parent_idx as u32], // item_kind = 1 (detached)
            params: [u_op, u_bias, unit_f32(mix_hash(&[dh, 7])), 0.0],
        });
    }

    // Separate vertical line family (§7.3)
    for vi in 0..vline_count {
        if items.len() >= MAX_GLITCH_REGIONS {
            break;
        }
        let vh = mix_hash(&[mod_seed, epoch, vi, 0x564C_494E]);
        let cx = unit_f32(mix_hash(&[vh, 1])) * w as f32;
        let cy = (0.1 + 0.8 * unit_f32(mix_hash(&[vh, 2]))) * h as f32;
        let half_len = (h as f32 * vline_len * (0.45 + 0.55 * unit_f32(mix_hash(&[vh, 3]))) * 0.5)
            .max(1.0);
        let half_thick = (vline_w * (0.65 + 0.70 * unit_f32(mix_hash(&[vh, 4]))) * 0.5).max(0.5);
        let u_bias = 0.15 + 0.35 * unit_f32(mix_hash(&[vh, 5]));

        items.push(RegionGpu {
            rect: [0, 0, w, h],
            transform0: [cx, cy, half_len, half_thick],
            transform1: [0.0, 1.0, 1.0, 0.0], // vertical axis
            meta: [2, vh, band_count + det_count + vi + 1, 0], // item_kind = 2 (vertical line)
            params: [0.95, u_bias, unit_f32(mix_hash(&[vh, 6])), 0.0],
        });
    }

    if items.is_empty() {
        items.push(RegionGpu::default());
    }
    items
}

/// Result of executing a contiguous batch of GPU-eligible glitch modules in a single VRAM roundtrip.
pub(crate) struct GpuBatchOutcome {
    pub executed: usize,
    pub elapsed_ms: Vec<f64>,
}

/// Build deterministic strip descriptors for `pixel_stream_main` (`vertical` or `horizontal`, `manual` or `random`).
fn build_pixel_stream_gpu_items(
    w: u32,
    h: u32,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    ref_h: u32,
    is_horiz: bool,
) -> Option<(u32, Vec<RegionGpu>)> {
    let is_abs_px = matches!(
        module.str_param("size_units", "reference_px"),
        "absolute_px" | "px"
    );
    let to_px = |v: f32| -> f32 {
        if is_abs_px {
            v
        } else {
            scale_ref_px(v, h, ref_h)
        }
    };
    let coverage = module.param("coverage", 0.30).clamp(0.0, 1.0);
    let collapse = module.param("collapse", 0.50).clamp(0.0, 1.0);
    let source_select = module.str_param("source_select", "manual");
    let source_pos = module.param("source_pos", 0.5).clamp(0.0, 1.0);
    let source_variation = module.param("source_variation", 0.0).clamp(0.0, 1.0);
    let stream_w_px = to_px(module.param("stream_width", 8.0).clamp(1.0, 512.0)).max(1.0);
    let stream_length = module.param("stream_length", 0.80).clamp(0.01, 2.0);
    let jitter_px = to_px(module.param("address_jitter", 1.0).clamp(0.0, 128.0)) * collapse;
    let full_extent_override = coverage >= 0.999 && stream_length >= 0.799;

    let (perp_len, along_len) = if is_horiz { (h, w) } else { (w, h) };
    let sw = (stream_w_px.round() as u32).clamp(1, perp_len.max(1));
    let n_strips = perp_len.div_ceil(sw).max(1);
    if n_strips as usize > MAX_GLITCH_REGIONS {
        return None;
    }

    let max_along = along_len.saturating_sub(1) as f32;
    let cluster_center = unit_f32(mix_hash(&[mod_seed, epoch, 0x5354_434C]));
    let mut items = Vec::with_capacity(n_strips as usize);

    for si in 0..n_strips {
        let p0 = si * sw;
        let p1 = (p0 + sw).min(perp_len);
        let s_seed = mix_hash(&[mod_seed, epoch, si, 0x5354_5250]);
        let selected = if coverage >= 0.999 {
            true
        } else {
            let norm_p = (p0 as f32 + (p1 - p0) as f32 * 0.5) / perp_len.max(1) as f32;
            let dist = (norm_p - cluster_center).abs();
            let sc =
                unit_f32(mix_hash(&[s_seed, 1])) * 0.65 + (dist * 1.4).clamp(0.0, 1.0) * 0.35;
            sc < coverage
        };

        let base_anchor = if source_select == "random" {
            unit_f32(mix_hash(&[s_seed, 11])) * max_along
        } else {
            let raw = source_pos * max_along;
            if source_variation > 1e-6 {
                (raw + signed_f32(mix_hash(&[s_seed, 17])) * source_variation * max_along)
                    .clamp(0.0, max_along)
            } else {
                raw
            }
        };

        let (seg0, seg1) = if full_extent_override || stream_length >= 1.0 {
            (0.0, max_along)
        } else {
            let len_px = (stream_length * max_along).max(1.0);
            let shift = if coverage >= 0.999 {
                0.0
            } else {
                signed_f32(mix_hash(&[s_seed, 23])) * (max_along - len_px).max(0.0) * 0.35
            };
            let center = (base_anchor + shift)
                .clamp(0.5 * len_px, (max_along - 0.5 * len_px).max(0.5 * len_px));
            (
                (center - 0.5 * len_px).clamp(0.0, max_along),
                (center + 0.5 * len_px).clamp(0.0, max_along),
            )
        };

        let jitter_perp = if jitter_px > 1e-6 {
            signed_f32(mix_hash(&[s_seed, 31])) * jitter_px
        } else {
            0.0
        };

        items.push(RegionGpu {
            rect: [p0, 0, p1 - p0, 0],
            transform0: [base_anchor, seg0, seg1, jitter_perp],
            transform1: [0.0; 4],
            meta: [if selected { 1 } else { 0 }, 0, si, 0],
            params: [0.0; 4],
        });
    }

    Some((sw, items))
}

/// Build stable deterministic region IDs & survival score table for `disintegrate_main` (`GLT-030`).
fn build_disintegrate_gpu_data(
    w: u32,
    h: u32,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    ref_h: u32,
) -> Option<(Vec<u32>, Vec<RegionGpu>)> {
    let layout = module.str_param("layout", "hybrid");
    let survival_order = module.str_param("survival_order", "random");
    let min_size = module.param("min_size", 4.0).clamp(1.0, 512.0);
    let max_size = module.param("max_size", 48.0).clamp(min_size, 512.0);
    let collapse_angle_deg = module.param("collapse_angle_deg", 90.0);

    let mid_size = ((min_size + max_size) * 0.5).max(min_size).round() as u32;
    let band_count = ((ref_h.max(1) as f32) / mid_size.max(1) as f32)
        .round()
        .clamp(4.0, 256.0) as u32;
    let reg_kind = match layout {
        "bands" => RegionLayoutKind::Horizontal,
        "columns" => RegionLayoutKind::Vertical,
        _ => RegionLayoutKind::RectGrid,
    };

    let rmap = build_region_map(
        w,
        h,
        &RegionLayoutParams {
            kind: reg_kind,
            count: band_count,
            min_thickness: min_size.round().max(1.0) as u32,
            max_thickness: max_size.round().max(1.0) as u32,
            block_w: max_size.round().max(1.0) as u32,
            block_h: ((max_size * 0.65).max(min_size)).round().max(1.0) as u32,
            coverage: 1.0,
            clustering: 0.0,
            seed: mod_seed,
            epoch: 0, // strictly stable across progress/frames (`GLT-030`)
            ref_height: ref_h,
            ..RegionLayoutParams::default()
        },
        None,
        None,
    );
    if rmap.regions.len() > MAX_GLITCH_REGIONS {
        return None;
    }

    let theta = collapse_angle_deg.to_radians();
    let dir_x = theta.cos();
    let dir_y = theta.sin();

    let mut gpu_regions = Vec::with_capacity(rmap.regions.len().max(1));
    for (rid, r) in rmap.regions.iter().enumerate() {
        let rnd = unit_f32(mix_hash(&[mod_seed, rid as u32, 0x4449_5352]));
        let raw = if survival_order == "directional" {
            let rcx = (r.x0 as f32 + r.w as f32 * 0.5) / w.max(1) as f32 - 0.5;
            let rcy = (r.y0 as f32 + r.h as f32 * 0.5) / h.max(1) as f32 - 0.5;
            let proj = (rcx * dir_x + rcy * dir_y) + 0.5;
            proj.clamp(0.0, 1.0) * 0.86 + rnd * 0.14
        } else {
            rnd
        };
        let score = raw.clamp(0.0, 0.998);
        let color_t = unit_f32(mix_hash(&[mod_seed, rid as u32, 0x434F_4C52]));
        gpu_regions.push(RegionGpu {
            rect: [r.x0, r.y0, r.w, r.h],
            transform0: [0.0; 4],
            transform1: [0.0; 4],
            meta: [1, 0, rid as u32, 0],
            params: [score, color_t, 0.0, 0.0],
        });
    }
    if gpu_regions.is_empty() {
        gpu_regions.push(RegionGpu::default());
    }
    Some((rmap.ids, gpu_regions))
}

fn palette_3_linear_interp(palette_srgb: &[String], defaults: [&str; 3]) -> [[f32; 3]; 3] {
    match palette_srgb.len() {
        0 => [
            parse_hex_srgb_linear(defaults[0]),
            parse_hex_srgb_linear(defaults[1]),
            parse_hex_srgb_linear(defaults[2]),
        ],
        1 => {
            let c0 = parse_hex_srgb_linear(&palette_srgb[0]);
            [c0, c0, c0]
        }
        2 => {
            let c0 = parse_hex_srgb_linear(&palette_srgb[0]);
            let c1 = parse_hex_srgb_linear(&palette_srgb[1]);
            let mid = [
                0.5 * (c0[0] + c1[0]),
                0.5 * (c0[1] + c1[1]),
                0.5 * (c0[2] + c1[2]),
            ];
            [c0, mid, c1]
        }
        _ => [
            parse_hex_srgb_linear(&palette_srgb[0]),
            parse_hex_srgb_linear(&palette_srgb[1]),
            parse_hex_srgb_linear(&palette_srgb[2]),
        ],
    }
}

/// Attempt to execute the longest GPU-eligible prefix of `items` (up to `MAX_BATCH_PASSES`)
/// in a SINGLE VRAM upload -> N ping-pong compute passes -> ONE `device.poll(Wait)` readback!
///
/// Updates `frame` in place for all `outcome.executed` leading modules.
pub(crate) fn try_execute_batch_gpu(
    frame: &mut GlitchFrame,
    items: &[(&GlitchModuleInstance, u32, u32, i64)],
    ref_h: u32,
) -> GpuBatchOutcome {
    let empty = GpuBatchOutcome {
        executed: 0,
        elapsed_ms: Vec::new(),
    };
    if items.is_empty() || is_software_forced() {
        return empty;
    }

    let w = frame.width;
    let h = frame.height;
    if w == 0 || h == 0 {
        return empty;
    }
    let Some(pixels) = (w as usize).checked_mul(h as usize) else {
        return empty;
    };
    if pixels < MIN_GPU_PIXELS || pixels > MAX_GPU_PIXELS {
        return empty;
    }
    if frame.rgba.len() != pixels
        || frame.emission.len() != pixels
        || frame.signal.len() != pixels
        || frame.damage_mask.len() != pixels
        || frame.region_ids.len() != pixels
    {
        return empty;
    }

    let t_batch_start = std::time::Instant::now();

    #[derive(Clone, Copy)]
    enum PassOp {
        NoOp,
        SourceGate,
        Overload,
        ChannelDesync,
        Static,
        SignalInject,
        Fragment,
        PixelStream,
        Disintegrate,
    }

    struct PreparedPass {
        op: PassOp,
        uniforms: GlitchUniforms,
    }

    let mut passes: Vec<PreparedPass> = Vec::with_capacity(items.len().min(MAX_BATCH_PASSES));
    let mut all_regions: Vec<RegionGpu> = Vec::new();
    let mut upload_region_ids: Option<Vec<u32>> = None;
    let mut upload_edge_dist: Option<Vec<f32>> = None;
    let mut need_em_upload = false;
    let mut readback_em = false;
    let mut need_sig_upload = false;
    let mut readback_sig = false;
    let mut gpu_writes_rids = false;
    let mut prev_wrote_damage = false;
    let mut frame_has_damage_cache: Option<bool> = None;

    for &(module, mod_seed, epoch, clock_f) in items.iter().take(MAX_BATCH_PASSES) {
        // Reject if module carries spatial field bindings (CPU path blends masks cleanly)
        if module.fields.iter().any(|f| f.enabled) {
            break;
        }

        let mut uniforms = GlitchUniforms::default();
        uniforms.u0[0] = w;
        uniforms.u0[1] = h;
        uniforms.u1[0] = mod_seed;
        uniforms.u1[1] = epoch;
        uniforms.u1[2] = ref_h.max(1);
        uniforms.u1[3] = clock_f as u32;

        let op = match module.kind {
            GlitchModuleKind::SourceGate => {
                let vis = module.param("visibility", 1.0).clamp(0.0, 1.0);
                let blk_all = module.param("blackout_all", 0.0) > 0.5;
                if vis >= 1.0 && !blk_all {
                    PassOp::NoOp
                } else {
                    let mode = match module.str_param("blackout_mode", "opaque_black") {
                        "transparent" => 1u32,
                        "preserve_alpha" => 2u32,
                        _ => 0u32,
                    };
                    let gate_gen = if module.param("gate_generated", 0.0) > 0.5 { 1u32 } else { 0u32 };
                    let gate_em = if module.param("gate_emission", 0.0) > 0.5 { 1u32 } else { 0u32 };
                    let blk_u = if blk_all { 1u32 } else { 0u32 };
                    uniforms.u0[2] = mode;
                    uniforms.u0[3] = gate_gen | (gate_em << 1) | (blk_u << 2);
                    uniforms.f0 = [vis, 0.0, 0.0, 0.0];
                    if gate_em != 0 || blk_all {
                        need_em_upload = true;
                        readback_em = true;
                    }
                    if gate_gen != 0 || blk_all {
                        need_sig_upload = true;
                        readback_sig = true;
                    }
                    PassOp::SourceGate
                }
            }
            GlitchModuleKind::Overload => {
                let shaper_s = module.str_param("shaper", "soft_clip");
                let target_s = module.str_param("target", "injected");
                let cov = module.param("coverage", 0.50).clamp(0.0, 1.0);
                let amt = module.param("amount", 1.0);
                let sev = module.param("severity", 0.35);
                if amt <= 0.0 || sev <= 0.0 || cov <= 0.0 {
                    PassOp::NoOp
                } else if cov >= 0.999
                    && matches!(shaper_s, "soft_clip" | "hard_clip" | "fold" | "none")
                    && matches!(target_s, "injected" | "source" | "combined")
                {
                    let target = match target_s {
                        "source" => 1u32,
                        "combined" => 2u32,
                        _ => 0u32,
                    };
                    let shaper = match shaper_s {
                        "hard_clip" => 1u32,
                        "fold" => 2u32,
                        "none" => 3u32,
                        _ => 0u32,
                    };
                    uniforms.u0[2] = target;
                    uniforms.u0[3] = shaper;
                    uniforms.f0 = [
                        amt.clamp(0.0, 1.0),
                        module.param("gain", 3.0).clamp(0.0, 64.0),
                        module.param("rail", 4.0).clamp(0.05, 64.0),
                        module.param("bias", 0.0).clamp(-4.0, 4.0),
                    ];
                    uniforms.f1 = [
                        module.param("chroma_gain", 1.2).clamp(0.0, 4.0),
                        module.param("white_core", 0.35).clamp(0.0, 1.0),
                        module.param("luma_floor", 0.0).clamp(0.0, 1.0),
                        module.param("source_attenuation", 0.25).clamp(0.0, 1.0),
                    ];
                    uniforms.f2 = [module.param("emission_mix", 1.0).clamp(0.0, 1.0), cov, 0.0, 0.0];
                    need_em_upload = true;
                    readback_em = true;
                    PassOp::Overload
                } else {
                    break;
                }
            }
            GlitchModuleKind::ChannelDesync => {
                let dom = module.str_param("color_domain", "rgb");
                let alpha_pol_s = module.str_param("alpha_policy", "follow_source");
                let cov = module.param("coverage", 1.0).clamp(0.0, 1.0);
                let region_only = module.param("region_only", 0.0) >= 0.5;
                let has_dmg = if !region_only || prev_wrote_damage {
                    true
                } else {
                    *frame_has_damage_cache
                        .get_or_insert_with(|| frame.damage_mask.par_iter().any(|&v| v > 1e-4))
                };
                let has_delay = module.param("r_delay", 0.0).abs() >= 0.5
                    || module.param("g_delay", 0.0).abs() >= 0.5
                    || module.param("b_delay", 0.0).abs() >= 0.5;
                let has_pix = module.param("r_pixelate", 1.0) > 1.01
                    || module.param("g_pixelate", 1.0) > 1.01
                    || module.param("b_pixelate", 1.0) > 1.01;
                if dom == "rgb"
                    && alpha_pol_s != "independent"
                    && cov >= 0.999
                    && has_dmg
                    && !has_delay
                    && !has_pix
                {
                    let flt = filter_code(parse_filter(module.str_param("sampling", "nearest")));
                    let edge = edge_code(parse_edge(module.str_param("edge_mode", "clamp")));
                    let alpha_pol = match alpha_pol_s {
                        "union" | "union_shifted" => 1u32,
                        "independent" => 2u32,
                        _ => 0u32,
                    };
                    let mut ch_flags = 0u32;
                    if module.param("r_mute", 0.0) > 0.5 { ch_flags |= 1 << 0; }
                    if module.param("g_mute", 0.0) > 0.5 { ch_flags |= 1 << 1; }
                    if module.param("b_mute", 0.0) > 0.5 { ch_flags |= 1 << 2; }
                    if module.param("r_invert", 0.0) > 0.5 { ch_flags |= 1 << 3; }
                    if module.param("g_invert", 0.0) > 0.5 { ch_flags |= 1 << 4; }
                    if module.param("b_invert", 0.0) > 0.5 { ch_flags |= 1 << 5; }

                    uniforms.u0[2] = flt | (edge << 2) | (alpha_pol << 4);
                    uniforms.u0[3] = ch_flags;
                    uniforms.f0 = [
                        to_out_px(module, module.param("r_dx", -2.0), h, ref_h),
                        to_out_px(module, module.param("r_dy", 0.0), h, ref_h),
                        to_out_px(module, module.param("g_dx", 0.0), h, ref_h),
                        to_out_px(module, module.param("g_dy", 0.0), h, ref_h),
                    ];
                    uniforms.f1 = [
                        to_out_px(module, module.param("b_dx", 2.0), h, ref_h),
                        to_out_px(module, module.param("b_dy", 0.0), h, ref_h),
                        module.param("r_scale", 1.0).clamp(0.125, 8.0),
                        module.param("g_scale", 1.0).clamp(0.125, 8.0),
                    ];
                    uniforms.f2 = [
                        module.param("b_scale", 1.0).clamp(0.125, 8.0),
                        module.param("r_gain", 1.0).clamp(0.0, 16.0),
                        module.param("g_gain", 1.0).clamp(0.0, 16.0),
                        module.param("b_gain", 1.0).clamp(0.0, 16.0),
                    ];
                    uniforms.f3 = [
                        module.param("r_bias", 0.0).clamp(-4.0, 4.0),
                        module.param("g_bias", 0.0).clamp(-4.0, 4.0),
                        module.param("b_bias", 0.0).clamp(-4.0, 4.0),
                        module.param("amount", 1.0).clamp(0.0, 1.0),
                    ];
                    uniforms.f4 = [
                        module.param("m00", 1.0),
                        module.param("m01", 0.0),
                        module.param("m02", 0.0),
                        module.param("quant_bits", 0.0).clamp(0.0, 16.0),
                    ];
                    uniforms.f5 = [
                        module.param("m10", 0.0),
                        module.param("m11", 1.0),
                        module.param("m12", 0.0),
                        module.param("region_only", 0.0),
                    ];
                    uniforms.f6 = [
                        module.param("m20", 0.0),
                        module.param("m21", 0.0),
                        module.param("m22", 1.0),
                        cov,
                    ];
                    need_em_upload = true;
                    if !region_only {
                        readback_em = true;
                        if uniforms.f3[3] > 1e-4 {
                            prev_wrote_damage = true;
                        }
                    }
                    PassOp::ChannelDesync
                } else {
                    break;
                }
            }
            GlitchModuleKind::Static => {
                let mode_s = module.str_param("mode", "clustered_speckle");
                let has_tail = module.param("impulse_tail", 0.0) > 0.5;
                if !has_tail
                    && matches!(
                        mode_s,
                        "white"
                            | "impulse"
                            | "scanline"
                            | "vertical_column"
                            | "block"
                            | "clustered_speckle"
                            | "raster_interference"
                    )
                {
                    let mode = match mode_s {
                        "white" => 0u32,
                        "impulse" => 1u32,
                        "scanline" => 2u32,
                        "vertical_column" => 3u32,
                        "block" => 4u32,
                        "raster_interference" => 6u32,
                        _ => 5u32,
                    };
                    let alpha_pol = match module.str_param("alpha_policy", "respect_source_alpha") {
                        "generate_coverage" => 0u32,
                        "separate_emission" => 2u32,
                        _ => 1u32,
                    };
                    let sep_em = if module.str_param("placement", "overlay") == "separate_emission" {
                        1u32
                    } else {
                        0u32
                    };
                    let use_dmg = if module.param("use_damage_mask", 0.0) > 0.5 {
                        1u32
                    } else {
                        0u32
                    };
                    let pal = palette_3_linear(&module.palette_srgb, ["#FFFFFF", "#3BF0FF", "#7B5CFF"]);

                    uniforms.u0[2] = mode;
                    uniforms.u0[3] = alpha_pol | (sep_em << 2) | (use_dmg << 3);
                    uniforms.f0 = [
                        module.param("amount", 1.0).clamp(0.0, 1.0),
                        module.param("density", 0.10).clamp(0.0, 1.0),
                        module.param("amplitude", 0.20).clamp(0.0, 8.0),
                        scale_ref_px(module.param("coarse_scale", 32.0).max(1.0), h, ref_h).max(1.0),
                    ];
                    uniforms.f1 = [
                        scale_ref_px(module.param("fine_scale", 1.0).max(0.5), h, ref_h).max(1.0),
                        module.param("correlation", 0.60).clamp(0.0, 1.0),
                        module.param("anisotropy", 0.70).clamp(0.0, 1.0),
                        module.param("channel_corr", 0.80).clamp(0.0, 1.0),
                    ];
                    uniforms.f2 = [
                        pal[0][0],
                        pal[0][1],
                        pal[0][2],
                        module.param("direction_deg", 90.0).to_radians(),
                    ];
                    uniforms.f3 = [pal[1][0], pal[1][1], pal[1][2], 0.0];
                    uniforms.f4 = [pal[2][0], pal[2][1], pal[2][2], 0.0];
                    need_em_upload = true;
                    readback_em = true;
                    need_sig_upload = true;
                    readback_sig = true;
                    PassOp::Static
                } else {
                    break;
                }
            }
            GlitchModuleKind::SignalInject => {
                let src = module.str_param("signal_source", "procedural");
                let orient = module.str_param("orientation", "horizontal");
                if src == "procedural" && matches!(orient, "horizontal" | "vertical" | "diagonal") {
                    let sig_items =
                        build_signal_inject_items(w, h, module, mod_seed, epoch, clock_f, ref_h);
                    if all_regions.len() + sig_items.len() > MAX_BATCH_REGIONS {
                        break;
                    }
                    let reg_base = all_regions.len() as u32;
                    let item_count = sig_items.len() as u32;
                    all_regions.extend(sig_items);

                    let blend = match module.str_param("blend", "replace") {
                        "add_emission" | "add" => 1u32,
                        "screen" => 2u32,
                        "subtract" => 3u32,
                        "over" => 4u32,
                        _ => 0u32,
                    };
                    let hole_pol = match module.str_param("hole_policy", "reveal_source") {
                        "reveal_lower" => 1u32,
                        "black" => 2u32,
                        "transparent" => 3u32,
                        _ => 0u32,
                    };
                    let alpha_pol = match module.str_param("alpha_policy", "generate_coverage") {
                        "respect_source_alpha" => 1u32,
                        "separate_emission" => 2u32,
                        _ => 0u32,
                    };
                    let wave = match module.str_param("waveform", "pulse") {
                        "sine" => 1u32,
                        "constant" => 2u32,
                        "raster" | "raster_stripe" => 3u32,
                        "binary_noise" | "binary" => 4u32,
                        _ => 0u32,
                    };
                    let overlap = match module.str_param("overlap_mode", "over") {
                        "max" => 1u32,
                        "add" | "additive" => 2u32,
                        _ => 0u32,
                    };
                    let pal = palette_3_linear(&module.palette_srgb, ["#1734A0", "#24DDEB", "#D6FFFF"]);

                    uniforms.u0[2] = item_count;
                    uniforms.u0[3] = blend
                        | (hole_pol << 3)
                        | (alpha_pol << 5)
                        | (wave << 7)
                        | (overlap << 10);
                    uniforms.u2[0] = reg_base;

                    let res_scale = h.max(1) as f32 / ref_h.max(1) as f32;
                    let detail_scale = module.param("detail_scale", 1.0).clamp(0.1, 8.0);
                    let fine_cell_ref = module.param("fine_cell_size", 3.0).clamp(0.5, 64.0);
                    let hole_w_px = to_out_px(
                        module,
                        module.param("hole_w", 40.0).clamp(1.0, 512.0) * detail_scale,
                        h,
                        ref_h,
                    )
                    .max(1.0);
                    let hole_h_px = to_out_px(
                        module,
                        module.param("hole_h", 8.0).clamp(1.0, 512.0) * detail_scale,
                        h,
                        ref_h,
                    )
                    .max(1.0);
                    let fine_cell_x = to_out_px(module, fine_cell_ref * detail_scale, h, ref_h).max(1.0);
                    let fine_cell_y =
                        to_out_px(module, fine_cell_ref * (2.0 / 3.0) * detail_scale, h, ref_h)
                            .max(1.0);

                    let amt = module.param("amount", 1.0).clamp(0.0, 1.0);
                    uniforms.f0 = [
                        pal[0][0],
                        pal[0][1],
                        pal[0][2],
                        module.param("white_core", 0.25).clamp(0.0, 1.0),
                    ];
                    uniforms.f1 = [
                        pal[1][0],
                        pal[1][1],
                        pal[1][2],
                        module.param("emission_gain", 2.5).clamp(0.0, 64.0),
                    ];
                    uniforms.f2 = [
                        pal[2][0],
                        pal[2][1],
                        pal[2][2],
                        module.param("source_attenuation", 0.0).clamp(0.0, 1.0),
                    ];
                    uniforms.f3 = [
                        amt,
                        to_out_px(module, module.param("feather", 1.0).max(0.0), h, ref_h),
                        module.param("coarse_hole_coverage", 0.18).clamp(0.0, 1.0),
                        module.param("fine_dropout", 0.12).clamp(0.0, 1.0),
                    ];
                    uniforms.f4 = [
                        hole_w_px,
                        hole_h_px,
                        module.param("carrier_freq", 90.0).clamp(0.0, 1024.0),
                        module.param("carrier_phase", 0.0),
                    ];
                    uniforms.f5 = [
                        module.param("carrier_contrast", 0.25).clamp(0.0, 1.0),
                        module.param("static_amount", 0.25).clamp(0.0, 1.0),
                        res_scale.max(0.05),
                        module.param("coverage_target", 0.0).clamp(0.0, 1.0),
                    ];
                    uniforms.f6 = [fine_cell_x, fine_cell_y, hole_w_px.max(2.0), 0.0];

                    need_em_upload = true;
                    readback_em = true;
                    need_sig_upload = true;
                    readback_sig = true;
                    gpu_writes_rids = true;
                    let cov_t = module.params.get("coverage_target").copied().unwrap_or(1.0);
                    if amt > 1e-4 && cov_t > 1e-4 {
                        prev_wrote_damage = true;
                    }
                    PassOp::SignalInject
                } else {
                    break;
                }
            }
            GlitchModuleKind::Fragment => {
                let tmode = module.str_param("transform_mode", "sample_displacement");
                let fmode = module.str_param("fill_mode", "source");
                let special_ops = module.param("dup_prob", 0.0) > 1e-4
                    || module.param("op_invert_w", 0.0) > 1e-4
                    || module.param("op_tint_w", 0.0) > 1e-4
                    || module.param("op_swap_w", 0.0) > 1e-4
                    || module.param("op_pixelate_w", 0.0) > 1e-4
                    || module.param("op_erase_w", 0.0) > 1e-4;
                if tmode == "sample_displacement" && fmode == "source" && !special_ops {
                    // Flush batch before Fragment if a prior pass already touched region_ids or if
                    // content-adaptive layout needs the updated frame.rgba from prior passes.
                    let lkind = RegionLayoutKind::from_str(module.str_param("layout", "horizontal"));
                    let needs_luma = matches!(
                        lkind,
                        RegionLayoutKind::AdaptiveQuadtree | RegionLayoutKind::LumaEdge
                    );
                    if upload_region_ids.is_some()
                        || gpu_writes_rids
                        || (needs_luma && !passes.is_empty())
                    {
                        break;
                    }
                    let Some((rids, edist, regs)) =
                        build_fragment_gpu_data(frame, module, mod_seed, epoch, ref_h)
                    else {
                        break;
                    };
                    if all_regions.len() + regs.len() > MAX_BATCH_REGIONS {
                        break;
                    }
                    let any_selected = regs.iter().any(|r| (r.meta[0] & 1) != 0);
                    let reg_base = all_regions.len() as u32;
                    let reg_count = regs.len() as u32;
                    all_regions.extend(regs);

                    let flt = filter_code(parse_filter(module.str_param("sampling", "nearest")));
                    let edge = edge_code(parse_edge(module.str_param("edge_mode", "clamp")));
                    uniforms.u0[2] = reg_count;
                    uniforms.u0[3] = flt | (edge << 2);
                    uniforms.u2[0] = reg_base;

                    upload_region_ids = Some(rids);
                    upload_edge_dist = Some(edist);
                    need_em_upload = true;
                    readback_em = true;
                    need_sig_upload = true;
                    if any_selected && module.param("amount", 1.0) > 1e-4 {
                        prev_wrote_damage = true;
                    }
                    PassOp::Fragment
                } else {
                    break;
                }
            }
            GlitchModuleKind::PixelStream => {
                let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
                let coverage = module.param("coverage", 0.30).clamp(0.0, 1.0);
                let collapse = module.param("collapse", 0.50).clamp(0.0, 1.0);
                let feedback = module.param("feedback", 0.0).clamp(0.0, 0.95);
                let emission_boost = module.param("emission_boost", 0.0).clamp(0.0, 16.0);
                let variant_s = module.str_param("variant", "single_sample");
                let dir_s = module.str_param("direction", "vertical");
                let src_sel = module.str_param("source_select", "manual");
                let ch_var = module.param("channel_variation", 0.0).clamp(0.0, 1.0);

                if amount <= 1e-6
                    || coverage <= 1e-6
                    || (collapse <= 1e-6 && feedback <= 1e-6 && emission_boost <= 1e-6)
                {
                    PassOp::NoOp
                } else if feedback <= 1e-6
                    && ch_var <= 1e-6
                    && matches!(
                        variant_s,
                        "single_sample" | "strip_stretch" | "repeat" | "step"
                    )
                    && matches!(dir_s, "vertical" | "horizontal")
                    && matches!(src_sel, "manual" | "random")
                {
                    let is_horiz = dir_s == "horizontal";
                    let Some((sw, strip_items)) =
                        build_pixel_stream_gpu_items(w, h, module, mod_seed, epoch, ref_h, is_horiz)
                    else {
                        break;
                    };
                    if all_regions.len() + strip_items.len() > MAX_BATCH_REGIONS {
                        break;
                    }
                    let any_strip_sel = strip_items.iter().any(|r| (r.meta[0] & 1) != 0);
                    let reg_base = all_regions.len() as u32;
                    let n_strips = strip_items.len() as u32;
                    all_regions.extend(strip_items);

                    let is_abs_px = matches!(
                        module.str_param("size_units", "reference_px"),
                        "absolute_px" | "px"
                    );
                    let to_px = |v: f32| -> f32 {
                        if is_abs_px {
                            v
                        } else {
                            scale_ref_px(v, h, ref_h)
                        }
                    };
                    let flt = filter_code(parse_filter(module.str_param("sampling", "linear")));
                    let edge = edge_code(parse_edge(module.str_param("edge_mode", "clamp")));
                    let var_code = match variant_s {
                        "strip_stretch" => 1u32,
                        "repeat" => 2u32,
                        "step" => 3u32,
                        _ => 0u32,
                    };
                    let alpha_ext = if module.str_param("alpha_policy", "follow_source") == "extend"
                    {
                        1u32
                    } else {
                        0u32
                    };
                    let stream_length = module.param("stream_length", 0.80).clamp(0.01, 2.0);
                    let full_ext = if coverage >= 0.999 && stream_length >= 0.799 {
                        1u32
                    } else {
                        0u32
                    };
                    let strip_w_src =
                        to_px(module.param("strip_width", 2.0).clamp(1.0, 512.0)).max(1.0);
                    let step_px = module.param("step_px", 1.0).clamp(1.0, 128.0);
                    let feather_px = to_px(module.param("feather", 0.0).clamp(0.0, 64.0));

                    uniforms.u0[2] = n_strips;
                    uniforms.u0[3] = flt
                        | (edge << 2)
                        | ((if is_horiz { 1u32 } else { 0u32 }) << 4)
                        | (var_code << 5)
                        | (alpha_ext << 7)
                        | (full_ext << 8);
                    uniforms.u2 = [reg_base, sw, 0, 0];
                    uniforms.f0 = [amount, collapse, strip_w_src, step_px];
                    uniforms.f1 = [feather_px, emission_boost, 0.0, 0.0];

                    need_em_upload = true;
                    readback_em = true;
                    if emission_boost > 1e-6 {
                        need_sig_upload = true;
                        readback_sig = true;
                    }
                    if any_strip_sel {
                        prev_wrote_damage = true;
                    }
                    PassOp::PixelStream
                } else {
                    break;
                }
            }
            GlitchModuleKind::Disintegrate => {
                let amount = module.param("amount", 1.0).clamp(0.0, 1.0);
                let progress = module.param("progress", 0.0).clamp(0.0, 1.0);
                let survival_order = module.str_param("survival_order", "random");
                if amount <= 1e-6 || progress <= 0.0 {
                    PassOp::NoOp
                } else if matches!(survival_order, "random" | "directional")
                    && module.palette_srgb.len() <= 3
                {
                    if upload_region_ids.is_some() || gpu_writes_rids {
                        break;
                    }
                    let Some((rids, regs)) =
                        build_disintegrate_gpu_data(w, h, module, mod_seed, ref_h)
                    else {
                        break;
                    };
                    if all_regions.len() + regs.len() > MAX_BATCH_REGIONS {
                        break;
                    }
                    let any_disint = regs.iter().any(|r| r.params[0] < progress);
                    let reg_base = all_regions.len() as u32;
                    let n_reg = regs.len() as u32;
                    all_regions.extend(regs);

                    let layout = module.str_param("layout", "hybrid");
                    let is_hybrid = if layout == "hybrid" { 1u32 } else { 0u32 };
                    let alpha_mode = match module.str_param("alpha_mode", "opaque_black") {
                        "transparent" => 1u32,
                        "preserve_alpha" => 2u32,
                        _ => 0u32,
                    };
                    let softness = module.param("softness", 0.04).clamp(0.0, 0.5);
                    let line_conv = module.param("line_conv_point", 0.55).clamp(0.10, 0.90);
                    let line_w_px =
                        scale_ref_px(module.param("line_width", 2.0).clamp(0.5, 64.0), h, ref_h)
                            .max(1.0);
                    let pt_px = scale_ref_px(
                        module.param("point_size", 2.0).clamp(1.0, 32.0),
                        h,
                        ref_h,
                    )
                    .round()
                    .max(1.0) as u32;
                    let source_color_mix = module.param("source_color_mix", 0.50).clamp(0.0, 1.0);
                    let emission_gain = module.param("emission_gain", 1.8).clamp(0.0, 16.0);
                    let persistence_frames =
                        module.param("persistence_frames", 0.0).clamp(0.0, 60.0);
                    let release_win = (0.12 + persistence_frames * 0.012).clamp(0.08, 0.65);
                    let theta = module.param("collapse_angle_deg", 90.0).to_radians();
                    let dir_x = theta.cos();
                    let dir_y = theta.sin();
                    let axis_span = ((w as f32) * dir_x.abs() + (h as f32) * dir_y.abs()).max(1.0);
                    let pal = palette_3_linear_interp(
                        &module.palette_srgb,
                        ["#2738CD", "#6145FF", "#E336EB"],
                    );

                    uniforms.u0[2] = n_reg;
                    uniforms.u0[3] = is_hybrid | (alpha_mode << 1);
                    uniforms.u1[3] = pt_px;
                    uniforms.u2[0] = reg_base;
                    uniforms.f0 = [amount, progress, softness, line_conv];
                    uniforms.f1 = [line_w_px, source_color_mix, emission_gain, persistence_frames];
                    uniforms.f2 = [release_win, dir_x, dir_y, axis_span];
                    uniforms.f3 = [pal[0][0], pal[0][1], pal[0][2], 0.0];
                    uniforms.f4 = [pal[1][0], pal[1][1], pal[1][2], 0.0];
                    uniforms.f5 = [pal[2][0], pal[2][1], pal[2][2], 0.0];

                    upload_region_ids = Some(rids);
                    need_em_upload = true;
                    readback_em = true;
                    if emission_gain > 1e-6 && (progress < 1.0 || persistence_frames > 1e-5) {
                        need_sig_upload = true;
                        readback_sig = true;
                    }
                    if any_disint {
                        prev_wrote_damage = true;
                    }
                    PassOp::Disintegrate
                } else {
                    break;
                }
            }
            _ => break,
        };

        passes.push(PreparedPass { op, uniforms });
    }

    if passes.is_empty() {
        return empty;
    }

    let executed_count = passes.len();
    let active_passes: Vec<&PreparedPass> = passes
        .iter()
        .filter(|p| !matches!(p.op, PassOp::NoOp))
        .collect();

    // Lock shared GPU device and sync if GPU config changed
    let mut guard = gpu_lock().lock().unwrap_or_else(|e| e.into_inner());
    sync_glitch_gpu_cache(&mut guard);
    let Some(st) = guard.state.as_mut() else {
        return empty;
    };

    // Fast path when every module in the GPU batch was a verified neutral bypass
    if active_passes.is_empty() {
        let per_ms = t_batch_start.elapsed().as_secs_f64() * 1000.0 / executed_count as f64;
        return GpuBatchOutcome {
            executed: executed_count,
            elapsed_ms: vec![per_ms; executed_count],
        };
    }

    let reg_count = all_regions.len().max(16);
    if !st.ensure_pool(pixels, reg_count) {
        return empty;
    }

    let pool = match st.pool.as_ref() {
        Some(p) => p,
        None => return empty,
    };

    let vec4_bytes = (pixels * 16) as u64;
    let u32_bytes = (pixels * 4) as u64;

    // Pack all active passes' uniforms into one aligned contiguous upload
    let stride = st.uniform_stride as usize;
    let mut uniform_blob = vec![0u8; active_passes.len() * stride];
    for (slot, pass) in active_passes.iter().enumerate() {
        let dst = &mut uniform_blob[slot * stride..slot * stride + std::mem::size_of::<GlitchUniforms>()];
        dst.copy_from_slice(bytemuck::bytes_of(&pass.uniforms));
    }
    st.queue.write_buffer(&st.uniform_buf, 0, &uniform_blob);

    // Single VRAM upload for the entire batch
    st.queue
        .write_buffer(&pool.src_rgba, 0, bytemuck::cast_slice(&frame.rgba));

    if need_em_upload {
        let em_packed = pack_em_dmg(frame);
        st.queue
            .write_buffer(&pool.em_buf, 0, bytemuck::cast_slice(&em_packed));
    }

    if need_sig_upload {
        let sig_packed = pack_sig_edge(frame, upload_edge_dist.as_deref());
        st.queue
            .write_buffer(&pool.sig_buf, 0, bytemuck::cast_slice(&sig_packed));
    }

    if let Some(ref rids) = upload_region_ids {
        st.queue
            .write_buffer(&pool.region_ids, 0, bytemuck::cast_slice(rids));
    } else if gpu_writes_rids {
        st.queue
            .write_buffer(&pool.region_ids, 0, bytemuck::cast_slice(&frame.region_ids));
    }

    if !all_regions.is_empty() {
        st.queue
            .write_buffer(&pool.regions, 0, bytemuck::cast_slice(&all_regions));
    }

    // Encode all active passes with ping-pong RGBA bind groups in ONE CommandEncoder submission!
    // One ComputePass per module guarantees strict cross-vendor storage-buffer memory barriers
    // and valid read/write aliasing transitions on Vulkan, DX12, and Metal.
    let mut encoder = st
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("glitch_batch_enc"),
        });

    let wg_x = (w + 7) / 8;
    let wg_y = (h + 7) / 8;
    let mut ping = false; // false => src_rgba -> dst_rgba; true => dst_rgba -> src_rgba

    for (slot, pass) in active_passes.iter().enumerate() {
        let pipe = match pass.op {
            PassOp::SourceGate => &st.p_source_gate,
            PassOp::Overload => &st.p_overload,
            PassOp::ChannelDesync => &st.p_channel_desync,
            PassOp::Static => &st.p_static,
            PassOp::SignalInject => &st.p_signal_inject,
            PassOp::Fragment => &st.p_fragment_gather,
            PassOp::PixelStream => &st.p_pixel_stream,
            PassOp::Disintegrate => &st.p_disintegrate,
            PassOp::NoOp => continue,
        };
        let bg = if !ping {
            &pool.bg_a_to_b
        } else {
            &pool.bg_b_to_a
        };
        let dyn_off = (slot as u32) * (st.uniform_stride as u32);
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("glitch_batch_pass"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(pipe);
            cpass.set_bind_group(0, bg, &[dyn_off]);
            cpass.dispatch_workgroups(wg_x, wg_y, 1);
        }
        ping = !ping;
    }

    let final_rgba_buf = if ping { &pool.dst_rgba } else { &pool.src_rgba };
    let need_rid_readback = gpu_writes_rids;

    encoder.copy_buffer_to_buffer(final_rgba_buf, 0, &pool.staging_rgba, 0, vec4_bytes);
    if readback_em {
        encoder.copy_buffer_to_buffer(&pool.em_buf, 0, &pool.staging_em, 0, vec4_bytes);
    }
    if readback_sig {
        encoder.copy_buffer_to_buffer(&pool.sig_buf, 0, &pool.staging_sig, 0, vec4_bytes);
    }
    if need_rid_readback {
        encoder.copy_buffer_to_buffer(&pool.region_ids, 0, &pool.staging_u32, 0, u32_bytes);
    }

    st.queue.submit(Some(encoder.finish()));

    // Queue ALL staging map requests first, then wait with ONE single `device.poll(Maintain::Wait)`,
    // and unpack directly from mapped memory with ZERO intermediate `Vec<u8>` readback copies!
    let rgba_slice = pool.staging_rgba.slice(0..vec4_bytes);
    let (tx_rgba, rx_rgba) = std::sync::mpsc::channel();
    rgba_slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx_rgba.send(r);
    });

    let em_map = if readback_em {
        let s = pool.staging_em.slice(0..vec4_bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        s.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        Some((s, rx))
    } else {
        None
    };

    let sig_map = if readback_sig {
        let s = pool.staging_sig.slice(0..vec4_bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        s.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        Some((s, rx))
    } else {
        None
    };

    let rid_map = if need_rid_readback {
        let s = pool.staging_u32.slice(0..u32_bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        s.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        Some((s, rx))
    } else {
        None
    };

    st.device.poll(wgpu::Maintain::Wait);

    let ok_rgba = matches!(rx_rgba.recv(), Ok(Ok(())));
    let ok_em = em_map
        .as_ref()
        .map(|(_, rx)| matches!(rx.recv(), Ok(Ok(()))))
        .unwrap_or(true);
    let ok_sig = sig_map
        .as_ref()
        .map(|(_, rx)| matches!(rx.recv(), Ok(Ok(()))))
        .unwrap_or(true);
    let ok_rid = rid_map
        .as_ref()
        .map(|(_, rx)| matches!(rx.recv(), Ok(Ok(()))))
        .unwrap_or(true);

    if !(ok_rgba && ok_em && ok_sig && ok_rid) {
        if ok_rgba {
            pool.staging_rgba.unmap();
        }
        if readback_em && ok_em {
            pool.staging_em.unmap();
        }
        if readback_sig && ok_sig {
            pool.staging_sig.unmap();
        }
        if need_rid_readback && ok_rid {
            pool.staging_u32.unmap();
        }
        return empty;
    }

    {
        let mapped = rgba_slice.get_mapped_range();
        let dst_slice: &[[f32; 4]] = bytemuck::cast_slice(&mapped);
        frame.rgba.copy_from_slice(dst_slice);
    }
    pool.staging_rgba.unmap();

    if let Some((s, _)) = em_map {
        {
            let mapped = s.get_mapped_range();
            unpack_em_dmg(&mapped, frame);
        }
        pool.staging_em.unmap();
    }

    if let Some((s, _)) = sig_map {
        {
            let mapped = s.get_mapped_range();
            unpack_sig(&mapped, frame);
        }
        pool.staging_sig.unmap();
    }

    if let Some((s, _)) = rid_map {
        {
            let mapped = s.get_mapped_range();
            let rid_slice: &[u32] = bytemuck::cast_slice(&mapped);
            frame.region_ids.copy_from_slice(rid_slice);
        }
        pool.staging_u32.unmap();
    } else if let Some(rids) = upload_region_ids {
        frame.region_ids = rids;
    }

    let per_ms = t_batch_start.elapsed().as_secs_f64() * 1000.0 / executed_count as f64;
    GpuBatchOutcome {
        executed: executed_count,
        elapsed_ms: vec![per_ms; executed_count],
    }
}

/// Attempt to execute `module` on the GPU in full 32-bit float HDR precision (`G-012`, `GLT-021`).
/// Returns `true` if handled on GPU (updating `frame` in place), or `false` to fall back seamlessly
/// to the CPU reference implementation.
pub fn try_execute_module_gpu(
    frame: &mut GlitchFrame,
    module: &GlitchModuleInstance,
    mod_seed: u32,
    epoch: u32,
    clock_f: i64,
    ref_h: u32,
) -> bool {
    try_execute_batch_gpu(frame, &[(module, mod_seed, epoch, clock_f)], ref_h).executed == 1
}

/// Complete native WGSL compute shader library for Undithered Advanced Glitch (`G-012`).
/// Validated at runtime by `wgpu::naga` before pipeline creation (`GLT-044`).
pub const GLITCH_WGSL: &str = r#"
struct RegionGpu {
    rect: vec4<u32>,
    transform0: vec4<f32>,
    transform1: vec4<f32>,
    r_meta: vec4<u32>,
    r_params: vec4<f32>,
};

struct GlitchUniforms {
    u0: vec4<u32>,
    u1: vec4<u32>,
    u2: vec4<u32>,
    u3: vec4<u32>,
    f0: vec4<f32>,
    f1: vec4<f32>,
    f2: vec4<f32>,
    f3: vec4<f32>,
    f4: vec4<f32>,
    f5: vec4<f32>,
    f6: vec4<f32>,
    f7: vec4<f32>,
    f8: vec4<f32>,
    f9: vec4<f32>,
    f10: vec4<f32>,
    f11: vec4<f32>,
};

@group(0) @binding(0) var<storage, read> src_rgba: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> dst_rgba: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> em_buf: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> sig_buf: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> region_ids: array<u32>;
@group(0) @binding(5) var<storage, read> regions: array<RegionGpu>;
@group(0) @binding(6) var<uniform> params: GlitchUniforms;

const PI: f32 = 3.14159265358979323846;
const TAU: f32 = 6.28318530717958647692;
const INVALID_REGION_ID: u32 = 0xffffffffu;

// ============================================================================
// Bit-identical CPU/GPU integer hash & math helpers (GLT-006)
// ============================================================================

fn hash32(input: u32) -> u32 {
    var x: u32 = input;
    x = x ^ (x >> 16u);
    x = x * 0x7feb352du;
    x = x ^ (x >> 15u);
    x = x * 0x846ca68bu;
    return x ^ (x >> 16u);
}

fn random01(x: u32) -> f32 {
    return f32(hash32(x) >> 8u) * (1.0 / 16777216.0);
}

fn rotl32(v: u32, bits: u32) -> u32 {
    return (v << bits) | (v >> (32u - bits));
}

fn mix2(a: u32, b: u32) -> u32 {
    var h: u32 = 0x9e3779b9u;
    h = hash32(h ^ (a * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    h = hash32(h ^ (b * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    return hash32(h);
}

fn mix3(a: u32, b: u32, c: u32) -> u32 {
    var h: u32 = 0x9e3779b9u;
    h = hash32(h ^ (a * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    h = hash32(h ^ (b * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    h = hash32(h ^ (c * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    return hash32(h);
}

fn mix4(a: u32, b: u32, c: u32, d: u32) -> u32 {
    var h: u32 = 0x9e3779b9u;
    h = hash32(h ^ (a * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    h = hash32(h ^ (b * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    h = hash32(h ^ (c * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    h = hash32(h ^ (d * 0x85ebca6bu));
    h = rotl32(h, 13u) * 5u + 0xe6546b64u;
    return hash32(h);
}

fn luma709(rgb: vec3<f32>) -> f32 {
    return 0.2126 * rgb.x + 0.7152 * rgb.y + 0.0722 * rgb.z;
}

fn euclid_mod_i32(a: i32, b: i32) -> i32 {
    let r = a % b;
    return select(r, r + b, r < 0);
}

fn resolve_coord(c: i32, extent: i32, policy: u32) -> i32 {
    if (extent <= 0) {
        return -1;
    }
    if (policy == 0u) {
        return clamp(c, 0, extent - 1);
    } else if (policy == 1u) {
        return euclid_mod_i32(c, extent);
    } else if (policy == 2u) {
        if (extent == 1) {
            return 0;
        }
        let period = 2 * (extent - 1);
        let m = euclid_mod_i32(c, period);
        return clamp(select(m, period - m, m >= extent), 0, extent - 1);
    } else {
        if (c < 0 || c >= extent) {
            return -1;
        }
        return c;
    }
}

fn fetch_src(ix: i32, iy: i32, extent: vec2<u32>, policy: u32) -> vec4<f32> {
    let rx = resolve_coord(ix, i32(extent.x), policy);
    let ry = resolve_coord(iy, i32(extent.y), policy);
    if (rx < 0 || ry < 0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let p = src_rgba[u32(ry) * extent.x + u32(rx)];
    // Sanitize zero-alpha hidden RGB sentinel pixels so they never bleed across gathers (GLT-027)
    if (p.w <= 0.00001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return p;
}

fn sample_rgba_hdr(x: f32, y: f32, extent: vec2<u32>, filter_mode: u32, policy: u32) -> vec4<f32> {
    if (filter_mode == 0u) {
        let ix = i32(floor(x + 0.5));
        let iy = i32(floor(y + 0.5));
        return fetch_src(ix, iy, extent, policy);
    }
    let x0 = i32(floor(x));
    let y0 = i32(floor(y));
    let fx = x - f32(x0);
    let fy = y - f32(y0);
    let c00 = fetch_src(x0, y0, extent, policy);
    let c10 = fetch_src(x0 + 1, y0, extent, policy);
    let c01 = fetch_src(x0, y0 + 1, extent, policy);
    let c11 = fetch_src(x0 + 1, y0 + 1, extent, policy);
    let top = mix(c00, c10, fx);
    let bot = mix(c01, c11, fx);
    return mix(top, bot, fy);
}

fn sample_palette3(c0: vec3<f32>, c1: vec3<f32>, c2: vec3<f32>, t_in: f32) -> vec3<f32> {
    let t = clamp(t_in, 0.0, 1.0);
    if (t < 0.5) {
        return mix(c0, c1, t * 2.0);
    }
    return mix(c1, c2, (t - 0.5) * 2.0);
}

fn inside_feathered(dist: f32, feather: f32) -> f32 {
    if (feather <= 0.001) {
        return select(0.0, 1.0, dist <= 0.0);
    }
    let t = clamp(0.5 - dist / max(feather, 0.001), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

// ============================================================================
// 1. Golden CPU/GPU Hash Verification Kernel (GLT-006)
// ============================================================================

@compute @workgroup_size(64, 1, 1)
fn hash_golden_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let count = params.u0.x;
    if (gid.x >= count) {
        return;
    }
    region_ids[gid.x] = hash32(region_ids[gid.x]);
}

// ============================================================================
// 2. Region-Driven Fragment Inverse-Transform Gather Kernel (GLT-011, GLT-012)
// ============================================================================

@compute @workgroup_size(8, 8, 1)
fn fragment_gather_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = params.u0.xy;
    if (any(gid.xy >= extent)) {
        return;
    }
    let idx = gid.y * extent.x + gid.x;
    let orig = src_rgba[idx];
    let rid = region_ids[idx];
    let region_count = params.u0.z;
    let reg_base = params.u2.x;
    let reg_len = arrayLength(&regions);
    if (rid >= region_count || reg_base >= reg_len || rid >= reg_len - reg_base) {
        dst_rgba[idx] = orig;
        return;
    }

    let r = regions[reg_base + rid];
    let selected = (r.r_meta.x & 1u) != 0u;
    let amt = clamp(r.r_params.x, 0.0, 1.0);
    if (!selected || amt <= 0.00001) {
        dst_rgba[idx] = orig;
        return;
    }

    let filter_mode = params.u0.w & 3u;
    let edge_policy = (params.u0.w >> 2u) & 3u;

    let edge_dist = sig_buf[idx].w;
    let feather_px = r.r_params.y;
    var fw: f32 = 1.0;
    if (feather_px > 0.001) {
        let ft = clamp(edge_dist / feather_px, 0.0, 1.0);
        fw = ft * ft * (3.0 - 2.0 * ft);
    }
    let eff_w = clamp(amt * fw, 0.0, 1.0);

    let p = vec2<f32>(f32(gid.x), f32(gid.y));
    let pivot = r.transform1.xy;
    let delta = r.transform1.zw;
    let rel = p - pivot - delta;
    let qx = pivot.x + r.transform0.x * rel.x + r.transform0.y * rel.y;
    let qy = pivot.y + r.transform0.z * rel.x + r.transform0.w * rel.y;

    let shifted = sample_rgba_hdr(qx, qy, extent, filter_mode, edge_policy);
    dst_rgba[idx] = mix(orig, shifted, eff_w);
    let em = em_buf[idx];
    em_buf[idx] = vec4<f32>(em.xyz, max(em.w, eff_w));
}

// ============================================================================
// 3. Synthetic Signal Injection HDR Kernel (GLT-018, GLT-020, GLT-021, GLT-022)
// ============================================================================

@compute @workgroup_size(8, 8, 1)
fn signal_inject_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = params.u0.xy;
    if (any(gid.xy >= extent)) {
        return;
    }
    let idx = gid.y * extent.x + gid.x;
    let orig = src_rgba[idx];
    let old_em = em_buf[idx];

    let reg_base = params.u2.x;
    let reg_len = arrayLength(&regions);
    var max_avail: u32 = 0u;
    if (reg_base < reg_len) {
        max_avail = reg_len - reg_base;
    }
    let item_count = min(params.u0.z, max_avail);
    let flags = params.u0.w;
    let blend_mode = flags & 7u;
    let hole_policy = (flags >> 3u) & 3u;
    let alpha_policy = (flags >> 5u) & 3u;
    let waveform = (flags >> 7u) & 7u;
    let overlap_mode = (flags >> 10u) & 3u;

    let mod_seed = params.u1.x;
    let epoch = params.u1.y;

    let pal0 = params.f0.xyz;
    let white_core = params.f0.w;
    let pal1 = params.f1.xyz;
    let emission_gain = params.f1.w;
    let pal2 = params.f2.xyz;
    let source_atten = params.f2.w;

    let amount = clamp(params.f3.x, 0.0, 1.0);
    let feather_px = params.f3.y;
    let coarse_hole_cov = params.f3.z;
    let fine_dropout = params.f3.w;

    let hole_w = max(params.f4.x, 1.0);
    let hole_h = max(params.f4.y, 1.0);
    let carrier_freq = params.f4.z;
    let carrier_phase = params.f4.w;

    let carrier_contrast = params.f5.x;
    let static_amount = params.f5.y;
    let res_scale = max(params.f5.z, 0.05);

    let p = vec2<f32>(f32(gid.x) + 0.5, f32(gid.y) + 0.5);

    var cov_acc: f32 = 0.0;
    var energy_acc: f32 = 0.0;
    var color_bias: f32 = 0.0;
    var best_phase: f32 = 0.0;
    var best_t: f32 = 0.0;
    var best_rid: u32 = INVALID_REGION_ID;
    var hit_hole: bool = false;
    var any_band_envelope: bool = false;

    let fine_cell_x = max(params.f6.x, 1.0);
    let fine_cell_y = max(params.f6.y, 1.0);
    let seg_len = max(params.f6.z, 2.0);
    let fcx = gid.x;
    let fcy = gid.y;

    for (var i: u32 = 0u; i < item_count; i = i + 1u) {
        let it = regions[reg_base + i];
        let kind = it.r_meta.x;
        let item_hash = it.r_meta.y;
        let rid = it.r_meta.z;

        let center = it.transform0.xy;
        let half_len = it.transform0.z;
        let half_thick = it.transform0.w;
        let axis = it.transform1.xy;
        let normal = it.transform1.zw;
        let rel = p - center;
        let t_coord = dot(rel, axis);
        let n_coord = dot(rel, normal);

        // Stepped piecewise-constant rectangular edge jitter along primary bands
        var ej: f32 = 0.0;
        let ej_amp = it.r_params.w;
        if (kind == 0u && ej_amp > 0.001) {
            let seg_idx = u32(max(0, i32(floor((t_coord + half_len) / seg_len))));
            let ej_r = random01(mix3(item_hash, seg_idx, 0x454a5452u)) * 2.0 - 1.0;
            ej = ej_r * ej_amp;
        }

        let dn = abs(n_coord) - (half_thick + ej);
        let dt = abs(t_coord) - half_len;
        let fe = select(0.0, feather_px, kind == 0u);
        let raw_m = inside_feathered(dn, fe) * inside_feathered(dt, fe);
        if (raw_m <= 0.0001) {
            continue;
        }

        var local_m = raw_m * it.r_params.x;
        if (kind == 0u) {
            any_band_envelope = true;
            var is_hole: bool = false;
            // Staggered two-tier coarse rectangular holes matching CPU eval_band_holes (§7.3)
            if (coarse_hole_cov > 0.0001) {
                let ry = u32(max(0, i32(floor((n_coord + half_thick + ej_amp + 1.0) / hole_h))));
                let row_off = random01(mix3(item_hash, ry, 0x484f3031u)) * hole_w;
                let row_sc = 0.55 + 0.90 * random01(mix3(item_hash, ry, 0x484f3032u));
                let cw = max(hole_w * row_sc, 1.0);
                let rx = u32(max(0, i32(floor((t_coord + half_len + row_off) / cw))));
                let h1 = random01(mix4(item_hash, epoch, rx, ry));
                if (h1 < coarse_hole_cov) {
                    is_hole = true;
                } else {
                    let hw2 = max(hole_w * 0.45, 1.0);
                    let hh2 = max(hole_h * 0.65, 1.0);
                    let ry2 = u32(max(0, i32(floor((n_coord + half_thick + ej_amp + 1.0) / hh2))));
                    let off2 = random01(mix3(item_hash, ry2, 0x484f3033u)) * hw2;
                    let rx2 = u32(max(0, i32(floor((t_coord + half_len + off2) / hw2))));
                    let h2 = random01(mix4(item_hash, epoch ^ 0x484f4c32u, rx2, ry2));
                    if (h2 < coarse_hole_cov * 0.30) {
                        is_hole = true;
                    }
                }
            }
            // Crisp fine micro-dropout using configurable (fine_cell_x, fine_cell_y) (§7.3)
            if (!is_hole && fine_dropout > 0.0001) {
                let fx = u32(max(0, i32(floor((t_coord + half_len) / fine_cell_x))));
                let fy = u32(max(0, i32(floor((n_coord + half_thick + ej_amp + 1.0) / fine_cell_y))));
                let fr = random01(mix4(item_hash, 0x46445250u, fx, fy));
                if (fr < fine_dropout) {
                    is_hole = true;
                }
            }
            if (is_hole) {
                hit_hole = true;
                if (hole_policy == 0u || hole_policy == 2u || hole_policy == 3u) {
                    local_m = 0.0;
                } else {
                    continue;
                }
            }
        }

        if (local_m <= 0.0001) {
            continue;
        }

        if (overlap_mode == 1u) {
            if (local_m > cov_acc) {
                cov_acc = local_m;
                energy_acc = local_m;
                color_bias = it.r_params.y;
                best_phase = it.r_params.z;
                best_t = t_coord;
                best_rid = rid;
            }
        } else if (overlap_mode == 2u) {
            cov_acc = min(1.0, cov_acc + local_m);
            energy_acc = energy_acc + local_m;
            color_bias = it.r_params.y;
            best_phase = it.r_params.z;
            best_t = t_coord;
            best_rid = rid;
        } else {
            // Over-composite (latest band on top)
            cov_acc = local_m + cov_acc * (1.0 - local_m);
            energy_acc = local_m + energy_acc * (1.0 - local_m);
            color_bias = it.r_params.y;
            best_phase = it.r_params.z;
            best_t = t_coord;
            best_rid = rid;
        }
    }

    // Apply source attenuation independently of generated signal
    let att = clamp(1.0 - source_atten * amount, 0.0, 1.0);
    let src_att = vec4<f32>(orig.rgb * att, orig.a);

    // Handle explicit Black or Transparent hole policies when inside a coarse hole with zero signal
    if (hit_hole && cov_acc <= 0.0001 && any_band_envelope && amount > 0.0001) {
        if (hole_policy == 2u) {
            // Black hole
            dst_rgba[idx] = mix(src_att, vec4<f32>(0.0, 0.0, 0.0, 1.0), amount);
            em_buf[idx] = vec4<f32>(old_em.xyz * (1.0 - amount), max(old_em.w, amount));
            sig_buf[idx] = vec4<f32>(0.0, 0.0, 0.0, sig_buf[idx].w);
            return;
        } else if (hole_policy == 3u) {
            // Transparent hole
            dst_rgba[idx] = src_att * (1.0 - amount);
            em_buf[idx] = vec4<f32>(old_em.xyz * (1.0 - amount), max(old_em.w, amount));
            sig_buf[idx] = vec4<f32>(0.0, 0.0, 0.0, sig_buf[idx].w);
            return;
        }
    }

    let raw_cov = clamp(cov_acc * amount, 0.0, 1.0);
    if (raw_cov <= 0.00001) {
        dst_rgba[idx] = src_att;
        sig_buf[idx] = vec4<f32>(0.0, 0.0, 0.0, sig_buf[idx].w);
        return;
    }

    // Carrier waveform + structured static (§7.4)
    let norm_t = best_t / max(f32(extent.x), 1.0);
    let ph = fract(carrier_freq * norm_t + carrier_phase + best_phase);
    var wave_v: f32 = 1.0;
    if (waveform == 0u) {
        // Pulse carrier
        wave_v = select(-1.0, 1.0, ph < 0.5);
    } else if (waveform == 1u) {
        // Sine carrier
        wave_v = sin(TAU * ph);
    } else if (waveform == 2u) {
        // Constant
        wave_v = 1.0;
    } else if (waveform == 3u) {
        // Raster stripe
        let row_p = f32(gid.y & 1u) * 2.0 - 1.0;
        wave_v = 0.5 * (sin(TAU * ph) + row_p);
    } else {
        // Binary hash carrier
        let br = random01(mix4(mod_seed, epoch, fcx, fcy));
        wave_v = select(-1.0, 1.0, br > 0.5);
    }

    let carrier = (1.0 - 0.35 * carrier_contrast) + 0.35 * carrier_contrast * wave_v;
    let st_noise = (random01(mix4(mod_seed, epoch ^ 0x53544154u, fcx, fcy)) * 2.0 - 1.0) * static_amount;
    let pal_t = clamp(0.5 * carrier + 0.35 + st_noise + color_bias, 0.0, 1.0);
    var base_col = sample_palette3(pal0, pal1, pal2, pal_t);

    // Blend toward neutral white core only at high carrier values (§7.4)
    if (white_core > 0.001) {
        let core_thresh = 1.0 - white_core;
        let core_w = clamp((pal_t - core_thresh) / max(white_core, 0.001), 0.0, 1.0);
        base_col = mix(base_col, vec3<f32>(1.0, 1.0, 1.0), core_w * white_core);
    }

    // True HDR linear signal energy (may exceed 1.0, ZERO 8-bit clamping! GLT-021)
    let local_e = max(energy_acc, cov_acc);
    let sig_rgb = max(base_col * emission_gain * max(0.35, carrier + st_noise * 0.5) * local_e, vec3<f32>(0.0));

    // Apply InjectionAlphaPolicy (§7.5)
    var eff_cov = raw_cov;
    if (alpha_policy == 1u) {
        eff_cov = raw_cov * clamp(orig.a, 0.0, 1.0);
    }

    var out_rgba = src_att;
    var out_em = old_em.xyz;

    if (alpha_policy == 2u) {
        // SeparateEmission: leave rgba untouched (attenuated), place HDR energy strictly in emission
        out_em = old_em.xyz + sig_rgb * eff_cov;
    } else if (blend_mode == 0u) {
        // Replace without emission double-counting (rgba + emission == (1-M)*src + M*sig_rgb)
        out_rgba = vec4<f32>(src_att.rgb * (1.0 - eff_cov), mix(src_att.a, 1.0, eff_cov));
        out_em = old_em.xyz * (1.0 - eff_cov) + sig_rgb * eff_cov;
    } else if (blend_mode == 1u) {
        // AddEmission
        out_rgba = vec4<f32>(src_att.rgb, max(src_att.a, eff_cov));
        out_em = old_em.xyz + sig_rgb * eff_cov;
    } else if (blend_mode == 2u) {
        // Bounded HDR-safe Screen
        let base_s = clamp(src_att.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let sig_s = clamp(sig_rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let scr = vec3<f32>(1.0) - (vec3<f32>(1.0) - base_s) * (vec3<f32>(1.0) - sig_s);
        let hdr_tail = max(sig_rgb - vec3<f32>(1.0), vec3<f32>(0.0));
        out_rgba = vec4<f32>(mix(src_att.rgb, scr, eff_cov), max(src_att.a, eff_cov));
        out_em = old_em.xyz + hdr_tail * eff_cov;
    } else if (blend_mode == 3u) {
        // Subtract (clamped nonnegative radiance)
        out_rgba = vec4<f32>(max(src_att.rgb - sig_rgb * eff_cov, vec3<f32>(0.0)), src_att.a);
        out_em = max(old_em.xyz - sig_rgb * eff_cov, vec3<f32>(0.0));
    } else {
        // Over (premultiplied)
        out_rgba = vec4<f32>(
            src_att.rgb * (1.0 - eff_cov),
            clamp(eff_cov + src_att.a * (1.0 - eff_cov), 0.0, 1.0)
        );
        out_em = old_em.xyz * (1.0 - eff_cov) + sig_rgb * eff_cov;
    }

    dst_rgba[idx] = out_rgba;
    em_buf[idx] = vec4<f32>(out_em, max(old_em.w, eff_cov));
    sig_buf[idx] = vec4<f32>(sig_rgb * eff_cov, sig_buf[idx].w);
    if (best_rid != INVALID_REGION_ID) {
        region_ids[idx] = best_rid;
    }
}

// ============================================================================
// 4. Channel Desynchronization & 3x3 Cross-Talk Kernel (GLT-025, GLT-027)
// ============================================================================

@compute @workgroup_size(8, 8, 1)
fn channel_desync_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = params.u0.xy;
    if (any(gid.xy >= extent)) {
        return;
    }
    let idx = gid.y * extent.x + gid.x;
    let orig = src_rgba[idx];
    let old_em = em_buf[idx];

    let flt = params.u0.z & 3u;
    let edge = (params.u0.z >> 2u) & 3u;
    let alpha_pol = (params.u0.z >> 4u) & 3u;
    let ch_flags = params.u0.w;

    let amount = clamp(params.f3.w, 0.0, 1.0);
    let region_only = params.f5.w;
    let cov_gate = clamp(params.f6.w, 0.0, 1.0);
    var mask_w = amount * cov_gate;
    if (region_only > 0.5) {
        mask_w = mask_w * clamp(old_em.w, 0.0, 1.0);
    }
    if (mask_w <= 0.00001) {
        dst_rgba[idx] = orig;
        return;
    }

    let cx = f32(extent.x - 1u) * 0.5;
    let cy = f32(extent.y - 1u) * 0.5;
    let px = f32(gid.x);
    let py = f32(gid.y);

    let r_sc = max(params.f1.z, 0.05);
    let g_sc = max(params.f1.w, 0.05);
    let b_sc = max(params.f2.x, 0.05);

    let qr_x = cx + (px - cx) / r_sc + params.f0.x;
    let qr_y = cy + (py - cy) / r_sc + params.f0.y;
    let qg_x = cx + (px - cx) / g_sc + params.f0.z;
    let qg_y = cy + (py - cy) / g_sc + params.f0.w;
    let qb_x = cx + (px - cx) / b_sc + params.f1.x;
    let qb_y = cy + (py - cy) / b_sc + params.f1.y;

    let sr = sample_rgba_hdr(qr_x, qr_y, extent, flt, edge);
    let sg = sample_rgba_hdr(qg_x, qg_y, extent, flt, edge);
    let sb = sample_rgba_hdr(qb_x, qb_y, extent, flt, edge);

    var out_a = clamp(orig.w, 0.0, 1.0);
    if (alpha_pol == 1u) {
        out_a = clamp(max(sr.w, max(sg.w, sb.w)), 0.0, 1.0);
    } else if (alpha_pol == 2u) {
        out_a = clamp((sr.w + sg.w + sb.w) * (1.0 / 3.0), 0.0, 1.0);
    }

    if (out_a <= 0.00001) {
        dst_rgba[idx] = mix(orig, vec4<f32>(0.0, 0.0, 0.0, 0.0), mask_w);
        return;
    }

    // Alpha-guarded unpremultiplication with shifted coverage weighting (GLT-027)
    let wr = select(0.0, min(sr.w / out_a, 1.0), sr.w > 0.00001);
    let wg = select(0.0, min(sg.w / out_a, 1.0), sg.w > 0.00001);
    let wb = select(0.0, min(sb.w / out_a, 1.0), sb.w > 0.00001);
    var vr = select(0.0, (sr.x / sr.w) * wr, sr.w > 0.00001);
    var vg = select(0.0, (sg.y / sg.w) * wg, sg.w > 0.00001);
    var vb = select(0.0, (sb.z / sb.w) * wb, sb.w > 0.00001);

    if ((ch_flags & 1u) != 0u) { vr = 0.0; }
    if ((ch_flags & 2u) != 0u) { vg = 0.0; }
    if ((ch_flags & 4u) != 0u) { vb = 0.0; }
    if ((ch_flags & 8u) != 0u) { vr = max(1.0 - vr, 0.0); }
    if ((ch_flags & 16u) != 0u) { vg = max(1.0 - vg, 0.0); }
    if ((ch_flags & 32u) != 0u) { vb = max(1.0 - vb, 0.0); }

    vr = vr * params.f2.y + params.f3.x;
    vg = vg * params.f2.z + params.f3.y;
    vb = vb * params.f2.w + params.f3.z;

    let qbits = params.f4.w;
    if (qbits >= 1.0) {
        let lvls = max(pow(2.0, min(qbits, 16.0)) - 1.0, 1.0);
        vr = floor(vr * lvls + 0.5) / lvls;
        vg = floor(vg * lvls + 0.5) / lvls;
        vb = floor(vb * lvls + 0.5) / lvls;
    }

    // 3x3 cross-talk matrix (GLT-025)
    let v = vec3<f32>(vr, vg, vb);
    let out_straight = vec3<f32>(
        dot(params.f4.xyz, v),
        dot(params.f5.xyz, v),
        dot(params.f6.xyz, v)
    );

    let out_premul = vec4<f32>(max(out_straight, vec3<f32>(0.0)) * out_a, out_a);
    dst_rgba[idx] = mix(orig, out_premul, mask_w);
    if (region_only <= 0.5) {
        em_buf[idx] = vec4<f32>(old_em.xyz, max(old_em.w, mask_w));
    }
}

// ============================================================================
// 5. HDR Signal Saturation & Overload Shaper Kernel (GLT-028, GLT-021)
// ============================================================================

fn shape_channel(x: f32, gain: f32, bias: f32, rail: f32, shaper: u32) -> f32 {
    let z = gain * x + bias;
    let r = clamp(rail, 0.05, 64.0);
    if (shaper == 0u) {
        // Soft clip: rail * tanh((gain * x + bias) / rail), argument clamped for guaranteed finiteness
        let arg = clamp(z / r, -20.0, 20.0);
        return max(r * tanh(arg), 0.0);
    } else if (shaper == 1u) {
        // Hard clip
        return clamp(z, 0.0, r);
    } else if (shaper == 2u) {
        // Continuous triangle fold within [0, rail]
        let ph = fract(abs(z) / (2.0 * r));
        return r * (1.0 - abs(ph * 2.0 - 1.0));
    } else {
        // None: retain HDR up to finite validated cap
        return clamp(z, 0.0, 64.0);
    }
}

fn shape_vec3(v: vec3<f32>, gain: f32, rail: f32, bias: f32, luma_floor: f32, chroma_gain: f32, white_core: f32, shaper: u32) -> vec3<f32> {
    let r = clamp(rail, 0.05, 64.0);
    var s = vec3<f32>(
        shape_channel(v.x, gain, bias, r, shaper),
        shape_channel(v.y, gain, bias, r, shaper),
        shape_channel(v.z, gain, bias, r, shaper)
    );
    if (luma_floor > 0.000001) {
        s = max(s, vec3<f32>(luma_floor));
    }
    if (abs(chroma_gain - 1.0) > 0.000001) {
        let lum2 = luma709(s);
        s = max(vec3<f32>(lum2) + (s - vec3<f32>(lum2)) * chroma_gain, vec3<f32>(0.0));
    }
    if (white_core > 0.000001) {
        let peak = max(s.x, max(s.y, s.z));
        let knee_lo = max(r * 0.35, 0.85);
        let knee_hi = max(r, knee_lo + 0.5);
        if (peak > knee_lo) {
            let t = clamp((peak - knee_lo) / (knee_hi - knee_lo), 0.0, 1.0);
            let cw = (t * t * (3.0 - 2.0 * t)) * white_core;
            s = mix(s, vec3<f32>(peak), cw);
        }
    }
    if (shaper != 3u) {
        s = clamp(s, vec3<f32>(0.0), vec3<f32>(r));
    }
    return s;
}

@compute @workgroup_size(8, 8, 1)
fn overload_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = params.u0.xy;
    if (any(gid.xy >= extent)) {
        return;
    }
    let idx = gid.y * extent.x + gid.x;
    let orig = src_rgba[idx];
    let old_em = em_buf[idx];

    let amount = clamp(params.f0.x, 0.0, 1.0);
    if (amount <= 0.00001) {
        dst_rgba[idx] = orig;
        return;
    }

    let ov_target = params.u0.z;
    let shaper = params.u0.w;
    let gain = params.f0.y;
    let rail = params.f0.z;
    let bias = params.f0.w;
    let chroma_gain = params.f1.x;
    let white_core = params.f1.y;
    let luma_floor = params.f1.z;
    let src_atten = params.f1.w;
    let em_mix = params.f2.x;

    let att = clamp(1.0 - src_atten * amount, 0.0, 1.0);
    var out_rgba = vec4<f32>(orig.rgb * att, orig.a);
    var out_em = old_em.xyz;

    if (ov_target == 0u) {
        // Injected signal (em_buf)
        if (max(old_em.x, max(old_em.y, old_em.z)) > 0.00001) {
            let shaped = shape_vec3(old_em.xyz, gain, rail, bias, luma_floor, chroma_gain, white_core, shaper);
            out_em = mix(old_em.xyz, shaped, amount * em_mix);
        }
    } else if (ov_target == 1u) {
        // Source RGBA (alpha-guarded!)
        if (orig.a > 0.00001) {
            let straight = out_rgba.rgb / orig.a;
            let shaped = shape_vec3(straight, gain, rail, bias, luma_floor, chroma_gain, white_core, shaper);
            out_rgba = vec4<f32>(mix(out_rgba.rgb, shaped * orig.a, amount), orig.a);
        }
    } else {
        // Combined (source + emission) without double-counting
        let comb = out_rgba.rgb + old_em.xyz;
        let shaped = shape_vec3(comb, gain, rail, bias, luma_floor, chroma_gain, white_core, shaper);
        let blended = mix(comb, shaped, amount);
        let base_part = min(blended, vec3<f32>(1.0));
        let hdr_part = max(blended - vec3<f32>(1.0), vec3<f32>(0.0));
        out_rgba = vec4<f32>(base_part, orig.a);
        out_em = hdr_part * em_mix;
    }

    dst_rgba[idx] = out_rgba;
    em_buf[idx] = vec4<f32>(out_em, old_em.w);
}

// ============================================================================
// 6. Source Visibility / Blackout Gate Kernel (GLT-031)
// ============================================================================

@compute @workgroup_size(8, 8, 1)
fn source_gate_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = params.u0.xy;
    if (any(gid.xy >= extent)) {
        return;
    }
    let idx = gid.y * extent.x + gid.x;
    let orig = src_rgba[idx];
    let old_em = em_buf[idx];

    let vis = clamp(params.f0.x, 0.0, 1.0);
    let mode = params.u0.z;
    let gate_flags = params.u0.w;
    let gate_gen = (gate_flags & 1u) != 0u;
    let gate_em = (gate_flags & 2u) != 0u;
    let blackout_all = (gate_flags & 4u) != 0u;

    if (blackout_all) {
        if (mode == 1u) {
            dst_rgba[idx] = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        } else if (mode == 2u) {
            dst_rgba[idx] = vec4<f32>(0.0, 0.0, 0.0, clamp(orig.a, 0.0, 1.0));
        } else {
            dst_rgba[idx] = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        }
        em_buf[idx] = vec4<f32>(0.0, 0.0, 0.0, old_em.w);
        sig_buf[idx] = vec4<f32>(0.0, 0.0, 0.0, sig_buf[idx].w);
        return;
    }

    if (vis >= 0.99999) {
        dst_rgba[idx] = orig;
        return;
    }

    var out_rgba: vec4<f32>;
    if (mode == 0u) {
        // opaque_black: vis=0 -> exact (0,0,0,1)
        out_rgba = vec4<f32>(orig.rgb * vis, mix(1.0, orig.a, vis));
    } else if (mode == 1u) {
        // transparent: vis=0 -> exact (0,0,0,0)
        out_rgba = orig * vis;
    } else {
        // preserve_alpha: vis=0 -> exact (0,0,0,orig.a)
        out_rgba = vec4<f32>(orig.rgb * vis, orig.a);
    }

    dst_rgba[idx] = out_rgba;
    if (gate_em || blackout_all) {
        em_buf[idx] = vec4<f32>(old_em.xyz * vis, old_em.w);
    }
    if (gate_gen || blackout_all) {
        let s = sig_buf[idx];
        sig_buf[idx] = vec4<f32>(s.xyz * vis, s.w);
    }
}

// ============================================================================
// 7. Correlated Electronic Static Kernel (GLT-029, GLT-006)
// ============================================================================

@compute @workgroup_size(8, 8, 1)
fn static_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = params.u0.xy;
    if (any(gid.xy >= extent)) {
        return;
    }
    let idx = gid.y * extent.x + gid.x;
    let orig = src_rgba[idx];
    let old_em = em_buf[idx];

    let amount = clamp(params.f0.x, 0.0, 1.0);
    if (amount <= 0.00001) {
        dst_rgba[idx] = orig;
        return;
    }

    let mode = params.u0.z;
    let flags = params.u0.w;
    let alpha_pol = flags & 3u;
    let sep_em = (flags & 4u) != 0u;
    let use_dmg = (flags & 8u) != 0u;

    let mod_seed = params.u1.x;
    let epoch = params.u1.y;

    let density = clamp(params.f0.y, 0.0, 1.0);
    let amplitude = params.f0.z;
    let coarse_sc = max(params.f0.w, 1.0);
    let fine_sc = max(params.f1.x, 1.0);
    let corr = clamp(params.f1.y, 0.0, 1.0);
    let aniso = clamp(params.f1.z, 0.0, 1.0);
    let ch_corr = clamp(params.f1.w, 0.0, 1.0);

    let pal0 = params.f2.xyz;
    let pal1 = params.f3.xyz;
    let pal2 = params.f4.xyz;

    let fx = u32(floor(f32(gid.x) / fine_sc));
    let fy = u32(floor(f32(gid.y) / fine_sc));
    let cx = u32(floor(f32(gid.x) / coarse_sc));
    let cy = u32(floor(f32(gid.y) / coarse_sc));

    let fine_r = random01(mix4(mod_seed, epoch, fx, fy));
    let coarse_r = random01(mix4(mod_seed, epoch ^ 0x434f4152u, cx, cy));
    let row_r = random01(mix3(mod_seed, epoch ^ 0x524f5753u, fy));
    let col_r = random01(mix3(mod_seed, epoch ^ 0x434f4c53u, fx));

    var mask_hit: f32 = 0.0;
    var val: f32 = 0.0;

    if (mode == 0u) {
        // White
        mask_hit = select(0.0, 1.0, fine_r < density);
        val = (random01(mix4(mod_seed, epoch ^ 0x57485431u, fx, fy)) * 2.0 - 1.0);
    } else if (mode == 1u) {
        // Impulse spikes
        let prob = density * (0.35 + 0.65 * coarse_r);
        if (fine_r < prob) {
            mask_hit = 1.0;
            val = select(-1.0, 1.0, random01(mix4(mod_seed, epoch ^ 0x494d5031u, fx, fy)) > 0.35);
        }
    } else if (mode == 2u) {
        // Scanline correlated
        let line_gate = select(0.0, 1.0, row_r < min(1.0, density * 2.2));
        mask_hit = line_gate;
        let line_v = (random01(mix3(mod_seed, epoch ^ 0x53434e31u, fy)) * 2.0 - 1.0);
        let px_v = (fine_r * 2.0 - 1.0);
        val = mix(px_v, line_v, corr);
    } else if (mode == 3u) {
        // Vertical column correlated
        let col_gate = select(0.0, 1.0, col_r < min(1.0, density * 2.2));
        mask_hit = col_gate;
        let col_v = (random01(mix3(mod_seed, epoch ^ 0x56434c31u, fx)) * 2.0 - 1.0);
        let px_v = (fine_r * 2.0 - 1.0);
        val = mix(px_v, col_v, corr);
    } else if (mode == 4u) {
        // Block correlated
        if (coarse_r < density) {
            mask_hit = 1.0;
            let blk_v = (random01(mix4(mod_seed, epoch ^ 0x424c4b31u, cx, cy)) * 2.0 - 1.0);
            let px_v = (fine_r * 2.0 - 1.0);
            val = mix(px_v, blk_v, corr);
        }
    } else if (mode == 6u) {
        // Raster interference
        let g1 = sin(f32(gid.x) * 0.45 + f32(epoch) * 1.3);
        let g2 = sin(f32(gid.y) * 0.85 - f32(epoch) * 0.7);
        let prod = 0.5 * (g1 * g2 + 1.0);
        if (fine_r < density * (0.4 + 0.8 * prod)) {
            mask_hit = 1.0;
            val = mix(fine_r * 2.0 - 1.0, prod * 2.0 - 1.0, corr);
        }
    } else {
        // Clustered speckle (default): low-freq density field gates high-freq impulses
        let aniso_x = u32(floor(f32(gid.x) / max(coarse_sc * (1.0 - 0.65 * aniso), 1.0)));
        let aniso_y = u32(floor(f32(gid.y) / max(coarse_sc * (1.0 + 0.65 * aniso), 1.0)));
        let cl_d = random01(mix4(mod_seed, epoch ^ 0x434c5354u, aniso_x, aniso_y));
        let local_prob = density * (0.15 + 1.85 * cl_d * cl_d);
        if (fine_r < local_prob) {
            mask_hit = 1.0;
            let v_base = random01(mix4(mod_seed, epoch ^ 0x53504b31u, fx, fy));
            val = mix(v_base, cl_d, corr * 0.5);
        }
    }

    if (use_dmg) {
        mask_hit = mask_hit * clamp(old_em.w, 0.0, 1.0);
    }

    let eff = mask_hit * amount;
    if (eff <= 0.00001) {
        dst_rgba[idx] = orig;
        return;
    }

    let alpha_gate = select(1.0, clamp(orig.a, 0.0, 1.0), alpha_pol == 1u);
    let gated_eff = eff * alpha_gate;
    if (gated_eff <= 0.00001) {
        dst_rgba[idx] = orig;
        return;
    }

    let t_pal = random01(mix4(mod_seed, epoch ^ 0x50414c31u, fx, fy));
    let pal_col = sample_palette3(pal0, pal1, pal2, t_pal);
    let r_ind = random01(mix4(mod_seed, epoch ^ 0x52434831u, fx, fy));
    let g_ind = random01(mix4(mod_seed, epoch ^ 0x47434832u, fx, fy));
    let b_ind = random01(mix4(mod_seed, epoch ^ 0x42434833u, fx, fy));
    let ind_col = vec3<f32>(r_ind, g_ind, b_ind);
    let noise_rgb = mix(ind_col, pal_col, ch_corr) * abs(val) * amplitude;

    sig_buf[idx] = vec4<f32>(noise_rgb * gated_eff, sig_buf[idx].w);
    if (sep_em || alpha_pol == 2u) {
        dst_rgba[idx] = orig;
        em_buf[idx] = vec4<f32>(old_em.xyz + noise_rgb * gated_eff, max(old_em.w, gated_eff));
    } else {
        let out_a = select(orig.a, max(orig.a, gated_eff), alpha_pol == 0u);
        let added = max(orig.rgb + noise_rgb * gated_eff * sign(val + 0.0001), vec3<f32>(0.0));
        dst_rgba[idx] = vec4<f32>(added, clamp(out_a, 0.0, 1.0));
        em_buf[idx] = vec4<f32>(old_em.xyz, max(old_em.w, gated_eff));
    }
}

// ============================================================================
// 8. Coordinate-Collapse Pixel Stream Kernel (G-009, GLT-023)
// ============================================================================

fn eval_stream_along(
    variant: u32,
    p_along: f32,
    s_src: f32,
    seg0: f32,
    seg1: f32,
    max_along: f32,
    collapse: f32,
    strip_w_src: f32,
    step_px: f32,
) -> f32 {
    let a = clamp(collapse, 0.0, 1.0);
    if (a <= 0.000001) {
        return p_along;
    }
    if (variant == 1u) {
        // strip_stretch
        let span = max(seg1 - seg0, 1.0);
        let u = clamp((p_along - seg0) / span, 0.0, 1.0);
        let dst_along = clamp(s_src + (u - 0.5) * strip_w_src, 0.0, max_along);
        return mix(p_along, dst_along, a);
    } else if (variant == 2u) {
        // repeat
        let period = max(strip_w_src, 1.0);
        let d = p_along - seg0;
        let off = d - floor(d / period) * period;
        let dst_along = clamp(s_src - 0.5 * period + off, 0.0, max_along);
        return mix(p_along, dst_along, a);
    } else if (variant == 3u) {
        // step
        let st = clamp(step_px, 1.0, 128.0);
        let q_raw = mix(p_along, s_src, a);
        let q_step = floor((q_raw - s_src) / st) * st + s_src;
        return clamp(q_step, 0.0, max_along);
    }
    // single_sample (default)
    return mix(p_along, s_src, a);
}

@compute @workgroup_size(8, 8, 1)
fn pixel_stream_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = params.u0.xy;
    if (any(gid.xy >= extent)) {
        return;
    }
    let idx = gid.y * extent.x + gid.x;
    let orig = src_rgba[idx];
    let n_strips = params.u0.z;
    let flags = params.u0.w;
    let flt = flags & 3u;
    let edge = (flags >> 2u) & 3u;
    let is_horiz = ((flags >> 4u) & 1u) != 0u;
    let variant = (flags >> 5u) & 3u;
    let alpha_extend = ((flags >> 7u) & 1u) != 0u;
    let full_extent = ((flags >> 8u) & 1u) != 0u;

    let reg_base = params.u2.x;
    let sw = max(params.u2.y, 1u);
    let si = select(gid.x, gid.y, is_horiz) / sw;
    let reg_len = arrayLength(&regions);
    if (si >= n_strips || reg_base >= reg_len || si >= reg_len - reg_base) {
        dst_rgba[idx] = orig;
        return;
    }

    let r = regions[reg_base + si];
    if ((r.r_meta.x & 1u) == 0u) {
        dst_rgba[idx] = orig;
        return;
    }

    let src_anchor = r.transform0.x;
    let seg0 = r.transform0.y;
    let seg1 = r.transform0.z;
    let jitter_perp = r.transform0.w;

    let amount = clamp(params.f0.x, 0.0, 1.0);
    let collapse = clamp(params.f0.y, 0.0, 1.0);
    let strip_w_src = params.f0.z;
    let step_px = params.f0.w;
    let feather_px = params.f1.x;
    let emission_boost = params.f1.y;

    let xf = f32(gid.x);
    let yf = f32(gid.y);
    let p_along = select(yf, xf, is_horiz);
    if (p_along < seg0 - 0.0001 || p_along > seg1 + 0.0001) {
        dst_rgba[idx] = orig;
        return;
    }

    var seg_mask: f32 = 1.0;
    if (feather_px > 0.001 && !full_extent) {
        let d = max(min(p_along - seg0, seg1 - p_along), 0.0);
        let t = clamp(d / feather_px, 0.0, 1.0);
        seg_mask = t * t * (3.0 - 2.0 * t);
    }
    let eff = amount * seg_mask;
    if (eff <= 0.000001) {
        dst_rgba[idx] = orig;
        return;
    }

    let max_along = f32(select(extent.y, extent.x, is_horiz) - 1u);
    let q_along = eval_stream_along(
        variant,
        p_along,
        src_anchor,
        seg0,
        seg1,
        max_along,
        collapse,
        strip_w_src,
        step_px
    );
    let qx = select(xf + jitter_perp, q_along, is_horiz);
    let qy = select(q_along, yf + jitter_perp, is_horiz);

    let s_px = sample_rgba_hdr(qx, qy, extent, flt, edge);
    var sampled = s_px;
    let orig_a = clamp(orig.w, 0.0, 1.0);
    if (!alpha_extend) {
        if (orig_a <= 0.00001) {
            sampled = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        } else if (abs(s_px.w - orig_a) > 0.00001) {
            var rgb = vec3<f32>(0.0, 0.0, 0.0);
            var cov_w: f32 = 0.0;
            if (s_px.w > 0.00001) {
                rgb = s_px.xyz / s_px.w;
                cov_w = min(s_px.w / orig_a, 1.0);
            }
            sampled = vec4<f32>(rgb * cov_w * orig_a, orig_a);
        }
    }

    let dst_px = select(mix(orig, sampled, eff), sampled, eff >= 0.9999);
    dst_rgba[idx] = dst_px;

    let old_em = em_buf[idx];
    var out_em = old_em.xyz;
    if (emission_boost > 0.000001) {
        let boost = emission_boost * eff;
        let add_rgb = max(dst_px.xyz, vec3<f32>(0.0)) * boost;
        out_em = out_em + add_rgb;
        let old_sig = sig_buf[idx];
        sig_buf[idx] = vec4<f32>(max(old_sig.xyz, add_rgb), old_sig.w);
    }
    em_buf[idx] = vec4<f32>(out_em, max(old_em.w, eff));
}

// ============================================================================
// 9. Structured Monotonic Disintegration Kernel (G-010, GLT-030)
// ============================================================================

fn eval_monotonic_survival(score: f32, progress: f32, softness: f32) -> f32 {
    if (progress <= 0.0) {
        return 1.0;
    }
    if (progress >= 1.0) {
        return 0.0;
    }
    if (softness <= 0.00001) {
        return select(0.0, 1.0, score >= progress);
    }
    let p_eff = progress * (1.0 + softness) - 0.5 * softness;
    let t = clamp((score - p_eff) / softness + 0.5, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

@compute @workgroup_size(8, 8, 1)
fn disintegrate_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let extent = params.u0.xy;
    if (any(gid.xy >= extent)) {
        return;
    }
    let idx = gid.y * extent.x + gid.x;
    let orig = src_rgba[idx];
    let n_reg = params.u0.z;
    let flags = params.u0.w;
    let is_hybrid = (flags & 1u) != 0u;
    let alpha_mode = (flags >> 1u) & 3u;
    let mod_seed = params.u1.x;
    let pt_px = max(params.u1.w, 1u);
    let reg_base = params.u2.x;

    let amount = clamp(params.f0.x, 0.0, 1.0);
    let progress = clamp(params.f0.y, 0.0, 1.0);
    let softness = clamp(params.f0.z, 0.0, 0.5);
    let line_conv = clamp(params.f0.w, 0.10, 0.90);

    let line_w_px = max(params.f1.x, 1.0);
    let source_color_mix = clamp(params.f1.y, 0.0, 1.0);
    let emission_gain = max(params.f1.z, 0.0);
    let persistence_frames = max(params.f1.w, 0.0);

    let release_win = params.f2.x;
    let dir_x = params.f2.y;
    let dir_y = params.f2.z;
    let axis_span = max(params.f2.w, 1.0);
    let perp_x = -dir_y;
    let perp_y = dir_x;

    let rid = region_ids[idx];
    let reg_len = arrayLength(&regions);
    var base_score: f32 = 0.0;
    var color_t: f32 = 0.0;
    if (rid != INVALID_REGION_ID && rid < n_reg && reg_base < reg_len && rid < reg_len - reg_base) {
        let r = regions[reg_base + rid];
        base_score = r.r_params.x;
        color_t = r.r_params.y;
    } else {
        base_score = random01(mix4(mod_seed, gid.x, gid.y, 0x4446424bu)) * 0.998;
        color_t = random01(mix3(mod_seed, rid, 0x434f4c52u));
    }

    var is_line: bool = false;
    var is_point: bool = false;
    var line_score: f32 = 0.0;
    var point_score: f32 = 0.0;
    var s_pixel: f32 = base_score;

    if (is_hybrid) {
        let s_block = base_score * line_conv;
        let cx = f32(extent.x - 1u) * 0.5;
        let cy = f32(extent.y - 1u) * 0.5;
        let rx = f32(gid.x) - cx;
        let ry = f32(gid.y) - cy;
        let t_perp = rx * perp_x + ry * perp_y;
        let s_along = (rx * dir_x + ry * dir_y) / axis_span + 0.5;
        let col_id = i32(floor(t_perp / line_w_px));
        let col_h = mix3(mod_seed, bitcast<u32>(col_id), 0x4c494e45u);
        if (random01(col_h) < 0.22) {
            let seg_center = random01(mix2(col_h, 11u));
            let seg_half = 0.14 + 0.34 * random01(mix2(col_h, 17u));
            if (abs(s_along - seg_center) <= seg_half) {
                is_line = true;
                let lo = line_conv * 0.72;
                line_score = lo + (0.92 - lo) * random01(mix2(col_h, 23u));
                color_t = random01(mix2(col_h, 31u));
            }
        }

        let gx = gid.x / pt_px;
        let gy = gid.y / pt_px;
        let pt_h = mix4(mod_seed, gx, gy, 0x504f494eu);
        if (random01(pt_h) < 0.045) {
            is_point = true;
            point_score = 0.85 + 0.148 * random01(mix2(pt_h, 7u));
            color_t = random01(mix2(pt_h, 13u));
        }
        s_pixel = max(s_block, max(line_score, point_score));
    }

    let surv = eval_monotonic_survival(s_pixel, progress, softness);
    let eff_surv = 1.0 - (1.0 - surv) * amount;
    let orig_a = clamp(orig.w, 0.0, 1.0);

    if (eff_surv <= 0.0) {
        if (alpha_mode == 1u) {
            dst_rgba[idx] = vec4<f32>(0.0, 0.0, 0.0, 0.0);
        } else if (alpha_mode == 2u) {
            dst_rgba[idx] = vec4<f32>(0.0, 0.0, 0.0, orig_a);
        } else {
            dst_rgba[idx] = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        }
    } else if (eff_surv >= 1.0) {
        dst_rgba[idx] = orig;
    } else {
        let rgb = orig.xyz * eff_surv;
        if (alpha_mode == 1u) {
            dst_rgba[idx] = vec4<f32>(rgb, orig_a * eff_surv);
        } else if (alpha_mode == 2u) {
            dst_rgba[idx] = vec4<f32>(rgb, orig_a);
        } else {
            dst_rgba[idx] = vec4<f32>(rgb, orig_a + (1.0 - orig_a) * (1.0 - eff_surv));
        }
    }

    let old_em = em_buf[idx];
    var out_em = old_em.xyz;
    if (emission_gain > 0.000001 && (progress < 1.0 || persistence_frames > 0.00001)) {
        var emit_env: f32 = 0.0;
        if (is_hybrid) {
            if (is_line && progress >= line_conv * 0.45) {
                if (progress <= line_score) {
                    let ramp = clamp((progress - line_conv * 0.45) / max(line_conv * 0.35, 0.05), 0.0, 1.0);
                    emit_env = max(emit_env, ramp);
                } else {
                    let dt = progress - line_score;
                    if (dt < release_win) {
                        let rel = 1.0 - dt / release_win;
                        emit_env = max(emit_env, rel * rel);
                    }
                }
            }
            if (is_point && progress >= line_conv * 0.72) {
                if (progress <= point_score) {
                    let ramp = clamp((progress - line_conv * 0.72) / 0.18, 0.0, 1.0);
                    emit_env = max(emit_env, ramp * 1.15);
                } else {
                    let dt = progress - point_score;
                    let pt_rel = max(release_win * 0.5, 0.06);
                    if (dt < pt_rel) {
                        let rel = 1.0 - dt / pt_rel;
                        emit_env = max(emit_env, rel * rel);
                    }
                }
            }
        } else if (progress > s_pixel && (progress - s_pixel) < release_win) {
            let rel = 1.0 - (progress - s_pixel) / release_win;
            emit_env = max(emit_env, rel * rel * 0.75);
        }

        if (emit_env > 0.00001) {
            let pal_rgb = sample_palette3(params.f3.xyz, params.f4.xyz, params.f5.xyz, color_t);
            var src_rgb = vec3<f32>(0.0, 0.0, 0.0);
            if (orig_a > 0.00001) {
                src_rgb = orig.xyz / orig_a;
            }
            let src_mix = clamp(source_color_mix * (1.0 - progress * 0.75), 0.0, 1.0);
            let col = mix(pal_rgb, src_rgb, src_mix);
            let sc = emission_gain * emit_env * amount;
            let add_rgb = max(col * sc, vec3<f32>(0.0));
            out_em = out_em + add_rgb;
            let old_sig = sig_buf[idx];
            sig_buf[idx] = vec4<f32>(max(old_sig.xyz, add_rgb), old_sig.w);
        }
    }
    em_buf[idx] = vec4<f32>(out_em, max(old_em.w, clamp(1.0 - eff_surv, 0.0, 1.0)));
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glitch::{hash32, GlitchFrame, GlitchModuleInstance, GlitchModuleKind};

    #[test]
    fn wgsl_validation_passes_builtin_and_rejects_invalid() {
        assert!(
            validate_glitch_wgsl(GLITCH_WGSL).is_ok(),
            "Built-in GLITCH_WGSL failed Naga validation: {:?}",
            validate_glitch_wgsl(GLITCH_WGSL)
        );
        assert!(validate_builtin_glitch_wgsl().is_ok());
        assert!(validate_glitch_wgsl("").is_err());
        assert!(validate_glitch_wgsl("not valid wgsl {{{").is_err());
        assert!(validate_glitch_wgsl("fn helper(x: u32) -> u32 { return x; }").is_err());
        assert!(validate_glitch_wgsl(
            "@group(0) @binding(0) var<storage, read> a: array<u32>;
             @group(0) @binding(0) var<storage, read> b: array<u32>;
             @compute @workgroup_size(8, 8, 1) fn main() { let _ = a[0] + b[0]; }"
        )
        .is_err());
    }

    #[test]
    fn gpu_hash32_matches_cpu_bit_for_bit() {
        let st = glitch_gpu_status();
        if !st.available {
            return;
        }
        let inputs: Vec<u32> = (0..1024u32)
            .map(|i| i.wrapping_mul(0x9E37_79B9) ^ (i << 7))
            .chain([0u32, 1, u32::MAX, 0xDEAD_BEEF, 0x7FEB_352D, 0x846C_A68B])
            .collect();
        let gpu_out = gpu_hash32_golden_test(&inputs).expect("GPU hash32 dispatch failed");
        assert_eq!(gpu_out.len(), inputs.len());
        for (idx, (&inp, &got)) in inputs.iter().zip(gpu_out.iter()).enumerate() {
            let expected = hash32(inp);
            assert_eq!(
                got, expected,
                "CPU/GPU hash32 mismatch at index {idx} for input {inp:#010x}"
            );
        }
    }

    #[test]
    fn gpu_hdr_signal_inject_and_overload_preserve_over_range_odd_extent() {
        let st = glitch_gpu_status();
        if !st.available {
            return;
        }
        // Odd dimensions 97x65 (`GLT-007`), black opaque input (`GLT-018`, `GLT-021`)
        let w = 97u32;
        let h = 65u32;
        let n = (w * h) as usize;
        let mut frame = GlitchFrame::with_rgba(w, h, vec![[0.0, 0.0, 0.0, 1.0]; n]);
        let mut inj = GlitchModuleInstance::new("mod_inj_test", GlitchModuleKind::SignalInject);
        inj.params.insert("band_count".into(), 2.0);
        inj.params.insert("emission_gain".into(), 4.5);
        inj.params.insert("min_thickness".into(), 120.0);
        inj.params.insert("max_thickness".into(), 260.0);

        assert!(try_execute_module_gpu(&mut frame, &inj, 4287, 1, 2, 1080));
        let max_em = frame
            .emission
            .iter()
            .fold(0.0f32, |acc, e| acc.max(e[0]).max(e[1]).max(e[2]));
        assert!(
            max_em > 1.5,
            "Expected HDR emission > 1.5 on GPU SignalInject, got {max_em}"
        );

        let mut ov = GlitchModuleInstance::new("mod_ov_test", GlitchModuleKind::Overload);
        ov.params.insert("coverage".into(), 1.0);
        ov.params.insert("gain".into(), 2.0);
        ov.params.insert("rail".into(), 6.0);
        assert!(try_execute_module_gpu(&mut frame, &ov, 4287, 1, 2, 1080));
        let max_em_ov = frame
            .emission
            .iter()
            .fold(0.0f32, |acc, e| acc.max(e[0]).max(e[1]).max(e[2]));
        assert!(max_em_ov > 1.0 && max_em_ov <= 6.001, "Overload rail violated: {max_em_ov}");

        // SourceGate opaque blackout test (`GLT-031`)
        let mut gate = GlitchModuleInstance::new("mod_gate_test", GlitchModuleKind::SourceGate);
        gate.params.insert("visibility".into(), 0.0);
        gate.params.insert("blackout_all".into(), 1.0);
        assert!(try_execute_module_gpu(&mut frame, &gate, 4287, 1, 2, 1080));
        for (px, em) in frame.rgba.iter().zip(frame.emission.iter()) {
            assert_eq!(*px, [0.0, 0.0, 0.0, 1.0]);
            assert_eq!(*em, [0.0, 0.0, 0.0]);
        }
    }

    #[test]
    fn gpu_channel_desync_matches_cpu_and_guards_alpha() {
        let st = glitch_gpu_status();
        if !st.available {
            return;
        }
        let w = 64u32;
        let h = 48u32;
        let mut rgba = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                if x < 16 {
                    // Zero-alpha hidden RGB sentinel (`GLT-027`)
                    rgba.push([10.0, 20.0, 30.0, 0.0]);
                } else {
                    rgba.push([
                        x as f32 / w as f32,
                        y as f32 / h as f32,
                        0.5,
                        1.0,
                    ]);
                }
            }
        }
        let mut f_gpu = GlitchFrame::with_rgba(w, h, rgba.clone());
        let mut f_cpu = GlitchFrame::with_rgba(w, h, rgba);
        let mut cd = GlitchModuleInstance::new("mod_cd_test", GlitchModuleKind::ChannelDesync);
        cd.string_params.insert("size_units".into(), "absolute_px".into());
        cd.params.insert("r_dx".into(), -2.0);
        cd.params.insert("b_dx".into(), 3.0);
        cd.params.insert("m00".into(), 0.8);
        cd.params.insert("m01".into(), 0.2);

        assert!(try_execute_module_gpu(&mut f_gpu, &cd, 77, 0, 0, 1080));
        crate::glitch::channels::apply_channel_desync(&mut f_cpu, &cd, 77, 0, 1080, 0, None);

        let mut max_err = 0.0f32;
        for (g, c) in f_gpu.rgba.iter().zip(f_cpu.rgba.iter()) {
            for ch in 0..4 {
                max_err = max_err.max((g[ch] - c[ch]).abs());
            }
        }
        assert!(
            max_err < 1e-4,
            "GPU vs CPU ChannelDesync max error too high: {max_err}"
        );
    }
}

