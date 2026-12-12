use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredOsv {
    pub path: PathBuf,
    pub folder: String,
    pub size_bytes: u64,
    pub modified_secs: u64,
}

#[derive(Clone)]
pub struct OsvPreview {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub duration_secs: Option<f64>,
}

fn read_be_u32(file: &mut File) -> Option<u32> {
    let mut b = [0_u8; 4];
    file.read_exact(&mut b).ok()?;
    Some(u32::from_be_bytes(b))
}

fn read_be_u64(file: &mut File) -> Option<u64> {
    let mut b = [0_u8; 8];
    file.read_exact(&mut b).ok()?;
    Some(u64::from_be_bytes(b))
}

fn find_box_in_file(
    file: &mut File,
    mut start: u64,
    end: u64,
    target: &[u8; 4],
) -> Option<(u64, u64)> {
    while start + 8 <= end {
        file.seek(SeekFrom::Start(start)).ok()?;
        let size32 = read_be_u32(file)?;
        let mut kind = [0_u8; 4];
        file.read_exact(&mut kind).ok()?;
        let (size, header) = match size32 {
            0 => (end - start, 8_u64),
            1 => {
                if start + 16 > end {
                    return None;
                }
                (read_be_u64(file)?, 16_u64)
            }
            _ => (u64::from(size32), 8_u64),
        };
        if size < header || start + size > end {
            return None;
        }
        if &kind == target {
            return Some((start + header, start + size));
        }
        start += size;
    }
    None
}

fn parse_mvhd_duration(data: &[u8]) -> Option<f64> {
    let version = *data.first()?;
    if version == 0 && data.len() >= 20 {
        let timescale = u32::from_be_bytes(data[12..16].try_into().ok()?);
        let duration = u32::from_be_bytes(data[16..20].try_into().ok()?);
        (timescale > 0).then(|| f64::from(duration) / f64::from(timescale))
    } else if version == 1 && data.len() >= 32 {
        let timescale = u32::from_be_bytes(data[20..24].try_into().ok()?);
        let duration = u64::from_be_bytes(data[24..32].try_into().ok()?);
        (timescale > 0).then(|| duration as f64 / f64::from(timescale))
    } else {
        None
    }
}

fn extract_cover_jpeg(udta: &[u8]) -> Option<&[u8]> {
    for tag in [b"covr", b"snal", b"tnal"] {
        let mut i = 4usize;
        while i + 4 <= udta.len() {
            if &udta[i..i + 4] == tag {
                let atom_len = u32::from_be_bytes(udta[i - 4..i].try_into().ok()?) as usize;
                let end = (i - 4).saturating_add(atom_len).min(udta.len());
                if end > i + 8 {
                    let slice = &udta[i + 4..end];
                    if let Some(soi) = slice.windows(3).position(|w| w == [0xFF, 0xD8, 0xFF]) {
                        let candidate = &slice[soi..];
                        if let Some(eoi) = candidate.windows(2).rposition(|w| w == [0xFF, 0xD9]) {
                            return Some(&candidate[..=eoi + 1]);
                        }
                        return Some(candidate);
                    }
                }
            }
            i += 1;
        }
    }
    None
}

/// Extrae rápidamente la portada JPEG (`covr`/`snal`/`tnal`) y la duración (`mvhd`) de un `.OSV`.
pub fn extract_osv_preview(path: &Path) -> Option<OsvPreview> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let (moov_p, moov_end) = find_box_in_file(&mut file, 0, file_len, b"moov")?;

    let duration_secs = find_box_in_file(&mut file, moov_p, moov_end, b"mvhd").and_then(|(p, e)| {
        let len = (e - p).min(64) as usize;
        let mut buf = vec![0_u8; len];
        file.seek(SeekFrom::Start(p)).ok()?;
        file.read_exact(&mut buf).ok()?;
        parse_mvhd_duration(&buf)
    });

    let (udta_p, udta_end) = find_box_in_file(&mut file, moov_p, moov_end, b"udta")?;
    let udta_len = udta_end.saturating_sub(udta_p);
    if udta_len == 0 || udta_len > 4 * 1024 * 1024 {
        return None;
    }
    let mut udta = vec![0_u8; udta_len as usize];
    file.seek(SeekFrom::Start(udta_p)).ok()?;
    file.read_exact(&mut udta).ok()?;

    let jpeg = extract_cover_jpeg(&udta)?;
    let img = image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).ok()?;
    let thumb = img.thumbnail(320, 180).to_rgba8();
    let (width, height) = thumb.dimensions();
    Some(OsvPreview {
        rgba: thumb.into_raw(),
        width,
        height,
        duration_secs,
    })
}

pub fn is_osv_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("osv"))
}

pub fn format_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bytes as f64 >= GB {
        format!("{:.2} GB", bytes as f64 / GB)
    } else if bytes as f64 >= MB {
        format!("{:.0} MB", bytes as f64 / MB)
    } else {
        format!("{} KB", (bytes / 1024).max(1))
    }
}

fn should_skip_dir(name: &str) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("$RECYCLE.BIN")
        || name.eq_ignore_ascii_case("System Volume Information")
}

pub fn collect_osv_in_dir(dir: &Path, max_depth: usize, out: &mut Vec<DiscoveredOsv>) {
    if !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let folder = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir.display().to_string());
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            if max_depth > 0 {
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if !should_skip_dir(&name_str) {
                    collect_osv_in_dir(&path, max_depth - 1, out);
                }
            }
        } else if ft.is_file() && is_osv_file(&path) {
            if let Ok(meta) = entry.metadata() {
                let modified_secs = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                out.push(DiscoveredOsv {
                    path,
                    folder: folder.clone(),
                    size_bytes: meta.len(),
                    modified_secs,
                });
            }
        }
    }
}

pub fn scan_default_locations(extra_dirs: &[PathBuf]) -> Vec<DiscoveredOsv> {
    let mut found = Vec::new();
    for dir in extra_dirs {
        collect_osv_in_dir(dir, 4, &mut found);
    }

    #[cfg(windows)]
    {
        for letter in b'D'..=b'Z' {
            let root = PathBuf::from(format!("{}:\\", letter as char));
            if !root.exists() {
                continue;
            }
            let dcim = root.join("DCIM");
            if dcim.is_dir() {
                collect_osv_in_dir(&dcim, 4, &mut found);
            }
            for sub in ["DJI", "Videos"] {
                let sub_dir = root.join(sub);
                if sub_dir.is_dir() {
                    collect_osv_in_dir(&sub_dir, 2, &mut found);
                }
            }
            // Also catch .OSV directly at root of an SD card or USB drive without scanning deep backups
            collect_osv_in_dir(&root, 0, &mut found);
        }
    }

    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let home = PathBuf::from(home);
        for sub in ["Videos", "Downloads", "Desktop"] {
            let dir = home.join(sub);
            if dir.is_dir() {
                collect_osv_in_dir(&dir, 2, &mut found);
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        for cand in [cwd.join("samples"), cwd.join("..").join("samples")] {
            if cand.is_dir() {
                collect_osv_in_dir(&cand, 2, &mut found);
            }
        }
    }

    let mut seen = HashSet::new();
    found.sort_by(|a, b| {
        b.modified_secs
            .cmp(&a.modified_secs)
            .then_with(|| a.path.cmp(&b.path))
    });
    found.retain(|item| {
        let key = if cfg!(windows) {
            item.path.to_string_lossy().to_ascii_lowercase()
        } else {
            item.path.to_string_lossy().into_owned()
        };
        seen.insert(key)
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_osv_case_insensitively_and_skips_hidden_folders() {
        let base = std::env::temp_dir().join(format!("reversedji-scan-{}", std::process::id()));
        let nested = base.join("DCIM").join("CAM_001");
        let hidden = base.join(".git");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&hidden).unwrap();

        fs::write(nested.join("clip_a.OSV"), b"abc").unwrap();
        fs::write(base.join("clip_b.osv"), b"abcdef").unwrap();
        fs::write(nested.join("ignore.mp4"), b"123").unwrap();
        fs::write(hidden.join("secret.osv"), b"123").unwrap();

        let mut list = Vec::new();
        collect_osv_in_dir(&base, 3, &mut list);
        let names: Vec<String> = list
            .iter()
            .map(|d| d.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        let _ = fs::remove_dir_all(&base);

        assert_eq!(list.len(), 2);
        assert!(names.iter().any(|n| n == "clip_a.OSV"));
        assert!(names.iter().any(|n| n == "clip_b.osv"));
    }

    #[test]
    #[ignore = "requiere la muestra OSV-001"]
    fn extracts_real_osv_cover_thumbnail_quickly() {
        let path = PathBuf::from(
            std::env::var_os("REVERSE_DJI_TEST_OSV").expect("Falta REVERSE_DJI_TEST_OSV"),
        );
        let prev = extract_osv_preview(&path).expect("No se pudo extraer la portada JPEG covr");
        assert!(prev.width > 32 && prev.height > 32);
        assert_eq!(prev.rgba.len(), (prev.width * prev.height * 4) as usize);
        let dur = prev.duration_secs.expect("Falta duración mvhd");
        assert!((dur - 20.95).abs() < 0.2, "dur={dur}");
    }
}
