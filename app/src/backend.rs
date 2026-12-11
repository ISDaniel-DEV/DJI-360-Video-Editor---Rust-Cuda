pub mod cuda;
pub mod wgpu_gpu;

use image::RgbImage;

use crate::{
    motion::Rotation,
    osv::Clip,
    projection::{Camera, GpuParams, StitchOptions, ViewMap},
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
    cpu_cache: Option<(CpuViewKey, ViewMap)>,
}

#[derive(Clone, Copy, PartialEq)]
struct CpuViewKey {
    camera: Camera,
    rotation: Rotation,
    options: StitchOptions,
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

    fn cuda_error(&self) -> Option<&str> {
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
        let params = GpuParams::build(&clip.lenses, camera, rotation, options, width, height);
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
        self.render_cpu_rgba(clip, camera, rotation, options, width, height)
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

    fn render_cpu_rgba(
        &mut self,
        clip: &Clip,
        camera: Camera,
        rotation: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
    ) -> Vec<u8> {
        let key = CpuViewKey {
            camera,
            rotation,
            options,
            size: [width, height],
        };
        if self.cpu_cache.as_ref().is_none_or(|(k, _)| *k != key) {
            self.cpu_cache = Some((
                key,
                ViewMap::oriented_with_options(clip, camera, rotation, options, width, height),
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
