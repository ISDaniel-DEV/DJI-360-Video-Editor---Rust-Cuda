use std::{
    cell::UnsafeCell,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use cpal::{
    FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

use crate::osv::find_ffmpeg;

struct Clock {
    running: AtomicBool,
    sample_rate: AtomicU32,
    consumed: AtomicU64,
    max_samples: AtomicU64,
    latency_samples: AtomicU64,
    volume: AtomicU32,
    ceiling: AtomicU32,
    reverb_mix: AtomicU32,
    ended: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            running: AtomicBool::new(false),
            sample_rate: AtomicU32::new(0),
            consumed: AtomicU64::new(0),
            max_samples: AtomicU64::new(0),
            latency_samples: AtomicU64::new(0),
            volume: AtomicU32::new(1.0_f32.to_bits()),
            ceiling: AtomicU32::new(f32::INFINITY.to_bits()),
            reverb_mix: AtomicU32::new(0.0_f32.to_bits()),
            ended: AtomicBool::new(false),
            error: Mutex::new(None),
        }
    }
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

    pub fn drive(&self, volume: f32, ceiling: Option<f32>, reverb_mix: f32, limit: f64, end: f64) {
        let rate = self.clock.sample_rate.load(Ordering::Acquire);
        let lead = ((limit - self.base).max(0.0) * f64::from(rate)).ceil() as u64;
        let total = ((end - self.base).max(0.0) * f64::from(rate)).round() as u64;
        let samples = lead
            .saturating_add(self.clock.latency_samples.load(Ordering::Relaxed))
            .min(total);
        self.clock.max_samples.store(samples, Ordering::Relaxed);
        self.clock
            .volume
            .store(volume.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
        let ceil = ceiling
            .filter(|c| c.is_finite() && *c > 0.0)
            .unwrap_or(f32::INFINITY);
        self.clock
            .ceiling
            .store(ceil.to_bits(), Ordering::Relaxed);
        self.clock
            .reverb_mix
            .store(reverb_mix.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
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

struct RingStorage(Box<[UnsafeCell<f32>]>);
unsafe impl Sync for RingStorage {}

/// Wait-free SPSC ring buffer between the FFmpeg reader thread and the CPAL real-time audio callback.
struct PcmRing {
    storage: RingStorage,
    cap_frames: usize,
    channels: usize,
    write_frames: AtomicU64,
    read_frames: AtomicU64,
    eof: AtomicBool,
    closed: AtomicBool,
}

impl PcmRing {
    fn new(cap_frames: usize, channels: usize) -> Self {
        let cap_frames = cap_frames.max(1);
        let channels = channels.max(1);
        let len = cap_frames * channels;
        let storage: Vec<UnsafeCell<f32>> = (0..len).map(|_| UnsafeCell::new(0.0)).collect();
        Self {
            storage: RingStorage(storage.into_boxed_slice()),
            cap_frames,
            channels,
            write_frames: AtomicU64::new(0),
            read_frames: AtomicU64::new(0),
            eof: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        }
    }

    fn push_le_bytes(&self, bytes: &[u8]) {
        let frame_bytes = self.channels * 4;
        let total_frames = bytes.len() / frame_bytes;
        let mut src_idx = 0;
        while src_idx < total_frames {
            if self.closed.load(Ordering::Acquire) {
                return;
            }
            let r = self.read_frames.load(Ordering::Acquire);
            let w = self.write_frames.load(Ordering::Relaxed);
            let used = w.saturating_sub(r) as usize;
            let free = self.cap_frames.saturating_sub(used);
            if free == 0 {
                thread::sleep(Duration::from_millis(4));
                continue;
            }
            let batch = free.min(total_frames - src_idx);
            for i in 0..batch {
                let slot_frame = (w as usize + i) % self.cap_frames;
                let base_dst = slot_frame * self.channels;
                let base_src = (src_idx + i) * frame_bytes;
                for ch in 0..self.channels {
                    let s_off = base_src + ch * 4;
                    let sample = f32::from_le_bytes([
                        bytes[s_off],
                        bytes[s_off + 1],
                        bytes[s_off + 2],
                        bytes[s_off + 3],
                    ]);
                    unsafe {
                        *self.storage.0[base_dst + ch].get() = sample;
                    }
                }
            }
            self.write_frames
                .store(w + batch as u64, Ordering::Release);
            src_idx += batch;
        }
    }

    fn available_frames(&self) -> usize {
        let w = self.write_frames.load(Ordering::Acquire);
        let r = self.read_frames.load(Ordering::Relaxed);
        w.saturating_sub(r) as usize
    }

    #[inline]
    unsafe fn sample_at(&self, ring_frame: u64, ch: usize) -> f32 {
        let slot = (ring_frame as usize % self.cap_frames) * self.channels + ch;
        unsafe { *self.storage.0[slot].get() }
    }

    #[inline]
    fn commit_read(&self, read_pos: u64) {
        self.read_frames.store(read_pos, Ordering::Release);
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
    let ring = Arc::new(PcmRing::new(rate as usize * 4, channels));
    let stream = match format {
        SampleFormat::F32 => audio_stream::<f32>(&device, &config, ring.clone(), &clock),
        SampleFormat::I16 => audio_stream::<i16>(&device, &config, ring.clone(), &clock),
        SampleFormat::U16 => audio_stream::<u16>(&device, &config, ring.clone(), &clock),
        SampleFormat::I32 => audio_stream::<i32>(&device, &config, ring.clone(), &clock),
        SampleFormat::F64 => audio_stream::<f64>(&device, &config, ring.clone(), &clock),
        _ => bail!("Formato de sonido no compatible: {format}"),
    }
    .context("No se pudo abrir la salida de audio")?;
    let mut child = pcm_decoder(path, base, end, rate, channels)?;
    let stdout = child.stdout.take().unwrap();
    clock.sample_rate.store(rate, Ordering::Release);
    let pipe_clock = clock.clone();
    let pipe_ring = ring.clone();
    thread::spawn(move || {
        if let Err(error) = read_pcm(stdout, channels, &pipe_ring) {
            pipe_clock.fail(format!("No se pudo decodificar el audio. {error}"));
        }
        pipe_ring.eof.store(true, Ordering::Release);
    });
    let result = stream
        .play()
        .context("No se pudo iniciar el dispositivo de audio");
    if result.is_ok() {
        let _ = wait.recv();
    }
    ring.closed.store(true, Ordering::Release);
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
            &format!("aresample={rate}:first_pts=0,apad"),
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

fn read_pcm(mut source: impl Read, channels: usize, ring: &PcmRing) -> io::Result<()> {
    let frame_bytes = channels * 4;
    let mut bytes = vec![0_u8; 4096 * frame_bytes];
    let mut carry = 0usize;
    loop {
        if ring.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        let count = source.read(&mut bytes[carry..])?;
        if count == 0 {
            if carry != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Muestra PCM incompleta",
                ));
            }
            return Ok(());
        }
        let total = carry + count;
        let aligned = (total / frame_bytes) * frame_bytes;
        if aligned > 0 {
            ring.push_le_bytes(&bytes[..aligned]);
        }
        carry = total - aligned;
        if carry > 0 {
            bytes.copy_within(aligned..total, 0);
        }
    }
}

struct Comb {
    buf: Vec<f32>,
    idx: usize,
    filter: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
            filter: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damp: f32) -> f32 {
        let out = self.buf[self.idx];
        self.filter = out * (1.0 - damp) + self.filter * damp;
        self.buf[self.idx] = input + self.filter * feedback;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

struct Allpass {
    buf: Vec<f32>,
    idx: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
        }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let buffered = self.buf[self.idx];
        let out = -input + buffered;
        self.buf[self.idx] = input + buffered * 0.5;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

/// Pre-allocated Schroeder/Moorer stereo reverb (zero allocations in the audio callback).
struct StereoReverb {
    combs_l: [Comb; 4],
    combs_r: [Comb; 4],
    allpass_l: [Allpass; 2],
    allpass_r: [Allpass; 2],
}

impl StereoReverb {
    fn new(sample_rate: f64) -> Self {
        let scale = (sample_rate / 44_100.0).max(0.25);
        let scaled = |n: usize, extra: usize| ((n as f64 * scale).round() as usize) + extra;
        Self {
            combs_l: [
                Comb::new(scaled(1116, 0)),
                Comb::new(scaled(1277, 0)),
                Comb::new(scaled(1422, 0)),
                Comb::new(scaled(1557, 0)),
            ],
            combs_r: [
                Comb::new(scaled(1116, 23)),
                Comb::new(scaled(1277, 23)),
                Comb::new(scaled(1422, 23)),
                Comb::new(scaled(1557, 23)),
            ],
            allpass_l: [Allpass::new(scaled(225, 0)), Allpass::new(scaled(556, 0))],
            allpass_r: [Allpass::new(scaled(225, 23)), Allpass::new(scaled(556, 23))],
        }
    }

    #[inline]
    fn process(&mut self, in_l: f32, in_r: f32, mix: f32) -> (f32, f32) {
        let mono_in = 0.5 * (in_l + in_r) * 0.25;
        let mut wl = 0.0_f32;
        let mut wr = 0.0_f32;
        for c in &mut self.combs_l {
            wl += c.process(mono_in, 0.80, 0.25);
        }
        for c in &mut self.combs_r {
            wr += c.process(mono_in, 0.80, 0.25);
        }
        for ap in &mut self.allpass_l {
            wl = ap.process(wl);
        }
        for ap in &mut self.allpass_r {
            wr = ap.process(wr);
        }
        let dry_g = 1.0 - 0.35 * mix;
        let wet_g = 0.45 * mix;
        (in_l * dry_g + wl * wet_g, in_r * dry_g + wr * wet_g)
    }
}

fn audio_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: &StreamConfig,
    ring: Arc<PcmRing>,
    clock: &Arc<Clock>,
) -> Result<Stream, cpal::BuildStreamError> {
    let channels = usize::from(config.channels);
    let rate = f64::from(config.sample_rate.0);
    let prebuffer_frames = ((rate * 0.06).round() as usize).max(1);
    let ramp_step = 1.0 / (rate as f32 * 0.008).max(1.0);
    let release_alpha = 1.0 - (-1.0 / (rate as f32 * 0.08).max(1.0)).exp();
    let mut primed = false;
    let mut env = 0.0_f32;
    let mut lim_gain = 1.0_f32;
    let mut last_frame = vec![0.0_f32; channels];
    let mut reverb = StereoReverb::new(rate);
    let output_clock = clock.clone();
    let error_clock = clock.clone();
    device.build_output_stream(
        config,
        move |output: &mut [T], info| {
            let clock = &output_clock;
            let running = clock.running.load(Ordering::Acquire);
            let mut consumed = clock.consumed.load(Ordering::Relaxed);
            let limit = clock.max_samples.load(Ordering::Relaxed);
            let volume = f32::from_bits(clock.volume.load(Ordering::Relaxed));
            let ceiling = f32::from_bits(clock.ceiling.load(Ordering::Relaxed));
            let reverb_mix = f32::from_bits(clock.reverb_mix.load(Ordering::Relaxed)).clamp(0.0, 1.0);
            let timestamps = info.timestamp();
            if let Some(latency) = timestamps.playback.duration_since(&timestamps.callback) {
                clock
                    .latency_samples
                    .store((latency.as_secs_f64() * rate) as u64, Ordering::Relaxed);
            }

            let mut read_pos = ring.read_frames.load(Ordering::Relaxed);
            let avail_total = ring.available_frames();
            let eof = ring.eof.load(Ordering::Acquire);
            if !primed && (avail_total >= prebuffer_frames || eof) {
                primed = true;
            }
            let mut avail = avail_total;
            let start_read = read_pos;

            for dest in output.chunks_exact_mut(channels) {
                let can_play = running && primed && avail > 0 && consumed < limit;
                if can_play {
                    env = (env + ramp_step).min(1.0);
                    let gain = env * volume;
                    for (ch, s_out) in last_frame.iter_mut().enumerate() {
                        *s_out = unsafe { ring.sample_at(read_pos, ch) };
                    }
                    let (mut wet_l, mut wet_r) = (last_frame[0] * gain, last_frame[channels.min(2) - 1] * gain);
                    if reverb_mix > 0.001 {
                        (wet_l, wet_r) = reverb.process(wet_l, wet_r, reverb_mix);
                    }
                    let mut peak = wet_l.abs().max(wet_r.abs());
                    for ch in 2..channels {
                        let a = (last_frame[ch] * gain).abs();
                        if a > peak {
                            peak = a;
                        }
                    }
                    let lim = if ceiling.is_finite() {
                        let needed = if peak > ceiling { ceiling / peak } else { 1.0 };
                        lim_gain = if needed < lim_gain {
                            needed
                        } else {
                            lim_gain + (needed - lim_gain) * release_alpha
                        };
                        lim_gain
                    } else {
                        lim_gain = 1.0;
                        1.0
                    };
                    for (ch, slot) in dest.iter_mut().enumerate() {
                        let sample = match ch {
                            0 => wet_l * lim,
                            1 => wet_r * lim,
                            _ => last_frame[ch] * gain * lim,
                        };
                        *slot = T::from_sample(sample.clamp(-1.0, 1.0 - f32::EPSILON));
                    }
                    read_pos += 1;
                    avail -= 1;
                    consumed += 1;
                } else {
                    if running && primed && avail == 0 && eof {
                        clock.ended.store(true, Ordering::Release);
                    }
                    if env > 0.0 {
                        env = (env - ramp_step).max(0.0);
                        let gain = env * volume * lim_gain;
                        for (ch, slot) in dest.iter_mut().enumerate() {
                            *slot = T::from_sample(
                                (last_frame[ch] * gain).clamp(-1.0, 1.0 - f32::EPSILON),
                            );
                        }
                    } else {
                        dest.fill(T::EQUILIBRIUM);
                    }
                }
            }
            if read_pos != start_read {
                ring.commit_read(read_pos);
                clock.consumed.store(consumed, Ordering::Release);
            }
        },
        move |error| error_clock.fail(format!("Se interrumpió la salida de audio. {error}")),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_reverb_produces_decaying_tail_from_impulse() {
        let mut rev = StereoReverb::new(48_000.0);
        let (l0, r0) = rev.process(1.0, 1.0, 0.5);
        assert!(l0.is_finite() && r0.is_finite());
        let mut tail_energy = 0.0_f32;
        for _ in 0..8000 {
            let (l, r) = rev.process(0.0, 0.0, 0.5);
            assert!(l.is_finite() && r.is_finite());
            tail_energy += l * l + r * r;
        }
        assert!(tail_energy > 0.005, "Se esperaba cola de reverb audible: {tail_energy}");
    }

    #[test]
    fn pcm_ring_handles_wraparound_without_losing_samples() {
        let ring = PcmRing::new(4, 2);
        let mut raw = Vec::new();
        for i in 0..6 {
            let l = (i as f32 + 1.0) * 0.1;
            let r = -(i as f32 + 1.0) * 0.1;
            raw.extend_from_slice(&l.to_le_bytes());
            raw.extend_from_slice(&r.to_le_bytes());
        }
        ring.push_le_bytes(&raw[..3 * 8]);
        assert_eq!(ring.available_frames(), 3);
        let r0 = ring.read_frames.load(Ordering::Relaxed);
        assert!((unsafe { ring.sample_at(r0 + 2, 0) } - 0.3).abs() < 1e-6);
        ring.commit_read(r0 + 3);
        assert_eq!(ring.available_frames(), 0);

        // Wrap across capacity=4
        ring.push_le_bytes(&raw[3 * 8..]);
        assert_eq!(ring.available_frames(), 3);
        let r1 = ring.read_frames.load(Ordering::Relaxed);
        assert!((unsafe { ring.sample_at(r1, 0) } - 0.4).abs() < 1e-6);
        assert!((unsafe { ring.sample_at(r1 + 2, 1) } + 0.6).abs() < 1e-6);
        ring.commit_read(r1 + 3);
        assert_eq!(ring.available_frames(), 0);
    }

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
