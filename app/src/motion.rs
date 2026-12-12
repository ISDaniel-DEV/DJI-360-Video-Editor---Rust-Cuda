#[derive(Clone, Copy, PartialEq)]
pub struct Rotation([f32; 4]);

impl Rotation {
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 0.0]);

    pub fn raw(self) -> [f32; 4] {
        self.0
    }

    pub fn from_dji_fields(w: f32, x: f32, y: f32, z: f32) -> Option<Self> {
        // The fused samples use file order xyzw and different axes from cam_extri_q.
        // See docs/reverse/stitching-projection/reframe-and-motion.md.
        Self::normalized([z, -x, y, w])
    }

    fn normalized(values: [f32; 4]) -> Option<Self> {
        let length = dot(values, values).sqrt();
        (length > 0.1 && length.is_finite()).then(|| Self(values.map(|value| value / length)))
    }

    fn inverse(self) -> Self {
        let [w, x, y, z] = self.0;
        Self([w, -x, -y, -z])
    }

    fn compose(self, rhs: Self) -> Self {
        let [a, b, c, d] = self.0;
        let [w, x, y, z] = rhs.0;
        Self([
            a * w - b * x - c * y - d * z,
            a * x + b * w + c * z - d * y,
            a * y - b * z + c * w + d * x,
            a * z + b * y - c * x + d * w,
        ])
    }

    pub fn rotate(self, v: [f32; 3]) -> [f32; 3] {
        let [w, x, y, z] = self.0;
        let t = [
            2.0 * (y * v[2] - z * v[1]),
            2.0 * (z * v[0] - x * v[2]),
            2.0 * (x * v[1] - y * v[0]),
        ];
        [
            v[0] + w * t[0] + y * t[2] - z * t[1],
            v[1] + w * t[1] + z * t[0] - x * t[2],
            v[2] + w * t[2] + x * t[1] - y * t[0],
        ]
    }

    fn level_heading(self) -> Self {
        let [x, y, _] = self.rotate([0.0, 1.0, 0.0]);
        let (s, c) = (0.5 * (-x).atan2(y)).sin_cos();
        Self([c, 0.0, 0.0, s])
    }
}

fn dot(a: [f32; 4], b: [f32; 4]) -> f32 {
    a.into_iter().zip(b).map(|(x, y)| x * y).sum()
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Stabilization {
    Off,
    Smooth,
    Horizon,
    #[default]
    Direction,
}

impl Stabilization {
    pub const ALL: [Self; 4] = [Self::Off, Self::Smooth, Self::Horizon, Self::Direction];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Desactivada",
            Self::Smooth => "Suavizar movimiento",
            Self::Horizon => "Nivelar horizonte",
            Self::Direction => "Dirección fija",
        }
    }
}

pub struct Motion {
    orientations: Vec<Rotation>,
    smoothed: Vec<Rotation>,
    heading: Rotation,
}

impl Motion {
    pub fn new(orientations: Vec<Rotation>, period: f64) -> Option<Self> {
        let heading = orientations.first()?.level_heading();
        let radius = (0.42 / period).round().clamp(1.0, 90.0) as usize;
        let smoothed = orientations
            .iter()
            .enumerate()
            .map(|(index, current)| {
                let first = index.saturating_sub(radius);
                let last = index.saturating_add(radius).min(orientations.len() - 1);
                let mut sum = [0.0; 4];
                for (offset, candidate) in orientations[first..=last].iter().enumerate() {
                    let distance = (first + offset).abs_diff(index);
                    let weight = (radius + 1 - distance) as f32
                        * if dot(current.0, candidate.0) < 0.0 {
                            -1.0
                        } else {
                            1.0
                        };
                    for (value, component) in sum.iter_mut().zip(candidate.0) {
                        *value += weight * component;
                    }
                }
                Rotation::normalized(sum).unwrap_or(*current)
            })
            .collect();
        Some(Self {
            orientations,
            smoothed,
            heading,
        })
    }

    pub fn correction(&self, frame: u32, mode: Stabilization) -> Rotation {
        let index = (frame as usize).min(self.orientations.len() - 1);
        let current = self.orientations[index];
        let target = match mode {
            Stabilization::Off => return Rotation::IDENTITY,
            Stabilization::Smooth => self.smoothed[index],
            Stabilization::Horizon => self.smoothed[index].level_heading(),
            Stabilization::Direction => self.heading,
        };
        current.inverse().compose(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_stabilization_is_direction_lock() {
        assert!(Stabilization::default() == Stabilization::Direction);
    }
}
