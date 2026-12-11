use std::borrow::Cow;

use anyhow::{Context, Result};
use image::RgbImage;
use wgpu::util::DeviceExt;

use crate::{backend::rgb_to_packed_u32, projection::GpuParams};

const SHADER_WGSL: &str = r#"
struct GpuLens {
    intrinsics: vec4<f32>,
    radial_0_3: vec4<f32>,
    radial_4_tan: vec4<f32>,
    row0: vec4<f32>,
    row1: vec4<f32>,
    row2: vec4<f32>,
    occlusion: array<vec4<f32>, 8>,
};

struct Params {
    basis_forward: vec4<f32>,
    basis_right: vec4<f32>,
    basis_up: vec4<f32>,
    cam_flags: vec4<f32>,
    dims: vec4<u32>,
    stitch: vec4<f32>,
    stitch_flags: vec4<u32>,
    lenses: array<GpuLens, 2>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> src_pixels: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst_pixels: array<u32>;

const PI: f32 = 3.14159265358979323846;

fn camera_ray(x: f32, y: f32, aspect: f32, scale: f32, correction: f32, panorama: bool) -> vec3<f32> {
    if (panorama) {
        let lon = x * PI;
        let lat = y * PI * 0.5;
        let cos_lat = cos(lat);
        return vec3<f32>(sin(lon) * cos_lat, cos(lon) * cos_lat, sin(lat));
    }
    let px = x * scale;
    let py = y * scale / aspect;
    let radius = length(vec2<f32>(px, py));
    let norm = sqrt(1.0 + radius * radius);
    if (correction == 0.0) {
        return vec3<f32>(px / norm, 1.0 / norm, py / norm);
    }
    if (radius == 0.0) {
        return vec3<f32>(0.0, 1.0, 0.0);
    }
    let theta = atan(radius) + asin(clamp(radius * correction / norm, -1.0, 1.0));
    let s = sin(theta);
    let c = cos(theta);
    return vec3<f32>(px / radius * s, c, py / radius * s);
}

fn occ_point(lens: GpuLens, idx: u32) -> vec2<f32> {
    let packed = lens.occlusion[idx / 2u];
    if ((idx & 1u) == 0u) {
        return packed.xy;
    }
    return packed.zw;
}

fn is_occluded(lens: GpuLens, count: u32, u: f32, v: f32) -> bool {
    if (count < 3u) {
        return false;
    }
    var inside = false;
    var j = count - 1u;
    for (var i = 0u; i < count; i = i + 1u) {
        let pi = occ_point(lens, i);
        let pj = occ_point(lens, j);
        if (((pi.y > v) != (pj.y > v)) && (u < (pj.x - pi.x) * (v - pi.y) / (pj.y - pi.y) + pi.x)) {
            inside = !inside;
        }
        j = i;
    }
    return inside;
}

fn project_lens(lens: GpuLens, ray: vec3<f32>, occ_count: u32) -> vec3<f32> {
    let z = dot(lens.row2.xyz, ray);
    if (z <= params.stitch.x) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    let lx = dot(lens.row0.xyz, ray);
    let ly = dot(lens.row1.xyz, ray);
    let rho = length(vec2<f32>(lx, ly));
    let theta = atan2(rho, z);
    let t2 = theta * theta;
    let k = lens.radial_0_3;
    let k5 = lens.radial_4_tan.x;
    let r = theta * (1.0 + t2 * (k.x + t2 * (k.y + t2 * (k.z + t2 * (k.w + t2 * k5)))));
    var factor = 0.0;
    if (rho > 1e-8) {
        factor = r / rho;
    }
    var a = lx * factor;
    var b = ly * factor;
    if (params.stitch_flags.x != 0u) {
        let p1 = lens.radial_4_tan.y;
        let p2 = lens.radial_4_tan.z;
        let r2 = a * a + b * b;
        let ab2 = 2.0 * a * b;
        let da = p1 * ab2 + p2 * (r2 + 2.0 * a * a);
        let db = p1 * (r2 + 2.0 * b * b) + p2 * ab2;
        a = a + da;
        b = b + db;
    }
    let u = lens.intrinsics.z + lens.intrinsics.x * a;
    let v = lens.intrinsics.w + lens.intrinsics.y * b;
    let max_x = f32(params.dims.z - 1u);
    let max_y = f32(params.dims.w - 1u);
    if (u < 0.0 || u > max_x || v < 0.0 || v > max_y) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    if (params.stitch_flags.y != 0u && is_occluded(lens, occ_count, u, v)) {
        return vec3<f32>(0.0, 0.0, 0.0);
    }
    let t = clamp((params.stitch.y - theta) / params.stitch.z, 0.0, 1.0);
    let weight = t * t * (3.0 - 2.0 * t);
    return vec3<f32>(u, v, weight);
}

fn unpack_rgb(packed: u32) -> vec3<f32> {
    return vec3<f32>(
        f32(packed & 0xFFu),
        f32((packed >> 8u) & 0xFFu),
        f32((packed >> 16u) & 0xFFu),
    );
}

fn sample_bilinear(u: f32, v: f32, lens_idx: u32) -> vec3<f32> {
    let lw = params.dims.z;
    let lh = params.dims.w;
    let stride = lw * 2u;
    let offset = lens_idx * lw;
    let x = u32(u);
    let y = u32(v);
    let dx = u - f32(x);
    let dy = v - f32(y);
    let right = min(x + 1u, lw - 1u) + offset;
    let below = min(y + 1u, lh - 1u);
    let x0 = x + offset;
    let tl = unpack_rgb(src_pixels[y * stride + x0]);
    let tr = unpack_rgb(src_pixels[y * stride + right]);
    let bl = unpack_rgb(src_pixels[below * stride + x0]);
    let br = unpack_rgb(src_pixels[below * stride + right]);
    let top = tl * (1.0 - dx) + tr * dx;
    let bottom = bl * (1.0 - dx) + br * dx;
    return top * (1.0 - dy) + bottom * dy;
}

@compute @workgroup_size(16, 16, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let out_w = params.dims.x;
    let out_h = params.dims.y;
    if (gid.x >= out_w || gid.y >= out_h) {
        return;
    }
    let x = 2.0 * (f32(gid.x) + 0.5) / f32(out_w) - 1.0;
    let y = 1.0 - 2.0 * (f32(gid.y) + 0.5) / f32(out_h);
    let c = camera_ray(
        x,
        y,
        params.cam_flags.y,
        params.cam_flags.x,
        params.cam_flags.z,
        params.cam_flags.w > 0.5,
    );
    let ray = params.basis_forward.xyz * c.y + params.basis_right.xyz * c.x + params.basis_up.xyz * c.z;

    let s0 = project_lens(params.lenses[0], ray, params.stitch_flags.z);
    let s1 = project_lens(params.lenses[1], ray, params.stitch_flags.w);

    var total = 0.0;
    var sum = vec3<f32>(0.0, 0.0, 0.0);
    if (s0.z > 0.0) {
        sum = sum + sample_bilinear(s0.x, s0.y, 0u) * s0.z;
        total = total + s0.z;
    }
    if (s1.z > 0.0) {
        sum = sum + sample_bilinear(s1.x, s1.y, 1u) * s1.z;
        total = total + s1.z;
    }
    var r = 13u;
    var g = 17u;
    var b = 22u;
    if (total > 0.0) {
        let out_c = round(sum / total);
        r = u32(clamp(out_c.x, 0.0, 255.0));
        g = u32(clamp(out_c.y, 0.0, 255.0));
        b = u32(clamp(out_c.z, 0.0, 255.0));
    }
    dst_pixels[gid.y * out_w + gid.x] = r | (g << 8u) | (b << 16u) | 0xFF000000u;
}
"#;

pub struct WgpuRenderer {
    adapter_name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    params_buf: wgpu::Buffer,
    src_buf: Option<(u64, wgpu::Buffer)>,
    dst_buf: Option<(u64, wgpu::Buffer)>,
    readback_buf: Option<(u64, wgpu::Buffer)>,
    bind_group: Option<wgpu::BindGroup>,
    uploaded_token: Option<u64>,
}

impl WgpuRenderer {
    pub fn new() -> Result<Self> {
        let backends = if cfg!(target_os = "macos") {
            wgpu::Backends::METAL
        } else {
            wgpu::Backends::VULKAN
        };
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends,
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .context("No se encontró adaptador GPU compatible para wgpu")?;

        let info = adapter.get_info();
        let adapter_name = format!("{} ({:?})", info.name, info.backend);

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("ReverseDJI-wgpu"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .context("No se pudo abrir dispositivo wgpu")?;

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("osv_project_wgsl"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(SHADER_WGSL)),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("osv_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("osv_pipeline_layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("osv_compute_pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });

        let params_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("osv_params"),
            contents: bytemuck::bytes_of(&GpuParams {
                basis_forward: [0.0; 4],
                basis_right: [0.0; 4],
                basis_up: [0.0; 4],
                cam_flags: [0.0; 4],
                dims: [0; 4],
                stitch: [0.0; 4],
                stitch_flags: [0; 4],
                lenses: [
                    crate::projection::GpuLens {
                        intrinsics: [0.0; 4],
                        radial_0_3: [0.0; 4],
                        radial_4_tan: [0.0; 4],
                        row0: [0.0; 4],
                        row1: [0.0; 4],
                        row2: [0.0; 4],
                        occlusion: [[0.0; 4]; 8],
                    };
                    2
                ],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        Ok(Self {
            adapter_name,
            device,
            queue,
            pipeline,
            bind_group_layout,
            params_buf,
            src_buf: None,
            dst_buf: None,
            readback_buf: None,
            bind_group: None,
            uploaded_token: None,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn render_rgba(
        &mut self,
        frame: &RgbImage,
        frame_token: u64,
        params: &GpuParams,
    ) -> Result<Vec<u8>> {
        let src_bytes = u64::from(frame.width()) * u64::from(frame.height()) * 4;
        let out_bytes = u64::from(params.dims[0]) * u64::from(params.dims[1]) * 4;

        let mut recreate_bg = false;
        if self.src_buf.as_ref().is_none_or(|(sz, _)| *sz < src_bytes) {
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("osv_src"),
                size: src_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.src_buf = Some((src_bytes, buf));
            self.uploaded_token = None;
            recreate_bg = true;
        }
        if self.dst_buf.as_ref().is_none_or(|(sz, _)| *sz < out_bytes) {
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("osv_dst"),
                size: out_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            self.dst_buf = Some((out_bytes, buf));
            recreate_bg = true;
        }
        if self
            .readback_buf
            .as_ref()
            .is_none_or(|(sz, _)| *sz < out_bytes)
        {
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("osv_readback"),
                size: out_bytes,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.readback_buf = Some((out_bytes, buf));
        }

        if recreate_bg || self.bind_group.is_none() {
            let src = &self.src_buf.as_ref().unwrap().1;
            let dst = &self.dst_buf.as_ref().unwrap().1;
            self.bind_group = Some(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("osv_bg"),
                layout: &self.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.params_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: src.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: dst.as_entire_binding(),
                    },
                ],
            }));
        }

        self.queue
            .write_buffer(&self.params_buf, 0, bytemuck::bytes_of(params));

        if self.uploaded_token != Some(frame_token) {
            let packed = rgb_to_packed_u32(frame);
            let src = &self.src_buf.as_ref().unwrap().1;
            self.queue
                .write_buffer(src, 0, bytemuck::cast_slice(&packed));
            self.uploaded_token = Some(frame_token);
        }

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("osv_encode"),
            });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("osv_pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, self.bind_group.as_ref().unwrap(), &[]);
            let gx = params.dims[0].div_ceil(16);
            let gy = params.dims[1].div_ceil(16);
            pass.dispatch_workgroups(gx, gy, 1);
        }

        let dst = &self.dst_buf.as_ref().unwrap().1;
        let readback = &self.readback_buf.as_ref().unwrap().1;
        encoder.copy_buffer_to_buffer(dst, 0, readback, 0, out_bytes);
        self.queue.submit(Some(encoder.finish()));

        let slice = readback.slice(..out_bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        self.device.poll(wgpu::Maintain::Wait);
        rx.recv()
            .context("Falló lectura del buffer wgpu")?
            .context("Error al mapear salida wgpu")?;

        let mapped = slice.get_mapped_range();
        let out = mapped.to_vec();
        drop(mapped);
        readback.unmap();
        Ok(out)
    }
}
