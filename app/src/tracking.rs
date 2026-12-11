use crate::{
    motion::Rotation,
    osv::Clip,
    projection::{Camera, ViewMap},
};

const GRID: usize = 9;
const COUNT: usize = GRID * GRID;

pub struct Tracker {
    size: [usize; 2],
    extent: [f32; 2],
    template: [f32; COUNT],
    anchor: [f32; 2],
    position: [f32; 2],
    misses: u8,
}

impl Tracker {
    pub fn from_selection(
        clip: &Clip,
        camera: Camera,
        correction: Rotation,
        aspect: f32,
        center: [f32; 2],
        extent: [f32; 2],
    ) -> Option<Self> {
        let size = [
            (192.0 * aspect.min(1.0)).round() as usize,
            (192.0 / aspect.max(1.0)).round() as usize,
        ];
        let extent = extent.map(|value| value.clamp(0.055, 0.48));
        let image = analysis_frame(clip, camera, correction, size);
        let template = patch(&image, size, center, extent)?;
        Some(Self {
            size,
            extent,
            template,
            anchor: center,
            position: center,
            misses: 0,
        })
    }

    pub fn update(&mut self, clip: &Clip, camera: &mut Camera, correction: Rotation) -> bool {
        let image = analysis_frame(clip, *camera, correction, self.size);
        let Some((point, confidence)) = find(
            &image,
            self.size,
            self.position,
            self.extent,
            &self.template,
        ) else {
            self.misses += 1;
            return self.misses < 5;
        };
        if confidence < 0.62 {
            self.misses += 1;
            return self.misses < 5;
        }
        self.misses = 0;
        let delta = [point[0] - self.anchor[0], point[1] - self.anchor[1]];
        camera.aim_from_screen(
            [0.5 + delta[0], 0.5 + delta[1]],
            self.size[0] as f32 / self.size[1] as f32,
            0.7,
        );
        self.position = [
            self.anchor[0] + delta[0] * 0.3,
            self.anchor[1] + delta[1] * 0.3,
        ];
        true
    }

    pub fn region(&self) -> ([f32; 2], [f32; 2]) {
        (self.position, self.extent)
    }
}

fn analysis_frame(clip: &Clip, camera: Camera, correction: Rotation, size: [usize; 2]) -> Vec<f32> {
    ViewMap::oriented(clip, camera, correction, size[0], size[1])
        .render(clip)
        .chunks_exact(3)
        .map(|px| {
            (54.0 * f32::from(px[0]) + 183.0 * f32::from(px[1]) + 19.0 * f32::from(px[2])) / 256.0
        })
        .collect()
}

fn patch(
    image: &[f32],
    [width, height]: [usize; 2],
    center: [f32; 2],
    extent: [f32; 2],
) -> Option<[f32; COUNT]> {
    if (0..2)
        .any(|axis| center[axis] < extent[axis] * 0.5 || center[axis] + extent[axis] * 0.5 >= 1.0)
    {
        return None;
    }
    let mut values: [f32; COUNT] = std::array::from_fn(|index| {
        let offset = |index: usize| (index as f32 + 0.5) / GRID as f32 - 0.5;
        let x = ((center[0] + offset(index % GRID) * extent[0]) * width as f32) as usize;
        let y = ((center[1] + offset(index / GRID) * extent[1]) * height as f32) as usize;
        image[y * width + x]
    });
    let mean = values.iter().sum::<f32>() / COUNT as f32;
    let mut power = 0.0;
    for value in &mut values {
        *value -= mean;
        power += *value * *value;
    }
    if power < COUNT as f32 * 4.0 {
        return None;
    }
    let norm = power.sqrt();
    Some(values.map(|value| value / norm))
}

fn find(
    image: &[f32],
    size: [usize; 2],
    prior: [f32; 2],
    extent: [f32; 2],
    template: &[f32; COUNT],
) -> Option<([f32; 2], f32)> {
    let origin = [prior[0] * size[0] as f32, prior[1] * size[1] as f32];
    let mut best = None;
    let mut merit = f32::NEG_INFINITY;
    let mut inspect = |point: [f32; 2], dx: i32, dy: i32| {
        let Some(candidate) = patch(image, size, point, extent) else {
            return;
        };
        let confidence = candidate
            .iter()
            .zip(template)
            .map(|(a, b)| a * b)
            .sum::<f32>();
        let score = confidence - 0.00006 * (dx * dx + dy * dy) as f32;
        if score > merit {
            merit = score;
            best = Some((point, confidence, dx, dy));
        }
    };
    for dy in (-24..=24).step_by(2) {
        for dx in (-24..=24).step_by(2) {
            inspect(
                [
                    (origin[0] + dx as f32) / size[0] as f32,
                    (origin[1] + dy as f32) / size[1] as f32,
                ],
                dx,
                dy,
            );
        }
    }
    best.map(|(point, confidence, _, _)| (point, confidence))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_a_displaced_patch() {
        let size = [96, 64];
        let extent = [0.24, 0.28];
        let center = [0.5, 0.5];
        let image: Vec<_> = (0..size[0] * size[1])
            .map(|index| {
                let x = index % size[0];
                let y = index / size[0];
                (x * 53 ^ y * 113 ^ x * y * 23) as u8 as f32
            })
            .collect();
        let template = patch(&image, size, center, extent).unwrap();
        let mut shifted = vec![0.0; image.len()];
        for y in 4..size[1] {
            for x in 6..size[0] {
                shifted[y * size[0] + x] = image[(y - 4) * size[0] + x - 6];
            }
        }
        let (point, confidence) = find(&shifted, size, center, extent, &template).unwrap();
        assert!(confidence > 0.95);
        assert!((point[0] - (0.5 + 6.0 / 96.0)).abs() < 0.015);
        assert!((point[1] - (0.5 + 4.0 / 64.0)).abs() < 0.015);
    }
}
