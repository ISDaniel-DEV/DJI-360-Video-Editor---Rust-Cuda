use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::Result;
use eframe::egui;

use crate::{
    audio::Audio,
    osv::{Clip, Decoder, Source},
};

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
            doc.tick(ctx, false, 0.0)?;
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
}

impl Document {
    pub fn open(path: PathBuf, ctx: &egui::Context) -> Result<Self> {
        let source = Source::open(&path)?;
        let wake = ctx.clone();
        let decoder = source.decoder(&path, 0, move || wake.request_repaint())?;
        let clip = Clip {
            lenses: source.lenses,
            frame: decoder.first()?,
        };
        Ok(Self {
            path,
            clip,
            source,
            frame: 0,
            frame_token: 1,
            playing: false,
            seek_to: None,
            audio_error: None,
            decoder: Some(decoder),
            deadline: Instant::now(),
            audio: None,
            drain_until: None,
        })
    }

    pub fn seek(&mut self, frame: u32, ctx: &egui::Context) -> Result<()> {
        self.audio = None;
        self.audio_error = None;
        self.drain_until = None;
        self.decoder = None;
        self.seek_to = None;
        let wake = ctx.clone();
        self.decoder = Some(
            self.source
                .decoder(&self.path, frame, move || wake.request_repaint())?,
        );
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
                } else if self.decoder.is_none() {
                    self.seek(self.frame, ctx)?;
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

    pub fn tick(&mut self, ctx: &egui::Context, scrubbing: bool, volume: f32) -> Result<bool> {
        let now = Instant::now();
        let seeking = self.seek_to.is_some();
        let timing = self.source.timing;
        let period = timing.period();
        let end = timing.seconds(timing.frames);
        let last = timing.frames - 1;
        if let Some(error) = self.audio.as_ref().and_then(Audio::take_error) {
            self.audio_error = Some(error);
            self.audio = None;
            self.deadline = now + period;
        }
        if !self.playing || seeking || scrubbing {
            if let Some(audio) = &self.audio {
                audio.pause();
            }
            if !seeking {
                return Ok(false);
            }
        } else if self.source.has_audio && self.audio_error.is_none() && self.audio.is_none() {
            self.audio = Some(Audio::start(
                self.path.clone(),
                timing.seconds(self.frame),
                end,
            ));
        }

        let target = if seeking {
            self.seek_to.unwrap()
        } else if let Some(audio) = &self.audio {
            // Let the device queue a short lead, then hold audio if the paired video falls behind.
            audio.drive(
                volume,
                timing.seconds(self.frame.saturating_add(3).min(timing.frames)),
                end,
            );
            if self.frame == last && (audio.ended() || audio.submitted() >= end - 0.000_1) {
                let drain = *self
                    .drain_until
                    .get_or_insert(now + Duration::from_millis(40));
                if now >= drain {
                    self.finish();
                }
                ctx.request_repaint_after(drain.saturating_duration_since(now));
                return Ok(false);
            }
            let position = audio.position();
            if audio.ended() && position + timing.seconds(2) < end {
                self.audio_error =
                    Some("La decodificación de audio terminó antes de tiempo".into());
                self.audio = None;
                self.deadline = now + period;
            }
            ((position / timing.seconds(1)).floor() as u32).min(last)
        } else {
            if self.frame == last {
                self.finish();
                return Ok(false);
            }
            if self.deadline > now {
                ctx.request_repaint_after(self.deadline - now);
                return Ok(false);
            }
            self.frame + 1
        };

        let mut changed = false;
        while seeking && !changed || self.frame < target {
            let Some(decoder) = &self.decoder else {
                break;
            };
            match decoder.poll() {
                Ok(Some(frame)) => {
                    self.clip.frame = frame;
                    self.frame = self.seek_to.take().unwrap_or(self.frame + 1);
                    self.frame_token = self.frame_token.wrapping_add(1);
                    changed = true;
                }
                Ok(None) => break,
                Err(error) => {
                    self.finish();
                    return Err(error);
                }
            }
        }
        if changed {
            self.deadline = if seeking {
                now + period
            } else {
                (self.deadline + period).max(now)
            };
        }
        if self.playing || self.seek_to.is_some() {
            ctx.request_repaint_after(if self.audio.is_none() && changed && !seeking {
                self.deadline - now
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
