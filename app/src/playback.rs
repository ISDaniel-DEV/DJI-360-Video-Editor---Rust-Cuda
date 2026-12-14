use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use anyhow::Result;
use eframe::egui;

use crate::{
    audio::Audio,
    osv::{Clip, Decoder, PollFrame, PreviewQuality, Source, VideoFrame},
};

const HISTORY_BUDGET_BYTES: usize = 96 * 1024 * 1024;
static NEXT_FRAME_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Allocates a process-wide unique token for each decoded video frame so GPU upload
/// caches and seam caches never collide across different opened videos or layers.
pub fn next_frame_token() -> u64 {
    NEXT_FRAME_TOKEN.fetch_add(1, Ordering::Relaxed)
}

pub struct Document {
    pub path: PathBuf,
    pub clip: Clip,
    pub source: Source,
    pub frame: u32,
    pub frame_token: u64,
    pub playing: bool,
    pub seek_to: Option<u32>,
    pub audio_error: Option<String>,
    decoder: Option<Decoder>,
    decoder_lenses: [crate::projection::Lens; 2],
    decoder_next_frame: u32,
    history: VecDeque<(u32, VideoFrame, u64)>,
    history_bytes: usize,
    deadline: Instant,
    audio: Option<Audio>,
    drain_until: Option<Instant>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn wait_for(
        doc: &mut Document,
        ctx: &egui::Context,
        ready: impl Fn(&Document) -> bool,
    ) -> Result<()> {
        let timeout = Instant::now() + Duration::from_secs(15);
        while !ready(doc) {
            doc.tick(ctx, false, 0.0, None, 0.0, 1.0)?;
            anyhow::ensure!(
                doc.audio_error.is_none(),
                "{}",
                doc.audio_error.as_deref().unwrap_or("")
            );
            anyhow::ensure!(
                Instant::now() < timeout,
                "El reproductor no alcanzó el estado esperado"
            );
            thread::sleep(Duration::from_millis(8));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requiere OSV-001, FFmpeg y una salida de audio activa"]
    fn device_clock_tracks_play_pause_and_seek() -> Result<()> {
        let path = std::env::var_os("REVERSE_DJI_TEST_OSV")
            .ok_or_else(|| anyhow::anyhow!("Falta OSV-001"))?;
        let ctx = egui::Context::default();
        let mut doc = Document::open(path.into(), &ctx)?;
        assert!(doc.source.has_audio);
        doc.toggle(&ctx)?;
        wait_for(&mut doc, &ctx, |doc| doc.frame >= 12)?;
        let video = doc.source.timing.seconds(doc.frame);
        let audio = doc.audio.as_ref().unwrap().position();
        assert!(
            (video - audio).abs() <= 0.13,
            "Vídeo {video:.3} / audio {audio:.3}"
        );
        doc.pause();
        thread::sleep(Duration::from_millis(40));
        let paused = doc.audio.as_ref().unwrap().position();
        thread::sleep(Duration::from_millis(100));
        assert_eq!(doc.audio.as_ref().unwrap().position(), paused);
        doc.seek(73, &ctx)?;
        wait_for(&mut doc, &ctx, |doc| doc.seek_to.is_none())?;
        assert_eq!(doc.frame, 73);
        assert!(!doc.playing && doc.audio.is_none());
        doc.toggle(&ctx)?;
        wait_for(&mut doc, &ctx, |doc| doc.frame >= 84)?;
        let video = doc.source.timing.seconds(doc.frame);
        let audio = doc.audio.as_ref().unwrap().position();
        assert!(
            (video - audio).abs() <= 0.13,
            "Vídeo {video:.3} / audio {audio:.3}"
        );
        let last = doc.source.timing.frames - 1;
        doc.seek(last - 3, &ctx)?;
        wait_for(&mut doc, &ctx, |doc| !doc.playing)?;
        assert_eq!(doc.frame, last);
        assert!(doc.audio.is_none());
        Ok(())
    }

    #[test]
    #[ignore = "diagnostico de reproduccion con OSV largo de 10 GB"]
    fn long_10gb_osv_opens_plays_and_seeks_without_error() -> Result<()> {
        let path: PathBuf = std::env::var_os("REVERSE_DJI_TEST_OSV_LONG")
            .unwrap_or_else(|| "D:\\DCIM\\CAM_001\\CAM_20260725181741_0035_D.OSV".into())
            .into();
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        eprintln!("DIAG: opening Original {}", path.display());
        let mut doc = Document::open_with_quality(path.clone(), PreviewQuality::Original, &ctx)?;
        eprintln!(
            "DIAG: opened in {:.2}s frames={} fps={:.2} motion={}",
            t0.elapsed().as_secs_f64(),
            doc.source.timing.frames,
            1.0 / doc.source.timing.seconds(1),
            doc.source.motion.is_some()
        );
        let tw = Instant::now();
        let wf = crate::waveform::AudioWaveform::extract(&path)?;
        eprintln!(
            "DIAG: waveform in {:.2}s peaks={}",
            tw.elapsed().as_secs_f64(),
            wf.as_ref().map_or(0, |w| w.peaks.len())
        );

        let mut engine = crate::backend::BackendEngine::new(crate::backend::ComputeBackend::Auto);
        doc.toggle(&ctx)?;
        let play_start = Instant::now();
        let mut rendered_frames = 0_u32;
        while play_start.elapsed() < Duration::from_secs(6) {
            if doc.tick(&ctx, false, 1.0, None, 0.0, 1.0)? {
                let _ = engine.render_rgba(
                    &doc.clip,
                    doc.frame_token,
                    crate::projection::Camera::default(),
                    crate::motion::Rotation::IDENTITY,
                    crate::projection::StitchOptions::default(),
                    1280,
                    720,
                );
                rendered_frames += 1;
            }
            if let Some(err) = &doc.audio_error {
                anyhow::bail!("Audio error during playback: {err}");
            }
            thread::sleep(Duration::from_millis(4));
        }
        eprintln!("DIAG: played 6s Original rendered_frames={rendered_frames} frame={}", doc.frame);
        let mid = doc.source.timing.frames / 2;
        doc.seek(mid, &ctx)?;
        wait_for(&mut doc, &ctx, |d| d.seek_to.is_none())?;
        eprintln!("DIAG: sought to mid={mid} current={}", doc.frame);
        Ok(())
    }
}

impl Document {
    #[cfg(test)]
    pub fn open(path: PathBuf, ctx: &egui::Context) -> Result<Self> {
        Self::open_with_quality(path, PreviewQuality::High, ctx)
    }

    #[cfg(test)]
    pub fn open_with_quality(
        path: PathBuf,
        quality: PreviewQuality,
        ctx: &egui::Context,
    ) -> Result<Self> {
        Self::open_at_frame(path, None, quality, 0, false, ctx)
    }

    pub fn open_at_frame(
        path: PathBuf,
        cached_source: Option<Source>,
        quality: PreviewQuality,
        start_frame: u32,
        prewarm_audio: bool,
        ctx: &egui::Context,
    ) -> Result<Self> {
        let mut source = match cached_source {
            Some(mut src) => {
                src.set_preview_quality(quality);
                src
            }
            None => Source::open_with_quality(&path, quality)?,
        };
        let clamped = start_frame.min(source.timing.frames.saturating_sub(1));
        let wake = ctx.clone();
        let decoder = source.decoder(&path, clamped, move || wake.request_repaint())?;
        let first_frame = decoder.first()?;
        let first_token = next_frame_token();
        let mut history = VecDeque::new();
        let bytes = first_frame.byte_size();
        history.push_back((clamped, first_frame.clone(), first_token));
        let decoder_lenses = source.lenses;
        let clip = Clip {
            lenses: source.lenses,
            frame: first_frame,
        };
        let audio = if prewarm_audio && source.has_audio {
            let end = source.timing.seconds(source.timing.frames);
            Some(Audio::start(
                path.clone(),
                source.timing.seconds(clamped),
                end,
            ))
        } else {
            None
        };
        // Ensure source lenses stay synced with decoded frame
        source.lenses = decoder_lenses;
        Ok(Self {
            path,
            clip,
            source,
            frame: clamped,
            frame_token: first_token,
            playing: false,
            seek_to: None,
            audio_error: None,
            decoder: Some(decoder),
            decoder_lenses,
            decoder_next_frame: clamped.saturating_add(1),
            history,
            history_bytes: bytes,
            deadline: Instant::now(),
            audio,
            drain_until: None,
        })
    }

    /// Begins playback immediately on a pre-rolled document whose decoder (and optional audio)
    /// are already positioned and buffered at `self.frame`.
    pub fn start_preloaded(&mut self) {
        self.playing = true;
        self.seek_to = None;
        self.drain_until = None;
        self.deadline = Instant::now() + self.source.timing.period();
    }

    pub fn reached_eof(&self) -> bool {
        self.frame.saturating_add(1) >= self.source.timing.frames || self.decoder.is_none()
    }

    pub fn cached_frame(&self, frame: u32) -> Option<(&VideoFrame, u64)> {
        if self.frame == frame {
            return Some((&self.clip.frame, self.frame_token));
        }
        self.history
            .iter()
            .rev()
            .find(|(f, _, _)| *f == frame)
            .map(|(_, v, tok)| (v, *tok))
    }

    fn record_history(&mut self, frame_idx: u32, frame: &VideoFrame, token: u64) {
        if let Some(pos) = self.history.iter().position(|(f, _, _)| *f == frame_idx) {
            if let Some((_, old, _)) = self.history.remove(pos) {
                self.history_bytes = self.history_bytes.saturating_sub(old.byte_size());
            }
        }
        let sz = frame.byte_size();
        while !self.history.is_empty() && self.history_bytes + sz > HISTORY_BUDGET_BYTES {
            if let Some((_, evicted, _)) = self.history.pop_front() {
                self.history_bytes = self.history_bytes.saturating_sub(evicted.byte_size());
            }
        }
        self.history.push_back((frame_idx, frame.clone(), token));
        self.history_bytes += sz;
    }

    pub fn set_preview_quality(
        &mut self,
        quality: PreviewQuality,
        ctx: &egui::Context,
    ) -> Result<()> {
        let was_playing = self.playing;
        let current = self.frame;
        self.pause();
        self.source.set_preview_quality(quality);
        self.decoder = None;
        self.seek_to = None;
        self.history.clear();
        self.history_bytes = 0;
        self.seek(current, ctx)?;
        if was_playing {
            self.playing = true;
            self.deadline = Instant::now() + self.source.timing.period();
        }
        Ok(())
    }

    pub fn would_respawn_decoder(&self, frame: u32) -> bool {
        let frame = frame.min(self.source.timing.frames.saturating_sub(1));
        if self.history.iter().any(|(f, _, _)| *f == frame) {
            return false;
        }
        if !self.playing
            && self.decoder.is_some()
            && frame >= self.decoder_next_frame
            && frame <= self.decoder_next_frame.saturating_add(24)
        {
            return false;
        }
        true
    }

    pub fn seek(&mut self, frame: u32, ctx: &egui::Context) -> Result<()> {
        let frame = frame.min(self.source.timing.frames.saturating_sub(1));
        if !self.playing
            && self.clip.lenses[0].dimensions == self.source.lenses[0].dimensions
            && (self.seek_to == Some(frame) || (self.seek_to.is_none() && self.frame == frame))
        {
            if self.seek_to.is_some() {
                ctx.request_repaint();
            }
            return Ok(());
        }
        self.audio = None;
        self.audio_error = None;
        self.drain_until = None;

        if let Some((cached, tok)) = self
            .history
            .iter()
            .rev()
            .find(|(f, _, _)| *f == frame)
            .map(|(_, v, tok)| (v.clone(), *tok))
        {
            self.clip.lenses = self.source.lenses;
            self.clip.frame = cached;
            self.frame = frame;
            self.frame_token = tok;
            self.seek_to = None;
            if self.playing && self.decoder_next_frame != frame.saturating_add(1) {
                let next = frame.saturating_add(1).min(self.source.timing.frames);
                self.decoder = None;
                if next < self.source.timing.frames {
                    let wake = ctx.clone();
                    self.decoder = Some(
                        self.source
                            .decoder(&self.path, next, move || wake.request_repaint())?,
                    );
                    self.decoder_lenses = self.source.lenses;
                    self.decoder_next_frame = next;
                }
            }
            return Ok(());
        }

        // Reuse the open decoder when stepping forward within a short window
        if !self.playing
            && self.decoder.is_some()
            && frame >= self.decoder_next_frame
            && frame <= self.decoder_next_frame.saturating_add(24)
        {
            self.seek_to = Some(frame);
            ctx.request_repaint();
            return Ok(());
        }

        self.decoder = None;
        self.seek_to = None;
        let wake = ctx.clone();
        self.decoder = Some(
            self.source
                .decoder(&self.path, frame, move || wake.request_repaint())?,
        );
        self.decoder_lenses = self.source.lenses;
        self.decoder_next_frame = frame;
        self.seek_to = Some(frame);
        Ok(())
    }

    pub fn toggle(&mut self, ctx: &egui::Context) -> Result<()> {
        if self.playing {
            self.pause();
        } else {
            if self.seek_to.is_none() {
                if self.frame == self.source.timing.frames - 1 {
                    self.seek(0, ctx)?;
                } else if self.decoder.is_none()
                    || self.decoder_next_frame != self.frame.saturating_add(1)
                {
                    let resume_from = self.frame;
                    self.decoder = None;
                    let wake = ctx.clone();
                    self.decoder = Some(
                        self.source
                            .decoder(&self.path, resume_from, move || wake.request_repaint())?,
                    );
                    self.decoder_lenses = self.source.lenses;
                    self.decoder_next_frame = resume_from;
                    self.seek_to = Some(resume_from);
                }
            }
            self.playing = true;
            self.deadline = Instant::now() + self.source.timing.period();
            ctx.request_repaint();
        }
        Ok(())
    }

    pub fn pause(&mut self) {
        self.playing = false;
        if let Some(audio) = &self.audio {
            audio.pause();
        }
    }

    pub fn reset_playback_clock(&mut self) {
        self.deadline = Instant::now();
    }

    pub fn drop_audio(&mut self) {
        self.audio = None;
    }

    /// Drains already-ready decoded frames non-blockingly up to `target` without ever blocking UI.
    pub fn poll_to_frame_nonblocking(&mut self, target: u32) -> bool {
        let last = self.source.timing.frames.saturating_sub(1);
        let goal = target.min(last);
        if self.frame >= goal || self.seek_to.is_some() {
            return false;
        }
        let mut changed = false;
        let mut drained = 0_u32;
        while self.frame < goal && drained < 6 {
            let Some(decoder) = &self.decoder else {
                break;
            };
            match decoder.poll() {
                Ok(PollFrame::Ready(frame)) => {
                    let f_idx = self.decoder_next_frame;
                    self.decoder_next_frame += 1;
                    let tok = next_frame_token();
                    self.record_history(f_idx, &frame, tok);
                    self.clip.lenses = self.decoder_lenses;
                    self.clip.frame = frame;
                    self.frame = f_idx;
                    self.frame_token = tok;
                    changed = true;
                    drained += 1;
                }
                Ok(PollFrame::Pending) | Ok(PollFrame::Eof) | Err(_) => break,
            }
        }
        changed
    }

    pub fn tick(
        &mut self,
        ctx: &egui::Context,
        scrubbing: bool,
        volume: f32,
        limit_ceiling: Option<f32>,
        reverb_mix: f32,
        speed: f64,
    ) -> Result<bool> {
        let now = Instant::now();
        let seeking = self.seek_to.is_some();
        let timing = self.source.timing;
        let speed = speed.clamp(1.0, 8.0);
        let fast_shuttle = speed > 1.05;
        let base_period = timing.period();
        let period = Duration::from_secs_f64((timing.seconds(1) / speed).max(0.001));
        let end = timing.seconds(timing.frames);
        let last = timing.frames - 1;
        if let Some(error) = self.audio.as_ref().and_then(Audio::take_error) {
            self.audio_error = Some(error);
            self.audio = None;
            self.deadline = now + period;
        }
        if fast_shuttle && self.audio.is_some() {
            // During 2x/4x/8x shuttle playback, mute/drop 1x WASAPI audio so the video clock drives speed cleanly.
            self.audio = None;
            self.deadline = now;
        }
        if !self.playing || seeking || scrubbing {
            if let Some(audio) = &self.audio {
                audio.pause();
            }
            if !seeking {
                return Ok(false);
            }
        } else if !fast_shuttle
            && self.source.has_audio
            && self.audio_error.is_none()
            && self.audio.is_none()
        {
            self.audio = Some(Audio::start(
                self.path.clone(),
                timing.seconds(self.frame),
                end,
            ));
        }

        let target = if seeking {
            self.seek_to.unwrap()
        } else if let Some(audio) = &self.audio {
            // Allow a 1.5s time-based audio lead so transient frame spikes never starve WASAPI regardless of clip FPS.
            audio.drive(
                volume,
                limit_ceiling,
                reverb_mix,
                (timing.seconds(self.frame) + 1.5).min(end),
                end,
            );
            if self.frame == last && (audio.ended() || audio.submitted() >= end - 0.000_1) {
                let drain = *self
                    .drain_until
                    .get_or_insert(now + Duration::from_millis(24));
                if now >= drain || audio.ended() {
                    self.finish();
                    ctx.request_repaint();
                } else {
                    ctx.request_repaint_after(drain.saturating_duration_since(now));
                }
                return Ok(false);
            }
            let position = audio.position();
            if audio.ended() {
                if position + timing.seconds(2) < end {
                    self.audio_error =
                        Some("La decodificación de audio terminó antes de tiempo".into());
                }
                // Release audio clock so any final 1-2 video frames finish smoothly instead of stalling.
                self.audio = None;
                self.deadline = now + base_period;
                ctx.request_repaint_after(base_period);
                return Ok(false);
            }
            ((position / timing.seconds(1)).floor() as u32).min(last)
        } else {
            if self.frame == last {
                self.finish();
                ctx.request_repaint();
                return Ok(false);
            }
            if self.deadline > now {
                ctx.request_repaint_after(self.deadline - now);
                return Ok(false);
            }
            let step_secs = (timing.seconds(1) / speed).max(0.001);
            let elapsed = now.saturating_duration_since(self.deadline).as_secs_f64();
            let steps = (1 + (elapsed / step_secs).floor() as u32).clamp(1, 8);
            self.frame.saturating_add(steps).min(last)
        };

        let mut changed = false;
        while self.seek_to.is_some() || self.frame < target {
            let Some(decoder) = &self.decoder else {
                break;
            };
            match decoder.poll() {
                Ok(PollFrame::Ready(frame)) => {
                    let f_idx = self.decoder_next_frame;
                    self.decoder_next_frame += 1;
                    let tok = next_frame_token();
                    self.record_history(f_idx, &frame, tok);
                    self.clip.lenses = self.decoder_lenses;
                    self.clip.frame = frame;
                    self.frame = f_idx;
                    self.frame_token = tok;
                    changed = true;
                    if let Some(goal) = self.seek_to {
                        if f_idx >= goal {
                            self.seek_to = None;
                            break;
                        }
                    }
                }
                Ok(PollFrame::Pending) => break,
                Ok(PollFrame::Eof) => {
                    if seeking {
                        self.seek_to = None;
                    } else {
                        self.finish();
                        ctx.request_repaint();
                    }
                    break;
                }
                Err(error) => {
                    self.finish();
                    return Err(error);
                }
            }
        }
        if changed {
            self.deadline = if seeking {
                now + period
            } else if fast_shuttle {
                now + period
            } else {
                (self.deadline + period).max(now)
            };
        }
        if self.playing || self.seek_to.is_some() {
            ctx.request_repaint_after(if self.audio.is_none() && changed && !seeking {
                self.deadline.saturating_duration_since(now)
            } else if fast_shuttle {
                Duration::from_millis(4)
            } else {
                Duration::from_millis(12)
            });
        }
        Ok(changed)
    }

    fn finish(&mut self) {
        self.pause();
        self.audio = None;
        self.decoder = None;
        self.seek_to = None;
        self.drain_until = None;
    }
}
