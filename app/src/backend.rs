pub mod cuda;
pub mod wgpu_gpu;

use image::RgbImage;

use crate::{
    motion::Rotation,
    osv::Clip,
    projection::{Camera, GpuParams, StitchOptions, ViewMap, compute_seam_gain},
};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ComputeBackend {
    #[default]
    Auto,
    Cuda,
    Wgpu,
    Cpu,
}

impl ComputeBackend {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Cuda, Self::Wgpu, Self::Cpu];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automático (CUDA -> wgpu -> CPU)",
            Self::Cuda => "CUDA (NVIDIA)",
            Self::Wgpu => "GPU Portátil (wgpu)",
            Self::Cpu => "CPU (Rayon)",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActiveBackendKind {
    Cuda,
    Wgpu,
    Cpu,
}

pub struct BackendEngine {
    requested: ComputeBackend,
    cuda: Option<Result<cuda::CudaRenderer, String>>,
    wgpu: Option<Result<wgpu_gpu::WgpuRenderer, String>>,
    active_kind: ActiveBackendKind,
    active_label: String,
    seam_cache: Option<((u64, StitchOptions), [f32; 4])>,
    cpu_cache: Option<(CpuViewKey, ViewMap)>,
}

#[derive(Clone, Copy, PartialEq)]
struct CpuViewKey {
    camera: Camera,
    rotation: Rotation,
    options: StitchOptions,
    seam_token: u64,
    size: [usize; 2],
}

impl BackendEngine {
    pub fn new(requested: ComputeBackend) -> Self {
        let mut engine = Self {
            requested,
            cuda: None,
            wgpu: None,
            active_kind: ActiveBackendKind::Cpu,
            active_label: "CPU (Rayon)".to_owned(),
            seam_cache: None,
            cpu_cache: None,
        };
        engine.select(requested);
        engine
    }

    pub fn requested(&self) -> ComputeBackend {
        self.requested
    }

    pub fn active_kind(&self) -> ActiveBackendKind {
        self.active_kind
    }

    pub fn status_label(&self) -> &str {
        &self.active_label
    }

    pub fn select(&mut self, requested: ComputeBackend) {
        self.requested = requested;
        match requested {
            ComputeBackend::Cpu => {
                self.active_kind = ActiveBackendKind::Cpu;
                self.active_label = "CPU (Rayon)".to_owned();
            }
            ComputeBackend::Wgpu => {
                if let Some(name) = self.ensure_wgpu() {
                    self.active_kind = ActiveBackendKind::Wgpu;
                    self.active_label = format!("wgpu · {name}");
                } else {
                    self.active_kind = ActiveBackendKind::Cpu;
                    let err = self.wgpu_error().unwrap_or("no disponible");
                    self.active_label = format!("CPU (fallback: wgpu {err})");
                }
            }
            ComputeBackend::Cuda => {
                if let Some(name) = self.ensure_cuda() {
                    self.active_kind = ActiveBackendKind::Cuda;
                    self.active_label = format!("CUDA · {name}");
                } else {
                    self.active_kind = ActiveBackendKind::Cpu;
                    let err = self.cuda_error().unwrap_or("no disponible");
                    self.active_label = format!("CPU (fallback: CUDA {err})");
                }
            }
            ComputeBackend::Auto => {
                if let Some(name) = self.ensure_cuda() {
                    self.active_kind = ActiveBackendKind::Cuda;
                    self.active_label = format!("CUDA · {name}");
                } else if let Some(name) = self.ensure_wgpu() {
                    self.active_kind = ActiveBackendKind::Wgpu;
                    self.active_label = format!("wgpu · {name}");
                } else {
                    self.active_kind = ActiveBackendKind::Cpu;
                    self.active_label = "CPU (Rayon)".to_owned();
                }
            }
        }
    }

    fn ensure_cuda(&mut self) -> Option<String> {
        if self.cuda.is_none() {
            self.cuda = Some(cuda::CudaRenderer::new().map_err(|e| format!("{e:#}")));
        }
        self.cuda
            .as_ref()
            .and_then(|res| res.as_ref().ok().map(|r| r.device_name().to_owned()))
    }

    pub(crate) fn cuda_error(&self) -> Option<&str> {
        self.cuda
            .as_ref()
            .and_then(|res| res.as_ref().err().map(String::as_str))
    }

    fn ensure_wgpu(&mut self) -> Option<String> {
        if self.wgpu.is_none() {
            self.wgpu = Some(wgpu_gpu::WgpuRenderer::new().map_err(|e| format!("{e:#}")));
        }
        self.wgpu
            .as_ref()
            .and_then(|res| res.as_ref().ok().map(|r| r.adapter_name().to_owned()))
    }

    fn wgpu_error(&self) -> Option<&str> {
        self.wgpu
            .as_ref()
            .and_then(|res| res.as_ref().err().map(String::as_str))
    }

    fn seam_gain(&mut self, clip: &Clip, frame_token: u64, options: StitchOptions) -> [f32; 4] {
        if !options.use_seam_align {
            return [1.0, 1.0, 1.0, 0.0];
        }
        if let Some((key, gain)) = self.seam_cache {
            if key == (frame_token, options) {
                return gain;
            }
        }
        let gain = compute_seam_gain(clip, options);
        self.seam_cache = Some(((frame_token, options), gain));
        gain
    }

    /// Render a dual-fisheye frame to packed RGBA8 `[width * height * 4]`.
    /// `frame_token` identifies the source pixels so GPU backends skip re-uploading unchanged frames.
    pub fn render_rgba(
        &mut self,
        clip: &Clip,
        frame_token: u64,
        camera: Camera,
        rotation: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
    ) -> Vec<u8> {
        // Guarantee lens dimensions match the decoded frame dimensions even across async quality switches.
        let frame_dims = ((clip.frame.width() / 2).max(1), clip.frame.height().max(1));
        let resized_storage: Option<Clip> = (clip.lenses[0].dimensions != frame_dims).then(|| {
            let mut lenses = clip.lenses;
            for lens in &mut lenses {
                lens.resize(frame_dims);
            }
            Clip {
                lenses,
                frame: clip.frame.clone(),
            }
        });
        let clip = resized_storage.as_ref().unwrap_or(clip);

        let seam_gain = self.seam_gain(clip, frame_token, options);
        let params = GpuParams::build_with_seam(
            &clip.lenses,
            camera,
            rotation,
            options,
            seam_gain,
            width,
            height,
            clip.frame.is_nv12(),
        );
        match self.active_kind {
            ActiveBackendKind::Cuda => {
                if let Some(Ok(cuda)) = &mut self.cuda {
                    if let Ok(rgba) = cuda.render_rgba(&clip.frame, frame_token, &params) {
                        return rgba;
                    }
                }
            }
            ActiveBackendKind::Wgpu => {
                if let Some(Ok(wgpu)) = &mut self.wgpu {
                    if let Ok(rgba) = wgpu.render_rgba(&clip.frame, frame_token, &params) {
                        return rgba;
                    }
                }
            }
            ActiveBackendKind::Cpu => {}
        }
        self.render_cpu_rgba(
            clip,
            frame_token,
            camera,
            rotation,
            options,
            seam_gain,
            width,
            height,
        )
    }

    /// Render a dual-fisheye frame to packed RGB24 `[width * height * 3]` (used by FFmpeg exporter).
    pub fn render_rgb(
        &mut self,
        clip: &Clip,
        frame_token: u64,
        camera: Camera,
        rotation: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
    ) -> Vec<u8> {
        let rgba = self.render_rgba(clip, frame_token, camera, rotation, options, width, height);
        rgba_to_rgb(&rgba)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_cpu_rgba(
        &mut self,
        clip: &Clip,
        frame_token: u64,
        camera: Camera,
        rotation: Rotation,
        options: StitchOptions,
        seam_gain: [f32; 4],
        width: usize,
        height: usize,
    ) -> Vec<u8> {
        let seam_token = if options.use_seam_align {
            frame_token
        } else {
            0
        };
        let key = CpuViewKey {
            camera,
            rotation,
            options,
            seam_token,
            size: [width, height],
        };
        if self.cpu_cache.as_ref().is_none_or(|(k, _)| *k != key) {
            self.cpu_cache = Some((
                key,
                ViewMap::oriented_with_seam(clip, camera, rotation, options, seam_gain, width, height),
            ));
        }
        self.cpu_cache.as_ref().unwrap().1.render_rgba(clip)
    }
}

pub fn rgb_to_packed_u32(frame: &RgbImage) -> Vec<u32> {
    frame
        .as_raw()
        .chunks_exact(3)
        .map(|px| {
            u32::from(px[0]) | (u32::from(px[1]) << 8) | (u32::from(px[2]) << 16) | 0xFF00_0000
        })
        .collect()
}

pub fn rgba_to_rgb(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.extend_from_slice(&px[..3]);
    }
    rgb
}

/// Computes even overlay pixel dimensions (`>= 16` when `dst` allows) for a normalized layer scale (`0.15..=1.0`).
pub fn overlay_dimensions(dst_w: usize, dst_h: usize, scale: f32) -> (usize, usize) {
    let s = scale.clamp(0.15, 1.0);
    if s >= 0.995 {
        return (dst_w.max(2), dst_h.max(2));
    }
    let min_w = dst_w.min(16);
    let min_h = dst_h.min(16);
    let w = (((dst_w as f32 * s).round() as usize) & !1).clamp(min_w, dst_w.max(2));
    let h = (((dst_h as f32 * s).round() as usize) & !1).clamp(min_h, dst_h.max(2));
    (w.max(2), h.max(2))
}

/// Alpha-composites `src` (`src_w x src_h`) onto `dst` (`dst_w x dst_h`) for RGB (`3`) or RGBA (`4`) buffers.
#[allow(clippy::too_many_arguments)]
pub fn composite_layer_over(
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
    src: &[u8],
    src_w: usize,
    src_h: usize,
    pos_x: f32,
    pos_y: f32,
    opacity: f32,
    channels: usize,
) {
    if (channels != 3 && channels != 4)
        || dst_w == 0
        || dst_h == 0
        || src_w == 0
        || src_h == 0
        || dst.len() < dst_w * dst_h * channels
        || src.len() < src_w * src_h * channels
    {
        return;
    }
    let alpha = (opacity.clamp(0.0, 1.0) * 256.0).round() as u16;
    if alpha == 0 {
        return;
    }
    if src_w == dst_w && src_h == dst_h && pos_x.abs() < 1e-4 && pos_y.abs() < 1e-4 {
        if alpha >= 256 {
            dst[..dst_w * dst_h * channels].copy_from_slice(&src[..dst_w * dst_h * channels]);
            return;
        }
        let inv = 256 - alpha;
        for (d, s) in dst.chunks_exact_mut(channels).zip(src.chunks_exact(channels)) {
            for c in 0..3 {
                d[c] = ((u16::from(d[c]) * inv + u16::from(s[c]) * alpha + 128) >> 8) as u8;
            }
            if channels == 4 {
                d[3] = 255;
            }
        }
        return;
    }

    let cx = dst_w as f32 * 0.5 + pos_x.clamp(-1.0, 1.0) * (dst_w as f32 - src_w as f32) * 0.5;
    let cy = dst_h as f32 * 0.5 + pos_y.clamp(-1.0, 1.0) * (dst_h as f32 - src_h as f32) * 0.5;
    let x0 = (cx - src_w as f32 * 0.5).round() as isize;
    let y0 = (cy - src_h as f32 * 0.5).round() as isize;

    let dst_x_start = x0.max(0) as usize;
    let dst_y_start = y0.max(0) as usize;
    let dst_x_end = (x0 + src_w as isize).min(dst_w as isize).max(0) as usize;
    let dst_y_end = (y0 + src_h as isize).min(dst_h as isize).max(0) as usize;
    if dst_x_start >= dst_x_end || dst_y_start >= dst_y_end {
        return;
    }
    let copy_w = dst_x_end - dst_x_start;
    let src_x_start = (dst_x_start as isize - x0) as usize;
    let inv = 256 - alpha;
    for dy in dst_y_start..dst_y_end {
        let sy = (dy as isize - y0) as usize;
        let d_off = (dy * dst_w + dst_x_start) * channels;
        let s_off = (sy * src_w + src_x_start) * channels;
        if alpha >= 256 {
            dst[d_off..d_off + copy_w * channels]
                .copy_from_slice(&src[s_off..s_off + copy_w * channels]);
        } else {
            let d_row = &mut dst[d_off..d_off + copy_w * channels];
            let s_row = &src[s_off..s_off + copy_w * channels];
            for (d, s) in d_row.chunks_exact_mut(channels).zip(s_row.chunks_exact(channels)) {
                for c in 0..3 {
                    d[c] = ((u16::from(d[c]) * inv + u16::from(s[c]) * alpha + 128) >> 8) as u8;
                }
                if channels == 4 {
                    d[3] = 255;
                }
            }
        }
    }
}

pub struct BenchmarkRow {
    pub backend: ComputeBackend,
    pub device: String,
    pub camera_ms: f64,
    pub upload_ms: f64,
}

/// Benchmarks CPU, wgpu, and CUDA backends on a real clip:
/// - `camera_ms`: rotating camera while keeping the same source frame (`frame_token` fixed)
/// - `upload_ms`: simulating playback where every frame uploads new source pixels
pub fn benchmark_clip(
    clip: &Clip,
    stitch: StitchOptions,
    size: [usize; 2],
    iterations: usize,
) -> Vec<BenchmarkRow> {
    let mut rows = Vec::new();
    let count = iterations.max(1);
    for mode in [ComputeBackend::Cpu, ComputeBackend::Wgpu, ComputeBackend::Cuda] {
        let mut engine = BackendEngine::new(mode);
        let available = match mode {
            ComputeBackend::Cpu => true,
            ComputeBackend::Wgpu => engine.active_kind() == ActiveBackendKind::Wgpu,
            ComputeBackend::Cuda => engine.active_kind() == ActiveBackendKind::Cuda,
            ComputeBackend::Auto => true,
        };
        if !available {
            rows.push(BenchmarkRow {
                backend: mode,
                device: engine.status_label().to_owned(),
                camera_ms: f64::NAN,
                upload_ms: f64::NAN,
            });
            continue;
        }

        // Warmup (shader/buffer setup)
        let _ = engine.render_rgba(
            clip,
            1,
            Camera::default(),
            Rotation::IDENTITY,
            stitch,
            size[0],
            size[1],
        );

        let t0 = std::time::Instant::now();
        for i in 0..count {
            let cam = Camera {
                yaw: (i as f32) * 5.0 - 90.0,
                pitch: ((i % 7) as f32 - 3.0) * 4.0,
                ..Camera::default()
            };
            let _ = engine.render_rgba(
                clip,
                1,
                cam,
                Rotation::IDENTITY,
                stitch,
                size[0],
                size[1],
            );
        }
        let camera_ms = t0.elapsed().as_secs_f64() * 1000.0 / count as f64;

        let t1 = std::time::Instant::now();
        for i in 0..count {
            let cam = Camera {
                yaw: (i as f32) * 2.0,
                ..Camera::default()
            };
            let _ = engine.render_rgba(
                clip,
                100 + i as u64,
                cam,
                Rotation::IDENTITY,
                stitch,
                size[0],
                size[1],
            );
        }
        let upload_ms = t1.elapsed().as_secs_f64() * 1000.0 / count as f64;

        rows.push(BenchmarkRow {
            backend: mode,
            device: engine.status_label().to_owned(),
            camera_ms,
            upload_ms,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composites_opacity_and_pip_placement_in_rgb_and_rgba() {
        let mut base = vec![0_u8; 40 * 20 * 4];
        for px in base.chunks_exact_mut(4) {
            px.copy_from_slice(&[20, 40, 60, 255]);
        }
        let (ov_w, ov_h) = overlay_dimensions(40, 20, 0.5);
        assert_eq!((ov_w, ov_h), (20, 16));
        let mut ov = vec![0_u8; ov_w * ov_h * 4];
        for px in ov.chunks_exact_mut(4) {
            px.copy_from_slice(&[220, 40, 160, 255]);
        }
        composite_layer_over(&mut base, 40, 20, &ov, ov_w, ov_h, 1.0, -1.0, 0.5, 4);

        // Top-left (outside top-right PiP) remains base color
        assert_eq!(&base[0..4], &[20, 40, 60, 255]);
        // Top-right corner inside PiP blends 50%
        let top_right = (0 * 40 + 39) * 4;
        assert!((i16::from(base[top_right]) - 120).abs() <= 1);
        assert!((i16::from(base[top_right + 2]) - 110).abs() <= 1);

        // RGB full-frame blend
        let mut base_rgb = vec![100_u8; 4 * 4 * 3];
        let ov_rgb = vec![200_u8; 4 * 4 * 3];
        composite_layer_over(&mut base_rgb, 4, 4, &ov_rgb, 4, 4, 0.0, 0.0, 0.5, 3);
        assert!((i16::from(base_rgb[0]) - 150).abs() <= 1);
    }
}
