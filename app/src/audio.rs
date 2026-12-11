use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

use anyhow::{Context, Result, bail};
use cpal::{
    FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use crate::osv::find_ffmpeg;

#[derive(Default)]
struct Clock {
    running: AtomicBool,
    sample_rate: AtomicU32,
    consumed: AtomicU64,
    max_samples: AtomicU64,
    latency_samples: AtomicU64,
    volume: AtomicU32,
    ended: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Clock {
    fn fail(&self, error: String) {
        *self.error.lock().unwrap() = Some(error);
    }
}

pub struct Audio {
    clock: Arc<Clock>,
    base: f64,
    _shutdown: Sender<()>,
}

impl Audio {
    pub fn start(path: PathBuf, base: f64, end: f64) -> Self {
        let clock = Arc::new(Clock::default());
        let worker_clock = clock.clone();
        let (shutdown, wait) = mpsc::channel();
        thread::spawn(move || {
            if let Err(error) = output(&path, base, end, worker_clock.clone(), wait) {
                worker_clock.fail(format!("{error:#}"));
            }
        });
        Self {
            clock,
            base,
            _shutdown: shutdown,
        }
    }

    pub fn drive(&self, volume: f32, limit: f64, end: f64) {
        let rate = self.clock.sample_rate.load(Ordering::Acquire);
        let lead = ((limit - self.base).max(0.0) * f64::from(rate)).ceil() as u64;
        let total = ((end - self.base).max(0.0) * f64::from(rate)).round() as u64;
        let samples = lead
            .saturating_add(self.clock.latency_samples.load(Ordering::Relaxed))
            .min(total);
        self.clock.max_samples.store(samples, Ordering::Relaxed);
        self.clock
            .volume
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.clock.running.store(true, Ordering::Release);
    }

    pub fn pause(&self) {
        self.clock.running.store(false, Ordering::Release);
    }

    pub fn submitted(&self) -> f64 {
        let rate = self.clock.sample_rate.load(Ordering::Acquire);
        if rate == 0 {
            return self.base;
        }
        self.base + self.clock.consumed.load(Ordering::Acquire) as f64 / f64::from(rate)
    }

    pub fn position(&self) -> f64 {
        let rate = self.clock.sample_rate.load(Ordering::Acquire);
        if rate == 0 {
            return self.base;
        }
        let consumed = self.clock.consumed.load(Ordering::Acquire);
        let latency = self.clock.latency_samples.load(Ordering::Relaxed);
        let audible = if self.ended() {
            consumed
        } else {
            consumed.saturating_sub(latency)
        };
        self.base + audible as f64 / f64::from(rate)
    }

    pub fn ended(&self) -> bool {
        self.clock.ended.load(Ordering::Acquire)
    }

    pub fn take_error(&self) -> Option<String> {
        self.clock.error.lock().unwrap().take()
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.pause();
    }
}

fn output(path: &Path, base: f64, end: f64, clock: Arc<Clock>, wait: Receiver<()>) -> Result<()> {
    let device = cpal::default_host()
        .default_output_device()
        .context("No hay salida de audio")?;
    let supported = device
        .default_output_config()
        .context("No se pudo configurar la salida de audio")?;
    let format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let channels = usize::from(config.channels);
    let rate = config.sample_rate.0;
    let (writer, reader) = mpsc::sync_channel(8);
    let stream = match format {
        SampleFormat::F32 => audio_stream::<f32>(&device, &config, reader, &clock),
        SampleFormat::I16 => audio_stream::<i16>(&device, &config, reader, &clock),
        SampleFormat::U16 => audio_stream::<u16>(&device, &config, reader, &clock),
        SampleFormat::I32 => audio_stream::<i32>(&device, &config, reader, &clock),
        SampleFormat::F64 => audio_stream::<f64>(&device, &config, reader, &clock),
        _ => bail!("Formato de sonido no compatible: {format}"),
    }
    .context("No se pudo abrir la salida de audio")?;
    let mut child = pcm_decoder(path, base, end, rate, channels)?;
    let stdout = child.stdout.take().unwrap();
    clock.sample_rate.store(rate, Ordering::Release);
    let pipe_clock = clock.clone();
    thread::spawn(move || {
        if let Err(error) = read_pcm(stdout, channels, writer) {
            pipe_clock.fail(format!("No se pudo decodificar el audio. {error}"));
        }
    });
    let result = stream
        .play()
        .context("No se pudo iniciar el dispositivo de audio");
    if result.is_ok() {
        let _ = wait.recv();
    }
    drop(stream);
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn pcm_decoder(path: &Path, base: f64, end: f64, rate: u32, channels: usize) -> Result<Child> {
    let mut command = Command::new(find_ffmpeg());
    command
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-xerror",
            "-ss",
            &format!("{base:.6}"),
            "-i",
        ])
        .arg(path)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-af",
            &format!("aresample={rate}:async=1:first_pts=0,apad"),
            "-t",
            &format!("{:.6}", end - base),
            "-ar",
            &rate.to_string(),
            "-ac",
            &channels.to_string(),
            "-c:a",
            "pcm_f32le",
            "-f",
            "f32le",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
        .spawn()
        .context("No se pudo iniciar FFmpeg para el audio")
}

fn read_pcm(
    mut source: impl Read,
    channels: usize,
    target: mpsc::SyncSender<Vec<f32>>,
) -> io::Result<()> {
    let mut bytes = vec![0; 1024 * channels * 4];
    loop {
        let mut size = 0;
        while size < bytes.len() {
            let count = source.read(&mut bytes[size..])?;
            if count == 0 {
                break;
            }
            size += count;
        }
        if size == 0 {
            return Ok(());
        }
        if size % (channels * 4) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Muestra PCM incompleta",
            ));
        }
        let samples = bytes[..size]
            .chunks_exact(4)
            .map(|value| f32::from_le_bytes(value.try_into().unwrap()))
            .collect();
        if target.send(samples).is_err() {
            return Ok(());
        }
    }
}

fn audio_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &StreamConfig,
    input: Receiver<Vec<f32>>,
    clock: &Arc<Clock>,
) -> Result<Stream, cpal::BuildStreamError> {
    let channels = usize::from(config.channels);
    let rate = f64::from(config.sample_rate.0);
    let mut buffer = Vec::new();
    let mut offset = 0;
    let output_clock = clock.clone();
    let error_clock = clock.clone();
    device.build_output_stream(
        config,
        move |output: &mut [T], info| {
            output.fill(T::EQUILIBRIUM);
            let clock = &output_clock;
            if !clock.running.load(Ordering::Acquire) {
                return;
            }
            let mut consumed = clock.consumed.load(Ordering::Relaxed);
            let limit = clock.max_samples.load(Ordering::Relaxed);
            let volume = f32::from_bits(clock.volume.load(Ordering::Relaxed));
            let timestamps = info.timestamp();
            if let Some(latency) = timestamps.playback.duration_since(&timestamps.callback) {
                clock
                    .latency_samples
                    .store((latency.as_secs_f64() * rate) as u64, Ordering::Relaxed);
            }
            for dest in output.chunks_exact_mut(channels) {
                if offset == buffer.len() {
                    match input.try_recv() {
                        Ok(samples) => {
                            buffer = samples;
                            offset = 0;
                        }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            clock.ended.store(true, Ordering::Release);
                            break;
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                    }
                }
                if consumed >= limit {
                    break;
                }
                for (value, sample) in dest.iter_mut().zip(&buffer[offset..offset + channels]) {
                    *value = T::from_sample((*sample * volume).clamp(-1.0, 1.0 - f32::EPSILON));
                }
                offset += channels;
                consumed += 1;
            }
            clock.consumed.store(consumed, Ordering::Release);
        },
        move |error| error_clock.fail(format!("Se interrumpió la salida de audio. {error}")),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(path: &Path, start: f64, end: f64) -> Result<Vec<f32>> {
        let output = pcm_decoder(path, start, end, 48_000, 2)?.wait_with_output()?;
        anyhow::ensure!(
            output.status.success(),
            "FFmpeg no pudo leer la pista de audio"
        );
        Ok(output
            .stdout
            .chunks_exact(4)
            .map(|value| f32::from_le_bytes(value.try_into().unwrap()))
            .collect())
    }

    #[test]
    #[ignore = "requiere la muestra OSV-001 y FFmpeg"]
    fn audio_seek_matches_source_time() -> Result<()> {
        let path = std::env::var_os("REVERSE_DJI_TEST_OSV").context("Falta OSV-001")?;
        let path = Path::new(&path);
        let start = 73.0 * 1001.0 / 30_000.0;
        let continuous = pcm(path, 0.0, start + 0.7)?;
        let sought = pcm(path, start, start + 0.6)?;
        let offset = (start * 48_000.0).round() as usize * 2;
        let window = 8192..24_576;
        let clip = sought
            .get(window.clone())
            .context("Audio de búsqueda truncado")?;
        let power = clip.iter().map(|sample| sample * sample).sum::<f32>();
        assert!(
            power > 0.001,
            "La pista tiene señal audible en el tramo probado"
        );
        let error = [-2_isize, 0, 2]
            .into_iter()
            .map(|adjustment| {
                let offset = offset.saturating_add_signed(adjustment);
                let reference = &continuous[offset + window.start..offset + window.end];
                clip.iter()
                    .zip(reference)
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f32>()
                    / power
            })
            .fold(f32::INFINITY, f32::min);
        assert!(error < 0.0001, "Error relativo de alineación PCM: {error}");
        Ok(())
    }
}
