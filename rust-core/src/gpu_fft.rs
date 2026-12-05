// SPDX-License-Identifier: GPL-3.0-or-later
//! GPU 2-D Radix-2 FFT Compute Planner, Caching & CPU Fallback (`DSP-05`)
//! and Zero-Padded Scene-Linear FFT PSF Convolution (`GL-11`).
//!
//! - Uses a self-contained `wgpu` 23.0 WGSL radix-2 Cooley-Tukey 2-D FFT/IFFT compute pipeline
//!   (row bit-reverse -> log2(W) row butterfly stages -> col bit-reverse -> log2(H) col butterfly stages)
//!   executed in ONE GPU command encoder submission with cached device, pipelines, and ping-pong buffers.
//! - Automatically falls back to `crate::dsp::fft_2d` (CPU Bluestein/Radix-2) when dimensions are
//!   non-power-of-two, outside `[4, MAX_FFT_DIM]`, or when no hardware GPU adapter is available.

use std::sync::{Mutex, OnceLock};

use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::dsp::{fft_2d, C64};

/// Maximum single-axis FFT dimension dispatched on GPU (2048x2048 = 4M complex f32 = 32 MiB/buf).
pub const MAX_FFT_DIM: u32 = 2048;

/// Minimum single-axis FFT dimension dispatched on GPU (below 4, CPU is instant).
const MIN_FFT_DIM: usize = 4;

/// Dynamic uniform slot stride (satisfies wgpu `min_uniform_buffer_offset_alignment` = 256).
const UNIFORM_SLOT_BYTES: usize = 256;

/// Maximum compute passes in a single 2-D FFT submission:
/// 1 (row bit-rev) + 11 (log2(2048) row stages) + 1 (col bit-rev) + 11 (log2(2048) col stages) = 24.
const MAX_FFT_PASSES: usize = 32;

/// Diagnostic description of a planned 2-D FFT execution.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FftPlanInfo {
    pub width: u32,
    pub height: u32,
    pub pad_w: u32,
    pub pad_h: u32,
    pub backend: String,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ComplexF32 {
    re: f32,
    im: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FftPassUniform {
    /// [width, height, log2_n, stage_half]
    u0: [u32; 4],
    /// [axis_f32 (0.0=row, 1.0=col), sign_f32 (-1.0=fwd, +1.0=inv), scale_f32, 0.0]
    f0: [f32; 4],
    /// Padding to exact 256 bytes for dynamic uniform buffer offset alignment.
    _pad: [[u32; 8]; 7],
}

impl FftPassUniform {
    #[inline]
    fn new(width: u32, height: u32, log2_n: u32, stage_half: u32, is_col: bool, sign: f32, scale: f32) -> Self {
        Self {
            u0: [width, height, log2_n, stage_half],
            f0: [if is_col { 1.0 } else { 0.0 }, sign, scale, 0.0],
            _pad: [[0u32; 8]; 7],
        }
    }
}

struct GpuFftBuffers {
    elem_cap: usize,
    buf_a: wgpu::Buffer,
    buf_b: wgpu::Buffer,
    staging: wgpu::Buffer,
    bg_a_to_b: wgpu::BindGroup,
    bg_b_to_a: wgpu::BindGroup,
}

struct GpuFftState {
    device: wgpu::Device,
    queue: wgpu::Queue,
    bgl: wgpu::BindGroupLayout,
    uniform_buf: wgpu::Buffer,
    p_bit_reverse: wgpu::ComputePipeline,
    p_fft_stage: wgpu::ComputePipeline,
    buffers: Option<GpuFftBuffers>,
}

impl GpuFftState {
    fn try_init() -> Option<Self> {
        let backends = wgpu::Backends::VULKAN | wgpu::Backends::DX12 | wgpu::Backends::METAL;
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..Default::default()
        });
        let raw = instance.enumerate_adapters(backends);
        if raw.is_empty() {
            return None;
        }

        // Prefer Discrete GPU -> Integrated GPU; avoid software rasterizers (e.g. llvmpipe).
        let adapter = raw
            .into_iter()
            .filter(|a| {
                matches!(
                    a.get_info().device_type,
                    wgpu::DeviceType::DiscreteGpu | wgpu::DeviceType::IntegratedGpu
                )
            })
            .max_by_key(|a| match a.get_info().device_type {
                wgpu::DeviceType::DiscreteGpu => 3,
                wgpu::DeviceType::IntegratedGpu => 2,
                _ => 0,
            })?;

        let limits = wgpu::Limits {
            max_storage_buffer_binding_size: adapter
                .limits()
                .max_storage_buffer_binding_size
                .min(256 * 1024 * 1024),
            max_buffer_size: adapter.limits().max_buffer_size.min(256 * 1024 * 1024),
            ..wgpu::Limits::downlevel_defaults()
        };

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("undithered_gpu_fft_device"),
                required_features: wgpu::Features::empty(),
                required_limits: limits,
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .ok()?;

        device.push_error_scope(wgpu::ErrorFilter::Validation);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("undithered_fft_wgsl"),
            source: wgpu::ShaderSource::Wgsl(FFT_WGSL.into()),
        });

        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("undithered_fft_bgl"),
            entries: &[
                // 0: src_buf (read-only storage)
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // 1: dst_buf (read-write storage)
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // 2: per-pass uniform params (dynamic offset, 256-byte aligned slots)
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(32),
                    },
                    count: None,
                },
            ],
        });

        let pl_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("undithered_fft_pl"),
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

        let p_bit_reverse = mk_pipe("cs_bit_reverse");
        let p_fft_stage = mk_pipe("cs_fft_stage");

        let uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("undithered_fft_uniform_ring"),
            size: (UNIFORM_SLOT_BYTES * MAX_FFT_PASSES) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        if pollster::block_on(device.pop_error_scope()).is_some() {
            return None;
        }

        Some(Self {
            device,
            queue,
            bgl,
            uniform_buf,
            p_bit_reverse,
            p_fft_stage,
            buffers: None,
        })
    }

    fn ensure_buffers(&mut self, elems: usize) -> bool {
        let bytes = (elems as u64).saturating_mul(std::mem::size_of::<ComplexF32>() as u64);
        let limits = self.device.limits();
        let max_bind = (limits.max_storage_buffer_binding_size as u64).min(limits.max_buffer_size);
        if bytes == 0 || bytes > max_bind {
            return false;
        }
        if let Some(ref b) = self.buffers {
            // Reallocate down if an earlier large FFT pinned >4x current working size (>8 MiB).
            if b.elem_cap >= elems && !(b.elem_cap > elems.saturating_mul(4) && b.elem_cap > 1_048_576) {
                return true;
            }
        }
        // Release old buffers before allocating new ones and guard against VRAM OOM cleanly.
        self.buffers = None;
        self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let alloc_size = bytes.max(64);
        let buf_a = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fft_buf_a"),
            size: alloc_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let buf_b = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fft_buf_b"),
            size: alloc_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fft_staging"),
            size: alloc_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if pollster::block_on(self.device.pop_error_scope()).is_some() {
            return false;
        }

        let mk_bg = |label: &str, src: &wgpu::Buffer, dst: &wgpu::Buffer| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &self.bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: src.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: dst.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                            buffer: &self.uniform_buf,
                            offset: 0,
                            size: wgpu::BufferSize::new(UNIFORM_SLOT_BYTES as u64),
                        }),
                    },
                ],
            })
        };

        let bg_a_to_b = mk_bg("fft_bg_a_to_b", &buf_a, &buf_b);
        let bg_b_to_a = mk_bg("fft_bg_b_to_a", &buf_b, &buf_a);

        self.buffers = Some(GpuFftBuffers {
            elem_cap: elems,
            buf_a,
            buf_b,
            staging,
            bg_a_to_b,
            bg_b_to_a,
        });
        true
    }

    fn run_fft_2d(&mut self, input: &[C64], w: usize, h: usize, inverse: bool) -> Option<Vec<C64>> {
        let elems = w.checked_mul(h)?;
        if elems == 0 || input.len() < elems {
            return None;
        }
        if !self.ensure_buffers(elems) {
            return None;
        }

        let log2_w = w.trailing_zeros();
        let log2_h = h.trailing_zeros();
        let total_passes = 1 + (log2_w as usize) + 1 + (log2_h as usize);
        if total_passes > MAX_FFT_PASSES {
            return None;
        }

        let w_u32 = w as u32;
        let h_u32 = h as u32;
        let sign = if inverse { 1.0f32 } else { -1.0f32 };

        // Pack input complex numbers to f32 pairs (guarding f64 -> f32 overflow/NaN) and upload to buf_a.
        let host_in: Vec<ComplexF32> = input[..elems]
            .iter()
            .map(|c| {
                let rf = c.re as f32;
                let imf = c.im as f32;
                ComplexF32 {
                    re: if rf.is_finite() { rf } else { 0.0 },
                    im: if imf.is_finite() { imf } else { 0.0 },
                }
            })
            .collect();

        let byte_len = (elems * std::mem::size_of::<ComplexF32>()) as u64;

        // Build all uniform slots and pass descriptors in advance.
        // Pass tuple: (is_bit_reverse, src_is_a, slot_idx)
        let mut uniforms: Vec<FftPassUniform> = Vec::with_capacity(total_passes);
        let mut passes: Vec<(bool, bool, u32)> = Vec::with_capacity(total_passes);
        let mut cur_is_a = true;

        // 1. Row bit-reversal
        {
            let slot = uniforms.len() as u32;
            uniforms.push(FftPassUniform::new(w_u32, h_u32, log2_w, 1, false, sign, 1.0));
            passes.push((true, cur_is_a, slot));
            cur_is_a = !cur_is_a;
        }

        // 2. log2(w) row butterfly stages (scale by 1/w on final row stage if inverse)
        for s in 0..log2_w {
            let slot = uniforms.len() as u32;
            let stage_half = 1u32 << s;
            let scale = if inverse && s + 1 == log2_w {
                1.0 / (w as f32)
            } else {
                1.0
            };
            uniforms.push(FftPassUniform::new(w_u32, h_u32, log2_w, stage_half, false, sign, scale));
            passes.push((false, cur_is_a, slot));
            cur_is_a = !cur_is_a;
        }

        // 3. Column bit-reversal
        {
            let slot = uniforms.len() as u32;
            uniforms.push(FftPassUniform::new(w_u32, h_u32, log2_h, 1, true, sign, 1.0));
            passes.push((true, cur_is_a, slot));
            cur_is_a = !cur_is_a;
        }

        // 4. log2(h) column butterfly stages (scale by 1/h on final column stage if inverse)
        for s in 0..log2_h {
            let slot = uniforms.len() as u32;
            let stage_half = 1u32 << s;
            let scale = if inverse && s + 1 == log2_h {
                1.0 / (h as f32)
            } else {
                1.0
            };
            uniforms.push(FftPassUniform::new(w_u32, h_u32, log2_h, stage_half, true, sign, scale));
            passes.push((false, cur_is_a, slot));
            cur_is_a = !cur_is_a;
        }

        let bufs = self.buffers.as_ref()?;
        self.queue.write_buffer(&bufs.buf_a, 0, bytemuck::cast_slice(&host_in));
        self.queue.write_buffer(&self.uniform_buf, 0, bytemuck::cast_slice(&uniforms));

        let gx = (w_u32 + 15) / 16;
        let gy = (h_u32 + 15) / 16;

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("undithered_fft_2d_enc"),
        });

        for (is_bit_rev, src_is_a, slot) in passes {
            let pipe = if is_bit_rev {
                &self.p_bit_reverse
            } else {
                &self.p_fft_stage
            };
            let bg = if src_is_a { &bufs.bg_a_to_b } else { &bufs.bg_b_to_a };
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: None,
                timestamp_writes: None,
            });
            cpass.set_pipeline(pipe);
            cpass.set_bind_group(0, bg, &[slot * (UNIFORM_SLOT_BYTES as u32)]);
            cpass.dispatch_workgroups(gx, gy, 1);
        }

        let final_buf = if cur_is_a { &bufs.buf_a } else { &bufs.buf_b };
        encoder.copy_buffer_to_buffer(final_buf, 0, &bufs.staging, 0, byte_len);
        self.queue.submit(Some(encoder.finish()));

        let slice = bufs.staging.slice(0..byte_len);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device.poll(wgpu::Maintain::Wait);
        if rx.recv().ok()?.is_err() {
            return None;
        }
        let mapped = slice.get_mapped_range();
        let result: Vec<C64> = mapped
            .chunks_exact(8)
            .map(|b| {
                let re = f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64;
                let im = f32::from_le_bytes([b[4], b[5], b[6], b[7]]) as f64;
                C64::new(re, im)
            })
            .collect();
        drop(mapped);
        bufs.staging.unmap();
        Some(result)
    }
}

static GPU_FFT_STATE: OnceLock<Mutex<Option<GpuFftState>>> = OnceLock::new();

fn cached_gpu_fft() -> &'static Mutex<Option<GpuFftState>> {
    GPU_FFT_STATE.get_or_init(|| Mutex::new(GpuFftState::try_init()))
}

#[inline]
fn is_gpu_eligible_dims(w: usize, h: usize) -> bool {
    w >= MIN_FFT_DIM
        && h >= MIN_FFT_DIM
        && w <= MAX_FFT_DIM as usize
        && h <= MAX_FFT_DIM as usize
        && w.is_power_of_two()
        && h.is_power_of_two()
}

/// Self-contained GPU 2-D FFT compute planner with cached device, pipelines & ping-pong buffers.
pub struct GpuFftPlanner;

impl GpuFftPlanner {
    /// Returns `true` if a hardware GPU compute device is initialized and ready for FFT passes.
    pub fn is_gpu_available() -> bool {
        let guard = cached_gpu_fft().lock().unwrap_or_else(|e| e.into_inner());
        guard.is_some()
    }

    /// Compute a 2-D FFT plan (padded power-of-two dimensions and selected backend) for `(width, height)`.
    pub fn plan(width: u32, height: u32) -> FftPlanInfo {
        let pad_w = if width == 0 {
            0
        } else {
            (width as usize).next_power_of_two().max(MIN_FFT_DIM) as u32
        };
        let pad_h = if height == 0 {
            0
        } else {
            (height as usize).next_power_of_two().max(MIN_FFT_DIM) as u32
        };
        let gpu_ok = is_gpu_eligible_dims(pad_w as usize, pad_h as usize) && Self::is_gpu_available();
        FftPlanInfo {
            width,
            height,
            pad_w,
            pad_h,
            backend: if gpu_ok { "gpu".into() } else { "cpu".into() },
        }
    }

    /// Execute a 2-D FFT (`inverse = false`) or IFFT (`inverse = true`), using GPU when eligible
    /// and falling back transparently to `crate::dsp::fft_2d`.
    pub fn execute_2d(input: &[C64], w: usize, h: usize, inverse: bool) -> (Vec<C64>, &'static str) {
        fft_2d_gpu_or_cpu(input, w, h, inverse)
    }

    /// Execute zero-padded linear 2-D FFT PSF convolution on scene-linear RGBA float32 pixels.
    pub fn convolve_psf_linear(
        src_linear_rgba: &[f32],
        w: u32,
        h: u32,
        psf: &[f32],
        psf_w: u32,
        psf_h: u32,
    ) -> (Vec<f32>, &'static str) {
        convolve_fft_psf_linear(src_linear_rgba, w, h, psf, psf_w, psf_h)
    }
}

/// Run a 2-D FFT (`inverse = false`) or IFFT (`inverse = true`) on GPU when `w` and `h` are
/// powers of two in `[4, 2048]` and a hardware GPU is available; otherwise fall back cleanly to
/// CPU `crate::dsp::fft_2d`.
///
/// Returns `(transformed_plane, backend)` where `backend` is `"gpu"` or `"cpu"`.
pub fn fft_2d_gpu_or_cpu(input: &[C64], w: usize, h: usize, inverse: bool) -> (Vec<C64>, &'static str) {
    if w == 0 || h == 0 || input.len() < w.saturating_mul(h) {
        return (Vec::new(), "cpu");
    }
    if is_gpu_eligible_dims(w, h) {
        if let Ok(mut guard) = cached_gpu_fft().lock() {
            if let Some(ref mut st) = *guard {
                if let Some(gpu_out) = st.run_fft_2d(input, w, h, inverse) {
                    return (gpu_out, "gpu");
                }
            }
        }
    }
    (fft_2d(input, w, h, inverse), "cpu")
}

/// Convolve a scene-linear `f32` RGBA image (`w x h`) with a 2-D Point Spread Function (`psf_w x psf_h`)
/// in the frequency domain using zero-padding (no circular wrap-around), centered & normalized PSF,
/// and GPU-accelerated FFT with automatic CPU fallback.
///
/// Preserves HDR scene-linear values and the original alpha channel verbatim.
/// Returns `(convolved_linear_rgba, backend)` where `backend` is `"gpu"` or `"cpu"`.
pub fn convolve_fft_psf_linear(
    src_linear_rgba: &[f32],
    w: u32,
    h: u32,
    psf: &[f32],
    psf_w: u32,
    psf_h: u32,
) -> (Vec<f32>, &'static str) {
    let wi = w as usize;
    let hi = h as usize;
    let Some(n_px) = wi.checked_mul(hi) else {
        return (src_linear_rgba.to_vec(), "cpu");
    };
    let Some(rgba_len) = n_px.checked_mul(4) else {
        return (src_linear_rgba.to_vec(), "cpu");
    };
    if wi == 0 || hi == 0 || src_linear_rgba.len() < rgba_len {
        return (src_linear_rgba.to_vec(), "cpu");
    }

    let pw = psf_w as usize;
    let ph = psf_h as usize;
    let Some(psf_len) = pw.checked_mul(ph) else {
        return (src_linear_rgba[..rgba_len].to_vec(), "cpu");
    };
    if pw == 0 || ph == 0 || psf.len() < psf_len {
        return (src_linear_rgba[..rgba_len].to_vec(), "cpu");
    }

    // Choose power-of-two zero-padded dimensions preventing circular wrap-around.
    // Whenever the full linear size fits in <= MAX_FFT_DIM (2048), use next_power_of_two(w + psf_w - 1).
    // If w + psf_w - 1 slightly exceeds 2048 while w + max_psf_radius <= 2048, capping at 2048 still
    // guarantees zero wrap-around inside [0..w, 0..h] while staying on GPU.
    let choose_pad = |dim: usize, kdim: usize| -> usize {
        let full_linear = dim.saturating_add(kdim).saturating_sub(1);
        let half = kdim / 2;
        let max_radius = half.max(kdim.saturating_sub(1).saturating_sub(half));
        let min_no_wrap = dim.saturating_add(max_radius);
        let cap = MAX_FFT_DIM as usize;
        if full_linear <= cap {
            full_linear.next_power_of_two().max(MIN_FFT_DIM)
        } else if min_no_wrap <= cap {
            cap
        } else {
            full_linear.next_power_of_two().max(MIN_FFT_DIM)
        }
    };

    let pad_w = choose_pad(wi, pw);
    let pad_h = choose_pad(hi, ph);
    let max_pad_elems = (MAX_FFT_DIM as usize) * (MAX_FFT_DIM as usize);
    let Some(pad_elems) = pad_w.checked_mul(pad_h).filter(|&n| n > 0 && n <= max_pad_elems) else {
        // Memory-safe cap on low-RAM hosts: avoid multi-GiB 8K×8K padded FFT allocation.
        return (src_linear_rgba[..rgba_len].to_vec(), "cpu");
    };

    // Normalize PSF (zero-sum safe so negative-lobe kernels never divide by zero).
    let mut psf_sum = 0.0f64;
    for &v in &psf[..psf_len] {
        if v.is_finite() {
            psf_sum += v as f64;
        }
    }
    let inv_sum = if psf_sum.abs() > 1e-12 {
        1.0 / psf_sum
    } else {
        1.0
    };

    // Place centered PSF at origin (0, 0) with wrap-around modulo (pad_w, pad_h)
    // so zero-lag corresponds to (pw/2, ph/2).
    let cx = (pw / 2) as isize;
    let cy = (ph / 2) as isize;
    let mut psf_padded = vec![C64::default(); pad_elems];
    for ky in 0..ph {
        let dy = ky as isize - cy;
        let dst_y = dy.rem_euclid(pad_h as isize) as usize;
        for kx in 0..pw {
            let v = psf[ky * pw + kx];
            if !v.is_finite() || v == 0.0 {
                continue;
            }
            let dx = kx as isize - cx;
            let dst_x = dx.rem_euclid(pad_w as isize) as usize;
            psf_padded[dst_y * pad_w + dst_x].re += (v as f64) * inv_sum;
        }
    }

    let (psf_spec, psf_backend) = fft_2d_gpu_or_cpu(&psf_padded, pad_w, pad_h, false);
    drop(psf_padded);
    let mut all_gpu = psf_backend == "gpu";

    // Convolve each RGB channel independently, preserving alpha verbatim.
    let mut out = vec![0.0f32; rgba_len];
    let mut chan_buf = vec![C64::default(); pad_elems];

    for c in 0..3usize {
        // Zero-pad source channel into [0..wi, 0..hi] of chan_buf.
        chan_buf.fill(C64::default());
        for y in 0..hi {
            let src_row = y * wi * 4;
            let dst_row = y * pad_w;
            for x in 0..wi {
                let v = src_linear_rgba[src_row + x * 4 + c];
                chan_buf[dst_row + x].re = if v.is_finite() { v as f64 } else { 0.0 };
            }
        }

        let (mut ch_spec, b_fwd) = fft_2d_gpu_or_cpu(&chan_buf, pad_w, pad_h, false);
        if b_fwd != "gpu" {
            all_gpu = false;
        }

        // Complex spectral multiplication: Y(u, v) = X(u, v) * H(u, v)
        ch_spec
            .par_iter_mut()
            .zip(psf_spec.par_iter())
            .for_each(|(x_bin, h_bin)| {
                *x_bin = x_bin.mul(*h_bin);
            });

        let (spatial, b_inv) = fft_2d_gpu_or_cpu(&ch_spec, pad_w, pad_h, true);
        if b_inv != "gpu" {
            all_gpu = false;
        }

        // Crop back to original w x h.
        for y in 0..hi {
            let src_row = y * pad_w;
            let dst_row = y * wi * 4;
            for x in 0..wi {
                let v = spatial[src_row + x].re;
                out[dst_row + x * 4 + c] = if v.is_finite() { v as f32 } else { 0.0 };
            }
        }
    }

    // Preserve alpha channel untouched.
    for i in 0..n_px {
        out[i * 4 + 3] = src_linear_rgba[i * 4 + 3];
    }

    (out, if all_gpu { "gpu" } else { "cpu" })
}

const FFT_WGSL: &str = r#"
struct FftParams {
    u0: vec4<u32>, // [width, height, log2_n, stage_half]
    f0: vec4<f32>, // [is_col (0=row, 1=col), sign (-1=fwd, +1=inv), scale, 0]
};

@group(0) @binding(0) var<storage, read> src_buf: array<vec2<f32>>;
@group(0) @binding(1) var<storage, read_write> dst_buf: array<vec2<f32>>;
@group(0) @binding(2) var<uniform> params: FftParams;

const TWO_PI: f32 = 6.283185307179586;

fn cmul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

fn bit_reverse(v: u32, bits: u32) -> u32 {
    var x: u32 = v;
    var r: u32 = 0u;
    for (var i: u32 = 0u; i < bits; i = i + 1u) {
        r = (r << 1u) | (x & 1u);
        x = x >> 1u;
    }
    return r;
}

@compute @workgroup_size(16, 16, 1)
fn cs_bit_reverse(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w: u32 = params.u0.x;
    let h: u32 = params.u0.y;
    let x: u32 = gid.x;
    let y: u32 = gid.y;
    if (x >= w || y >= h) {
        return;
    }
    let bits: u32 = params.u0.z;
    let is_col: bool = params.f0.x > 0.5;
    if (!is_col) {
        let rx: u32 = bit_reverse(x, bits);
        dst_buf[y * w + x] = src_buf[y * w + rx];
    } else {
        let ry: u32 = bit_reverse(y, bits);
        dst_buf[y * w + x] = src_buf[ry * w + x];
    }
}

@compute @workgroup_size(16, 16, 1)
fn cs_fft_stage(@builtin(global_invocation_id) gid: vec3<u32>) {
    let w: u32 = params.u0.x;
    let h: u32 = params.u0.y;
    let x: u32 = gid.x;
    let y: u32 = gid.y;
    if (x >= w || y >= h) {
        return;
    }
    let half: u32 = params.u0.w;
    let span: u32 = half << 1u;
    let mask: u32 = span - 1u;
    let is_col: bool = params.f0.x > 0.5;
    let sign_v: f32 = params.f0.y;
    let scale_v: f32 = params.f0.z;

    let pos: u32 = select(x, y, is_col);
    let k_in_block: u32 = pos & mask;
    let block_start: u32 = pos - k_in_block;
    let is_bottom: bool = k_in_block >= half;

    var k: u32 = k_in_block;
    if (is_bottom) {
        k = k_in_block - half;
    }

    let p_top: u32 = block_start + k;
    let p_bot: u32 = p_top + half;

    let idx_top: u32 = select(y * w + p_top, p_top * w + x, is_col);
    let idx_bot: u32 = select(y * w + p_bot, p_bot * w + x, is_col);

    let ang: f32 = sign_v * TWO_PI * f32(k) / f32(span);
    let tw: vec2<f32> = vec2<f32>(cos(ang), sin(ang));

    let u: vec2<f32> = src_buf[idx_top];
    let v: vec2<f32> = cmul(src_buf[idx_bot], tw);
    let out_val: vec2<f32> = select(u + v, u - v, is_bottom) * scale_v;

    dst_buf[y * w + x] = out_val;
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_2d_roundtrip_matches_cpu_reference() {
        let (w, h) = (16usize, 8usize);
        let input: Vec<C64> = (0..w * h)
            .map(|i| {
                let x = (i % w) as f64;
                let y = (i / w) as f64;
                C64::new((x * 0.37).sin() + (y * 0.71).cos(), (x * 0.19 - y * 0.23).sin() * 0.5)
            })
            .collect();

        let cpu_fwd = fft_2d(&input, w, h, false);
        let (fwd, _b1) = fft_2d_gpu_or_cpu(&input, w, h, false);
        assert_eq!(fwd.len(), cpu_fwd.len());
        for (a, b) in fwd.iter().zip(cpu_fwd.iter()) {
            assert!((a.re - b.re).abs() < 1e-3, "fwd re mismatch: {} vs {}", a.re, b.re);
            assert!((a.im - b.im).abs() < 1e-3, "fwd im mismatch: {} vs {}", a.im, b.im);
        }

        let (inv, _b2) = fft_2d_gpu_or_cpu(&fwd, w, h, true);
        for (a, b) in inv.iter().zip(input.iter()) {
            assert!((a.re - b.re).abs() < 1e-3, "inv re mismatch: {} vs {}", a.re, b.re);
            assert!((a.im - b.im).abs() < 1e-3, "inv im mismatch: {} vs {}", a.im, b.im);
        }
    }

    #[test]
    fn fft_2d_non_pow2_falls_back_to_cpu() {
        let (w, h) = (7usize, 5usize);
        let input: Vec<C64> = (0..w * h).map(|i| C64::new(i as f64 * 0.1, 0.0)).collect();
        let (fwd, b1) = fft_2d_gpu_or_cpu(&input, w, h, false);
        assert_eq!(b1, "cpu");
        let (inv, b2) = fft_2d_gpu_or_cpu(&fwd, w, h, true);
        assert_eq!(b2, "cpu");
        for (a, b) in inv.iter().zip(input.iter()) {
            assert!((a.re - b.re).abs() < 1e-9);
            assert!((a.im - b.im).abs() < 1e-9);
        }
    }

    #[test]
    fn psf_convolution_zero_padded_no_wraparound_and_preserves_hdr_alpha() {
        let (w, h) = (12u32, 12u32);
        let mut src = vec![0.0f32; (w * h * 4) as usize];
        // Bright HDR impulse at top-left corner (0, 0) with custom alpha 0.42
        src[0] = 4.0;
        src[1] = 2.0;
        src[2] = 0.5;
        src[3] = 0.42;

        // 3x3 cross PSF (sum = 5.0 -> normalized weights: center 1/5, 4 neighbors 1/5)
        let psf = vec![
            0.0, 1.0, 0.0,
            1.0, 1.0, 1.0,
            0.0, 1.0, 0.0,
        ];
        let (out, _backend) = convolve_fft_psf_linear(&src, w, h, &psf, 3, 3);
        assert_eq!(out.len(), src.len());

        // Center (0,0) gets 1/5 of impulse
        assert!((out[0] - 0.8).abs() < 1e-3, "center R = {}", out[0]);
        assert!((out[1] - 0.4).abs() < 1e-3, "center G = {}", out[1]);
        assert!((out[2] - 0.1).abs() < 1e-3, "center B = {}", out[2]);
        // Alpha preserved verbatim
        assert!((out[3] - 0.42).abs() < 1e-6);

        // Right neighbor (1,0) and bottom neighbor (0,1) get 1/5 of impulse
        assert!((out[4] - 0.8).abs() < 1e-3);
        assert!((out[(w as usize) * 4] - 0.8).abs() < 1e-3);

        // Opposite corner (11,11) and wrapped edges (11,0), (0,11) MUST stay 0 (no circular wrap!)
        let right_edge = (w as usize - 1) * 4;
        let bottom_edge = ((h as usize - 1) * w as usize) * 4;
        assert!(out[right_edge].abs() < 1e-4, "wrap-around leaked to right edge: {}", out[right_edge]);
        assert!(out[bottom_edge].abs() < 1e-4, "wrap-around leaked to bottom edge: {}", out[bottom_edge]);
    }
}
