use std::{
    collections::VecDeque,
    ffi::OsString,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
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

pub struct Clip {
    pub lenses: [Lens; 2],
    pub frame: RgbImage,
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

pub struct Source {
    pub lenses: [Lens; 2],
    pub timing: Timing,
    pub has_audio: bool,
    pub motion: Option<Motion>,
    preview: (u32, u32),
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        let (calibration, tracks, has_audio, motion, digital_focal) = read_calibration(path)?;
        let mut lenses = [
            Lens::from_calibration(calibration.master.context("Falta la calibración maestra")?)?,
            Lens::from_calibration(
                calibration
                    .slave
                    .context("Falta la calibración secundaria")?,
            )?,
        ];
        for (track, lens) in tracks.iter().rev().zip(&mut lenses) {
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
        let (width, height) = master.dimensions;
        let scale = (864.0 / f64::from(width.max(height))).min(1.0);
        let preview = (
            ((f64::from(width) * scale / 2.0).round() as u32 * 2).max(2),
            ((f64::from(height) * scale / 2.0).round() as u32 * 2).max(2),
        );
        for lens in &mut lenses {
            lens.resize(preview);
        }
        Ok(Self {
            lenses,
            timing: master.timing,
            has_audio,
            motion,
            preview,
        })
    }

    pub fn decoder(
        &self,
        path: &Path,
        first: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Decoder> {
        Decoder::start(path, self.preview, self.timing, first, wake)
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
    child: Child,
    receiver: Receiver<Result<RgbImage>>,
}

impl Decoder {
    pub fn start(
        path: &Path,
        preview: (u32, u32),
        timing: Timing,
        first: u32,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let mut command = Command::new(find_ffmpeg());
        let (width, height) = preview;
        let filters = format!(
            "[0:v:1]scale={width}:{height}[m];[0:v:0]scale={width}:{height}[s];[m][s]hstack=shortest=1[out]"
        );
        // Seek between the requested PTS and its predecessor so time-base rounding
        // cannot make FFmpeg start one frame late.
        let seek = if first == 0 {
            0.0
        } else {
            timing.seconds(first) - timing.seconds(1) * 0.5
        };
        command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-xerror",
                "-noautorotate",
                "-filter_complex_threads",
                "2",
                "-threads",
                "8",
            ])
            .args(["-hwaccel", "auto", "-ss", &format!("{seek:.6}"), "-i"])
            .arg(path)
            .args([
                "-filter_complex",
                &filters,
                "-map",
                "[out]",
                "-fps_mode",
                "passthrough",
                "-frames:v",
                &(timing.frames - first).to_string(),
                "-threads",
                "1",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = command.spawn().context(
        "No se pudo ejecutar FFmpeg. Coloca ffmpeg junto al visor o configura REVERSE_DJI_FFMPEG.",
    )?;
        let mut stdout = child.stdout.take().unwrap();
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
        let (sender, receiver) = mpsc::sync_channel(4);
        thread::spawn(move || {
            for index in first..timing.frames {
                let mut pixels = vec![0; width as usize * height as usize * 6];
                if let Err(error) = stdout.read_exact(&mut pixels) {
                    let details = diagnostics.join().unwrap_or_default();
                    let _ = sender.send(Err(anyhow::anyhow!(
                        "FFmpeg se detuvo en el fotograma {index}. {error}. {details}"
                    )));
                    wake();
                    return;
                }
                let frame = RgbImage::from_raw(width * 2, height, pixels).unwrap();
                if sender.send(Ok(frame)).is_err() {
                    return;
                }
                wake();
            }
        });
        Ok(Self { child, receiver })
    }

    pub fn first(&self) -> Result<RgbImage> {
        self.receiver
            .recv()
            .context("El decodificador no entregó el primer par")?
    }

    pub fn poll(&self) -> Result<Option<RgbImage>> {
        match self.receiver.try_recv() {
            Ok(frame) => frame.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => bail!("El decodificador se cerró antes de tiempo"),
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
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

fn read_sample(file: &mut File, media: &[Atom], offset: u64, size: u32) -> Result<Vec<u8>> {
    ensure!(
        size > 0
            && size <= 1024 * 1024
            && media.iter().any(|atom| offset >= atom.payload
                && offset <= atom.end
                && u64::from(size) <= atom.end - offset),
        "Una muestra djmd no está dentro de mdat o tiene un tamaño inválido"
    );
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0; size as usize];
    file.read_exact(&mut bytes)?;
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
    let mut index = 0;
    let mut run = 0;
    let mut previous = None;
    for (chunk, mut offset) in chunks.into_iter().enumerate() {
        if runs
            .get(run + 1)
            .is_some_and(|entry| entry.0 as usize == chunk + 1)
        {
            run += 1;
        }
        for _ in 0..runs[run].1 {
            let size = *samples
                .get(index)
                .context("El mapa djmd excede el total de muestras")?;
            let raw = read_sample(file, media, offset, size)?;
            let product = Product::decode(raw.as_slice()).context("Muestra djmd inválida")?;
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
            offset += u64::from(size);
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
    Ok(VideoTrack {
        dimensions,
        timing: Timing {
            frames,
            timescale,
            ticks,
        },
        edit,
    })
}

fn read_calibration(
    path: &Path,
) -> Result<(Pano, [VideoTrack; 2], bool, Option<Motion>, Option<f32>)> {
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
        calibration = Some((pano, tables, focal));
    }
    let (calibration, motion_tables, digital_focal) =
        calibration.context("El archivo no contiene calibración compatible en la pista djmd")?;
    let tracks: [VideoTrack; 2] = tracks
        .try_into()
        .map_err(|_| anyhow::anyhow!("Se esperan dos pistas de vídeo HEVC"))?;
    let motion = read_motion(&mut file, motion_tables, &media, tracks[0].timing)
        .ok()
        .flatten();
    Ok((calibration, tracks, has_audio, motion, digital_focal))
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
struct Stream {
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
}
