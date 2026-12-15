use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

use anyhow::{Context, Result, bail, ensure};

/// Standard 3D Look-Up Table (`.cube`) with exact 6-tetrahedron simplex interpolation
/// (DaVinci Resolve / Premiere Pro standard) for banding-free gradients and neutral gray ramps.
#[derive(Clone, Debug)]
pub struct Lut3D {
    pub title: String,
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// Indexed as `r + size * (g + size * b)` per Adobe `.cube` specification (R fastest).
    pub data: Vec<[f32; 3]>,
}

impl Lut3D {
    pub fn from_cube_file(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("No se pudo leer el archivo LUT {}", path.display()))?;
        let mut lut = Self::from_cube_str(&text)
            .with_context(|| format!("Archivo LUT inválido {}", path.display()))?;
        if lut.title.is_empty() {
            lut.title = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "LUT 3D".to_owned());
        }
        Ok(lut)
    }

    pub fn from_cube_str(text: &str) -> Result<Self> {
        let mut title = String::new();
        let mut size = 0usize;
        let mut domain_min = [0.0_f32; 3];
        let mut domain_max = [1.0_f32; 3];
        let mut data: Vec<[f32; 3]> = Vec::new();

        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("TITLE") {
                title = rest.trim().trim_matches('"').to_owned();
                continue;
            }
            if let Some(rest) = line.strip_prefix("LUT_3D_SIZE") {
                size = rest
                    .trim()
                    .parse::<usize>()
                    .context("LUT_3D_SIZE no es un entero válido")?;
                ensure!(
                    (2..=129).contains(&size),
                    "Tamaño de LUT 3D fuera de rango ({size}, admitido 2..=129)"
                );
                data.reserve(size * size * size);
                continue;
            }
            if line.starts_with("LUT_1D_SIZE") {
                bail!("Solo se admiten LUTs 3D (.cube con LUT_3D_SIZE)");
            }
            if let Some(rest) = line.strip_prefix("DOMAIN_MIN") {
                let vals: Vec<f32> = rest
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if vals.len() >= 3 {
                    domain_min = [vals[0], vals[1], vals[2]];
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("DOMAIN_MAX") {
                let vals: Vec<f32> = rest
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if vals.len() >= 3 {
                    domain_max = [vals[0], vals[1], vals[2]];
                }
                continue;
            }
            if line.starts_with("LUT_3D_INPUT_RANGE") {
                let vals: Vec<f32> = line["LUT_3D_INPUT_RANGE".len()..]
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if vals.len() >= 2 {
                    domain_min = [vals[0]; 3];
                    domain_max = [vals[1]; 3];
                }
                continue;
            }

            let mut iter = line.split_whitespace();
            if let (Some(rs), Some(gs), Some(bs)) = (iter.next(), iter.next(), iter.next()) {
                if let (Ok(r), Ok(g), Ok(b)) =
                    (rs.parse::<f32>(), gs.parse::<f32>(), bs.parse::<f32>())
                {
                    data.push([r, g, b]);
                }
            }
        }

        ensure!(
            size >= 2,
            "Falta la cabecera LUT_3D_SIZE en el archivo .cube"
        );
        ensure!(
            (0..3).all(|i| domain_min[i].is_finite()
                && domain_max[i].is_finite()
                && domain_max[i] > domain_min[i]),
            "Dominio de LUT inválido"
        );
        ensure!(
            data.iter().flatten().all(|v| v.is_finite()),
            "La LUT contiene valores no finitos"
        );
        let expected = size * size * size;
        ensure!(
            data.len() == expected,
            "La LUT 3D contiene {} entradas y se esperaban {} ({size}³)",
            data.len(),
            expected
        );

        Ok(Self {
            title,
            size,
            domain_min,
            domain_max,
            data,
        })
    }

    #[inline]
    fn at(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        self.data[r + self.size * (g + self.size * b)]
    }

    /// Evaluates the 3D LUT using exact 6-tetrahedron barycentric interpolation.
    #[inline]
    pub fn sample_tetrahedral(&self, r_in: f32, g_in: f32, b_in: f32) -> [f32; 3] {
        let nr = ((r_in - self.domain_min[0])
            / (self.domain_max[0] - self.domain_min[0]).max(1e-6))
        .clamp(0.0, 1.0);
        let ng = ((g_in - self.domain_min[1])
            / (self.domain_max[1] - self.domain_min[1]).max(1e-6))
        .clamp(0.0, 1.0);
        let nb = ((b_in - self.domain_min[2])
            / (self.domain_max[2] - self.domain_min[2]).max(1e-6))
        .clamp(0.0, 1.0);

        let scale = (self.size - 1) as f32;
        let rx = nr * scale;
        let gx = ng * scale;
        let bx = nb * scale;

        let r0 = (rx.floor() as usize).min(self.size - 2);
        let g0 = (gx.floor() as usize).min(self.size - 2);
        let b0 = (bx.floor() as usize).min(self.size - 2);
        let r1 = r0 + 1;
        let g1 = g0 + 1;
        let b1 = b0 + 1;

        let fr = rx - r0 as f32;
        let fg = gx - g0 as f32;
        let fb = bx - b0 as f32;

        let c000 = self.at(r0, g0, b0);
        let c111 = self.at(r1, g1, b1);

        // Select one of the 6 tetrahedra sharing the main neutral diagonal (0,0,0) -> (1,1,1)
        let (c1, c2, w0, w1, w2, w3) = if fr >= fg {
            if fg >= fb {
                // fr >= fg >= fb: (000), (100), (110), (111)
                (
                    self.at(r1, g0, b0),
                    self.at(r1, g1, b0),
                    1.0 - fr,
                    fr - fg,
                    fg - fb,
                    fb,
                )
            } else if fr >= fb {
                // fr >= fb > fg: (000), (100), (101), (111)
                (
                    self.at(r1, g0, b0),
                    self.at(r1, g0, b1),
                    1.0 - fr,
                    fr - fb,
                    fb - fg,
                    fg,
                )
            } else {
                // fb > fr >= fg: (000), (001), (101), (111)
                (
                    self.at(r0, g0, b1),
                    self.at(r1, g0, b1),
                    1.0 - fb,
                    fb - fr,
                    fr - fg,
                    fg,
                )
            }
        } else if fb > fg {
            // fb > fg > fr: (000), (001), (011), (111)
            (
                self.at(r0, g0, b1),
                self.at(r0, g1, b1),
                1.0 - fb,
                fb - fg,
                fg - fr,
                fr,
            )
        } else if fb > fr {
            // fg >= fb > fr: (000), (010), (011), (111)
            (
                self.at(r0, g1, b0),
                self.at(r0, g1, b1),
                1.0 - fg,
                fg - fb,
                fb - fr,
                fr,
            )
        } else {
            // fg > fr >= fb: (000), (010), (110), (111)
            (
                self.at(r0, g1, b0),
                self.at(r1, g1, b0),
                1.0 - fg,
                fg - fr,
                fr - fb,
                fb,
            )
        };

        [
            c000[0] * w0 + c1[0] * w1 + c2[0] * w2 + c111[0] * w3,
            c000[1] * w0 + c1[1] * w1 + c2[1] * w2 + c111[1] * w3,
            c000[2] * w0 + c1[2] * w1 + c2[2] * w2 + c111[2] * w3,
        ]
    }
}

struct CachedLut {
    mtime: Option<SystemTime>,
    lut: Option<Arc<Lut3D>>,
}

/// Thread-safe cached `.cube` LUT loader (automatically reloads if file mtime changes).
pub fn load_cached_lut(path: &Path) -> Option<Arc<Lut3D>> {
    static CACHE: OnceLock<Mutex<HashMap<String, CachedLut>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = path.to_string_lossy().replace('/', "\\").to_lowercase();
    let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());

    if let Ok(guard) = cache.lock() {
        if let Some(entry) = guard.get(&key) {
            if entry.mtime == mtime {
                return entry.lut.clone();
            }
        }
    }

    let loaded = Lut3D::from_cube_file(path).ok().map(Arc::new);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 32 {
            guard.clear();
        }
        guard.insert(
            key,
            CachedLut {
                mtime,
                lut: loaded.clone(),
            },
        );
    }
    loaded
}

/// Resolve an installed Osmo 360 input LUT locally. Never substitute another
/// camera's transform or distribute DJI assets with the editor.
pub fn osmo_profile() -> Option<&'static Path> {
    use std::path::PathBuf;
    static PROFILE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PROFILE
        .get_or_init(|| {
            if let Some(path) = std::env::var_os("REVERSE_DJI_OSMO_LUT").map(PathBuf::from) {
                return load_cached_lut(&path).map(|_| path);
            }
            let roots = std::env::var_os("ProgramFiles")
                .map(|root| PathBuf::from(root).join("DJI Studio"))
                .into_iter()
                .chain(["C:/DJI Studio", "D:/DJI Studio", "E:/DJI Studio"].map(PathBuf::from));
            for root in roots {
                let Ok(entries) = fs::read_dir(root) else {
                    continue;
                };
                let mut versions: Vec<_> = entries
                    .flatten()
                    .filter_map(|entry| {
                        let version = entry
                            .file_name()
                            .to_str()?
                            .split('.')
                            .map(str::parse::<u32>)
                            .collect::<Result<Vec<_>, _>>()
                            .ok()?;
                        Some((version, entry.path()))
                    })
                    .collect();
                versions.sort_unstable();
                for (_, dir) in versions.into_iter().rev() {
                    let path = dir.join(
                        "filter/LUT/LOG_Osmo360_DLogM/DJI Osmo 360 D-Log M to Rec.709 V1.cube",
                    );
                    if path.is_file() && load_cached_lut(&path).is_some() {
                        return Some(path);
                    }
                }
            }
            None
        })
        .as_deref()
}

/// Analytical DJI D-Log M -> linear Rec.709 scene-referred recovery transform.
/// Restores rich shadow toe, midtone contrast, highlight rolloff, and balanced saturation
/// for flat 10-bit DJI D-Log M recordings (Osmo 360 / Osmo Action / Mini / Air / Mavic).
#[inline]
pub fn dlog_m_to_linear_rec709(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    // Undo D-Log M lifted black floor (~0.072) and compressed logarithmic shoulder into scene-linear
    let inv_curve = |v: f32| -> f32 {
        let x = ((v - 0.055) / 0.915).clamp(0.0, 1.15);
        // Smooth exponential-power curve tuned to map D-Log M middle gray (~0.39) -> linear 0.18
        // while keeping smooth highlight headroom up to ~2.4 linear before Sigmoid rolloff
        let lin = 0.018 * x + 0.162 * (x / 0.365).max(0.0).powf(2.55);
        lin.max(0.0)
    };
    let lr = inv_curve(r);
    let lg = inv_curve(g);
    let lb = inv_curve(b);

    // Subtle DJI D-Log M -> Rec.709 color restoration matrix (recovers muted foliage/skin/sky chrominance)
    let rr = (1.16 * lr - 0.11 * lg - 0.05 * lb).max(0.0);
    let gg = (-0.07 * lr + 1.14 * lg - 0.07 * lb).max(0.0);
    let bb = (-0.03 * lr - 0.10 * lg + 1.13 * lb).max(0.0);
    (rr, gg, bb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tetrahedral_3d_lut_parses_cube_and_preserves_neutral_diagonal() {
        // Build a 3x3x3 identity + warm-tint LUT in standard Adobe .cube format (R fastest)
        let mut cube = String::from(
            "TITLE \"Test Warm\"\nLUT_3D_SIZE 3\nDOMAIN_MIN 0.0 0.0 0.0\nDOMAIN_MAX 1.0 1.0 1.0\n",
        );
        for bi in 0..3 {
            for gi in 0..3 {
                for ri in 0..3 {
                    let r = ri as f32 * 0.5;
                    let g = gi as f32 * 0.5;
                    let b = bi as f32 * 0.5;
                    cube.push_str(&format!("{r:.6} {g:.6} {b:.6}\n"));
                }
            }
        }
        let lut = Lut3D::from_cube_str(&cube).unwrap();
        assert_eq!(lut.title, "Test Warm");
        assert_eq!(lut.size, 3);

        // Identity LUT must interpolate every neutral and non-neutral sample exactly
        for &(r, g, b) in &[
            (0.0, 0.0, 0.0),
            (0.25, 0.25, 0.25),
            (0.73, 0.73, 0.73),
            (0.18, 0.62, 0.91),
            (0.82, 0.31, 0.14),
            (1.0, 1.0, 1.0),
        ] {
            let out = lut.sample_tetrahedral(r, g, b);
            assert!(
                (out[0] - r).abs() < 1e-5 && (out[1] - g).abs() < 1e-5 && (out[2] - b).abs() < 1e-5,
                "Expected ({r},{g},{b}), got {out:?}"
            );
        }
    }

    #[test]
    fn dlog_m_recovery_maps_midgray_near_linear_018_and_boosts_dynamic_contrast() {
        let (mr, mg, mb) = dlog_m_to_linear_rec709(0.39, 0.39, 0.39);
        assert!((mr - 0.18).abs() < 0.05 && (mr - mg).abs() < 1e-4 && (mg - mb).abs() < 1e-4);
        let (dr, _, _) = dlog_m_to_linear_rec709(0.08, 0.08, 0.08);
        let (hr, _, _) = dlog_m_to_linear_rec709(0.88, 0.88, 0.88);
        assert!(dr < 0.01, "D-Log M shadow toe should stay deep dark: {dr}");
        assert!(
            hr > 1.0,
            "D-Log M highlights should retain >1.0 linear headroom: {hr}"
        );
    }
}
