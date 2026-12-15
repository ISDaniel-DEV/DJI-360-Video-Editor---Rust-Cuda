use std::{
    collections::VecDeque,
    ffi::OsString,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use image::RgbImage;
use prost::Message;

use crate::{
    motion::{Motion, Rotation},
    projection::Lens,
};

struct Nv12Buffer {
    data: Vec<u8>,
    pool: Option<SyncSender<Vec<u8>>>,
}

impl PartialEq for Nv12Buffer {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

impl Drop for Nv12Buffer {
    fn drop(&mut self) {
        if let Some(pool) = &self.pool {
            let data = std::mem::take(&mut self.data);
            if !data.is_empty() {
                let _ = pool.try_send(data);
            }
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Nv12Frame {
    width: u32,
    height: u32,
    buf: Arc<Nv12Buffer>,
}

impl Nv12Frame {
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf.data
    }
}

#[derive(Clone, PartialEq)]
pub struct P010Frame {
    width: u32,
    height: u32,
    buf: Arc<Nv12Buffer>,
}

impl P010Frame {
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf.data
    }
}

#[derive(Clone, PartialEq)]
pub enum VideoFrame {
    #[cfg_attr(not(test), allow(dead_code))]
    Rgb24(RgbImage),
    Nv12(Nv12Frame),
    P010(P010Frame),
}

#[inline]
fn catmull_rom_weights(t: f32) -> [f32; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        -0.5 * t3 + t2 - 0.5 * t,
        1.5 * t3 - 2.5 * t2 + 1.0,
        -1.5 * t3 + 2.0 * t2 + 0.5 * t,
        0.5 * t3 - 0.5 * t2,
    ]
}

#[inline]
fn read_p010_sample(data: &[u8], elem_idx: usize) -> f32 {
    let off = elem_idx * 2;
    let raw = u16::from_le_bytes([data[off], data[off + 1]]);
    f32::from(raw >> 6) * 0.25
}

impl VideoFrame {
    #[cfg(test)]
    pub fn from_nv12(width: u32, height: u32, data: Vec<u8>) -> Result<Self> {
        ensure!(width >= 4 && width % 4 == 0 && height >= 2 && height % 2 == 0);
        let expected = width as usize * height as usize * 3 / 2;
        ensure!(data.len() == expected, "Tamaño NV12 inválido");
        Ok(Self::Nv12(Nv12Frame {
            width,
            height,
            buf: Arc::new(Nv12Buffer { data, pool: None }),
        }))
    }

    #[cfg(test)]
    pub fn from_p010(width: u32, height: u32, data: Vec<u8>) -> Result<Self> {
        ensure!(width >= 4 && width % 4 == 0 && height >= 2 && height % 2 == 0);
        let expected = width as usize * height as usize * 3;
        ensure!(data.len() == expected, "Tamaño P010 inválido");
        Ok(Self::P010(P010Frame {
            width,
            height,
            buf: Arc::new(Nv12Buffer { data, pool: None }),
        }))
    }

    pub fn width(&self) -> u32 {
        match self {
            Self::Rgb24(img) => img.width(),
            Self::Nv12(f) => f.width,
            Self::P010(f) => f.width,
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            Self::Rgb24(img) => img.height(),
            Self::Nv12(f) => f.height,
            Self::P010(f) => f.height,
        }
    }

    #[cfg(test)]
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width(), self.height())
    }

    /// Format code uploaded to GPU shaders (`basis_forward.w`):
    /// `0` = Rgb24, `1` = Nv12 (8-bit bilinear), `2` = P010 (10-bit Catmull-Rom + luma-guided chroma).
    pub fn format_code(&self) -> u8 {
        match self {
            Self::Rgb24(_) => 0,
            Self::Nv12(_) => 1,
            Self::P010(_) => 2,
        }
    }

    pub fn byte_size(&self) -> usize {
        match self {
            Self::Rgb24(img) => img.as_raw().len(),
            Self::Nv12(f) => f.buf.data.len(),
            Self::P010(f) => f.buf.data.len(),
        }
    }

    #[cfg(test)]
    pub fn as_rgb(&self) -> Option<&RgbImage> {
        match self {
            Self::Rgb24(img) => Some(img),
            Self::Nv12(_) | Self::P010(_) => None,
        }
    }

    pub fn sample_rgb_at(&self, [u, v]: [f32; 2], offset: u32, lens_width: u32) -> [f32; 3] {
        match self {
            Self::Rgb24(img) => {
                let x = u as u32;
                let y = v as u32;
                let dx = u - x as f32;
                let dy = v - y as f32;
                let right = (x + 1).min(lens_width - 1) + offset;
                let below = (y + 1).min(img.height() - 1);
                let x = x + offset;
                let tl = img.get_pixel(x, y).0;
                let tr = img.get_pixel(right, y).0;
                let bl = img.get_pixel(x, below).0;
                let br = img.get_pixel(right, below).0;
                std::array::from_fn(|c| {
                    let top = tl[c] as f32 * (1.0 - dx) + tr[c] as f32 * dx;
                    let bot = bl[c] as f32 * (1.0 - dx) + br[c] as f32 * dx;
                    top * (1.0 - dy) + bot * dy
                })
            }
            Self::Nv12(f) => {
                let stride = f.width as usize;
                let data = &f.buf.data;
                if f.width < 2 || f.height < 2 || data.len() < stride * f.height as usize * 3 / 2 {
                    return [0.0, 0.0, 0.0];
                }
                let actual_lens_w = (f.width / 2).max(1);
                let max_x = lens_width.min(actual_lens_w).max(1) - 1;
                let max_y = f.height - 1;
                let safe_off = offset.min(f.width.saturating_sub(actual_lens_w));
                let x = (u.max(0.0) as u32).min(max_x);
                let y = (v.max(0.0) as u32).min(max_y);
                let dx = (u - x as f32).clamp(0.0, 1.0);
                let dy = (v - y as f32).clamp(0.0, 1.0);
                let x0 = (x + safe_off) as usize;
                let right = ((x + 1).min(max_x) + safe_off) as usize;
                let y0 = y as usize * stride;
                let y1 = (y + 1).min(max_y) as usize * stride;
                let yf = {
                    let top =
                        f32::from(data[y0 + x0]) * (1.0 - dx) + f32::from(data[y0 + right]) * dx;
                    let bot =
                        f32::from(data[y1 + x0]) * (1.0 - dx) + f32::from(data[y1 + right]) * dx;
                    top * (1.0 - dy) + bot * dy
                };

                let cw = (actual_lens_w / 2).max(1);
                let ch = (f.height / 2).max(1);
                let lens_uv_x = (safe_off / 2) as usize;
                let cu = (u * 0.5).clamp(0.0, (cw - 1) as f32);
                let cv = (v * 0.5).clamp(0.0, (ch - 1) as f32);
                let cx0 = cu as u32;
                let cy0 = cv as u32;
                let cdx = cu - cx0 as f32;
                let cdy = cv - cy0 as f32;
                let cx1 = (cx0 + 1).min(cw - 1);
                let cy1 = (cy0 + 1).min(ch - 1);
                let uv_base = stride * f.height as usize;
                let r0 = uv_base + cy0 as usize * stride;
                let r1 = uv_base + cy1 as usize * stride;
                let px0 = (lens_uv_x + cx0 as usize) * 2;
                let px1 = (lens_uv_x + cx1 as usize) * 2;

                let u_top =
                    f32::from(data[r0 + px0]) * (1.0 - cdx) + f32::from(data[r0 + px1]) * cdx;
                let u_bot =
                    f32::from(data[r1 + px0]) * (1.0 - cdx) + f32::from(data[r1 + px1]) * cdx;
                let uf = u_top * (1.0 - cdy) + u_bot * cdy;

                let v_top = f32::from(data[r0 + px0 + 1]) * (1.0 - cdx)
                    + f32::from(data[r0 + px1 + 1]) * cdx;
                let v_bot = f32::from(data[r1 + px0 + 1]) * (1.0 - cdx)
                    + f32::from(data[r1 + px1 + 1]) * cdx;
                let vf = v_top * (1.0 - cdy) + v_bot * cdy;

                // BT.709 limited range (tv, bt709) -> RGB [0, 255]
                let ys = (yf - 16.0) * 1.164_383_6;
                let cb = uf - 128.0;
                let cr = vf - 128.0;
                [
                    (ys + 1.792_741_1 * cr).clamp(0.0, 255.0),
                    (ys - 0.213_248_6 * cb - 0.532_909_3 * cr).clamp(0.0, 255.0),
                    (ys + 2.112_401_8 * cb).clamp(0.0, 255.0),
                ]
            }
            Self::P010(f) => {
                let stride = f.width as usize;
                let data = &f.buf.data;
                if f.width < 2 || f.height < 2 || data.len() < stride * f.height as usize * 3 {
                    return [0.0, 0.0, 0.0];
                }
                let actual_lens_w = (f.width / 2).max(1);
                let max_x = lens_width.min(actual_lens_w).max(1) - 1;
                let max_y = f.height - 1;
                let safe_off = offset.min(f.width.saturating_sub(actual_lens_w));
                let x = (u.max(0.0) as u32).min(max_x);
                let y = (v.max(0.0) as u32).min(max_y);
                let dx = (u - x as f32).clamp(0.0, 1.0);
                let dy = (v - y as f32).clamp(0.0, 1.0);

                // 4x4 Catmull-Rom Bicubic interpolation on 10-bit Y plane
                let xs = [
                    (x.saturating_sub(1) + safe_off) as usize,
                    (x + safe_off) as usize,
                    ((x + 1).min(max_x) + safe_off) as usize,
                    ((x + 2).min(max_x) + safe_off) as usize,
                ];
                let ys_row = [
                    y.saturating_sub(1) as usize * stride,
                    y as usize * stride,
                    (y + 1).min(max_y) as usize * stride,
                    (y + 2).min(max_y) as usize * stride,
                ];
                let wx = catmull_rom_weights(dx);
                let wy = catmull_rom_weights(dy);
                let mut yf = 0.0_f32;
                for r in 0..4 {
                    let row_off = ys_row[r];
                    let row_val = read_p010_sample(data, row_off + xs[0]) * wx[0]
                        + read_p010_sample(data, row_off + xs[1]) * wx[1]
                        + read_p010_sample(data, row_off + xs[2]) * wx[2]
                        + read_p010_sample(data, row_off + xs[3]) * wx[3];
                    yf += row_val * wy[r];
                }
                let yf = yf.clamp(0.0, 255.75);

                // Luma-Guided Chroma (KrigBilateral-lite) on 10-bit 4:2:0 UV plane
                let cw = (actual_lens_w / 2).max(1);
                let ch = (f.height / 2).max(1);
                let lens_uv_x = (safe_off / 2) as usize;
                let cu = (u * 0.5).clamp(0.0, (cw - 1) as f32);
                let cv = (v * 0.5).clamp(0.0, (ch - 1) as f32);
                let cx0 = cu as u32;
                let cy0 = cv as u32;
                let cdx = cu - cx0 as f32;
                let cdy = cv - cy0 as f32;
                let cx1 = (cx0 + 1).min(cw - 1);
                let cy1 = (cy0 + 1).min(ch - 1);

                let uv_base = stride * f.height as usize;
                let r0 = uv_base + cy0 as usize * stride;
                let r1 = uv_base + cy1 as usize * stride;
                let px0 = (lens_uv_x + cx0 as usize) * 2;
                let px1 = (lens_uv_x + cx1 as usize) * 2;

                let ly0 = (cy0 * 2).min(max_y) as usize * stride;
                let ly1 = (cy1 * 2).min(max_y) as usize * stride;
                let lx0 = ((cx0 * 2).min(max_x) + safe_off) as usize;
                let lx1 = ((cx1 * 2).min(max_x) + safe_off) as usize;
                let yl00 = read_p010_sample(data, ly0 + lx0);
                let yl10 = read_p010_sample(data, ly0 + lx1);
                let yl01 = read_p010_sample(data, ly1 + lx0);
                let yl11 = read_p010_sample(data, ly1 + lx1);

                const INV_SIGMA2: f32 = 1.0 / 256.0;
                let d00 = yl00 - yf;
                let d10 = yl10 - yf;
                let d01 = yl01 - yf;
                let d11 = yl11 - yf;
                let w00 = (1.0 - cdx) * (1.0 - cdy) / (1.0 + d00 * d00 * INV_SIGMA2);
                let w10 = cdx * (1.0 - cdy) / (1.0 + d10 * d10 * INV_SIGMA2);
                let w01 = (1.0 - cdx) * cdy / (1.0 + d01 * d01 * INV_SIGMA2);
                let w11 = cdx * cdy / (1.0 + d11 * d11 * INV_SIGMA2);
                let inv_wsum = 1.0 / (w00 + w10 + w01 + w11).max(1.0 / 1_048_576.0);

                let uf = (read_p010_sample(data, r0 + px0) * w00
                    + read_p010_sample(data, r0 + px1) * w10
                    + read_p010_sample(data, r1 + px0) * w01
                    + read_p010_sample(data, r1 + px1) * w11)
                    * inv_wsum;
                let vf = (read_p010_sample(data, r0 + px0 + 1) * w00
                    + read_p010_sample(data, r0 + px1 + 1) * w10
                    + read_p010_sample(data, r1 + px0 + 1) * w01
                    + read_p010_sample(data, r1 + px1 + 1) * w11)
                    * inv_wsum;

                // BT.709 limited range (tv, bt709) -> RGB [0, 255]
                let ys = (yf - 16.0) * 1.164_383_6;
                let cb = uf - 128.0;
                let cr = vf - 128.0;
                [
                    (ys + 1.792_741_1 * cr).clamp(0.0, 255.0),
                    (ys - 0.213_248_6 * cb - 0.532_909_3 * cr).clamp(0.0, 255.0),
                    (ys + 2.112_401_8 * cb).clamp(0.0, 255.0),
                ]
            }
        }
    }
}

#[derive(Clone)]
pub struct Clip {
    pub lenses: [Lens; 2],
    pub frame: VideoFrame,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    pub frames: u32,
    timescale: u32,
    ticks: u32,
}

impl Timing {
    pub fn seconds(self, frame: u32) -> f64 {
        f64::from(frame) * f64::from(self.ticks) / f64::from(self.timescale)
    }

    pub fn period(self) -> Duration {
        Duration::from_secs_f64(self.seconds(1))
    }

    pub fn fps(self) -> String {
        format!("{}/{}", self.timescale, self.ticks)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewQuality {
    Original,
    #[default]
    High,
    Medium,
    Low,
}

impl PreviewQuality {
    pub const ALL: [Self; 4] = [Self::Original, Self::High, Self::Medium, Self::Low];

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original (nativo)",
            Self::High => "Alta (864p)",
            Self::Medium => "Media (640p)",
            Self::Low => "Baja (432p)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::High => "Alta · 864p",
            Self::Medium => "Media · 640p",
            Self::Low => "Baja · 432p",
        }
    }

    pub fn source_max_dim(self) -> u32 {
        match self {
            Self::Original => 3840,
            Self::High => 864,
            Self::Medium => 640,
            Self::Low => 432,
        }
    }

    pub fn viewport_max_dim(self) -> f32 {
        match self {
            Self::Original => 2160.0,
            Self::High => 960.0,
            Self::Medium => 720.0,
            Self::Low => 480.0,
        }
    }
}

pub fn cuda_decode_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let mut command = Command::new(find_ffmpeg());
        command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-f",
                "rawvideo",
                "-pixel_format",
                "nv12",
                "-video_size",
                "64x64",
                "-framerate",
                "30",
                "-i",
                "pipe:0",
                "-vf",
                "hwupload_cuda,scale_cuda=32:32:format=nv12,hwdownload,format=nv12",
                "-frames:v",
                "1",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let Ok(mut child) = command.spawn() else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let frame = vec![0_u8; 64 * 64 * 3 / 2];
            let _ = stdin.write_all(&frame);
        }
        child.wait().is_ok_and(|status| status.success())
    })
}

#[derive(Clone)]
pub struct Source {
    pub color_mode: Option<i32>,
    pub lenses: [Lens; 2],
    raw_lenses: [Lens; 2],
    raw_dimensions: (u32, u32),
    pub timing: Timing,
    pub has_audio: bool,
    pub motion: Option<Arc<Motion>>,
    pub keyframes: Arc<Vec<u32>>,
    preview: (u32, u32),
}

#[derive(Clone)]
pub struct ScrubStrip {
    pub lenses: [Lens; 2],
    /// Sorted list of `(source_frame, frame_pixels, frame_token)` sampled across the clip.
    pub entries: Vec<(u32, VideoFrame, u64)>,
}

impl ScrubStrip {
    pub fn nearest(&self, target_frame: u32) -> Option<(u32, &VideoFrame, u64)> {
        if self.entries.is_empty() {
            return None;
        }
        let idx = self.entries.partition_point(|(f, _, _)| *f < target_frame);
        let chosen = if idx == 0 {
            0
        } else if idx >= self.entries.len() {
            self.entries.len() - 1
        } else {
            let prev = self.entries[idx - 1].0;
            let next = self.entries[idx].0;
            if target_frame.saturating_sub(prev) <= next.saturating_sub(target_frame) {
                idx - 1
            } else {
                idx
            }
        };
        let (f, ref img, tok) = self.entries[chosen];
        Some((f, img, tok))
    }

    pub fn merge_frame(&mut self, frame: u32, vf: VideoFrame, token: u64) {
        let idx = self.entries.partition_point(|(f, _, _)| *f < frame);
        if idx < self.entries.len() && self.entries[idx].0 == frame {
            self.entries[idx] = (frame, vf, token);
        } else {
            self.entries.insert(idx, (frame, vf, token));
        }
    }

    pub fn byte_size(&self) -> usize {
        self.entries.iter().map(|(_, f, _)| f.byte_size()).sum()
    }
}

impl Source {
    #[cfg(test)]
    pub fn synthetic_with_motion(
        lenses: [Lens; 2],
        frames: u32,
        motion: Option<Arc<Motion>>,
    ) -> Self {
        let dims = lenses[0].dimensions;
        Self {
            lenses,
            raw_lenses: lenses,
            raw_dimensions: dims,
            timing: Timing {
                frames,
                timescale: 30,
                ticks: 1,
            },
            has_audio: false,
            color_mode: None,
            motion,
            keyframes: Arc::new((0..frames).step_by(30).collect()),
            preview: dims,
        }
    }

    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_quality(path, PreviewQuality::High)
    }

    pub fn open_with_quality(path: &Path, quality: PreviewQuality) -> Result<Self> {
        let (calibration, tracks, has_audio, motion, digital_focal, color_mode) =
            read_calibration(path)?;
        let mut raw_lenses = [
            Lens::from_calibration(calibration.master.context("Falta la calibración maestra")?)?,
            Lens::from_calibration(
                calibration
                    .slave
                    .context("Falta la calibración secundaria")?,
            )?,
        ];
        for (track, lens) in tracks.iter().rev().zip(&mut raw_lenses) {
            if track.dimensions == (3000, 3000) && lens.dimensions == (3840, 3840) {
                let focal = digital_focal
                    .filter(|value| (800.0..=860.0).contains(value))
                    .context("Falta la distancia focal digital para el modo OSV de 3000 píxeles")?;
                lens.convert_osmo_6k(focal);
            }
            ensure!(
                track.dimensions == lens.dimensions,
                "Esta versión requiere que el fotograma y la calibración tengan el mismo tamaño. Vídeo {} × {}, calibración {} × {}.",
                track.dimensions.0,
                track.dimensions.1,
                lens.dimensions.0,
                lens.dimensions.1
            );
        }
        let [slave, master] = tracks;
        ensure!(
            slave.timing == master.timing && slave.edit == master.edit,
            "Las dos pistas tienen tiempos diferentes. Esta versión requiere pares de fotogramas sincronizados."
        );
        ensure!(
            slave.dimensions == master.dimensions,
            "Las dos lentes tienen tamaños diferentes"
        );
        let mut source = Self {
            lenses: raw_lenses.clone(),
            raw_lenses,
            raw_dimensions: master.dimensions,
            timing: master.timing,
            has_audio,
            color_mode,
            motion: motion.map(Arc::new),
            keyframes: Arc::new(master.keyframes),
            preview: master.dimensions,
        };
        source.set_preview_quality(quality);
        Ok(source)
    }

    pub fn set_preview_quality(&mut self, quality: PreviewQuality) {
        let (width, height) = self.raw_dimensions;
        let max_dim = f64::from(quality.source_max_dim());
        let scale = (max_dim / f64::from(width.max(height))).min(1.0);
        let preview = (
            ((f64::from(width) * scale / 2.0).round() as u32 * 2).max(2),
            ((f64::from(height) * scale / 2.0).round() as u32 * 2).max(2),
        );
        self.preview = preview;
        self.lenses = self.raw_lenses.clone();
        for lens in &mut self.lenses {
            lens.resize(preview);
        }
    }

    pub fn decoder(
        &self,
        path: &Path,
        first: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Decoder> {
        Decoder::start(path, self.preview, self.timing, first, wake)
    }

    /// High-precision 10-bit P010 decoder used for final MP4 exports (preserves native 10-bit HEVC tonal depth).
    pub fn decoder_p010(
        &self,
        path: &Path,
        first: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Decoder> {
        Decoder::start_p010(path, self.preview, self.timing, first, wake)
    }

    fn scaled_lenses_for(&self, max_dim: u32) -> ((u32, u32), [Lens; 2]) {
        let (width, height) = self.raw_dimensions;
        let scale = (f64::from(max_dim) / f64::from(width.max(height))).min(1.0);
        let dims = (
            ((f64::from(width) * scale / 2.0).round() as u32 * 2).max(2),
            ((f64::from(height) * scale / 2.0).round() as u32 * 2).max(2),
        );
        let mut lenses = self.raw_lenses.clone();
        for lens in &mut lenses {
            lens.resize(dims);
        }
        (dims, lenses)
    }

    /// Two-stage progressive scrub strip extractor:
    /// 1) Fast keyframe pass (`-skip_frame nokey`, ~0.5 s) so instant scrubbing works immediately.
    /// 2) Dense ~5 FPS video pass (`select=not(mod(n,step))`, up to 240 frames at `320x320` NV12)
    ///    streamed in batches for clips up to 90 s so dragging feels like smooth live video.
    pub fn extract_scrub_strip_progressive(
        &self,
        path: &Path,
        alloc_token: impl Fn() -> u64,
        mut on_update: impl FnMut(ScrubStrip) -> bool,
    ) -> Result<()> {
        const MAX_SCRUB_FRAMES: usize = 240;
        let ((width, height), lenses) = self.scaled_lenses_for(320);
        let use_cuda = cuda_decode_supported();
        let total_frames = self.timing.frames.max(1);
        let dur_secs = self.timing.seconds(total_frames);
        let src_fps = (1.0 / self.timing.seconds(1)).max(1.0);

        // Stage 1: Fast keyframe pass (~0.5 s)
        let kf_count = self.keyframes.len();
        let kf_stride = if kf_count > MAX_SCRUB_FRAMES {
            kf_count.div_ceil(MAX_SCRUB_FRAMES)
        } else {
            1
        };
        let strip = self.run_scrub_pass(
            path,
            (width, height),
            lenses.clone(),
            use_cuda,
            true,
            kf_stride,
            MAX_SCRUB_FRAMES,
            &alloc_token,
            |i, n| {
                let sampled_kfs: Vec<u32> =
                    self.keyframes.iter().step_by(kf_stride).copied().collect();
                if sampled_kfs.len() == n
                    || (i < sampled_kfs.len() && sampled_kfs.len().abs_diff(n) <= 2)
                {
                    sampled_kfs[i]
                } else if n <= 1 {
                    0
                } else {
                    ((i as u64 * u64::from(total_frames - 1)) / (n as u64 - 1)) as u32
                }
            },
            None,
        )?;
        if !on_update(strip.clone()) {
            return Ok(());
        }

        // Stage 2: Dense 2.5–8 FPS pass for clips <= 90 s (up to 240 frames)
        if dur_secs <= 90.0 {
            let target_fps = (MAX_SCRUB_FRAMES as f64 / dur_secs.max(1.0)).clamp(2.5, 8.0);
            let step = (src_fps / target_fps).round().max(1.0) as usize;
            let avg_gop = if kf_count > 1 {
                total_frames as usize / kf_count
            } else {
                total_frames as usize
            };
            if step * 2 < avg_gop || strip.entries.len() < 40 {
                let stage1_entries = strip.entries.clone();
                let mut dense_entries: Vec<(u32, VideoFrame, u64)> =
                    Vec::with_capacity(MAX_SCRUB_FRAMES);
                let mut pending_batch = 0usize;
                let build_combined = |dense: &[(u32, VideoFrame, u64)], max_dense_f: u32| {
                    let mut entries = dense.to_vec();
                    for (f, vf, tok) in &stage1_entries {
                        if *f > max_dense_f {
                            entries.push((*f, vf.clone(), *tok));
                        }
                    }
                    ScrubStrip {
                        lenses: lenses.clone(),
                        entries,
                    }
                };
                let dense_res = self.run_scrub_pass(
                    path,
                    (width, height),
                    lenses.clone(),
                    use_cuda,
                    false,
                    step,
                    MAX_SCRUB_FRAMES,
                    &alloc_token,
                    |i, _| ((i * step) as u32).min(total_frames - 1),
                    Some(&mut |f_idx: u32, vf: VideoFrame, tok: u64| {
                        if dense_entries
                            .last()
                            .is_some_and(|(last_f, _, _)| *last_f == f_idx)
                        {
                            if let Some(last) = dense_entries.last_mut() {
                                *last = (f_idx, vf, tok);
                            }
                        } else {
                            dense_entries.push((f_idx, vf, tok));
                        }
                        pending_batch += 1;
                        if pending_batch >= 16 {
                            pending_batch = 0;
                            return on_update(build_combined(&dense_entries, f_idx));
                        }
                        true
                    }),
                );
                if dense_res.is_ok() && !dense_entries.is_empty() {
                    let _ = on_update(ScrubStrip {
                        lenses,
                        entries: dense_entries,
                    });
                }
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_scrub_pass(
        &self,
        path: &Path,
        dims: (u32, u32),
        lenses: [Lens; 2],
        use_cuda: bool,
        nokey: bool,
        stride: usize,
        max_frames: usize,
        alloc_token: &impl Fn() -> u64,
        map_frame: impl Fn(usize, usize) -> u32,
        mut on_frame: Option<&mut dyn FnMut(u32, VideoFrame, u64) -> bool>,
    ) -> Result<ScrubStrip> {
        let (width, height) = dims;
        let select_prefix = if stride > 1 {
            format!("select='not(mod(n\\,{stride}))',")
        } else {
            String::new()
        };
        let filters = if use_cuda {
            format!(
                "[0:v:1]{select_prefix}scale_cuda={width}:{height}:format=nv12,hwdownload,format=nv12[m];\
                 [0:v:0]{select_prefix}scale_cuda={width}:{height}:format=nv12,hwdownload,format=nv12[s];\
                 [m][s]hstack=shortest=1[out]"
            )
        } else {
            format!(
                "[0:v:1]{select_prefix}scale={width}:{height}:flags=fast_bilinear,format=nv12[m];\
                 [0:v:0]{select_prefix}scale={width}:{height}:flags=fast_bilinear,format=nv12[s];\
                 [m][s]hstack=shortest=1[out]"
            )
        };
        let mut command = Command::new(find_ffmpeg());
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-noautorotate",
            "-threads",
            if use_cuda { "2" } else { "1" },
            "-filter_complex_threads",
            "1",
        ]);
        if use_cuda {
            command.args(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]);
        } else {
            command.args(["-hwaccel", "auto"]);
        }
        if nokey {
            command.args(["-skip_frame", "nokey"]);
        }
        command
            .arg("-i")
            .arg(path)
            .args([
                "-filter_complex",
                &filters,
                "-map",
                "[out]",
                "-fps_mode",
                "passthrough",
                "-an",
                "-f",
                "rawvideo",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .context("No se pudo iniciar FFmpeg para scrub")?;
        let mut stdout = child
            .stdout
            .take()
            .context("FFmpeg no expuso salida para scrub")?;
        let frame_w = width * 2;
        let byte_len = frame_w as usize * height as usize * 3 / 2;
        let mut raw_frames: Vec<VideoFrame> = Vec::with_capacity(max_frames.min(64));
        let mut idx = 0usize;
        loop {
            if idx >= max_frames + 4 {
                break;
            }
            let mut pixels = vec![0_u8; byte_len];
            match stdout.read_exact(&mut pixels) {
                Ok(()) => {
                    let vf = VideoFrame::Nv12(Nv12Frame {
                        width: frame_w,
                        height,
                        buf: Arc::new(Nv12Buffer {
                            data: pixels,
                            pool: None,
                        }),
                    });
                    if let Some(cb) = on_frame.as_deref_mut() {
                        let f_idx = map_frame(idx, max_frames);
                        let keep_going = cb(f_idx, vf, alloc_token());
                        idx += 1;
                        if !keep_going {
                            break;
                        }
                    } else {
                        raw_frames.push(vf);
                        idx += 1;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        if on_frame.is_some() {
            return Ok(ScrubStrip {
                lenses,
                entries: Vec::new(),
            });
        }
        ensure!(
            !raw_frames.is_empty(),
            "No se extrajeron fotogramas de scrub"
        );
        let total_frames = self.timing.frames.max(1);
        let n = raw_frames.len();
        let mut entries = Vec::with_capacity(n);
        for (i, frame) in raw_frames.into_iter().enumerate() {
            let f_idx = map_frame(i, n).min(total_frames - 1);
            entries.push((f_idx, frame, alloc_token()));
        }
        entries.sort_by_key(|(f, _, _)| *f);
        Ok(ScrubStrip { lenses, entries })
    }

    /// Decodes a single low-res proxy frame (`480x480` per lens NV12) for exact-frame scrub refinement.
    pub fn decode_scrub_frame(&self, path: &Path, frame: u32) -> Result<([Lens; 2], VideoFrame)> {
        let clamped = frame.min(self.timing.frames.saturating_sub(1));
        let ((width, height), lenses) = self.scaled_lenses_for(480);
        let use_cuda = cuda_decode_supported();
        let filters = if use_cuda {
            format!(
                "[0:v:1]scale_cuda={width}:{height}:format=nv12,hwdownload,format=nv12[m];\
                 [0:v:0]scale_cuda={width}:{height}:format=nv12,hwdownload,format=nv12[s];\
                 [m][s]hstack=shortest=1[out]"
            )
        } else {
            format!(
                "[0:v:1]scale={width}:{height}:flags=fast_bilinear,format=nv12[m];\
                 [0:v:0]scale={width}:{height}:flags=fast_bilinear,format=nv12[s];\
                 [m][s]hstack=shortest=1[out]"
            )
        };
        let seek = if clamped == 0 {
            0.0
        } else {
            self.timing.seconds(clamped) - self.timing.seconds(1) * 0.5
        };
        let mut command = Command::new(find_ffmpeg());
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-noautorotate",
            "-threads",
            if use_cuda { "2" } else { "1" },
            "-filter_complex_threads",
            "1",
        ]);
        if use_cuda {
            command.args(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]);
        } else {
            command.args(["-hwaccel", "auto"]);
        }
        if seek > 0.0 {
            command.args(["-ss", &format!("{seek:.6}")]);
        }
        command
            .arg("-i")
            .arg(path)
            .args([
                "-filter_complex",
                &filters,
                "-map",
                "[out]",
                "-frames:v",
                "1",
                "-an",
                "-f",
                "rawvideo",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .context("No se pudo iniciar FFmpeg para scrub puntual")?;
        let mut stdout = child
            .stdout
            .take()
            .context("FFmpeg no expuso salida para scrub puntual")?;
        let frame_w = width * 2;
        let byte_len = frame_w as usize * height as usize * 3 / 2;
        let mut pixels = vec![0_u8; byte_len];
        let res = stdout.read_exact(&mut pixels);
        let _ = child.kill();
        let _ = child.wait();
        res.context("No se pudo decodificar el fotograma de scrub")?;
        Ok((
            lenses,
            VideoFrame::Nv12(Nv12Frame {
                width: frame_w,
                height,
                buf: Arc::new(Nv12Buffer {
                    data: pixels,
                    pool: None,
                }),
            }),
        ))
    }
}

#[cfg(windows)]
fn large_stdout_pipe(size: u32) -> Option<(File, Stdio)> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        security_descriptor: *mut std::ffi::c_void,
        inherit_handle: i32,
    }

    unsafe extern "system" {
        fn CreatePipe(
            read_pipe: *mut *mut std::ffi::c_void,
            write_pipe: *mut *mut std::ffi::c_void,
            security_attributes: *const SecurityAttributes,
            size: u32,
        ) -> i32;
        fn SetHandleInformation(object: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }

    let sa = SecurityAttributes {
        length: std::mem::size_of::<SecurityAttributes>() as u32,
        security_descriptor: std::ptr::null_mut(),
        inherit_handle: 1,
    };
    let mut read_raw = std::ptr::null_mut();
    let mut write_raw = std::ptr::null_mut();
    unsafe {
        if CreatePipe(&mut read_raw, &mut write_raw, &sa, size) == 0 {
            return None;
        }
        let read_owned = OwnedHandle::from_raw_handle(read_raw);
        let write_owned = OwnedHandle::from_raw_handle(write_raw);
        if SetHandleInformation(read_raw, 1, 0) == 0 {
            return None;
        }
        Some((File::from(read_owned), Stdio::from(write_owned)))
    }
}

pub(crate) fn find_ffmpeg() -> OsString {
    if let Some(value) = std::env::var_os("REVERSE_DJI_FFMPEG") {
        return value;
    }
    let exe_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name(exe_name);
        if sibling.is_file() {
            return sibling.into_os_string();
        }
    }
    OsString::from(exe_name)
}

pub struct Decoder {
    child: Option<Child>,
    receiver: Option<Receiver<Result<VideoFrame>>>,
}

impl Decoder {
    pub fn start(
        path: &Path,
        preview: (u32, u32),
        timing: Timing,
        first: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        Self::start_with_format(path, preview, timing, first, false, wake)
    }

    pub fn start_p010(
        path: &Path,
        preview: (u32, u32),
        timing: Timing,
        first: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        Self::start_with_format(path, preview, timing, first, true, wake)
    }

    fn start_with_format(
        path: &Path,
        preview: (u32, u32),
        timing: Timing,
        first: u32,
        p010: bool,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let mut command = Command::new(find_ffmpeg());
        let (width, height) = preview;
        let use_cuda = cuda_decode_supported();
        let filters = if p010 {
            if use_cuda {
                format!(
                    "[0:v:1]scale_cuda={width}:{height}:format=p010,hwdownload,format=p010le[m];\
                     [0:v:0]scale_cuda={width}:{height}:format=p010,hwdownload,format=p010le[s];\
                     [m][s]hstack=shortest=1[out]"
                )
            } else {
                format!(
                    "[0:v:1]scale={width}:{height}:flags=bicubic,format=p010le[m];\
                     [0:v:0]scale={width}:{height}:flags=bicubic,format=p010le[s];\
                     [m][s]hstack=shortest=1[out]"
                )
            }
        } else if use_cuda {
            format!(
                "[0:v:1]scale_cuda={width}:{height}:format=nv12,hwdownload,format=nv12[m];\
                 [0:v:0]scale_cuda={width}:{height}:format=nv12,hwdownload,format=nv12[s];\
                 [m][s]hstack=shortest=1[out]"
            )
        } else {
            format!(
                "[0:v:1]scale={width}:{height}:flags=fast_bilinear,format=nv12[m];\
                 [0:v:0]scale={width}:{height}:flags=fast_bilinear,format=nv12[s];\
                 [m][s]hstack=shortest=1[out]"
            )
        };
        let pix_fmt = if p010 { "p010le" } else { "nv12" };
        // Seek between the requested PTS and its predecessor so time-base rounding
        // cannot make FFmpeg start one frame late.
        let seek = if first == 0 {
            0.0
        } else {
            timing.seconds(first) - timing.seconds(1) * 0.5
        };
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-xerror",
            "-noautorotate",
            "-filter_complex_threads",
            "2",
            "-threads",
            if use_cuda { "2" } else { "0" },
        ]);
        if use_cuda {
            command.args(["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"]);
        } else {
            command.args(["-hwaccel", "auto"]);
        }
        #[cfg(windows)]
        let pipe_pair = large_stdout_pipe(if p010 {
            8 * 1024 * 1024
        } else {
            4 * 1024 * 1024
        });
        #[cfg(not(windows))]
        let pipe_pair: Option<(File, Stdio)> = None;
        let (pipe_reader, stdout_cfg) = match pipe_pair {
            Some((r, w)) => (Some(r), w),
            None => (None, Stdio::piped()),
        };

        command
            .args(["-ss", &format!("{seek:.6}"), "-i"])
            .arg(path)
            .args([
                "-filter_complex",
                &filters,
                "-map",
                "[out]",
                "-fps_mode",
                "passthrough",
                "-frames:v",
                &timing.frames.saturating_sub(first).to_string(),
                "-threads",
                "1",
                "-pix_fmt",
                pix_fmt,
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(stdout_cfg)
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command.spawn().context(
        "No se pudo ejecutar FFmpeg. Coloca ffmpeg junto al visor o configura REVERSE_DJI_FFMPEG.",
    )?;
        let mut stdout: Box<dyn Read + Send> = match pipe_reader {
            Some(file) => Box::new(file),
            None => Box::new(child.stdout.take().unwrap()),
        };
        let mut stderr = child.stderr.take().unwrap();
        let diagnostics = thread::spawn(move || {
            let mut tail = VecDeque::new();
            let mut buffer = [0; 1024];
            while let Ok(count @ 1..) = stderr.read(&mut buffer) {
                tail.extend(&buffer[..count]);
                let excess = tail.len().saturating_sub(4096);
                tail.drain(..excess);
            }
            String::from_utf8_lossy(&tail.make_contiguous())
                .trim()
                .to_owned()
        });
        let (sender, receiver) = mpsc::sync_channel(if p010 { 2 } else { 4 });
        let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<u8>>(if p010 { 3 } else { 6 });
        let frame_w = width * 2;
        let byte_len = if p010 {
            frame_w as usize * height as usize * 3
        } else {
            frame_w as usize * height as usize * 3 / 2
        };
        thread::spawn(move || {
            for index in first..timing.frames {
                let mut pixels = recycle_rx
                    .try_recv()
                    .ok()
                    .filter(|b| b.len() == byte_len)
                    .unwrap_or_else(|| vec![0; byte_len]);
                if let Err(error) = stdout.read_exact(&mut pixels) {
                    if error.kind() == std::io::ErrorKind::UnexpectedEof
                        && index > first
                        && index.saturating_add(4) >= timing.frames
                    {
                        wake();
                        return;
                    }
                    let details = diagnostics.join().unwrap_or_default();
                    let _ = sender.send(Err(anyhow::anyhow!(
                        "FFmpeg se detuvo en el fotograma {index}. {error}. {details}"
                    )));
                    wake();
                    return;
                }
                let buf = Arc::new(Nv12Buffer {
                    data: pixels,
                    pool: Some(recycle_tx.clone()),
                });
                let frame = if p010 {
                    VideoFrame::P010(P010Frame {
                        width: frame_w,
                        height,
                        buf,
                    })
                } else {
                    VideoFrame::Nv12(Nv12Frame {
                        width: frame_w,
                        height,
                        buf,
                    })
                };
                if sender.send(Ok(frame)).is_err() {
                    return;
                }
                wake();
            }
        });
        Ok(Self {
            child: Some(child),
            receiver: Some(receiver),
        })
    }

    pub fn first(&self) -> Result<VideoFrame> {
        self.receiver
            .as_ref()
            .context("El decodificador ya fue cerrado")?
            .recv()
            .context("El decodificador no entregó el primer par")?
    }

    pub fn poll(&self) -> Result<PollFrame> {
        let Some(receiver) = &self.receiver else {
            return Ok(PollFrame::Eof);
        };
        match receiver.try_recv() {
            Ok(frame) => frame.map(PollFrame::Ready),
            Err(TryRecvError::Empty) => Ok(PollFrame::Pending),
            Err(TryRecvError::Disconnected) => Ok(PollFrame::Eof),
        }
    }
}

pub enum PollFrame {
    Ready(VideoFrame),
    Pending,
    Eof,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // Disconnect the channel first so the reader thread unblocks if waiting to send,
        // then reap the child process off the UI thread so rapid seeks/steps never stall Windows.
        drop(self.receiver.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = thread::Builder::new()
                .name("ffmpeg-reap".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}

#[derive(Clone, Copy)]
struct Atom {
    kind: [u8; 4],
    payload: u64,
    end: u64,
}

impl Atom {
    fn children(self, file: &mut File) -> Result<Vec<Self>> {
        let mut start = self.payload;
        let mut atoms = Vec::new();
        while start < self.end {
            ensure!(self.end - start >= 8, "Cabecera ISOBMFF truncada");
            file.seek(SeekFrom::Start(start))?;
            let size32 = read_u32(file)?;
            let mut kind = [0; 4];
            file.read_exact(&mut kind)?;
            let (size, header) = match size32 {
                0 => (self.end - start, 8),
                1 => {
                    ensure!(
                        self.end - start >= 16,
                        "Cabecera ISOBMFF extendida truncada"
                    );
                    (read_u64(file)?, 16)
                }
                _ => (u64::from(size32), 8),
            };
            ensure!(
                size >= header && size <= self.end - start,
                "Tamaño ISOBMFF inválido"
            );
            atoms.push(Self {
                kind,
                payload: start + header,
                end: start + size,
            });
            start += size;
        }
        Ok(atoms)
    }

    fn child(self, file: &mut File, kind: &[u8; 4]) -> Result<Self> {
        self.children(file)?
            .into_iter()
            .find(|atom| &atom.kind == kind)
            .with_context(|| format!("Falta la caja {}", String::from_utf8_lossy(kind)))
    }

    fn seek(self, file: &mut File, offset: u64, length: u64) -> Result<()> {
        ensure!(
            offset <= self.end - self.payload && length <= self.end - self.payload - offset,
            "La tabla ISOBMFF está truncada"
        );
        file.seek(SeekFrom::Start(self.payload + offset))?;
        Ok(())
    }
}

fn read_u32(file: &mut File) -> Result<u32> {
    let mut bytes = [0; 4];
    file.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}

fn read_u64(file: &mut File) -> Result<u64> {
    let mut bytes = [0; 8];
    file.read_exact(&mut bytes)?;
    Ok(u64::from_be_bytes(bytes))
}

fn first_djmd(file: &mut File, tables: Atom, media: &[Atom]) -> Result<Vec<u8>> {
    let sizes = tables.child(file, b"stsz")?;
    sizes.seek(file, 4, 8)?;
    let default_size = read_u32(file)?;
    ensure!(read_u32(file)? > 0, "La pista djmd está vacía");
    let size = if default_size == 0 {
        sizes.seek(file, 12, 4)?;
        read_u32(file)?
    } else {
        default_size
    };
    let offsets = tables
        .children(file)?
        .into_iter()
        .find(|atom| matches!(&atom.kind, b"co64" | b"stco"))
        .context("Falta la tabla de offsets de djmd")?;
    offsets.seek(file, 4, if &offsets.kind == b"co64" { 12 } else { 8 })?;
    ensure!(read_u32(file)? > 0, "La pista djmd no tiene chunks");
    let offset = if &offsets.kind == b"co64" {
        read_u64(file)?
    } else {
        u64::from(read_u32(file)?)
    };
    read_sample(file, media, offset, size)
}

fn read_range_into(
    file: &mut File,
    media: &[Atom],
    offset: u64,
    size: usize,
    out: &mut Vec<u8>,
) -> Result<()> {
    ensure!(
        size > 0
            && size <= 16 * 1024 * 1024
            && media.iter().any(|atom| offset >= atom.payload
                && offset <= atom.end
                && size as u64 <= atom.end - offset),
        "Una muestra djmd no está dentro de mdat o tiene un tamaño inválido"
    );
    file.seek(SeekFrom::Start(offset))?;
    out.resize(size, 0);
    file.read_exact(out)?;
    Ok(())
}

fn read_sample(file: &mut File, media: &[Atom], offset: u64, size: u32) -> Result<Vec<u8>> {
    ensure!(size <= 1024 * 1024, "Muestra djmd demasiado grande");
    let mut bytes = Vec::new();
    read_range_into(file, media, offset, size as usize, &mut bytes)?;
    Ok(bytes)
}

fn read_motion(
    file: &mut File,
    tables: Atom,
    media: &[Atom],
    timing: Timing,
) -> Result<Option<Motion>> {
    let sizes = tables.child(file, b"stsz")?;
    sizes.seek(file, 4, 8)?;
    let constant_size = read_u32(file)?;
    let sample_count = read_u32(file)?;
    if sample_count != timing.frames || sample_count > 300_000 {
        return Ok(None);
    }
    let mut samples = vec![constant_size; sample_count as usize];
    if constant_size == 0 {
        sizes.seek(file, 12, 4 * u64::from(sample_count))?;
        for size in &mut samples {
            *size = read_u32(file)?;
        }
    }
    let offsets = tables
        .children(file)?
        .into_iter()
        .find(|atom| matches!(&atom.kind, b"co64" | b"stco"))
        .context("Faltan offsets djmd")?;
    offsets.seek(file, 4, 4)?;
    let chunk_count = read_u32(file)?;
    ensure!(
        chunk_count > 0 && chunk_count <= sample_count,
        "Conteo de chunks djmd inválido"
    );
    let wide = &offsets.kind == b"co64";
    offsets.seek(file, 8, u64::from(chunk_count) * if wide { 8 } else { 4 })?;
    let chunks = (0..chunk_count)
        .map(|_| {
            if wide {
                read_u64(file)
            } else {
                read_u32(file).map(u64::from)
            }
        })
        .collect::<Result<Vec<_>>>()?;

    let mapping = tables.child(file, b"stsc")?;
    mapping.seek(file, 4, 4)?;
    let entries = read_u32(file)?;
    ensure!(
        (1..=chunk_count).contains(&entries),
        "Mapa stsc de djmd inválido"
    );
    mapping.seek(file, 8, 12 * u64::from(entries))?;
    let runs = (0..entries)
        .map(|_| {
            let first = read_u32(file)?;
            let count = read_u32(file)?;
            let _description = read_u32(file)?;
            ensure!(
                count > 0 && count <= sample_count,
                "Muestras por chunk djmd inválidas"
            );
            Ok((first, count))
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        runs[0].0 == 1
            && runs.last().unwrap().0 <= chunk_count
            && runs.windows(2).all(|pair| pair[0].0 < pair[1].0),
        "Entradas stsc de djmd inválidas"
    );
    let mut orientations = Vec::with_capacity(samples.len());
    let mut chunk_buf = Vec::new();
    let mut index = 0_usize;
    let mut run = 0;
    let mut previous = None;
    for (chunk, offset) in chunks.into_iter().enumerate() {
        if runs
            .get(run + 1)
            .is_some_and(|entry| entry.0 as usize == chunk + 1)
        {
            run += 1;
        }
        let count = runs[run].1 as usize;
        let end_idx = index
            .checked_add(count)
            .context("El mapa djmd excede el total de muestras")?;
        let chunk_samples = samples
            .get(index..end_idx)
            .context("El mapa djmd excede el total de muestras")?;
        let mut total_bytes = 0_usize;
        for &size in chunk_samples {
            ensure!(size > 0 && size <= 1024 * 1024, "Tamaño djmd inválido");
            total_bytes = total_bytes
                .checked_add(size as usize)
                .context("Chunk djmd demasiado grande")?;
        }
        read_range_into(file, media, offset, total_bytes, &mut chunk_buf)?;
        let mut cursor = 0_usize;
        for &size in chunk_samples {
            let next = cursor + size as usize;
            let raw = &chunk_buf[cursor..next];
            cursor = next;
            let product = Product::decode(raw).context("Muestra djmd inválida")?;
            let Some(frame) = product.frame else {
                return Ok(None);
            };
            let Some(timestamp) = frame.header.map(|header| header.timestamp) else {
                return Ok(None);
            };
            if let Some(earlier) = previous {
                let expected = timing.seconds(1) * 1_000_000.0;
                let interval = timestamp.saturating_sub(earlier) as f64;
                if (interval - expected).abs() > expected * 0.4 {
                    return Ok(None);
                }
            }
            previous = Some(timestamp);
            let Some(q) = frame.camera.and_then(|camera| camera.attitude) else {
                return Ok(None);
            };
            let Some(rotation) = Rotation::from_dji_fields(q.w, q.x, q.y, q.z) else {
                return Ok(None);
            };
            orientations.push(rotation);
            index += 1;
        }
    }
    if index != samples.len() {
        return Ok(None);
    }
    Ok(Motion::new(orientations, timing.seconds(1)))
}

struct VideoTrack {
    dimensions: (u32, u32),
    timing: Timing,
    edit: Vec<u8>,
    keyframes: Vec<u32>,
}

fn video_track(file: &mut File, track: Atom, mdia: Atom, tables: Atom) -> Result<VideoTrack> {
    let media_header = mdia.child(file, b"mdhd")?;
    media_header.seek(file, 0, 4)?;
    let version = read_u32(file)? >> 24;
    ensure!(version <= 1, "Versión de mdhd desconocida");
    media_header.seek(file, if version == 0 { 12 } else { 20 }, 4)?;
    let timescale = read_u32(file)?;
    let descriptions = tables.child(file, b"stsd")?;
    descriptions.seek(file, 4, 12)?;
    ensure!(
        read_u32(file)? == 1,
        "La pista tiene varias descripciones de vídeo"
    );
    ensure!(
        read_u32(file)? >= 36,
        "La descripción de vídeo está truncada"
    );
    ensure!(
        matches!(&read_u32(file)?.to_be_bytes(), b"hvc1" | b"hev1"),
        "Se esperan dos pistas HEVC"
    );
    descriptions.seek(file, 40, 4)?;
    let dimensions = read_u32(file)?;
    let dimensions = (dimensions >> 16, dimensions & 0xffff);
    let times = tables.child(file, b"stts")?;
    times.seek(file, 4, 12)?;
    ensure!(
        read_u32(file)? == 1,
        "El visor requiere vídeo con cadencia constante"
    );
    let frames = read_u32(file)?;
    let ticks = read_u32(file)?;
    ensure!(
        frames > 0 && ticks > 0 && timescale > 0,
        "La pista tiene tiempos inválidos"
    );
    ensure!(
        !tables
            .children(file)?
            .iter()
            .any(|atom| &atom.kind == b"ctts"),
        "Esta versión requiere fotogramas sin desplazamiento de composición"
    );

    let mut edit = Vec::new();
    if let Some(edts) = track
        .children(file)?
        .into_iter()
        .find(|atom| &atom.kind == b"edts")
    {
        let elst = edts.child(file, b"elst")?;
        let len = elst.end - elst.payload;
        ensure!(
            matches!(len, 20 | 28),
            "La pista tiene una lista de edición no compatible"
        );
        elst.seek(file, 0, 8)?;
        let version = read_u32(file)? >> 24;
        ensure!(
            read_u32(file)? == 1,
            "La pista contiene varios segmentos de edición"
        );
        let media_time = match (version, len) {
            (0, 20) => {
                elst.seek(file, 12, 8)?;
                u64::from(read_u32(file)?)
            }
            (1, 28) => {
                elst.seek(file, 16, 12)?;
                read_u64(file)?
            }
            _ => bail!("Lista de edición de vídeo incompatible"),
        };
        ensure!(
            media_time == 0 && read_u32(file)? == 0x0001_0000,
            "La pista modifica el reloj de reproducción"
        );
        elst.seek(file, 0, len)?;
        edit.resize(len as usize, 0);
        file.read_exact(&mut edit)?;
    }
    let mut keyframes = Vec::new();
    if let Some(stss) = tables
        .children(file)?
        .into_iter()
        .find(|atom| &atom.kind == b"stss")
    {
        stss.seek(file, 4, 4)?;
        let count = read_u32(file)? as usize;
        keyframes.reserve(count.min(4096));
        for _ in 0..count {
            let sample_1based = read_u32(file)?;
            if sample_1based > 0 {
                keyframes.push(sample_1based - 1);
            }
        }
    }

    Ok(VideoTrack {
        dimensions,
        timing: Timing {
            frames,
            timescale,
            ticks,
        },
        edit,
        keyframes,
    })
}

fn read_calibration(
    path: &Path,
) -> Result<(
    Pano,
    [VideoTrack; 2],
    bool,
    Option<Motion>,
    Option<f32>,
    Option<i32>,
)> {
    let path = path.canonicalize().context("No se pudo abrir el archivo")?;
    let mut file = File::open(path)?;
    let root = Atom {
        kind: *b"root",
        payload: 0,
        end: file.metadata()?.len(),
    };
    let atoms = root.children(&mut file)?;
    let moov = atoms
        .iter()
        .find(|atom| &atom.kind == b"moov")
        .context("Falta la caja moov")?;
    let media: Vec<_> = atoms
        .iter()
        .copied()
        .filter(|atom| &atom.kind == b"mdat")
        .collect();
    let mut tracks = Vec::new();
    let mut calibration = None;
    let mut has_audio = false;
    for track in moov
        .children(&mut file)?
        .into_iter()
        .filter(|atom| &atom.kind == b"trak")
    {
        let mdia = track.child(&mut file, b"mdia")?;
        let hdlr = mdia.child(&mut file, b"hdlr")?;
        hdlr.seek(&mut file, 8, 4)?;
        let handler = read_u32(&mut file)?.to_be_bytes();
        if &handler == b"soun" {
            has_audio = true;
        }
        if !matches!(&handler, b"vide" | b"meta") {
            continue;
        }
        let tables = mdia.child(&mut file, b"minf")?.child(&mut file, b"stbl")?;
        if &handler == b"vide" {
            tracks.push(video_track(&mut file, track, mdia, tables)?);
            continue;
        }
        if calibration.is_some() {
            continue;
        }
        let descriptions = tables.child(&mut file, b"stsd")?;
        descriptions.seek(&mut file, 4, 12)?;
        let count = read_u32(&mut file)?;
        let _entry_size = read_u32(&mut file)?;
        if count == 0 || read_u32(&mut file)?.to_be_bytes() != *b"djmd" {
            continue;
        }
        let bytes = first_djmd(&mut file, tables, &media)?;
        let product = Product::decode(bytes.as_slice()).context("Metadatos djmd incompatibles")?;
        let color_mode = product
            .stream
            .as_ref()
            .and_then(|s| s.color.as_ref())
            .map(|c| c.mode);
        let Some(pano) = product.stream.and_then(|stream| stream.pano) else {
            continue;
        };
        let name = product
            .clip
            .as_ref()
            .and_then(|clip| clip.header.as_ref())
            .map(|header| header.product.as_str());
        ensure!(
            matches!(name, Some("Osmo 360" | "DJI Osmo360")),
            "La calibración está fuera del perfil Osmo 360 compatible con este visor"
        );
        let focal = product
            .clip
            .and_then(|clip| clip.digital_focal)
            .map(|value| value.focal_length);
        calibration = Some((pano, tables, focal, color_mode));
    }
    let (calibration, motion_tables, digital_focal, color_mode) =
        calibration.context("El archivo no contiene calibración compatible en la pista djmd")?;
    let tracks: [VideoTrack; 2] = tracks
        .try_into()
        .map_err(|_| anyhow::anyhow!("Se esperan dos pistas de vídeo HEVC"))?;
    let motion = read_motion(&mut file, motion_tables, &media, tracks[0].timing)
        .ok()
        .flatten();
    Ok((
        calibration,
        tracks,
        has_audio,
        motion,
        digital_focal,
        color_mode,
    ))
}

// Subconjunto validado de oqb101.ProductMeta y dvtm_library.proto.
#[derive(Message)]
struct Product {
    #[prost(message, optional, tag = "1")]
    clip: Option<ClipMeta>,
    #[prost(message, optional, tag = "2")]
    stream: Option<Stream>,
    #[prost(message, optional, tag = "3")]
    frame: Option<FrameMeta>,
}

#[derive(Message)]
struct FrameMeta {
    #[prost(message, optional, tag = "1")]
    header: Option<FrameHeader>,
    #[prost(message, optional, tag = "2")]
    camera: Option<FrameCamera>,
}

#[derive(Message)]
struct FrameHeader {
    #[prost(uint64, tag = "2")]
    timestamp: u64,
}

#[derive(Message)]
struct FrameCamera {
    #[prost(message, optional, tag = "9")]
    attitude: Option<Quaternion>,
}

#[derive(Message)]
struct ClipMeta {
    #[prost(message, optional, tag = "1")]
    header: Option<ClipHeader>,
    #[prost(message, optional, tag = "8")]
    digital_focal: Option<DigitalFocal>,
}

#[derive(Message)]
struct DigitalFocal {
    #[prost(float, tag = "1")]
    focal_length: f32,
}

#[derive(Message)]
struct ClipHeader {
    #[prost(string, tag = "10")]
    product: String,
}

#[derive(Message)]
struct ColorMode {
    #[prost(int32, tag = "1")]
    mode: i32,
}
#[derive(Message)]
struct Stream {
    #[prost(message, optional, tag = "4")]
    color: Option<ColorMode>,
    #[prost(message, optional, tag = "6")]
    pano: Option<Pano>,
}

#[derive(Message)]
struct Pano {
    #[prost(message, optional, tag = "1")]
    slave: Option<Calibration>,
    #[prost(message, optional, tag = "2")]
    master: Option<Calibration>,
}

#[derive(Message)]
pub struct Calibration {
    #[prost(float, tag = "1")]
    pub fx: f32,
    #[prost(float, tag = "2")]
    pub fy: f32,
    #[prost(float, tag = "3")]
    pub cx: f32,
    #[prost(float, tag = "4")]
    pub cy: f32,
    #[prost(float, tag = "5")]
    pub k1: f32,
    #[prost(float, tag = "6")]
    pub k2: f32,
    #[prost(float, tag = "7")]
    pub k3: f32,
    #[prost(float, tag = "8")]
    pub k4: f32,
    #[prost(float, tag = "10")]
    pub width: f32,
    #[prost(float, tag = "11")]
    pub height: f32,
    #[prost(float, tag = "15")]
    pub k5: f32,
    #[prost(float, repeated, tag = "20")]
    pub p: Vec<f32>,
    #[prost(float, repeated, tag = "22")]
    pub occlusion_pt_x: Vec<f32>,
    #[prost(float, repeated, tag = "23")]
    pub occlusion_pt_y: Vec<f32>,
    #[prost(float, tag = "24")]
    pub model: f32,
    #[prost(float, repeated, tag = "27")]
    pub tangent_coeff: Vec<f32>,
    #[prost(message, optional, tag = "28")]
    pub rotation: Option<Quaternion>,
}

#[derive(Message)]
pub struct Quaternion {
    #[prost(float, tag = "1")]
    pub w: f32,
    #[prost(float, tag = "2")]
    pub x: f32,
    #[prost(float, tag = "3")]
    pub y: f32,
    #[prost(float, tag = "4")]
    pub z: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn djmd_stream_profile_is_optional_and_distinct_from_hlg() {
        for mode in [0_u8, 9, 19, 22] {
            let packet = [0x12, 4, 0x22, 2, 0x08, mode];
            let metadata = Product::decode(packet.as_slice()).unwrap();
            assert_eq!(
                metadata.stream.unwrap().color.unwrap().mode,
                i32::from(mode)
            );
        }
        let empty = Product::decode([0x12_u8, 0].as_slice()).unwrap();
        assert!(empty.stream.unwrap().color.is_none());
    }

    #[test]
    #[ignore = "requiere la muestra OSV-002 y FFmpeg"]
    fn opens_6k_with_sensor_crop() -> Result<()> {
        let path =
            std::env::var_os("REVERSE_DJI_TEST_OSV_6K").context("Indica la ruta de OSV-002")?;
        let path = Path::new(&path);
        let source = Source::open(path)?;
        assert!((1.0 / source.timing.seconds(1) - 59.94).abs() < 0.02);
        assert_eq!(
            source.decoder(path, 0, || {})?.first()?.dimensions(),
            (1728, 864)
        );
        Ok(())
    }

    #[test]
    #[ignore = "requiere la muestra OSV-001 y FFmpeg"]
    fn seek_matches_continuous_decode() -> Result<()> {
        let path = std::env::var_os("REVERSE_DJI_TEST_OSV")
            .context("Indica la ruta de OSV-001 en REVERSE_DJI_TEST_OSV")?;
        let path = Path::new(&path);
        let source = Source::open(path)?;
        assert_eq!(source.timing.frames, 628);
        let motion = source
            .motion
            .as_ref()
            .context("OSV-001 debe contener orientación por fotograma")?;
        let corrected = motion
            .correction(0, crate::motion::Stabilization::Horizon)
            .rotate([0.0, 0.0, 1.0]);
        let acceleration = [0.048135_f32, -0.720122, 0.689817];
        let alignment: f32 = corrected
            .into_iter()
            .zip(acceleration)
            .map(|(a, b)| a * b)
            .sum();
        assert!(
            alignment > 0.97,
            "Alineación del cenit con la gravedad observada: {alignment}"
        );
        let continuous = source.decoder(path, 0, || {})?;
        let mut reference = None;
        for _ in 0..=73 {
            reference = Some(continuous.first()?);
        }
        drop(continuous);
        let sought = source.decoder(path, 73, || {})?;
        assert!(
            sought.first()? == reference.unwrap(),
            "El salto no coincide con el par secuencial"
        );
        drop(sought);
        let last = source.decoder(path, source.timing.frames - 1, || {})?;
        assert_eq!(last.first()?.dimensions(), (1728, 864));
        Ok(())
    }

    #[test]
    fn sample_rgb_at_clamps_out_of_bounds_lens_coords() {
        let frame = VideoFrame::from_nv12(1280, 640, vec![128_u8; 1280 * 640 * 3 / 2]).unwrap();
        let px = frame.sample_rgb_at([3500.0, 2613.0], 3840, 3840);
        assert!(px.iter().all(|c| c.is_finite()));
    }
}
