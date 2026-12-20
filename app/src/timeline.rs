use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::{motion::Stabilization, projection::Camera};

pub const MIN_CLIP_DURATION: f64 = 0.1;

pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "wav", "ogg", "m4a", "aac", "flac", "opus", "wma"];

pub fn is_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|a| ext.eq_ignore_ascii_case(a)))
}

#[derive(Clone, Copy, PartialEq, Default)]
pub struct HslBand {
    pub hue: f32,
    pub saturation: f32,
    pub luminance: f32,
}

impl HslBand {
    pub fn is_identity(self) -> bool {
        self.hue.abs() < 1e-4 && self.saturation.abs() < 1e-4 && self.luminance.abs() < 1e-4
    }

    pub fn clamped(self) -> Self {
        Self {
            hue: self.hue.clamp(-1.0, 1.0),
            saturation: self.saturation.clamp(-1.0, 1.0),
            luminance: self.luminance.clamp(-1.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub struct ColorWheel {
    pub x: f32,
    pub y: f32,
    pub luma: f32,
}

impl ColorWheel {
    pub fn is_identity(self) -> bool {
        self.x.abs() < 1e-4 && self.y.abs() < 1e-4 && self.luma.abs() < 1e-4
    }

    pub fn clamped(self) -> Self {
        let len = (self.x * self.x + self.y * self.y).sqrt();
        let (x, y) = if len > 1.0 {
            (self.x / len, self.y / len)
        } else {
            (self.x, self.y)
        };
        Self {
            x,
            y,
            luma: self.luma.clamp(-1.0, 1.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub struct ColorWheels {
    pub shadows: ColorWheel,
    pub midtones: ColorWheel,
    pub highlights: ColorWheel,
}

impl ColorWheels {
    pub fn is_identity(self) -> bool {
        self.shadows.is_identity() && self.midtones.is_identity() && self.highlights.is_identity()
    }

    pub fn clamped(self) -> Self {
        Self {
            shadows: self.shadows.clamped(),
            midtones: self.midtones.clamped(),
            highlights: self.highlights.clamped(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct ColorCurves {
    pub luma: Vec<[f32; 2]>,
    pub red: Vec<[f32; 2]>,
    pub green: Vec<[f32; 2]>,
    pub blue: Vec<[f32; 2]>,
}

impl Default for ColorCurves {
    fn default() -> Self {
        Self {
            luma: Self::identity_points(),
            red: Self::identity_points(),
            green: Self::identity_points(),
            blue: Self::identity_points(),
        }
    }
}

impl ColorCurves {
    pub fn identity_points() -> Vec<[f32; 2]> {
        vec![[0.0, 0.0], [1.0, 1.0]]
    }

    pub fn channel_is_identity(pts: &[[f32; 2]]) -> bool {
        if pts.is_empty() {
            return true;
        }
        pts.iter().all(|&[x, y]| (x - y).abs() < 1e-3)
    }

    pub fn is_identity(&self) -> bool {
        Self::channel_is_identity(&self.luma)
            && Self::channel_is_identity(&self.red)
            && Self::channel_is_identity(&self.green)
            && Self::channel_is_identity(&self.blue)
    }

    pub fn sanitize_channel(pts: &[[f32; 2]]) -> Vec<[f32; 2]> {
        let mut out: Vec<[f32; 2]> = pts
            .iter()
            .filter(|p| p[0].is_finite() && p[1].is_finite())
            .map(|p| [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)])
            .collect();
        out.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut dedup: Vec<[f32; 2]> = Vec::with_capacity(out.len().max(2));
        for p in out {
            if let Some(last) = dedup.last_mut() {
                if (p[0] - last[0]).abs() < 0.015 {
                    *last = p;
                    continue;
                }
            }
            dedup.push(p);
        }
        if dedup.len() < 2 {
            return Self::identity_points();
        }
        if dedup.first().is_some_and(|p| p[0] > 0.02) {
            dedup.insert(0, [0.0, 0.0]);
        } else if let Some(first) = dedup.first_mut() {
            first[0] = 0.0;
        }
        if dedup.last().is_some_and(|p| p[0] < 0.98) {
            dedup.push([1.0, 1.0]);
        } else if let Some(last) = dedup.last_mut() {
            last[0] = 1.0;
        }
        dedup
    }

    pub fn clamped(&self) -> Self {
        Self {
            luma: Self::sanitize_channel(&self.luma),
            red: Self::sanitize_channel(&self.red),
            green: Self::sanitize_channel(&self.green),
            blue: Self::sanitize_channel(&self.blue),
        }
    }

    pub fn channel(&self, idx: usize) -> &Vec<[f32; 2]> {
        match idx {
            1 => &self.red,
            2 => &self.green,
            3 => &self.blue,
            _ => &self.luma,
        }
    }

    pub fn channel_mut(&mut self, idx: usize) -> &mut Vec<[f32; 2]> {
        match idx {
            1 => &mut self.red,
            2 => &mut self.green,
            3 => &mut self.blue,
            _ => &mut self.luma,
        }
    }

    /// Builds a smooth monotone cubic Hermite (Fritsch-Carlson) 256-entry LUT.
    pub fn build_lut(pts: &[[f32; 2]]) -> [f32; 256] {
        let mut lut = [0.0_f32; 256];
        let clean = Self::sanitize_channel(pts);
        let n = clean.len();
        if Self::channel_is_identity(&clean) {
            for (i, v) in lut.iter_mut().enumerate() {
                *v = i as f32 / 255.0;
            }
            return lut;
        }
        let mut h = vec![0.0_f32; n - 1];
        let mut d = vec![0.0_f32; n - 1];
        for i in 0..n - 1 {
            h[i] = (clean[i + 1][0] - clean[i][0]).max(1e-5);
            d[i] = (clean[i + 1][1] - clean[i][1]) / h[i];
        }
        let mut m = vec![0.0_f32; n];
        m[0] = d[0];
        m[n - 1] = d[n - 2];
        for i in 1..n - 1 {
            if d[i - 1] * d[i] <= 0.0 {
                m[i] = 0.0;
            } else {
                m[i] = 0.5 * (d[i - 1] + d[i]);
            }
        }
        for i in 0..n - 1 {
            if d[i].abs() < 1e-6 {
                m[i] = 0.0;
                m[i + 1] = 0.0;
            } else {
                let a = m[i] / d[i];
                let b = m[i + 1] / d[i];
                let s = a * a + b * b;
                if s > 9.0 {
                    let tau = 3.0 / s.sqrt();
                    m[i] = tau * a * d[i];
                    m[i + 1] = tau * b * d[i];
                }
            }
        }
        let mut seg = 0_usize;
        for (i, out) in lut.iter_mut().enumerate() {
            let x = i as f32 / 255.0;
            while seg + 1 < n - 1 && x > clean[seg + 1][0] {
                seg += 1;
            }
            let x0 = clean[seg][0];
            let y0 = clean[seg][1];
            let y1 = clean[seg + 1][1];
            let span = h[seg];
            let t = ((x - x0) / span).clamp(0.0, 1.0);
            let t2 = t * t;
            let t3 = t2 * t;
            let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
            let h10 = t3 - 2.0 * t2 + t;
            let h01 = -2.0 * t3 + 3.0 * t2;
            let h11 = t3 - t2;
            *out = (h00 * y0 + h10 * span * m[seg] + h01 * y1 + h11 * span * m[seg + 1])
                .clamp(0.0, 1.0);
        }
        lut
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum MaskShape {
    #[default]
    None,
    Circle,
    Rectangle,
    Linear,
}

impl MaskShape {
    pub fn to_id(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Circle => 1,
            Self::Rectangle => 2,
            Self::Linear => 3,
        }
    }

    pub fn from_id(id: u8) -> Self {
        match id {
            1 => Self::Circle,
            2 => Self::Rectangle,
            3 => Self::Linear,
            _ => Self::None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum MaskMode {
    /// Applies color/light/HSL/curves/wheels selectively inside (or outside) the mask.
    #[default]
    ColorOnly,
    /// Masks the clip opacity so lower timeline tracks show through.
    OpacityCut,
}

impl MaskMode {
    pub fn to_id(self) -> u8 {
        match self {
            Self::ColorOnly => 0,
            Self::OpacityCut => 1,
        }
    }

    pub fn from_id(id: u8) -> Self {
        match id {
            1 => Self::OpacityCut,
            _ => Self::ColorOnly,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct ImageMask {
    pub shape: MaskShape,
    pub mode: MaskMode,
    pub center_x: f32,
    pub center_y: f32,
    pub width: f32,
    pub height: f32,
    pub rotation: f32,
    pub feather: f32,
    pub invert: bool,
}

impl Default for ImageMask {
    fn default() -> Self {
        Self {
            shape: MaskShape::None,
            mode: MaskMode::ColorOnly,
            center_x: 0.0,
            center_y: 0.0,
            width: 0.55,
            height: 0.55,
            rotation: 0.0,
            feather: 0.12,
            invert: false,
        }
    }
}

impl ImageMask {
    pub fn is_active(self) -> bool {
        self.shape != MaskShape::None
    }

    pub fn is_color_mask(self) -> bool {
        self.shape != MaskShape::None && self.mode == MaskMode::ColorOnly
    }

    pub fn is_opacity_cut(self) -> bool {
        self.shape != MaskShape::None && self.mode == MaskMode::OpacityCut
    }

    pub fn clamped(self) -> Self {
        Self {
            shape: self.shape,
            mode: self.mode,
            center_x: self.center_x.clamp(-1.0, 1.0),
            center_y: self.center_y.clamp(-1.0, 1.0),
            width: self.width.clamp(0.05, 1.6),
            height: self.height.clamp(0.05, 1.6),
            rotation: self.rotation.clamp(-180.0, 180.0),
            feather: self.feather.clamp(0.0, 1.0),
            invert: self.invert,
        }
    }

    /// Evaluates mask coverage in `[0.0, 1.0]` for normalized frame coordinates `nx, ny in [-1.0, 1.0]`.
    #[inline]
    pub fn eval_at(self, nx: f32, ny: f32, cos_r: f32, sin_r: f32) -> f32 {
        if self.shape == MaskShape::None {
            return 1.0;
        }
        let dx = nx - self.center_x;
        let dy = ny - self.center_y;
        let rx = dx * cos_r + dy * sin_r;
        let ry = -dx * sin_r + dy * cos_r;
        let half_w = (self.width * 0.5).max(0.025);
        let half_h = (self.height * 0.5).max(0.025);
        let f = self.feather.max(0.002);

        let raw = match self.shape {
            MaskShape::None => 1.0,
            MaskShape::Circle => {
                let d = ((rx / half_w).powi(2) + (ry / half_h).powi(2)).sqrt();
                let edge0 = (1.0 - f).max(0.0);
                let edge1 = 1.0 + f;
                let t = ((edge1 - d) / (edge1 - edge0).max(1e-4)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            }
            MaskShape::Rectangle => {
                let qx = rx.abs() - half_w;
                let qy = ry.abs() - half_h;
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0);
                let fw = f * 0.65;
                let t = ((fw - dist) / (2.0 * fw).max(1e-4)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            }
            MaskShape::Linear => {
                let fw = (f * 0.85).max(0.003);
                let t = ((fw - ry) / (2.0 * fw)).clamp(0.0, 1.0);
                t * t * (3.0 - 2.0 * t)
            }
        };
        if self.invert { 1.0 - raw } else { raw }
    }
}

#[derive(Clone, PartialEq)]
pub struct ImageAdjustments {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub vibrance: f32,
    pub exposure: f32,
    pub temperature: f32,
    pub tint: f32,
    pub highlights: f32,
    pub shadows: f32,
    pub whites: f32,
    pub blacks: f32,
    pub light_balance: f32,
    pub clarity: f32,
    pub texture: f32,
    pub denoise: f32,
    pub sharpness: f32,
    pub dlog_m_recovery: bool,
    pub lut_path: Option<PathBuf>,
    pub lut_intensity: f32,
    pub hsl: [HslBand; 8],
    pub curves: ColorCurves,
    pub wheels: ColorWheels,
    pub mask: ImageMask,
}

impl Default for ImageAdjustments {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            vibrance: 0.0,
            exposure: 0.0,
            temperature: 0.0,
            tint: 0.0,
            highlights: 0.0,
            shadows: 0.0,
            whites: 0.0,
            blacks: 0.0,
            light_balance: 0.0,
            clarity: 0.0,
            texture: 0.0,
            denoise: 0.0,
            sharpness: 0.0,
            dlog_m_recovery: false,
            lut_path: None,
            lut_intensity: 1.0,
            hsl: [HslBand::default(); 8],
            curves: ColorCurves::default(),
            wheels: ColorWheels::default(),
            mask: ImageMask::default(),
        }
    }
}

impl ImageAdjustments {
    pub fn basic_is_identity(&self) -> bool {
        self.brightness.abs() < 1e-4
            && self.contrast.abs() < 1e-4
            && self.saturation.abs() < 1e-4
            && self.vibrance.abs() < 1e-4
            && self.exposure.abs() < 1e-4
            && self.temperature.abs() < 1e-4
            && self.tint.abs() < 1e-4
            && self.highlights.abs() < 1e-4
            && self.shadows.abs() < 1e-4
            && self.whites.abs() < 1e-4
            && self.blacks.abs() < 1e-4
            && self.light_balance.abs() < 1e-4
            && self.clarity.abs() < 1e-4
            && self.texture.abs() < 1e-4
            && self.denoise.abs() < 1e-4
            && self.sharpness.abs() < 1e-4
    }

    pub fn lut_is_identity(&self) -> bool {
        !self.dlog_m_recovery && (self.lut_path.is_none() || self.lut_intensity.abs() < 1e-4)
    }

    pub fn hsl_is_identity(&self) -> bool {
        self.hsl.iter().all(|b| b.is_identity())
    }

    pub fn color_grading_is_identity(&self) -> bool {
        self.basic_is_identity()
            && self.lut_is_identity()
            && self.hsl_is_identity()
            && self.curves.is_identity()
            && self.wheels.is_identity()
    }

    pub fn is_identity(&self) -> bool {
        self.color_grading_is_identity() && !self.mask.is_active()
    }

    pub fn clamped(&self) -> Self {
        Self {
            brightness: self.brightness.clamp(-1.0, 1.0),
            contrast: self.contrast.clamp(-1.0, 1.0),
            saturation: self.saturation.clamp(-1.0, 1.0),
            vibrance: self.vibrance.clamp(-1.0, 1.0),
            exposure: self.exposure.clamp(-2.0, 2.0),
            temperature: self.temperature.clamp(-1.0, 1.0),
            tint: self.tint.clamp(-1.0, 1.0),
            highlights: self.highlights.clamp(-1.0, 1.0),
            shadows: self.shadows.clamp(-1.0, 1.0),
            whites: self.whites.clamp(-1.0, 1.0),
            blacks: self.blacks.clamp(-1.0, 1.0),
            light_balance: self.light_balance.clamp(0.0, 1.0),
            clarity: self.clarity.clamp(-1.0, 1.0),
            texture: self.texture.clamp(-1.0, 1.0),
            denoise: self.denoise.clamp(0.0, 1.0),
            sharpness: self.sharpness.clamp(0.0, 1.0),
            dlog_m_recovery: self.dlog_m_recovery,
            lut_path: self.lut_path.clone(),
            lut_intensity: self.lut_intensity.clamp(0.0, 1.0),
            hsl: self.hsl.map(HslBand::clamped),
            curves: self.curves.clamped(),
            wheels: self.wheels.clamped(),
            mask: self.mask.clamped(),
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

    pub fn is_audio_only(&self) -> bool {
        is_audio_path(&self.path)
    }

    pub fn is_opaque_fullscreen(&self) -> bool {
        self.edits.opacity >= 0.995
            && self.edits.scale >= 0.995
            && !self.edits.image.mask.is_opacity_cut()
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
        self.out_time = (self.in_time + (clamped_end - self.timeline_start))
            .clamp(self.in_time + MIN_CLIP_DURATION, self.source_duration);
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

impl TimelineTrack {
    pub fn is_audio_track(&self) -> bool {
        self.name.starts_with('A')
    }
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
    /// Bottom base track (`V1`) is always the magnetic main storyline track:
    /// clips stay tightly packed starting at `0.0` with no gaps.
    pub const MAIN_TRACK: usize = 0;

    pub fn is_main_track(track_idx: usize) -> bool {
        track_idx == Self::MAIN_TRACK
    }

    pub fn from_parts(mut tracks: Vec<TimelineTrack>, next_id: u64) -> Self {
        if !tracks.iter().any(|t| !t.is_audio_track()) {
            tracks.insert(
                0,
                TimelineTrack {
                    name: "V1".to_owned(),
                    hidden: false,
                    muted: false,
                    clips: Vec::new(),
                },
            );
        }
        if !tracks.iter().any(TimelineTrack::is_audio_track) {
            tracks.push(TimelineTrack {
                name: "A1".to_owned(),
                hidden: true,
                muted: false,
                clips: Vec::new(),
            });
        }
        let mut video_tracks: Vec<TimelineTrack> = tracks
            .iter()
            .filter(|t| !t.is_audio_track())
            .cloned()
            .collect();
        let mut audio_tracks: Vec<TimelineTrack> = tracks
            .into_iter()
            .filter(TimelineTrack::is_audio_track)
            .collect();

        // Migrate any legacy audio-only clips from video tracks into A1
        for vt in &mut video_tracks {
            let mut i = 0;
            while i < vt.clips.len() {
                if vt.clips[i].is_audio_only() {
                    let clip = vt.clips.remove(i);
                    audio_tracks[0].clips.push(clip);
                } else {
                    i += 1;
                }
            }
        }

        let mut ordered = Vec::with_capacity(video_tracks.len() + audio_tracks.len());
        ordered.extend(video_tracks);
        ordered.extend(audio_tracks);

        let mut proj = Self {
            tracks: ordered,
            next_id: next_id.max(1),
        };
        proj.renumber_tracks();
        if let Some(main) = proj.tracks.get_mut(Self::MAIN_TRACK) {
            main.clips
                .sort_by(|a, b| a.timeline_start.total_cmp(&b.timeline_start));
        }
        proj.compact_main_track();
        proj
    }

    pub fn renumber_tracks(&mut self) {
        let mut v_num = 1_usize;
        let mut a_num = 1_usize;
        for tr in &mut self.tracks {
            if tr.is_audio_track() {
                tr.name = format!("A{a_num}");
                tr.hidden = true;
                a_num += 1;
            } else {
                tr.name = format!("V{v_num}");
                v_num += 1;
            }
        }
    }

    pub fn video_track_count(&self) -> usize {
        self.tracks.iter().filter(|t| !t.is_audio_track()).count()
    }

    pub fn audio_track_count(&self) -> usize {
        self.tracks.iter().filter(|t| t.is_audio_track()).count()
    }

    pub fn first_audio_track(&self) -> Option<usize> {
        self.tracks.iter().position(TimelineTrack::is_audio_track)
    }

    pub fn ensure_audio_track(&mut self) -> usize {
        if let Some(idx) = self.first_audio_track() {
            idx
        } else {
            self.add_audio_track()
        }
    }

    pub fn track_accepts_path(&self, track_idx: usize, path: &Path) -> bool {
        self.tracks
            .get(track_idx)
            .is_some_and(|tr| tr.is_audio_track() == is_audio_path(path))
    }

    /// Packs every clip on the main track (`V1`) contiguously from `0.0` with zero gaps.
    /// Does not modify overlay tracks (`V2+`).
    pub fn compact_main_track(&mut self) {
        let Some(track) = self.tracks.get_mut(Self::MAIN_TRACK) else {
            return;
        };
        let mut cursor = 0.0_f64;
        for clip in &mut track.clips {
            clip.timeline_start = cursor;
            cursor = clip.timeline_end();
        }
    }

    /// Computes the sequential insertion slot on the magnetic main track for `target_time`,
    /// optionally ignoring `exclude_clip_id` (the clip currently being moved).
    pub fn main_track_insert_index(&self, target_time: f64, exclude_clip_id: Option<u64>) -> usize {
        let Some(track) = self.tracks.get(Self::MAIN_TRACK) else {
            return 0;
        };
        let mut idx = 0;
        for clip in &track.clips {
            if Some(clip.id) == exclude_clip_id {
                continue;
            }
            let mid = clip.timeline_start + clip.duration() * 0.5;
            if target_time < mid {
                break;
            }
            idx += 1;
        }
        idx
    }

    /// Returns the snapped timeline timestamp where a clip dropped at `target_time` will land on the main track.
    pub fn main_track_slot_time(&self, target_time: f64, exclude_clip_id: Option<u64>) -> f64 {
        let Some(track) = self.tracks.get(Self::MAIN_TRACK) else {
            return 0.0;
        };
        let mut cursor = 0.0_f64;
        for clip in &track.clips {
            if Some(clip.id) == exclude_clip_id {
                continue;
            }
            let mid = clip.timeline_start + clip.duration() * 0.5;
            if target_time < mid {
                break;
            }
            cursor += clip.duration();
        }
        cursor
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
                TimelineTrack {
                    name: "A1".to_owned(),
                    hidden: true,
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
        let insert_at = self.video_track_count();
        let num = insert_at + 1;
        self.tracks.insert(
            insert_at,
            TimelineTrack {
                name: format!("V{num}"),
                hidden: false,
                muted: false,
                clips: Vec::new(),
            },
        );
        self.renumber_tracks();
        insert_at
    }

    pub fn add_audio_track(&mut self) -> usize {
        let num = self.audio_track_count() + 1;
        self.tracks.push(TimelineTrack {
            name: format!("A{num}"),
            hidden: true,
            muted: false,
            clips: Vec::new(),
        });
        self.renumber_tracks();
        self.tracks.len() - 1
    }

    #[cfg(test)]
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
        self.renumber_tracks();
        0
    }

    pub fn remove_empty_track(&mut self, track_idx: usize) -> bool {
        if Self::is_main_track(track_idx)
            || self.tracks.len() <= 1
            || track_idx >= self.tracks.len()
        {
            return false;
        }
        if self.tracks[track_idx].is_audio_track() && self.audio_track_count() <= 1 {
            return false;
        }
        if !self.tracks[track_idx].clips.is_empty() {
            return false;
        }
        self.tracks.remove(track_idx);
        self.renumber_tracks();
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
        if track_idx >= self.tracks.len() || !self.track_accepts_path(track_idx, &path) {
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
        if Self::is_main_track(track_idx) {
            let insert_at = match desired_start {
                Some(t) => self.main_track_insert_index(t.max(0.0), None),
                None => self.tracks[track_idx].clips.len(),
            };
            self.tracks[track_idx].clips.insert(insert_at, clip);
            self.compact_main_track();
        } else {
            self.tracks[track_idx].clips.push(clip);
            self.resolve_track_overlaps(track_idx, id);
        }
        Some(id)
    }

    fn track_has_overlap(&self, track_idx: usize, start: f64, end: f64) -> bool {
        self.tracks.get(track_idx).is_some_and(|tr| {
            tr.clips
                .iter()
                .any(|c| c.timeline_start < end - 1e-4 && c.timeline_end() > start + 1e-4)
        })
    }

    /// Smart non-destructive paste at `target_time`:
    /// - Video clips: if `V1` is free at `target_time` or `target_time` is within `0.15 s` of an
    ///   existing cut on `V1`, inserts cleanly on `V1` at that cut; otherwise places on the lowest
    ///   non-overlapping upper video track (`V2`, `V3`, …), creating one if needed.
    /// - Audio clips: places on the first non-overlapping audio track (`A1`, `A2`, …), creating a
    ///   new audio track below if all existing audio tracks overlap `target_time`.
    pub fn paste_clips_at(&mut self, templates: &[TimelineClip], target_time: f64) -> Vec<u64> {
        if templates.is_empty() {
            return Vec::new();
        }
        let base_t = target_time.max(0.0);
        let min_start = templates
            .iter()
            .map(|c| c.timeline_start)
            .fold(f64::INFINITY, f64::min);
        let min_start = if min_start.is_finite() { min_start } else { 0.0 };

        let mut pasted_ids = Vec::with_capacity(templates.len());
        for tpl in templates {
            let offset = (tpl.timeline_start - min_start).max(0.0);
            let want_start = (base_t + offset).max(0.0);
            let dur = tpl.duration().max(MIN_CLIP_DURATION);
            let want_end = want_start + dur;
            let new_id = self.alloc_id();

            let mut clip = tpl.clone();
            clip.id = new_id;
            clip.timeline_start = want_start;

            if clip.is_audio_only() {
                let v_count = self.video_track_count();
                let free_audio = (v_count..self.tracks.len())
                    .find(|&ti| !self.track_has_overlap(ti, want_start, want_end));
                let dst_track = free_audio.unwrap_or_else(|| self.add_audio_track());
                self.tracks[dst_track].clips.push(clip);
                self.resolve_track_overlaps(dst_track, new_id);
            } else {
                let v1_end = self
                    .tracks
                    .get(Self::MAIN_TRACK)
                    .map_or(0.0, |tr| {
                        tr.clips
                            .iter()
                            .map(TimelineClip::timeline_end)
                            .fold(0.0_f64, f64::max)
                    });
                let near_v1_cut = self.tracks.get(Self::MAIN_TRACK).is_some_and(|tr| {
                    tr.clips.is_empty()
                        || want_start >= v1_end - 1e-4
                        || (want_start - 0.0).abs() <= 0.15
                        || tr.clips.iter().any(|c| {
                            (c.timeline_start - want_start).abs() <= 0.15
                                || (c.timeline_end() - want_start).abs() <= 0.15
                        })
                });
                if near_v1_cut {
                    let insert_at = if want_start >= v1_end - 1e-4 {
                        self.tracks[Self::MAIN_TRACK].clips.len()
                    } else {
                        self.main_track_insert_index(want_start, None)
                    };
                    self.tracks[Self::MAIN_TRACK].clips.insert(insert_at, clip);
                    self.compact_main_track();
                } else {
                    let v_count = self.video_track_count();
                    let free_upper = (1..v_count)
                        .find(|&ti| !self.track_has_overlap(ti, want_start, want_end));
                    let dst_track = free_upper.unwrap_or_else(|| self.add_track());
                    self.tracks[dst_track].clips.push(clip);
                    self.resolve_track_overlaps(dst_track, new_id);
                }
            }
            pasted_ids.push(new_id);
        }
        pasted_ids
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
        let Some((src_track, src_idx, clip_ref)) = self.find_clip(clip_id) else {
            return false;
        };
        if target_track >= self.tracks.len() || !self.track_accepts_path(target_track, &clip_ref.path) {
            return false;
        }
        let target_t = new_start.max(0.0);
        let main_insert_at = if Self::is_main_track(target_track) {
            Some(self.main_track_insert_index(target_t, Some(clip_id)))
        } else {
            None
        };
        let mut clip = self.tracks[src_track].clips.remove(src_idx);
        clip.timeline_start = target_t;
        if let Some(pos) = main_insert_at {
            let pos = pos.min(self.tracks[target_track].clips.len());
            self.tracks[target_track].clips.insert(pos, clip);
            self.compact_main_track();
        } else {
            if Self::is_main_track(src_track) {
                self.compact_main_track();
            }
            self.tracks[target_track].clips.push(clip);
            self.resolve_track_overlaps(target_track, clip_id);
        }
        true
    }

    /// Moves a group of clips together preserving their relative timing and track offsets.
    /// `items` is the initial snapshot `(clip_id, orig_track, orig_start)` for each selected clip.
    pub fn move_clip_group(
        &mut self,
        items: &[(u64, usize, f64)],
        delta_sec: f64,
        track_delta: isize,
    ) -> bool {
        if items.is_empty() || self.tracks.is_empty() {
            return false;
        }
        let max_track = self.tracks.len().saturating_sub(1) as isize;
        let min_orig_t = items
            .iter()
            .map(|(_, _, t)| *t)
            .fold(f64::INFINITY, f64::min);
        let safe_dt = if min_orig_t.is_finite() {
            delta_sec.max(-min_orig_t)
        } else {
            delta_sec
        };

        let v_count = self.video_track_count();
        let a_count = self.audio_track_count();
        let min_track_shift = items
            .iter()
            .map(|(cid, tr, _)| {
                let is_aud = self.find_clip(*cid).is_some_and(|(_, _, c)| c.is_audio_only());
                let lo = if is_aud && a_count > 0 { v_count as isize } else { 0 };
                lo - (*tr as isize)
            })
            .max()
            .unwrap_or(0);
        let max_track_shift = items
            .iter()
            .map(|(cid, tr, _)| {
                let is_aud = self.find_clip(*cid).is_some_and(|(_, _, c)| c.is_audio_only());
                let hi = if !is_aud && v_count > 0 {
                    (v_count - 1) as isize
                } else {
                    max_track
                };
                hi - (*tr as isize)
            })
            .min()
            .unwrap_or(0);
        let safe_track_delta = if min_track_shift <= max_track_shift {
            track_delta.clamp(min_track_shift, max_track_shift)
        } else {
            0
        };

        let group_ids: std::collections::HashSet<u64> =
            items.iter().map(|(id, _, _)| *id).collect();
        let mut extracted: Vec<(usize, f64, TimelineClip)> = Vec::with_capacity(items.len());
        let mut touched_main = false;

        for &(clip_id, orig_track, orig_start) in items {
            if let Some((cur_track, cur_idx, _)) = self.find_clip(clip_id) {
                if Self::is_main_track(cur_track) {
                    touched_main = true;
                }
                let mut clip = self.tracks[cur_track].clips.remove(cur_idx);
                let dst_track =
                    ((orig_track as isize + safe_track_delta).clamp(0, max_track)) as usize;
                if Self::is_main_track(dst_track) {
                    touched_main = true;
                }
                let dst_start = (orig_start + safe_dt).max(0.0);
                clip.timeline_start = dst_start;
                extracted.push((dst_track, dst_start, clip));
            }
        }
        if extracted.is_empty() {
            return false;
        }

        // Insert in ascending target time order so relative order is preserved
        extracted.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut touched_overlay_tracks: Vec<usize> = Vec::new();
        for (dst_track, _, clip) in extracted {
            self.tracks[dst_track].clips.push(clip);
            if !Self::is_main_track(dst_track) && !touched_overlay_tracks.contains(&dst_track) {
                touched_overlay_tracks.push(dst_track);
            }
        }

        if touched_main {
            self.tracks[Self::MAIN_TRACK]
                .clips
                .sort_by(|a, b| a.timeline_start.total_cmp(&b.timeline_start));
            self.compact_main_track();
        }

        for ti in touched_overlay_tracks {
            let clips = &mut self.tracks[ti].clips;
            clips.sort_by(|a, b| {
                a.timeline_start
                    .total_cmp(&b.timeline_start)
                    .then_with(|| group_ids.contains(&b.id).cmp(&group_ids.contains(&a.id)))
            });
            for i in 1..clips.len() {
                let prev_end = clips[i - 1].timeline_end();
                if clips[i].timeline_start < prev_end {
                    clips[i].timeline_start = prev_end;
                }
            }
        }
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
        if Self::is_main_track(ti) {
            self.compact_main_track();
        }
        Some(new_id)
    }

    pub fn trim_clip_left(&mut self, clip_id: u64, new_timeline_start: f64) -> Option<usize> {
        let (ti, _, clip) = self.find_clip_mut(clip_id)?;
        clip.trim_left_to(new_timeline_start);
        if Self::is_main_track(ti) {
            self.compact_main_track();
        }
        Some(ti)
    }

    pub fn trim_clip_right(&mut self, clip_id: u64, new_timeline_end: f64) -> Option<usize> {
        let (ti, _, clip) = self.find_clip_mut(clip_id)?;
        clip.trim_right_to(new_timeline_end);
        if Self::is_main_track(ti) {
            self.compact_main_track();
        } else {
            self.resolve_track_overlaps(ti, clip_id);
        }
        Some(ti)
    }

    pub fn reset_clip_trim(&mut self, clip_id: u64) -> bool {
        let Some((ti, _, clip)) = self.find_clip_mut(clip_id) else {
            return false;
        };
        clip.in_time = 0.0;
        clip.out_time = clip.source_duration;
        if Self::is_main_track(ti) {
            self.compact_main_track();
        } else {
            self.resolve_track_overlaps(ti, clip_id);
        }
        true
    }

    pub fn remove_clip(&mut self, clip_id: u64) -> bool {
        for (ti, track) in self.tracks.iter_mut().enumerate() {
            if let Some(pos) = track.clips.iter().position(|c| c.id == clip_id) {
                track.clips.remove(pos);
                if Self::is_main_track(ti) {
                    self.compact_main_track();
                }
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

    /// Bottom-to-top visible video clips overlapping timestamp `t`, starting at the highest opaque fullscreen layer.
    pub fn visible_clips_at(&self, t: f64) -> Vec<(usize, &TimelineClip)> {
        let mut stack = Vec::new();
        for (ti, track) in self.tracks.iter().enumerate() {
            if track.hidden {
                continue;
            }
            if let Some(clip) = track
                .clips
                .iter()
                .find(|c| !c.is_audio_only() && c.contains_time(t))
            {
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

    /// Topmost visible video track wins at any timestamp `t`.
    pub fn active_clip_at(&self, t: f64) -> Option<(usize, &TimelineClip)> {
        for (ti, track) in self.tracks.iter().enumerate().rev() {
            if track.hidden {
                continue;
            }
            if let Some(clip) = track
                .clips
                .iter()
                .find(|c| !c.is_audio_only() && c.contains_time(t))
            {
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
            if track.hidden && !track.is_audio_track() {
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

    /// Collects all magnetic snap target timestamps (start & end edges of every clip across ALL
    /// tracks, plus `0.0` and an optional playhead position), excluding `exclude_clip_id`.
    pub fn snap_targets(
        &self,
        exclude_clip_id: Option<u64>,
        include_playhead: Option<f64>,
    ) -> Vec<f64> {
        match exclude_clip_id {
            Some(id) => self.snap_targets_excluding(&[id], include_playhead),
            None => self.snap_targets_excluding(&[], include_playhead),
        }
    }

    pub fn snap_targets_excluding(
        &self,
        exclude_clip_ids: &[u64],
        include_playhead: Option<f64>,
    ) -> Vec<f64> {
        let total_clips: usize = self.tracks.iter().map(|t| t.clips.len()).sum();
        let mut pts = Vec::with_capacity(total_clips * 2 + 2);
        pts.push(0.0);
        if let Some(ph) = include_playhead {
            if ph.is_finite() && ph >= 0.0 {
                pts.push(ph);
            }
        }
        for track in &self.tracks {
            for clip in &track.clips {
                if exclude_clip_ids.contains(&clip.id) {
                    continue;
                }
                pts.push(clip.timeline_start);
                pts.push(clip.timeline_end());
            }
        }
        pts
    }
}

/// Snaps a single timestamp (e.g. playhead or trim edge) to the nearest target within `threshold_sec`.
pub fn snap_single_time(raw_t: f64, targets: &[f64], threshold_sec: f64) -> (f64, Option<f64>) {
    if threshold_sec <= 0.0 || targets.is_empty() {
        return (raw_t, None);
    }
    let mut best: Option<(f64, f64)> = None;
    for &target in targets {
        let d = (raw_t - target).abs();
        if d <= threshold_sec && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, target));
        }
    }
    match best {
        Some((_, target)) => (target, Some(target)),
        None => (raw_t, None),
    }
}

/// Snaps a clip interval `[raw_start, raw_start + duration]` by testing BOTH its left edge and
/// right edge against `targets`, returning `(snapped_start, Some(matched_guide_time))`.
pub fn snap_clip_range(
    raw_start: f64,
    duration: f64,
    targets: &[f64],
    threshold_sec: f64,
) -> (f64, Option<f64>) {
    if threshold_sec <= 0.0 || targets.is_empty() {
        return (raw_start.max(0.0), None);
    }
    let raw_start = raw_start.max(0.0);
    let raw_end = raw_start + duration;
    let mut best: Option<(f64, f64, f64)> = None; // (dist, new_start, guide_t)
    for &target in targets {
        let d_left = (raw_start - target).abs();
        if d_left <= threshold_sec && best.is_none_or(|(bd, _, _)| d_left < bd) {
            best = Some((d_left, target.max(0.0), target));
        }
        let candidate_start = target - duration;
        if candidate_start >= -1e-4 {
            let d_right = (raw_end - target).abs();
            if d_right <= threshold_sec && best.is_none_or(|(bd, _, _)| d_right < bd) {
                best = Some((d_right, candidate_start.max(0.0), target));
            }
        }
    }
    match best {
        Some((_, snapped_start, guide_t)) => (snapped_start, Some(guide_t)),
        None => (raw_start, None),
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

        // Insert track at bottom & move c2 there -> shifts V1/V2 up; track 0 is magnetic so c2 snaps to 0..5s
        let bottom_idx = tl.insert_bottom_track();
        assert_eq!(bottom_idx, 0);
        assert_eq!(tl.video_track_count(), 3);
        assert_eq!(tl.tracks[0].name, "V1");
        assert_eq!(tl.tracks[2].name, "V3");
        assert!(tl.move_clip(c2, bottom_idx, 5.0));
        assert!((tl.find_clip(c2).unwrap().2.timeline_start - 0.0).abs() < 1e-5);
        // Now c1_right (track 1 = V2, 3..8s) overrides c2 (track 0 = V1, 0..5s) during 3..5s
        let segs_after = tl.segments();
        assert_eq!(segs_after[1].clip.as_ref().unwrap().1.id, c1_right);
        assert!((segs_after[1].end - 8.0).abs() < 1e-5);

        // When top layer has scale < 1.0 or opacity < 1.0, both V1 and V2 stay in the visible stack
        assert_eq!(tl.visible_clips_at(4.0).len(), 1);
        tl.find_clip_mut(c1_right).unwrap().2.edits.scale = 0.35;
        let stack = tl.visible_clips_at(4.0);
        assert_eq!(stack.len(), 2);
        assert_eq!(stack[0].1.id, c2);
        assert_eq!(stack[1].1.id, c1_right);

        // Both overlapping unmuted tracks stay audible simultaneously (even if top track is opaque/hidden)
        tl.find_clip_mut(c1_right).unwrap().2.edits.scale = 1.0;
        let audible = tl.audible_clips_at(4.0);
        assert_eq!(audible.len(), 2);
        assert_eq!(audible[0].1.id, c2);
        assert_eq!(audible[1].1.id, c1_right);

        // Muting track 1 silences c1_right while keeping track 0 (c2) audible
        tl.tracks[1].muted = true;
        let audible_after_mute = tl.audible_clips_at(4.0);
        assert_eq!(audible_after_mute.len(), 1);
        assert_eq!(audible_after_mute[0].1.id, c2);
    }

    #[test]
    fn magnetic_snap_aligns_playhead_and_clip_edges_across_tracks() {
        let mut tl = TimelineProject::new();
        // V1: clip1 [0..5], clip2 [5..12]
        let _c1 = tl
            .add_clip(0, PathBuf::from("a.osv"), 5.0, 150, 30.0, Some(0.0))
            .unwrap();
        let _c2 = tl
            .add_clip(0, PathBuf::from("b.osv"), 7.0, 210, 30.0, Some(5.0))
            .unwrap();
        // V2: clip3 [3..6]
        let c3 = tl
            .add_clip(1, PathBuf::from("c.osv"), 3.0, 90, 30.0, Some(3.0))
            .unwrap();

        // Playhead snaps to edges across V1 and V2
        let ph_targets = tl.snap_targets(None, None);
        let (snapped_ph, guide) = snap_single_time(5.12, &ph_targets, 0.25);
        assert!((snapped_ph - 5.0).abs() < 1e-6);
        assert_eq!(guide, Some(5.0));
        let (snapped_v2, guide_v2) = snap_single_time(5.88, &ph_targets, 0.25);
        assert!((snapped_v2 - 6.0).abs() < 1e-6);
        assert_eq!(guide_v2, Some(6.0));
        let (unsnapped, guide_none) = snap_single_time(8.5, &ph_targets, 0.25);
        assert!((unsnapped - 8.5).abs() < 1e-6);
        assert_eq!(guide_none, None);

        // Moving c3 (dur=3s, excluded from targets) on V2:
        // Left edge near 5.0 -> snaps start to 5.0 (aligned with V1 clip1/clip2 boundary)
        let move_targets = tl.snap_targets(Some(c3), Some(9.5));
        let (start_l, guide_l) = snap_clip_range(4.85, 3.0, &move_targets, 0.25);
        assert!((start_l - 5.0).abs() < 1e-6);
        assert_eq!(guide_l, Some(5.0));

        // Right edge near 12.0 (raw_start = 9.10 -> end = 12.10) -> snaps end flush to V1 clip2 end (12.0), so start = 9.0!
        let (start_r, guide_r) = snap_clip_range(9.10, 3.0, &move_targets, 0.25);
        assert!((start_r - 9.0).abs() < 1e-6);
        assert_eq!(guide_r, Some(12.0));

        // Left edge near playhead 9.5 -> snaps to playhead
        let (start_ph, guide_ph) = snap_clip_range(9.62, 3.0, &move_targets, 0.25);
        assert!((start_ph - 9.5).abs() < 1e-6);
        assert_eq!(guide_ph, Some(9.5));
    }

    #[test]
    fn magnetic_main_track_keeps_clips_glued_while_overlay_tracks_allow_gaps() {
        let mut tl = TimelineProject::new();
        // Dropping on V1 (main track) with a large gap still snaps tightly to 0.0 and end-to-end
        let a = tl
            .add_clip(0, PathBuf::from("a.osv"), 4.0, 120, 30.0, Some(12.0))
            .unwrap();
        let b = tl
            .add_clip(0, PathBuf::from("b.osv"), 6.0, 180, 30.0, Some(20.0))
            .unwrap();
        let c = tl
            .add_clip(0, PathBuf::from("c.osv"), 5.0, 150, 30.0, Some(40.0))
            .unwrap();
        assert!((tl.find_clip(a).unwrap().2.timeline_start - 0.0).abs() < 1e-5);
        assert!((tl.find_clip(b).unwrap().2.timeline_start - 4.0).abs() < 1e-5);
        assert!((tl.find_clip(c).unwrap().2.timeline_start - 10.0).abs() < 1e-5);

        // Trimming start of B (like Q at 6.0s) snaps B flush against A (4.0s) and pulls C left (8.0s)
        tl.trim_clip_left(b, 6.0);
        assert!((tl.find_clip(b).unwrap().2.timeline_start - 4.0).abs() < 1e-5);
        assert!((tl.find_clip(b).unwrap().2.duration() - 4.0).abs() < 1e-5);
        assert!((tl.find_clip(c).unwrap().2.timeline_start - 8.0).abs() < 1e-5);

        // Trimming end of B (like W at 6.5s) pulls C left immediately to 6.5s
        tl.trim_clip_right(b, 6.5);
        assert!((tl.find_clip(b).unwrap().2.duration() - 2.5).abs() < 1e-5);
        assert!((tl.find_clip(c).unwrap().2.timeline_start - 6.5).abs() < 1e-5);

        // Reordering A past C keeps all clips contiguous from 0.0
        assert!(tl.move_clip(a, 0, 15.0));
        assert!((tl.find_clip(b).unwrap().2.timeline_start - 0.0).abs() < 1e-5);
        assert!((tl.find_clip(c).unwrap().2.timeline_start - 2.5).abs() < 1e-5);
        assert!((tl.find_clip(a).unwrap().2.timeline_start - 7.5).abs() < 1e-5);

        // Deleting middle clip C closes the gap immediately
        assert!(tl.remove_clip(c));
        assert!((tl.find_clip(b).unwrap().2.timeline_start - 0.0).abs() < 1e-5);
        assert!((tl.find_clip(a).unwrap().2.timeline_start - 2.5).abs() < 1e-5);

        // Overlay track V2 allows free placement and preserves gaps when trimming or deleting
        let o1 = tl
            .add_clip(1, PathBuf::from("ov1.osv"), 3.0, 90, 30.0, Some(2.0))
            .unwrap();
        let o2 = tl
            .add_clip(1, PathBuf::from("ov2.osv"), 4.0, 120, 30.0, Some(9.0))
            .unwrap();
        assert!((tl.find_clip(o1).unwrap().2.timeline_start - 2.0).abs() < 1e-5);
        assert!((tl.find_clip(o2).unwrap().2.timeline_start - 9.0).abs() < 1e-5);
        tl.trim_clip_left(o2, 11.0);
        assert!((tl.find_clip(o2).unwrap().2.timeline_start - 11.0).abs() < 1e-5);
        assert!(tl.remove_clip(o1));
        assert!((tl.find_clip(o2).unwrap().2.timeline_start - 11.0).abs() < 1e-5);

        // Moving a clip from V1 up to V2 closes V1's gap while placing freely on V2
        assert!(tl.move_clip(b, 1, 3.5));
        assert!((tl.find_clip(a).unwrap().2.timeline_start - 0.0).abs() < 1e-5);
        assert!((tl.find_clip(b).unwrap().2.timeline_start - 3.5).abs() < 1e-5);

        // Main track V1 cannot be deleted even when empty
        assert!(tl.remove_clip(a));
        assert!(!tl.remove_empty_track(0));
    }

    #[test]
    fn audio_only_clips_never_hide_video_and_remain_audible() {
        assert!(is_audio_path(Path::new("bgm.mp3")));
        assert!(is_audio_path(Path::new("SFX.WAV")));
        assert!(!is_audio_path(Path::new("clip.OSV")));

        let mut tl = TimelineProject::new();
        let a1 = tl.first_audio_track().unwrap();
        let vid = tl
            .add_clip(0, PathBuf::from("video.osv"), 5.0, 150, 30.0, Some(0.0))
            .unwrap();
        // Audio is strictly rejected from video tracks (V1/V2) and video is rejected from audio tracks (A1)
        assert!(tl
            .add_clip(0, PathBuf::from("music.mp3"), 8.0, 240, 30.0, Some(1.0))
            .is_none());
        assert!(tl
            .add_clip(1, PathBuf::from("music.mp3"), 8.0, 240, 30.0, Some(1.0))
            .is_none());
        assert!(tl
            .add_clip(a1, PathBuf::from("video2.osv"), 5.0, 150, 30.0, Some(0.0))
            .is_none());

        let aud = tl
            .add_clip(a1, PathBuf::from("music.mp3"), 8.0, 240, 30.0, Some(1.0))
            .unwrap();
        assert!(!tl.move_clip(aud, 0, 0.0));
        assert!(!tl.move_clip(vid, a1, 0.0));

        assert!(!tl.find_clip(vid).unwrap().2.is_audio_only());
        assert!(tl.find_clip(aud).unwrap().2.is_audio_only());

        // At t=2.0 both video (V1) and audio (A1) overlap: video stays visible & active, both are audible
        let vis = tl.visible_clips_at(2.0);
        assert_eq!(vis.len(), 1);
        assert_eq!(vis[0].1.id, vid);
        assert_eq!(tl.active_clip_at(2.0).unwrap().1.id, vid);
        assert_eq!(tl.audible_clips_at(2.0).len(), 2);

        // At t=7.0 only audio exists: no video is active, audio is audible, total duration is 9.0 s
        assert!(tl.visible_clips_at(7.0).is_empty());
        assert!(tl.active_clip_at(7.0).is_none());
        assert_eq!(tl.audible_clips_at(7.0).len(), 1);
        assert!((tl.total_duration() - 9.0).abs() < 1e-5);
    }

    #[test]
    fn paste_clips_places_video_on_cut_or_upper_track_and_audio_on_new_audio_track() {
        let mut tl = TimelineProject::new();
        let v1_clip_id = tl
            .add_clip(0, PathBuf::from("clip.osv"), 6.0, 180, 30.0, Some(0.0))
            .unwrap();
        let v1_clip = tl.find_clip(v1_clip_id).unwrap().2.clone();

        // Pasting video in the middle of an existing V1 clip (t=2.5s) lands on upper track V2 without corrupting V1
        let pasted_mid = tl.paste_clips_at(&[v1_clip.clone()], 2.5);
        assert_eq!(pasted_mid.len(), 1);
        let (ti_mid, _, c_mid) = tl.find_clip(pasted_mid[0]).unwrap();
        assert_eq!(ti_mid, 1); // V2
        assert!((c_mid.timeline_start - 2.5).abs() < 1e-4);

        // Pasting again at t=2.5s when V1 & V2 are both occupied creates V3
        let pasted_v3 = tl.paste_clips_at(&[v1_clip.clone()], 2.5);
        let (ti_v3, _, _) = tl.find_clip(pasted_v3[0]).unwrap();
        assert_eq!(ti_v3, 2); // V3
        assert_eq!(tl.video_track_count(), 3);

        // Pasting right at a V1 cut (t=6.0s) appends cleanly on V1
        let pasted_cut = tl.paste_clips_at(&[v1_clip], 6.0);
        let (ti_cut, _, _) = tl.find_clip(pasted_cut[0]).unwrap();
        assert_eq!(ti_cut, 0); // V1

        // Pasting audio overlapping A1 automatically creates a new audio track A2
        let a1 = tl.first_audio_track().unwrap();
        let a1_id = tl
            .add_clip(a1, PathBuf::from("bgm.mp3"), 5.0, 150, 30.0, Some(0.0))
            .unwrap();
        let a1_clip = tl.find_clip(a1_id).unwrap().2.clone();
        let pasted_a2 = tl.paste_clips_at(&[a1_clip], 1.5);
        let (ti_a2, _, c_a2) = tl.find_clip(pasted_a2[0]).unwrap();
        assert!(tl.tracks[ti_a2].is_audio_track());
        assert_eq!(tl.tracks[ti_a2].name, "A2");
        assert!((c_a2.timeline_start - 1.5).abs() < 1e-4);
    }
}
