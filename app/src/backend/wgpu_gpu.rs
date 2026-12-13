use std::borrow::Cow;

use anyhow::{Context, Result};
use wgpu::util::DeviceExt;

use crate::{backend::rgb_to_packed_u32, osv::VideoFrame, projection::GpuParams};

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
    seam_gain: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> src_pixels: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst_pixels: array<u32>;

const PI: f32 = 3.14159265358979323846;
const LOW_FEATHER_RAD: f32 = 0.2443461;
const EDGE_FADE_RAD: f32 = 0.02617994;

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

fn project_lens(lens: GpuLens, ray: vec3<f32>, occ_count: u32) -> vec4<f32> {
    let z = dot(lens.row2.xyz, ray);
    if (z <= params.stitch.x) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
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
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    var occ_w = 1.0;
    if (params.stitch_flags.y != 0u && is_occluded(lens, occ_count, u, v)) {
        occ_w = 0.001;
    }
    let t = clamp((params.stitch.y - theta) / EDGE_FADE_RAD, 0.0, 1.0);
    let edge_w = t * t * (3.0 - 2.0 * t) * occ_w;
    return vec4<f32>(u, v, theta, edge_w);
}

fn unpack_rgb(packed: u32) -> vec3<f32> {
    return vec3<f32>(
        f32(packed & 0xFFu),
        f32((packed >> 8u) & 0xFFu),
        f32((packed >> 16u) & 0xFFu),
    );
}

fn read_u8(byte_idx: u32) -> f32 {
    return f32((src_pixels[byte_idx >> 2u] >> ((byte_idx & 3u) * 8u)) & 0xFFu);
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
    if (params.basis_forward.w > 0.5) {
        let y00 = read_u8(y * stride + x0);
        let y10 = read_u8(y * stride + right);
        let y01 = read_u8(below * stride + x0);
        let y11 = read_u8(below * stride + right);
        let yf = (y00 * (1.0 - dx) + y10 * dx) * (1.0 - dy) + (y01 * (1.0 - dx) + y11 * dx) * dy;

        let cw = max(lw / 2u, 1u);
        let ch = max(lh / 2u, 1u);
        let lens_uv_x = lens_idx * cw;
        let cu = clamp(u * 0.5, 0.0, f32(cw - 1u));
        let cv = clamp(v * 0.5, 0.0, f32(ch - 1u));
        let cx0 = u32(cu);
        let cy0 = u32(cv);
        let cdx = cu - f32(cx0);
        let cdy = cv - f32(cy0);
        let cx1 = min(cx0 + 1u, cw - 1u);
        let cy1 = min(cy0 + 1u, ch - 1u);
        let uv_base = stride * lh;
        let r0 = uv_base + cy0 * stride;
        let r1 = uv_base + cy1 * stride;
        let px0 = (lens_uv_x + cx0) * 2u;
        let px1 = (lens_uv_x + cx1) * 2u;

        let u00 = read_u8(r0 + px0);
        let u10 = read_u8(r0 + px1);
        let u01 = read_u8(r1 + px0);
        let u11 = read_u8(r1 + px1);
        let uf = (u00 * (1.0 - cdx) + u10 * cdx) * (1.0 - cdy) + (u01 * (1.0 - cdx) + u11 * cdx) * cdy;

        let v00 = read_u8(r0 + px0 + 1u);
        let v10 = read_u8(r0 + px1 + 1u);
        let v01 = read_u8(r1 + px0 + 1u);
        let v11 = read_u8(r1 + px1 + 1u);
        let vf = (v00 * (1.0 - cdx) + v10 * cdx) * (1.0 - cdy) + (v01 * (1.0 - cdx) + v11 * cdx) * cdy;

        let ys = (yf - 16.0) * 1.1643836;
        let cb = uf - 128.0;
        let cr = vf - 128.0;
        return clamp(
            vec3<f32>(
                ys + 1.7927411 * cr,
                ys - 0.2132486 * cb - 0.5329093 * cr,
                ys + 2.1124018 * cb,
            ),
            vec3<f32>(0.0),
            vec3<f32>(255.0),
        );
    }
    let tl = unpack_rgb(src_pixels[y * stride + x0]);
    let tr = unpack_rgb(src_pixels[y * stride + right]);
    let bl = unpack_rgb(src_pixels[below * stride + x0]);
    let br = unpack_rgb(src_pixels[below * stride + right]);
    let top = tl * (1.0 - dx) + tr * dx;
    let bottom = bl * (1.0 - dx) + br * dx;
    return top * (1.0 - dy) + bottom * dy;
}

fn sample_lowpass(u: f32, v: f32, lens_idx: u32, bs: f32) -> vec3<f32> {
    let max_x = f32(params.dims.z - 1u);
    let max_y = f32(params.dims.w - 1u);
    let a = sample_bilinear(max(u - bs, 0.0), v, lens_idx);
    let b = sample_bilinear(min(u + bs, max_x), v, lens_idx);
    let c = sample_bilinear(u, max(v - bs, 0.0), lens_idx);
    let d = sample_bilinear(u, min(v + bs, max_y), lens_idx);
    return (a + b + c + d) * 0.25;
}

fn apply_gain(rgb: vec3<f32>, is_lens0: bool, fade: f32) -> vec3<f32> {
    if (params.stitch.w <= 0.5 || fade <= 0.0) {
        return rgb;
    }
    let goal = select(params.seam_gain.xyz, vec3<f32>(1.0) / params.seam_gain.xyz, is_lens0);
    return rgb * (vec3<f32>(1.0) + (goal - vec3<f32>(1.0)) * fade);
}

fn smooth01(x: f32) -> f32 {
    let c = clamp(x, 0.0, 1.0);
    return c * c * (3.0 - 2.0 * c);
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

    var r = 13u;
    var g = 17u;
    var b = 22u;
    if (s0.w > 0.0 && s1.w > 0.0) {
        let d = s1.z - s0.z;
        let low_feather = max(params.stitch.z, LOW_FEATHER_RAD);
        let s_high = smooth01(0.5 + 0.5 * d / params.stitch.z);
        let s_low = smooth01(0.5 + 0.5 * d / low_feather);
        let wh0 = s_high * s0.w;
        let wh1 = (1.0 - s_high) * s1.w;
        let wl0 = s_low * s0.w;
        let wl1 = (1.0 - s_low) * s1.w;
        let tot_h = wh0 + wh1;
        let tot_l = wl0 + wl1;
        let w_low_eff = select(0.5, wl0 / tot_l, tot_l > 0.0);
        let w_high_eff = select(0.5, wh0 / tot_h, tot_h > 0.0);
        let fade = 4.0 * w_low_eff * (1.0 - w_low_eff);

        let c0 = apply_gain(sample_bilinear(s0.x, s0.y, 0u), true, fade);
        let c1 = apply_gain(sample_bilinear(s1.x, s1.y, 1u), false, fade);

        var out_c = c0 * w_high_eff + c1 * (1.0 - w_high_eff);
        if (w_low_eff > 0.005 && w_low_eff < 0.995) {
            let bs = params.seam_gain.w;
            let l0 = apply_gain(sample_lowpass(s0.x, s0.y, 0u, bs), true, fade);
            let l1 = apply_gain(sample_lowpass(s1.x, s1.y, 1u, bs), false, fade);
            let h0 = c0 - l0;
            let h1 = c1 - l1;
            let low = l0 * w_low_eff + l1 * (1.0 - w_low_eff);
            let high = h0 * w_high_eff + h1 * (1.0 - w_high_eff);
            out_c = low + high;
        }
        let rounded = round(out_c);
        r = u32(clamp(rounded.x, 0.0, 255.0));
        g = u32(clamp(rounded.y, 0.0, 255.0));
        b = u32(clamp(rounded.z, 0.0, 255.0));
    } else if (s0.w > 0.0) {
        let out_c = round(sample_bilinear(s0.x, s0.y, 0u));
        r = u32(clamp(out_c.x, 0.0, 255.0));
        g = u32(clamp(out_c.y, 0.0, 255.0));
        b = u32(clamp(out_c.z, 0.0, 255.0));
    } else if (s1.w > 0.0) {
        let out_c = round(sample_bilinear(s1.x, s1.y, 1u));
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
    uploaded_token: Option<(u64, bool)>,
}

impl WgpuRenderer {
    pub fn new() -> Result<Self> {
        // On Windows, prefer DirectX 12 over Vulkan so wgpu does not load Vulkan ICDs
        // (amdvlk64 / Steam layers) into a process that already holds an active OpenGL
        // (glow / atio6axx.dll) context on hybrid AMD+NVIDIA laptops.
        let backends = if cfg!(target_os = "macos") {
            wgpu::Backends::METAL
        } else if cfg!(target_os = "windows") {
            wgpu::Backends::DX12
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

        let adapter_limits = adapter.limits();
        let mut limits = wgpu::Limits::default();
        limits.max_storage_buffer_binding_size = adapter_limits
            .max_storage_buffer_binding_size
            .min(512 * 1024 * 1024);
        limits.max_buffer_size = adapter_limits.max_buffer_size.min(512 * 1024 * 1024);

        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("ReverseDJI-wgpu"),
                required_features: wgpu::Features::empty(),
                required_limits: limits,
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

        let zero_params: GpuParams = bytemuck::Zeroable::zeroed();
        let params_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("osv_params"),
            contents: bytemuck::bytes_of(&zero_params),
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
        frame: &VideoFrame,
        frame_token: u64,
        params: &GpuParams,
    ) -> Result<Vec<u8>> {
        let src_bytes = match frame {
            VideoFrame::Rgb24(img) => u64::from(img.width()) * u64::from(img.height()) * 4,
            VideoFrame::Nv12(nv12) => ((nv12.as_bytes().len() as u64 + 3) / 4) * 4,
        };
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

        if self.uploaded_token != Some((frame_token, frame.is_nv12())) {
            let src = &self.src_buf.as_ref().unwrap().1;
            match frame {
                VideoFrame::Rgb24(img) => {
                    let packed = rgb_to_packed_u32(img);
                    self.queue.write_buffer(src, 0, bytemuck::cast_slice(&packed));
                }
                VideoFrame::Nv12(nv12) => {
                    let bytes = nv12.as_bytes();
                    if bytes.len() % 4 == 0 {
                        self.queue.write_buffer(src, 0, bytes);
                    } else {
                        let padded_len = (bytes.len() + 3) & !3;
                        let mut padded = Vec::with_capacity(padded_len);
                        padded.extend_from_slice(bytes);
                        padded.resize(padded_len, 0);
                        self.queue.write_buffer(src, 0, &padded);
                    }
                }
            }
            self.uploaded_token = Some((frame_token, frame.is_nv12()));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wgpu_renderer_uses_dx12_on_windows() {
        let renderer = WgpuRenderer::new().expect("WgpuRenderer::new() debe inicializar en Windows DX12");
        let name = renderer.adapter_name();
        #[cfg(target_os = "windows")]
        assert!(
            name.contains("Dx12"),
            "En Windows wgpu debe usar DX12 para no colisionar con OpenGL (atio6axx.dll), obtenido: {name}"
        );
    }
}
