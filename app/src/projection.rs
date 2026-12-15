use std::f32::consts::PI;

use anyhow::{Context, Result, ensure};
use bytemuck::{Pod, Zeroable};
use rayon::prelude::*;

use crate::{
    motion::Rotation,
    osv::{Calibration, Clip, VideoFrame},
};

pub const MAX_OCCLUSION_POINTS: usize = 16;
pub const SEAM_EDGE_FADE_RAD: f32 = 1.5 * PI / 180.0;
pub const SEAM_LOW_FEATHER_RAD: f32 = 14.0 * PI / 180.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct StitchOptions {
    pub use_tangent: bool,
    pub use_occlusion: bool,
    pub use_seam_align: bool,
    pub feather_tenths_deg: u16,
}

impl Default for StitchOptions {
    fn default() -> Self {
        Self {
            use_tangent: true,
            use_occlusion: false,
            use_seam_align: true,
            feather_tenths_deg: 35, // 3.5° high-freq centered transition (+ 14° low-freq)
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
    pub fn convert_osmo_6k(&mut self, _digital_focal: f32) {
        self.resize((3000, 3000));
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

    pub fn project_raw(
        &self,
        ray: [f32; 3],
        options: StitchOptions,
    ) -> Option<([f32; 2], f32, f32)> {
        const LIMIT: f32 = 97.59 * PI / 180.0;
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
        let occ_w = if options.use_occlusion && self.is_occluded(u, v) {
            0.001_f32
        } else {
            1.0_f32
        };
        let t = ((LIMIT - theta) / SEAM_EDGE_FADE_RAD).clamp(0.0, 1.0);
        let edge_w = t * t * (3.0 - 2.0 * t) * occ_w;
        Some(([u, v], theta, edge_w))
    }

    #[cfg(test)]
    pub fn project(&self, ray: [f32; 3], options: StitchOptions) -> Option<([f32; 2], f32)> {
        self.project_raw(ray, options).map(|(uv, _, w)| (uv, w))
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
            intrinsics: [lens.focal[0], lens.focal[1], lens.center[0], lens.center[1]],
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
    pub cam_flags: [f32; 4],    // scale, aspect, correction, panorama (0/1)
    pub dims: [u32; 4],         // out_w, out_h, lens_w, lens_h
    pub stitch: [f32; 4],       // cos_limit, limit_rad, feather_rad, use_seam_align
    pub stitch_flags: [u32; 4], // use_tangent, use_occlusion, occ0_count, occ1_count
    pub lenses: [GpuLens; 2],   // 448 bytes -> ends at 560
    pub seam_gain: [f32; 4],    // [gain_r, gain_g, gain_b, blur_step_px] -> 576
}

impl GpuParams {
    pub fn build_with_seam(
        lenses: &[Lens; 2],
        camera: Camera,
        correction: Rotation,
        options: StitchOptions,
        seam_gain: [f32; 4],
        width: usize,
        height: usize,
        format_code: u8,
    ) -> Self {
        const LIMIT: f32 = 97.59 * PI / 180.0;
        let (forward, roll_right, roll_up) = camera.basis(correction);
        Self {
            basis_forward: [forward[0], forward[1], forward[2], f32::from(format_code)],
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
            stitch: [
                LIMIT.cos(),
                LIMIT,
                options.feather_radians(),
                if options.use_seam_align { 1.0 } else { 0.0 },
            ],
            stitch_flags: [
                u32::from(options.use_tangent),
                u32::from(options.use_occlusion),
                lenses[0].occlusion_count as u32,
                lenses[1].occlusion_count as u32,
            ],
            lenses: [
                GpuLens::from_lens(&lenses[0]),
                GpuLens::from_lens(&lenses[1]),
            ],
            seam_gain: [
                seam_gain[0],
                seam_gain[1],
                seam_gain[2],
                (lenses[0].dimensions.0 as f32 * 0.004).max(2.0),
            ],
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
            fov: 130.0,
            roll: 0.0,
            correction: 0.5,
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
        let roll_right = correction.rotate(std::array::from_fn(|i| {
            right[i] * cos_roll + up[i] * sin_roll
        }));
        let roll_up = correction.rotate(std::array::from_fn(|i| {
            up[i] * cos_roll - right[i] * sin_roll
        }));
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

fn sample(frame: &VideoFrame, [u, v]: [f32; 2], offset: u32, width: u32) -> [f32; 3] {
    frame.sample_rgb_at([u, v], offset, width)
}

pub fn compute_seam_gain(clip: &Clip, options: StitchOptions) -> [f32; 4] {
    if !options.use_seam_align {
        return [1.0, 1.0, 1.0, 0.0];
    }
    let w = clip.lenses[0].dimensions.0;
    let mut sum0 = [0.0_f64; 3];
    let mut sum1 = [0.0_f64; 3];
    let mut count = 0_usize;
    // Sample unobstructed equatorial ring from -115° to +115° around top (+Z), avoiding nadir stick
    for phi_idx in 0..46 {
        let phi = ((phi_idx as f32 - 22.5) * 5.0).to_radians();
        for yaw_deg in [-1.5_f32, 0.0, 1.5] {
            let y = yaw_deg.to_radians();
            let ray = [phi.sin() * y.cos(), y.sin(), phi.cos() * y.cos()];
            if let (Some((uv0, _, e0)), Some((uv1, _, e1))) = (
                clip.lenses[0].project_raw(ray, options),
                clip.lenses[1].project_raw(ray, options),
            ) {
                if e0 > 0.5 && e1 > 0.5 {
                    let c0 = sample(&clip.frame, uv0, 0, w);
                    let c1 = sample(&clip.frame, uv1, w, w);
                    for k in 0..3 {
                        sum0[k] += f64::from(c0[k]);
                        sum1[k] += f64::from(c1[k]);
                    }
                    count += 1;
                }
            }
        }
    }
    if count < 12 {
        return [1.0, 1.0, 1.0, 1.0];
    }
    [
        if sum1[0] > 50.0 && sum0[0] > 50.0 {
            ((sum0[0] / sum1[0]).sqrt() as f32).clamp(0.85, 1.18)
        } else {
            1.0
        },
        if sum1[1] > 50.0 && sum0[1] > 50.0 {
            ((sum0[1] / sum1[1]).sqrt() as f32).clamp(0.85, 1.18)
        } else {
            1.0
        },
        if sum1[2] > 50.0 && sum0[2] > 50.0 {
            ((sum0[2] / sum1[2]).sqrt() as f32).clamp(0.85, 1.18)
        } else {
            1.0
        },
        1.0,
    ]
}

fn sample_lowpass(
    frame: &VideoFrame,
    [u, v]: [f32; 2],
    offset: u32,
    width: u32,
    bs: f32,
) -> [f32; 3] {
    let max_x = (width - 1) as f32;
    let max_y = (frame.height() - 1) as f32;
    let a = sample(frame, [(u - bs).max(0.0), v], offset, width);
    let b = sample(frame, [(u + bs).min(max_x), v], offset, width);
    let c = sample(frame, [u, (v - bs).max(0.0)], offset, width);
    let d = sample(frame, [u, (v + bs).min(max_y)], offset, width);
    std::array::from_fn(|k| 0.25 * (a[k] + b[k] + c[k] + d[k]))
}

type RawProj = Option<([f32; 2], f32, f32)>;

fn smooth01(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

fn apply_gain(rgb: &mut [f32; 3], gain: [f32; 4], is_lens0: bool, fade: f32) {
    if gain[3] <= 0.5 || fade <= 0.0 {
        return;
    }
    for k in 0..3 {
        let target = if is_lens0 { 1.0 / gain[k] } else { gain[k] };
        rgb[k] *= 1.0 + (target - 1.0) * fade;
    }
}

fn view_pixel(
    frame: &VideoFrame,
    width: u32,
    pair: [RawProj; 2],
    feather: f32,
    gain: [f32; 4],
) -> [f32; 3] {
    match pair {
        [Some((uv0, th0, e0)), Some((uv1, th1, e1))] => {
            let d = th1 - th0;
            let low_feather = feather.max(SEAM_LOW_FEATHER_RAD);
            let s_high = smooth01(0.5 + 0.5 * d / feather);
            let s_low = smooth01(0.5 + 0.5 * d / low_feather);
            let wh0 = s_high * e0;
            let wh1 = (1.0 - s_high) * e1;
            let wl0 = s_low * e0;
            let wl1 = (1.0 - s_low) * e1;
            let tot_h = wh0 + wh1;
            let tot_l = wl0 + wl1;
            let w_low_eff = if tot_l > 0.0 { wl0 / tot_l } else { 0.5 };
            let w_high_eff = if tot_h > 0.0 { wh0 / tot_h } else { 0.5 };
            let fade = 4.0 * w_low_eff * (1.0 - w_low_eff);

            let mut c0 = sample(frame, uv0, 0, width);
            let mut c1 = sample(frame, uv1, width, width);
            apply_gain(&mut c0, gain, true, fade);
            apply_gain(&mut c1, gain, false, fade);

            let out = if w_low_eff > 0.005 && w_low_eff < 0.995 {
                let bs = (width as f32 * 0.004).max(2.0);
                let mut l0 = sample_lowpass(frame, uv0, 0, width, bs);
                let mut l1 = sample_lowpass(frame, uv1, width, width, bs);
                apply_gain(&mut l0, gain, true, fade);
                apply_gain(&mut l1, gain, false, fade);
                std::array::from_fn(|k| {
                    let h0 = c0[k] - l0[k];
                    let h1 = c1[k] - l1[k];
                    let low = l0[k] * w_low_eff + l1[k] * (1.0 - w_low_eff);
                    let high = h0 * w_high_eff + h1 * (1.0 - w_high_eff);
                    low + high
                })
            } else {
                std::array::from_fn(|k| c0[k] * w_high_eff + c1[k] * (1.0 - w_high_eff))
            };
            out
        }
        [Some((uv0, _, e0)), None] if e0 > 0.0 => sample(frame, uv0, 0, width),
        [None, Some((uv1, _, e1))] if e1 > 0.0 => sample(frame, uv1, width, width),
        _ => [13.0, 17.0, 22.0],
    }
}

pub struct ViewMap {
    locations: Vec<[RawProj; 2]>,
    feather: f32,
    seam_gain: [f32; 4],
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
        let seam_gain = compute_seam_gain(clip, options);
        Self::oriented_with_seam(clip, camera, correction, options, seam_gain, width, height)
    }

    pub fn oriented_with_seam(
        clip: &Clip,
        camera: Camera,
        correction: Rotation,
        options: StitchOptions,
        seam_gain: [f32; 4],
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
                    *pixel = [
                        clip.lenses[0].project_raw(ray, options),
                        clip.lenses[1].project_raw(ray, options),
                    ];
                }
            });
        Self {
            locations,
            feather: options.feather_radians(),
            seam_gain,
        }
    }

    pub fn render(&self, clip: &Clip) -> Vec<u8> {
        let mut rgb = vec![0; self.locations.len() * 3];
        let width = clip.lenses[0].dimensions.0;
        rgb.par_chunks_exact_mut(3)
            .zip(&self.locations)
            .for_each(|(pixel, pair)| {
                pixel.copy_from_slice(
                    &view_pixel(&clip.frame, width, *pair, self.feather, self.seam_gain)
                        .map(|v| v.round() as u8),
                );
            });
        rgb
    }

    pub fn render_packed(&self, clip: &Clip, wide: bool) -> Vec<u8> {
        let mut rgba = vec![0; self.locations.len() * 4];
        let width = clip.lenses[0].dimensions.0;
        rgba.par_chunks_exact_mut(4)
            .zip(&self.locations)
            .for_each(|(pixel, pair)| {
                let [r, g, b] = view_pixel(&clip.frame, width, *pair, self.feather, self.seam_gain);
                if wide {
                    let [r, g, b] =
                        [r, g, b].map(|v| (v.clamp(0.0, 255.0) * (1023.0 / 255.0)).round() as u32);
                    pixel.copy_from_slice(&(r | g << 10 | b << 20).to_le_bytes());
                } else {
                    pixel.copy_from_slice(&[
                        r.round() as u8,
                        g.round() as u8,
                        b.round() as u8,
                        255,
                    ]);
                }
            });
        rgba
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seam_metrics(clip: &Clip, tan_sign: f32, tan_swap: bool) -> (f32, f32, [f32; 3], f32) {
        let mut lenses = clip.lenses;
        if tan_swap {
            for l in &mut lenses {
                l.tangent = [l.tangent[1], l.tangent[0]];
            }
        }
        for l in &mut lenses {
            l.tangent[0] *= tan_sign;
            l.tangent[1] *= tan_sign;
        }
        let opts = StitchOptions {
            use_tangent: tan_sign != 0.0,
            use_occlusion: true,
            use_seam_align: true,
            feather_tenths_deg: 30,
        };
        let w = lenses[0].dimensions.0;
        let mut sad = 0.0_f64;
        let mut count = 0_usize;
        let mut sum0 = [0.0_f64; 3];
        let mut sum1 = [0.0_f64; 3];
        let mut best_shift_mad = 0.0_f64;
        let mut best_bins = 0_usize;

        // Sample upper & side seam ring (avoid nadir camera body)
        for phi_idx in 0..72 {
            let phi = (phi_idx as f32 - 36.0) * 3.5_f32.to_radians(); // ~-126 deg to +126 deg around top (+Z)
            let mut bin_sad = [0.0_f64; 17];
            let mut bin_cnt = 0_usize;
            for step in -4..=4 {
                let yaw_off = (step as f32 * 0.5).to_radians();
                // Equatorial seam plane y ≈ 0 -> ray = [sin(phi)*cos(yaw), sin(yaw), cos(phi)*cos(yaw)]
                let ray = [
                    phi.sin() * yaw_off.cos(),
                    yaw_off.sin(),
                    phi.cos() * yaw_off.cos(),
                ];
                if let (Some((uv0, _)), Some((uv1, _))) =
                    (lenses[0].project(ray, opts), lenses[1].project(ray, opts))
                {
                    let c0 = sample(&clip.frame, uv0, 0, w);
                    let c1 = sample(&clip.frame, uv1, w, w);
                    for k in 0..3 {
                        sum0[k] += f64::from(c0[k]);
                        sum1[k] += f64::from(c1[k]);
                        sad += f64::from((c0[k] - c1[k]).abs());
                    }
                    count += 1;
                    // Also check shifted d_yaw alignment (-8..+8 * 0.25 deg)
                    for (si, sh) in (-8..=8).enumerate() {
                        let y1 = yaw_off + (sh as f32 * 0.25).to_radians();
                        let ray1 = [phi.sin() * y1.cos(), y1.sin(), phi.cos() * y1.cos()];
                        if let Some((s_uv1, _)) = lenses[1].project(ray1, opts) {
                            let s_c1 = sample(&clip.frame, s_uv1, w, w);
                            let diff = (c0[0] - s_c1[0]).abs()
                                + (c0[1] - s_c1[1]).abs()
                                + (c0[2] - s_c1[2]).abs();
                            bin_sad[si] += f64::from(diff);
                        }
                    }
                    bin_cnt += 1;
                }
            }
            if bin_cnt > 0 {
                let min_s = bin_sad.iter().copied().fold(f64::INFINITY, f64::min);
                best_shift_mad += min_s / (bin_cnt * 3) as f64;
                best_bins += 1;
            }
        }
        let mad = if count > 0 {
            (sad / (count * 3) as f64) as f32
        } else {
            999.0
        };
        let gains = std::array::from_fn(|k| {
            if sum1[k] > 1.0 {
                (sum0[k] / sum1[k]) as f32
            } else {
                1.0
            }
        });
        let aligned_mad = if best_bins > 0 {
            (best_shift_mad / best_bins as f64) as f32
        } else {
            999.0
        };
        (mad, aligned_mad, gains, count as f32)
    }

    #[test]
    #[ignore = "diagnostico de costura con OSV-001 y OSV-002"]
    fn diagnose_seam_alignment_on_osv() -> Result<()> {
        for (label, var) in [
            ("OSV-001", "REVERSE_DJI_TEST_OSV"),
            ("OSV-002", "REVERSE_DJI_TEST_OSV_6K"),
        ] {
            let path = std::path::PathBuf::from(std::env::var_os(var).context(var)?);
            let source = crate::osv::Source::open(&path)?;
            for frame_idx in [0_u32, 60] {
                let dec = source.decoder(&path, frame_idx, || {})?;
                let clip = Clip {
                    lenses: source.lenses,
                    frame: dec.first()?,
                };
                for (name, sign, swap) in [("no_tan", 0.0, false), ("brown+ ", 1.0, false)] {
                    let (mad, aligned, gains, cnt) = seam_metrics(&clip, sign, swap);
                    eprintln!(
                        "{label} f={frame_idx:03} {name}: raw_MAD={mad:.2}, flow_MAD={aligned:.2}, L0/L1=[{:.3},{:.3},{:.3}] samples={cnt}",
                        gains[0], gains[1], gains[2]
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn default_camera_uses_130_fov_and_half_correction() {
        let cam = Camera::default();
        assert!((cam.fov - 130.0).abs() < 1e-4);
        assert!((cam.correction - 0.5).abs() < 1e-4);
        assert!(cam.fov <= cam.max_fov());
    }
}
