use std::{collections::BTreeMap, path::PathBuf};

use crate::{motion::Stabilization, projection::Camera};

pub const MIN_CLIP_DURATION: f64 = 0.1;

#[derive(Clone, Copy, PartialEq)]
pub struct ImageAdjustments {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub exposure: f32,
    pub temperature: f32,
    pub highlights: f32,
    pub shadows: f32,
}

impl Default for ImageAdjustments {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            exposure: 0.0,
            temperature: 0.0,
            highlights: 0.0,
            shadows: 0.0,
        }
    }
}

impl ImageAdjustments {
    pub fn is_identity(self) -> bool {
        self.brightness.abs() < 1e-4
            && self.contrast.abs() < 1e-4
            && self.saturation.abs() < 1e-4
            && self.exposure.abs() < 1e-4
            && self.temperature.abs() < 1e-4
            && self.highlights.abs() < 1e-4
            && self.shadows.abs() < 1e-4
    }

    pub fn clamped(self) -> Self {
        Self {
            brightness: self.brightness.clamp(-1.0, 1.0),
            contrast: self.contrast.clamp(-1.0, 1.0),
            saturation: self.saturation.clamp(-1.0, 1.0),
            exposure: self.exposure.clamp(-2.0, 2.0),
            temperature: self.temperature.clamp(-1.0, 1.0),
            highlights: self.highlights.clamp(-1.0, 1.0),
            shadows: self.shadows.clamp(-1.0, 1.0),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct ClipEdits {
    pub keyframes: BTreeMap<u32, Camera>,
    pub stabilization: Stabilization,
    pub aspect_index: usize,
    pub easing: usize,
    pub volume: f32,
    pub limit_enabled: bool,
    pub limit_db: f32,
    pub reverb_mix: f32,
    pub opacity: f32,
    pub scale: f32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub image: ImageAdjustments,
}

impl Default for ClipEdits {
    fn default() -> Self {
        Self {
            keyframes: BTreeMap::new(),
            stabilization: Stabilization::default(), // Direction lock
            aspect_index: 0,
            easing: 4, // Gentle ease-in / ease-out by default
            volume: 1.0,
            limit_enabled: false,
            limit_db: -1.0,
            reverb_mix: 0.0,
            opacity: 1.0,
            scale: 1.0,
            pos_x: 0.0,
            pos_y: 0.0,
            image: ImageAdjustments::default(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct TimelineClip {
    pub id: u64,
    pub path: PathBuf,
    pub source_duration: f64,
    pub source_frames: u32,
    pub fps: f64,
    /// Start position on the global timeline (seconds).
    pub timeline_start: f64,
    /// Trim in-point inside the source file (seconds).
    pub in_time: f64,
    /// Trim out-point inside the source file (seconds).
    pub out_time: f64,
    pub edits: ClipEdits,
}

impl TimelineClip {
    pub fn duration(&self) -> f64 {
        (self.out_time - self.in_time).max(MIN_CLIP_DURATION)
    }

    pub fn timeline_end(&self) -> f64 {
        self.timeline_start + self.duration()
    }

    pub fn contains_time(&self, t: f64) -> bool {
        t >= self.timeline_start && t < self.timeline_end() - 1e-6
    }

    pub fn source_time_at(&self, timeline_time: f64) -> f64 {
        let local = (timeline_time - self.timeline_start).clamp(0.0, self.duration());
        (self.in_time + local).clamp(self.in_time, self.out_time)
    }

    pub fn source_frame_at(&self, timeline_time: f64) -> u32 {
        let max_frame = self.source_frames.saturating_sub(1);
        let src_t = self.source_time_at(timeline_time);
        ((src_t * self.fps + 1e-4).floor() as u32).min(max_frame)
    }

    pub fn is_opaque_fullscreen(&self) -> bool {
        self.edits.opacity >= 0.995 && self.edits.scale >= 0.995
    }

    pub fn trim_left_to(&mut self, new_timeline_start: f64) {
        let end = self.timeline_end();
        let max_start = end - MIN_CLIP_DURATION;
        let min_start = self.timeline_start - self.in_time;
        let clamped_start = new_timeline_start.clamp(min_start.max(0.0), max_start);
        let delta = clamped_start - self.timeline_start;
        self.timeline_start = clamped_start;
        self.in_time = (self.in_time + delta).clamp(0.0, self.out_time - MIN_CLIP_DURATION);
    }

    pub fn trim_right_to(&mut self, new_timeline_end: f64) {
        let max_end = self.timeline_start + (self.source_duration - self.in_time);
        let min_end = self.timeline_start + MIN_CLIP_DURATION;
        let clamped_end = new_timeline_end.clamp(min_end, max_end.max(min_end));
        self.out_time =
            (self.in_time + (clamped_end - self.timeline_start)).clamp(self.in_time + MIN_CLIP_DURATION, self.source_duration);
    }

    pub fn split_at(&self, timeline_time: f64, next_id: u64) -> Option<(Self, Self)> {
        if timeline_time <= self.timeline_start + MIN_CLIP_DURATION
            || timeline_time >= self.timeline_end() - MIN_CLIP_DURATION
        {
            return None;
        }
        let cut_source = self.source_time_at(timeline_time);
        let mut left = self.clone();
        left.out_time = cut_source;

        let mut right = self.clone();
        right.id = next_id;
        right.timeline_start = timeline_time;
        right.in_time = cut_source;
        Some((left, right))
    }
}

#[derive(Clone, PartialEq)]
pub struct TimelineTrack {
    pub name: String,
    pub hidden: bool,
    pub muted: bool,
    pub clips: Vec<TimelineClip>,
}

#[derive(Clone)]
pub struct TimelineSegment {
    pub start: f64,
    pub end: f64,
    pub clip: Option<(usize, TimelineClip)>, // (track_index, clip)
}

#[derive(Clone, PartialEq)]
pub struct TimelineProject {
    /// Stored bottom-to-top (`tracks[0]` = V1 base, `tracks[n-1]` = top overlay).
    pub tracks: Vec<TimelineTrack>,
    next_id: u64,
}

impl Default for TimelineProject {
    fn default() -> Self {
        Self::new()
    }
}

impl TimelineProject {
    pub fn from_parts(tracks: Vec<TimelineTrack>, next_id: u64) -> Self {
        Self {
            tracks,
            next_id: next_id.max(1),
        }
    }

    pub fn new() -> Self {
        Self {
            tracks: vec![
                TimelineTrack {
                    name: "V1".to_owned(),
                    hidden: false,
                    muted: false,
                    clips: Vec::new(),
                },
                TimelineTrack {
                    name: "V2".to_owned(),
                    hidden: false,
                    muted: false,
                    clips: Vec::new(),
                },
            ],
            next_id: 1,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn add_track(&mut self) -> usize {
        let num = self.tracks.len() + 1;
        self.tracks.push(TimelineTrack {
            name: format!("V{num}"),
            hidden: false,
            muted: false,
            clips: Vec::new(),
        });
        self.tracks.len() - 1
    }

    pub fn insert_bottom_track(&mut self) -> usize {
        self.tracks.insert(
            0,
            TimelineTrack {
                name: "V1".to_owned(),
                hidden: false,
                muted: false,
                clips: Vec::new(),
            },
        );
        for (idx, tr) in self.tracks.iter_mut().enumerate() {
            tr.name = format!("V{}", idx + 1);
        }
        0
    }

    pub fn remove_empty_track(&mut self, track_idx: usize) -> bool {
        if self.tracks.len() <= 1 || track_idx >= self.tracks.len() {
            return false;
        }
        if !self.tracks[track_idx].clips.is_empty() {
            return false;
        }
        self.tracks.remove(track_idx);
        for (idx, tr) in self.tracks.iter_mut().enumerate() {
            tr.name = format!("V{}", idx + 1);
        }
        true
    }

    pub fn add_clip(
        &mut self,
        track_idx: usize,
        path: PathBuf,
        source_duration: f64,
        source_frames: u32,
        fps: f64,
        desired_start: Option<f64>,
    ) -> Option<u64> {
        if track_idx >= self.tracks.len() {
            return None;
        }
        let start = desired_start
            .unwrap_or_else(|| {
                self.tracks[track_idx]
                    .clips
                    .iter()
                    .map(TimelineClip::timeline_end)
                    .fold(0.0_f64, f64::max)
            })
            .max(0.0);
        let id = self.alloc_id();
        let safe_dur = source_duration.max(MIN_CLIP_DURATION);
        let clip = TimelineClip {
            id,
            path,
            source_duration: safe_dur,
            source_frames: source_frames.max(1),
            fps: fps.max(1.0),
            timeline_start: start,
            in_time: 0.0,
            out_time: safe_dur,
            edits: ClipEdits::default(),
        };
        self.tracks[track_idx].clips.push(clip);
        self.resolve_track_overlaps(track_idx, id);
        Some(id)
    }

    pub fn find_clip(&self, clip_id: u64) -> Option<(usize, usize, &TimelineClip)> {
        for (ti, track) in self.tracks.iter().enumerate() {
            if let Some(ci) = track.clips.iter().position(|c| c.id == clip_id) {
                return Some((ti, ci, &track.clips[ci]));
            }
        }
        None
    }

    pub fn find_clip_mut(&mut self, clip_id: u64) -> Option<(usize, usize, &mut TimelineClip)> {
        for (ti, track) in self.tracks.iter_mut().enumerate() {
            if let Some(ci) = track.clips.iter().position(|c| c.id == clip_id) {
                return Some((ti, ci, &mut track.clips[ci]));
            }
        }
        None
    }

    pub fn move_clip(&mut self, clip_id: u64, target_track: usize, new_start: f64) -> bool {
        let Some((src_track, src_idx, _)) = self.find_clip(clip_id) else {
            return false;
        };
        if target_track >= self.tracks.len() {
            return false;
        }
        let mut clip = self.tracks[src_track].clips.remove(src_idx);
        clip.timeline_start = new_start.max(0.0);
        self.tracks[target_track].clips.push(clip);
        self.resolve_track_overlaps(target_track, clip_id);
        true
    }

    /// Ensures clips on the same track don't overlap when placing/moving `pinned_id`.
    pub fn resolve_track_overlaps(&mut self, track_idx: usize, pinned_id: u64) {
        let Some(track) = self.tracks.get_mut(track_idx) else {
            return;
        };
        track
            .clips
            .sort_by(|a, b| a.timeline_start.total_cmp(&b.timeline_start));
        // If `pinned_id` overlaps an earlier clip, snap it right after; push later clips right.
        if let Some(pin_pos) = track.clips.iter().position(|c| c.id == pinned_id) {
            for i in 0..pin_pos {
                let prev_end = track.clips[i].timeline_end();
                if track.clips[pin_pos].timeline_start < prev_end - 1e-4
                    && track.clips[pin_pos].timeline_end() > track.clips[i].timeline_start + 1e-4
                {
                    track.clips[pin_pos].timeline_start = prev_end;
                }
            }
            track
                .clips
                .sort_by(|a, b| a.timeline_start.total_cmp(&b.timeline_start));
        }
        let mut cursor = 0.0_f64;
        for clip in &mut track.clips {
            if clip.timeline_start < cursor - 1e-4 {
                clip.timeline_start = cursor;
            }
            cursor = clip.timeline_end();
        }
    }

    pub fn split_clip_at(&mut self, clip_id: u64, timeline_time: f64) -> Option<u64> {
        let new_id = self.alloc_id();
        let (ti, ci, clip) = self.find_clip(clip_id)?;
        let (left, right) = clip.split_at(timeline_time, new_id)?;
        self.tracks[ti].clips[ci] = left;
        self.tracks[ti].clips.insert(ci + 1, right);
        Some(new_id)
    }

    pub fn remove_clip(&mut self, clip_id: u64) -> bool {
        for track in &mut self.tracks {
            if let Some(pos) = track.clips.iter().position(|c| c.id == clip_id) {
                track.clips.remove(pos);
                return true;
            }
        }
        false
    }

    pub fn total_duration(&self) -> f64 {
        self.tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .map(TimelineClip::timeline_end)
            .fold(0.0_f64, f64::max)
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.iter().all(|t| t.clips.is_empty())
    }

    /// Bottom-to-top visible clips overlapping timestamp `t`, starting at the highest opaque fullscreen layer.
    pub fn visible_clips_at(&self, t: f64) -> Vec<(usize, &TimelineClip)> {
        let mut stack = Vec::new();
        for (ti, track) in self.tracks.iter().enumerate() {
            if track.hidden {
                continue;
            }
            if let Some(clip) = track.clips.iter().find(|c| c.contains_time(t)) {
                if clip.is_opaque_fullscreen() {
                    stack.clear();
                }
                stack.push((ti, clip));
            }
        }
        stack
    }

    /// All audible clips across all unmuted tracks overlapping timestamp `t` (bottom-to-top).
    pub fn audible_clips_at(&self, t: f64) -> Vec<(usize, &TimelineClip)> {
        let mut audible = Vec::new();
        for (ti, track) in self.tracks.iter().enumerate() {
            if track.muted {
                continue;
            }
            if let Some(clip) = track.clips.iter().find(|c| c.contains_time(t)) {
                audible.push((ti, clip));
            }
        }
        audible
    }

    /// Topmost visible track wins at any timestamp `t`.
    pub fn active_clip_at(&self, t: f64) -> Option<(usize, &TimelineClip)> {
        for (ti, track) in self.tracks.iter().enumerate().rev() {
            if track.hidden {
                continue;
            }
            if let Some(clip) = track.clips.iter().find(|c| c.contains_time(t)) {
                return Some((ti, clip));
            }
        }
        None
    }

    /// Flattens all visible tracks into sequential non-overlapping time segments (`0..total_duration`).
    pub fn segments(&self) -> Vec<TimelineSegment> {
        let total = self.total_duration();
        if total <= 1e-5 {
            return Vec::new();
        }
        let mut points = vec![0.0_f64, total];
        for track in &self.tracks {
            if track.hidden {
                continue;
            }
            for clip in &track.clips {
                points.push(clip.timeline_start);
                points.push(clip.timeline_end());
            }
        }
        points.sort_by(f64::total_cmp);
        points.dedup_by(|a, b| (*a - *b).abs() < 1e-5);

        let mut out: Vec<TimelineSegment> = Vec::new();
        for win in points.windows(2) {
            let start = win[0];
            let end = win[1];
            if end - start < 1e-4 {
                continue;
            }
            let mid = 0.5 * (start + end);
            let active = self.active_clip_at(mid).map(|(ti, c)| (ti, c.clone()));
            if let Some(last) = out.last_mut() {
                let same = match (&last.clip, &active) {
                    (None, None) => true,
                    (Some((lti, lc)), Some((ti, c))) => *lti == *ti && lc.id == c.id,
                    _ => false,
                };
                if same {
                    last.end = end;
                    continue;
                }
            }
            out.push(TimelineSegment {
                start,
                end,
                clip: active,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_track_add_trim_split_and_priority() {
        let mut tl = TimelineProject::new();
        let c1 = tl
            .add_clip(0, PathBuf::from("a.osv"), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        let c2 = tl
            .add_clip(1, PathBuf::from("b.osv"), 6.0, 180, 30.0, Some(4.0))
            .unwrap();

        // Trim c1 right from 10s -> 8s, then split at 3s
        tl.find_clip_mut(c1).unwrap().2.trim_right_to(8.0);
        let c1_right = tl.split_clip_at(c1, 3.0).unwrap();
        assert!((tl.find_clip(c1).unwrap().2.duration() - 3.0).abs() < 1e-5);
        assert!((tl.find_clip(c1_right).unwrap().2.duration() - 5.0).abs() < 1e-5);

        // Trim c2 left from 4s -> 5s
        tl.find_clip_mut(c2).unwrap().2.trim_left_to(5.0);
        assert!((tl.find_clip(c2).unwrap().2.in_time - 1.0).abs() < 1e-5);

        // V2 (c2 at 5..10s) overrides V1 (c1_right at 3..8s) during 5..8s
        let segs = tl.segments();
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0].clip.as_ref().unwrap().1.id, c1);
        assert_eq!(segs[1].clip.as_ref().unwrap().1.id, c1_right);
        assert!((segs[1].end - 5.0).abs() < 1e-5);
        assert_eq!(segs[2].clip.as_ref().unwrap().1.id, c2);
        assert!((segs[2].end - 10.0).abs() < 1e-5);

        // Insert track at bottom & move c2 there -> shifts V1/V2 up
        let bottom_idx = tl.insert_bottom_track();
        assert_eq!(bottom_idx, 0);
        assert_eq!(tl.tracks.len(), 3);
        assert_eq!(tl.tracks[0].name, "V1");
        assert_eq!(tl.tracks[2].name, "V3");
        assert!(tl.move_clip(c2, bottom_idx, 5.0));
        // Now c1_right (track 1 = V2) overrides c2 (track 0 = V1) during 5..8s
        let segs_after = tl.segments();
        assert_eq!(segs_after[1].clip.as_ref().unwrap().1.id, c1_right);
        assert!((segs_after[1].end - 8.0).abs() < 1e-5);

        // When top layer has scale < 1.0 or opacity < 1.0, both V1 and V2 stay in the visible stack
        assert_eq!(tl.visible_clips_at(6.0).len(), 1);
        tl.find_clip_mut(c1_right).unwrap().2.edits.scale = 0.35;
        let stack = tl.visible_clips_at(6.0);
        assert_eq!(stack.len(), 2);
        assert_eq!(stack[0].1.id, c2);
        assert_eq!(stack[1].1.id, c1_right);

        // Both overlapping unmuted tracks stay audible simultaneously (even if top track is opaque/hidden)
        tl.find_clip_mut(c1_right).unwrap().2.edits.scale = 1.0;
        let audible = tl.audible_clips_at(6.0);
        assert_eq!(audible.len(), 2);
        assert_eq!(audible[0].1.id, c2);
        assert_eq!(audible[1].1.id, c1_right);

        // Muting track 1 silences c1_right while keeping track 0 (c2) audible
        tl.tracks[1].muted = true;
        let audible_after_mute = tl.audible_clips_at(6.0);
        assert_eq!(audible_after_mute.len(), 1);
        assert_eq!(audible_after_mute[0].1.id, c2);
    }
}
