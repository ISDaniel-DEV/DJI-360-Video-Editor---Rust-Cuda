use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

#[cfg(test)]
use std::ops::RangeInclusive;

use anyhow::{Context, Result, ensure};

#[cfg(test)]
use crate::motion::Stabilization;
use crate::{
    backend::{
        ActiveBackendKind, BackendEngine, ComputeBackend, composite_layer_over, overlay_dimensions,
    },
    motion::Rotation,
    osv::{Clip, Decoder, PreviewQuality, Source, VideoFrame, find_ffmpeg},
    projection::{Camera, StitchOptions},
    timeline::{TimelineProject, TimelineSegment},
};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportMode {
    #[default]
    VideoAndAudio,
    AudioOnly,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportResolution {
    Hd720,
    #[default]
    FullHd1080,
    Qhd1440,
    Uhd4k2160,
}

impl ExportResolution {
    pub const ALL: [Self; 4] = [
        Self::Hd720,
        Self::FullHd1080,
        Self::Qhd1440,
        Self::Uhd4k2160,
    ];

    pub fn label(self, spatial_360: bool) -> &'static str {
        if spatial_360 {
            match self {
                Self::Hd720 => "2K (2048×1024)",
                Self::FullHd1080 => "4K (3840×1920)",
                Self::Qhd1440 => "5.7K (5760×2880)",
                Self::Uhd4k2160 => "8K (7680×3840)",
            }
        } else {
            match self {
                Self::Hd720 => "720p (HD)",
                Self::FullHd1080 => "1080p (Full HD)",
                Self::Qhd1440 => "1440p (2K)",
                Self::Uhd4k2160 => "2160p (4K UHD)",
            }
        }
    }

    pub fn dimensions(self, aspect: f32, spatial_360: bool) -> [usize; 2] {
        if spatial_360 {
            return match self {
                Self::Hd720 => [2048, 1024],
                Self::FullHd1080 => [3840, 1920],
                Self::Qhd1440 => [5760, 2880],
                Self::Uhd4k2160 => [7680, 3840],
            };
        }
        let aspect = aspect.clamp(0.25, 4.0);
        let short = match self {
            Self::Hd720 => 720.0_f32,
            Self::FullHd1080 => 1080.0,
            Self::Qhd1440 => 1440.0,
            Self::Uhd4k2160 => 2160.0,
        };
        let (w, h) = if aspect >= 1.0 {
            (
                ((short * aspect) / 2.0).round() as usize * 2,
                short as usize,
            )
        } else {
            (
                short as usize,
                ((short / aspect) / 2.0).round() as usize * 2,
            )
        };
        [w.max(2), h.max(2)]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportFps {
    #[default]
    Original,
    Fps24,
    Fps25,
    Fps30,
    Fps50,
    Fps60,
}

impl ExportFps {
    pub const ALL: [Self; 6] = [
        Self::Original,
        Self::Fps24,
        Self::Fps25,
        Self::Fps30,
        Self::Fps50,
        Self::Fps60,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::Fps24 => "24 fps",
            Self::Fps25 => "25 fps",
            Self::Fps30 => "30 fps",
            Self::Fps50 => "50 fps",
            Self::Fps60 => "60 fps",
        }
    }

    pub fn value(self) -> Option<(f64, &'static str)> {
        match self {
            Self::Original => None,
            Self::Fps24 => Some((24.0, "24")),
            Self::Fps25 => Some((25.0, "25")),
            Self::Fps30 => Some((30.0, "30")),
            Self::Fps50 => Some((50.0, "50")),
            Self::Fps60 => Some((60.0, "60")),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoQuality {
    Low,
    Medium,
    #[default]
    High,
    Ultra,
}

impl VideoQuality {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Ultra];

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Baja",
            Self::Medium => "Media",
            Self::High => "Alta",
            Self::Ultra => "Máxima",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioFormat {
    #[default]
    Mp3,
    M4a,
    Wav,
    Flac,
}

impl AudioFormat {
    pub const ALL: [Self; 4] = [Self::Mp3, Self::M4a, Self::Wav, Self::Flac];

    pub fn label(self) -> &'static str {
        match self {
            Self::Mp3 => "MP3",
            Self::M4a => "M4A (AAC)",
            Self::Wav => "WAV (Sin pérdida)",
            Self::Flac => "FLAC (Sin pérdida)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::M4a => "m4a",
            Self::Wav => "wav",
            Self::Flac => "flac",
        }
    }

    pub fn is_lossless(self) -> bool {
        matches!(self, Self::Wav | Self::Flac)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioBitrate {
    Kbps128,
    #[default]
    Kbps192,
    Kbps256,
    Kbps320,
}

impl AudioBitrate {
    pub const ALL: [Self; 4] = [Self::Kbps128, Self::Kbps192, Self::Kbps256, Self::Kbps320];

    pub fn label(self) -> &'static str {
        match self {
            Self::Kbps128 => "128 kbps (Estándar)",
            Self::Kbps192 => "192 kbps (Alta)",
            Self::Kbps256 => "256 kbps (Muy alta)",
            Self::Kbps320 => "320 kbps (Máxima)",
        }
    }

    pub fn ffmpeg_arg(self) -> &'static str {
        match self {
            Self::Kbps128 => "128k",
            Self::Kbps192 => "192k",
            Self::Kbps256 => "256k",
            Self::Kbps320 => "320k",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioSampleRate {
    Hz44100,
    #[default]
    Hz48000,
}

impl AudioSampleRate {
    pub const ALL: [Self; 2] = [Self::Hz44100, Self::Hz48000];

    pub fn hz(self) -> u32 {
        match self {
            Self::Hz44100 => 44100,
            Self::Hz48000 => 48000,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hz44100 => "44.1 kHz",
            Self::Hz48000 => "48 kHz",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportBitDepth {
    #[default]
    Bit8,
    Bit10,
}

impl ExportBitDepth {
    pub const ALL: [Self; 2] = [Self::Bit8, Self::Bit10];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bit8 => "8-bit (Estándar)",
            Self::Bit10 => "10-bit (HEVC Alta fidelidad)",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportCodec {
    #[default]
    Auto,
    H264Cpu,
    H264Nvenc,
    HevcCpu,
    HevcNvenc,
}

impl ExportCodec {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::H264Cpu,
        Self::H264Nvenc,
        Self::HevcCpu,
        Self::HevcNvenc,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Automático (NVENC si CUDA)",
            Self::H264Cpu => "H.264 (CPU libx264)",
            Self::H264Nvenc => "H.264 NVENC (GPU NVIDIA)",
            Self::HevcCpu => "HEVC H.265 (CPU libx265)",
            Self::HevcNvenc => "HEVC NVENC (GPU NVIDIA)",
        }
    }

    fn ffmpeg_args(
        self,
        active_backend: ActiveBackendKind,
        quality: VideoQuality,
        bit_depth: ExportBitDepth,
    ) -> (Vec<String>, &'static str) {
        let resolved = match (self, bit_depth) {
            (Self::Auto, ExportBitDepth::Bit10) => {
                if active_backend == ActiveBackendKind::Cuda && nvenc_encoder(true).is_some() {
                    Self::HevcNvenc
                } else {
                    Self::HevcCpu
                }
            }
            (Self::H264Nvenc, ExportBitDepth::Bit10) => Self::HevcNvenc,
            (Self::H264Cpu, ExportBitDepth::Bit10) => Self::HevcCpu,
            (Self::Auto, ExportBitDepth::Bit8) => {
                if active_backend == ActiveBackendKind::Cuda && nvenc_encoder(false).is_some() {
                    Self::H264Nvenc
                } else {
                    Self::H264Cpu
                }
            }
            (other, _) => other,
        };
        let (h264_crf, hevc_crf, nv_cq, cpu_preset, nv_preset) = match quality {
            VideoQuality::Low => ("25", "27", "26", "fast", "p4"),
            VideoQuality::Medium => ("20", "22", "21", "medium", "p5"),
            VideoQuality::High => ("17", "19", "18", "medium", "p6"),
            VideoQuality::Ultra => ("13", "15", "14", "slow", "p7"),
        };
        let (list, enc_pix_fmt): (&[&str], &'static str) = match (resolved, bit_depth) {
            (Self::HevcNvenc, ExportBitDepth::Bit10) => (
                &[
                    "-c:v",
                    "hevc_nvenc",
                    "-profile:v",
                    "main10",
                    "-preset",
                    nv_preset,
                    "-rc",
                    "vbr",
                    "-cq",
                    nv_cq,
                    "-b:v",
                    "0",
                    "-spatial-aq",
                    "1",
                    "-pix_fmt",
                    "p010le",
                    "-tag:v",
                    "hvc1",
                    "-colorspace",
                    "bt709",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-color_range",
                    "tv",
                ],
                "p010le",
            ),
            (Self::HevcCpu, ExportBitDepth::Bit10) => (
                &[
                    "-c:v",
                    "libx265",
                    "-preset",
                    cpu_preset,
                    "-crf",
                    hevc_crf,
                    "-pix_fmt",
                    "yuv420p10le",
                    "-tag:v",
                    "hvc1",
                    "-colorspace",
                    "bt709",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-color_range",
                    "tv",
                ],
                "yuv420p10le",
            ),
            (Self::H264Nvenc, _) => (
                &[
                    "-c:v",
                    "h264_nvenc",
                    "-preset",
                    nv_preset,
                    "-rc",
                    "vbr",
                    "-cq",
                    nv_cq,
                    "-b:v",
                    "0",
                    "-spatial-aq",
                    "1",
                    "-temporal-aq",
                    "1",
                    "-pix_fmt",
                    "yuv420p",
                    "-colorspace",
                    "bt709",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-color_range",
                    "tv",
                ],
                "yuv420p",
            ),
            (Self::HevcNvenc, _) => (
                &[
                    "-c:v",
                    "hevc_nvenc",
                    "-preset",
                    nv_preset,
                    "-rc",
                    "vbr",
                    "-cq",
                    nv_cq,
                    "-b:v",
                    "0",
                    "-spatial-aq",
                    "1",
                    "-pix_fmt",
                    "yuv420p",
                    "-tag:v",
                    "hvc1",
                    "-colorspace",
                    "bt709",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-color_range",
                    "tv",
                ],
                "yuv420p",
            ),
            (Self::HevcCpu, _) => (
                &[
                    "-c:v",
                    "libx265",
                    "-preset",
                    cpu_preset,
                    "-crf",
                    hevc_crf,
                    "-pix_fmt",
                    "yuv420p",
                    "-tag:v",
                    "hvc1",
                    "-colorspace",
                    "bt709",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-color_range",
                    "tv",
                ],
                "yuv420p",
            ),
            (Self::H264Cpu | Self::Auto, _) => (
                &[
                    "-c:v",
                    "libx264",
                    "-preset",
                    cpu_preset,
                    "-crf",
                    h264_crf,
                    "-pix_fmt",
                    "yuv420p",
                    "-colorspace",
                    "bt709",
                    "-color_primaries",
                    "bt709",
                    "-color_trc",
                    "bt709",
                    "-color_range",
                    "tv",
                ],
                "yuv420p",
            ),
        };
        (list.iter().map(|s| (*s).to_owned()).collect(), enc_pix_fmt)
    }
}

fn nvenc_encoder(main10: bool) -> Option<&'static Path> {
    static H264: OnceLock<Option<PathBuf>> = OnceLock::new();
    static MAIN10: OnceLock<Option<PathBuf>> = OnceLock::new();
    let supported = if main10 { &MAIN10 } else { &H264 };
    supported
        .get_or_init(|| {
            let alternative = std::env::var_os("REVERSE_DJI_NVENC_FFMPEG")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .map(|p| p.with_file_name("ffmpeg-nvenc.exe"))
                });
            std::iter::once(PathBuf::from(find_ffmpeg()))
                .chain(alternative.filter(|p| p.is_file()))
                .find(|path| probe_nvenc(path, main10))
        })
        .as_deref()
}

fn video_encoder(args: &[String]) -> Command {
    if args.iter().any(|arg| arg.ends_with("_nvenc"))
        && let Some(path) = nvenc_encoder(args.iter().any(|arg| arg == "main10"))
    {
        return Command::new(path);
    }
    Command::new(find_ffmpeg())
}

fn probe_nvenc(path: &Path, main10: bool) -> bool {
    let mut command = Command::new(path);
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            if main10 { "p010le" } else { "yuv420p" },
            "-s",
            "320x180",
            "-r",
            "30",
            "-i",
            "pipe:0",
            "-frames:v",
            "1",
            "-c:v",
            if main10 { "hevc_nvenc" } else { "h264_nvenc" },
            "-profile:v",
            if main10 { "main10" } else { "high" },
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
        let frame = vec![0_u8; 320 * 180 * 3 / if main10 { 1 } else { 2 }];
        let _ = stdin.write_all(&frame);
    }
    child.wait().is_ok_and(|status| status.success())
}

#[cfg(test)]
pub struct ExportOptions {
    pub frames: RangeInclusive<u32>,
    pub size: [usize; 2],
    pub stabilization: Stabilization,
    pub stitch: StitchOptions,
    pub backend: ComputeBackend,
    pub codec: ExportCodec,
    pub spatial_360: bool,
}

pub struct TimelineExportOptions {
    pub size: [usize; 2],
    pub fps: ExportFps,
    pub stitch: StitchOptions,
    pub backend: ComputeBackend,
    pub codec: ExportCodec,
    pub bit_depth: ExportBitDepth,
    pub deband: bool,
    pub video_quality: VideoQuality,
    pub include_audio: bool,
    pub audio_bitrate: AudioBitrate,
    pub audio_sample_rate: AudioSampleRate,
    pub spatial_360: bool,
    pub fallback_camera: Camera,
    pub overwrite: bool,
}

pub struct AudioExportOptions {
    pub format: AudioFormat,
    pub bitrate: AudioBitrate,
    pub sample_rate: AudioSampleRate,
    pub overwrite: bool,
}

pub fn interpolate_camera(
    keyframes: &BTreeMap<u32, Camera>,
    frame: u32,
    easing: usize,
) -> Option<Camera> {
    let before = keyframes.range(..=frame).next_back();
    let after = keyframes.range(frame..).next();
    match (before, after) {
        (Some((a, first)), Some((b, last))) if a != b => {
            let t = (frame - a) as f32 / (b - a) as f32;
            let t = match easing {
                1 => t * t * (3.0 - 2.0 * t),
                2 => t * t,
                3 => 1.0 - (1.0 - t) * (1.0 - t),
                4 => {
                    let s = t * t * (3.0 - 2.0 * t);
                    t + (s - t) * 0.45
                }
                _ => t,
            };
            Some(first.blend(*last, t))
        }
        (Some((_, camera)), _) | (_, Some((_, camera))) => Some(*camera),
        _ => None,
    }
}

fn build_timeline_audio_filter(
    timeline: &TimelineProject,
    sources: &HashMap<PathBuf, Source>,
    total_dur_sec: f64,
    first_file_input_idx: usize,
    anull_input_idx: usize,
    sample_rate_hz: u32,
) -> (Vec<PathBuf>, String) {
    let mut unique_audio_paths: Vec<PathBuf> = Vec::new();
    let mut path_to_input_idx: HashMap<PathBuf, usize> = HashMap::new();
    for track in &timeline.tracks {
        if track.muted {
            continue;
        }
        for clip in &track.clips {
            let vol = clip.edits.volume.clamp(0.0, 2.0);
            let has_audio =
                clip.is_audio_only() || sources.get(&clip.path).is_some_and(|s| s.has_audio);
            if vol > 0.001 && has_audio && !path_to_input_idx.contains_key(&clip.path) {
                let idx = first_file_input_idx + unique_audio_paths.len();
                path_to_input_idx.insert(clip.path.clone(), idx);
                unique_audio_paths.push(clip.path.clone());
            }
        }
    }

    let mut filter_parts: Vec<String> = Vec::new();
    let mut mix_labels: Vec<String> = Vec::new();
    let mut clip_audio_idx = 0_usize;
    for track in &timeline.tracks {
        if track.muted {
            continue;
        }
        for clip in &track.clips {
            let vol = clip.edits.volume.clamp(0.0, 2.0);
            if vol <= 0.001 || clip.timeline_start >= total_dur_sec - 1e-4 {
                continue;
            }
            let Some(&inp) = path_to_input_idx.get(&clip.path) else {
                continue;
            };
            let dur = clip
                .duration()
                .min((total_dur_sec - clip.timeline_start).max(0.0));
            if dur <= 1e-4 {
                continue;
            }
            let vol_filter = if (vol - 1.0).abs() > 0.005 {
                format!(",volume={vol:.3}")
            } else {
                String::new()
            };
            let rev = clip.edits.reverb_mix.clamp(0.0, 1.0);
            let reverb_filter = if rev > 0.005 {
                let d0 = (0.38 * rev).clamp(0.05, 0.55);
                let d1 = (0.28 * rev).clamp(0.04, 0.45);
                let d2 = (0.20 * rev).clamp(0.03, 0.36);
                let d3 = (0.14 * rev).clamp(0.02, 0.28);
                let in_g = (1.0 - 0.22 * rev).clamp(0.7, 1.0);
                let out_g = (0.85 + 0.15 * rev).clamp(0.85, 1.0);
                format!(",aecho={in_g:.2}:{out_g:.2}:37|59|89|127:{d0:.2}|{d1:.2}|{d2:.2}|{d3:.2}")
            } else {
                String::new()
            };
            let lim_filter = if clip.edits.limit_enabled {
                let ceil = crate::waveform::db_to_linear(clip.edits.limit_db).clamp(0.0625, 1.0);
                format!(",alimiter=limit={ceil:.4}:attack=5:release=80:level=disabled")
            } else {
                String::new()
            };
            let delay_ms = (clip.timeline_start * 1000.0).round() as u64;
            let delay_filter = if delay_ms > 0 {
                format!(",adelay={delay_ms}|{delay_ms}")
            } else {
                String::new()
            };
            let label = format!("[ac{clip_audio_idx}]");
            clip_audio_idx += 1;
            filter_parts.push(format!(
                "[{inp}:a:0]atrim=start={:.6}:duration={dur:.6},asetpts=PTS-STARTPTS{vol_filter}{reverb_filter}{lim_filter},aformat=sample_rates={sample_rate_hz}:channel_layouts=stereo{delay_filter}{label}",
                clip.in_time
            ));
            mix_labels.push(label);
        }
    }
    if mix_labels.is_empty() {
        filter_parts.push(format!(
            "[{anull_input_idx}:a]atrim=duration={total_dur_sec:.6},asetpts=PTS-STARTPTS[aout]"
        ));
    } else {
        filter_parts.push(format!(
            "[{anull_input_idx}:a]atrim=duration={total_dur_sec:.6},asetpts=PTS-STARTPTS[abase]"
        ));
        let all_inputs = format!("[abase]{}", mix_labels.join(""));
        let n_inputs = 1 + mix_labels.len();
        filter_parts.push(format!(
            "{all_inputs}amix=inputs={n_inputs}:duration=first:dropout_transition=0:normalize=0,alimiter=limit=0.98:attack=5:release=50:level=disabled[aout]"
        ));
    }
    (unique_audio_paths, filter_parts.join(";"))
}

pub fn write_timeline_audio(
    timeline: &TimelineProject,
    output: &Path,
    options: AudioExportOptions,
    mut progress: impl FnMut(u32, u32) -> Result<()>,
) -> Result<()> {
    ensure!(
        options.overwrite || !output.exists(),
        "El archivo de destino ya existe"
    );
    let total_dur = timeline.total_duration();
    ensure!(total_dur > 1e-4, "La línea de tiempo está vacía");

    let mut sources: HashMap<PathBuf, Source> = HashMap::new();
    for track in &timeline.tracks {
        if track.muted {
            continue;
        }
        for clip in &track.clips {
            if !clip.is_audio_only() && !sources.contains_key(&clip.path) {
                let src = Source::open(&clip.path)?;
                sources.insert(clip.path.clone(), src);
            }
        }
    }

    let sr = options.sample_rate.hz();
    let (unique_audio_paths, filter_complex) =
        build_timeline_audio_filter(timeline, &sources, total_dur, 1, 0, sr);
    let staged = StagedFile::create(output)?;
    progress(0, 1)?;

    let mut command = Command::new(find_ffmpeg());
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-f",
        "lavfi",
        "-i",
        &format!("anullsrc=r={sr}:cl=stereo"),
    ]);
    for p in &unique_audio_paths {
        command.arg("-i").arg(p);
    }
    command.args(["-filter_complex", &filter_complex, "-map", "[aout]"]);
    match options.format {
        AudioFormat::Mp3 => {
            command.args(["-c:a", "libmp3lame", "-b:a", options.bitrate.ffmpeg_arg()]);
        }
        AudioFormat::M4a => {
            command.args([
                "-c:a",
                "aac",
                "-b:a",
                options.bitrate.ffmpeg_arg(),
                "-movflags",
                "+faststart",
            ]);
        }
        AudioFormat::Wav => {
            command.args(["-c:a", "pcm_s16le"]);
        }
        AudioFormat::Flac => {
            command.args(["-c:a", "flac"]);
        }
    }
    command
        .arg(&staged.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output_res = command
        .output()
        .context("No se pudo iniciar FFmpeg para exportar audio")?;
    ensure!(
        output_res.status.success(),
        "FFmpeg no terminó la exportación de audio. {}",
        String::from_utf8_lossy(&output_res.stderr).trim()
    );
    move_to_destination(&staged.0, output, options.overwrite)?;
    progress(1, 1)?;
    Ok(())
}

/// Builds per-clip temporal+spatial FFmpeg video denoising stages (`atadenoise` + `hqdn3d`)
/// enabled only during the exact timeline intervals where clips have `denoise > 0`.
fn build_temporal_denoise_filter(timeline: &TimelineProject, total_dur_sec: f64) -> String {
    let mut buckets: BTreeMap<u32, Vec<(f64, f64)>> = BTreeMap::new();
    for track in &timeline.tracks {
        if track.hidden {
            continue;
        }
        for clip in &track.clips {
            let d = clip.edits.image.denoise.clamp(0.0, 1.0);
            if d < 0.01 {
                continue;
            }
            let start = clip.timeline_start.clamp(0.0, total_dur_sec);
            let end = clip.timeline_end().clamp(start, total_dur_sec);
            if end - start <= 1e-4 {
                continue;
            }
            let key = (d * 20.0).round().clamp(1.0, 20.0) as u32;
            buckets.entry(key).or_default().push((start, end));
        }
    }
    if buckets.is_empty() {
        return String::new();
    }
    let mut filters = Vec::new();
    for (bucket, mut ranges) in buckets {
        ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (s, e) in ranges {
            if let Some(last) = merged.last_mut() {
                if s <= last.1 + 0.02 {
                    last.1 = last.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }
        let d = f64::from(bucket) / 20.0;
        let a0 = 0.015 + 0.045 * d;
        let b0 = 0.030 + 0.090 * d;
        let a1 = 0.025 + 0.065 * d;
        let b1 = 0.050 + 0.130 * d;
        let ls = 0.4 + 2.4 * d;
        let cs = 1.2 + 4.4 * d;
        let lt = 1.5 + 5.0 * d;
        let ct = 2.0 + 6.5 * d;

        let covers_all =
            merged.len() == 1 && merged[0].0 <= 0.02 && merged[0].1 >= total_dur_sec - 0.02;
        if covers_all {
            filters.push(format!(
                "atadenoise=0a={a0:.3}:0b={b0:.3}:1a={a1:.3}:1b={b1:.3}:2a={a1:.3}:2b={b1:.3}:s=7,hqdn3d={ls:.2}:{cs:.2}:{lt:.2}:{ct:.2}"
            ));
        } else {
            let cond = merged
                .iter()
                .map(|(s, e)| format!("between(t,{s:.3},{e:.3})"))
                .collect::<Vec<_>>()
                .join("+");
            filters.push(format!(
                "atadenoise=0a={a0:.3}:0b={b0:.3}:1a={a1:.3}:1b={b1:.3}:2a={a1:.3}:2b={b1:.3}:s=7:enable='{cond}',hqdn3d=luma_spatial={ls:.2}:chroma_spatial={cs:.2}:luma_tmp={lt:.2}:chroma_tmp={ct:.2}:enable='{cond}'"
            ));
        }
    }
    filters.join(",")
}

pub fn write_timeline_mp4(
    timeline: &TimelineProject,
    output: &Path,
    options: TimelineExportOptions,
    mut progress: impl FnMut(u32, u32) -> Result<()>,
) -> Result<()> {
    ensure!(
        options.overwrite || !output.exists(),
        "El archivo de destino ya existe"
    );
    let segments = timeline.segments();
    ensure!(!segments.is_empty(), "La línea de tiempo está vacía");

    // Open unique .OSV sources once (including underlying tracks behind overlays)
    let mut sources: HashMap<PathBuf, Source> = HashMap::new();
    let mut base_fps = 0.0_f64;
    let mut base_fps_str = None;
    for track in &timeline.tracks {
        if track.hidden && track.muted {
            continue;
        }
        for clip in &track.clips {
            let image = &clip.edits.image;
            if !track.hidden
                && image.lut_intensity > 0.0
                && let Some(path) = &image.lut_path
            {
                ensure!(
                    crate::lut3d::load_cached_lut(path).is_some(),
                    "LUT no disponible: {}",
                    path.display()
                );
            }
            if !clip.is_audio_only() && !sources.contains_key(&clip.path) {
                // Decode at full native sensor resolution (3840x3840 / 3000x3000 per lens)
                // so exports never lose detail to preview downscaling.
                let src = Source::open_with_quality(&clip.path, PreviewQuality::Original)?;
                if base_fps_str.is_none() && !track.hidden {
                    base_fps = 1.0 / src.timing.seconds(1);
                    base_fps_str = Some(src.timing.fps());
                }
                sources.insert(clip.path.clone(), src);
            }
        }
    }
    if base_fps_str.is_none() {
        if let Some(src) = sources.values().next() {
            base_fps = 1.0 / src.timing.seconds(1);
            base_fps_str = Some(src.timing.fps());
        } else {
            base_fps = 30.0;
            base_fps_str = Some("30/1".to_owned());
        }
    }
    let (fps, fps_str) = match options.fps.value() {
        Some((f, s)) => (f, s.to_owned()),
        None => (
            base_fps.max(1.0),
            base_fps_str.context("No hay ningún clip de vídeo válido en la línea de tiempo")?,
        ),
    };

    // Compute exact integer frame count per segment so total frames & audio stay locked
    struct PlannedSeg {
        seg: TimelineSegment,
        frame_count: u32,
    }
    let mut planned = Vec::with_capacity(segments.len());
    let mut total_frames = 0_u32;
    for seg in segments {
        let count = ((seg.end - seg.start) * fps).round().max(1.0) as u32;
        total_frames += count;
        planned.push(PlannedSeg {
            seg,
            frame_count: count,
        });
    }

    let [width, height] = options.size;
    let mut engine = BackendEngine::new(options.backend);
    let (codec_args, enc_pix_fmt) = options.codec.ffmpeg_args(
        engine.active_kind(),
        options.video_quality,
        options.bit_depth,
    );
    #[cfg(test)]
    eprintln!(
        "Video encoder: {} {:?}",
        codec_args[1],
        video_encoder(&codec_args).get_program()
    );
    let staged = StagedFile::create(output)?;

    let total_dur_sec = f64::from(total_frames) / fps;
    let sr = options.audio_sample_rate.hz();

    let mut command = video_encoder(&codec_args);
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgb48le",
        "-video_size",
        &format!("{width}x{height}"),
        "-framerate",
        &fps_str,
        "-i",
        "pipe:0",
    ]);
    let temporal_denoise = build_temporal_denoise_filter(timeline, total_dur_sec);
    let filter_pix_fmt = match options.bit_depth {
        ExportBitDepth::Bit8 => "yuv420p",
        ExportBitDepth::Bit10 => "yuv420p10le",
    };
    let mut vf_stages = vec![format!(
        "scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,format={filter_pix_fmt}"
    )];
    if options.deband {
        vf_stages.push("deband=1thr=0.02:2thr=0.02:3thr=0.02:blur=1".to_owned());
    }
    if !temporal_denoise.is_empty() {
        vf_stages.push(temporal_denoise);
    }
    if enc_pix_fmt != filter_pix_fmt {
        vf_stages.push(format!("format={enc_pix_fmt}"));
    }
    let bt709_vf = vf_stages.join(",");
    if options.include_audio {
        let (unique_audio_paths, audio_filter) =
            build_timeline_audio_filter(timeline, &sources, total_dur_sec, 2, 1, sr);
        let filter_complex = format!("[0:v:0]{bt709_vf}[vout];{audio_filter}");
        command.args(["-f", "lavfi", "-i", &format!("anullsrc=r={sr}:cl=stereo")]);
        for p in &unique_audio_paths {
            command.arg("-i").arg(p);
        }
        command.args([
            "-filter_complex",
            &filter_complex,
            "-map",
            "[vout]",
            "-map",
            "[aout]",
            "-c:a",
            "aac",
            "-b:a",
            options.audio_bitrate.ffmpeg_arg(),
        ]);
    } else {
        command.args(["-vf", &bt709_vf, "-map", "0:v:0", "-an"]);
    }
    command
        .args(&codec_args)
        .args(["-movflags", "+faststart"])
        .arg(&staged.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut encoder = Encoder(
        command
            .spawn()
            .context("No se pudo iniciar el codificador FFmpeg")?,
    );
    let mut stdin = encoder.0.stdin.take().unwrap();
    let mut stderr = encoder.0.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        let mut details = String::new();
        let _ = stderr.read_to_string(&mut details);
        details
    });

    let mut done_frames = 0_u32;
    let mut frame_token = 1_u64;
    let gap_frame: Vec<u16> = [13_u16 * 257, 17 * 257, 22 * 257].repeat(width * height);
    struct ExportDecoderState {
        decoder: Decoder,
        next_frame: u32,
        last_frame: Option<(u32, VideoFrame)>,
    }
    let mut decoders: HashMap<u64, ExportDecoderState> = HashMap::new();

    for item in &planned {
        for local_idx in 0..item.frame_count {
            let seg_time = item.seg.start + f64::from(local_idx) / fps;
            let stack = timeline.visible_clips_at(seg_time);
            // Release finished decoders once the playhead moves past a clip's end.
            decoders.retain(|id, _| {
                timeline
                    .find_clip(*id)
                    .is_some_and(|(_, _, c)| seg_time < c.timeline_end() + 0.05)
            });

            let mut rgb_out: Vec<u16> = if stack.is_empty() {
                gap_frame.clone()
            } else {
                let mut decode_clip =
                    |clip_info: &crate::timeline::TimelineClip| -> Result<(&Source, VideoFrame)> {
                        let source = sources.get(&clip_info.path).unwrap();
                        let target_src_frame = clip_info.source_frame_at(seg_time);
                        let need_respawn = match decoders.get(&clip_info.id) {
                            Some(st) => {
                                if st
                                    .last_frame
                                    .as_ref()
                                    .is_some_and(|(f, _)| *f == target_src_frame)
                                {
                                    false
                                } else {
                                    target_src_frame < st.next_frame
                                        || target_src_frame > st.next_frame.saturating_add(30)
                                }
                            }
                            None => true,
                        };
                        if need_respawn {
                            let dec =
                                source.decoder_p010(&clip_info.path, target_src_frame, || {})?;
                            decoders.insert(
                                clip_info.id,
                                ExportDecoderState {
                                    decoder: dec,
                                    next_frame: target_src_frame,
                                    last_frame: None,
                                },
                            );
                        }
                        let st = decoders.get_mut(&clip_info.id).unwrap();
                        if let Some((cur, im)) = &st.last_frame {
                            if *cur == target_src_frame {
                                return Ok((source, im.clone()));
                            }
                        }
                        while st.next_frame <= target_src_frame {
                            let picked = st.decoder.first()?;
                            let idx = st.next_frame;
                            st.next_frame += 1;
                            st.last_frame = Some((idx, picked));
                        }
                        Ok((source, st.last_frame.as_ref().unwrap().1.clone()))
                    };

                if stack.len() == 1 && stack[0].1.is_opaque_fullscreen() {
                    let clip_info = stack[0].1;
                    let target_src_frame = clip_info.source_frame_at(seg_time);
                    let (source, img) = decode_clip(clip_info)?;
                    let clip = Clip {
                        lenses: source.lenses,
                        frame: img,
                    };
                    let camera = interpolate_camera(
                        &clip_info.edits.keyframes,
                        target_src_frame,
                        clip_info.edits.easing,
                    )
                    .unwrap_or(options.fallback_camera);
                    let rotation = source.motion.as_ref().map_or(Rotation::IDENTITY, |motion| {
                        motion.correction(target_src_frame, clip_info.edits.stabilization)
                    });
                    let mut rgb = engine.render_rgb48(
                        &clip,
                        frame_token,
                        camera,
                        rotation,
                        options.stitch,
                        width,
                        height,
                    );
                    engine.grade(&mut rgb, width, height, 3, &clip_info.edits.image);
                    frame_token += 1;
                    rgb
                } else {
                    let mut canvas = gap_frame.clone();
                    for (_, clip_info) in stack {
                        let target_src_frame = clip_info.source_frame_at(seg_time);
                        let (source, img) = decode_clip(clip_info)?;
                        let clip = Clip {
                            lenses: source.lenses,
                            frame: img,
                        };
                        let camera = interpolate_camera(
                            &clip_info.edits.keyframes,
                            target_src_frame,
                            clip_info.edits.easing,
                        )
                        .unwrap_or(options.fallback_camera);
                        let rotation =
                            source.motion.as_ref().map_or(Rotation::IDENTITY, |motion| {
                                motion.correction(target_src_frame, clip_info.edits.stabilization)
                            });
                        let (ow, oh) = overlay_dimensions(width, height, clip_info.edits.scale);
                        let mut layer_rgb = engine.render_rgb48(
                            &clip,
                            frame_token,
                            camera,
                            rotation,
                            options.stitch,
                            ow,
                            oh,
                        );
                        engine.grade(&mut layer_rgb, ow, oh, 3, &clip_info.edits.image);
                        frame_token += 1;
                        composite_layer_over(
                            &mut canvas,
                            width,
                            height,
                            &layer_rgb,
                            ow,
                            oh,
                            clip_info.edits.pos_x,
                            clip_info.edits.pos_y,
                            clip_info.edits.opacity,
                            3,
                            Some(clip_info.edits.image.mask),
                        );
                    }
                    canvas
                }
            };

            // Dither once after compositing, before the final reduction to 8-bit YUV.
            if options.bit_depth == ExportBitDepth::Bit8 {
                use rayon::prelude::*;
                rgb_out
                    .par_chunks_exact_mut(width * 3)
                    .enumerate()
                    .for_each(|(y, row)| {
                        for (x, pixel) in row.chunks_exact_mut(3).enumerate() {
                            let noise = crate::backend::tpdf_dither(x, y, 0) * 257.0;
                            for c in pixel {
                                *c = (*c as f32 + noise).round() as u16;
                            }
                        }
                    });
            }
            if let Err(error) = stdin.write_all(bytemuck::cast_slice(&rgb_out)) {
                drop(stdin);
                let _ = encoder.0.wait();
                let details = errors.join().unwrap_or_default();
                anyhow::bail!(
                    "FFmpeg no pudo codificar el fotograma {done_frames}. {error}. {}",
                    details.trim()
                );
            }
            done_frames += 1;
            progress(done_frames, total_frames)?;
        }
    }

    drop(stdin);
    let status = encoder.0.wait()?;
    let details = errors.join().unwrap_or_default();
    ensure!(
        status.success(),
        "FFmpeg no terminó la exportación. {}",
        details.trim()
    );

    if options.spatial_360 {
        let spatial_stage = StagedFile::create(output)?;
        inject_spatial_360_atoms(&staged.0, &spatial_stage.0)?;
        move_to_destination(&spatial_stage.0, output, options.overwrite)?;
    } else {
        move_to_destination(&staged.0, output, options.overwrite)?;
    }
    Ok(())
}

#[cfg(test)]
pub fn write_mp4(
    input: &Path,
    output: &Path,
    options: ExportOptions,
    camera_at: impl Fn(u32) -> Camera,
    mut progress: impl FnMut(u32, u32) -> Result<()>,
) -> Result<()> {
    ensure!(!output.exists(), "El archivo de destino ya existe");
    let source = Source::open_with_quality(input, PreviewQuality::Original)?;
    let first = *options.frames.start();
    let last = *options.frames.end();
    ensure!(
        first <= last && last < source.timing.frames,
        "Intervalo de exportación vacío o inválido"
    );
    let total = last - first + 1;
    let [width, height] = options.size;
    let mut engine = BackendEngine::new(options.backend);
    let (codec_args, _) = options.codec.ffmpeg_args(
        engine.active_kind(),
        VideoQuality::High,
        ExportBitDepth::Bit8,
    );
    let staged = StagedFile::create(output)?;
    let mut command = video_encoder(&codec_args);
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-y",
        "-f",
        "rawvideo",
        "-pixel_format",
        "rgb24",
        "-video_size",
        &format!("{width}x{height}"),
        "-framerate",
        &source.timing.fps(),
        "-i",
        "pipe:0",
    ]);
    if source.has_audio {
        command
            .args(["-ss", &format!("{:.6}", source.timing.seconds(first)), "-i"])
            .arg(input);
    }
    command.args([
        "-vf",
        "scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,format=yuv420p",
        "-map",
        "0:v:0",
    ]);
    if source.has_audio {
        command.args(["-map", "1:a:0", "-c:a", "aac", "-b:a", "192k"]);
    }
    command
        .args(["-t", &format!("{:.6}", source.timing.seconds(total))])
        .args(codec_args)
        .args(["-movflags", "+faststart"])
        .arg(&staged.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut encoder = Encoder(
        command
            .spawn()
            .context("No se pudo iniciar el codificador FFmpeg")?,
    );
    let mut stdin = encoder.0.stdin.take().unwrap();
    let mut stderr = encoder.0.stderr.take().unwrap();
    let errors = thread::spawn(move || {
        let mut details = String::new();
        let _ = stderr.read_to_string(&mut details);
        details
    });
    let decoder = source.decoder_p010(input, first, || {})?;
    let mut frame_token = 1_u64;
    for frame in options.frames {
        let clip = Clip {
            lenses: source.lenses,
            frame: decoder.first()?,
        };
        let camera = camera_at(frame);
        let rotation = source.motion.as_ref().map_or(Rotation::IDENTITY, |motion| {
            motion.correction(frame, options.stabilization)
        });
        let rgb = engine.render_rgb(
            &clip,
            frame_token,
            camera,
            rotation,
            options.stitch,
            width,
            height,
        );
        frame_token += 1;
        if let Err(error) = stdin.write_all(&rgb) {
            drop(stdin);
            let _ = encoder.0.wait();
            let details = errors.join().unwrap_or_default();
            anyhow::bail!(
                "FFmpeg no pudo codificar el fotograma {frame}. {error}. {}",
                details.trim()
            );
        }
        progress(frame - first + 1, total)?;
    }
    drop(decoder);
    drop(stdin);
    let status = encoder.0.wait()?;
    let details = errors.join().unwrap_or_default();
    ensure!(
        status.success(),
        "FFmpeg no terminó la exportación. {}",
        details.trim()
    );

    if options.spatial_360 {
        let spatial_stage = StagedFile::create(output)?;
        inject_spatial_360_atoms(&staged.0, &spatial_stage.0)?;
        move_to_destination(&spatial_stage.0, output, false)?;
    } else {
        move_to_destination(&staged.0, output, false)?;
    }
    Ok(())
}

fn move_to_destination(src: &Path, output: &Path, overwrite: bool) -> Result<()> {
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut video = File::open(src)?;
    let mut opts = OpenOptions::new();
    opts.write(true);
    if overwrite {
        opts.create(true).truncate(true);
    } else {
        opts.create_new(true);
    }
    let mut dest = opts
        .open(output)
        .context("No se pudo crear el archivo de destino")?;
    if let Err(error) = io::copy(&mut video, &mut dest).and_then(|_| dest.sync_all()) {
        drop(dest);
        let _ = fs::remove_file(output);
        return Err(error).context("No se pudo guardar el archivo exportado");
    }
    Ok(())
}

fn build_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out
}

fn build_spatial_boxes() -> Vec<u8> {
    // st3d: version(1)=0, flags(3)=0, stereo_mode(1)=0 (monoscopic)
    let st3d = build_box(b"st3d", &[0, 0, 0, 0, 0]);
    // svhd: FullBox + "ReverseDJI\0"
    let mut svhd_payload = vec![0, 0, 0, 0];
    svhd_payload.extend_from_slice(b"ReverseDJI\0");
    let svhd = build_box(b"svhd", &svhd_payload);
    // prhd: FullBox + yaw(4)=0, pitch(4)=0, roll(4)=0
    let prhd = build_box(b"prhd", &[0; 16]);
    // equi: FullBox + bounds top/bottom/left/right = 0
    let equi = build_box(b"equi", &[0; 20]);
    let mut proj_payload = Vec::with_capacity(prhd.len() + equi.len());
    proj_payload.extend_from_slice(&prhd);
    proj_payload.extend_from_slice(&equi);
    let proj = build_box(b"proj", &proj_payload);
    let mut sv3d_payload = Vec::with_capacity(svhd.len() + proj.len());
    sv3d_payload.extend_from_slice(&svhd);
    sv3d_payload.extend_from_slice(&proj);
    let sv3d = build_box(b"sv3d", &sv3d_payload);

    let mut combined = Vec::with_capacity(st3d.len() + sv3d.len());
    combined.extend_from_slice(&st3d);
    combined.extend_from_slice(&sv3d);
    combined
}

/// Injects `st3d` + `sv3d` (`svhd` + `proj` + `equi`) into the video track's sample entry
/// and adjusts `stco`/`co64` offsets if `moov` precedes `mdat`.
pub fn inject_spatial_360_atoms(src_path: &Path, dst_path: &Path) -> Result<()> {
    let mut src = File::open(src_path)?;
    let total_len = src.metadata()?.len();
    let mut pos = 0_u64;
    let mut moov_range = None;
    let mut mdat_pos = None;
    while pos + 8 <= total_len {
        src.seek(SeekFrom::Start(pos))?;
        let mut hdr = [0_u8; 8];
        src.read_exact(&mut hdr)?;
        let size32 = u32::from_be_bytes(hdr[0..4].try_into().unwrap());
        let kind: [u8; 4] = hdr[4..8].try_into().unwrap();
        let size = match size32 {
            0 => total_len - pos,
            1 => {
                let mut ext = [0_u8; 8];
                src.read_exact(&mut ext)?;
                u64::from_be_bytes(ext)
            }
            n => u64::from(n),
        };
        ensure!(size >= 8 && pos + size <= total_len, "Caja MP4 inválida");
        if &kind == b"moov" {
            moov_range = Some((pos, size));
        } else if &kind == b"mdat" && mdat_pos.is_none() {
            mdat_pos = Some(pos);
        }
        pos += size;
    }

    let (moov_start, moov_size) = moov_range.context("Falta caja moov en MP4 exportado")?;
    ensure!(moov_size <= 64 * 1024 * 1024, "Caja moov demasiado grande");
    src.seek(SeekFrom::Start(moov_start))?;
    let mut moov = vec![0_u8; moov_size as usize];
    src.read_exact(&mut moov)?;

    let spatial = build_spatial_boxes();
    let delta = spatial.len();
    let inserted = insert_spatial_into_moov(&mut moov, &spatial)?;
    ensure!(
        inserted,
        "No se encontró entrada de muestra de vídeo en moov"
    );

    if mdat_pos.is_some_and(|mdat| moov_start < mdat) {
        shift_chunk_offsets_in_moov(&mut moov, delta as u64)?;
    }

    let mut dst = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dst_path)?;
    src.seek(SeekFrom::Start(0))?;
    io::copy(&mut Read::by_ref(&mut src).take(moov_start), &mut dst)?;
    dst.write_all(&moov)?;
    src.seek(SeekFrom::Start(moov_start + moov_size))?;
    io::copy(&mut src, &mut dst)?;
    dst.flush()?;
    Ok(())
}

fn box_span(buf: &[u8], off: usize, end: usize) -> Result<(usize, [u8; 4], usize)> {
    ensure!(off + 8 <= end, "Caja MP4 truncada");
    let sz32 = u32::from_be_bytes(buf[off..off + 4].try_into().unwrap());
    let kind: [u8; 4] = buf[off + 4..off + 8].try_into().unwrap();
    ensure!(sz32 >= 8, "Tamaño extendido no soportado en moov");
    let sz = sz32 as usize;
    ensure!(off + sz <= end, "Caja MP4 fuera de límites");
    Ok((off + 8, kind, off + sz))
}

fn add_box_size(buf: &mut [u8], off: usize, delta: usize) {
    let old = u32::from_be_bytes(buf[off..off + 4].try_into().unwrap());
    let new = old + delta as u32;
    buf[off..off + 4].copy_from_slice(&new.to_be_bytes());
}

fn find_child(
    buf: &[u8],
    start: usize,
    end: usize,
    target: &[u8; 4],
) -> Result<Option<(usize, usize, usize)>> {
    let mut cur = start;
    while cur < end {
        let (payload, kind, box_end) = box_span(buf, cur, end)?;
        if &kind == target {
            return Ok(Some((cur, payload, box_end)));
        }
        cur = box_end;
    }
    Ok(None)
}

fn insert_spatial_into_moov(moov: &mut Vec<u8>, spatial: &[u8]) -> Result<bool> {
    let (moov_payload, _, moov_end) = box_span(moov, 0, moov.len())?;
    let mut cur = moov_payload;
    while cur < moov_end {
        let (trak_p, kind, trak_end) = box_span(moov, cur, moov_end)?;
        if &kind == b"trak" {
            if let Some((mdia_off, mdia_p, mdia_end)) = find_child(moov, trak_p, trak_end, b"mdia")?
            {
                if let Some((_, hdlr_p, hdlr_end)) = find_child(moov, mdia_p, mdia_end, b"hdlr")? {
                    if hdlr_p + 12 <= hdlr_end && &moov[hdlr_p + 8..hdlr_p + 12] == b"vide" {
                        let (minf_off, minf_p, minf_end) =
                            find_child(moov, mdia_p, mdia_end, b"minf")?.context("Falta minf")?;
                        let (stbl_off, stbl_p, stbl_end) =
                            find_child(moov, minf_p, minf_end, b"stbl")?.context("Falta stbl")?;
                        let (stsd_off, stsd_p, stsd_end) =
                            find_child(moov, stbl_p, stbl_end, b"stsd")?.context("Falta stsd")?;
                        ensure!(stsd_p + 16 <= stsd_end, "stsd truncado");
                        let (entry_off, _entry_p, entry_end) =
                            box_span(moov, stsd_p + 8, stsd_end)?;
                        let delta = spatial.len();
                        moov.splice(entry_end..entry_end, spatial.iter().copied());
                        add_box_size(moov, entry_off, delta);
                        add_box_size(moov, stsd_off, delta);
                        add_box_size(moov, stbl_off, delta);
                        add_box_size(moov, minf_off, delta);
                        add_box_size(moov, mdia_off, delta);
                        add_box_size(moov, cur, delta);
                        add_box_size(moov, 0, delta);
                        return Ok(true);
                    }
                }
            }
        }
        cur = trak_end;
    }
    Ok(false)
}

fn shift_chunk_offsets_in_moov(moov: &mut [u8], delta: u64) -> Result<()> {
    let (moov_p, _, moov_end) = box_span(moov, 0, moov.len())?;
    let mut cur = moov_p;
    while cur < moov_end {
        let (trak_p, kind, trak_end) = box_span(moov, cur, moov_end)?;
        if &kind == b"trak" {
            if let Some((_, mdia_p, mdia_end)) = find_child(moov, trak_p, trak_end, b"mdia")? {
                if let Some((_, minf_p, minf_end)) = find_child(moov, mdia_p, mdia_end, b"minf")? {
                    if let Some((_, stbl_p, stbl_end)) =
                        find_child(moov, minf_p, minf_end, b"stbl")?
                    {
                        let mut s = stbl_p;
                        while s < stbl_end {
                            let (p, k, e) = box_span(moov, s, stbl_end)?;
                            if &k == b"stco" && p + 8 <= e {
                                let count =
                                    u32::from_be_bytes(moov[p + 4..p + 8].try_into().unwrap())
                                        as usize;
                                for i in 0..count {
                                    let off = p + 8 + i * 4;
                                    if off + 4 <= e {
                                        let val = u32::from_be_bytes(
                                            moov[off..off + 4].try_into().unwrap(),
                                        );
                                        moov[off..off + 4]
                                            .copy_from_slice(&(val + delta as u32).to_be_bytes());
                                    }
                                }
                            } else if &k == b"co64" && p + 8 <= e {
                                let count =
                                    u32::from_be_bytes(moov[p + 4..p + 8].try_into().unwrap())
                                        as usize;
                                for i in 0..count {
                                    let off = p + 8 + i * 8;
                                    if off + 8 <= e {
                                        let val = u64::from_be_bytes(
                                            moov[off..off + 8].try_into().unwrap(),
                                        );
                                        moov[off..off + 8]
                                            .copy_from_slice(&(val + delta).to_be_bytes());
                                    }
                                }
                            }
                            s = e;
                        }
                    }
                }
            }
        }
        cur = trak_end;
    }
    Ok(())
}

struct Encoder(Child);

impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct StagedFile(PathBuf);

impl StagedFile {
    fn create(output: &Path) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let ext = output
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| !e.is_empty())
            .unwrap_or("mp4");
        let stage =
            output.with_file_name(format!(".reversedji-{}-{serial}.{ext}", std::process::id()));
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage)?;
        Ok(Self(stage))
    }
}

impl Drop for StagedFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injects_st3d_and_sv3d_and_updates_faststart_stco() -> Result<()> {
        let ftyp = build_box(b"ftyp", b"isom\0\0\x02\0isom");
        let mut hdlr_payload = vec![0; 12];
        hdlr_payload[8..12].copy_from_slice(b"vide");
        let hdlr = build_box(b"hdlr", &hdlr_payload);

        // Minimal avc1 entry (78 bytes header payload)
        let entry = build_box(b"avc1", &vec![0_u8; 78]);
        let mut stsd_payload = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd_payload.extend_from_slice(&entry);
        let stsd = build_box(b"stsd", &stsd_payload);

        let mut stco_payload = vec![0, 0, 0, 0, 0, 0, 0, 1];
        let orig_offset_placeholder = 999_u32;
        stco_payload.extend_from_slice(&orig_offset_placeholder.to_be_bytes());
        let stco = build_box(b"stco", &stco_payload);

        let mut stbl_payload = stsd;
        stbl_payload.extend_from_slice(&stco);
        let stbl = build_box(b"stbl", &stbl_payload);
        let minf = build_box(b"minf", &stbl);
        let mut mdia_payload = hdlr;
        mdia_payload.extend_from_slice(&minf);
        let mdia = build_box(b"mdia", &mdia_payload);
        let trak = build_box(b"trak", &mdia);
        let moov = build_box(b"moov", &trak);

        let mdat_start = (ftyp.len() + moov.len()) as u32;
        let mdat = build_box(b"mdat", b"hello");

        let mut raw = Vec::new();
        raw.extend_from_slice(&ftyp);
        raw.extend_from_slice(&moov);
        raw.extend_from_slice(&mdat);
        // Patch original stco entry to point to mdat_start + 8
        let stco_pos = raw.windows(4).position(|w| w == b"stco").unwrap();
        let data_off = (mdat_start + 8).to_be_bytes();
        raw[stco_pos + 12..stco_pos + 16].copy_from_slice(&data_off);

        let tmp = std::env::temp_dir();
        let src = StagedFile::create(&tmp.join("spatial_in.mp4"))?;
        let dst = StagedFile::create(&tmp.join("spatial_out.mp4"))?;
        fs::write(&src.0, &raw)?;
        inject_spatial_360_atoms(&src.0, &dst.0)?;

        let out = fs::read(&dst.0)?;
        let spatial_len = build_spatial_boxes().len() as u32;
        assert!(out.windows(4).any(|w| w == b"st3d"));
        assert!(out.windows(4).any(|w| w == b"sv3d"));
        assert!(out.windows(4).any(|w| w == b"equi"));
        let new_stco_pos = out.windows(4).position(|w| w == b"stco").unwrap();
        let shifted = u32::from_be_bytes(
            out[new_stco_pos + 12..new_stco_pos + 16]
                .try_into()
                .unwrap(),
        );
        assert_eq!(shifted, mdat_start + 8 + spatial_len);
        Ok(())
    }

    #[test]
    #[ignore = "requiere OSV-001 y FFmpeg"]
    fn renders_a_reframed_range_with_audio() -> Result<()> {
        let input =
            PathBuf::from(std::env::var_os("REVERSE_DJI_TEST_OSV").context("Falta OSV-001")?);
        let output = StagedFile::create(&std::env::temp_dir().join("export.mp4"))?;
        fs::remove_file(&output.0)?;
        write_mp4(
            &input,
            &output.0,
            ExportOptions {
                frames: 73..=83,
                size: [320, 180],
                stabilization: Stabilization::Horizon,
                stitch: StitchOptions::default(),
                backend: ComputeBackend::Auto,
                codec: ExportCodec::Auto,
                spatial_360: false,
            },
            |index| Camera {
                yaw: (index - 73) as f32 * 4.0,
                ..Camera::default()
            },
            |_, _| Ok(()),
        )?;
        let check = Command::new(find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&output.0)
            .args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"])
            .output()?;
        assert!(
            check.status.success(),
            "{}",
            String::from_utf8_lossy(&check.stderr)
        );
        Ok(())
    }

    #[test]
    #[ignore = "requiere OSV-001 y FFmpeg"]
    fn renders_360_equirectangular_with_spatial_atoms() -> Result<()> {
        let input =
            PathBuf::from(std::env::var_os("REVERSE_DJI_TEST_OSV").context("Falta OSV-001")?);
        let output = StagedFile::create(&std::env::temp_dir().join("export360.mp4"))?;
        fs::remove_file(&output.0)?;
        write_mp4(
            &input,
            &output.0,
            ExportOptions {
                frames: 73..=78,
                size: [640, 320],
                stabilization: Stabilization::Horizon,
                stitch: StitchOptions {
                    use_tangent: true,
                    use_occlusion: true,
                    use_seam_align: true,
                    feather_tenths_deg: 40,
                },
                backend: ComputeBackend::Auto,
                codec: ExportCodec::Auto,
                spatial_360: true,
            },
            |_| Camera {
                panorama: true,
                ..Camera::default()
            },
            |_, _| Ok(()),
        )?;
        let bytes = fs::read(&output.0)?;
        assert!(bytes.windows(4).any(|w| w == b"st3d"));
        assert!(bytes.windows(4).any(|w| w == b"sv3d"));
        assert!(bytes.windows(4).any(|w| w == b"equi"));
        let check = Command::new(find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&output.0)
            .args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"])
            .output()?;
        assert!(
            check.status.success(),
            "{}",
            String::from_utf8_lossy(&check.stderr)
        );
        Ok(())
    }

    #[test]
    #[ignore = "requiere OSV-001, OSV-002 y FFmpeg"]
    fn exports_multi_track_trimmed_timeline() -> Result<()> {
        test_timeline_depth(ExportBitDepth::Bit8)
    }

    #[test]
    #[ignore = "requiere OSV y FFmpeg con x265"]
    fn exports_main10_with_grading_and_deband() -> Result<()> {
        eprintln!("Main 10 NVENC: {:?}", nvenc_encoder(true));
        test_timeline_depth(ExportBitDepth::Bit10)
    }

    fn test_timeline_depth(depth: ExportBitDepth) -> Result<()> {
        let p1 = PathBuf::from(std::env::var_os("REVERSE_DJI_TEST_OSV").context("Falta OSV-001")?);
        let p2 =
            PathBuf::from(std::env::var_os("REVERSE_DJI_TEST_OSV_6K").context("Falta OSV-002")?);
        let s1 = Source::open(&p1)?;
        let s2 = Source::open(&p2)?;
        eprintln!("djmd color_mode: {:?}", s1.color_mode);

        let mut tl = TimelineProject::new();
        let dur1 = s1.timing.seconds(s1.timing.frames);
        let fps1 = (1.0 / s1.timing.seconds(1)).max(1.0);
        let c1 = tl
            .add_clip(0, p1, dur1, s1.timing.frames, fps1, Some(0.0))
            .context("No se añadió clip 1 en V1")?;
        if let Some((_, _, clip)) = tl.find_clip_mut(c1) {
            clip.trim_right_to(0.8);
            if depth == ExportBitDepth::Bit10 {
                clip.edits.image.clarity = 0.3;
                clip.edits.image.texture = 0.2;
                clip.edits.image.vibrance = 0.4;
                clip.edits.image.denoise = 0.25;
            }
        }
        tl.split_clip_at(c1, 0.4).context("No se dividió clip 1")?;

        let dur2 = s2.timing.seconds(s2.timing.frames);
        let fps2 = (1.0 / s2.timing.seconds(1)).max(1.0);
        let c2 = tl
            .add_clip(1, p2, dur2, s2.timing.frames, fps2, Some(0.25))
            .context("No se añadió clip 2 en V2")?;
        if let Some((_, _, clip)) = tl.find_clip_mut(c2) {
            clip.trim_left_to(0.3);
            clip.trim_right_to(0.65);
        }

        let output = StagedFile::create(&std::env::temp_dir().join("timeline_multi.mp4"))?;
        fs::remove_file(&output.0)?;
        write_timeline_mp4(
            &tl,
            &output.0,
            TimelineExportOptions {
                size: if depth == ExportBitDepth::Bit10 {
                    [1920, 1080]
                } else {
                    [320, 180]
                },
                fps: ExportFps::Original,
                stitch: StitchOptions::default(),
                backend: ComputeBackend::Auto,
                codec: ExportCodec::Auto,
                bit_depth: depth,
                deband: true,
                video_quality: VideoQuality::High,
                include_audio: true,
                audio_bitrate: AudioBitrate::Kbps192,
                audio_sample_rate: AudioSampleRate::Hz48000,
                spatial_360: false,
                fallback_camera: Camera::default(),
                overwrite: true,
            },
            |_, _| Ok(()),
        )?;

        let check = Command::new(find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "info", "-i"])
            .arg(&output.0)
            .args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"])
            .output()?;
        assert!(
            check.status.success(),
            "{}",
            String::from_utf8_lossy(&check.stderr)
        );
        let log = String::from_utf8_lossy(&check.stderr);
        if depth == ExportBitDepth::Bit10 {
            assert!(
                log.contains("hevc (Main 10)") && log.contains("yuv420p10le"),
                "{log}"
            );
        } else {
            assert!(log.contains("h264") && log.contains("yuv420p("), "{log}");
        }
        Ok(())
    }

    #[test]
    fn default_keyframe_easing_is_gentle_ease_in_out() {
        let default_easing = crate::timeline::ClipEdits::default().easing;
        assert_eq!(default_easing, 4);

        let mut kfs = BTreeMap::new();
        kfs.insert(
            0,
            Camera {
                yaw: 0.0,
                ..Camera::default()
            },
        );
        kfs.insert(
            100,
            Camera {
                yaw: 100.0,
                ..Camera::default()
            },
        );

        let q1_linear = interpolate_camera(&kfs, 25, 0).unwrap().yaw;
        let q1_full = interpolate_camera(&kfs, 25, 1).unwrap().yaw;
        let q1_gentle = interpolate_camera(&kfs, 25, default_easing).unwrap().yaw;
        let mid_gentle = interpolate_camera(&kfs, 50, default_easing).unwrap().yaw;
        let q3_linear = interpolate_camera(&kfs, 75, 0).unwrap().yaw;
        let q3_full = interpolate_camera(&kfs, 75, 1).unwrap().yaw;
        let q3_gentle = interpolate_camera(&kfs, 75, default_easing).unwrap().yaw;

        assert!(
            q1_gentle > q1_full && q1_gentle < q1_linear,
            "q1={q1_gentle}"
        );
        assert!((mid_gentle - 50.0).abs() < 1e-4, "mid={mid_gentle}");
        assert!(
            q3_gentle > q3_linear && q3_gentle < q3_full,
            "q3={q3_gentle}"
        );
        assert!(
            ((q1_gentle + q3_gentle) - 100.0).abs() < 1e-3,
            "symmetric ease-in/out"
        );
    }

    #[test]
    fn export_resolution_dimensions_match_aspect_and_360() {
        assert_eq!(
            ExportResolution::Hd720.dimensions(16.0 / 9.0, false),
            [1280, 720]
        );
        assert_eq!(
            ExportResolution::FullHd1080.dimensions(16.0 / 9.0, false),
            [1920, 1080]
        );
        assert_eq!(
            ExportResolution::Qhd1440.dimensions(16.0 / 9.0, false),
            [2560, 1440]
        );
        assert_eq!(
            ExportResolution::Uhd4k2160.dimensions(16.0 / 9.0, false),
            [3840, 2160]
        );
        assert_eq!(
            ExportResolution::FullHd1080.dimensions(9.0 / 16.0, false),
            [1080, 1920]
        );
        assert_eq!(
            ExportResolution::FullHd1080.dimensions(1.0, false),
            [1080, 1080]
        );
        assert_eq!(ExportResolution::Hd720.dimensions(2.0, true), [2048, 1024]);
        assert_eq!(
            ExportResolution::FullHd1080.dimensions(2.0, true),
            [3840, 1920]
        );
        assert_eq!(
            ExportResolution::Qhd1440.dimensions(2.0, true),
            [5760, 2880]
        );
        assert_eq!(
            ExportResolution::Uhd4k2160.dimensions(2.0, true),
            [7680, 3840]
        );
    }

    #[test]
    #[ignore = "requiere OSV-001 y FFmpeg"]
    fn exports_audio_only_mp3_and_wav() -> Result<()> {
        let p1 = PathBuf::from(std::env::var_os("REVERSE_DJI_TEST_OSV").context("Falta OSV-001")?);
        let s1 = Source::open(&p1)?;
        let mut tl = TimelineProject::new();
        let dur = s1.timing.seconds(s1.timing.frames);
        let fps = (1.0 / s1.timing.seconds(1)).max(1.0);
        let c1 = tl
            .add_clip(0, p1.clone(), dur, s1.timing.frames, fps, Some(0.0))
            .unwrap();
        tl.find_clip_mut(c1).unwrap().2.trim_right_to(0.8);
        let c2 = tl
            .add_clip(1, p1, dur, s1.timing.frames, fps, Some(0.2))
            .unwrap();
        tl.find_clip_mut(c2).unwrap().2.trim_right_to(0.7);

        let mp3_out = StagedFile::create(&std::env::temp_dir().join("only_audio.mp3"))?;
        fs::remove_file(&mp3_out.0)?;
        write_timeline_audio(
            &tl,
            &mp3_out.0,
            AudioExportOptions {
                format: AudioFormat::Mp3,
                bitrate: AudioBitrate::Kbps320,
                sample_rate: AudioSampleRate::Hz48000,
                overwrite: true,
            },
            |_, _| Ok(()),
        )?;
        let check_mp3 = Command::new(find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&mp3_out.0)
            .args(["-map", "0:a:0", "-f", "null", "-"])
            .output()?;
        assert!(
            check_mp3.status.success(),
            "{}",
            String::from_utf8_lossy(&check_mp3.stderr)
        );

        let wav_out = StagedFile::create(&std::env::temp_dir().join("only_audio.wav"))?;
        fs::remove_file(&wav_out.0)?;
        write_timeline_audio(
            &tl,
            &wav_out.0,
            AudioExportOptions {
                format: AudioFormat::Wav,
                bitrate: AudioBitrate::Kbps192,
                sample_rate: AudioSampleRate::Hz44100,
                overwrite: true,
            },
            |_, _| Ok(()),
        )?;
        let check_wav = Command::new(find_ffmpeg())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&wav_out.0)
            .args(["-map", "0:a:0", "-f", "null", "-"])
            .output()?;
        assert!(
            check_wav.status.success(),
            "{}",
            String::from_utf8_lossy(&check_wav.stderr)
        );
        Ok(())
    }
}
