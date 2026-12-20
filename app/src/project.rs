use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};

use crate::{
    backend::ComputeBackend,
    export::ExportCodec,
    motion::Stabilization,
    osv::PreviewQuality,
    projection::{Camera, StitchOptions},
    timeline::{
        ClipEdits, ColorCurves, ColorWheel, ColorWheels, HslBand, ImageAdjustments, ImageMask,
        MaskMode, MaskShape, TimelineClip, TimelineProject, TimelineTrack,
    },
};

const MAGIC: &str = "RDJI-PROJECT-V1";
const MAX_RECENTS: usize = 10;

pub struct SavedProject {
    pub media_paths: Vec<PathBuf>,
    pub media_folders: Vec<String>,
    pub media_folder_map: Vec<(PathBuf, String)>,
    pub timeline: TimelineProject,
    pub playhead_sec: f64,
    pub timeline_zoom: f32,
    pub selected_clip_idx: Option<usize>,
    pub preview_quality: PreviewQuality,
    pub backend: ComputeBackend,
    pub export_codec: ExportCodec,
    pub volume: f32,
    pub stitch: StitchOptions,
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\p"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('p') => out.push('|'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn backend_to_id(b: ComputeBackend) -> usize {
    match b {
        ComputeBackend::Auto => 0,
        ComputeBackend::Cuda => 1,
        ComputeBackend::Wgpu => 2,
        ComputeBackend::Cpu => 3,
    }
}

fn id_to_backend(id: usize) -> ComputeBackend {
    match id {
        1 => ComputeBackend::Cuda,
        2 => ComputeBackend::Wgpu,
        3 => ComputeBackend::Cpu,
        _ => ComputeBackend::Auto,
    }
}

fn quality_to_id(q: PreviewQuality) -> usize {
    match q {
        PreviewQuality::Original => 0,
        PreviewQuality::High => 1,
        PreviewQuality::Medium => 2,
        PreviewQuality::Low => 3,
    }
}

fn id_to_quality(id: usize) -> PreviewQuality {
    match id {
        0 => PreviewQuality::Original,
        1 => PreviewQuality::High,
        3 => PreviewQuality::Low,
        _ => PreviewQuality::Medium,
    }
}

fn codec_to_id(c: ExportCodec) -> usize {
    match c {
        ExportCodec::Auto => 0,
        ExportCodec::H264Cpu => 1,
        ExportCodec::H264Nvenc => 2,
        ExportCodec::HevcCpu => 3,
        ExportCodec::HevcNvenc => 4,
    }
}

fn id_to_codec(id: usize) -> ExportCodec {
    match id {
        1 => ExportCodec::H264Cpu,
        2 => ExportCodec::H264Nvenc,
        3 => ExportCodec::HevcCpu,
        4 => ExportCodec::HevcNvenc,
        _ => ExportCodec::Auto,
    }
}

fn stab_to_id(s: Stabilization) -> usize {
    match s {
        Stabilization::Off => 0,
        Stabilization::Smooth => 1,
        Stabilization::Horizon => 2,
        Stabilization::Direction => 3,
    }
}

fn id_to_stab(id: usize) -> Stabilization {
    match id {
        0 => Stabilization::Off,
        1 => Stabilization::Smooth,
        2 => Stabilization::Horizon,
        _ => Stabilization::Direction,
    }
}

pub fn save_project(path: &Path, project: &SavedProject) -> Result<()> {
    let mut buf = String::new();
    buf.push_str(MAGIC);
    buf.push('\n');
    let sel_str = project
        .selected_clip_idx
        .map_or_else(|| "-1".to_owned(), |i| i.to_string());
    buf.push_str(&format!(
        "META|{:.6}|{:.4}|{sel_str}|{}|{}|{}|{:.4}|{},{},{},{}\n",
        project.playhead_sec,
        project.timeline_zoom,
        quality_to_id(project.preview_quality),
        backend_to_id(project.backend),
        codec_to_id(project.export_codec),
        project.volume,
        u8::from(project.stitch.use_tangent),
        u8::from(project.stitch.use_occlusion),
        u8::from(project.stitch.use_seam_align),
        project.stitch.feather_tenths_deg,
    ));

    for media in &project.media_paths {
        buf.push_str(&format!("MEDIA|{}\n", escape(&media.to_string_lossy())));
    }
    for folder in &project.media_folders {
        buf.push_str(&format!("FOLDER|{}\n", escape(folder)));
    }
    for (media_path, folder) in &project.media_folder_map {
        buf.push_str(&format!(
            "MEDIA_FOLDER|{}|{}\n",
            escape(&media_path.to_string_lossy()),
            escape(folder),
        ));
    }

    for track in &project.timeline.tracks {
        buf.push_str(&format!(
            "TRACK|{}|{}|{}\n",
            escape(&track.name),
            u8::from(track.hidden),
            u8::from(track.muted),
        ));
    }

    for (track_idx, track) in project.timeline.tracks.iter().enumerate() {
        for clip in &track.clips {
            buf.push_str(&format!(
                "CLIP|{track_idx}|{:.6}|{:.6}|{:.6}|{:.6}|{}|{:.6}|{}|{}|{}|{}|{:.4}|{}|{:.2}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}\n",
                clip.timeline_start,
                clip.in_time,
                clip.out_time,
                clip.source_duration,
                clip.source_frames,
                clip.fps,
                clip.edits.aspect_index,
                stab_to_id(clip.edits.stabilization),
                clip.edits.easing,
                escape(&clip.path.to_string_lossy()),
                clip.edits.volume,
                u8::from(clip.edits.limit_enabled),
                clip.edits.limit_db,
                clip.edits.reverb_mix,
                clip.edits.opacity,
                clip.edits.scale,
                clip.edits.pos_x,
                clip.edits.pos_y,
                clip.edits.image.brightness,
                clip.edits.image.contrast,
                clip.edits.image.saturation,
                clip.edits.image.exposure,
                clip.edits.image.temperature,
                clip.edits.image.highlights,
                clip.edits.image.shadows,
                clip.edits.image.tint,
                clip.edits.image.sharpness,
                clip.edits.image.light_balance,
                clip.edits.image.denoise,
                clip.edits.image.vibrance,
                clip.edits.image.whites,
                clip.edits.image.blacks,
                clip.edits.image.clarity,
                clip.edits.image.texture,
            ));
            if !clip.edits.image.hsl_is_identity() {
                let bands: Vec<String> = clip
                    .edits
                    .image
                    .hsl
                    .iter()
                    .map(|b| format!("{:.4},{:.4},{:.4}", b.hue, b.saturation, b.luminance))
                    .collect();
                buf.push_str(&format!("GRADE_HSL|{}\n", bands.join(";")));
            }
            if !clip.edits.image.curves.is_identity() {
                let enc_pts = |pts: &[[f32; 2]]| -> String {
                    pts.iter()
                        .map(|p| format!("{:.4},{:.4}", p[0], p[1]))
                        .collect::<Vec<_>>()
                        .join(";")
                };
                buf.push_str(&format!(
                    "GRADE_CURVES|{}|{}|{}|{}\n",
                    enc_pts(&clip.edits.image.curves.luma),
                    enc_pts(&clip.edits.image.curves.red),
                    enc_pts(&clip.edits.image.curves.green),
                    enc_pts(&clip.edits.image.curves.blue),
                ));
            }
            if !clip.edits.image.wheels.is_identity() {
                let w = clip.edits.image.wheels;
                buf.push_str(&format!(
                    "GRADE_WHEELS|{:.4},{:.4},{:.4}|{:.4},{:.4},{:.4}|{:.4},{:.4},{:.4}\n",
                    w.shadows.x,
                    w.shadows.y,
                    w.shadows.luma,
                    w.midtones.x,
                    w.midtones.y,
                    w.midtones.luma,
                    w.highlights.x,
                    w.highlights.y,
                    w.highlights.luma,
                ));
            }
            if clip.edits.image.mask.is_active() {
                let m = clip.edits.image.mask;
                buf.push_str(&format!(
                    "GRADE_MASK|{}|{}|{:.4}|{:.4}|{:.4}|{:.4}|{:.2}|{:.4}|{}\n",
                    m.shape.to_id(),
                    m.mode.to_id(),
                    m.center_x,
                    m.center_y,
                    m.width,
                    m.height,
                    m.rotation,
                    m.feather,
                    u8::from(m.invert),
                ));
            }
            if clip.edits.image.dlog_m_recovery || clip.edits.image.lut_path.is_some() {
                let lut_str = clip
                    .edits
                    .image
                    .lut_path
                    .as_ref()
                    .map(|p| escape(&p.to_string_lossy()))
                    .unwrap_or_default();
                buf.push_str(&format!(
                    "GRADE_LUT|{}|{:.4}|{}\n",
                    u8::from(clip.edits.image.dlog_m_recovery),
                    clip.edits.image.lut_intensity,
                    lut_str,
                ));
            }
            for (&frame, cam) in &clip.edits.keyframes {
                buf.push_str(&format!(
                    "KEYFRAME|{frame}|{:.4}|{:.4}|{:.4}|{:.4}|{:.4}|{}\n",
                    cam.yaw,
                    cam.pitch,
                    cam.fov,
                    cam.roll,
                    cam.correction,
                    u8::from(cam.panorama),
                ));
            }
        }
    }

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("rdji.tmp");
    if fs::write(&tmp, &buf).is_ok() {
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    fs::write(path, buf).with_context(|| format!("No se pudo guardar {}", path.display()))
}

pub fn load_project(path: &Path) -> Result<SavedProject> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("No se pudo leer el proyecto {}", path.display()))?;
    let mut lines = raw.lines();
    let first = lines.next().context("Archivo de proyecto vacío")?;
    ensure!(
        first.trim() == MAGIC,
        "Formato de proyecto .rdji incompatible"
    );

    let mut media_paths = Vec::new();
    let mut media_folders = Vec::new();
    let mut media_folder_map = Vec::new();
    let mut tracks: Vec<TimelineTrack> = Vec::new();
    let mut playhead_sec = 0.0_f64;
    let mut timeline_zoom = 1.0_f32;
    let mut selected_clip_idx = None;
    let mut preview_quality = PreviewQuality::Medium;
    let mut backend = ComputeBackend::Auto;
    let mut export_codec = ExportCodec::Auto;
    let mut volume = 1.0_f32;
    let mut stitch = StitchOptions::default();

    let mut next_id = 1_u64;
    let mut last_clip_loc: Option<(usize, usize)> = None;

    for line in lines {
        let parts: Vec<&str> = line.split('|').collect();
        match parts.first().copied() {
            Some("META") if parts.len() >= 9 => {
                playhead_sec = parts[1].parse().unwrap_or(0.0);
                timeline_zoom = parts[2].parse().unwrap_or(1.0);
                selected_clip_idx = parts[3]
                    .parse::<isize>()
                    .ok()
                    .filter(|&v| v >= 0)
                    .map(|v| v as usize);
                preview_quality = id_to_quality(parts[4].parse().unwrap_or(2));
                backend = id_to_backend(parts[5].parse().unwrap_or(0));
                export_codec = id_to_codec(parts[6].parse().unwrap_or(0));
                volume = parts[7].parse().unwrap_or(1.0);
                let st: Vec<&str> = parts[8].split(',').collect();
                if st.len() >= 4 {
                    stitch = StitchOptions {
                        use_tangent: st[0] != "0",
                        use_occlusion: st[1] != "0",
                        use_seam_align: st[2] != "0",
                        feather_tenths_deg: st[3].parse().unwrap_or(35),
                    };
                }
            }
            Some("MEDIA") if parts.len() >= 2 => {
                media_paths.push(PathBuf::from(unescape(parts[1])));
            }
            Some("FOLDER") if parts.len() >= 2 => {
                let name = unescape(parts[1]);
                if !name.trim().is_empty() && !media_folders.iter().any(|f| f == &name) {
                    media_folders.push(name);
                }
            }
            Some("MEDIA_FOLDER") if parts.len() >= 3 => {
                let path = PathBuf::from(unescape(parts[1]));
                let folder = unescape(parts[2]);
                if !folder.trim().is_empty() {
                    if !media_folders.iter().any(|f| f == &folder) {
                        media_folders.push(folder.clone());
                    }
                    media_folder_map.push((path, folder));
                }
            }
            Some("TRACK") if parts.len() >= 4 => {
                tracks.push(TimelineTrack {
                    name: unescape(parts[1]),
                    hidden: parts[2] != "0",
                    muted: parts[3] != "0",
                    clips: Vec::new(),
                });
            }
            Some("CLIP") if parts.len() >= 12 => {
                let ti: usize = parts[1].parse().unwrap_or(0);
                while tracks.len() <= ti {
                    let num = tracks.len() + 1;
                    tracks.push(TimelineTrack {
                        name: format!("V{num}"),
                        hidden: false,
                        muted: false,
                        clips: Vec::new(),
                    });
                }
                let clip = TimelineClip {
                    id: next_id,
                    path: PathBuf::from(unescape(parts[11])),
                    source_duration: parts[5].parse().unwrap_or(1.0),
                    source_frames: parts[6].parse().unwrap_or(1),
                    fps: parts[7].parse().unwrap_or(30.0),
                    timeline_start: parts[2].parse().unwrap_or(0.0),
                    in_time: parts[3].parse().unwrap_or(0.0),
                    out_time: parts[4].parse().unwrap_or(1.0),
                    edits: ClipEdits {
                        aspect_index: parts[8].parse().unwrap_or(0),
                        stabilization: id_to_stab(parts[9].parse().unwrap_or(3)),
                        easing: parts[10].parse().unwrap_or(4),
                        keyframes: BTreeMap::new(),
                        volume: parts
                            .get(12)
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(1.0)
                            .clamp(0.0, 2.0),
                        limit_enabled: parts.get(13).is_some_and(|s| *s != "0"),
                        limit_db: parts
                            .get(14)
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(-1.0)
                            .clamp(-24.0, 0.0),
                        reverb_mix: parts
                            .get(15)
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(0.0)
                            .clamp(0.0, 1.0),
                        opacity: parts
                            .get(16)
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(1.0)
                            .clamp(0.0, 1.0),
                        scale: parts
                            .get(17)
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(1.0)
                            .clamp(0.15, 1.0),
                        pos_x: parts
                            .get(18)
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(0.0)
                            .clamp(-1.0, 1.0),
                        pos_y: parts
                            .get(19)
                            .and_then(|s| s.parse::<f32>().ok())
                            .unwrap_or(0.0)
                            .clamp(-1.0, 1.0),
                        image: ImageAdjustments {
                            brightness: parts
                                .get(20)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            contrast: parts
                                .get(21)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            saturation: parts
                                .get(22)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            exposure: parts
                                .get(23)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            temperature: parts
                                .get(24)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            highlights: parts
                                .get(25)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            shadows: parts
                                .get(26)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            tint: parts
                                .get(27)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            sharpness: parts
                                .get(28)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            light_balance: parts
                                .get(29)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            denoise: parts
                                .get(30)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            vibrance: parts
                                .get(31)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            whites: parts
                                .get(32)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            blacks: parts
                                .get(33)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            clarity: parts
                                .get(34)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            texture: parts
                                .get(35)
                                .and_then(|s| s.parse::<f32>().ok())
                                .unwrap_or(0.0),
                            ..ImageAdjustments::default()
                        }
                        .clamped(),
                    },
                };
                next_id += 1;
                tracks[ti].clips.push(clip);
                last_clip_loc = Some((ti, tracks[ti].clips.len() - 1));
            }
            Some("GRADE_HSL") if parts.len() >= 2 => {
                if let Some((ti, ci)) = last_clip_loc {
                    let mut hsl = [HslBand::default(); 8];
                    for (bi, entry) in parts[1].split(';').take(8).enumerate() {
                        let vals: Vec<f32> = entry
                            .split(',')
                            .filter_map(|v| v.parse::<f32>().ok())
                            .collect();
                        if vals.len() >= 3 {
                            hsl[bi] = HslBand {
                                hue: vals[0],
                                saturation: vals[1],
                                luminance: vals[2],
                            }
                            .clamped();
                        }
                    }
                    tracks[ti].clips[ci].edits.image.hsl = hsl;
                }
            }
            Some("GRADE_CURVES") if parts.len() >= 5 => {
                if let Some((ti, ci)) = last_clip_loc {
                    let dec_pts = |raw: &str| -> Vec<[f32; 2]> {
                        let pts: Vec<[f32; 2]> = raw
                            .split(';')
                            .filter_map(|p| {
                                let mut it = p.split(',');
                                let x = it.next()?.parse::<f32>().ok()?;
                                let y = it.next()?.parse::<f32>().ok()?;
                                Some([x, y])
                            })
                            .collect();
                        ColorCurves::sanitize_channel(&pts)
                    };
                    tracks[ti].clips[ci].edits.image.curves = ColorCurves {
                        luma: dec_pts(parts[1]),
                        red: dec_pts(parts[2]),
                        green: dec_pts(parts[3]),
                        blue: dec_pts(parts[4]),
                    };
                }
            }
            Some("GRADE_WHEELS") if parts.len() >= 4 => {
                if let Some((ti, ci)) = last_clip_loc {
                    let dec_w = |raw: &str| -> ColorWheel {
                        let vals: Vec<f32> = raw
                            .split(',')
                            .filter_map(|v| v.parse::<f32>().ok())
                            .collect();
                        if vals.len() >= 3 {
                            ColorWheel {
                                x: vals[0],
                                y: vals[1],
                                luma: vals[2],
                            }
                            .clamped()
                        } else {
                            ColorWheel::default()
                        }
                    };
                    tracks[ti].clips[ci].edits.image.wheels = ColorWheels {
                        shadows: dec_w(parts[1]),
                        midtones: dec_w(parts[2]),
                        highlights: dec_w(parts[3]),
                    };
                }
            }
            Some("GRADE_MASK") if parts.len() >= 10 => {
                if let Some((ti, ci)) = last_clip_loc {
                    let shape = MaskShape::from_id(parts[1].parse::<u8>().unwrap_or(0));
                    let mode = MaskMode::from_id(parts[2].parse::<u8>().unwrap_or(0));
                    tracks[ti].clips[ci].edits.image.mask = ImageMask {
                        shape,
                        mode,
                        center_x: parts[3].parse::<f32>().unwrap_or(0.0),
                        center_y: parts[4].parse::<f32>().unwrap_or(0.0),
                        width: parts[5].parse::<f32>().unwrap_or(0.55),
                        height: parts[6].parse::<f32>().unwrap_or(0.55),
                        rotation: parts[7].parse::<f32>().unwrap_or(0.0),
                        feather: parts[8].parse::<f32>().unwrap_or(0.12),
                        invert: parts[9] != "0",
                    }
                    .clamped();
                }
            }
            Some("GRADE_LUT") if parts.len() >= 4 => {
                if let Some((ti, ci)) = last_clip_loc {
                    let img = &mut tracks[ti].clips[ci].edits.image;
                    img.dlog_m_recovery = parts[1] != "0";
                    img.lut_intensity = parts[2].parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0);
                    let raw_p = unescape(parts[3]);
                    img.lut_path = if raw_p.is_empty() {
                        None
                    } else {
                        Some(PathBuf::from(raw_p))
                    };
                }
            }
            Some("KEYFRAME") if parts.len() >= 8 => {
                if let Some((ti, ci)) = last_clip_loc {
                    let frame: u32 = parts[1].parse().unwrap_or(0);
                    let cam = Camera {
                        yaw: parts[2].parse().unwrap_or(0.0),
                        pitch: parts[3].parse().unwrap_or(0.0),
                        fov: parts[4].parse().unwrap_or(80.0),
                        roll: parts[5].parse().unwrap_or(0.0),
                        correction: parts[6].parse().unwrap_or(0.0),
                        panorama: parts[7] != "0",
                    };
                    tracks[ti].clips[ci].edits.keyframes.insert(frame, cam);
                }
            }
            Some("") | None => {}
            Some(other) => bail!("Etiqueta desconocida en proyecto: {other}"),
        }
    }

    let mut timeline = if tracks.is_empty() {
        TimelineProject::new()
    } else {
        TimelineProject::from_parts(tracks, next_id)
    };
    for ti in 0..timeline.tracks.len() {
        timeline.tracks[ti]
            .clips
            .sort_by(|a, b| a.timeline_start.total_cmp(&b.timeline_start));
    }

    Ok(SavedProject {
        media_paths,
        media_folders,
        media_folder_map,
        timeline,
        playhead_sec,
        timeline_zoom,
        selected_clip_idx,
        preview_quality,
        backend,
        export_codec,
        volume,
        stitch,
    })
}

fn recent_store_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(local) =
            std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))
        {
            return Some(
                PathBuf::from(local)
                    .join("ReverseDJI")
                    .join("recent_projects.txt"),
            );
        }
    }
    std::env::var_os("HOME").map(|home| {
        PathBuf::from(home)
            .join(".config")
            .join("reversedji")
            .join("recent_projects.txt")
    })
}

fn same_path_ci(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

pub fn load_recent_projects() -> Vec<PathBuf> {
    let Some(store) = recent_store_path() else {
        return Vec::new();
    };
    let Ok(content) = fs::read_to_string(store) else {
        return Vec::new();
    };
    content
        .lines()
        .map(|l| PathBuf::from(l.trim()))
        .filter(|p| !p.as_os_str().is_empty() && p.is_file())
        .take(MAX_RECENTS)
        .collect()
}

pub fn record_recent_project(project_path: &Path) {
    let Some(store) = recent_store_path() else {
        return;
    };
    let mut items = load_recent_projects();
    items.retain(|p| !same_path_ci(p, project_path));
    items.insert(0, project_path.to_path_buf());
    items.truncate(MAX_RECENTS);
    if let Some(parent) = store.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let body: String = items
        .iter()
        .map(|p| format!("{}\n", p.to_string_lossy()))
        .collect();
    let _ = fs::write(store, body);
}

#[derive(Clone, Copy, PartialEq)]
pub struct WorkspaceLayout {
    pub library_width: f32,
    pub inspector_width: f32,
    pub timeline_height: f32,
}

fn layout_store_path() -> Option<PathBuf> {
    recent_store_path().and_then(|p| p.parent().map(|dir| dir.join("layout.txt")))
}

pub fn load_workspace_layout() -> Option<WorkspaceLayout> {
    let path = layout_store_path()?;
    let raw = fs::read_to_string(path).ok()?;
    parse_workspace_layout(&raw)
}

pub fn save_workspace_layout(layout: WorkspaceLayout) {
    let Some(path) = layout_store_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let body = format_workspace_layout(layout);
    let tmp = path.with_extension("txt.tmp");
    if fs::write(&tmp, &body).is_ok() && fs::rename(&tmp, &path).is_ok() {
        return;
    }
    let _ = fs::remove_file(&tmp);
    let _ = fs::write(path, body);
}

fn format_workspace_layout(layout: WorkspaceLayout) -> String {
    format!(
        "LAYOUT-V1|{:.1}|{:.1}|{:.1}\n",
        layout.library_width.clamp(140.0, 720.0),
        layout.inspector_width.clamp(170.0, 720.0),
        layout.timeline_height.clamp(140.0, 720.0),
    )
}

fn parse_workspace_layout(raw: &str) -> Option<WorkspaceLayout> {
    let parts: Vec<&str> = raw.trim().split('|').collect();
    if parts.first().copied() != Some("LAYOUT-V1") || parts.len() < 4 {
        return None;
    }
    let library_width = parts[1].parse::<f32>().ok()?.clamp(140.0, 720.0);
    let inspector_width = parts[2].parse::<f32>().ok()?.clamp(170.0, 720.0);
    let timeline_height = parts[3].parse::<f32>().ok()?.clamp(140.0, 720.0);
    if !library_width.is_finite() || !inspector_width.is_finite() || !timeline_height.is_finite() {
        return None;
    }
    Some(WorkspaceLayout {
        library_width,
        inspector_width,
        timeline_height,
    })
}

pub fn clear_recent_projects() {
    if let Some(store) = recent_store_path() {
        let _ = fs::remove_file(store);
    }
}

pub fn remove_recent_project(project_path: &Path) {
    let Some(store) = recent_store_path() else {
        return;
    };
    let mut items = load_recent_projects();
    items.retain(|p| !same_path_ci(p, project_path));
    if let Some(parent) = store.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let body: String = items
        .iter()
        .map(|p| format!("{}\n", p.to_string_lossy()))
        .collect();
    let _ = fs::write(store, body);
}

#[derive(Clone, Debug)]
pub struct ProjectSummary {
    pub title: String,
    pub clip_count: usize,
    pub duration_sec: f64,
    pub modified_secs: Option<u64>,
    pub first_media: Option<PathBuf>,
    pub exists: bool,
}

pub fn load_project_summary(path: &Path) -> ProjectSummary {
    let title = path
        .file_stem()
        .or_else(|| path.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Proyecto".to_owned());
    let exists = path.is_file();
    let modified_secs = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    let mut clip_count = 0usize;
    let mut duration_sec = 0.0_f64;
    let mut first_clip_media: Option<PathBuf> = None;
    let mut first_listed_media: Option<PathBuf> = None;

    if let Ok(content) = fs::read_to_string(path) {
        for line in content.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("MEDIA|") {
                if first_listed_media.is_none() {
                    let p = PathBuf::from(unescape(rest));
                    if !p.as_os_str().is_empty() {
                        first_listed_media = Some(p);
                    }
                }
            } else if let Some(rest) = trimmed.strip_prefix("CLIP|") {
                let parts: Vec<&str> = rest.split('|').collect();
                if parts.len() >= 7 {
                    clip_count += 1;
                    let tl_start = parts[4].parse::<f64>().unwrap_or(0.0).max(0.0);
                    let in_t = parts[5].parse::<f64>().unwrap_or(0.0).max(0.0);
                    let out_t = parts[6].parse::<f64>().unwrap_or(in_t).max(in_t);
                    let end = tl_start + (out_t - in_t);
                    if end.is_finite() && end > duration_sec {
                        duration_sec = end;
                    }
                    if first_clip_media.is_none() {
                        let p = PathBuf::from(unescape(parts[0]));
                        if !p.as_os_str().is_empty() {
                            first_clip_media = Some(p);
                        }
                    }
                }
            }
        }
    }

    ProjectSummary {
        title,
        clip_count,
        duration_sec,
        modified_secs,
        first_media: first_clip_media.or(first_listed_media),
        exists,
    }
}

pub fn format_relative_time(modified_secs: Option<u64>) -> String {
    let Some(ts) = modified_secs else {
        return String::new();
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(ts, |d| d.as_secs());
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "Hace un momento".to_owned()
    } else if diff < 3600 {
        format!("Hace {} min", diff / 60)
    } else if diff < 86_400 {
        format!("Hace {} h", diff / 3600)
    } else if diff < 172_800 {
        "Ayer".to_owned()
    } else {
        format!("Hace {} días", diff / 86_400)
    }
}

fn fnv1a_path_hash(path: &Path) -> u64 {
    let key = path.to_string_lossy().replace('/', "\\").to_lowercase();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub fn project_thumbnail_path(project_path: &Path) -> Option<PathBuf> {
    let base = recent_store_path()?.parent()?.join("thumbnails");
    Some(base.join(format!("{:016x}.jpg", fnv1a_path_hash(project_path))))
}

pub fn save_project_thumbnail(project_path: &Path, width: u32, height: u32, rgba: &[u8]) -> bool {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return false;
    }
    let Some(thumb_path) = project_thumbnail_path(project_path) else {
        return false;
    };
    if let Some(parent) = thumb_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for px in rgba.chunks_exact(4).take(width as usize * height as usize) {
        rgb.extend_from_slice(&px[..3]);
    }
    let Some(img) = image::RgbImage::from_raw(width, height, rgb) else {
        return false;
    };
    // Center-crop to 16:9 and resize cleanly to 480x270
    let target_aspect = 16.0_f32 / 9.0_f32;
    let src_aspect = width as f32 / height as f32;
    let cropped = if (src_aspect - target_aspect).abs() > 0.03 {
        let (cw, ch) = if src_aspect > target_aspect {
            ((height as f32 * target_aspect).round() as u32, height)
        } else {
            (width, (width as f32 / target_aspect).round() as u32)
        };
        let cw = cw.clamp(2, width);
        let ch = ch.clamp(2, height);
        let cx = (width - cw) / 2;
        let cy = (height - ch) / 2;
        image::imageops::crop_imm(&img, cx, cy, cw, ch).to_image()
    } else {
        img
    };
    let resized =
        image::imageops::resize(&cropped, 480, 270, image::imageops::FilterType::Triangle);
    let mut jpeg = Vec::with_capacity(32 * 1024);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85);
    if enc
        .encode(
            resized.as_raw(),
            resized.width(),
            resized.height(),
            image::ExtendedColorType::Rgb8,
        )
        .is_err()
    {
        return false;
    }
    let tmp = thumb_path.with_extension("jpg.tmp");
    if fs::write(&tmp, &jpeg).is_ok() && fs::rename(&tmp, &thumb_path).is_ok() {
        return true;
    }
    let _ = fs::remove_file(&tmp);
    fs::write(thumb_path, jpeg).is_ok()
}

pub fn load_project_thumbnail_rgba(project_path: &Path) -> Option<(usize, usize, Vec<u8>)> {
    let thumb_path = project_thumbnail_path(project_path)?;
    let bytes = fs::read(thumb_path).ok()?;
    let dyn_img = image::load_from_memory(&bytes).ok()?;
    let rgba = dyn_img.to_rgba8();
    Some((
        rgba.width() as usize,
        rgba.height() as usize,
        rgba.into_raw(),
    ))
}

fn recovery_dir() -> Option<PathBuf> {
    recent_store_path().and_then(|p| p.parent().map(|dir| dir.join("recovery")))
}

pub fn autosave_draft_path() -> Option<PathBuf> {
    recovery_dir().map(|dir| dir.join("autoguardado.rdji"))
}

pub fn emergency_save_path(stem_hint: Option<&str>) -> Option<PathBuf> {
    let dir = recovery_dir()?;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let clean_stem: String = stem_hint
        .unwrap_or("sin_guardar")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(32)
        .collect();
    let clean_stem = if clean_stem.is_empty() {
        "sin_guardar".to_owned()
    } else {
        clean_stem
    };
    Some(dir.join(format!("emergencia_{clean_stem}_{secs}.rdji")))
}

pub fn prune_old_emergency_saves(keep: usize) {
    let Some(dir) = recovery_dir() else {
        return;
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?;
            if name.starts_with("emergencia_") && name.ends_with(".rdji") {
                let mtime = e.metadata().ok()?.modified().ok().unwrap_or(UNIX_EPOCH);
                Some((mtime, p))
            } else {
                None
            }
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, old) in files.into_iter().skip(keep) {
        let _ = fs::remove_file(old);
    }
}

fn pending_recovery_marker() -> Option<PathBuf> {
    recovery_dir().map(|dir| dir.join("pending_recovery.txt"))
}

pub fn record_pending_recovery(path: &Path) {
    let Some(marker) = pending_recovery_marker() else {
        return;
    };
    if let Some(parent) = marker.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(marker, path.to_string_lossy().as_bytes());
}

pub fn load_pending_recovery() -> Option<PathBuf> {
    let marker = pending_recovery_marker()?;
    let text = fs::read_to_string(marker).ok()?;
    let path = PathBuf::from(text.trim());
    (!path.as_os_str().is_empty() && path.is_file()).then_some(path)
}

pub fn clear_pending_recovery() {
    if let Some(marker) = pending_recovery_marker() {
        let _ = fs::remove_file(marker);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_save_load_preserves_tracks_clips_keyframes_and_settings() {
        let mut tl = TimelineProject::new();
        let c1 = tl
            .add_clip(
                0,
                PathBuf::from("D:\\CAM\\clip | 1.OSV"),
                12.0,
                360,
                30.0,
                Some(0.0),
            )
            .unwrap();
        tl.find_clip_mut(c1).unwrap().2.trim_left_to(1.5);
        {
            let (_, _, clip) = tl.find_clip_mut(c1).unwrap();
            clip.edits.stabilization = Stabilization::Horizon;
            clip.edits.volume = 1.45;
            clip.edits.limit_enabled = true;
            clip.edits.limit_db = -3.5;
            clip.edits.reverb_mix = 0.35;
            clip.edits.opacity = 0.72;
            clip.edits.scale = 0.4;
            clip.edits.pos_x = 0.8;
            clip.edits.pos_y = -0.65;
            let mut img = ImageAdjustments {
                brightness: 0.25,
                whites: 0.6,
                blacks: -0.35,
                vibrance: 0.8,
                clarity: -0.5,
                texture: 0.45,
                lut_path: Some(PathBuf::from("archivo con espacios.cube")),
                lut_intensity: 0.66,
                dlog_m_recovery: true,
                contrast: 0.4,
                saturation: -0.3,
                exposure: 0.5,
                temperature: 0.2,
                tint: -0.25,
                highlights: -0.15,
                shadows: 0.35,
                ..ImageAdjustments::default()
            };
            img.hsl[2] = HslBand {
                hue: 0.3,
                saturation: 0.45,
                luminance: -0.2,
            };
            img.curves.luma = vec![[0.0, 0.0], [0.45, 0.62], [1.0, 1.0]];
            img.wheels.shadows = ColorWheel {
                x: -0.25,
                y: 0.35,
                luma: -0.15,
            };
            img.mask = ImageMask {
                shape: MaskShape::Circle,
                mode: MaskMode::OpacityCut,
                center_x: 0.15,
                center_y: -0.1,
                width: 0.6,
                height: 0.45,
                rotation: 22.5,
                feather: 0.2,
                invert: true,
            };
            clip.edits.image = img;
            clip.edits.keyframes.insert(
                90,
                Camera {
                    yaw: 45.0,
                    pitch: -10.0,
                    fov: 110.0,
                    roll: 5.0,
                    correction: 0.3,
                    panorama: true,
                },
            );
        }

        let proj = SavedProject {
            media_paths: vec![PathBuf::from("D:\\CAM\\clip | 1.OSV")],
            media_folders: vec!["B-Roll | Aéreo".to_owned(), "Audio".to_owned()],
            media_folder_map: vec![(
                PathBuf::from("D:\\CAM\\clip | 1.OSV"),
                "B-Roll | Aéreo".to_owned(),
            )],
            timeline: tl,
            playhead_sec: 3.25,
            timeline_zoom: 2.5,
            selected_clip_idx: Some(0),
            preview_quality: PreviewQuality::Original,
            backend: ComputeBackend::Cuda,
            export_codec: ExportCodec::HevcCpu,
            volume: 0.75,
            stitch: StitchOptions {
                use_tangent: true,
                use_occlusion: true,
                use_seam_align: false,
                feather_tenths_deg: 50,
            },
        };

        let tmp = std::env::temp_dir().join(format!("reversedji-proj-{}.rdji", std::process::id()));
        save_project(&tmp, &proj).unwrap();
        let loaded = load_project(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        assert_eq!(loaded.media_paths, proj.media_paths);
        assert_eq!(loaded.media_folders, proj.media_folders);
        assert_eq!(loaded.media_folder_map, proj.media_folder_map);
        assert!((loaded.playhead_sec - 3.25).abs() < 1e-4);
        assert!((loaded.timeline_zoom - 2.5).abs() < 1e-3);
        assert!(loaded.preview_quality == PreviewQuality::Original);
        assert!(loaded.backend == ComputeBackend::Cuda);
        assert!(loaded.export_codec == ExportCodec::HevcCpu);
        assert_eq!(loaded.stitch.feather_tenths_deg, 50);
        assert!(!loaded.stitch.use_seam_align);
        assert_eq!(loaded.timeline.video_track_count(), 2);
        assert_eq!(loaded.timeline.audio_track_count(), 1);
        let clip = &loaded.timeline.tracks[0].clips[0];
        assert_eq!(clip.path, PathBuf::from("D:\\CAM\\clip | 1.OSV"));
        assert!((clip.in_time - 1.5).abs() < 1e-4);
        assert!(clip.edits.stabilization == Stabilization::Horizon);
        assert!((clip.edits.volume - 1.45).abs() < 1e-4);
        assert!(clip.edits.limit_enabled);
        assert!((clip.edits.limit_db + 3.5).abs() < 1e-2);
        assert!((clip.edits.reverb_mix - 0.35).abs() < 1e-3);
        assert!((clip.edits.opacity - 0.72).abs() < 1e-3);
        assert!((clip.edits.scale - 0.4).abs() < 1e-3);
        assert!((clip.edits.pos_x - 0.8).abs() < 1e-3);
        assert!((clip.edits.pos_y + 0.65).abs() < 1e-3);
        let img = &clip.edits.image;
        assert_eq!(
            (
                img.whites,
                img.blacks,
                img.vibrance,
                img.clarity,
                img.texture
            ),
            (0.6, -0.35, 0.8, -0.5, 0.45)
        );
        assert!(img.dlog_m_recovery);
        assert_eq!(img.lut_intensity, 0.66);
        assert_eq!(
            img.lut_path,
            Some(PathBuf::from("archivo con espacios.cube"))
        );
        assert!((clip.edits.image.brightness - 0.25).abs() < 1e-3);
        assert!((clip.edits.image.contrast - 0.4).abs() < 1e-3);
        assert!((clip.edits.image.saturation + 0.3).abs() < 1e-3);
        assert!((clip.edits.image.exposure - 0.5).abs() < 1e-3);
        assert!((clip.edits.image.temperature - 0.2).abs() < 1e-3);
        assert!((clip.edits.image.tint + 0.25).abs() < 1e-3);
        assert!((clip.edits.image.highlights + 0.15).abs() < 1e-3);
        assert!((clip.edits.image.shadows - 0.35).abs() < 1e-3);
        assert!((clip.edits.image.hsl[2].saturation - 0.45).abs() < 1e-3);
        assert_eq!(clip.edits.image.curves.luma.len(), 3);
        assert!((clip.edits.image.curves.luma[1][1] - 0.62).abs() < 1e-3);
        assert!((clip.edits.image.wheels.shadows.y - 0.35).abs() < 1e-3);
        assert!(clip.edits.image.mask.shape == MaskShape::Circle);
        assert!(clip.edits.image.mask.mode == MaskMode::OpacityCut);
        assert!(clip.edits.image.mask.invert);
        assert!((clip.edits.image.mask.rotation - 22.5).abs() < 1e-2);
        let kf = clip.edits.keyframes.get(&90).unwrap();
        assert!((kf.yaw - 45.0).abs() < 1e-3);
        assert!(kf.panorama);
        assert!(!tmp.with_extension("rdji.tmp").exists());
    }

    #[test]
    fn emergency_save_path_formats_clean_filenames() {
        let path = emergency_save_path(Some("clip 360:test")).unwrap();
        let fname = path.file_name().unwrap().to_string_lossy();
        assert!(fname.starts_with("emergencia_clip_360_test_"));
        assert!(fname.ends_with(".rdji"));
        assert!(autosave_draft_path().is_some());
    }

    #[test]
    fn workspace_layout_serializes_and_parses_roundtrip() {
        let layout = WorkspaceLayout {
            library_width: 284.5,
            inspector_width: 312.0,
            timeline_height: 268.5,
        };
        let encoded = format_workspace_layout(layout);
        let parsed = parse_workspace_layout(&encoded).unwrap();
        assert!((parsed.library_width - 284.5).abs() < 0.2);
        assert!((parsed.inspector_width - 312.0).abs() < 0.2);
        assert!((parsed.timeline_height - 268.5).abs() < 0.2);
    }
}
