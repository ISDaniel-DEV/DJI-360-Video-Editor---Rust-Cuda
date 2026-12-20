use std::{
    io::Read,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

use crate::osv::find_ffmpeg;

pub const BINS_PER_SEC: f64 = 30.0;
const SAMPLE_RATE: usize = 3000;
const SAMPLES_PER_BIN: usize = SAMPLE_RATE / 30; // 100 samples/bin -> 30 bins/sec

pub fn linear_to_db(gain: f32) -> f32 {
    if gain <= 0.001 {
        f32::NEG_INFINITY
    } else {
        20.0 * gain.log10()
    }
}

pub fn db_to_linear(db: f32) -> f32 {
    if db <= -60.0 {
        0.0
    } else {
        10.0_f32.powf(db / 20.0).clamp(0.0, 2.0)
    }
}

pub fn format_db(gain: f32) -> String {
    if gain <= 0.001 {
        "-∞ dB".to_owned()
    } else {
        let db = linear_to_db(gain);
        if db.abs() < 0.05 {
            "0.0 dB".to_owned()
        } else {
            format!("{db:+.1} dB")
        }
    }
}

#[derive(Clone)]
pub struct AudioWaveform {
    pub bins_per_sec: f64,
    pub peaks: Vec<f32>,
}

impl AudioWaveform {
    pub fn extract(path: &Path) -> Result<Option<Self>> {
        let (wf, _) = Self::extract_with_duration(path)?;
        Ok(wf)
    }

    pub fn extract_with_duration(path: &Path) -> Result<(Option<Self>, f64)> {
        let mut command = Command::new(find_ffmpeg());
        command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-nostdin",
                "-threads",
                "1",
                "-i",
            ])
            .arg(path)
            .args([
                "-map",
                "0:a:0",
                "-vn",
                "-ac",
                "1",
                "-ar",
                "3000",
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
            command.creation_flags(0x0800_0000);
        }
        let mut child = command
            .spawn()
            .context("No se pudo ejecutar FFmpeg para extraer la forma de onda")?;
        let mut stdout = child
            .stdout
            .take()
            .context("FFmpeg no abrió stdout para la forma de onda")?;

        // Stream PCM incrementally in small fixed buffers so multi-hour clips never allocate large Vecs.
        let mut peaks = Vec::new();
        let mut buf = [0_u8; 4096];
        let mut carry = [0_u8; 4];
        let mut carry_len = 0_usize;
        let mut bin_max = 0.0_f32;
        let mut bin_samples = 0_usize;
        let mut total_samples = 0_usize;

        while let Ok(count @ 1..) = stdout.read(&mut buf) {
            let mut slice = &buf[..count];
            if carry_len > 0 {
                let need = (4 - carry_len).min(slice.len());
                carry[carry_len..carry_len + need].copy_from_slice(&slice[..need]);
                carry_len += need;
                slice = &slice[need..];
                if carry_len == 4 {
                    let sample = f32::from_le_bytes(carry).abs();
                    if sample.is_finite() && sample > bin_max {
                        bin_max = sample;
                    }
                    bin_samples += 1;
                    total_samples += 1;
                    carry_len = 0;
                    if bin_samples == SAMPLES_PER_BIN {
                        peaks.push(bin_max.clamp(0.0, 1.0));
                        bin_max = 0.0;
                        bin_samples = 0;
                    }
                }
            }
            for bytes in slice.chunks_exact(4) {
                let sample = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).abs();
                if sample.is_finite() && sample > bin_max {
                    bin_max = sample;
                }
                bin_samples += 1;
                total_samples += 1;
                if bin_samples == SAMPLES_PER_BIN {
                    peaks.push(bin_max.clamp(0.0, 1.0));
                    bin_max = 0.0;
                    bin_samples = 0;
                }
            }
            let rem = slice.len() % 4;
            if rem > 0 {
                carry[..rem].copy_from_slice(&slice[slice.len() - rem..]);
                carry_len = rem;
            }
        }
        if bin_samples > 0 {
            peaks.push(bin_max.clamp(0.0, 1.0));
        }

        let status = child.wait()?;
        if !status.success() || peaks.is_empty() {
            return Ok((None, 0.0));
        }

        let duration_secs = total_samples as f64 / SAMPLE_RATE as f64;
        Ok((
            Some(Self {
                bins_per_sec: BINS_PER_SEC,
                peaks,
            }),
            duration_secs,
        ))
    }

    pub fn peak_range(&self, start_sec: f64, end_sec: f64) -> f32 {
        if self.peaks.is_empty() {
            return 0.0;
        }
        let last = self.peaks.len() - 1;
        let i0 = ((start_sec.max(0.0) * self.bins_per_sec).floor() as usize).min(last);
        let i1 = ((end_sec.max(start_sec) * self.bins_per_sec).ceil() as usize).min(last);
        self.peaks[i0..=i1]
            .iter()
            .copied()
            .fold(0.0_f32, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_range_reads_exact_window_and_handles_edges() {
        let wf = AudioWaveform {
            bins_per_sec: 10.0,
            peaks: vec![0.1, 0.25, 0.8, 0.4, 0.05],
        };
        assert!((wf.peak_range(0.0, 0.05) - 0.25).abs() < 1e-6);
        assert!((wf.peak_range(0.15, 0.35) - 0.8).abs() < 1e-6);
        assert!((wf.peak_range(0.4, 5.0) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn db_helpers_roundtrip_and_format_cleanly() {
        assert_eq!(format_db(0.0), "-∞ dB");
        assert_eq!(format_db(1.0), "0.0 dB");
        assert!((db_to_linear(-6.0206) - 0.5).abs() < 1e-3);
        assert!((linear_to_db(2.0) - 6.0206).abs() < 1e-2);
    }

    #[test]
    #[ignore = "requiere la muestra OSV-001 y FFmpeg"]
    fn extracts_real_waveform_from_osv() -> Result<()> {
        let path = std::env::var_os("REVERSE_DJI_TEST_OSV").context("Falta OSV-001")?;
        let wf = AudioWaveform::extract(Path::new(&path))?.context("Se esperaba audio en OSV-001")?;
        assert!(wf.peaks.len() > 300);
        assert!(wf.peak_range(0.0, 10.0) > 0.01);
        Ok(())
    }
}
