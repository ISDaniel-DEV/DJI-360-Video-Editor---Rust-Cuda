//! Shared wgpu grading path after CUDA or wgpu projection. Keep the CPU reference
//! for unsupported devices, oversize allocations and explicit CPU mode.
use super::{
    ActiveBackendKind, BackendEngine, Channel, ColorCurves, HSL_BAND_CENTERS, ImageAdjustments,
    apply_image_adjustments, wheel_xy_to_chroma,
};
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;
use wgpu::{Buffer, BufferUsages as Usage, Device, Queue, util::DeviceExt};

fn flag(b: bool) -> f32 {
    if b { 1. } else { 0. }
}

fn parameters(w: usize, h: usize, a: &ImageAdjustments) -> Vec<f32> {
    let mut p = vec![0.; 1120];
    let mask = a.mask;
    let (sin, cos) = mask.rotation.to_radians().sin_cos();
    let wb = a.temperature.abs() + a.tint.abs() > 0.;
    let gains = [
        (a.temperature * 0.28 + a.tint * 0.14).exp(),
        (-a.tint * 0.24).exp(),
        (-a.temperature * 0.38 + a.tint * 0.14).exp(),
    ];
    let norm = 0.35 * gains[0] + 0.55 * gains[1] + 0.1 * gains[2];
    let hsl = !a.hsl_is_identity();
    let wheels = !a.wheels.is_identity();
    let tone = [a.blacks, a.whites, a.shadows, a.highlights, a.contrast]
        .iter()
        .any(|v| v.abs() > 0.);
    let lab = hsl || a.saturation != 0. || a.brightness != 0. || a.vibrance != 0.;
    let roll = tone || lab || wheels || wb || a.exposure != 0. || a.dlog_m_recovery;
    p[..19].copy_from_slice(&[
        w as f32,
        h as f32,
        a.exposure,
        a.blacks,
        a.whites,
        a.shadows,
        a.highlights,
        1. + a.contrast * if a.contrast >= 0. { 1.15 } else { 0.72 },
        a.brightness,
        a.saturation,
        a.vibrance,
        flag(roll),
        flag(!a.curves.is_identity()),
        flag(a.dlog_m_recovery),
        a.denoise,
        a.light_balance,
        a.texture,
        a.clarity,
        a.sharpness,
    ]);
    p[20..29].copy_from_slice(&[
        if mask.is_color_mask() {
            mask.shape.to_id() as f32
        } else {
            0.
        },
        mask.center_x,
        mask.center_y,
        mask.width,
        mask.height,
        cos,
        sin,
        mask.feather,
        flag(mask.invert),
    ]);
    p[30..38].copy_from_slice(&[
        flag(wb),
        gains[0] / norm,
        gains[1] / norm,
        gains[2] / norm,
        flag(tone),
        flag(lab),
        flag(hsl),
        flag(wheels),
    ]);
    for (i, (wheel, sat, luma)) in [
        (a.wheels.shadows, 0.30, 0.25),
        (a.wheels.midtones, 0.28, 0.22),
        (a.wheels.highlights, 0.34, 0.28),
    ]
    .into_iter()
    .enumerate()
    {
        p[38 + 3 * i..41 + 3 * i].copy_from_slice(
            &wheel_xy_to_chroma(wheel.x, wheel.y).map(|v| v * sat + wheel.luma * luma),
        );
    }
    for (i, b) in a.hsl.iter().enumerate() {
        p[48 + 4 * i..52 + 4 * i].copy_from_slice(&[
            HSL_BAND_CENTERS[i],
            b.hue,
            b.saturation,
            b.luminance,
        ]);
    }
    if !a.curves.is_identity() {
        for (i, points) in [
            &a.curves.luma,
            &a.curves.red,
            &a.curves.green,
            &a.curves.blue,
        ]
        .into_iter()
        .enumerate()
        {
            p[96 + 256 * i..352 + 256 * i].copy_from_slice(&ColorCurves::build_lut(points));
        }
    }
    if let Some(lut) = a
        .lut_path
        .as_deref()
        .filter(|_| a.lut_intensity > 0.)
        .and_then(crate::lut3d::load_cached_lut)
    {
        p[80] = lut.size as f32;
        p[81..84].copy_from_slice(&lut.domain_min);
        p[84..87].copy_from_slice(&lut.domain_max);
        p[87] = a.lut_intensity;
        p.extend_from_slice(lut.data.as_flattened());
    }
    p
}

// Each dispatch reads the previous pass only. Filter stages keep the full
// resolution color input untouched while computing guided local means.
fn stages(w: usize, h: usize, a: &ImageAdjustments) -> Vec<[u32; 4]> {
    let mut steps = vec![[1, 1, 0, 0]];
    let dim = w.max(h) as u32;
    if w.min(h) >= 4 {
        for (kind, enabled, ds, radius) in [
            (1, a.light_balance > 0., (dim / 140).clamp(1, 12), 0),
            (2, a.texture != 0., 1, (dim / 360).clamp(2, 5)),
            (3, a.clarity != 0., if dim > 640 { 2 } else { 1 }, 0),
        ] {
            if !enabled {
                continue;
            }
            let n = dim.div_ceil(ds);
            let r = match kind {
                1 => (n / 22).clamp(1, 8),
                3 => (n / 48).clamp(4, 18),
                _ => radius,
            };
            for stage in 2..=6 {
                steps.push([stage, ds, r, kind]);
            }
            if kind == 1 {
                steps.push([7, ds, 0, 0]);
            }
        }
        if a.texture != 0. || a.clarity != 0. {
            steps.push([8, if dim > 640 { 2 } else { 1 }, 0, 0]);
        }
    }
    if a.sharpness > 0. {
        steps.push([9, 1, 0, 0]);
    }
    steps
}
pub(super) struct Grader {
    pipeline: wgpu::ComputePipeline,
    buffers: Vec<Buffer>,
    capacity: u64,
    scratch: u64,
}
impl Grader {
    pub(super) fn new(device: &Device) -> Result<Self> {
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Color"),
            source: wgpu::ShaderSource::Wgsl(include_str!("grading.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Color"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        if let Some(e) = pollster::block_on(device.pop_error_scope()) {
            anyhow::bail!("{e}");
        }
        Ok(Self {
            pipeline,
            buffers: vec![],
            capacity: 0,
            scratch: 0,
        })
    }

    fn ensure_buffers(&mut self, device: &Device, bytes: u64, scratch: u64) -> Result<()> {
        ensure!(
            bytes <= device.limits().max_storage_buffer_binding_size as u64,
            "Frame too large"
        );
        if bytes > self.capacity || scratch > self.scratch {
            self.buffers.clear();
            self.capacity = 0;
            self.scratch = 0;
            device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let color = Usage::STORAGE | Usage::COPY_SRC | Usage::COPY_DST;
            for (size, usage) in [
                (bytes, color),
                (bytes, color),
                (scratch, Usage::STORAGE),
                (scratch, Usage::STORAGE),
                (scratch / 2, Usage::STORAGE),
                (bytes, Usage::COPY_DST | Usage::MAP_READ),
            ] {
                self.buffers
                    .push(device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("Color plane"),
                        size,
                        usage,
                        mapped_at_creation: false,
                    }));
            }
            if let Some(e) = pollster::block_on(device.pop_error_scope()) {
                self.buffers.clear();
                anyhow::bail!("GPU grading allocation: {e}");
            }
            self.capacity = bytes;
            self.scratch = scratch;
        }
        Ok(())
    }

    fn finish_passes<T: Channel>(
        &self,
        device: &Device,
        queue: &Queue,
        mut encoder: wgpu::CommandEncoder,
        steps: Vec<[u32; 4]>,
        bytes: u64,
        buf: &mut [T],
        w: usize,
        h: usize,
        ch: usize,
        a: &ImageAdjustments,
    ) -> Result<()> {
        let b = &self.buffers;
        let init = |contents: &[u8], usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("Grade parameters"),
                contents,
                usage,
            })
        };
        let params = init(bytemuck::cast_slice(&parameters(w, h, a)), Usage::STORAGE);
        let layout = self.pipeline.get_bind_group_layout(0);
        let mut current = 0;
        for step in steps {
            let op = init(bytemuck::bytes_of(&step), Usage::UNIFORM);
            let resources = [
                &b[current],
                &b[current ^ 1],
                &params,
                &b[2],
                &b[3],
                &b[4],
                &op,
            ];
            let entries: Vec<_> = resources
                .iter()
                .enumerate()
                .map(|(i, r)| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: r.as_entire_binding(),
                })
                .collect();
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Color"),
                layout: &layout,
                entries: &entries,
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            let filter = (2..=6).contains(&step[0]);
            let tile = 16 * if filter { step[1] } else { 1 };
            pass.dispatch_workgroups((w as u32).div_ceil(tile), (h as u32).div_ceil(tile), 1);
            if !filter {
                current ^= 1;
            }
        }
        encoder.copy_buffer_to_buffer(&b[current], 0, &b[5], 0, bytes);
        queue.submit(Some(encoder.finish()));
        let slice = b[5].slice(..bytes);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::Maintain::Wait);
        rx.recv().context("Color readback")??;
        let data = slice.get_mapped_range();
        let pixels: &[[u16; 4]] = bytemuck::cast_slice(&data);
        buf.par_chunks_exact_mut(ch)
            .zip(pixels.par_iter())
            .enumerate()
            .for_each(|(index, (px, v))| {
                for i in 0..3 {
                    px[i] = T::encode(
                        v[i] as f32 / 257.
                            + T::DITHER * super::tpdf_dither(index % w, index / w, i as u32),
                    );
                }
            });
        drop(data);
        b[5].unmap();
        Ok(())
    }

    fn run<T: Channel>(
        &mut self,
        device: &Device,
        queue: &Queue,
        buf: &mut [T],
        w: usize,
        h: usize,
        ch: usize,
        a: &ImageAdjustments,
    ) -> Result<()> {
        let bytes = (w * h * 8) as u64;
        let steps = stages(w, h, a);
        let scratch = if steps.iter().any(|s| s[0] == 2) {
            bytes
        } else {
            8
        };
        self.ensure_buffers(device, bytes, scratch)?;
        let packed: Vec<[u16; 4]> = buf
            .par_chunks_exact(ch)
            .map(|px| {
                let [r, g, b] = [0, 1, 2].map(|i| (px[i].value() * 257.).round() as u16);
                [r, g, b, u16::MAX]
            })
            .collect();
        queue.write_buffer(&self.buffers[0], 0, bytemuck::cast_slice(&packed));
        drop(packed);
        let encoder = device.create_command_encoder(&Default::default());
        self.finish_passes(device, queue, encoder, steps, bytes, buf, w, h, ch, a)
    }

    /// Runs dual-fisheye projection AND color grading in a single VRAM GPU submission
    /// with zero intermediate CPU readback or re-upload (16-bit unorm directly in VRAM).
    pub(super) fn run_fused<T: Channel>(
        &mut self,
        renderer: &mut super::wgpu_gpu::WgpuRenderer,
        frame: &crate::osv::VideoFrame,
        frame_token: u64,
        params: &crate::projection::GpuParams,
        buf: &mut [T],
        w: usize,
        h: usize,
        ch: usize,
        a: &ImageAdjustments,
    ) -> Result<()> {
        let bytes = (w * h * 8) as u64;
        let steps = stages(w, h, a);
        let scratch = if steps.iter().any(|s| s[0] == 2) {
            bytes
        } else {
            8
        };
        self.ensure_buffers(&renderer.device, bytes, scratch)?;
        let mut wide16_params = *params;
        wide16_params.basis_up[3] = 1.0;
        let mut encoder = renderer.device.create_command_encoder(&Default::default());
        renderer.encode_into_buffer(
            &mut encoder,
            frame,
            frame_token,
            &wide16_params,
            &self.buffers[0],
        );
        self.finish_passes(
            &renderer.device,
            &renderer.queue,
            encoder,
            steps,
            bytes,
            buf,
            w,
            h,
            ch,
            a,
        )
    }
}
impl BackendEngine {
    pub fn grade<T: Channel>(
        &mut self,
        buf: &mut [T],
        w: usize,
        h: usize,
        ch: usize,
        a: &ImageAdjustments,
    ) {
        if a.color_grading_is_identity() {
            return;
        }
        if self.active_kind != ActiveBackendKind::Cpu
            && w * h >= 4096
            && buf.len() == w * h * ch
            && (3..=4).contains(&ch)
        {
            match self.gpu_grade(buf, w, h, ch, a) {
                Ok(()) => return,
                Err(err) => {
                    if !self.active_label.ends_with(" · color CPU") {
                        eprintln!("GPU color fallback: {err:#}");
                        self.active_label.push_str(" · color CPU");
                    }
                }
            }
        }
        apply_image_adjustments(buf, w, h, ch, a);
    }
    fn gpu_grade<T: Channel>(
        &mut self,
        buf: &mut [T],
        w: usize,
        h: usize,
        ch: usize,
        a: &ImageAdjustments,
    ) -> Result<()> {
        if self.wgpu.is_none() {
            self.ensure_wgpu();
        }
        let renderer = self
            .wgpu
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .context("wgpu unavailable")?;
        let device = &renderer.device;
        let grader = self
            .grader
            .get_or_insert_with(|| Grader::new(device).map_err(|e| e.to_string()));
        let g = grader.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
        g.run(device, &renderer.queue, buf, w, h, ch, &a.clamped())
    }

    pub(super) fn gpu_project_and_grade<T: Channel>(
        &mut self,
        frame: &crate::osv::VideoFrame,
        frame_token: u64,
        params: &crate::projection::GpuParams,
        buf: &mut [T],
        w: usize,
        h: usize,
        ch: usize,
        a: &ImageAdjustments,
    ) -> Result<()> {
        if self.wgpu.is_none() {
            self.ensure_wgpu();
        }
        let renderer = self
            .wgpu
            .as_mut()
            .and_then(|r| r.as_mut().ok())
            .context("wgpu unavailable")?;
        let grader = self
            .grader
            .get_or_insert_with(|| Grader::new(&renderer.device).map_err(|e| e.to_string()));
        let g = grader.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
        g.run_fused(renderer, frame, frame_token, params, buf, w, h, ch, &a.clamped())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{backend::ComputeBackend, timeline::MaskShape};
    #[test]
    #[ignore = "GPU benchmark, 3840x2160"]
    fn grade_4k() -> Result<()> {
        let mut engine = BackendEngine::new(ComputeBackend::Auto);
        let (w, h) = (3840, 2160);
        let a = ImageAdjustments {
            exposure: 0.3,
            brightness: 0.2,
            contrast: 0.1,
            temperature: 0.1,
            vibrance: 0.4,
            sharpness: 0.15,
            denoise: 0.25,
            light_balance: 0.4,
            clarity: 0.2,
            texture: 0.3,
            ..Default::default()
        };
        let mut cpu: Vec<u16> = (0..w * h)
            .flat_map(|x| [(x % w * 17) as u16, (x / w * 30) as u16, (x * 31) as u16])
            .collect();
        let mut gpu = cpu.clone();
        engine.gpu_grade(&mut gpu, w, h, 3, &a)?;
        gpu.copy_from_slice(&cpu);
        let start = std::time::Instant::now();
        engine.gpu_grade(&mut gpu, w, h, 3, &a)?;
        let gpu_time = start.elapsed();
        let start = std::time::Instant::now();
        apply_image_adjustments(&mut cpu, w, h, 3, &a);
        let cpu_time = start.elapsed();
        let max = cpu
            .iter()
            .zip(gpu)
            .map(|(x, y)| x.abs_diff(y))
            .max()
            .unwrap();
        eprintln!("3840x2160 CPU {cpu_time:?} GPU {gpu_time:?} max delta {max}");
        assert!(max < 257);
        Ok(())
    }

    #[test]
    fn gpu_color_matches_cpu() -> Result<()> {
        let mut engine = BackendEngine::new(ComputeBackend::Wgpu);
        if engine.active_kind() == ActiveBackendKind::Cpu {
            eprintln!("wgpu unavailable");
            return Ok(());
        }
        let (w, h) = (131, 83);
        let mut a = ImageAdjustments {
            exposure: 0.25,
            temperature: 0.2,
            tint: -0.14,
            brightness: 0.3,
            contrast: -0.3,
            saturation: 0.3,
            vibrance: 0.4,
            highlights: -0.3,
            shadows: 0.12,
            whites: -0.1,
            blacks: 0.1,
            ..Default::default()
        };
        a.hsl[2].hue = 0.4;
        a.hsl[4].saturation = -0.3;
        a.wheels.midtones.x = 0.3;
        a.curves.luma = vec![[0., 0.], [0.5, 0.6], [1., 1.]];
        let mut b = ImageAdjustments {
            clarity: 0.45,
            texture: -0.35,
            light_balance: 0.46,
            sharpness: 0.4,
            denoise: 0.57,
            ..Default::default()
        };
        b.mask.shape = MaskShape::Circle;
        let mut c = a.clone();
        c.dlog_m_recovery = true;
        let mut cases = vec![a, b, c];
        let mut full = cases[1].clone();
        full.mask = Default::default();
        cases.push(full);
        if let Some(path) = crate::lut3d::osmo_profile() {
            eprintln!("Testing installed DJI LUT {}", path.display());
            cases.push(ImageAdjustments {
                lut_path: Some(path.to_owned()),
                ..Default::default()
            });
        }
        for (i, adj) in cases.iter().enumerate() {
            let (w, h) = if i == 3 { (961, 541) } else { (w, h) };
            let mut cpu: Vec<u16> = (0..w * h)
                .flat_map(|x| [(x % w * 501) as u16, (x / w * 799) as u16, (x * 431) as u16])
                .collect();
            let mut gpu = cpu.clone();
            apply_image_adjustments(&mut cpu, w, h, 3, adj);
            engine.gpu_grade(&mut gpu, w, h, 3, adj)?;
            let diff = cpu
                .iter()
                .zip(gpu)
                .map(|(x, y)| x.abs_diff(y))
                .max()
                .unwrap();
            eprintln!("grade case {i}: delta {diff}");
            assert!(diff < 64);
            let mut preview: Vec<u8> = (0..w * h)
                .flat_map(|x| [(x % 255) as u8, (x % 113) as u8, (x % 97) as u8, 255])
                .collect();
            let mut reference = preview.clone();
            apply_image_adjustments(&mut reference, w, h, 4, adj);
            engine.gpu_grade(&mut preview, w, h, 4, adj)?;
            let error = reference
                .iter()
                .zip(&preview)
                .map(|(x, y)| x.abs_diff(*y))
                .max()
                .unwrap();
            eprintln!("preview case {i}: delta {error}");
            assert!(error <= 4);
        }
        Ok(())
    }
}
