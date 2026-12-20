pub mod cuda;
mod grading;
pub mod wgpu_gpu;

use image::RgbImage;
use rayon::prelude::*;

use crate::{
    motion::Rotation,
    osv::Clip,
    projection::{Camera, GpuParams, StitchOptions, ViewMap, compute_seam_gain},
    timeline::{ColorCurves, ImageAdjustments, ImageMask},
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
            Self::Auto => if cfg!(target_os = "windows") {
                "Automático (wgpu DX12 -> CUDA -> CPU)"
            } else {
                "Automático (CUDA -> wgpu -> CPU)"
            },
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
    grader: Option<Result<grading::Grader,String>>,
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
            grader: None,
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
                // On Windows, prefer unified wgpu (DirectX 12) so projection + color grading share
                // a single GPU device in VRAM without colliding with FFmpeg CUDA contexts (WDDM TDR 141).
                if cfg!(target_os = "windows") {
                    if let Some(name) = self.ensure_wgpu() {
                        self.active_kind = ActiveBackendKind::Wgpu;
                        self.active_label = format!("wgpu · {name}");
                    } else if let Some(name) = self.ensure_cuda() {
                        self.active_kind = ActiveBackendKind::Cuda;
                        self.active_label = format!("CUDA · {name}");
                    } else {
                        self.active_kind = ActiveBackendKind::Cpu;
                        self.active_label = "CPU (Rayon)".to_owned();
                    }
                } else if let Some(name) = self.ensure_cuda() {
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

    /// Render a dual-fisheye frame to packed RGBA8 `[width * height * 4]` AND apply color grading.
    /// On `wgpu`, executes projection + grading in a single VRAM submission with zero intermediate CPU readback.
    #[allow(clippy::too_many_arguments)]
    pub fn render_and_grade_rgba(
        &mut self,
        clip: &Clip,
        frame_token: u64,
        camera: Camera,
        rotation: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
        adjustments: &ImageAdjustments,
    ) -> Vec<u8> {
        if self.active_kind == ActiveBackendKind::Wgpu
            && !adjustments.color_grading_is_identity()
            && width * height >= 4096
        {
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
            let c = resized_storage.as_ref().unwrap_or(clip);
            let seam_gain = self.seam_gain(c, frame_token, options);
            let params = GpuParams::build_with_seam(
                &c.lenses,
                camera,
                rotation,
                options,
                seam_gain,
                width,
                height,
                c.frame.format_code(),
            );
            let mut rgba = vec![255_u8; width * height * 4];
            if self
                .gpu_project_and_grade(&c.frame, frame_token, &params, &mut rgba, width, height, 4, adjustments)
                .is_ok()
            {
                return rgba;
            }
        }
        let mut rgba = self.render_rgba(clip, frame_token, camera, rotation, options, width, height);
        self.grade(&mut rgba, width, height, 4, adjustments);
        rgba
    }

    /// Render a dual-fisheye frame to RGB48 `[width * height * 3]` AND apply color grading.
    /// On `wgpu`, executes projection + grading in a single 16-bit VRAM submission with zero intermediate CPU readback.
    #[allow(clippy::too_many_arguments)]
    pub fn render_and_grade_rgb48(
        &mut self,
        clip: &Clip,
        frame_token: u64,
        camera: Camera,
        rotation: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
        adjustments: &ImageAdjustments,
    ) -> Vec<u16> {
        if self.active_kind == ActiveBackendKind::Wgpu
            && !adjustments.color_grading_is_identity()
            && width * height >= 4096
        {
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
            let c = resized_storage.as_ref().unwrap_or(clip);
            let seam_gain = self.seam_gain(c, frame_token, options);
            let params = GpuParams::build_with_seam(
                &c.lenses,
                camera,
                rotation,
                options,
                seam_gain,
                width,
                height,
                c.frame.format_code(),
            );
            let mut rgb48 = vec![0_u16; width * height * 3];
            if self
                .gpu_project_and_grade(&c.frame, frame_token, &params, &mut rgb48, width, height, 3, adjustments)
                .is_ok()
            {
                return rgb48;
            }
        }
        let mut rgb48 = self.render_rgb48(clip, frame_token, camera, rotation, options, width, height);
        self.grade(&mut rgb48, width, height, 3, adjustments);
        rgb48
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
        self.render_packed(
            clip,
            frame_token,
            camera,
            rotation,
            options,
            width,
            height,
            false,
        )
    }

    pub fn render_rgb48(
        &mut self,
        clip: &Clip,
        frame_token: u64,
        camera: Camera,
        rotation: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
    ) -> Vec<u16> {
        let packed = self.render_packed(
            clip,
            frame_token,
            camera,
            rotation,
            options,
            width,
            height,
            true,
        );
        let mut out = vec![0u16; width * height * 3];
        out.par_chunks_exact_mut(3)
            .zip(packed.par_chunks_exact(4))
            .for_each(|(dst, src)| {
                let code = u32::from_le_bytes(src.try_into().unwrap());
                for (i, c) in dst.iter_mut().enumerate() {
                    let v = (code >> (10 * i)) & 1023;
                    *c = ((v * 65535 + 511) / 1023) as u16;
                }
            });
        out
    }

    fn render_packed(
        &mut self,
        clip: &Clip,
        frame_token: u64,
        camera: Camera,
        rotation: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
        wide: bool,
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
        let mut params = GpuParams::build_with_seam(
            &clip.lenses,
            camera,
            rotation,
            options,
            seam_gain,
            width,
            height,
            clip.frame.format_code(),
        );
        params.basis_right[3] = if wide { 1.0 } else { 0.0 };
        match self.active_kind {
            ActiveBackendKind::Cuda => {
                let cuda_res = match &mut self.cuda {
                    Some(Ok(cuda)) => Some(cuda.render_rgba(&clip.frame, frame_token, &params)),
                    _ => None,
                };
                match cuda_res {
                    Some(Ok(rgba)) => return rgba,
                    Some(Err(err)) => {
                        // Drop the faulted CUDA context (e.g. after Windows WDDM GPU TDR 141)
                        // and seamlessly demote to wgpu (DX12) or CPU instead of re-entering CUDA.
                        let msg = format!("{err:#}");
                        self.cuda = Some(Err(msg));
                        if let Some(name) = self.ensure_wgpu() {
                            self.active_kind = ActiveBackendKind::Wgpu;
                            self.active_label = format!("wgpu · {name} (recuperado de CUDA)");
                            if let Some(Ok(wgpu)) = &mut self.wgpu {
                                if let Ok(rgba) = wgpu.render_rgba(&clip.frame, frame_token, &params) {
                                    return rgba;
                                }
                            }
                        } else {
                            self.active_kind = ActiveBackendKind::Cpu;
                            self.active_label = "CPU (Rayon · recuperado de CUDA)".to_owned();
                        }
                    }
                    None => {}
                }
            }
            ActiveBackendKind::Wgpu => {
                let wgpu_res = match &mut self.wgpu {
                    Some(Ok(wgpu)) => Some(wgpu.render_rgba(&clip.frame, frame_token, &params)),
                    _ => None,
                };
                match wgpu_res {
                    Some(Ok(rgba)) => return rgba,
                    Some(Err(err)) => {
                        self.wgpu = Some(Err(format!("{err:#}")));
                        self.active_kind = ActiveBackendKind::Cpu;
                        self.active_label = "CPU (Rayon · recuperado de wgpu)".to_owned();
                    }
                    None => {}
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
            wide,
            width,
            height,
        )
    }

    /// Render a dual-fisheye frame to packed RGB24 `[width * height * 3]` (used by FFmpeg exporter).
    #[cfg(test)]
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
        wide: bool,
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
                ViewMap::oriented_with_seam(
                    clip, camera, rotation, options, seam_gain, width, height,
                ),
            ));
        }
        self.cpu_cache.as_ref().unwrap().1.render_packed(clip, wide)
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

#[cfg(test)]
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

/// Canonical 8-band HSL centers in degrees (Red, Orange, Yellow, Green, Cyan, Blue, Purple, Magenta).
pub const HSL_BAND_CENTERS: [f32; 8] = [0.0, 30.0, 60.0, 120.0, 180.0, 240.0, 280.0, 320.0];

#[inline]
pub fn hsv_to_rgb(h_deg: f32, s: f32, v: f32) -> [f32; 3] {
    let h = h_deg.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r1 + m, g1 + m, b1 + m]
}

/// Maps a color-wheel offset `(x, y)` in the unit disk (`+y` down) to a zero-mean RGB chroma vector.
#[inline]
pub fn wheel_xy_to_chroma(x: f32, y: f32) -> [f32; 3] {
    let mag = (x * x + y * y).sqrt().min(1.0);
    if mag < 1e-4 {
        return [0.0, 0.0, 0.0];
    }
    let hue_deg = (-y).atan2(x).to_degrees().rem_euclid(360.0);
    let [r, g, b] = hsv_to_rgb(hue_deg, 1.0, 1.0);
    let mean = (r + g + b) * (1.0 / 3.0);
    [(r - mean) * mag, (g - mean) * mag, (b - mean) * mag]
}

#[inline]
fn srgb_to_linear(v: f32) -> f32 {
    let x = v.max(0.0);
    if x <= 0.04045 {
        x * (1.0 / 12.92)
    } else {
        ((x + 0.055) * (1.0 / 1.055)).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(v: f32) -> f32 {
    let x = v.clamp(0.0, 1.0);
    if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// Exact Björn Ottosson OKLab forward transform from linear sRGB (`[0, ∞)`).
#[inline]
fn linear_srgb_to_oklab(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let l = (0.41222147 * r + 0.53633254 * g + 0.05144599 * b)
        .max(0.0)
        .cbrt();
    let m = (0.21190350 * r + 0.68069955 * g + 0.10739696 * b)
        .max(0.0)
        .cbrt();
    let s = (0.08830246 * r + 0.28171884 * g + 0.62997870 * b)
        .max(0.0)
        .cbrt();
    (
        0.21045426 * l + 0.79361779 * m - 0.00407205 * s,
        1.97799850 * l - 2.42859221 * m + 0.45059371 * s,
        0.02590404 * l + 0.78277177 * m - 0.80867577 * s,
    )
}

/// Exact Björn Ottosson OKLab inverse transform to linear sRGB.
#[inline]
fn oklab_to_linear_srgb(l_in: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let l_ = (l_in + 0.39633778 * a + 0.21580376 * b).max(0.0);
    let m_ = (l_in - 0.10556135 * a - 0.06385417 * b).max(0.0);
    let s_ = (l_in - 0.08948418 * a - 1.29148555 * b).max(0.0);
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    (
        (4.07674166 * l - 3.30771159 * m + 0.23096993 * s).max(0.0),
        (-1.26843800 * l + 2.60975740 * m - 0.34131940 * s).max(0.0),
        (-0.00419609 * l - 0.70341861 * m + 1.70761470 * s).max(0.0),
    )
}

/// Multiplicative Bradford / LMS cone-space chromatic adaptation for White Balance (Temp & Tint).
/// Keeps pure black neutral (`0.0`) and shifts illuminants organically without adding gray offset.
#[inline]
fn apply_bradford_white_balance(r: f32, g: f32, b: f32, temp: f32, tint: f32) -> (f32, f32, f32) {
    // Linear sRGB -> Bradford LMS
    let l = 0.31399022 * r + 0.63951294 * g + 0.04649755 * b;
    let m = 0.15537241 * r + 0.75789446 * g + 0.08670142 * b;
    let s = 0.01775239 * r + 0.10944209 * g + 0.87256922 * b;

    // Warm (+temp) boosts L / reduces S; Magenta (+tint) boosts L&S / reduces M
    let gl = (temp * 0.28 + tint * 0.14).exp();
    let gm = (-tint * 0.24).exp();
    let gs = (-temp * 0.38 + tint * 0.14).exp();
    // Normalize gain energy so overall neutral luma stays balanced
    let norm = 1.0 / (0.35 * gl + 0.55 * gm + 0.10 * gs).max(1e-4);
    let ll = l * gl * norm;
    let mm = m * gm * norm;
    let ss = s * gs * norm;

    // Bradford LMS -> Linear sRGB
    (
        (5.47221206 * ll - 4.64196010 * mm + 0.16963708 * ss).max(0.0),
        (-1.12524190 * ll + 2.29317094 * mm - 0.16789520 * ss).max(0.0),
        (0.02980165 * ll - 0.19318073 * mm + 1.16364789 * ss).max(0.0),
    )
}

/// AgX/Sigmoid-inspired highlight rolloff & progressive highlight desaturation in linear space.
/// Exact identity below `0.82` so un-pushed footage stays 100% unaltered; above `0.82`, smoothly
/// compresses over-range linear light into `[0.82, 1.0]` and gently desaturates extreme peaks
/// toward white to prevent digital hue skew and harsh neon clipping.
#[inline]
fn agx_sigmoid_rolloff(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max_c = r.max(g).max(b);
    if max_c <= 0.82 {
        return (r.max(0.0), g.max(0.0), b.max(0.0));
    }
    let y = (0.2126 * r + 0.7152 * g + 0.0722 * b).max(0.0);
    // C1 smooth shoulder: 0.82 + 0.18 * tanh((x - 0.82) / 0.18)
    let compress = |v: f32| -> f32 {
        let x = v.max(0.0);
        if x <= 0.82 {
            x
        } else {
            0.82 + 0.18 * ((x - 0.82) * (1.0 / 0.18)).tanh()
        }
    };
    let cr = compress(r);
    let cg = compress(g);
    let cb = compress(b);
    let cy = compress(y);
    // Progressive highlight desaturation as peak energy rises above 1.0 linear (AgX picture formation)
    let desat = (((max_c - 0.90) / 1.60).clamp(0.0, 1.0)).powf(1.35) * 0.72;
    (
        cr + (cy - cr) * desat,
        cg + (cy - cg) * desat,
        cb + (cy - cb) * desat,
    )
}

/// Deterministic spatial TPDF triangular dither in `[-0.5, +0.5]` LSB to eliminate 8-bit banding.
#[inline]
pub(crate) fn tpdf_dither(x: usize, y: usize, ch: u32) -> f32 {
    let mut h1 = (x as u32)
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add((y as u32).wrapping_mul(0x85EB_CA77))
        .wrapping_add(ch.wrapping_mul(0xC2B2_AE3D));
    h1 ^= h1 >> 15;
    h1 = h1.wrapping_mul(0x2C1B_3C6D);
    h1 ^= h1 >> 12;
    let mut h2 = h1.wrapping_mul(0x297A_2D39) ^ (h1 >> 15);
    h2 ^= h2 >> 16;
    let u1 = (h1 & 0xFFFF) as f32 * (1.0 / 65536.0);
    let u2 = (h2 & 0xFFFF) as f32 * (1.0 / 65536.0);
    (u1 - u2) * 0.5
}

#[inline]
fn sample_lut(lut: &[f32; 256], v: f32) -> f32 {
    let f = v.clamp(0.0, 1.0) * 255.0;
    let idx = (f as usize).min(254);
    let frac = f - idx as f32;
    lut[idx] + (lut[idx + 1] - lut[idx]) * frac
}

#[inline]
fn hsl_band_weight(h_deg: f32, band_idx: usize) -> f32 {
    let center = HSL_BAND_CENTERS[band_idx];
    let prev = HSL_BAND_CENTERS[(band_idx + 7) % 8];
    let next = HSL_BAND_CENTERS[(band_idx + 1) % 8];
    let left_span = (center - prev).rem_euclid(360.0).max(1.0);
    let right_span = (next - center).rem_euclid(360.0).max(1.0);
    let mut diff = (h_deg - center + 180.0).rem_euclid(360.0) - 180.0;
    if diff == -180.0 {
        diff = 180.0;
    }
    let span = if diff < 0.0 { left_span } else { right_span };
    let t = (diff.abs() / span).min(1.0);
    if t >= 1.0 {
        0.0
    } else {
        0.5 * (1.0 + (t * std::f32::consts::PI).cos())
    }
}

/// Channel values in the same 0..255 floating range for preview and export.
pub trait Channel: Copy + Send + Sync {
    const DITHER: f32;
    fn value(self) -> f32;
    fn encode(value: f32) -> Self;
}
impl Channel for u8 {
    const DITHER: f32 = 1.0;
    fn value(self) -> f32 {
        self as f32
    }
    fn encode(value: f32) -> Self {
        value.round() as u8
    }
}
impl Channel for u16 {
    const DITHER: f32 = 0.0;
    fn value(self) -> f32 {
        self as f32 / 257.0
    }
    fn encode(value: f32) -> Self {
        (value * 257.0).round() as u16
    }
}

/// Applies per-clip color & light adjustments (basic, tint, 8-band HSL, curves, color wheels, and color mask)
/// in place on RGB (`3`) or RGBA (`4`) buffers.
pub fn apply_image_adjustments<T: Channel>(
    buf: &mut [T],
    width: usize,
    height: usize,
    channels: usize,
    adj: &ImageAdjustments,
) {
    if (channels != 3 && channels != 4)
        || width == 0
        || height == 0
        || adj.color_grading_is_identity()
        || buf.len() < width * height * channels
    {
        return;
    }
    let adj = adj.clamped();
    let exp_mul = 2.0_f32.powf(adj.exposure);
    let contrast_exp = if adj.contrast >= 0.0 {
        1.0 + adj.contrast * 1.15
    } else {
        (1.0 + adj.contrast * 0.72).max(0.22)
    };
    let sat = 1.0 + adj.saturation;
    let vib = adj.vibrance;
    let hi = adj.highlights;
    let sh = adj.shadows;
    let whites = adj.whites;
    let blacks = adj.blacks;
    let do_wb = adj.temperature.abs() >= 1e-4 || adj.tint.abs() >= 1e-4;
    let do_exp = adj.exposure.abs() >= 1e-4;
    let do_contrast = adj.contrast.abs() >= 1e-4;
    let do_bright = adj.brightness.abs() >= 1e-4;
    let do_tone = hi.abs() > 1e-4 || sh.abs() > 1e-4 || whites.abs() > 1e-4 || blacks.abs() > 1e-4;
    let do_sat = (sat - 1.0).abs() > 1e-4;
    let do_vib = vib.abs() > 1e-4;
    let do_hsl = !adj.hsl_is_identity();
    let do_wheels = !adj.wheels.is_identity();
    let do_dlog = adj.dlog_m_recovery;
    let loaded_lut = adj
        .lut_path
        .as_deref()
        .filter(|_| adj.lut_intensity > 1e-4)
        .and_then(crate::lut3d::load_cached_lut);
    let do_lut = loaded_lut.is_some();
    let do_basic =
        do_dlog || do_wb || do_exp || do_contrast || do_bright || do_tone || do_sat || do_vib;

    let sh_rgb = wheel_xy_to_chroma(adj.wheels.shadows.x, adj.wheels.shadows.y);
    let mid_rgb = wheel_xy_to_chroma(adj.wheels.midtones.x, adj.wheels.midtones.y);
    let hi_rgb = wheel_xy_to_chroma(adj.wheels.highlights.x, adj.wheels.highlights.y);
    let sh_luma = adj.wheels.shadows.luma * 0.25;
    let mid_luma = adj.wheels.midtones.luma * 0.22;
    let hi_luma = adj.wheels.highlights.luma * 0.28;

    let do_curve_l = !ColorCurves::channel_is_identity(&adj.curves.luma);
    let do_curve_r = !ColorCurves::channel_is_identity(&adj.curves.red);
    let do_curve_g = !ColorCurves::channel_is_identity(&adj.curves.green);
    let do_curve_b = !ColorCurves::channel_is_identity(&adj.curves.blue);
    let do_curves = do_curve_l || do_curve_r || do_curve_g || do_curve_b;
    let lut_l = if do_curve_l {
        Some(ColorCurves::build_lut(&adj.curves.luma))
    } else {
        None
    };
    let lut_r = if do_curve_r {
        Some(ColorCurves::build_lut(&adj.curves.red))
    } else {
        None
    };
    let lut_g = if do_curve_g {
        Some(ColorCurves::build_lut(&adj.curves.green))
    } else {
        None
    };
    let lut_b = if do_curve_b {
        Some(ColorCurves::build_lut(&adj.curves.blue))
    } else {
        None
    };

    let color_mask = adj.mask.is_color_mask().then_some(adj.mask);
    let (cos_r, sin_r) = color_mask.map_or((1.0_f32, 0.0_f32), |m| {
        let rad = m.rotation.to_radians();
        (rad.cos(), rad.sin())
    });
    let inv_w = 2.0 / width as f32;
    let inv_h = 2.0 / height as f32;

    let grade_rgb = |r0: f32, g0: f32, b0: f32| -> (f32, f32, f32) {
        // 1. Convert input display sRGB (or flat DJI D-Log M) -> Scene-Referred Linear light
        let (mut r, mut g, mut b) = if do_dlog {
            crate::lut3d::dlog_m_to_linear_rec709(r0, g0, b0)
        } else {
            (srgb_to_linear(r0), srgb_to_linear(g0), srgb_to_linear(b0))
        };

        // 2. Physical linear Exposure (2^EV) & Bradford/LMS multiplicative White Balance
        if do_exp {
            r *= exp_mul;
            g *= exp_mul;
            b *= exp_mul;
        }
        if do_wb {
            (r, g, b) = apply_bradford_white_balance(r, g, b, adj.temperature, adj.tint);
        }

        // 3. Linear Blacks/Whites/Shadows/Highlights & Logarithmic-pivot (0.18) Contrast
        if do_tone || do_contrast {
            let y = (0.2126 * r + 0.7152 * g + 0.0722 * b).max(0.0);
            let mut target_y = y;

            if blacks.abs() > 1e-4 {
                // Smooth black-point toe affecting deep shadows [0.0..0.18]
                let toe_w = (1.0 - smoothstep(0.0, 0.22, target_y)).powi(2);
                target_y = (target_y + blacks * 0.065 * toe_w).max(0.0);
            }
            if whites.abs() > 1e-4 {
                // Smooth white-point gain scaling upper tones [0.18..∞]
                let hi_w = smoothstep(0.14, 0.85, target_y);
                let w_mul = 2.0_f32.powf(whites * 0.85 * hi_w);
                target_y *= w_mul;
            }
            if sh.abs() > 1e-4 {
                let sh_w = 1.0 - smoothstep(0.005, 0.36, target_y);
                let sh_mul = 2.0_f32.powf(sh * 1.15 * sh_w);
                target_y *= sh_mul;
            }
            if hi.abs() > 1e-4 {
                let hi_w = smoothstep(0.24, 0.95, target_y);
                let hi_mul = 2.0_f32.powf(hi * 0.95 * hi_w);
                target_y *= hi_mul;
            }
            if do_contrast {
                // Scene-referred logarithmic pivot around 18% middle gray (DaVinci / darktable style)
                const PIVOT: f32 = 0.18;
                if target_y > 1e-5 {
                    target_y = PIVOT * (target_y / PIVOT).powf(contrast_exp);
                }
            }
            if y > 1e-5 {
                let scale = (target_y / y).clamp(0.0, 12.0);
                r *= scale;
                g *= scale;
                b *= scale;
            } else if target_y > 0.0 {
                r += target_y;
                g += target_y;
                b += target_y;
            }
        }

        // 4. Perceptual OKLab / OKLCH Brightness, Saturation, Vibrance & 8-band HSL
        if do_bright || do_sat || do_vib || do_hsl {
            let (mut l, mut a, mut bb) = linear_srgb_to_oklab(r, g, b);
            if do_bright {
                // Perceptual lightness gamma anchored at 0.0 and 1.0 -> pure black never washes gray!
                let l_clamped = l.max(0.0);
                let gamma = 2.0_f32.powf(-adj.brightness * 0.85);
                l = if l_clamped <= 1.0 {
                    l_clamped.powf(gamma)
                } else {
                    1.0 + (l_clamped - 1.0) * (1.0 / gamma).clamp(0.5, 2.0)
                };
            }
            let c = a.hypot(bb);
            let mut h_rad = bb.atan2(a);
            let mut c_new = c;

            if do_vib && c > 1e-4 {
                // OKLCH Vibrance: boosts muted colors while protecting already vivid tones & skin hues (~25..65°)
                let h_deg = h_rad.to_degrees().rem_euclid(360.0);
                let skin_dist = ((h_deg - 45.0).abs()).min(360.0 - (h_deg - 45.0).abs());
                let skin_guard = if skin_dist < 28.0 {
                    0.55 + 0.45 * (skin_dist / 28.0)
                } else {
                    1.0
                };
                let mute_w = (1.0 - (c / 0.24).min(1.0)).powi(2);
                let v_mul = (1.0 + vib * 0.95 * mute_w * skin_guard).max(0.0);
                c_new *= v_mul;
            }
            if do_sat {
                c_new = (c_new * sat).max(0.0);
            }
            if do_hsl && c > 0.004 {
                // Uniform 8-band HSL directly in perceptual OKLCH (hue angle shifted to align Red ≈ 0°)
                let h_ok_deg = (h_rad.to_degrees() - 29.0).rem_euclid(360.0);
                let chroma_ramp = (c / 0.035).min(1.0);
                let mut dh = 0.0_f32;
                let mut ds = 0.0_f32;
                let mut dl = 0.0_f32;
                for (bi, band) in adj.hsl.iter().enumerate() {
                    if band.is_identity() {
                        continue;
                    }
                    let w = hsl_band_weight(h_ok_deg, bi);
                    if w > 0.0 {
                        dh += w * band.hue;
                        ds += w * band.saturation;
                        dl += w * band.luminance;
                    }
                }
                if dh.abs() > 1e-4 || ds.abs() > 1e-4 || dl.abs() > 1e-4 {
                    h_rad += (dh * 36.0 * chroma_ramp).to_radians();
                    c_new = (c_new * (1.0 + ds * chroma_ramp)).max(0.0);
                    l = (l + dl * 0.22 * chroma_ramp * (c * 3.0).min(1.0)).max(0.0);
                }
            }
            if (c_new - c).abs() > 1e-6 || do_hsl {
                a = c_new * h_rad.cos();
                bb = c_new * h_rad.sin();
            }
            (r, g, b) = oklab_to_linear_srgb(l, a, bb);
        }

        // 5. Color Wheels (Shadows / Midtones / Highlights) in scene-linear light
        if do_wheels {
            let y_disp = linear_to_srgb((0.2126 * r + 0.7152 * g + 0.0722 * b).clamp(0.0, 1.0));
            let w_sh = (1.0 - y_disp) * (1.0 - y_disp);
            let w_mid = 4.0 * y_disp * (1.0 - y_disp);
            let w_hi = y_disp * y_disp;
            let l_shift = w_sh * sh_luma + w_mid * mid_luma + w_hi * hi_luma;
            let dr = w_sh * sh_rgb[0] * 0.30
                + w_mid * mid_rgb[0] * 0.28
                + w_hi * hi_rgb[0] * 0.34
                + l_shift;
            let dg = w_sh * sh_rgb[1] * 0.30
                + w_mid * mid_rgb[1] * 0.28
                + w_hi * hi_rgb[1] * 0.34
                + l_shift;
            let db = w_sh * sh_rgb[2] * 0.30
                + w_mid * mid_rgb[2] * 0.28
                + w_hi * hi_rgb[2] * 0.34
                + l_shift;
            r = (r + dr * (0.25 + r * 0.85)).max(0.0);
            g = (g + dg * (0.25 + g * 0.85)).max(0.0);
            b = (b + db * (0.25 + b * 0.85)).max(0.0);
        }

        // 6. AgX/Sigmoid highlight rolloff & desaturation -> Display sRGB OETF
        // Preserve the display white point for LUT-only and curves-only edits.
        let (rr, gg, bb) = if do_basic || do_hsl || do_wheels {
            agx_sigmoid_rolloff(r, g, b)
        } else {
            (r, g, b)
        };
        let mut r_out = linear_to_srgb(rr);
        let mut g_out = linear_to_srgb(gg);
        let mut b_out = linear_to_srgb(bb);

        // 7. Display-space RGB / Luma Curves
        if do_curves {
            if let Some(lut) = &lut_l {
                r_out = sample_lut(lut, r_out);
                g_out = sample_lut(lut, g_out);
                b_out = sample_lut(lut, b_out);
            }
            if let Some(lut) = &lut_r {
                r_out = sample_lut(lut, r_out);
            }
            if let Some(lut) = &lut_g {
                g_out = sample_lut(lut, g_out);
            }
            if let Some(lut) = &lut_b {
                b_out = sample_lut(lut, b_out);
            }
        }

        // 8. Custom 3D LUT (.cube) with exact 6-tetrahedron simplex interpolation
        if let Some(lut) = &loaded_lut {
            let mapped = lut.sample_tetrahedral(r_out, g_out, b_out);
            let k = adj.lut_intensity;
            r_out = r_out + (mapped[0] - r_out) * k;
            g_out = g_out + (mapped[1] - g_out) * k;
            b_out = b_out + (mapped[2] - b_out) * k;
        }

        (
            r_out.clamp(0.0, 1.0),
            g_out.clamp(0.0, 1.0),
            b_out.clamp(0.0, 1.0),
        )
    };

    let row_bytes = width * channels;
    let slice = &mut buf[..row_bytes * height];

    // 1. Edge-preserving bilateral + chroma denoise FIRST (before lifting shadows or sharpening
    //    so sensor grain is cleaned rather than amplified).
    if adj.denoise > 1e-4 && width >= 3 && height >= 3 {
        apply_denoise(
            slice,
            width,
            height,
            channels,
            adj.denoise,
            color_mask,
            cos_r,
            sin_r,
        );
    }

    let process_row = |(y, row): (usize, &mut [T])| {
        if let Some(mask) = color_mask {
            let ny = (y as f32 + 0.5) * inv_h - 1.0;
            for (x, px) in row.chunks_exact_mut(channels).enumerate() {
                let nx = (x as f32 + 0.5) * inv_w - 1.0;
                let m = mask.eval_at(nx, ny, cos_r, sin_r);
                if m <= 1e-4 {
                    continue;
                }
                let r0 = T::value(px[0]) * (1.0 / 255.0);
                let g0 = T::value(px[1]) * (1.0 / 255.0);
                let b0 = T::value(px[2]) * (1.0 / 255.0);
                let (rg, gg, bg) = grade_rgb(r0, g0, b0);
                let r = r0 + (rg - r0) * m;
                let g = g0 + (gg - g0) * m;
                let b = b0 + (bg - b0) * m;
                px[0] = T::encode((r * 255.0 + T::DITHER * tpdf_dither(x, y, 0)).clamp(0.0, 255.0));
                px[1] = T::encode((g * 255.0 + T::DITHER * tpdf_dither(x, y, 1)).clamp(0.0, 255.0));
                px[2] = T::encode((b * 255.0 + T::DITHER * tpdf_dither(x, y, 2)).clamp(0.0, 255.0));
            }
        } else {
            for (x, px) in row.chunks_exact_mut(channels).enumerate() {
                let r0 = T::value(px[0]) * (1.0 / 255.0);
                let g0 = T::value(px[1]) * (1.0 / 255.0);
                let b0 = T::value(px[2]) * (1.0 / 255.0);
                let (r, g, b) = grade_rgb(r0, g0, b0);
                px[0] = T::encode((r * 255.0 + T::DITHER * tpdf_dither(x, y, 0)).clamp(0.0, 255.0));
                px[1] = T::encode((g * 255.0 + T::DITHER * tpdf_dither(x, y, 1)).clamp(0.0, 255.0));
                px[2] = T::encode((b * 255.0 + T::DITHER * tpdf_dither(x, y, 2)).clamp(0.0, 255.0));
            }
        }
    };

    if do_basic || do_hsl || do_wheels || do_curves || do_lut {
        if slice.len() >= 128 * 1024 {
            slice
                .par_chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(process_row);
        } else {
            slice
                .chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(process_row);
        }
    }

    // Adaptive local dynamic-range balance ("Balanceo de luces") powered by O(N) Guided Filter
    if adj.light_balance > 1e-4 && width >= 4 && height >= 4 {
        apply_light_balance(
            slice,
            width,
            height,
            channels,
            adj.light_balance,
            color_mask,
            cos_r,
            sin_r,
        );
    }

    // Multi-scale local contrast (Lightroom-style Clarity & Texture) via O(N) Guided Filter
    if (adj.clarity.abs() > 1e-4 || adj.texture.abs() > 1e-4) && width >= 4 && height >= 4 {
        apply_clarity_and_texture(
            slice,
            width,
            height,
            channels,
            adj.clarity,
            adj.texture,
            color_mask,
            cos_r,
            sin_r,
        );
    }

    // Optional Contrast-Adaptive Sharpening (CAS-style edge-aware 5-tap unsharp mask)
    if adj.sharpness > 1e-4 && width >= 3 && height >= 3 {
        let strength = adj.sharpness * 1.15;
        let src = slice.to_vec();
        let sharpen_row = |(y, row): (usize, &mut [T])| {
            if y == 0 || y + 1 >= height {
                return;
            }
            let ny = (y as f32 + 0.5) * inv_h - 1.0;
            let up_off = (y - 1) * row_bytes;
            let mid_off = y * row_bytes;
            let dn_off = (y + 1) * row_bytes;
            for x in 1..(width - 1) {
                let mask_w = if let Some(mask) = color_mask {
                    let nx = (x as f32 + 0.5) * inv_w - 1.0;
                    let m = mask.eval_at(nx, ny, cos_r, sin_r);
                    if m <= 1e-4 {
                        continue;
                    }
                    m
                } else {
                    1.0
                };
                let o = x * channels;
                let l_off = o - channels;
                let r_off = o + channels;
                // Compute luma delta with local min/max anti-halo clamping
                let luma_at = |base: usize, idx: usize| -> f32 {
                    0.2126 * T::value(src[base + idx])
                        + 0.7152 * T::value(src[base + idx + 1])
                        + 0.0722 * T::value(src[base + idx + 2])
                };
                let c_l = luma_at(mid_off, o);
                let u_l = luma_at(up_off, o);
                let d_l = luma_at(dn_off, o);
                let l_l = luma_at(mid_off, l_off);
                let r_l = luma_at(mid_off, r_off);
                let avg = 0.25 * (u_l + d_l + l_l + r_l);
                let min_l = c_l.min(u_l).min(d_l).min(l_l).min(r_l);
                let max_l = c_l.max(u_l).max(d_l).max(l_l).max(r_l);
                // Contrast-adaptive weight suppresses ringing/halos on harsh edges and noise on flat sky
                let local_span = (max_l - min_l) * (1.0 / 255.0);
                let cas_gain = strength * mask_w * (1.0 - local_span * 0.55).clamp(0.25, 1.0);
                let delta = ((c_l - avg) * cas_gain).clamp(-36.0, 36.0);
                let dst_px = &mut row[o..o + channels];
                dst_px[0] = T::encode((T::value(src[mid_off + o]) + delta).clamp(0.0, 255.0));
                dst_px[1] = T::encode((T::value(src[mid_off + o + 1]) + delta).clamp(0.0, 255.0));
                dst_px[2] = T::encode((T::value(src[mid_off + o + 2]) + delta).clamp(0.0, 255.0));
            }
        };
        if slice.len() >= 128 * 1024 {
            slice
                .par_chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(sharpen_row);
        } else {
            slice
                .chunks_exact_mut(row_bytes)
                .enumerate()
                .for_each(sharpen_row);
        }
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0).max(1e-6)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Fast Rayon-parallel edge-preserving YCbCr bilateral + chroma denoiser.
/// Aggressively cleans high-ISO color blotches while preserving real luminance edges.
#[allow(clippy::too_many_arguments)]
fn apply_denoise<T: Channel>(
    slice: &mut [T],
    width: usize,
    height: usize,
    channels: usize,
    strength: f32,
    color_mask: Option<ImageMask>,
    cos_r: f32,
    sin_r: f32,
) {
    let row_bytes = width * channels;
    let src = slice.to_vec();
    let inv_w = 2.0 / width as f32;
    let inv_h = 2.0 / height as f32;
    let base_sigma_y = 7.0 + strength * 24.0;
    let base_sigma_c = 18.0 + strength * 54.0;
    let blend = (0.30 + strength * 0.70).clamp(0.0, 1.0);
    // Use 2-pixel strided cross taps at higher strength for wider chroma grain cleanup without 25-tap cost
    let wide = strength >= 0.45 && width >= 5 && height >= 5;

    let denoise_row = |(y, row): (usize, &mut [T])| {
        if y == 0 || y + 1 >= height {
            return;
        }
        let ny = (y as f32 + 0.5) * inv_h - 1.0;
        let y_up = (y - 1) * row_bytes;
        let y_mid = y * row_bytes;
        let y_dn = (y + 1) * row_bytes;
        let y_up2 = y.saturating_sub(2) * row_bytes;
        let y_dn2 = (y + 2).min(height - 1) * row_bytes;

        for x in 1..(width - 1) {
            let eff_blend = if let Some(mask) = color_mask {
                let nx = (x as f32 + 0.5) * inv_w - 1.0;
                let m = mask.eval_at(nx, ny, cos_r, sin_r);
                if m <= 1e-4 {
                    continue;
                }
                blend * m
            } else {
                blend
            };

            let o = x * channels;
            let cr0 = T::value(src[y_mid + o]);
            let cg0 = T::value(src[y_mid + o + 1]);
            let cb0 = T::value(src[y_mid + o + 2]);
            let cy0 = 0.2126 * cr0 + 0.7152 * cg0 + 0.0722 * cb0;
            let cu0 = cb0 - cy0;
            let cv0 = cr0 - cy0;

            // Slightly stronger threshold in darker regions where ISO noise concentrates
            let shadow_boost = 1.0 + 0.35 * (1.0 - cy0 * (1.0 / 255.0));
            let inv_sy2 = 1.0 / ((base_sigma_y * shadow_boost).powi(2));
            let inv_sc2 = 1.0 / ((base_sigma_c * shadow_boost).powi(2));

            let mut sum_y = cy0 * 1.0;
            let mut w_y = 1.0_f32;
            let mut sum_u = cu0 * 0.65;
            let mut sum_v = cv0 * 0.65;
            let mut w_c = 0.65_f32;

            let mut accum = |base: usize, x_idx: usize, spatial_w: f32| {
                let idx = base + x_idx * channels;
                let r = T::value(src[idx]);
                let g = T::value(src[idx + 1]);
                let b = T::value(src[idx + 2]);
                let yv = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                let uv = b - yv;
                let vv = r - yv;
                let dy = yv - cy0;
                let dy2 = dy * dy;
                let wy = spatial_w / (1.0 + dy2 * inv_sy2);
                sum_y += yv * wy;
                w_y += wy;

                let du = uv - cu0;
                let dv = vv - cv0;
                let dc2 = dy2 * 0.30 + du * du + dv * dv;
                let wc = spatial_w / (1.0 + dc2 * inv_sc2);
                sum_u += uv * wc;
                sum_v += vv * wc;
                w_c += wc;
            };

            let xm1 = x - 1;
            let xp1 = x + 1;
            accum(y_up, x, 1.35);
            accum(y_dn, x, 1.35);
            accum(y_mid, xm1, 1.35);
            accum(y_mid, xp1, 1.35);
            accum(y_up, xm1, 0.55);
            accum(y_up, xp1, 0.55);
            accum(y_dn, xm1, 0.55);
            accum(y_dn, xp1, 0.55);
            if wide {
                let xm2 = x.saturating_sub(2);
                let xp2 = (x + 2).min(width - 1);
                accum(y_up2, x, 0.40);
                accum(y_dn2, x, 0.40);
                accum(y_mid, xm2, 0.40);
                accum(y_mid, xp2, 0.40);
            }

            let fy = sum_y / w_y;
            let fu = sum_u / w_c;
            let fv = sum_v / w_c;
            let ny_v = cy0 + (fy - cy0) * eff_blend;
            let nu_v = cu0 + (fu - cu0) * (eff_blend * 1.15).min(1.0);
            let nv_v = cv0 + (fv - cv0) * (eff_blend * 1.15).min(1.0);

            let nr = ny_v + nv_v;
            let nb = ny_v + nu_v;
            let ng = (ny_v - 0.2126 * nr - 0.0722 * nb) * (1.0 / 0.7152);
            let dst_px = &mut row[o..o + channels];
            dst_px[0] = T::encode(nr.clamp(0.0, 255.0));
            dst_px[1] = T::encode(ng.clamp(0.0, 255.0));
            dst_px[2] = T::encode(nb.clamp(0.0, 255.0));
        }
    };

    if slice.len() >= 128 * 1024 {
        slice
            .par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(denoise_row);
    } else {
        slice
            .chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(denoise_row);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_light_balance<T: Channel>(
    slice: &mut [T],
    width: usize,
    height: usize,
    channels: usize,
    strength: f32,
    color_mask: Option<ImageMask>,
    cos_r: f32,
    sin_r: f32,
) {
    let row_bytes = width * channels;
    // Build a fast ~1/8 resolution luminance envelope (~160x90 for 1080p) to separate
    // large bright/dark illumination regions from local edge/texture detail.
    let ds = ((width.max(height) / 140).max(1)).min(12);
    let lw = width.div_ceil(ds).max(2);
    let lh = height.div_ceil(ds).max(2);
    let mut env = vec![0.0_f32; lw * lh];
    for ly in 0..lh {
        let y0 = (ly * ds).min(height - 1);
        let y1 = ((ly + 1) * ds).min(height);
        for lx in 0..lw {
            let x0 = (lx * ds).min(width - 1);
            let x1 = ((lx + 1) * ds).min(width);
            let mut sum = 0.0_f32;
            let mut cnt = 0.0_f32;
            let step_y = ((y1 - y0) / 3).max(1);
            let step_x = ((x1 - x0) / 3).max(1);
            let mut y = y0;
            while y < y1 {
                let row_off = y * row_bytes;
                let mut x = x0;
                while x < x1 {
                    let o = row_off + x * channels;
                    let r = T::value(slice[o]);
                    let g = T::value(slice[o + 1]);
                    let b = T::value(slice[o + 2]);
                    sum += (0.2126 * r + 0.7152 * g + 0.0722 * b) * (1.0 / 255.0);
                    cnt += 1.0;
                    x += step_x;
                }
                y += step_y;
            }
            env[ly * lw + lx] = if cnt > 0.0 { sum / cnt } else { 0.5 };
        }
    }

    // O(N) Guided Filter (He, Sun, Tang) on the local illumination grid -> follows crisp
    // silhouette boundaries (buildings/mountains/sky) with ZERO bright/dark halos.
    let radius = ((lw.max(lh) / 22).max(1)).min(8);
    let env = guided_filter_plane(&env, lw, lh, radius, 0.032);

    let inv_w = 2.0 / width as f32;
    let inv_h = 2.0 / height as f32;
    let scale_x = (lw as f32 - 1.0) / (width.saturating_sub(1).max(1) as f32);
    let scale_y = (lh as f32 - 1.0) / (height.saturating_sub(1).max(1) as f32);

    let balance_row = |(y, row): (usize, &mut [T])| {
        let ny = (y as f32 + 0.5) * inv_h - 1.0;
        let fy = (y as f32 * scale_y).clamp(0.0, (lh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(lh - 1);
        let wy = fy - y0 as f32;
        let e_row0 = y0 * lw;
        let e_row1 = y1 * lw;

        for (x, px) in row.chunks_exact_mut(channels).enumerate() {
            let eff_strength = if let Some(mask) = color_mask {
                let nx = (x as f32 + 0.5) * inv_w - 1.0;
                let m = mask.eval_at(nx, ny, cos_r, sin_r);
                if m <= 1e-4 {
                    continue;
                }
                strength * m
            } else {
                strength
            };

            let r = T::value(px[0]) * (1.0 / 255.0);
            let g = T::value(px[1]) * (1.0 / 255.0);
            let b = T::value(px[2]) * (1.0 / 255.0);
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;

            // Bilinear sample of the smooth local luminance envelope
            let fx = (x as f32 * scale_x).clamp(0.0, (lw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(lw - 1);
            let wx = fx - x0 as f32;
            let e00 = env[e_row0 + x0];
            let e10 = env[e_row0 + x1];
            let e01 = env[e_row1 + x0];
            let e11 = env[e_row1 + x1];
            let env_l =
                (e00 * (1.0 - wx) + e10 * wx) * (1.0 - wy) + (e01 * (1.0 - wx) + e11 * wx) * wy;

            // Blend local envelope with pixel luma so small bright speculars/shadows also respond
            // cleanly while strictly keeping midtones (0.38..=0.62) untouched.
            let ref_l = 0.65 * env_l + 0.35 * luma;
            let hi_mask = smoothstep(0.62, 0.98, ref_l);
            let sh_mask = 1.0 - smoothstep(0.02, 0.38, ref_l);

            if hi_mask <= 1e-5 && sh_mask <= 1e-5 {
                continue;
            }

            let mut target_l = luma;
            let detail = luma - env_l;

            // 1. Highlight compression: pulls harsh highlights smoothly down & keeps cloud/highlight texture
            if hi_mask > 1e-5 {
                let excess = (ref_l - 0.62).max(0.0);
                let pull = hi_mask * eff_strength * excess * 0.62;
                let hi_detail = detail * hi_mask * eff_strength * 0.28;
                target_l = (target_l - pull + hi_detail).clamp(0.0, 1.0);
            }

            // 2. Shadow lift: raises dark regions while protecting pitch-black floor & micro-contrast
            if sh_mask > 1e-5 {
                let toe = smoothstep(0.004, 0.045, luma);
                let darkness = (0.38 - ref_l).max(0.0);
                let lift = sh_mask * toe * eff_strength * darkness * 0.92;
                let sh_detail = detail * sh_mask * toe * eff_strength * 0.22;
                target_l = (target_l + lift + sh_detail).clamp(0.0, 1.0);
            }

            // Chrominance-preserving luminance scaling (keeps natural hue & saturation)
            let (nr, ng, nb) = if luma > 1e-4 {
                let ratio = (target_l / luma).clamp(0.25, 3.5);
                let mut rr = r * ratio;
                let mut gg = g * ratio;
                let mut bb = b * ratio;
                // Soft gamut rolloff if a single saturated channel exceeds 1.0 after lift
                let max_c = rr.max(gg).max(bb);
                if max_c > 1.0 {
                    let excess = max_c - 1.0;
                    let denom = (max_c - target_l).max(1e-4);
                    let t = (excess / denom).clamp(0.0, 1.0);
                    rr = rr + (target_l - rr) * t;
                    gg = gg + (target_l - gg) * t;
                    bb = bb + (target_l - bb) * t;
                }
                (rr, gg, bb)
            } else {
                let d = target_l - luma;
                (r + d, g + d, b + d)
            };

            px[0] = T::encode(nr.clamp(0.0, 1.0) * 255.0);
            px[1] = T::encode(ng.clamp(0.0, 1.0) * 255.0);
            px[2] = T::encode(nb.clamp(0.0, 1.0) * 255.0);
        }
    };

    if slice.len() >= 128 * 1024 {
        slice
            .par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(balance_row);
    } else {
        slice
            .chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(balance_row);
    }
}

/// Exact $O(N)$ separable sliding-window box filter (constant time per pixel regardless of radius).
fn box_blur_plane(src: &[f32], w: usize, h: usize, radius: usize) -> Vec<f32> {
    let mut tmp = vec![0.0_f32; w * h];
    let mut out = vec![0.0_f32; w * h];
    let r = radius.max(1);

    // Horizontal pass with running prefix sum
    for y in 0..h {
        let base = y * w;
        let mut sum = 0.0_f32;
        let init_end = (r + 1).min(w);
        for x in 0..init_end {
            sum += src[base + x];
        }
        for x in 0..w {
            let left = x.saturating_sub(r);
            let right = (x + r).min(w - 1);
            tmp[base + x] = sum / (right - left + 1) as f32;
            let next_add = x + r + 1;
            if next_add < w {
                sum += src[base + next_add];
            }
            if x >= r {
                sum -= src[base + (x - r)];
            }
        }
    }

    // Vertical pass with running column sums
    let mut col_sum = vec![0.0_f32; w];
    let init_rows = (r + 1).min(h);
    for y in 0..init_rows {
        let base = y * w;
        for x in 0..w {
            col_sum[x] += tmp[base + x];
        }
    }
    for y in 0..h {
        let top = y.saturating_sub(r);
        let bot = (y + r).min(h - 1);
        let inv = 1.0 / (bot - top + 1) as f32;
        let base = y * w;
        for x in 0..w {
            out[base + x] = col_sum[x] * inv;
        }
        let next_add = y + r + 1;
        if next_add < h {
            let add_base = next_add * w;
            for x in 0..w {
                col_sum[x] += tmp[add_base + x];
            }
        }
        if y >= r {
            let sub_base = (y - r) * w;
            for x in 0..w {
                col_sum[x] -= tmp[sub_base + x];
            }
        }
    }
    out
}

/// Exact $O(N)$ self-guided edge-preserving filter (He, Sun, Tang): smooths flat regions while
/// hugging sharp structural edges without gradient reversals or bright/dark halos.
fn guided_filter_plane(guide: &[f32], w: usize, h: usize, radius: usize, eps: f32) -> Vec<f32> {
    let mean_i = box_blur_plane(guide, w, h, radius);
    let ii: Vec<f32> = guide.iter().map(|&v| v * v).collect();
    let mean_ii = box_blur_plane(&ii, w, h, radius);
    let mut a = vec![0.0_f32; w * h];
    let mut b = vec![0.0_f32; w * h];
    for idx in 0..(w * h) {
        let mi = mean_i[idx];
        let var_i = (mean_ii[idx] - mi * mi).max(0.0);
        let ai = var_i / (var_i + eps);
        a[idx] = ai;
        b[idx] = (1.0 - ai) * mi;
    }
    let mean_a = box_blur_plane(&a, w, h, radius);
    let mean_b = box_blur_plane(&b, w, h, radius);
    let mut q = vec![0.0_f32; w * h];
    for idx in 0..(w * h) {
        q[idx] = mean_a[idx] * guide[idx] + mean_b[idx];
    }
    q
}

/// Lightroom/darktable-style multi-scale local contrast (`Claridad` midtone structure +
/// `Textura` fine micro-detail) powered by $O(N)$ Guided Filter for halo-free edge fidelity.
#[allow(clippy::too_many_arguments)]
fn apply_clarity_and_texture<T: Channel>(
    slice: &mut [T],
    width: usize,
    height: usize,
    channels: usize,
    clarity: f32,
    texture: f32,
    color_mask: Option<ImageMask>,
    cos_r: f32,
    sin_r: f32,
) {
    let row_bytes = width * channels;
    let n = width * height;
    let mut luma = vec![0.0_f32; n];
    for y in 0..height {
        let row_off = y * row_bytes;
        let l_off = y * width;
        for x in 0..width {
            let o = row_off + x * channels;
            luma[l_off + x] = (0.2126 * T::value(slice[o])
                + 0.7152 * T::value(slice[o + 1])
                + 0.0722 * T::value(slice[o + 2]))
                * (1.0 / 255.0);
        }
    }

    // Fine-scale base (Textura: small radius, tight edge threshold)
    let fine_base = if texture.abs() > 1e-4 {
        let r_fine = ((width.max(height) / 360).max(2)).min(5);
        Some(guided_filter_plane(&luma, width, height, r_fine, 0.008))
    } else {
        None
    };
    // Mid-scale base (Claridad: larger radius on half-res grid for speed + crisp midtone pop)
    let mid_base = if clarity.abs() > 1e-4 {
        let ds = if width.max(height) > 640 { 2 } else { 1 };
        let mw = width.div_ceil(ds).max(2);
        let mh = height.div_ceil(ds).max(2);
        let mut small = vec![0.0_f32; mw * mh];
        for sy in 0..mh {
            let y0 = (sy * ds).min(height - 1);
            for sx in 0..mw {
                let x0 = (sx * ds).min(width - 1);
                small[sy * mw + sx] = luma[y0 * width + x0];
            }
        }
        let r_mid = ((mw.max(mh) / 48).max(4)).min(18);
        let q = guided_filter_plane(&small, mw, mh, r_mid, 0.035);
        Some((mw, mh, q))
    } else {
        None
    };

    let inv_w = 2.0 / width as f32;
    let inv_h = 2.0 / height as f32;
    let apply_row = |(y, row): (usize, &mut [T])| {
        let ny = (y as f32 + 0.5) * inv_h - 1.0;
        let l_off = y * width;
        for (x, px) in row.chunks_exact_mut(channels).enumerate() {
            let mask_w = if let Some(mask) = color_mask {
                let nx = (x as f32 + 0.5) * inv_w - 1.0;
                let m = mask.eval_at(nx, ny, cos_r, sin_r);
                if m <= 1e-4 {
                    continue;
                }
                m
            } else {
                1.0
            };
            let cur_l = luma[l_off + x];
            let mut delta_l = 0.0_f32;

            if let Some(ref fb) = fine_base {
                let detail = cur_l - fb[l_off + x];
                delta_l += detail * texture * 1.15;
            }
            if let Some((mw, mh, ref mb)) = mid_base {
                let fx = (x as f32 * (mw as f32 - 1.0) / (width.saturating_sub(1).max(1) as f32))
                    .clamp(0.0, (mw - 1) as f32);
                let fy = (y as f32 * (mh as f32 - 1.0) / (height.saturating_sub(1).max(1) as f32))
                    .clamp(0.0, (mh - 1) as f32);
                let x0 = fx.floor() as usize;
                let y0 = fy.floor() as usize;
                let x1 = (x0 + 1).min(mw - 1);
                let y1 = (y0 + 1).min(mh - 1);
                let wx = fx - x0 as f32;
                let wy = fy - y0 as f32;
                let base_m = (mb[y0 * mw + x0] * (1.0 - wx) + mb[y0 * mw + x1] * wx) * (1.0 - wy)
                    + (mb[y1 * mw + x0] * (1.0 - wx) + mb[y1 * mw + x1] * wx) * wy;
                // Midtone bell (4 * L * (1 - L)) protects pure blacks & bright highlights
                let mid_bell = (4.0 * cur_l * (1.0 - cur_l)).clamp(0.0, 1.0);
                let mid_detail = cur_l - base_m;
                delta_l += mid_detail * clarity * 0.90 * (0.25 + 0.75 * mid_bell);
            }

            delta_l = (delta_l * mask_w).clamp(-0.28, 0.28);
            if delta_l.abs() <= 1e-5 {
                continue;
            }
            let target_l = (cur_l + delta_l).clamp(0.0, 1.0);
            let r = T::value(px[0]) * (1.0 / 255.0);
            let g = T::value(px[1]) * (1.0 / 255.0);
            let b = T::value(px[2]) * (1.0 / 255.0);
            let (nr, ng, nb) = if cur_l > 1e-4 {
                let ratio = (target_l / cur_l).clamp(0.35, 2.5);
                (r * ratio, g * ratio, b * ratio)
            } else {
                (r + delta_l, g + delta_l, b + delta_l)
            };
            px[0] = T::encode((nr.clamp(0.0, 1.0) * 255.0).clamp(0.0, 255.0));
            px[1] = T::encode((ng.clamp(0.0, 1.0) * 255.0).clamp(0.0, 255.0));
            px[2] = T::encode((nb.clamp(0.0, 1.0) * 255.0).clamp(0.0, 255.0));
        }
    };

    if slice.len() >= 128 * 1024 {
        slice
            .par_chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(apply_row);
    } else {
        slice
            .chunks_exact_mut(row_bytes)
            .enumerate()
            .for_each(apply_row);
    }
}

/// Alpha-composites `src` (`src_w x src_h`) onto `dst` (`dst_w x dst_h`) for RGB (`3`) or RGBA (`4`) buffers,
/// optionally cutting `src` by an `ImageMask` in `OpacityCut` mode.
#[allow(clippy::too_many_arguments)]
pub fn composite_layer_over<T: Channel>(
    dst: &mut [T],
    dst_w: usize,
    dst_h: usize,
    src: &[T],
    src_w: usize,
    src_h: usize,
    pos_x: f32,
    pos_y: f32,
    opacity: f32,
    channels: usize,
    opacity_mask: Option<ImageMask>,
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
    let op = opacity.clamp(0.0, 1.0);
    let alpha = (op * 256.0).round() as u16;
    if alpha == 0 {
        return;
    }
    let cut_mask = opacity_mask
        .filter(|m| m.is_opacity_cut())
        .map(ImageMask::clamped);

    if cut_mask.is_none()
        && src_w == dst_w
        && src_h == dst_h
        && pos_x.abs() < 1e-4
        && pos_y.abs() < 1e-4
    {
        if alpha >= 256 {
            dst[..dst_w * dst_h * channels].copy_from_slice(&src[..dst_w * dst_h * channels]);
            return;
        }
        let inv = 256 - alpha;
        for (d, s) in dst
            .chunks_exact_mut(channels)
            .zip(src.chunks_exact(channels))
        {
            for c in 0..3 {
                d[c] = T::encode(
                    (T::value(d[c]) * inv as f32 + T::value(s[c]) * alpha as f32) / 256.0,
                );
            }
            if channels == 4 {
                d[3] = T::encode(255.0);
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

    if let Some(mask) = cut_mask {
        let rad = mask.rotation.to_radians();
        let (cos_r, sin_r) = (rad.cos(), rad.sin());
        let inv_sw = 2.0 / src_w as f32;
        let inv_sh = 2.0 / src_h as f32;
        for dy in dst_y_start..dst_y_end {
            let sy = (dy as isize - y0) as usize;
            let ny = (sy as f32 + 0.5) * inv_sh - 1.0;
            let d_off = (dy * dst_w + dst_x_start) * channels;
            let s_off = (sy * src_w + src_x_start) * channels;
            let d_row = &mut dst[d_off..d_off + copy_w * channels];
            let s_row = &src[s_off..s_off + copy_w * channels];
            for (i, (d, s)) in d_row
                .chunks_exact_mut(channels)
                .zip(s_row.chunks_exact(channels))
                .enumerate()
            {
                let sx = src_x_start + i;
                let nx = (sx as f32 + 0.5) * inv_sw - 1.0;
                let m = mask.eval_at(nx, ny, cos_r, sin_r);
                let a = (op * m * 256.0).round() as u16;
                if a == 0 {
                    continue;
                }
                if a >= 256 {
                    d[0] = s[0];
                    d[1] = s[1];
                    d[2] = s[2];
                } else {
                    let inv = 256 - a;
                    for c in 0..3 {
                        d[c] = T::encode(
                            (T::value(d[c]) * inv as f32 + T::value(s[c]) * a as f32) / 256.0,
                        );
                    }
                }
                if channels == 4 {
                    d[3] = T::encode(255.0);
                }
            }
        }
        return;
    }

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
            for (d, s) in d_row
                .chunks_exact_mut(channels)
                .zip(s_row.chunks_exact(channels))
            {
                for c in 0..3 {
                    d[c] = T::encode(
                        (T::value(d[c]) * inv as f32 + T::value(s[c]) * alpha as f32) / 256.0,
                    );
                }
                if channels == 4 {
                    d[3] = T::encode(255.0);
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
    for mode in [
        ComputeBackend::Cpu,
        ComputeBackend::Wgpu,
        ComputeBackend::Cuda,
    ] {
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
            let _ = engine.render_rgba(clip, 1, cam, Rotation::IDENTITY, stitch, size[0], size[1]);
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
    fn grading_preserves_sub_byte_steps() {
        let mut ramp: Vec<u16> = (0..1024).flat_map(|i| [i * 64_u16; 3]).collect();
        let adj = ImageAdjustments {
            exposure: -0.5,
            ..Default::default()
        };
        apply_image_adjustments(&mut ramp, 1024, 1, 3, &adj);
        ramp.dedup();
        assert!(ramp.len() > 900);
    }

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
        composite_layer_over(&mut base, 40, 20, &ov, ov_w, ov_h, 1.0, -1.0, 0.5, 4, None);

        // Top-left (outside top-right PiP) remains base color
        assert_eq!(&base[0..4], &[20, 40, 60, 255]);
        // Top-right corner inside PiP blends 50%
        let top_right = (0 * 40 + 39) * 4;
        assert!((i16::from(base[top_right]) - 120).abs() <= 1);
        assert!((i16::from(base[top_right + 2]) - 110).abs() <= 1);

        // RGB full-frame blend
        let mut base_rgb = vec![100_u8; 4 * 4 * 3];
        let ov_rgb = vec![200_u8; 4 * 4 * 3];
        composite_layer_over(&mut base_rgb, 4, 4, &ov_rgb, 4, 4, 0.0, 0.0, 0.5, 3, None);
        assert!((i16::from(base_rgb[0]) - 150).abs() <= 1);
    }

    #[test]
    fn image_adjustments_grade_brightness_contrast_saturation_and_temperature() {
        let orig = [180_u8, 100, 60, 255];

        // Identity is exact no-op
        let mut id_px = orig;
        apply_image_adjustments(&mut id_px, 1, 1, 4, &ImageAdjustments::default());
        assert_eq!(id_px, orig);

        // Saturation -1.0 converts to grayscale while preserving alpha
        let mut bw = orig;
        apply_image_adjustments(
            &mut bw,
            1,
            1,
            4,
            &ImageAdjustments {
                saturation: -1.0,
                ..ImageAdjustments::default()
            },
        );
        assert_eq!(bw[0], bw[1]);
        assert_eq!(bw[1], bw[2]);
        assert_eq!(bw[3], 255);

        // Brightness raises RGB values
        let mut bright = orig;
        apply_image_adjustments(
            &mut bright,
            1,
            1,
            4,
            &ImageAdjustments {
                brightness: 0.5,
                ..ImageAdjustments::default()
            },
        );
        assert!(bright[0] > orig[0] && bright[1] > orig[1] && bright[2] > orig[2]);

        // Warm temperature boosts red and reduces blue on RGB24
        let mut warm = [120_u8, 120, 120];
        apply_image_adjustments(
            &mut warm,
            1,
            1,
            3,
            &ImageAdjustments {
                temperature: 0.8,
                ..ImageAdjustments::default()
            },
        );
        assert!(warm[0] > 120 && warm[2] < 120);

        // Tint shifts green (-) vs magenta (+)
        let mut magenta = [120_u8, 120, 120];
        apply_image_adjustments(
            &mut magenta,
            1,
            1,
            3,
            &ImageAdjustments {
                tint: 0.8,
                ..ImageAdjustments::default()
            },
        );
        assert!(magenta[0] > 120 && magenta[2] > 120 && magenta[1] < 120);
    }

    #[test]
    fn color_grading_hsl_curves_wheels_and_masks_work() {
        use crate::timeline::{ColorCurves, ColorWheel, ColorWheels, HslBand, MaskMode, MaskShape};

        // 1. HSL: boosting saturation on red band leaves blue pixel untouched while desaturating red pixel
        let mut adj_hsl = ImageAdjustments::default();
        adj_hsl.hsl[0] = HslBand {
            hue: 0.0,
            saturation: -1.0,
            luminance: 0.0,
        };
        let mut red_px = [220_u8, 40, 40];
        let mut blue_px = [40_u8, 40, 220];
        apply_image_adjustments(&mut red_px, 1, 1, 3, &adj_hsl);
        apply_image_adjustments(&mut blue_px, 1, 1, 3, &adj_hsl);
        assert!((i16::from(red_px[0]) - i16::from(red_px[1])).abs() <= 2);
        assert_eq!(blue_px, [40, 40, 220]);

        // 2. Curves: lifting midtone on luma raises mid-gray while keeping black/white anchored
        let mut adj_curve = ImageAdjustments::default();
        adj_curve.curves = ColorCurves {
            luma: vec![[0.0, 0.0], [0.5, 0.75], [1.0, 1.0]],
            ..ColorCurves::default()
        };
        let mut mid = [128_u8, 128, 128];
        apply_image_adjustments(&mut mid, 1, 1, 3, &adj_curve);
        assert!(mid[0] > 175 && mid[1] > 175 && mid[2] > 175);

        // 3. Color wheels: pushing midtones toward +x (red) shifts gray warmer red
        let mut adj_wheel = ImageAdjustments::default();
        adj_wheel.wheels = ColorWheels {
            midtones: ColorWheel {
                x: 0.9,
                y: 0.0,
                luma: 0.0,
            },
            ..ColorWheels::default()
        };
        let mut gray = [128_u8, 128, 128];
        apply_image_adjustments(&mut gray, 1, 1, 3, &adj_wheel);
        assert!(gray[0] > gray[1] && gray[0] > gray[2]);

        // 4. Color mask: Circle at center only grades center pixel, leaving corner unchanged
        let mut img = vec![120_u8; 16 * 16 * 3];
        let mut adj_mask = ImageAdjustments {
            brightness: 0.8,
            ..ImageAdjustments::default()
        };
        adj_mask.mask = ImageMask {
            shape: MaskShape::Circle,
            mode: MaskMode::ColorOnly,
            center_x: 0.0,
            center_y: 0.0,
            width: 0.5,
            height: 0.5,
            rotation: 0.0,
            feather: 0.02,
            invert: false,
        };
        apply_image_adjustments(&mut img, 16, 16, 3, &adj_mask);
        let corner = &img[0..3];
        let center = &img[(8 * 16 + 8) * 3..(8 * 16 + 8) * 3 + 3];
        assert_eq!(corner, &[120, 120, 120]);
        let mut reference = [120_u8; 3];
        let mut unmasked = adj_mask.clone();
        unmasked.mask = ImageMask::default();
        apply_image_adjustments(&mut reference, 1, 1, 3, &unmasked);
        assert!(reference[0] > 120);
        assert!(
            center
                .iter()
                .zip(reference)
                .all(|(c, r)| c.abs_diff(r) <= 1)
        );

        // 5. OpacityCut mask: composites center from overlay while preserving corner of base
        let mut base = vec![30_u8; 16 * 16 * 3];
        let ov = vec![230_u8; 16 * 16 * 3];
        let mut cut = adj_mask.mask;
        cut.mode = MaskMode::OpacityCut;
        composite_layer_over(&mut base, 16, 16, &ov, 16, 16, 0.0, 0.0, 1.0, 3, Some(cut));
        assert_eq!(&base[0..3], &[30, 30, 30]);
        assert!(base[(8 * 16 + 8) * 3] > 210);

        // 6. Contrast-adaptive sharpening enhances an edge without disturbing flat areas
        let mut sharp_buf = vec![100_u8; 7 * 7 * 3];
        for y in 0..7 {
            for x in 4..7 {
                let o = (y * 7 + x) * 3;
                sharp_buf[o] = 160;
                sharp_buf[o + 1] = 160;
                sharp_buf[o + 2] = 160;
            }
        }
        let sharp_adj = ImageAdjustments {
            sharpness: 0.7,
            ..ImageAdjustments::default()
        };
        apply_image_adjustments(&mut sharp_buf, 7, 7, 3, &sharp_adj);
        let flat_px = sharp_buf[(3 * 7 + 1) * 3];
        let dark_edge = sharp_buf[(3 * 7 + 3) * 3];
        let bright_edge = sharp_buf[(3 * 7 + 4) * 3];
        assert_eq!(flat_px, 100, "Sharpening must not alter flat regions");
        assert!(
            dark_edge < 100 && bright_edge > 160,
            "Sharpening must boost edge contrast (dark={dark_edge}, bright={bright_edge})"
        );

        // 7. Adaptive light balance compresses bright highlights, lifts dark shadows,
        //    preserves pitch-black floor, and leaves well-exposed midtones untouched.
        let mut lb_buf = vec![0_u8; 32 * 32 * 3];
        for y in 0..32 {
            for x in 0..32 {
                let val = match (x < 16, y < 16) {
                    (true, true) => 26_u8,   // deep shadow quadrant
                    (false, true) => 128_u8, // well-exposed midtone quadrant
                    (true, false) => 242_u8, // very bright highlight quadrant
                    (false, false) => 2_u8,  // near-black floor quadrant
                };
                let o = (y * 32 + x) * 3;
                lb_buf[o] = val;
                lb_buf[o + 1] = val;
                lb_buf[o + 2] = val;
            }
        }
        let lb_adj = ImageAdjustments {
            light_balance: 0.85,
            ..ImageAdjustments::default()
        };
        apply_image_adjustments(&mut lb_buf, 32, 32, 3, &lb_adj);
        let sh_px = lb_buf[(6 * 32 + 6) * 3];
        let mid_px = lb_buf[(6 * 32 + 24) * 3];
        let hi_px = lb_buf[(24 * 32 + 6) * 3];
        let blk_px = lb_buf[(24 * 32 + 24) * 3];
        assert!(
            sh_px > 48,
            "Light balance must noticeably lift dark shadows (got {sh_px})"
        );
        assert!(
            hi_px < 220,
            "Light balance must compress harsh highlights (got {hi_px})"
        );
        assert!(
            mid_px.abs_diff(128) <= 3,
            "Light balance must keep well-exposed midtones intact (got {mid_px})"
        );
        assert!(
            blk_px <= 12,
            "Light balance must keep pure black dark without milky haze (got {blk_px})"
        );

        // 8. Edge-preserving denoise reduces grain variance in flat noisy areas while keeping sharp edges
        let mut dn_buf = vec![0_u8; 16 * 16 * 3];
        for y in 0..16 {
            for x in 0..16 {
                let o = (y * 16 + x) * 3;
                if x < 8 {
                    let jitter: i32 = if (x + y) % 2 == 0 { 14 } else { -14 };
                    dn_buf[o] = (60 + jitter) as u8;
                    dn_buf[o + 1] = (60 - jitter) as u8;
                    dn_buf[o + 2] = (60 + jitter) as u8;
                } else {
                    dn_buf[o] = 220;
                    dn_buf[o + 1] = 220;
                    dn_buf[o + 2] = 220;
                }
            }
        }
        let dn_adj = ImageAdjustments {
            denoise: 0.75,
            ..ImageAdjustments::default()
        };
        apply_image_adjustments(&mut dn_buf, 16, 16, 3, &dn_adj);
        let p_a = dn_buf[(8 * 16 + 3) * 3];
        let p_b = dn_buf[(8 * 16 + 4) * 3];
        let edge_left = dn_buf[(8 * 16 + 7) * 3];
        let edge_right = dn_buf[(8 * 16 + 8) * 3];
        assert!(
            p_a.abs_diff(p_b) < 12,
            "Denoise must smooth checkerboard grain (got {p_a} vs {p_b})"
        );
        assert!(
            edge_right.saturating_sub(edge_left) > 120,
            "Denoise must preserve sharp high-contrast edges (left={edge_left}, right={edge_right})"
        );
    }
}
