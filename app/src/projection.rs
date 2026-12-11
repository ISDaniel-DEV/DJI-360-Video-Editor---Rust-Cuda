use std::f32::consts::PI;

use anyhow::{Context, Result, ensure};
use bytemuck::{Pod, Zeroable};
use image::RgbImage;
use rayon::prelude::*;

use crate::{
    motion::Rotation,
    osv::{Calibration, Clip},
};

pub const MAX_OCCLUSION_POINTS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StitchOptions {
    pub use_tangent: bool,
    pub use_occlusion: bool,
    pub feather_tenths_deg: u16,
}

impl Default for StitchOptions {
    fn default() -> Self {
        Self {
            use_tangent: false,
            use_occlusion: false,
            feather_tenths_deg: 40, // 4.0°
        }
    }
}

impl StitchOptions {
    pub fn feather_radians(self) -> f32 {
        (f32::from(self.feather_tenths_deg.clamp(5, 160)) * 0.1).to_radians()
    }
}

#[derive(Clone, Copy)]
pub struct Lens {
    pub dimensions: (u32, u32),
    pub focal: [f32; 2],
    pub center: [f32; 2],
    pub radial: [f32; 5],
    pub tangent: [f32; 2],
    pub world_to_lens: [[f32; 3]; 3],
    pub occlusion: [[f32; 2]; MAX_OCCLUSION_POINTS],
    pub occlusion_count: usize,
}

impl Lens {
    pub fn convert_osmo_6k(&mut self, digital_focal: f32) {
        self.center = self
            .center
            .map(|center| 1500.0 + (center - 1920.0) * (3000.0 / 3776.0));
        for pt in &mut self.occlusion[..self.occlusion_count] {
            pt[0] = 1500.0 + (pt[0] - 1920.0) * (3000.0 / 3776.0);
            pt[1] = 1500.0 + (pt[1] - 1920.0) * (3000.0 / 3776.0);
        }
        self.focal = [digital_focal, digital_focal * self.focal[1] / self.focal[0]];
        self.dimensions = (3000, 3000);
    }

    pub fn resize(&mut self, dimensions: (u32, u32)) {
        let factors = [
            dimensions.0 as f32 / self.dimensions.0 as f32,
            dimensions.1 as f32 / self.dimensions.1 as f32,
        ];
        for (axis, factor) in factors.into_iter().enumerate() {
            self.focal[axis] *= factor;
            self.center[axis] = (self.center[axis] + 0.5) * factor - 0.5;
            for pt in &mut self.occlusion[..self.occlusion_count] {
                pt[axis] = (pt[axis] + 0.5) * factor - 0.5;
            }
        }
        self.dimensions = dimensions;
    }

    pub fn from_calibration(value: Calibration) -> Result<Self> {
        ensure!(
            value.model == 8.0,
            "Solo está implementado el modelo de lente 8"
        );
        let focal = [value.fx, value.fy];
        let center = [value.cx, value.cy];
        let radial = [value.k1, value.k2, value.k3, value.k4, value.k5];
        let tangent = if value.tangent_coeff.len() >= 2 {
            [value.tangent_coeff[0], value.tangent_coeff[1]]
        } else if value.p.len() >= 2 {
            [value.p[0], value.p[1]]
        } else {
            [0.0, 0.0]
        };
        ensure!(
            focal.into_iter().all(|v| v.is_finite() && v > 0.0)
                && center.into_iter().chain(radial).all(f32::is_finite)
                && tangent.into_iter().all(f32::is_finite)
                && [value.width, value.height]
                    .into_iter()
                    .all(|v| (2.0..=8192.0).contains(&v) && v.fract() == 0.0),
            "La calibración contiene intrínsecos inválidos"
        );
        let q = value.rotation.context("Falta cam_extri_q")?;
        let norm = (q.w * q.w + q.x * q.x + q.y * q.y + q.z * q.z).sqrt();
        ensure!(
            norm.is_finite() && norm > 0.0,
            "El cuaternión de lente es inválido"
        );
        let [w, x, y, z] = [q.w, q.x, q.y, q.z].map(|v| v / norm);
        let occ_len = value
            .occlusion_pt_x
            .len()
            .min(value.occlusion_pt_y.len())
            .min(MAX_OCCLUSION_POINTS);
        let mut occlusion = [[0.0_f32; 2]; MAX_OCCLUSION_POINTS];
        let mut valid_occ = 0;
        for i in 0..occ_len {
            let ox = value.occlusion_pt_x[i];
            let oy = value.occlusion_pt_y[i];
            if ox.is_finite() && oy.is_finite() {
                occlusion[valid_occ] = [ox, oy];
                valid_occ += 1;
            }
        }
        Ok(Self {
            dimensions: (value.width as u32, value.height as u32),
            focal,
            center,
            radial,
            tangent,
            world_to_lens: [
                [
                    1.0 - 2.0 * (y * y + z * z),
                    2.0 * (x * y - w * z),
                    2.0 * (x * z + w * y),
                ],
                [
                    2.0 * (x * y + w * z),
                    1.0 - 2.0 * (x * x + z * z),
                    2.0 * (y * z - w * x),
                ],
                [
                    2.0 * (x * z - w * y),
                    2.0 * (y * z + w * x),
                    1.0 - 2.0 * (x * x + y * y),
                ],
            ],
            occlusion,
            occlusion_count: valid_occ,
        })
    }

    fn is_occluded(&self, u: f32, v: f32) -> bool {
        if self.occlusion_count < 3 {
            return false;
        }
        let pts = &self.occlusion[..self.occlusion_count];
        let mut inside = false;
        let mut j = pts.len() - 1;
        for i in 0..pts.len() {
            let [xi, yi] = pts[i];
            let [xj, yj] = pts[j];
            if ((yi > v) != (yj > v)) && (u < (xj - xi) * (v - yi) / (yj - yi) + xi) {
                inside = !inside;
            }
            j = i;
        }
        inside
    }

    pub fn project(&self, ray: [f32; 3], options: StitchOptions) -> Option<([f32; 2], f32)> {
        const LIMIT: f32 = 97.59 * PI / 180.0;
        let feather = options.feather_radians();
        let z = dot(self.world_to_lens[2], ray);
        if z <= LIMIT.cos() {
            return None;
        }
        let [x, y] = [
            dot(self.world_to_lens[0], ray),
            dot(self.world_to_lens[1], ray),
        ];
        let rho = (x * x + y * y).sqrt();
        let theta = rho.atan2(z);
        let t2 = theta * theta;
        let [k1, k2, k3, k4, k5] = self.radial;
        let r = theta * (1.0 + t2 * (k1 + t2 * (k2 + t2 * (k3 + t2 * (k4 + t2 * k5)))));
        let factor = if rho > 1e-8 { r / rho } else { 0.0 };
        let mut a = x * factor;
        let mut b = y * factor;
        if options.use_tangent {
            let [p1, p2] = self.tangent;
            let r2 = a * a + b * b;
            let ab2 = 2.0 * a * b;
            let da = p1 * ab2 + p2 * (r2 + 2.0 * a * a);
            let db = p1 * (r2 + 2.0 * b * b) + p2 * ab2;
            a += da;
            b += db;
        }
        let u = self.center[0] + self.focal[0] * a;
        let v = self.center[1] + self.focal[1] * b;
        if !(0.0..=(self.dimensions.0 - 1) as f32).contains(&u)
            || !(0.0..=(self.dimensions.1 - 1) as f32).contains(&v)
        {
            return None;
        }
        if options.use_occlusion && self.is_occluded(u, v) {
            return None;
        }
        let t = ((LIMIT - theta) / feather).clamp(0.0, 1.0);
        Some(([u, v], t * t * (3.0 - 2.0 * t)))
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuLens {
    pub intrinsics: [f32; 4],   // fx, fy, cx, cy
    pub radial_0_3: [f32; 4],   // k1, k2, k3, k4
    pub radial_4_tan: [f32; 4], // k5, p1, p2, 0
    pub row0: [f32; 4],
    pub row1: [f32; 4],
    pub row2: [f32; 4],
    pub occlusion: [[f32; 4]; MAX_OCCLUSION_POINTS / 2], // 2 pts per vec4
}

impl GpuLens {
    pub fn from_lens(lens: &Lens) -> Self {
        let mut occlusion = [[0.0_f32; 4]; MAX_OCCLUSION_POINTS / 2];
        for i in 0..(MAX_OCCLUSION_POINTS / 2) {
            let p0 = lens.occlusion[i * 2];
            let p1 = lens.occlusion[i * 2 + 1];
            occlusion[i] = [p0[0], p0[1], p1[0], p1[1]];
        }
        Self {
            intrinsics: [
                lens.focal[0],
                lens.focal[1],
                lens.center[0],
                lens.center[1],
            ],
            radial_0_3: [
                lens.radial[0],
                lens.radial[1],
                lens.radial[2],
                lens.radial[3],
            ],
            radial_4_tan: [lens.radial[4], lens.tangent[0], lens.tangent[1], 0.0],
            row0: [
                lens.world_to_lens[0][0],
                lens.world_to_lens[0][1],
                lens.world_to_lens[0][2],
                0.0,
            ],
            row1: [
                lens.world_to_lens[1][0],
                lens.world_to_lens[1][1],
                lens.world_to_lens[1][2],
                0.0,
            ],
            row2: [
                lens.world_to_lens[2][0],
                lens.world_to_lens[2][1],
                lens.world_to_lens[2][2],
                0.0,
            ],
            occlusion,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GpuParams {
    pub basis_forward: [f32; 4],
    pub basis_right: [f32; 4],
    pub basis_up: [f32; 4],
    pub cam_flags: [f32; 4],   // scale, aspect, correction, panorama (0/1)
    pub dims: [u32; 4],        // out_w, out_h, lens_w, lens_h
    pub stitch: [f32; 4],      // cos_limit, limit_rad, feather_rad, 0.0
    pub stitch_flags: [u32; 4], // use_tangent, use_occlusion, occ0_count, occ1_count
    pub lenses: [GpuLens; 2],
}

impl GpuParams {
    pub fn build(
        lenses: &[Lens; 2],
        camera: Camera,
        correction: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
    ) -> Self {
        const LIMIT: f32 = 97.59 * PI / 180.0;
        let (forward, roll_right, roll_up) = camera.basis(correction);
        Self {
            basis_forward: [forward[0], forward[1], forward[2], 0.0],
            basis_right: [roll_right[0], roll_right[1], roll_right[2], 0.0],
            basis_up: [roll_up[0], roll_up[1], roll_up[2], 0.0],
            cam_flags: [
                camera.ray_scale(),
                width as f32 / height as f32,
                camera.correction,
                if camera.panorama { 1.0 } else { 0.0 },
            ],
            dims: [
                width as u32,
                height as u32,
                lenses[0].dimensions.0,
                lenses[0].dimensions.1,
            ],
            stitch: [LIMIT.cos(), LIMIT, options.feather_radians(), 0.0],
            stitch_flags: [
                u32::from(options.use_tangent),
                u32::from(options.use_occlusion),
                lenses[0].occlusion_count as u32,
                lenses[1].occlusion_count as u32,
            ],
            lenses: [GpuLens::from_lens(&lenses[0]), GpuLens::from_lens(&lenses[1])],
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub fov: f32,
    pub roll: f32,
    pub correction: f32,
    pub panorama: bool,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            yaw: 0.0,
            pitch: 0.0,
            fov: 80.0,
            roll: 0.0,
            correction: 0.0,
            panorama: false,
        }
    }
}

impl Camera {
    pub fn turn(&mut self, yaw: f32, pitch: f32) {
        self.yaw = (self.yaw + yaw + 180.0).rem_euclid(360.0) - 180.0;
        self.pitch = (self.pitch + pitch).clamp(-89.5, 89.5);
    }

    pub fn zoom(&mut self, factor: f32) {
        if !self.panorama {
            self.fov = (self.fov * factor).clamp(15.0, self.max_fov());
        }
    }

    pub fn max_fov(self) -> f32 {
        (2.0 * (-self.correction).acos().to_degrees() - 2.0).min(350.0)
    }

    pub fn blend(self, next: Self, alpha: f32) -> Self {
        let lerp = |a, b| a + (b - a) * alpha;
        let angle = |a: f32, b: f32| {
            (a + ((b - a + 180.0).rem_euclid(360.0) - 180.0) * alpha + 180.0).rem_euclid(360.0)
                - 180.0
        };
        let mut result = Self {
            yaw: angle(self.yaw, next.yaw),
            pitch: lerp(self.pitch, next.pitch),
            roll: angle(self.roll, next.roll),
            correction: lerp(self.correction, next.correction),
            fov: lerp(self.fov, next.fov),
            panorama: if alpha < 0.5 {
                self.panorama
            } else {
                next.panorama
            },
        };
        result.fov = result.fov.clamp(15.0, result.max_fov());
        result
    }

    pub fn basis(self, correction: Rotation) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let (sy, cy) = self.yaw.to_radians().sin_cos();
        let (sp, cp) = self.pitch.to_radians().sin_cos();
        let forward = correction.rotate([sy * cp, cy * cp, sp]);
        let right = [cy, -sy, 0.0];
        let up = [-sy * sp, -cy * sp, cp];
        let (sin_roll, cos_roll) = self.roll.to_radians().sin_cos();
        let roll_right =
            correction.rotate(std::array::from_fn(|i| right[i] * cos_roll + up[i] * sin_roll));
        let roll_up =
            correction.rotate(std::array::from_fn(|i| up[i] * cos_roll - right[i] * sin_roll));
        (forward, roll_right, roll_up)
    }

    pub fn ray_scale(self) -> f32 {
        let (sine, cosine) = (self.fov.clamp(15.0, self.max_fov()).to_radians() * 0.5).sin_cos();
        sine / (self.correction + cosine)
    }

    fn ray(self, x: f32, y: f32, aspect: f32, scale: f32) -> [f32; 3] {
        if self.panorama {
            let (sin_lon, cos_lon) = (x * PI).sin_cos();
            let (sin_lat, cos_lat) = (y * PI * 0.5).sin_cos();
            return [sin_lon * cos_lat, cos_lon * cos_lat, sin_lat];
        }
        let x = x * scale;
        let y = y * scale / aspect;
        let radius = x.hypot(y);
        let norm = (1.0 + radius * radius).sqrt();
        if self.correction == 0.0 {
            return [x / norm, 1.0 / norm, y / norm];
        }
        if radius == 0.0 {
            return [0.0, 1.0, 0.0];
        }
        let theta = radius.atan() + (radius * self.correction / norm).asin();
        let (sine, cosine) = theta.sin_cos();
        [x / radius * sine, cosine, y / radius * sine]
    }

    pub fn aim_from_screen(&mut self, point: [f32; 2], aspect: f32, gain: f32) {
        let [x, y, z] = self.ray(
            2.0 * point[0] - 1.0,
            1.0 - 2.0 * point[1],
            aspect,
            self.ray_scale(),
        );
        let (sine, cosine) = self.roll.to_radians().sin_cos();
        let right = x * cosine - z * sine;
        let up = x * sine + z * cosine;
        self.turn(
            right.atan2(y).to_degrees() * gain,
            up.atan2(right.hypot(y)).to_degrees() * gain,
        );
    }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sample(frame: &RgbImage, [u, v]: [f32; 2], offset: u32, width: u32) -> [f32; 3] {
    let (x, y) = (u as u32, v as u32);
    let dx = u - x as f32;
    let dy = v - y as f32;
    let (right, below) = (
        (x + 1).min(width - 1) + offset,
        (y + 1).min(frame.height() - 1),
    );
    let x = x + offset;
    let tl = frame.get_pixel(x, y).0;
    let tr = frame.get_pixel(right, y).0;
    let bl = frame.get_pixel(x, below).0;
    let br = frame.get_pixel(right, below).0;
    std::array::from_fn(|c| {
        let top = tl[c] as f32 * (1.0 - dx) + tr[c] as f32 * dx;
        let bottom = bl[c] as f32 * (1.0 - dx) + br[c] as f32 * dx;
        top * (1.0 - dy) + bottom * dy
    })
}

type LensSample = Option<([f32; 2], f32)>;

fn view_pixel(frame: &RgbImage, width: u32, locations: [LensSample; 2]) -> [u8; 3] {
    let mut total = 0.0;
    let mut sum = [0.0; 3];
    for (index, location) in locations.into_iter().enumerate() {
        if let Some((uv, weight)) = location {
            let rgb = sample(frame, uv, index as u32 * width, width);
            total += weight;
            for (dest, value) in sum.iter_mut().zip(rgb) {
                *dest += value * weight;
            }
        }
    }
    if total > 0.0 {
        sum.map(|v| (v / total).round() as u8)
    } else {
        [13, 17, 22]
    }
}

pub struct ViewMap {
    locations: Vec<[LensSample; 2]>,
}

impl ViewMap {
    pub fn oriented(
        clip: &Clip,
        camera: Camera,
        correction: Rotation,
        width: usize,
        height: usize,
    ) -> Self {
        Self::oriented_with_options(
            clip,
            camera,
            correction,
            StitchOptions::default(),
            width,
            height,
        )
    }

    pub fn oriented_with_options(
        clip: &Clip,
        camera: Camera,
        correction: Rotation,
        options: StitchOptions,
        width: usize,
        height: usize,
    ) -> Self {
        let (forward, roll_right, roll_up) = camera.basis(correction);
        let scale = camera.ray_scale();
        let aspect = width as f32 / height as f32;
        let mut locations = vec![[None, None]; width * height];
        locations
            .par_chunks_exact_mut(width)
            .enumerate()
            .for_each(|(row, output)| {
                let y = 1.0 - 2.0 * (row as f32 + 0.5) / height as f32;
                for (col, pixel) in output.iter_mut().enumerate() {
                    let x = 2.0 * (col as f32 + 0.5) / width as f32 - 1.0;
                    let [rx, ry, rz] = camera.ray(x, y, aspect, scale);
                    let ray = std::array::from_fn(|i| {
                        forward[i] * ry + roll_right[i] * rx + roll_up[i] * rz
                    });
                    *pixel = std::array::from_fn(|i| clip.lenses[i].project(ray, options));
                }
            });
        Self { locations }
    }

    pub fn render(&self, clip: &Clip) -> Vec<u8> {
        let mut rgb = vec![0; self.locations.len() * 3];
        let width = clip.lenses[0].dimensions.0;
        rgb.par_chunks_exact_mut(3)
            .zip(&self.locations)
            .for_each(|(pixel, locations)| {
                pixel.copy_from_slice(&view_pixel(&clip.frame, width, *locations));
            });
        rgb
    }

    pub fn render_rgba(&self, clip: &Clip) -> Vec<u8> {
        let mut rgba = vec![0; self.locations.len() * 4];
        let width = clip.lenses[0].dimensions.0;
        rgba.par_chunks_exact_mut(4)
            .zip(&self.locations)
            .for_each(|(pixel, locations)| {
                let [r, g, b] = view_pixel(&clip.frame, width, *locations);
                pixel[0] = r;
                pixel[1] = g;
                pixel[2] = b;
                pixel[3] = 255;
            });
        rgba
    }
}
