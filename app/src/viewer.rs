use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Color32, CursorIcon, Key, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};

use crate::{
    audio::Audio,
    backend::{
        BackendEngine, ComputeBackend, composite_layer_over,
        overlay_dimensions,
    },
    discover::{
        DiscoveredOsv, OsvPreview, collect_osv_in_dir, extract_osv_preview, is_osv_file,
        scan_default_locations,
    },
    export::{
        AudioBitrate, AudioExportOptions, AudioFormat, AudioSampleRate, ExportBitDepth, ExportCodec, ExportFps,
        ExportMode, ExportResolution, TimelineExportOptions, VideoQuality, interpolate_camera,
    },
    motion::Rotation,
    osv::{Clip, Decoder, PreviewQuality, ScrubStrip, Source, VideoFrame},
    playback::Document,
    projection::{Camera, StitchOptions},
    timeline::{ClipEdits, ImageAdjustments, TimelineClip, TimelineProject},
    tracking::Tracker,
    waveform::AudioWaveform,
};

mod workspace;

const SHELL: Color32 = Color32::from_rgb(16, 18, 22);
const VIEWPORT: Color32 = Color32::from_rgb(9, 10, 13);
const EDGE: Color32 = Color32::from_rgb(44, 48, 57);
const INK: Color32 = Color32::from_rgb(242, 244, 248);
const MUTED: Color32 = Color32::from_rgb(144, 152, 166);
const SIGNAL: Color32 = Color32::from_rgb(255, 194, 48);
const ACCENT_BLUE: Color32 = Color32::from_rgb(76, 158, 255);
const ALERT: Color32 = Color32::from_rgb(255, 128, 114);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MediaKind {
    Video,
    Audio,
    Image,
}

impl MediaKind {
    pub(super) fn from_path(path: &Path) -> Self {
        if crate::timeline::is_audio_path(path) {
            return Self::Audio;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" => Self::Image,
            _ => Self::Video,
        }
    }
}

enum LoadedMedia {
    Video(Document),
    Audio {
        path: PathBuf,
        duration: f64,
        waveform: Option<crate::waveform::AudioWaveform>,
    },
}

#[derive(Clone)]
struct MediaItem {
    path: PathBuf,
    kind: MediaKind,
    poster: TextureHandle,
    poster_ready: bool,
    seconds: f64,
    frames: u32,
    fps: f64,
}

#[derive(Clone)]
struct DetectedCover {
    texture: Option<TextureHandle>,
    duration_secs: Option<f64>,
}

type ViewKey = (u64, Camera, Rotation, StitchOptions, [usize; 2], u64);

struct BgLayer {
    path: PathBuf,
    source: Source,
    quality: PreviewQuality,
    decoder: Option<Decoder>,
    decoder_next_frame: u32,
    frame: u32,
    clip: Option<Clip>,
    frame_token: u64,
    history: VecDeque<(u32, VideoFrame, u64)>,
}

impl BgLayer {
    fn open(path: PathBuf, cached_source: Option<Source>, quality: PreviewQuality) -> anyhow::Result<Self> {
        let source = match cached_source {
            Some(mut src) => {
                src.set_preview_quality(quality);
                src
            }
            None => Source::open_with_quality(&path, quality)?,
        };
        Ok(Self {
            path,
            source,
            quality,
            decoder: None,
            decoder_next_frame: 0,
            frame: 0,
            clip: None,
            frame_token: 0,
            history: VecDeque::with_capacity(6),
        })
    }

    fn sync_to(
        &mut self,
        target: u32,
        quality: PreviewQuality,
        ctx: &egui::Context,
    ) -> anyhow::Result<bool> {
        let clamped = target.min(self.source.timing.frames.saturating_sub(1));
        if self.quality != quality {
            self.decoder = None;
            self.clip = None;
            self.history.clear();
            self.quality = quality;
            self.source.set_preview_quality(quality);
        }
        if self.clip.is_some() && self.frame == clamped {
            return Ok(true);
        }
        if let Some((_, cached, tok)) = self.history.iter().find(|(idx, _, _)| *idx == clamped) {
            self.clip = Some(Clip {
                lenses: self.source.lenses,
                frame: cached.clone(),
            });
            self.frame = clamped;
            self.frame_token = *tok;
            return Ok(true);
        }

        let need_respawn = self.decoder.is_none()
            || clamped < self.decoder_next_frame
            || clamped > self.decoder_next_frame.saturating_add(24);
        if need_respawn {
            let wake_ctx = ctx.clone();
            let decoder = self.source.decoder(&self.path, clamped, move || {
                wake_ctx.request_repaint();
            })?;
            self.decoder = Some(decoder);
            self.decoder_next_frame = clamped;
        }

        while self.decoder_next_frame <= clamped {
            let img = if let Some(dec) = &self.decoder {
                dec.first()?
            } else {
                break;
            };
            let idx = self.decoder_next_frame;
            self.decoder_next_frame += 1;
            let tok = crate::playback::next_frame_token();
            if self.history.len() >= 6 {
                self.history.pop_front();
            }
            self.history.push_back((idx, img.clone(), tok));
            if idx == clamped {
                self.clip = Some(Clip {
                    lenses: self.source.lenses,
                    frame: img,
                });
                self.frame = idx;
                self.frame_token = tok;
                return Ok(true);
            }
        }
        Ok(self.clip.is_some())
    }

    /// Non-blocking frame drain used during 2x shuttle so background tracks never stall the UI thread.
    fn poll_to_nonblocking(&mut self, target: u32) {
        let clamped = target.min(self.source.timing.frames.saturating_sub(1));
        if self.frame >= clamped {
            return;
        }
        if let Some((_, cached, tok)) = self.history.iter().find(|(idx, _, _)| *idx == clamped) {
            self.clip = Some(Clip {
                lenses: self.source.lenses,
                frame: cached.clone(),
            });
            self.frame = clamped;
            self.frame_token = *tok;
            return;
        }
        let mut drained = 0_u32;
        while self.decoder_next_frame <= clamped && drained < 6 {
            let Some(dec) = &self.decoder else {
                break;
            };
            match dec.poll() {
                Ok(crate::osv::PollFrame::Ready(img)) => {
                    let idx = self.decoder_next_frame;
                    self.decoder_next_frame += 1;
                    let tok = crate::playback::next_frame_token();
                    if self.history.len() >= 6 {
                        self.history.pop_front();
                    }
                    self.history.push_back((idx, img.clone(), tok));
                    self.clip = Some(Clip {
                        lenses: self.source.lenses,
                        frame: img,
                    });
                    self.frame = idx;
                    self.frame_token = tok;
                    drained += 1;
                }
                _ => break,
            }
        }
    }
}

struct ExtraAudio {
    path: PathBuf,
    audio: Audio,
    base_src: f64,
    end_src: f64,
}

#[derive(Clone, PartialEq, Eq)]
struct PreloadKey {
    clip_id: u64,
    path_key: String,
    start_frame: u32,
    quality: PreviewQuality,
}

struct PreloadedDoc {
    key: PreloadKey,
    document: Document,
}

struct ScrubRequest {
    path: PathBuf,
    path_key: String,
    source: Source,
    frame: u32,
}

struct ScrubResult {
    path_key: String,
    frame: u32,
    lenses: [crate::projection::Lens; 2],
    video_frame: VideoFrame,
    token: u64,
}

/// Single-thread latest-wins background frame decoder for live playhead scrubbing.
/// Never spawns more than one FFmpeg process and never blocks the UI thread.
struct ScrubWorker {
    slot: Arc<(Mutex<(Option<ScrubRequest>, bool)>, Condvar)>,
    rx: Receiver<ScrubResult>,
    tx: Option<Sender<ScrubResult>>,
    started: bool,
}

impl ScrubWorker {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            slot: Arc::new((Mutex::new((None, false)), Condvar::new())),
            rx,
            tx: Some(tx),
            started: false,
        }
    }

    fn submit(&mut self, req: ScrubRequest, ctx: &egui::Context) {
        if !self.started {
            self.started = true;
            if let Some(tx) = self.tx.take() {
                let slot = self.slot.clone();
                let wake_ctx = ctx.clone();
                let _ = thread::Builder::new().name("scrub-worker".into()).spawn(move || {
                    let (lock, cvar) = &*slot;
                    loop {
                        let req = {
                            let mut guard = match lock.lock() {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                            while guard.0.is_none() && !guard.1 {
                                guard = match cvar.wait(guard) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            if guard.1 {
                                return;
                            }
                            guard.0.take()
                        };
                        let Some(req) = req else {
                            continue;
                        };
                        if let Ok((lenses, video_frame)) =
                            req.source.decode_scrub_frame(&req.path, req.frame)
                        {
                            let _ = tx.send(ScrubResult {
                                path_key: req.path_key,
                                frame: req.frame,
                                lenses,
                                video_frame,
                                token: crate::playback::next_frame_token(),
                            });
                            wake_ctx.request_repaint();
                        }
                    }
                });
            }
        }
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            guard.0 = Some(req);
            cvar.notify_one();
        }
    }

    fn poll_latest(&self) -> Option<ScrubResult> {
        let mut latest = None;
        while let Ok(res) = self.rx.try_recv() {
            latest = Some(res);
        }
        latest
    }
}

impl Drop for ScrubWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.slot;
        if let Ok(mut guard) = lock.lock() {
            guard.1 = true;
            guard.0 = None;
            cvar.notify_one();
        }
    }
}

fn f32_bits(v: f32) -> i32 {
    (v * 1000.0).round() as i32
}

fn hash_image_adj(adj: &ImageAdjustments, h: &mut impl Hasher) {
    f32_bits(adj.brightness).hash(h);
    f32_bits(adj.contrast).hash(h);
    f32_bits(adj.saturation).hash(h);
    f32_bits(adj.exposure).hash(h);
    f32_bits(adj.temperature).hash(h);
    f32_bits(adj.tint).hash(h);
    f32_bits(adj.highlights).hash(h);
    f32_bits(adj.shadows).hash(h);
    for b in &adj.hsl {
        f32_bits(b.hue).hash(h);
        f32_bits(b.saturation).hash(h);
        f32_bits(b.luminance).hash(h);
    }
    for ch in [
        &adj.curves.luma,
        &adj.curves.red,
        &adj.curves.green,
        &adj.curves.blue,
    ] {
        ch.len().hash(h);
        for p in ch {
            f32_bits(p[0]).hash(h);
            f32_bits(p[1]).hash(h);
        }
    }
    for w in [adj.wheels.shadows, adj.wheels.midtones, adj.wheels.highlights] {
        f32_bits(w.x).hash(h);
        f32_bits(w.y).hash(h);
        f32_bits(w.luma).hash(h);
    }
    adj.mask.shape.to_id().hash(h);
    adj.mask.mode.to_id().hash(h);
    f32_bits(adj.mask.center_x).hash(h);
    f32_bits(adj.mask.center_y).hash(h);
    f32_bits(adj.mask.width).hash(h);
    f32_bits(adj.mask.height).hash(h);
    f32_bits(adj.mask.rotation).hash(h);
    f32_bits(adj.mask.feather).hash(h);
    adj.mask.invert.hash(h);
}

fn hash_layer_stack(
    top: Option<&TimelineClip>,
    bg_items: &[(u64, u64, Camera, Rotation, f32, f32, f32, f32, ImageAdjustments)],
) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(t) = top {
        t.id.hash(&mut h);
        f32_bits(t.edits.opacity).hash(&mut h);
        f32_bits(t.edits.scale).hash(&mut h);
        f32_bits(t.edits.pos_x).hash(&mut h);
        f32_bits(t.edits.pos_y).hash(&mut h);
        hash_image_adj(&t.edits.image, &mut h);
    }
    bg_items.len().hash(&mut h);
    for (id, tok, cam, rot, op, sc, px, py, img) in bg_items {
        id.hash(&mut h);
        tok.hash(&mut h);
        cam.yaw.to_bits().hash(&mut h);
        cam.pitch.to_bits().hash(&mut h);
        cam.fov.to_bits().hash(&mut h);
        cam.roll.to_bits().hash(&mut h);
        cam.correction.to_bits().hash(&mut h);
        cam.panorama.hash(&mut h);
        for r in rot.raw() {
            r.to_bits().hash(&mut h);
        }
        f32_bits(*op).hash(&mut h);
        f32_bits(*sc).hash(&mut h);
        f32_bits(*px).hash(&mut h);
        f32_bits(*py).hash(&mut h);
        hash_image_adj(img, &mut h);
    }
    h.finish()
}

enum ExportEvent {
    Progress(u32, u32),
    Done(anyhow::Result<PathBuf>),
}

pub(super) struct ExportDialogState {
    pub open: bool,
    pub mode: ExportMode,
    pub spatial_360: bool,
    pub resolution: ExportResolution,
    pub fps: ExportFps,
    pub bit_depth: ExportBitDepth,
    pub deband: bool,
    pub video_quality: VideoQuality,
    pub include_audio: bool,
    pub audio_format: AudioFormat,
    pub audio_bitrate: AudioBitrate,
    pub audio_sample_rate: AudioSampleRate,
    pub output_dir: PathBuf,
    pub file_stem: String,
    pub overwrite: bool,
    pub error: Option<String>,
    pub last_exported_path: Option<PathBuf>,
}

impl Default for ExportDialogState {
    fn default() -> Self {
        Self {
            open: false,
            mode: ExportMode::VideoAndAudio,
            spatial_360: false,
            resolution: ExportResolution::FullHd1080,
            fps: ExportFps::Original,
            bit_depth: ExportBitDepth::Bit8,
            deband: false,
            video_quality: VideoQuality::High,
            include_audio: true,
            audio_format: AudioFormat::Mp3,
            audio_bitrate: AudioBitrate::Kbps192,
            audio_sample_rate: AudioSampleRate::Hz48000,
            output_dir: default_export_dir(),
            file_stem: String::new(),
            overwrite: false,
            error: None,
            last_exported_path: None,
        }
    }
}

fn default_export_dir() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let videos = PathBuf::from(&profile).join("Videos");
        if videos.is_dir() {
            return videos;
        }
        let desktop = PathBuf::from(profile).join("Desktop");
        if desktop.is_dir() {
            return desktop;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn sanitize_export_stem(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_suffix(".mp4")
        .or_else(|| trimmed.strip_suffix(".MP4"))
        .or_else(|| trimmed.strip_suffix(".mp3"))
        .or_else(|| trimmed.strip_suffix(".MP3"))
        .or_else(|| trimmed.strip_suffix(".wav"))
        .or_else(|| trimmed.strip_suffix(".WAV"))
        .or_else(|| trimmed.strip_suffix(".m4a"))
        .or_else(|| trimmed.strip_suffix(".M4A"))
        .or_else(|| trimmed.strip_suffix(".flac"))
        .or_else(|| trimmed.strip_suffix(".FLAC"))
        .unwrap_or(trimmed);
    let cleaned: String = stripped
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned.trim().trim_end_matches('.').to_owned()
}

pub(super) struct TrimCutGhost {
    pub track_idx: usize,
    pub start_sec: f64,
    pub end_sec: f64,
    pub from_left: bool,
    pub started: Instant,
}

#[derive(Clone)]
struct TimelineMarquee {
    start_time: f64,
    start_rel_y: f32,
    start_screen: egui::Pos2,
    current_screen: egui::Pos2,
    additive: bool,
    initial_selection: HashSet<u64>,
    active: bool,
}

#[derive(Clone)]
enum ClipDragMode {
    Move {
        clip_id: u64,
        grab_offset_sec: f64,
    },
    MoveGroup {
        anchor_clip_id: u64,
        anchor_start_sec: f64,
        anchor_track: usize,
        grab_offset_sec: f64,
        items: Vec<(u64, usize, f64)>,
    },
    TrimLeft {
        clip_id: u64,
    },
    TrimRight {
        clip_id: u64,
    },
    Volume {
        clip_id: u64,
        top: f32,
        bot: f32,
    },
    Keyframe {
        clip_id: u64,
        current_frame: u32,
        camera: Camera,
        grab_offset_sec: f64,
        start_x: f32,
        moved: bool,
    },
}

struct PendingClipSwitch {
    clip_id: u64,
    path: PathBuf,
    source_frame: u32,
    resume_play: bool,
}

#[derive(Clone, PartialEq)]
struct UndoState {
    timeline: TimelineProject,
    selected_clip_id: Option<u64>,
    selected_clip_ids: Vec<u64>,
    stitch: StitchOptions,
    playhead_sec: f64,
}

#[derive(Clone, PartialEq)]
struct ProjectFingerprint {
    timeline: TimelineProject,
    stitch: StitchOptions,
    media_paths: Vec<PathBuf>,
    media_folders: Vec<String>,
    media_folder_pairs: Vec<(String, String)>,
    preview_quality: PreviewQuality,
    backend: crate::backend::ComputeBackend,
    export_codec: ExportCodec,
    volume_milli: i32,
}

struct ProjectCardEntry {
    summary: crate::project::ProjectSummary,
    texture: Option<TextureHandle>,
}

struct ProjectThumbResult {
    key: String,
    summary: crate::project::ProjectSummary,
    rgba: Option<(usize, usize, Vec<u8>)>,
}

pub struct Viewer {
    document: Option<Document>,
    loading: Option<(PathBuf, Receiver<anyhow::Result<LoadedMedia>>)>,
    import_queue: VecDeque<PathBuf>,
    project_path: Option<PathBuf>,
    recent_projects: Vec<PathBuf>,
    projects_modal_open: bool,
    project_cards: HashMap<String, ProjectCardEntry>,
    project_thumb_rx: Option<Receiver<ProjectThumbResult>>,
    pending_recovery: Option<PathBuf>,
    autosave_note: Option<String>,
    last_autosave_fp: Option<ProjectFingerprint>,
    last_manual_save_fp: Option<ProjectFingerprint>,
    emergency_saved_on_close: bool,
    suppress_auto_clip: bool,
    discovered: Vec<DiscoveredOsv>,
    extra_scan_dirs: Vec<PathBuf>,
    scan_rx: Option<Receiver<Vec<DiscoveredOsv>>>,
    cover_cache: HashMap<String, DetectedCover>,
    preview_rx: Option<Receiver<(PathBuf, Option<OsvPreview>)>>,
    import_modal_open: bool,
    import_modal_opened_this_frame: bool,
    import_modal_had_focus: bool,
    import_modal_filter: String,
    import_modal_selected: HashSet<String>,
    pending_switch: Option<PendingClipSwitch>,
    active_doc_clip_id: Option<u64>,
    source_cache: HashMap<String, Source>,
    scrub_strips: HashMap<String, Arc<ScrubStrip>>,
    scrub_strip_order: VecDeque<String>,
    scrub_strip_queue: VecDeque<(PathBuf, Source)>,
    scrub_strip_active: Option<(String, Receiver<ScrubStrip>)>,
    scrub_worker: ScrubWorker,
    scrub_exact: Option<ScrubResult>,
    last_scrub_submit: Instant,
    preloaded_doc: Option<PreloadedDoc>,
    preloading: Option<(PreloadKey, Receiver<anyhow::Result<Document>>)>,
    bg_layers: HashMap<u64, BgLayer>,
    extra_audio: HashMap<u64, ExtraAudio>,
    no_audio_paths: HashSet<String>,
    scrub_time: Option<f64>,
    playhead_sec: f64,
    timeline_playing: bool,
    playback_speed: f64,
    timeline_snap_enabled: bool,
    last_gap_tick: Instant,
    timeline: TimelineProject,
    selected_clip_id: Option<u64>,
    selected_clip_ids: HashSet<u64>,
    clip_clipboard: Vec<TimelineClip>,
    timeline_marquee: Option<TimelineMarquee>,
    selected_keyframe: Option<(u64, u32)>,
    undo_stack: Vec<UndoState>,
    redo_stack: Vec<UndoState>,
    pending_undo_before: Option<UndoState>,
    history_acted: bool,
    key_step_dir: i32,
    key_step_next: Instant,
    last_touchpad_scroll: Option<Instant>,
    pending_playhead_sync: bool,
    last_seek_spawn: Instant,
    timeline_zoom: f32,
    timeline_scroll: f32,
    hscroll_drag_offset: Option<f32>,
    clip_drag: Option<ClipDragMode>,
    trim_ghosts: Vec<TrimCutGhost>,
    dragging_media: Option<usize>,
    error: Option<String>,
    camera: Camera,
    camera_free_look: bool,
    camera_user_edited: bool,
    stitch: StitchOptions,
    engine: BackendEngine,
    preview_quality: PreviewQuality,
    export_codec: ExportCodec,
    last_render_ms: Option<f64>,
    bench_results: Vec<crate::backend::BenchmarkRow>,
    texture: Option<TextureHandle>,
    rendered: Option<ViewKey>,
    media: Vec<MediaItem>,
    media_folders: Vec<String>,
    media_folder_map: HashMap<String, String>,
    active_media_folder: Option<String>,
    creating_media_folder: bool,
    new_folder_name: String,
    renaming_media_folder: Option<(String, String)>,
    waveforms: HashMap<String, Option<Arc<AudioWaveform>>>,
    waveform_in_flight: HashSet<String>,
    waveform_tx: Sender<(PathBuf, Option<Arc<AudioWaveform>>)>,
    waveform_rx: Receiver<(PathBuf, Option<Arc<AudioWaveform>>)>,
    inspector_open: bool,
    preview_fullscreen: bool,
    library_width: Option<f32>,
    inspector_width: Option<f32>,
    timeline_height: Option<f32>,
    last_screen_width: Option<(f32, f32)>,
    last_saved_layout: Option<crate::project::WorkspaceLayout>,
    volume: f32,
    inspector_tab: usize,
    image_subtab: usize,
    color_subtool: usize,
    hsl_band: usize,
    curve_channel: usize,
    wheel_channel: usize,
    mask_show_guide: bool,
    fallback_edits: ClipEdits,
    tracker: Option<Tracker>,
    selecting: bool,
    selection_start: Option<egui::Pos2>,
    tracking_note: Option<&'static str>,
    tracking_curve: BTreeMap<u32, Camera>,
    export: Option<Receiver<ExportEvent>>,
    export_progress: Option<(u32, u32)>,
    export_message: Option<String>,
    export_dialog: ExportDialogState,
}

impl Viewer {
    pub fn new(ctx: &egui::Context, source: Option<PathBuf>) -> Self {
        ctx.set_theme(egui::Theme::Dark);
        let mut visuals = egui::Visuals::dark();
        visuals.override_text_color = Some(INK);
        visuals.panel_fill = SHELL;
        visuals.window_fill = Color32::from_rgb(22, 24, 29);
        visuals.extreme_bg_color = Color32::from_rgb(12, 13, 17);
        visuals.faint_bg_color = Color32::from_rgb(26, 29, 35);
        visuals.slider_trailing_fill = true;
        visuals.selection.bg_fill = Color32::from_rgb(82, 63, 24);
        visuals.selection.stroke = Stroke::new(1.0_f32, SIGNAL);
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(22, 24, 29);
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, EDGE);
        visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::same(6);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(33, 36, 44);
        visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(30, 33, 40);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(48, 52, 62));
        visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(6);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(45, 50, 60);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(88, 96, 112));
        visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(6);
        visuals.widgets.active.bg_fill = Color32::from_rgb(55, 60, 72);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, SIGNAL);
        visuals.widgets.active.corner_radius = egui::CornerRadius::same(6);
        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
            style.spacing.scroll.bar_width = 7.0;
            style.interaction.resize_grab_radius_side = 7.0;
            style.interaction.resize_grab_radius_corner = 10.0;
        });
        let (waveform_tx, waveform_rx) = mpsc::channel();
        let saved_layout = crate::project::load_workspace_layout();
        let pending_recovery = if source.is_none() {
            crate::project::load_pending_recovery()
        } else {
            None
        };
        let mut viewer = Self {
            document: None,
            loading: None,
            import_queue: VecDeque::new(),
            project_path: None,
            recent_projects: crate::project::load_recent_projects(),
            projects_modal_open: false,
            project_cards: HashMap::new(),
            project_thumb_rx: None,
            pending_recovery,
            autosave_note: None,
            last_autosave_fp: None,
            last_manual_save_fp: None,
            emergency_saved_on_close: false,
            suppress_auto_clip: false,
            discovered: Vec::new(),
            extra_scan_dirs: Vec::new(),
            scan_rx: None,
            cover_cache: HashMap::new(),
            preview_rx: None,
            import_modal_open: false,
            import_modal_opened_this_frame: false,
            import_modal_had_focus: false,
            import_modal_filter: String::new(),
            import_modal_selected: HashSet::new(),
            pending_switch: None,
            active_doc_clip_id: None,
            source_cache: HashMap::new(),
            scrub_strips: HashMap::new(),
            scrub_strip_order: VecDeque::new(),
            scrub_strip_queue: VecDeque::new(),
            scrub_strip_active: None,
            scrub_worker: ScrubWorker::new(),
            scrub_exact: None,
            last_scrub_submit: Instant::now() - Duration::from_secs(1),
            preloaded_doc: None,
            preloading: None,
            bg_layers: HashMap::new(),
            extra_audio: HashMap::new(),
            no_audio_paths: HashSet::new(),
            scrub_time: None,
            playhead_sec: 0.0,
            timeline_playing: false,
            playback_speed: 1.0,
            timeline_snap_enabled: true,
            last_gap_tick: Instant::now(),
            timeline: TimelineProject::new(),
            selected_clip_id: None,
            selected_clip_ids: HashSet::new(),
            clip_clipboard: Vec::new(),
            timeline_marquee: None,
            selected_keyframe: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            pending_undo_before: None,
            history_acted: false,
            key_step_dir: 0,
            key_step_next: Instant::now(),
            last_touchpad_scroll: None,
            pending_playhead_sync: false,
            last_seek_spawn: Instant::now(),
            timeline_zoom: 1.0,
            timeline_scroll: 0.0,
            hscroll_drag_offset: None,
            clip_drag: None,
            trim_ghosts: Vec::new(),
            dragging_media: None,
            error: None,
            camera: Camera::default(),
            camera_free_look: false,
            camera_user_edited: false,
            stitch: StitchOptions::default(),
            engine: BackendEngine::new(ComputeBackend::Auto),
            preview_quality: PreviewQuality::Medium,
            export_codec: ExportCodec::Auto,
            last_render_ms: None,
            bench_results: Vec::new(),
            texture: None,
            rendered: None,
            media: Vec::new(),
            media_folders: Vec::new(),
            media_folder_map: HashMap::new(),
            active_media_folder: None,
            creating_media_folder: false,
            new_folder_name: String::new(),
            renaming_media_folder: None,
            waveforms: HashMap::new(),
            waveform_in_flight: HashSet::new(),
            waveform_tx,
            waveform_rx,
            inspector_open: true,
            preview_fullscreen: false,
            library_width: saved_layout.map(|l| l.library_width),
            inspector_width: saved_layout.map(|l| l.inspector_width),
            timeline_height: saved_layout.map(|l| l.timeline_height),
            last_screen_width: None,
            last_saved_layout: saved_layout,
            volume: 1.0,
            inspector_tab: 0,
            image_subtab: 0,
            color_subtool: 0,
            hsl_band: 0,
            curve_channel: 0,
            wheel_channel: 0,
            mask_show_guide: true,
            fallback_edits: ClipEdits::default(),
            tracker: None,
            selecting: false,
            selection_start: None,
            tracking_note: None,
            tracking_curve: BTreeMap::new(),
            export: None,
            export_progress: None,
            export_message: None,
            export_dialog: ExportDialogState::default(),
        };
        if let Some(path) = source {
            if is_project_file(&path) {
                viewer.open_project(ctx, path);
            } else {
                viewer.enqueue_path_or_dir(ctx, path);
            }
        }
        viewer.start_scan(ctx);
        viewer
    }

    fn selected_clip_index(&self) -> Option<usize> {
        let target = self.selected_clip_id?;
        let mut idx = 0usize;
        for track in &self.timeline.tracks {
            for clip in &track.clips {
                if clip.id == target {
                    return Some(idx);
                }
                idx += 1;
            }
        }
        None
    }

    fn select_clip_by_index(&mut self, index: Option<usize>) {
        let id = index.and_then(|target| {
            self.timeline
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .nth(target)
                .map(|c| c.id)
        });
        self.set_single_selected_clip(id);
    }

    pub(super) fn is_clip_selected(&self, id: u64) -> bool {
        self.selected_clip_id == Some(id) || self.selected_clip_ids.contains(&id)
    }

    pub(super) fn all_selected_clip_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self
            .selected_clip_ids
            .iter()
            .copied()
            .filter(|id| self.timeline.find_clip(*id).is_some())
            .collect();
        if let Some(primary) = self.selected_clip_id {
            if self.timeline.find_clip(primary).is_some() && !ids.contains(&primary) {
                ids.push(primary);
            }
        }
        ids.sort_unstable();
        ids
    }

    pub(super) fn selected_clip_count(&self) -> usize {
        self.all_selected_clip_ids().len()
    }

    pub(super) fn set_single_selected_clip(&mut self, id: Option<u64>) {
        self.selected_clip_id = id;
        self.selected_clip_ids.clear();
        if let Some(cid) = id {
            self.selected_clip_ids.insert(cid);
        }
    }

    pub(super) fn clear_clip_selection(&mut self) {
        self.selected_clip_id = None;
        self.selected_clip_ids.clear();
        self.selected_keyframe = None;
    }

    pub(super) fn toggle_clip_selection(&mut self, id: u64) {
        if self.is_clip_selected(id) {
            self.selected_clip_ids.remove(&id);
            if self.selected_clip_id == Some(id) {
                self.selected_clip_id = self.selected_clip_ids.iter().copied().min();
            }
            if self.selected_keyframe.is_some_and(|(cid, _)| cid == id) {
                self.selected_keyframe = None;
            }
        } else {
            if let Some(prev) = self.selected_clip_id {
                self.selected_clip_ids.insert(prev);
            }
            self.selected_clip_ids.insert(id);
            self.selected_clip_id = Some(id);
        }
    }

    pub(super) fn set_multi_selected_clips(&mut self, ids: impl IntoIterator<Item = u64>) {
        self.selected_clip_ids.clear();
        let mut first = None;
        for id in ids {
            if self.timeline.find_clip(id).is_some() {
                if first.is_none() {
                    first = Some(id);
                }
                self.selected_clip_ids.insert(id);
            }
        }
        if let Some(cur) = self.selected_clip_id {
            if !self.selected_clip_ids.contains(&cur) {
                self.selected_clip_id = first;
            }
        } else {
            self.selected_clip_id = first;
        }
        if self.selected_clip_ids.len() != 1 {
            self.selected_keyframe = None;
        }
    }

    pub(super) fn select_all_clips(&mut self) {
        let all: Vec<u64> = self
            .timeline
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter().map(|c| c.id))
            .collect();
        self.set_multi_selected_clips(all);
    }

    fn build_project_snapshot(&self) -> crate::project::SavedProject {
        let mut media_folder_map = Vec::new();
        for item in &self.media {
            if let Some(folder) = self.media_folder_map.get(&path_key(&item.path)) {
                media_folder_map.push((item.path.clone(), folder.clone()));
            }
        }
        crate::project::SavedProject {
            media_paths: self.media.iter().map(|m| m.path.clone()).collect(),
            media_folders: self.media_folders.clone(),
            media_folder_map,
            timeline: self.timeline.clone(),
            playhead_sec: self.playhead_sec,
            timeline_zoom: self.timeline_zoom,
            selected_clip_idx: self.selected_clip_index(),
            preview_quality: self.preview_quality,
            backend: self.engine.requested(),
            export_codec: self.export_codec,
            volume: self.volume,
            stitch: self.stitch,
        }
    }

    fn project_fingerprint(&self) -> ProjectFingerprint {
        let mut media_folder_pairs: Vec<(String, String)> = self
            .media_folder_map
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        media_folder_pairs.sort();
        ProjectFingerprint {
            timeline: self.timeline.clone(),
            stitch: self.stitch,
            media_paths: self.media.iter().map(|m| m.path.clone()).collect(),
            media_folders: self.media_folders.clone(),
            media_folder_pairs,
            preview_quality: self.preview_quality,
            backend: self.engine.requested(),
            export_codec: self.export_codec,
            volume_milli: (self.volume * 1000.0).round() as i32,
        }
    }

    fn create_media_folder(&mut self, raw_name: &str) -> String {
        let trimmed = raw_name.trim();
        let base = if trimmed.is_empty() {
            "Nueva carpeta"
        } else {
            trimmed
        };
        let mut candidate = base.to_owned();
        let mut n = 2_usize;
        while self
            .media_folders
            .iter()
            .any(|f| f.eq_ignore_ascii_case(&candidate))
        {
            candidate = format!("{base} {n}");
            n += 1;
        }
        self.media_folders.push(candidate.clone());
        candidate
    }

    fn rename_media_folder(&mut self, old_name: &str, new_raw: &str) -> bool {
        let trimmed = new_raw.trim();
        if trimmed.is_empty() || trimmed == old_name {
            return false;
        }
        if self
            .media_folders
            .iter()
            .any(|f| f != old_name && f.eq_ignore_ascii_case(trimmed))
        {
            return false;
        }
        let Some(slot) = self.media_folders.iter_mut().find(|f| f.as_str() == old_name) else {
            return false;
        };
        *slot = trimmed.to_owned();
        for val in self.media_folder_map.values_mut() {
            if val == old_name {
                *val = trimmed.to_owned();
            }
        }
        if self.active_media_folder.as_deref() == Some(old_name) {
            self.active_media_folder = Some(trimmed.to_owned());
        }
        true
    }

    fn delete_media_folder(&mut self, folder_name: &str) {
        self.media_folders.retain(|f| f != folder_name);
        self.media_folder_map.retain(|_, v| v != folder_name);
        if self.active_media_folder.as_deref() == Some(folder_name) {
            self.active_media_folder = None;
        }
        if self
            .renaming_media_folder
            .as_ref()
            .is_some_and(|(old, _)| old == folder_name)
        {
            self.renaming_media_folder = None;
        }
    }

    fn move_media_to_folder(&mut self, media_idx: usize, folder: Option<&str>) {
        let Some(item) = self.media.get(media_idx) else {
            return;
        };
        let key = path_key(&item.path);
        match folder {
            Some(name) if self.media_folders.iter().any(|f| f == name) => {
                self.media_folder_map.insert(key, name.to_owned());
            }
            _ => {
                self.media_folder_map.remove(&key);
            }
        }
    }

    fn remove_media_item(
        &mut self,
        media_idx: usize,
        also_remove_from_timeline: bool,
        ctx: &egui::Context,
    ) {
        if media_idx >= self.media.len() {
            return;
        }
        let removed = self.media.remove(media_idx);
        let key = path_key(&removed.path);
        self.media_folder_map.remove(&key);
        if self.dragging_media == Some(media_idx) {
            self.dragging_media = None;
        } else if let Some(d) = self.dragging_media {
            if d > media_idx {
                self.dragging_media = Some(d - 1);
            }
        }

        if also_remove_from_timeline {
            let mut ids_to_remove = Vec::new();
            for track in &self.timeline.tracks {
                for clip in &track.clips {
                    if same_path(&clip.path, &removed.path) {
                        ids_to_remove.push(clip.id);
                    }
                }
            }
            if !ids_to_remove.is_empty() {
                let before = self.snapshot_undo_state();
                self.push_undo_state(before);
                for id in ids_to_remove {
                    self.selected_clip_ids.remove(&id);
                    if self.selected_clip_id == Some(id) {
                        self.selected_clip_id = self.selected_clip_ids.iter().copied().min();
                    }
                    if self.selected_keyframe.is_some_and(|(cid, _)| cid == id) {
                        self.selected_keyframe = None;
                    }
                    self.timeline.remove_clip(id);
                }
                self.history_acted = true;
            }
        }

        let doc_matches = self
            .document
            .as_ref()
            .is_some_and(|d| same_path(&d.path, &removed.path));
        if doc_matches && (also_remove_from_timeline || !self.is_media_in_timeline(&removed.path)) {
            self.timeline_playing = false;
            self.playback_speed = 1.0;
            self.document = None;
            self.active_doc_clip_id = None;
            self.rendered = None;
            self.clear_preload();
            let total = self.timeline_duration();
            if self.playhead_sec > total {
                self.playhead_sec = total;
            }
            if let Some((_, next_clip)) = self.timeline.active_clip_at(self.playhead_sec) {
                let nc = next_clip.clone();
                let nf = nc.source_frame_at(self.playhead_sec);
                self.ensure_clip_loaded(&nc, nf, false, ctx);
            }
        }
    }

    fn media_folder_of(&self, path: &Path) -> Option<&str> {
        self.media_folder_map.get(&path_key(path)).map(String::as_str)
    }

    fn media_count_in_folder(&self, folder_name: &str) -> usize {
        self.media
            .iter()
            .filter(|m| self.media_folder_of(&m.path) == Some(folder_name))
            .count()
    }

    fn relink_media_dialog(&mut self, old_path: PathBuf, ctx: &egui::Context) {
        let mut dialog = rfd::FileDialog::new()
            .set_title(format!("Reasignar ubicación · {}", name(&old_path)))
            .add_filter(
                "Vídeos / Medios 360°",
                &[
                    "osv", "OSV", "mp4", "MP4", "mov", "MOV", "mkv", "mp3", "wav", "m4a", "flac",
                    "ogg", "png", "jpg", "jpeg",
                ],
            )
            .add_filter("Todos los archivos", &["*"]);
        if let Some(parent) = old_path.parent().filter(|p| p.is_dir()) {
            dialog = dialog.set_directory(parent);
        }
        if let Some(new_path) = dialog.pick_file() {
            self.relink_media_path(&old_path, new_path, ctx);
        }
    }

    /// Reassigns `old_path` to `new_path` across `Medios`, folder mappings, and all timeline clips
    /// while preserving all clip edits, keyframes, color grading, masks, and audio settings.
    /// Also auto-relinks any other missing/offline media files found by exact filename in the new folder.
    fn relink_media_path(&mut self, old_path: &Path, new_path: PathBuf, ctx: &egui::Context) -> usize {
        if same_path(old_path, &new_path) && new_path.exists() {
            return 0;
        }
        let before = self.snapshot_undo_state();
        self.push_undo_state(before);

        let mut pairs: Vec<(PathBuf, PathBuf)> = vec![(old_path.to_path_buf(), new_path.clone())];
        if let Some(new_dir) = new_path.parent().filter(|d| d.is_dir()) {
            for item in &self.media {
                if same_path(&item.path, old_path) || item.path.exists() {
                    continue;
                }
                if let Some(fname) = item.path.file_name() {
                    let candidate = new_dir.join(fname);
                    if candidate.is_file()
                        && !pairs.iter().any(|(o, _)| same_path(o, &item.path))
                    {
                        pairs.push((item.path.clone(), candidate));
                    }
                }
            }
        }

        let mut relinked_active_doc = false;
        let mut to_reload: Vec<PathBuf> = Vec::new();
        for (old_p, new_p) in &pairs {
            let old_key = path_key(old_p);
            let new_key = path_key(new_p);

            if let Some(folder) = self.media_folder_map.remove(&old_key) {
                self.media_folder_map.entry(new_key.clone()).or_insert(folder);
            }

            let existing_new_idx = self
                .media
                .iter()
                .position(|m| !same_path(&m.path, old_p) && same_path(&m.path, new_p));
            if let Some(old_idx) = self.media.iter().position(|m| same_path(&m.path, old_p)) {
                if existing_new_idx.is_some() {
                    self.media.remove(old_idx);
                } else {
                    let item = &mut self.media[old_idx];
                    item.path = new_p.clone();
                    item.kind = MediaKind::from_path(new_p);
                    item.poster_ready = false;
                }
            }

            for track in &mut self.timeline.tracks {
                for clip in &mut track.clips {
                    if same_path(&clip.path, old_p) {
                        clip.path = new_p.clone();
                    }
                }
            }

            self.source_cache.remove(&old_key);
            self.scrub_strips.remove(&old_key);
            self.scrub_strip_order.retain(|k| k != &old_key);
            self.waveforms.remove(&old_key);
            self.waveform_in_flight.remove(&old_key);
            self.no_audio_paths.remove(&old_key);
            self.bg_layers.retain(|_, bg| !same_path(&bg.path, old_p));
            self.extra_audio.retain(|_, ea| !same_path(&ea.path, old_p));
            if self
                .preloaded_doc
                .as_ref()
                .is_some_and(|p| p.key.path_key == old_key)
            {
                self.preloaded_doc = None;
            }
            if self
                .document
                .as_ref()
                .is_some_and(|d| same_path(&d.path, old_p))
            {
                relinked_active_doc = true;
            }
            if new_p.exists() && !to_reload.iter().any(|p| same_path(p, new_p)) {
                to_reload.push(new_p.clone());
            }
        }

        self.history_acted = true;
        self.rendered = None;

        if relinked_active_doc {
            self.timeline_playing = false;
            self.playback_speed = 1.0;
            self.document = None;
            self.active_doc_clip_id = None;
            self.clear_preload();
        }

        // Reload relinked files to regenerate poster thumbnail, scrub strip, and waveform without adding duplicate clips
        if !to_reload.is_empty() {
            self.suppress_auto_clip = true;
            if let Some((_, active_clip)) = self.timeline.active_clip_at(self.playhead_sec) {
                let active_clip = active_clip.clone();
                if to_reload.iter().any(|p| same_path(p, &active_clip.path)) {
                    let nf = active_clip.source_frame_at(self.playhead_sec);
                    self.ensure_clip_loaded(&active_clip, nf, false, ctx);
                    to_reload.retain(|p| !same_path(p, &active_clip.path));
                }
            }
            for p in to_reload {
                self.enqueue_import(ctx, p);
            }
        }

        let count = pairs.len();
        self.export_message = Some(if count > 1 {
            format!(
                "Ubicación reasignada · {} (+{} archivos reconectados)",
                name(&new_path),
                count - 1
            )
        } else {
            format!("Ubicación reasignada · {}", name(&new_path))
        });
        count
    }

    fn capture_current_preview_rgba(&mut self) -> Option<(u32, u32, Vec<u8>)> {
        let w = 480usize;
        let h = 270usize;
        let sample_t = self.scrub_time.unwrap_or(self.playhead_sec);
        let stack: Vec<TimelineClip> = self
            .timeline
            .visible_clips_at(sample_t)
            .into_iter()
            .map(|(_, c)| c.clone())
            .collect();

        if !stack.is_empty() {
            let top_idx = stack.len() - 1;
            let mut resolved_layers: Vec<(TimelineClip, Clip, u64, Camera, Rotation)> =
                Vec::with_capacity(stack.len());
            for (i, layer_clip) in stack.iter().enumerate() {
                let target_f = layer_clip.source_frame_at(sample_t);
                if let Some((clip, tok, rot)) = self.resolve_scrub_frame(layer_clip, target_f) {
                    let cam = if i == top_idx {
                        self.camera
                    } else {
                        interpolate_camera(
                            &layer_clip.edits.keyframes,
                            target_f,
                            layer_clip.edits.easing,
                        )
                        .unwrap_or_default()
                    };
                    resolved_layers.push((layer_clip.clone(), clip, tok, cam, rot));
                }
            }
            if !resolved_layers.is_empty() {
                let top = resolved_layers.last().unwrap();
                let pixels = if resolved_layers.len() == 1 && top.0.is_opaque_fullscreen() {
                    let mut rgba = self
                        .engine
                        .render_rgba(&top.1, top.2, top.3, top.4, self.stitch, w, h);
                    self.engine.grade(&mut rgba, w, h, 4, &top.0.edits.image);
                    rgba
                } else {
                    let mut canvas = vec![0_u8; w * h * 4];
                    for px in canvas.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                    for (layer_clip, clip, tok, cam, rot) in &resolved_layers {
                        let (ow, oh) = overlay_dimensions(w, h, layer_clip.edits.scale);
                        let mut layer_rgba = self
                            .engine
                            .render_rgba(clip, *tok, *cam, *rot, self.stitch, ow, oh);
                        self.engine.grade(&mut layer_rgba, ow, oh, 4, &layer_clip.edits.image);
                        composite_layer_over(
                            &mut canvas,
                            w,
                            h,
                            &layer_rgba,
                            ow,
                            oh,
                            layer_clip.edits.pos_x,
                            layer_clip.edits.pos_y,
                            layer_clip.edits.opacity,
                            4,
                            Some(layer_clip.edits.image.mask),
                        );
                    }
                    canvas
                };
                return Some((w as u32, h as u32, pixels));
            }
        }

        if let Some(doc) = &self.document {
            let rot = self.correction();
            let mut rgba =
                self.engine
                    .render_rgba(&doc.clip, doc.frame_token, self.camera, rot, self.stitch, w, h);
            let img_adj = self.current_edits().image.clone();
            self.engine.grade(&mut rgba, w, h, 4, &img_adj);
            return Some((w as u32, h as u32, rgba));
        }
        None
    }

    fn save_preview_thumbnail_for(&mut self, project_path: &Path, ctx: Option<&egui::Context>) {
        if let Some((w, h, rgba)) = self.capture_current_preview_rgba() {
            let save_path = project_path.to_path_buf();
            let rgba_for_disk = rgba.clone();
            let _ = thread::Builder::new()
                .name("project-thumb-save".into())
                .spawn(move || {
                    let _ = crate::project::save_project_thumbnail(&save_path, w, h, &rgba_for_disk);
                });
            if let Some(ctx) = ctx {
                let key = path_key(project_path);
                let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                let tex = ctx.load_texture(
                    format!("project-thumb-{key}"),
                    img,
                    TextureOptions::LINEAR,
                );
                let summary = crate::project::load_project_summary(project_path);
                self.project_cards.insert(
                    key,
                    ProjectCardEntry {
                        summary,
                        texture: Some(tex),
                    },
                );
            }
        }
    }

    pub(super) fn open_projects_modal(&mut self, ctx: &egui::Context) {
        self.recent_projects = crate::project::load_recent_projects();
        self.pending_recovery = crate::project::load_pending_recovery();
        self.projects_modal_open = true;

        if let Some(cur) = self.project_path.clone() {
            if cur.is_file() {
                self.save_preview_thumbnail_for(&cur, Some(ctx));
            }
        }

        let mut paths: Vec<PathBuf> = self.recent_projects.clone();
        if let Some(rec) = &self.pending_recovery {
            if !paths.iter().any(|p| same_path(p, rec)) {
                paths.push(rec.clone());
            }
        }
        for p in &paths {
            let key = path_key(p);
            let summary = crate::project::load_project_summary(p);
            if let Some(entry) = self.project_cards.get_mut(&key) {
                entry.summary = summary;
            } else {
                self.project_cards.insert(
                    key,
                    ProjectCardEntry {
                        summary,
                        texture: None,
                    },
                );
            }
        }

        let to_load: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| {
                let key = path_key(p);
                self.project_cards
                    .get(&key)
                    .is_none_or(|e| e.texture.is_none())
            })
            .collect();
        if to_load.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake_ctx = ctx.clone();
        let _ = thread::Builder::new()
            .name("project-thumbs".into())
            .spawn(move || {
                for p in to_load {
                    let key = path_key(&p);
                    let summary = crate::project::load_project_summary(&p);
                    let rgba = crate::project::load_project_thumbnail_rgba(&p).or_else(|| {
                        let first = summary.first_media.as_ref()?;
                        if !first.is_file() {
                            return None;
                        }
                        let preview = extract_osv_preview(first)?;
                        let _ = crate::project::save_project_thumbnail(
                            &p,
                            preview.width,
                            preview.height,
                            &preview.rgba,
                        );
                        Some((preview.width as usize, preview.height as usize, preview.rgba))
                    });
                    if tx
                        .send(ProjectThumbResult {
                            key,
                            summary,
                            rgba,
                        })
                        .is_err()
                    {
                        break;
                    }
                    wake_ctx.request_repaint();
                }
            });
        self.project_thumb_rx = Some(rx);
    }

    fn poll_project_thumbs(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.project_thumb_rx else {
            return;
        };
        let mut disconnected = false;
        loop {
            match rx.try_recv() {
                Ok(res) => {
                    let tex = res.rgba.map(|(w, h, pixels)| {
                        let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &pixels);
                        ctx.load_texture(
                            format!("project-thumb-{}", res.key),
                            img,
                            TextureOptions::LINEAR,
                        )
                    });
                    self.project_cards.insert(
                        res.key,
                        ProjectCardEntry {
                            summary: res.summary,
                            texture: tex,
                        },
                    );
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if disconnected {
            self.project_thumb_rx = None;
        }
    }

    pub(super) fn new_empty_project(&mut self) {
        if let Some(doc) = &mut self.document {
            doc.pause();
        }
        self.timeline_playing = false;
        self.playback_speed = 1.0;
        self.pending_switch = None;
        self.scrub_time = None;
        self.loading = None;
        self.import_queue.clear();
        self.media.clear();
        self.media_folders.clear();
        self.media_folder_map.clear();
        self.active_media_folder = None;
        self.creating_media_folder = false;
        self.renaming_media_folder = None;
        self.document = None;
        self.active_doc_clip_id = None;
        self.clear_preload();
        self.bg_layers.clear();
        self.extra_audio.clear();
        self.timeline = TimelineProject::new();
        self.clear_clip_selection();
        self.playhead_sec = 0.0;
        self.timeline_zoom = 1.0;
        self.timeline_scroll = 0.0;
        self.camera = Camera::default();
        self.camera_free_look = false;
        self.stitch = StitchOptions::default();
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.pending_undo_before = None;
        self.clip_drag = None;
        self.timeline_marquee = None;
        self.project_path = None;
        self.autosave_note = None;
        self.last_autosave_fp = None;
        self.last_manual_save_fp = None;
        self.texture = None;
        self.rendered = None;
        self.error = None;
    }

    fn maybe_autosave(&mut self, pointer_down: bool) {
        if pointer_down
            || self.clip_drag.is_some()
            || self.suppress_auto_clip
            || (self.timeline.is_empty() && self.media.is_empty())
        {
            return;
        }
        let fp = self.project_fingerprint();
        if self.last_autosave_fp.as_ref() == Some(&fp) {
            return;
        }
        let snapshot = self.build_project_snapshot();
        if let Some(path) = self.project_path.clone() {
            if crate::project::save_project(&path, &snapshot).is_ok() {
                self.save_preview_thumbnail_for(&path, None);
                self.last_autosave_fp = Some(fp);
                self.autosave_note = Some("Auto-guardado".to_owned());
                crate::project::clear_pending_recovery();
                self.pending_recovery = None;
            }
        } else if let Some(draft) = crate::project::autosave_draft_path() {
            if crate::project::save_project(&draft, &snapshot).is_ok() {
                self.save_preview_thumbnail_for(&draft, None);
                crate::project::record_pending_recovery(&draft);
                self.last_autosave_fp = Some(fp);
                self.autosave_note = Some("Auto-guardado".to_owned());
            }
        }
    }

    fn emergency_save_on_exit(&mut self) {
        if self.emergency_saved_on_close {
            return;
        }
        self.emergency_saved_on_close = true;
        if let (Some(lw), Some(iw), Some(th)) =
            (self.library_width, self.inspector_width, self.timeline_height)
        {
            crate::project::save_workspace_layout(crate::project::WorkspaceLayout {
                library_width: lw,
                inspector_width: iw,
                timeline_height: th,
            });
        }
        if self.timeline.is_empty() && self.media.is_empty() {
            return;
        }
        let snapshot = self.build_project_snapshot();
        let fp = self.project_fingerprint();
        if let Some(path) = self.project_path.clone() {
            if self.last_autosave_fp.as_ref() != Some(&fp)
                && crate::project::save_project(&path, &snapshot).is_ok()
            {
                if let Some((w, h, rgba)) = self.capture_current_preview_rgba() {
                    let _ = crate::project::save_project_thumbnail(&path, w, h, &rgba);
                }
                crate::project::clear_pending_recovery();
                return;
            }
            if self.last_autosave_fp.as_ref() == Some(&fp) {
                return;
            }
        }
        let stem = self
            .project_path
            .as_ref()
            .and_then(|p| p.file_stem())
            .or_else(|| self.media.first().and_then(|m| m.path.file_stem()))
            .map(|s| s.to_string_lossy().into_owned());
        if let Some(em_path) = crate::project::emergency_save_path(stem.as_deref()) {
            if crate::project::save_project(&em_path, &snapshot).is_ok() {
                if let Some((w, h, rgba)) = self.capture_current_preview_rgba() {
                    let _ = crate::project::save_project_thumbnail(&em_path, w, h, &rgba);
                }
                crate::project::record_recent_project(&em_path);
                crate::project::record_pending_recovery(&em_path);
                crate::project::prune_old_emergency_saves(8);
            }
        }
    }

    fn save_project(&mut self, save_as: bool) {
        let chosen = if !save_as {
            self.project_path.clone()
        } else {
            None
        };
        let path = match chosen {
            Some(p) => p,
            None => {
                let default_name = self
                    .project_path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .or_else(|| {
                        self.media
                            .first()
                            .and_then(|m| m.path.file_stem())
                            .map(|s| format!("{}.rdji", s.to_string_lossy()))
                    })
                    .unwrap_or_else(|| "proyecto.rdji".to_owned());
                let Some(picked) = rfd::FileDialog::new()
                    .add_filter("Proyecto ReverseDJI", &["rdji"])
                    .set_file_name(&default_name)
                    .save_file()
                else {
                    return;
                };
                if picked
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("rdji"))
                {
                    picked
                } else {
                    picked.with_extension("rdji")
                }
            }
        };

        let snapshot = self.build_project_snapshot();
        let fp = self.project_fingerprint();
        match crate::project::save_project(&path, &snapshot) {
            Ok(()) => {
                crate::project::record_recent_project(&path);
                crate::project::clear_pending_recovery();
                self.recent_projects = crate::project::load_recent_projects();
                self.pending_recovery = None;
                self.project_path = Some(path.clone());
                self.save_preview_thumbnail_for(&path, None);
                self.last_autosave_fp = Some(fp.clone());
                self.last_manual_save_fp = Some(fp);
                self.autosave_note = Some("Guardado".to_owned());
                self.export_message = Some(format!("Proyecto guardado · {}", name(&path)));
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("Error al guardar proyecto · {err:#}"));
            }
        }
    }

    fn open_project_dialog(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Proyecto ReverseDJI", &["rdji"])
            .pick_file()
        {
            self.open_project(ctx, path);
        }
    }

    fn open_project(&mut self, ctx: &egui::Context, path: PathBuf) {
        let saved = match crate::project::load_project(&path) {
            Ok(p) => p,
            Err(err) => {
                self.error = Some(format!("Error al abrir proyecto {} · {err:#}", name(&path)));
                return;
            }
        };

        if let Some(doc) = &mut self.document {
            doc.pause();
        }
        self.timeline_playing = false;
        self.pending_switch = None;
        self.scrub_time = None;
        self.loading = None;
        self.import_queue.clear();
        self.media.clear();
        self.document = None;
        self.active_doc_clip_id = None;
        self.clear_preload();
        self.scrub_exact = None;
        self.bg_layers.clear();
        self.extra_audio.clear();
        self.rendered = None;
        self.texture = None;
        self.stop_tracking();
        self.tracking_note = None;
        self.tracking_curve.clear();

        self.timeline = saved.timeline;
        self.media_folders = saved.media_folders;
        self.media_folder_map.clear();
        for (p, folder) in saved.media_folder_map {
            self.media_folder_map.insert(path_key(&p), folder);
        }
        self.active_media_folder = None;
        self.creating_media_folder = false;
        self.renaming_media_folder = None;
        self.playhead_sec = saved.playhead_sec.max(0.0);
        let min_zoom = min_timeline_zoom(self.timeline_duration());
        self.timeline_zoom = saved.timeline_zoom.clamp(min_zoom, MAX_TIMELINE_ZOOM);
        self.timeline_scroll = self
            .timeline_scroll
            .clamp(0.0, self.timeline_max_scroll() as f32);
        self.select_clip_by_index(saved.selected_clip_idx);
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.pending_undo_before = None;
        self.history_acted = true;
        self.preview_quality = saved.preview_quality;
        self.engine.select(saved.backend);
        self.export_codec = saved.export_codec;
        self.volume = saved.volume.clamp(0.0, 1.0);
        self.stitch = saved.stitch;
        self.project_path = Some(path.clone());
        crate::project::record_recent_project(&path);
        crate::project::clear_pending_recovery();
        self.pending_recovery = None;
        self.recent_projects = crate::project::load_recent_projects();
        self.error = None;

        // Collect all unique media paths from saved media bin and timeline clips;
        // missing files are kept as offline placeholders in Medios so the user can relink them.
        let mut to_load: Vec<PathBuf> = Vec::new();
        let mut offline_paths: Vec<PathBuf> = Vec::new();
        for p in saved.media_paths.into_iter().chain(
            self.timeline
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter().map(|c| c.path.clone())),
        ) {
            if p.exists() {
                if !to_load.iter().any(|existing| same_path(existing, &p)) {
                    to_load.push(p);
                }
            } else if !offline_paths.iter().any(|existing| same_path(existing, &p)) {
                offline_paths.push(p);
            }
        }
        for missing_p in &offline_paths {
            let clip_meta = self
                .timeline
                .tracks
                .iter()
                .flat_map(|t| t.clips.iter())
                .find(|c| same_path(&c.path, missing_p))
                .map(|c| (c.source_duration, c.source_frames, c.fps))
                .unwrap_or((0.0, 0, 30.0));
            let tex_name = format!("offline-poster-{}", path_key(missing_p));
            self.media.push(MediaItem {
                path: missing_p.clone(),
                kind: MediaKind::from_path(missing_p),
                poster: ctx.load_texture(
                    tex_name,
                    egui::ColorImage::new([16, 9], Color32::from_rgb(38, 22, 24)),
                    TextureOptions::LINEAR,
                ),
                poster_ready: false,
                seconds: clip_meta.0,
                frames: clip_meta.1,
                fps: clip_meta.2,
            });
        }
        self.suppress_auto_clip = !to_load.is_empty();
        for media_path in to_load {
            self.enqueue_import(ctx, media_path);
        }
        if !self.suppress_auto_clip {
            self.sync_camera_to_playhead();
        }
        let fp = self.project_fingerprint();
        self.last_autosave_fp = Some(fp.clone());
        self.last_manual_save_fp = Some(fp);
        self.autosave_note = Some("Cargado".to_owned());
        self.export_message = Some(if offline_paths.is_empty() {
            format!("Proyecto cargado · {}", name(&path))
        } else {
            format!(
                "Proyecto cargado · {} ({} archivo(s) sin conexión: clic derecho → Reasignar)",
                name(&path),
                offline_paths.len()
            )
        });
    }

    fn start_scan(&mut self, ctx: &egui::Context) {
        if self.scan_rx.is_some() {
            return;
        }
        let extra = self.extra_scan_dirs.clone();
        let (send, recv) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let found = scan_default_locations(&extra);
            let _ = send.send(found);
            ctx.request_repaint();
        });
        self.scan_rx = Some(recv);
    }

    fn open_import_modal(&mut self, ctx: &egui::Context) {
        self.import_modal_open = true;
        self.import_modal_opened_this_frame = true;
        self.import_modal_had_focus = false;
        if self.discovered.is_empty() && self.scan_rx.is_none() {
            self.start_scan(ctx);
        } else {
            self.start_preview_worker(ctx);
        }
    }

    fn start_preview_worker(&mut self, ctx: &egui::Context) {
        if self.preview_rx.is_some() {
            return;
        }
        let pending: Vec<PathBuf> = self
            .discovered
            .iter()
            .filter(|d| !self.cover_cache.contains_key(&path_key(&d.path)))
            .map(|d| d.path.clone())
            .collect();
        if pending.is_empty() {
            return;
        }
        let (send, recv) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            for path in pending {
                let preview = extract_osv_preview(&path);
                if send.send((path, preview)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        self.preview_rx = Some(recv);
    }

    fn poll_scan(&mut self, ctx: &egui::Context) {
        if let Some(recv) = &self.scan_rx {
            match recv.try_recv() {
                Ok(list) => {
                    self.discovered = list;
                    self.scan_rx = None;
                    self.start_preview_worker(ctx);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.scan_rx = None;
                }
            }
        }
        if let Some(recv) = &self.preview_rx {
            loop {
                match recv.try_recv() {
                    Ok((path, preview)) => {
                        let key = path_key(&path);
                        let entry = match preview {
                            Some(prev) => {
                                let tex = ctx.load_texture(
                                    format!("osv-cover-{}", key),
                                    egui::ColorImage::from_rgba_unmultiplied(
                                        [prev.width as usize, prev.height as usize],
                                        &prev.rgba,
                                    ),
                                    TextureOptions::LINEAR,
                                );
                                DetectedCover {
                                    texture: Some(tex),
                                    duration_secs: prev.duration_secs,
                                }
                            }
                            None => DetectedCover {
                                texture: None,
                                duration_secs: None,
                            },
                        };
                        self.cover_cache.insert(key, entry);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.preview_rx = None;
                        break;
                    }
                }
            }
        }
    }

    fn choose(&mut self, ctx: &egui::Context) -> bool {
        if let Some(files) = rfd::FileDialog::new()
            .add_filter(
                "Medios compatibles (.osv, audio)",
                &[
                    "osv", "OSV", "mp3", "MP3", "wav", "WAV", "ogg", "OGG", "m4a", "M4A", "aac",
                    "AAC", "flac", "FLAC", "opus", "OPUS", "wma", "WMA",
                ],
            )
            .add_filter("Vídeo DJI 360 (.osv)", &["osv", "OSV"])
            .add_filter(
                "Audio (.mp3, .wav, .ogg, .m4a, .flac...)",
                &[
                    "mp3", "MP3", "wav", "WAV", "ogg", "OGG", "m4a", "M4A", "aac", "AAC", "flac",
                    "FLAC", "opus", "OPUS", "wma", "WMA",
                ],
            )
            .pick_files()
        {
            let any = !files.is_empty();
            for path in files {
                self.enqueue_import(ctx, path);
            }
            return any;
        }
        false
    }

    fn choose_folder(&mut self, ctx: &egui::Context) {
        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
            if !self.extra_scan_dirs.iter().any(|d| same_path(d, &dir)) {
                self.extra_scan_dirs.push(dir.clone());
            }
            let mut found = Vec::new();
            collect_osv_in_dir(&dir, 4, &mut found);
            if found.is_empty() {
                self.error = Some(format!("No se encontraron archivos .OSV en {}", dir.display()));
            }
            self.start_scan(ctx);
        }
    }

    fn is_media_loaded(&self, path: &Path) -> bool {
        self.media.iter().any(|item| same_path(&item.path, path))
            || self
                .loading
                .as_ref()
                .is_some_and(|(loading_path, _)| same_path(loading_path, path))
            || self.import_queue.iter().any(|queued| same_path(queued, path))
    }

    fn is_media_in_timeline(&self, path: &Path) -> bool {
        self.timeline
            .tracks
            .iter()
            .any(|track| track.clips.iter().any(|clip| same_path(&clip.path, path)))
    }

    fn enqueue_path_or_dir(&mut self, ctx: &egui::Context, path: PathBuf) {
        if is_project_file(&path) {
            self.open_project(ctx, path);
        } else if path.is_dir() {
            if !self.extra_scan_dirs.iter().any(|d| same_path(d, &path)) {
                self.extra_scan_dirs.push(path.clone());
            }
            let mut found = Vec::new();
            collect_osv_in_dir(&path, 4, &mut found);
            found.sort_by(|a, b| a.path.cmp(&b.path));
            if found.is_empty() {
                self.error = Some(format!(
                    "No se encontraron archivos .OSV en {}",
                    path.display()
                ));
            } else {
                for item in found {
                    if !self.is_media_loaded(&item.path) {
                        self.enqueue_import(ctx, item.path);
                    }
                }
            }
            self.start_scan(ctx);
        } else if is_osv_file(&path) || crate::timeline::is_audio_path(&path) {
            self.enqueue_import(ctx, path);
        } else {
            self.error = Some(format!(
                "{} · Solo se admiten archivos .OSV, audio (.mp3, .wav, .m4a, .ogg, .flac…) o carpetas",
                name(&path)
            ));
        }
    }

    fn enqueue_import(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.loading.is_none() {
            self.load(ctx, path);
        } else if !self.import_queue.iter().any(|queued| same_path(queued, &path))
            && !self
                .loading
                .as_ref()
                .is_some_and(|(loading_path, _)| same_path(loading_path, &path))
        {
            self.import_queue.push_back(path);
        }
    }

    fn clear_preload(&mut self) {
        self.preloaded_doc = None;
        self.preloading = None;
    }

    fn enqueue_scrub_strip(&mut self, ctx: &egui::Context, path: PathBuf, source: Source) {
        let pk = path_key(&path);
        if self.scrub_strips.contains_key(&pk)
            || self
                .scrub_strip_active
                .as_ref()
                .is_some_and(|(active_pk, _)| active_pk == &pk)
            || self
                .scrub_strip_queue
                .iter()
                .any(|(queued, _)| path_key(queued) == pk)
        {
            return;
        }
        self.scrub_strip_queue.push_back((path, source));
        self.pump_scrub_strip_queue(ctx);
    }

    fn pump_scrub_strip_queue(&mut self, ctx: &egui::Context) {
        // Defer background FFmpeg NVDEC scrub-strip extraction while live playback is active
        // so it does not compete with the live video decoder + GPU renderer for VRAM/CUDA slots.
        if self.scrub_strip_active.is_some() || self.timeline_playing {
            return;
        }
        let Some((path, source)) = self.scrub_strip_queue.pop_front() else {
            return;
        };
        let pk = path_key(&path);
        if self.scrub_strips.contains_key(&pk) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let wake_ctx = ctx.clone();
        let _ = thread::Builder::new()
            .name("scrub-strip".into())
            .spawn(move || {
                let _ = source.extract_scrub_strip_progressive(
                    &path,
                    crate::playback::next_frame_token,
                    |strip| {
                        let ok = tx.send(strip).is_ok();
                        if ok {
                            wake_ctx.request_repaint();
                        }
                        ok
                    },
                );
                wake_ctx.request_repaint();
            });
        self.scrub_strip_active = Some((pk, rx));
    }

    fn poll_scrub(&mut self, ctx: &egui::Context) {
        if let Some(res) = self.scrub_worker.poll_latest() {
            if let Some(existing) = self.scrub_strips.get_mut(&res.path_key) {
                if existing.lenses[0].dimensions == res.lenses[0].dimensions {
                    Arc::make_mut(existing).merge_frame(
                        res.frame,
                        res.video_frame.clone(),
                        res.token,
                    );
                }
            }
            self.scrub_exact = Some(res);
            if self.scrub_time.is_some()
                || (self.timeline_playing && self.playback_speed > 1.05)
            {
                self.rendered = None;
            }
        }
        let mut latest_strip: Option<ScrubStrip> = None;
        let mut finished = false;
        let mut active_pk: Option<String> = None;
        if let Some((pk, rx)) = &self.scrub_strip_active {
            active_pk = Some(pk.clone());
            loop {
                match rx.try_recv() {
                    Ok(strip) => latest_strip = Some(strip),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
        }
        if let (Some(pk), Some(strip)) = (active_pk, latest_strip) {
            const MAX_SCRUB_STRIP_BYTES: usize = 240 * 1024 * 1024;
            self.scrub_strips.insert(pk.clone(), Arc::new(strip));
            self.scrub_strip_order.retain(|k| k != &pk);
            self.scrub_strip_order.push_back(pk);
            let mut total_bytes: usize =
                self.scrub_strips.values().map(|s| s.byte_size()).sum();
            while total_bytes > MAX_SCRUB_STRIP_BYTES && self.scrub_strip_order.len() > 1 {
                if let Some(oldest) = self.scrub_strip_order.pop_front() {
                    if let Some(removed) = self.scrub_strips.remove(&oldest) {
                        total_bytes = total_bytes.saturating_sub(removed.byte_size());
                    }
                }
            }
            if self.scrub_time.is_some()
                || (self.timeline_playing && self.playback_speed > 1.05)
            {
                self.rendered = None;
            }
        }
        if finished {
            self.scrub_strip_active = None;
            self.pump_scrub_strip_queue(ctx);
        }
    }

    /// Updates live playhead scrubbing without blocking the UI thread:
    /// uses instant keyframe scrub strips / cached frames at 60–120 FPS and refines
    /// exact frames asynchronously via the single-thread latest-wins `ScrubWorker`.
    fn request_live_scrub(&mut self, timeline_sec: f64, ctx: &egui::Context) {
        let clamped = timeline_sec.clamp(0.0, self.timeline_duration());
        self.scrub_time = Some(clamped);
        self.camera_free_look = false;
        self.sync_camera_at(clamped);
        let visible: Vec<TimelineClip> = self
            .timeline
            .visible_clips_at(clamped)
            .into_iter()
            .map(|(_, c)| c.clone())
            .collect();
        for layer in &visible {
            let pk = path_key(&layer.path);
            if !self.scrub_strips.contains_key(&pk) {
                if let Some(src) = self.source_cache.get(&pk).cloned().or_else(|| {
                    self.document
                        .as_ref()
                        .filter(|d| same_path(&d.path, &layer.path))
                        .map(|d| d.source.clone())
                }) {
                    self.enqueue_scrub_strip(ctx, layer.path.clone(), src);
                }
            }
        }
        if let Some(clip) = visible.last() {
            let target_f = clip.source_frame_at(clamped);
            let pk = path_key(&clip.path);
            let has_doc_exact = self.document.as_ref().is_some_and(|d| {
                same_path(&d.path, &clip.path) && d.cached_frame(target_f).is_some()
            });
            let has_scrub_exact = self
                .scrub_exact
                .as_ref()
                .is_some_and(|e| e.path_key == pk && e.frame.abs_diff(target_f) <= 1);
            if !has_doc_exact && !has_scrub_exact {
                let source = self.source_cache.get(&pk).cloned().or_else(|| {
                    self.document
                        .as_ref()
                        .filter(|d| same_path(&d.path, &clip.path))
                        .map(|d| d.source.clone())
                });
                if let Some(source) = source {
                    let strip_dist = self
                        .scrub_strips
                        .get(&pk)
                        .and_then(|s| s.nearest(target_f))
                        .map(|(f, _, _)| f.abs_diff(target_f));
                    let should_refine = match strip_dist {
                        None => self.last_scrub_submit.elapsed() >= Duration::from_millis(60),
                        Some(dist) => {
                            dist > 2
                                && self.last_scrub_submit.elapsed() >= Duration::from_millis(120)
                        }
                    };
                    if should_refine {
                        self.last_scrub_submit = Instant::now();
                        self.scrub_worker.submit(
                            ScrubRequest {
                                path: clip.path.clone(),
                                path_key: pk,
                                source,
                                frame: target_f,
                            },
                            ctx,
                        );
                    }
                }
            }
        }
    }

    fn load(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.load_at_frame(ctx, path, 0);
    }

    fn load_at_frame(&mut self, ctx: &egui::Context, path: PathBuf, start_frame: u32) {
        if self.loading.is_some() {
            return;
        }
        self.error = None;
        self.scrub_time = None;
        if let Some(doc) = &mut self.document {
            doc.pause();
        }
        if crate::timeline::is_audio_path(&path) {
            let (send, receive) = mpsc::channel();
            let worker_path = path.clone();
            let ctx = ctx.clone();
            thread::spawn(move || {
                let res = crate::waveform::AudioWaveform::extract_with_duration(&worker_path).and_then(
                    |(waveform, duration)| {
                        anyhow::ensure!(
                            duration > 0.01,
                            "El archivo de audio está vacío o no contiene una pista de audio válida"
                        );
                        Ok(LoadedMedia::Audio {
                            path: worker_path,
                            duration,
                            waveform,
                        })
                    },
                );
                let _ = send.send(res);
                ctx.request_repaint();
            });
            self.loading = Some((path, receive));
            return;
        }
        let cached_source = self.source_cache.get(&path_key(&path)).cloned();
        let (send, receive) = mpsc::channel();
        let worker_path = path.clone();
        let quality = self.preview_quality;
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = send.send(
                Document::open_at_frame(
                    worker_path,
                    cached_source,
                    quality,
                    start_frame,
                    false,
                    &ctx,
                )
                .map(LoadedMedia::Video),
            );
            ctx.request_repaint();
        });
        self.loading = Some((path, receive));
    }

    fn poll_preload(&mut self) {
        let result = match &self.preloading {
            Some((_, rx)) => match rx.try_recv() {
                Ok(res) => Some(res),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => None,
            },
            None => return,
        };
        let (key, _) = self.preloading.take().unwrap();
        if let Some(Ok(doc)) = result {
            self.source_cache
                .entry(path_key(&doc.path))
                .or_insert_with(|| doc.source.clone());
            if self.timeline_playing && key.quality == self.preview_quality {
                self.preloaded_doc = Some(PreloadedDoc { key, document: doc });
            }
        }
    }

    fn next_upcoming_transition(
        &self,
        from_t: f64,
        current_clip_id: Option<u64>,
    ) -> Option<(f64, TimelineClip)> {
        const LOOKAHEAD_SECS: f64 = 2.5;
        let segs = self.timeline.segments();
        for seg in segs {
            if seg.start <= from_t + 1e-4 {
                continue;
            }
            if seg.start - from_t > LOOKAHEAD_SECS {
                break;
            }
            if let Some((_, clip)) = seg.clip {
                if Some(clip.id) != current_clip_id {
                    return Some((seg.start, clip));
                }
            }
        }
        None
    }

    fn maybe_preload_next_clip(&mut self, ctx: &egui::Context) {
        if !self.timeline_playing || self.loading.is_some() || self.scrub_time.is_some() {
            return;
        }
        let Some((cut_t, next_clip)) =
            self.next_upcoming_transition(self.playhead_sec, self.active_doc_clip_id)
        else {
            return;
        };
        let start_frame = next_clip.source_frame_at(cut_t);
        // Skip preload when the cut is a contiguous split inside the exact same already-open file
        if let (Some(doc), Some(cur_id)) = (&self.document, self.active_doc_clip_id) {
            if same_path(&doc.path, &next_clip.path) {
                if let Some((_, _, cur_clip)) = self.timeline.find_clip(cur_id) {
                    let cur_end_frame = cur_clip.source_frame_at(cut_t);
                    if cur_end_frame.abs_diff(start_frame) <= 2 {
                        return;
                    }
                }
            }
        }
        let key = PreloadKey {
            clip_id: next_clip.id,
            path_key: path_key(&next_clip.path),
            start_frame,
            quality: self.preview_quality,
        };
        if self.preloaded_doc.as_ref().is_some_and(|p| p.key == key)
            || self.preloading.as_ref().is_some_and(|(k, _)| *k == key)
        {
            return;
        }
        self.preloaded_doc = None;
        let cached_source = self.source_cache.get(&key.path_key).cloned();
        let worker_path = next_clip.path.clone();
        let quality = self.preview_quality;
        let wake_ctx = ctx.clone();
        let (send, recv) = mpsc::channel();
        thread::spawn(move || {
            let res = Document::open_at_frame(
                worker_path,
                cached_source,
                quality,
                start_frame,
                true,
                &wake_ctx,
            );
            let _ = send.send(res);
            wake_ctx.request_repaint();
        });
        self.preloading = Some((key, recv));
    }

    fn set_preview_quality(&mut self, quality: PreviewQuality, ctx: &egui::Context) {
        if self.preview_quality == quality {
            return;
        }
        self.preview_quality = quality;
        self.rendered = None;
        self.clear_preload();
        self.bg_layers.clear();
        if let Some(doc) = &mut self.document {
            if let Err(err) = doc.set_preview_quality(quality, ctx) {
                self.error = Some(format!("{err:#}"));
            }
        }
    }

    // Only initialize new clips. Never override a user edit or a saved project.
    fn init_clip_profile(&mut self, id: u64, mode: Option<i32>) {
        if mode == Some(19) && let Some((_, _, clip)) = self.timeline.find_clip_mut(id) {
            let image = &mut clip.edits.image;
            if let Some(path) = crate::lut3d::osmo_profile() {
                image.lut_path = Some(path.to_owned());
            } else {
                image.dlog_m_recovery = true;
            }
        }
    }

    fn poll_load(&mut self, ctx: &egui::Context) {
        let Some((_, receive)) = &self.loading else {
            return;
        };
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(anyhow::anyhow!("La carga se interrumpió")),
        };
        let (path, _) = self.loading.take().unwrap();
        match result {
            Ok(LoadedMedia::Audio {
                path: audio_path,
                duration,
                waveform,
            }) => {
                let fps = 30.0_f64;
                let frames = (duration * fps).round().max(1.0) as u32;
                let pk = path_key(&audio_path);
                self.waveforms.insert(pk.clone(), waveform.map(Arc::new));
                let existing_idx = self
                    .media
                    .iter()
                    .position(|item| same_path(&item.path, &audio_path));
                if let Some(i) = existing_idx {
                    let item = &mut self.media[i];
                    item.kind = MediaKind::Audio;
                    item.poster_ready = true;
                    item.seconds = duration;
                    item.frames = frames;
                    item.fps = fps;
                } else {
                    let tex_name = format!("audio-poster-{pk}");
                    let poster = ctx.load_texture(
                        tex_name,
                        egui::ColorImage::new([4, 4], Color32::from_rgb(13, 46, 86)),
                        TextureOptions::LINEAR,
                    );
                    self.media.push(MediaItem {
                        path: audio_path.clone(),
                        kind: MediaKind::Audio,
                        poster,
                        poster_ready: true,
                        seconds: duration,
                        frames,
                        fps,
                    });
                    if let Some(active_folder) = &self.active_media_folder {
                        self.media_folder_map
                            .entry(pk)
                            .or_insert_with(|| active_folder.clone());
                    }
                }
                if self.timeline.is_empty() && !self.suppress_auto_clip {
                    let audio_track = self.timeline.ensure_audio_track();
                    let cid = self.timeline.add_clip(
                        audio_track,
                        audio_path,
                        duration,
                        frames,
                        fps,
                        Some(0.0),
                    );
                    if self.selected_clip_id.is_none() {
                        self.selected_clip_id = cid;
                    }
                    self.history_acted = true;
                }
            }
            Ok(LoadedMedia::Video(mut document)) => {
                self.source_cache
                    .entry(path_key(&document.path))
                    .or_insert_with(|| document.source.clone());
                self.enqueue_scrub_strip(ctx, document.path.clone(), document.source.clone());
                let timing = document.source.timing;
                let fps = (1.0 / timing.seconds(1)).max(1.0);
                let seconds = timing.seconds(timing.frames);
                let existing_idx = self
                    .media
                    .iter()
                    .position(|item| same_path(&item.path, &document.path));
                let needs_poster = existing_idx.is_none_or(|i| !self.media[i].poster_ready);
                if needs_poster {
                    let size = [192, 108];
                    let pixels = self.engine.render_rgba(
                        &document.clip,
                        document.frame_token,
                        Camera::default(),
                        Rotation::IDENTITY,
                        self.stitch,
                        size[0],
                        size[1],
                    );
                    let tex_name = format!(
                        "clip-poster-{}-{}",
                        path_key(&document.path),
                        document.frame_token
                    );
                    let kind = MediaKind::from_path(&document.path);
                    let poster = ctx.load_texture(
                        tex_name,
                        egui::ColorImage::from_rgba_unmultiplied(size, &pixels),
                        TextureOptions::LINEAR,
                    );
                    if let Some(i) = existing_idx {
                        let item = &mut self.media[i];
                        item.kind = kind;
                        item.poster = poster;
                        item.poster_ready = true;
                        item.seconds = seconds;
                        item.frames = timing.frames;
                        item.fps = fps;
                    } else {
                        self.media.push(MediaItem {
                            path: document.path.clone(),
                            kind,
                            poster,
                            poster_ready: true,
                            seconds,
                            frames: timing.frames,
                            fps,
                        });
                        if let Some(active_folder) = &self.active_media_folder {
                            self.media_folder_map
                                .entry(path_key(&document.path))
                                .or_insert_with(|| active_folder.clone());
                        }
                    }
                }
                if document.source.has_audio {
                    self.start_waveform(ctx, document.path.clone());
                } else {
                    self.waveforms.entry(path_key(&document.path)).or_insert(None);
                }

                let pending = self.pending_switch.take();
                if let Some(sw) = pending.filter(|sw| same_path(&sw.path, &document.path)) {
                    if sw.source_frame != document.frame {
                        let _ = document.seek(sw.source_frame, ctx);
                    }
                    self.active_doc_clip_id = Some(sw.clip_id);
                    if sw.resume_play && self.timeline_playing && document.seek_to.is_none() {
                        document.start_preloaded();
                    }
                    self.document = Some(document);
                    self.stop_tracking();
                    self.rendered = None;
                    if sw.resume_play && self.timeline_playing {
                        if let Some(doc) = &mut self.document {
                            if !doc.playing {
                                let _ = doc.toggle(ctx);
                            }
                        }
                    }
                } else {
                    // Add first imported clip to V1 automatically when the timeline is still empty
                    if self.timeline.is_empty() && !self.suppress_auto_clip {
                        let cid = self.timeline.add_clip(
                            0,
                            document.path.clone(),
                            seconds,
                            timing.frames,
                            fps,
                            None,
                        );
                        if let Some(id) = cid {
                            self.init_clip_profile(id, document.source.color_mode);
                        }
                        if self.selected_clip_id.is_none() {
                            self.selected_clip_id = cid;
                        }
                        if self.active_doc_clip_id.is_none() {
                            self.active_doc_clip_id = cid;
                        }
                        self.history_acted = true;
                    }
                    self.document = Some(document);
                    self.stop_tracking();
                    self.tracking_note = None;
                    self.tracking_curve.clear();
                    self.sync_camera_to_playhead();
                    self.rendered = None;
                }
            }
            Err(error) => {
                self.pending_switch = None;
                self.timeline_playing = false;
                self.error = Some(format!("{} · {error:#}", name(&path)));
            }
        }
        if self.loading.is_none() {
            if let Some(next_path) = self.import_queue.pop_front() {
                self.load(ctx, next_path);
            } else if self.suppress_auto_clip {
                self.suppress_auto_clip = false;
                self.seek_timeline(self.playhead_sec, ctx);
                let fp = self.project_fingerprint();
                self.last_autosave_fp = Some(fp.clone());
                self.last_manual_save_fp = Some(fp);
            }
        }
    }

    fn current_clip(&self) -> Option<&TimelineClip> {
        if let Some(id) = self.selected_clip_id {
            if let Some((_, _, clip)) = self.timeline.find_clip(id) {
                return Some(clip);
            }
        }
        self.timeline.active_clip_at(self.playhead_sec).map(|(_, c)| c)
    }

    fn current_edits(&self) -> &ClipEdits {
        self.current_clip()
            .map(|c| &c.edits)
            .unwrap_or(&self.fallback_edits)
    }

    fn current_edits_mut(&mut self) -> &mut ClipEdits {
        let target_id = self
            .selected_clip_id
            .filter(|id| self.timeline.find_clip(*id).is_some())
            .or_else(|| {
                self.timeline
                    .active_clip_at(self.playhead_sec)
                    .map(|(_, c)| c.id)
            });
        if let Some(id) = target_id {
            if let Some((_, _, clip)) = self.timeline.find_clip_mut(id) {
                return &mut clip.edits;
            }
        }
        &mut self.fallback_edits
    }

    fn correction(&self) -> Rotation {
        let stab = self.current_edits().stabilization;
        self.document
            .as_ref()
            .and_then(|doc| {
                doc.source
                    .motion
                    .as_ref()
                    .map(|motion| motion.correction(doc.frame, stab))
            })
            .unwrap_or(Rotation::IDENTITY)
    }

    fn ratio(&self) -> f32 {
        if self.camera.panorama {
            2.0
        } else {
            let idx = self.current_edits().aspect_index.min(4);
            [16.0 / 9.0, 9.0 / 16.0, 1.0, 4.0 / 3.0, 21.0 / 9.0][idx]
        }
    }

    fn stop_tracking(&mut self) {
        self.tracker = None;
        self.selecting = false;
        self.selection_start = None;
    }

    pub(super) fn playhead_clip(&self) -> Option<&TimelineClip> {
        let t = self.playhead_sec;
        self.selected_clip_id
            .and_then(|id| self.timeline.find_clip(id).map(|(_, _, c)| c))
            .filter(|c| t >= c.timeline_start - 1e-4 && t <= c.timeline_end() + 1e-4)
            .or_else(|| self.timeline.active_clip_at(t).map(|(_, c)| c))
    }

    pub(super) fn current_clip_source_frame(&self) -> Option<(u64, u32, f64)> {
        let clip = self.playhead_clip()?;
        Some((clip.id, clip.source_frame_at(self.playhead_sec), clip.fps))
    }

    pub(super) fn active_keyframe_for_clip(&self, clip: &TimelineClip) -> Option<u32> {
        let keyframe_tl_time = |kf: u32| -> f64 {
            clip.timeline_start + (f64::from(kf) / clip.fps - clip.in_time)
        };
        if let Some((sid, skf)) = self.selected_keyframe {
            if sid == clip.id && clip.edits.keyframes.contains_key(&skf) {
                let tol = (1.5 / clip.fps).max(0.05);
                if (self.playhead_sec - keyframe_tl_time(skf)).abs() <= tol {
                    return Some(skf);
                }
            }
        }
        let tol = (0.8 / clip.fps).max(0.025);
        clip.edits
            .keyframes
            .keys()
            .filter_map(|&kf| {
                let dt = (self.playhead_sec - keyframe_tl_time(kf)).abs();
                (dt <= tol).then_some((kf, dt))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(kf, _)| kf)
    }

    pub(super) fn add_or_update_keyframe_at_playhead(&mut self) {
        let Some((clip_id, frame, _)) = self.current_clip_source_frame() else {
            return;
        };
        let target = self
            .timeline
            .find_clip(clip_id)
            .and_then(|(_, _, clip)| self.active_keyframe_for_clip(clip))
            .unwrap_or(frame);
        let cam = self.camera;
        if let Some((_, _, clip)) = self.timeline.find_clip_mut(clip_id) {
            clip.edits.keyframes.insert(target, cam);
            self.selected_clip_id = Some(clip_id);
            self.selected_keyframe = Some((clip_id, target));
            self.camera_free_look = false;
            self.rendered = None;
        }
    }

    pub(super) fn toggle_keyframe_at_playhead(&mut self) {
        let Some((clip_id, frame, _)) = self.current_clip_source_frame() else {
            return;
        };
        let existing = self
            .timeline
            .find_clip(clip_id)
            .and_then(|(_, _, clip)| self.active_keyframe_for_clip(clip));
        let cam = self.camera;
        if let Some((_, _, clip)) = self.timeline.find_clip_mut(clip_id) {
            self.selected_clip_id = Some(clip_id);
            if let Some(kf) = existing {
                clip.edits.keyframes.remove(&kf);
                if self.selected_keyframe == Some((clip_id, kf)) {
                    self.selected_keyframe = None;
                }
            } else {
                clip.edits.keyframes.insert(frame, cam);
                self.selected_keyframe = Some((clip_id, frame));
            }
            self.camera_free_look = false;
            self.rendered = None;
        }
    }

    pub(super) fn move_keyframe_to_time(
        &mut self,
        clip_id: u64,
        current_frame: u32,
        camera: Camera,
        timeline_sec: f64,
    ) -> Option<u32> {
        let (_, _, clip) = self.timeline.find_clip_mut(clip_id)?;
        let clamped_t = timeline_sec.clamp(clip.timeline_start, clip.timeline_end());
        let min_frame = (clip.in_time * clip.fps + 1e-4).floor().max(0.0) as u32;
        let max_frame = (clip.out_time * clip.fps + 1e-4)
            .floor()
            .max(f64::from(min_frame))
            .min(f64::from(clip.source_frames.saturating_sub(1))) as u32;
        let desired = clip.source_frame_at(clamped_t).clamp(min_frame, max_frame);
        if desired == current_frame {
            return Some(current_frame);
        }
        // Never overwrite another existing keyframe when dragging past it.
        let mut target = None;
        if !clip.edits.keyframes.contains_key(&desired) {
            target = Some(desired);
        } else {
            let max_delta = (desired - min_frame).max(max_frame - desired);
            for delta in 1..=max_delta {
                let candidates = if desired >= current_frame {
                    [desired.checked_add(delta), desired.checked_sub(delta)]
                } else {
                    [desired.checked_sub(delta), desired.checked_add(delta)]
                };
                for cand in candidates.into_iter().flatten() {
                    if cand >= min_frame
                        && cand <= max_frame
                        && (cand == current_frame || !clip.edits.keyframes.contains_key(&cand))
                    {
                        target = Some(cand);
                        break;
                    }
                }
                if target.is_some() {
                    break;
                }
            }
        }
        let target = target?;
        if target != current_frame {
            clip.edits.keyframes.remove(&current_frame);
            clip.edits.keyframes.insert(target, camera);
        }
        self.selected_clip_id = Some(clip_id);
        self.selected_keyframe = Some((clip_id, target));
        if !self.camera_free_look && !self.timeline_playing {
            self.sync_camera_to_playhead();
        }
        self.rendered = None;
        Some(target)
    }

    pub(super) fn select_and_seek_keyframe(&mut self, clip_id: u64, kf: u32, ctx: &egui::Context) {
        let Some((tl_t, cam)) = self.timeline.find_clip(clip_id).and_then(|(_, _, clip)| {
            clip.edits.keyframes.get(&kf).map(|c| {
                let src_t = f64::from(kf) / clip.fps;
                let tl_t = clip.timeline_start + (src_t - clip.in_time).max(0.0);
                (tl_t, *c)
            })
        }) else {
            return;
        };
        self.selected_clip_id = Some(clip_id);
        self.selected_keyframe = Some((clip_id, kf));
        self.seek_timeline(tl_t, ctx);
        self.selected_clip_id = Some(clip_id);
        self.selected_keyframe = Some((clip_id, kf));
        self.camera = cam;
        self.rendered = None;
    }

    pub(super) fn sync_camera_at(&mut self, timeline_sec: f64) {
        let clip = if self.timeline_playing {
            self.timeline
                .active_clip_at(timeline_sec)
                .map(|(_, c)| c.clone())
        } else {
            self.current_clip()
                .filter(|c| {
                    timeline_sec >= c.timeline_start - 1e-4
                        && timeline_sec <= c.timeline_end() + 1e-4
                })
                .cloned()
                .or_else(|| {
                    self.timeline
                        .active_clip_at(timeline_sec)
                        .map(|(_, c)| c.clone())
                })
        };
        if let Some(clip) = clip {
            let frame = clip.source_frame_at(timeline_sec);
            if let Some(cam) = crate::export::interpolate_camera(
                &clip.edits.keyframes,
                frame,
                clip.edits.easing,
            ) {
                self.camera = cam;
            }
        }
    }

    fn sync_camera_to_playhead(&mut self) {
        self.sync_camera_at(self.playhead_sec);
    }

    fn advance_camera(&mut self) {
        let Some(doc) = &self.document else {
            return;
        };
        let correction = self.correction();
        if let Some(tracker) = &mut self.tracker {
            if !tracker.update(&doc.clip, &mut self.camera, correction) {
                self.stop_tracking();
                self.tracking_note = Some("Se perdió el sujeto. Vuelve a seleccionarlo.");
            } else if doc.frame % 3 == 0 {
                self.tracking_curve.insert(doc.frame, self.camera);
            }
        } else if !self.camera_free_look {
            if let Some((_, clip)) = self.timeline.active_clip_at(self.playhead_sec) {
                let frame = clip.source_frame_at(self.playhead_sec);
                if let Some(camera) = crate::export::interpolate_camera(
                    &clip.edits.keyframes,
                    frame,
                    clip.edits.easing,
                ) {
                    self.camera = camera;
                }
            } else {
                let edits = self.current_edits();
                if let Some(camera) =
                    crate::export::interpolate_camera(&edits.keyframes, doc.frame, edits.easing)
                {
                    self.camera = camera;
                }
            }
        }
    }

    fn step_time(&mut self, delta_sec: f64, ctx: &egui::Context) {
        if delta_sec == 0.0 {
            return;
        }
        self.timeline_playing = false;
        self.extra_audio.clear();
        if let Some(doc) = &mut self.document {
            doc.pause();
        }
        let total = self.timeline_duration();
        let target = (self.playhead_sec + delta_sec).clamp(0.0, total);
        self.playhead_sec = target;
        self.scrub_time = None;
        self.stop_tracking();
        if let Some((kid, kframe)) = self.selected_keyframe {
            let keep = self.timeline.find_clip(kid).is_some_and(|(_, _, c)| {
                let kf_t = c.timeline_start + (f64::from(kframe) / c.fps - c.in_time);
                (target - kf_t).abs() <= (1.5 / c.fps).max(0.05)
            });
            if !keep {
                self.selected_keyframe = None;
            }
        }
        if !self.camera_free_look {
            self.sync_camera_to_playhead();
        }
        self.rendered = None;

        let Some((_, clip)) = self.timeline.active_clip_at(target) else {
            self.pending_playhead_sync = false;
            return;
        };
        let clip = clip.clone();
        let target_frame = clip.source_frame_at(target);
        let can_seek_now = match &self.document {
            Some(doc) if doc.path == clip.path => {
                !doc.would_respawn_decoder(target_frame)
                    || (doc.seek_to.is_none()
                        && self.last_seek_spawn.elapsed() >= std::time::Duration::from_millis(140))
            }
            _ => self.loading.is_none() && self.key_step_dir == 0,
        };
        if can_seek_now {
            if self
                .document
                .as_ref()
                .is_some_and(|d| d.path == clip.path && d.would_respawn_decoder(target_frame))
            {
                self.last_seek_spawn = Instant::now();
            }
            self.pending_playhead_sync = false;
            self.seek_timeline_impl(target, !self.camera_free_look, ctx);
        } else {
            self.pending_playhead_sync = true;
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.keep_playhead_in_view();
    }

    fn start_waveform(&mut self, ctx: &egui::Context, path: PathBuf) {
        let key = path_key(&path);
        if self.waveforms.contains_key(&key) || self.waveform_in_flight.contains(&key) {
            return;
        }
        self.waveform_in_flight.insert(key);
        let tx = self.waveform_tx.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let wf = AudioWaveform::extract(&path).ok().flatten().map(Arc::new);
            let _ = tx.send((path, wf));
            ctx.request_repaint();
        });
    }

    fn poll_waveforms(&mut self) {
        while let Ok((path, wf)) = self.waveform_rx.try_recv() {
            let key = path_key(&path);
            self.waveform_in_flight.remove(&key);
            self.waveforms.insert(key, wf);
        }
    }

    fn seek_timeline(&mut self, timeline_sec: f64, ctx: &egui::Context) {
        self.seek_timeline_impl(timeline_sec, true, ctx);
    }

    fn seek_timeline_impl(&mut self, timeline_sec: f64, sync_camera: bool, ctx: &egui::Context) {
        let total = self.timeline_duration();
        let clamped = timeline_sec.clamp(0.0, total);
        self.playhead_sec = clamped;
        self.scrub_time = None;
        self.scrub_exact = None;
        self.extra_audio.clear();
        self.clear_preload();
        self.stop_tracking();
        if let Some((kid, kframe)) = self.selected_keyframe {
            let keep = self.timeline.find_clip(kid).is_some_and(|(_, _, c)| {
                let kf_t = c.timeline_start + (f64::from(kframe) / c.fps - c.in_time);
                (clamped - kf_t).abs() <= (1.5 / c.fps).max(0.05)
            });
            if !keep {
                self.selected_keyframe = None;
            }
        }

        let keep_selection = self
            .selected_clip_id
            .and_then(|id| self.timeline.find_clip(id))
            .is_some_and(|(_, _, c)| c.contains_time(clamped));
        let active = self
            .timeline
            .active_clip_at(clamped)
            .map(|(_, c)| c.clone());
        if let Some(clip) = active {
            if !keep_selection {
                self.set_single_selected_clip(Some(clip.id));
            }
            let target_frame = clip.source_frame_at(clamped);
            self.ensure_clip_loaded(&clip, target_frame, self.timeline_playing, ctx);
        } else if let Some(doc) = &mut self.document {
            doc.pause();
        }
        if sync_camera {
            self.camera_free_look = false;
            self.sync_camera_to_playhead();
        }
        self.rendered = None;
    }

    fn ensure_clip_loaded(
        &mut self,
        clip: &TimelineClip,
        source_frame: u32,
        resume_play: bool,
        ctx: &egui::Context,
    ) {
        // Fast path 1: instant (< 0.1 ms) swap from background pre-roll when ready
        let preload_hit = self.preloaded_doc.as_ref().is_some_and(|pre| {
            pre.key.quality == self.preview_quality
                && same_path(&pre.document.path, &clip.path)
                && pre.key.start_frame.abs_diff(source_frame) <= 1
        });
        if preload_hit {
            if let Some(mut pre) = self.preloaded_doc.take() {
                if let Some(old) = &mut self.document {
                    old.pause();
                }
                self.active_doc_clip_id = Some(clip.id);
                if resume_play {
                    pre.document.start_preloaded();
                } else {
                    pre.document.pause();
                }
                self.document = Some(pre.document);
                self.stop_tracking();
                self.rendered = None;
                ctx.request_repaint();
                return;
            }
        }

        // Fast path 2: reuse already-open Document for the same file
        if let Some(doc) = &mut self.document {
            if same_path(&doc.path, &clip.path) {
                self.active_doc_clip_id = Some(clip.id);
                if source_frame != doc.frame || doc.seek_to.is_some() {
                    if let Err(err) = doc.seek(source_frame, ctx) {
                        doc.pause();
                        self.timeline_playing = false;
                        self.error = Some(format!("{err:#}"));
                    }
                }
                if resume_play && !doc.playing {
                    let _ = doc.toggle(ctx);
                } else if !resume_play && doc.playing {
                    doc.pause();
                }
                return;
            }
        }
        if self.loading.is_none() {
            self.pending_switch = Some(PendingClipSwitch {
                clip_id: clip.id,
                path: clip.path.clone(),
                source_frame,
                resume_play,
            });
            self.load_at_frame(ctx, clip.path.clone(), source_frame);
        }
    }

    pub(super) fn set_preview_fullscreen(&mut self, enabled: bool, ctx: &egui::Context) {
        if self.preview_fullscreen == enabled {
            return;
        }
        self.preview_fullscreen = enabled;
        self.rendered = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(enabled));
        ctx.request_repaint();
    }

    fn toggle_playback(&mut self, ctx: &egui::Context) {
        if self.loading.is_some() {
            return;
        }
        if self.timeline_playing {
            let was_fast = self.playback_speed > 1.05;
            self.timeline_playing = false;
            self.playback_speed = 1.0;
            self.extra_audio.clear();
            self.clear_preload();
            if let Some(doc) = &mut self.document {
                doc.pause();
            }
            if was_fast {
                // Snap paused preview to the exact full-quality frame at playhead_sec.
                self.seek_timeline_impl(self.playhead_sec, !self.camera_free_look, ctx);
            }
            return;
        }

        let total = self.timeline_duration();
        if total <= 0.0 {
            return;
        }
        if self.playhead_sec >= total - 0.02 {
            self.playhead_sec = 0.0;
        }
        self.playback_speed = 1.0;
        self.camera_free_look = false;
        self.sync_camera_to_playhead();
        self.rendered = None;
        self.timeline_playing = true;
        self.last_gap_tick = Instant::now();
        if let Some((_, clip)) = self.timeline.active_clip_at(self.playhead_sec) {
            let clip = clip.clone();
            let frame = clip.source_frame_at(self.playhead_sec);
            self.ensure_clip_loaded(&clip, frame, true, ctx);
        } else if let Some(doc) = &mut self.document {
            doc.pause();
        }
        ctx.request_repaint();
    }

    pub(super) fn reset_shuttle_to_1x(&mut self, ctx: &egui::Context) {
        self.playback_speed = 1.0;
        self.last_gap_tick = Instant::now();
        self.rendered = None;
        if self.timeline_playing {
            if let Some((_, clip)) = self.timeline.active_clip_at(self.playhead_sec) {
                let clip = clip.clone();
                let nf = clip.source_frame_at(self.playhead_sec);
                self.ensure_clip_loaded(&clip, nf, true, ctx);
            } else if let Some(doc) = &mut self.document {
                doc.reset_playback_clock();
            }
        }
        ctx.request_repaint();
    }

    /// Shuttle fast-forward (`L` key):
    /// - When paused: starts playback at 1x.
    /// - When playing: cycles playback speed `1x -> 2x -> 4x -> 8x -> 1x`.
    fn press_shuttle_fast_forward(&mut self, ctx: &egui::Context) {
        if !self.timeline_playing {
            if self.loading.is_some() {
                return;
            }
            self.playback_speed = 1.0;
            self.toggle_playback(ctx);
            return;
        }
        let next_speed = if self.playback_speed < 1.5 {
            2.0
        } else if self.playback_speed < 3.0 {
            4.0
        } else if self.playback_speed < 6.0 {
            8.0
        } else {
            1.0
        };
        if next_speed <= 1.05 {
            self.reset_shuttle_to_1x(ctx);
            return;
        }
        self.playback_speed = next_speed;
        self.extra_audio.clear();
        self.clear_preload();
        if let Some(doc) = &mut self.document {
            doc.drop_audio();
            if next_speed > 2.5 {
                doc.pause();
            } else {
                doc.reset_playback_clock();
            }
        }
        self.last_gap_tick = Instant::now();
        ctx.request_repaint();
    }

    fn tick_fast_shuttle(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_gap_tick)
            .as_secs_f64()
            .min(0.08);
        self.last_gap_tick = now;
        let speed = self.playback_speed.clamp(2.0, 8.0);
        let total = self.timeline_duration();
        if total <= 0.0 {
            self.timeline_playing = false;
            self.playback_speed = 1.0;
            return;
        }
        self.playhead_sec = (self.playhead_sec + dt * speed).min(total);
        if self.playhead_sec >= total - 1e-4 {
            self.playhead_sec = total;
            self.timeline_playing = false;
            self.playback_speed = 1.0;
            self.extra_audio.clear();
            self.clear_preload();
            if let Some(doc) = &mut self.document {
                doc.pause();
            }
            self.seek_timeline_impl(total, !self.camera_free_look, ctx);
            return;
        }

        self.keep_playhead_in_view();
        if !self.camera_free_look {
            self.sync_camera_at(self.playhead_sec);
        }

        let visible: Vec<TimelineClip> = self
            .timeline
            .visible_clips_at(self.playhead_sec)
            .into_iter()
            .map(|(_, c)| c.clone())
            .collect();

        // Ensure RAM ScrubStrips are queued for every visible track (so 2+ simultaneous videos run effortlessly).
        for layer in &visible {
            let pk = path_key(&layer.path);
            if !self.scrub_strips.contains_key(&pk) {
                if let Some(src) = self.source_cache.get(&pk).cloned().or_else(|| {
                    self.document
                        .as_ref()
                        .filter(|d| same_path(&d.path, &layer.path))
                        .map(|d| d.source.clone())
                }) {
                    self.enqueue_scrub_strip(ctx, layer.path.clone(), src);
                }
            }
        }

        // At 2x, non-blockingly drain ready decoded frames from already-open decoders so crisp frames
        // are used whenever the decoder keeps up, with instant RAM ScrubStrip fallback if 2x 8K lags.
        if speed <= 2.5 {
            if let Some(top) = visible.last() {
                let tf = top.source_frame_at(self.playhead_sec);
                if let Some(doc) = &mut self.document {
                    if same_path(&doc.path, &top.path) {
                        doc.drop_audio();
                        doc.poll_to_frame_nonblocking(tf);
                    }
                }
            }
            for layer in visible.iter().take(visible.len().saturating_sub(1)) {
                if let Some(bg) = self.bg_layers.get_mut(&layer.id) {
                    bg.poll_to_nonblocking(layer.source_frame_at(self.playhead_sec));
                }
            }
        } else {
            if let Some(doc) = &mut self.document {
                if doc.playing {
                    doc.pause();
                }
            }
            for bg in self.bg_layers.values_mut() {
                bg.decoder = None;
            }
        }

        // If any top visible clip has a sparse strip (> 20 frames away, e.g. long > 2-min clip),
        // submit a single non-blocking background frame decode slightly ahead of the playhead so
        // it lands near the live position instead of in the past.
        if let Some(top) = visible.last() {
            let tf = top.source_frame_at(self.playhead_sec);
            let pk = path_key(&top.path);
            let strip_dist = self
                .scrub_strips
                .get(&pk)
                .and_then(|s| s.nearest(tf))
                .map(|(f, _, _)| f.abs_diff(tf));
            let doc_close = speed <= 2.5
                && self
                    .document
                    .as_ref()
                    .is_some_and(|d| same_path(&d.path, &top.path) && d.frame.abs_diff(tf) <= 4);
            let sparse_threshold = if speed > 2.5 { 20 } else { 12 };
            if !doc_close
                && strip_dist.is_none_or(|d| d > sparse_threshold)
                && self.last_scrub_submit.elapsed() >= Duration::from_millis(85)
            {
                if let Some(source) = self.source_cache.get(&pk).cloned().or_else(|| {
                    self.document
                        .as_ref()
                        .filter(|d| same_path(&d.path, &top.path))
                        .map(|d| d.source.clone())
                }) {
                    let lead = if speed > 2.5 {
                        (top.fps * 0.10 * speed).round() as u32
                    } else {
                        0
                    };
                    let max_f = source.timing.frames.saturating_sub(1);
                    let req_frame = tf.saturating_add(lead).min(max_f);
                    self.last_scrub_submit = Instant::now();
                    self.scrub_worker.submit(
                        ScrubRequest {
                            path: top.path.clone(),
                            path_key: pk,
                            source,
                            frame: req_frame,
                        },
                        ctx,
                    );
                }
            }
        }

        self.extra_audio.clear();
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    fn tick_timeline(&mut self, ctx: &egui::Context) {
        if self.timeline_playing && self.playback_speed > 1.05 && self.scrub_time.is_none() {
            self.tick_fast_shuttle(ctx);
            return;
        }
        let active_clip = self
            .timeline
            .active_clip_at(self.playhead_sec)
            .map(|(_, c)| c.clone());
        let track_muted = active_clip
            .as_ref()
            .and_then(|c| self.timeline.find_clip(c.id))
            .is_some_and(|(ti, _, _)| self.timeline.tracks[ti].muted);
        let clip_vol = active_clip
            .as_ref()
            .map_or(1.0, |c| c.edits.volume)
            .clamp(0.0, 2.0);
        let volume = if track_muted {
            0.0
        } else {
            (self.volume * clip_vol).clamp(0.0, 2.0)
        };

        let limit_ceiling = active_clip.as_ref().and_then(|c| {
            c.edits
                .limit_enabled
                .then(|| crate::waveform::db_to_linear(c.edits.limit_db).clamp(0.0625, 1.0))
        });
        let reverb_mix = active_clip
            .as_ref()
            .map_or(0.0, |c| c.edits.reverb_mix)
            .clamp(0.0, 1.0);

        let speed = if self.timeline_playing {
            self.playback_speed.clamp(1.0, 8.0)
        } else {
            1.0
        };
        let tick_res = self.document.as_mut().map(|doc| {
            doc.tick(
                ctx,
                self.scrub_time.is_some(),
                volume,
                limit_ceiling,
                reverb_mix,
                speed,
            )
        });
        if let Some(res) = tick_res {
            match res {
                Ok(true) => {
                    self.rendered = None;
                    let driving_clip = self
                        .active_doc_clip_id
                        .and_then(|id| self.timeline.find_clip(id).map(|(_, _, c)| c.clone()))
                        .or_else(|| active_clip.clone());
                    if let Some(clip) = driving_clip {
                        let doc_info = self.document.as_ref().and_then(|doc| {
                            (doc.path == clip.path && doc.seek_to.is_none())
                                .then(|| doc.source.timing.seconds(doc.frame))
                        });
                        if let Some(src_sec) = doc_info {
                            let tl_t = clip.timeline_start + (src_sec - clip.in_time);
                            let total = self.timeline_duration();
                            if tl_t >= clip.timeline_end() - 1e-4 && tl_t >= total - 1e-4 {
                                self.playhead_sec = total;
                                self.timeline_playing = false;
                                self.playback_speed = 1.0;
                                if let Some(doc) = &mut self.document {
                                    doc.pause();
                                }
                            } else if self.timeline_playing {
                                let clamped_t = tl_t.clamp(clip.timeline_start, total);
                                self.playhead_sec = clamped_t;
                                self.keep_playhead_in_view();
                                let next_top = self
                                    .timeline
                                    .active_clip_at(clamped_t)
                                    .map(|(_, c)| c.clone());
                                if next_top.as_ref().map(|c| c.id) != Some(clip.id) {
                                    if let Some(nc) = next_top {
                                        let nf = nc.source_frame_at(clamped_t);
                                        self.ensure_clip_loaded(&nc, nf, true, ctx);
                                    } else {
                                        self.active_doc_clip_id = None;
                                        self.last_gap_tick = Instant::now();
                                        if let Some(doc) = &mut self.document {
                                            doc.pause();
                                        }
                                    }
                                }
                            }
                        }
                    }
                    self.advance_camera();
                }
                Ok(false) => {}
                Err(error) => {
                    self.timeline_playing = false;
                    self.playback_speed = 1.0;
                    self.clear_preload();
                    self.error = Some(format!("{error:#}"));
                }
            }
        }

        // If an untrimmed clip reached its final frame and finished (doc.playing == false),
        // advance playhead cleanly to clip.timeline_end() so the next clip or gap continues playing.
        if self.timeline_playing && self.loading.is_none() && self.scrub_time.is_none() {
            let doc_ended_path = self
                .document
                .as_ref()
                .filter(|d| !d.playing && d.seek_to.is_none() && d.reached_eof())
                .map(|d| d.path.clone());
            if let Some(ended_path) = doc_ended_path {
                let driving_clip = self
                    .active_doc_clip_id
                    .and_then(|id| self.timeline.find_clip(id).map(|(_, _, c)| c.clone()))
                    .or_else(|| active_clip.clone());
                if let Some(clip) = driving_clip.filter(|c| same_path(&c.path, &ended_path)) {
                    let total = self.timeline_duration();
                    let end_t = clip.timeline_end().min(total);
                    if end_t >= total - 1e-4 {
                        self.playhead_sec = total;
                        self.timeline_playing = false;
                        self.playback_speed = 1.0;
                        self.clear_preload();
                    } else {
                        self.playhead_sec = end_t;
                        self.keep_playhead_in_view();
                        let next_top = self
                            .timeline
                            .active_clip_at(end_t)
                            .map(|(_, c)| c.clone());
                        if let Some(nc) = next_top.filter(|c| c.id != clip.id) {
                            let nf = nc.source_frame_at(end_t);
                            self.ensure_clip_loaded(&nc, nf, true, ctx);
                            self.advance_camera();
                        } else {
                            self.active_doc_clip_id = None;
                            self.last_gap_tick = Instant::now();
                        }
                        ctx.request_repaint();
                    }
                }
            }
        }

        let active_clip = self
            .timeline
            .active_clip_at(self.playhead_sec)
            .map(|(_, c)| c.clone());

        // Keep document synced when playhead steps into an overlapping track even during playback
        if self.timeline_playing && self.loading.is_none() {
            if let Some(top_now) = active_clip.as_ref() {
                let doc_matches = self.active_doc_clip_id == Some(top_now.id)
                    && self
                        .document
                        .as_ref()
                        .is_some_and(|d| same_path(&d.path, &top_now.path));
                if !doc_matches {
                    let nf = top_now.source_frame_at(self.playhead_sec);
                    self.ensure_clip_loaded(top_now, nf, true, ctx);
                }
            }
        }

        // Advance playhead across gaps where no clip is active
        if self.timeline_playing && active_clip.is_none() && self.loading.is_none() {
            let now = Instant::now();
            let dt = (now - self.last_gap_tick).as_secs_f64().min(0.1);
            self.last_gap_tick = now;
            self.playhead_sec += dt * self.playback_speed.clamp(1.0, 8.0);
            let total = self.timeline_duration();
            if self.playhead_sec >= total {
                self.playhead_sec = total;
                self.timeline_playing = false;
                self.playback_speed = 1.0;
                self.clear_preload();
            } else if let Some((_, next_clip)) = self.timeline.active_clip_at(self.playhead_sec) {
                let nc = next_clip.clone();
                let nf = nc.source_frame_at(self.playhead_sec);
                self.ensure_clip_loaded(&nc, nf, true, ctx);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            self.keep_playhead_in_view();
        } else {
            self.last_gap_tick = Instant::now();
        }
        self.maybe_preload_next_clip(ctx);
        self.sync_extra_audio();
    }

    /// Mixes audio from all additional overlapping unmuted tracks simultaneously during live playback.
    fn sync_extra_audio(&mut self) {
        let dragging_clip_time = matches!(
            self.clip_drag,
            Some(
                ClipDragMode::Move { .. }
                    | ClipDragMode::MoveGroup { .. }
                    | ClipDragMode::TrimLeft { .. }
                    | ClipDragMode::TrimRight { .. }
            )
        );
        if !self.timeline_playing
            || self.playback_speed > 1.05
            || self.scrub_time.is_some()
            || self.loading.is_some()
            || dragging_clip_time
        {
            self.extra_audio.clear();
            return;
        }
        let doc_audio_clip_id = self
            .document
            .as_ref()
            .filter(|d| d.playing && d.source.has_audio)
            .and_then(|_| self.active_doc_clip_id);
        let audible: Vec<TimelineClip> = self
            .timeline
            .audible_clips_at(self.playhead_sec)
            .into_iter()
            .map(|(_, c)| c.clone())
            .filter(|c| {
                Some(c.id) != doc_audio_clip_id
                    && !self.no_audio_paths.contains(&path_key(&c.path))
            })
            .collect();
        let needed: HashSet<u64> = audible.iter().map(|c| c.id).collect();
        self.extra_audio.retain(|id, _| needed.contains(id));

        for clip in audible {
            let src_t = clip.source_time_at(self.playhead_sec);
            let end_src = clip.out_time.min(clip.source_duration).max(src_t + 0.05);
            let mut respawn = false;
            let mut failed = false;
            if let Some(entry) = self.extra_audio.get(&clip.id) {
                if entry.audio.take_error().is_some() {
                    failed = true;
                } else if entry.path != clip.path
                    || (entry.end_src - end_src).abs() > 0.05
                    || (entry.audio.submitted() > entry.base_src + 0.25
                        && (entry.audio.position() - src_t).abs() > 0.30)
                {
                    respawn = true;
                }
            } else {
                respawn = true;
            }
            if failed {
                self.extra_audio.remove(&clip.id);
                self.no_audio_paths.insert(path_key(&clip.path));
                continue;
            }
            if respawn {
                self.extra_audio.insert(
                    clip.id,
                    ExtraAudio {
                        path: clip.path.clone(),
                        audio: Audio::start(clip.path.clone(), src_t, end_src),
                        base_src: src_t,
                        end_src,
                    },
                );
            }
            if let Some(entry) = self.extra_audio.get(&clip.id) {
                let vol = (self.volume * clip.edits.volume).clamp(0.0, 2.0);
                let limit_ceiling = clip.edits.limit_enabled.then(|| {
                    crate::waveform::db_to_linear(clip.edits.limit_db).clamp(0.0625, 1.0)
                });
                let reverb_mix = clip.edits.reverb_mix.clamp(0.0, 1.0);
                entry.audio.drive(
                    vol,
                    limit_ceiling,
                    reverb_mix,
                    (src_t + 1.5).min(entry.end_src),
                    entry.end_src,
                );
            }
        }
    }

    fn timeline_duration(&self) -> f64 {
        let tl = self.timeline.total_duration();
        if tl > 0.0 {
            tl
        } else if let Some(doc) = &self.document {
            doc.source.timing.seconds(doc.source.timing.frames)
        } else {
            0.0
        }
    }

    /// Fixed visible time span determined solely by `timeline_zoom` (independent of total clip length).
    pub(super) fn timeline_view_span(&self) -> f64 {
        let zoom = f64::from(self.timeline_zoom.clamp(0.002, MAX_TIMELINE_ZOOM));
        (TIMELINE_BASE_SPAN_SEC / zoom).max(0.25)
    }

    /// Total scrollable canvas duration: keeps right-hand breathing room without changing zoom scale.
    pub(super) fn timeline_canvas_duration(&self) -> f64 {
        let span = self.timeline_view_span();
        let content = self.timeline_duration();
        let padded = (content + (span * 0.45).max(10.0)).max(span);
        if self.clip_drag.is_some() || self.dragging_media.is_some() {
            padded.max(f64::from(self.timeline_scroll) + span)
        } else {
            padded
        }
    }

    pub(super) fn timeline_max_scroll(&self) -> f64 {
        (self.timeline_canvas_duration() - self.timeline_view_span()).max(0.0)
    }

    pub(super) fn set_timeline_zoom(&mut self, new_zoom: f32, anchor_sec: f64, anchor_frac: f64) {
        let min_z = min_timeline_zoom(self.timeline_duration());
        let clamped = new_zoom.clamp(min_z, MAX_TIMELINE_ZOOM);
        self.timeline_zoom = clamped;
        let new_span = self.timeline_view_span();
        let max_scroll = self.timeline_max_scroll();
        let desired_start = anchor_sec - anchor_frac.clamp(0.0, 1.0) * new_span;
        self.timeline_scroll = desired_start.clamp(0.0, max_scroll) as f32;
    }

    pub(super) fn fit_timeline_zoom(&mut self) {
        let dur = self.timeline_duration();
        let target_span = if dur > 0.1 {
            (dur * 1.08).max(10.0)
        } else {
            TIMELINE_BASE_SPAN_SEC
        };
        let min_z = min_timeline_zoom(dur);
        self.timeline_zoom = ((TIMELINE_BASE_SPAN_SEC / target_span) as f32).clamp(min_z, MAX_TIMELINE_ZOOM);
        self.timeline_scroll = 0.0;
    }

    pub(super) fn zoom_timeline_anchored_playhead(&mut self, new_zoom: f32) {
        let span = self.timeline_view_span();
        let start = f64::from(self.timeline_scroll);
        let frac = if self.playhead_sec >= start && self.playhead_sec <= start + span {
            (self.playhead_sec - start) / span
        } else {
            0.5
        };
        self.set_timeline_zoom(new_zoom, self.playhead_sec, frac);
    }

    fn keep_playhead_in_view(&mut self) {
        let span = self.timeline_view_span();
        let max_scroll = self.timeline_max_scroll();
        if max_scroll <= 1e-3 {
            self.timeline_scroll = 0.0;
            return;
        }
        let start = f64::from(self.timeline_scroll);
        let end = start + span;
        let margin = (span * 0.08).min(0.5);
        if self.playhead_sec < start + margin {
            self.timeline_scroll = (self.playhead_sec - margin).clamp(0.0, max_scroll) as f32;
        } else if self.playhead_sec > end - margin {
            let next = if self.timeline_playing {
                self.playhead_sec - span * 0.15
            } else {
                self.playhead_sec - span + margin
            };
            self.timeline_scroll = next.clamp(0.0, max_scroll) as f32;
        }
    }

    fn snapshot_undo_state(&self) -> UndoState {
        UndoState {
            timeline: self.timeline.clone(),
            selected_clip_id: self.selected_clip_id,
            selected_clip_ids: self.all_selected_clip_ids(),
            stitch: self.stitch,
            playhead_sec: self.playhead_sec,
        }
    }

    fn edit_state_changed(a: &UndoState, b: &UndoState) -> bool {
        a.timeline != b.timeline || a.stitch != b.stitch
    }

    fn push_undo_state(&mut self, state: UndoState) {
        if self.undo_stack.len() >= 100 {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(state);
        self.redo_stack.clear();
    }

    fn apply_undo_state(&mut self, state: UndoState, ctx: &egui::Context) {
        self.timeline = state.timeline;
        self.stitch = state.stitch;
        self.playhead_sec = state.playhead_sec.clamp(0.0, self.timeline_duration());
        self.clip_drag = None;
        self.timeline_marquee = None;
        self.pending_undo_before = None;
        self.scrub_time = None;
        self.stop_tracking();
        self.seek_timeline(self.playhead_sec, ctx);
        self.selected_clip_ids.clear();
        for id in state.selected_clip_ids {
            if self.timeline.find_clip(id).is_some() {
                self.selected_clip_ids.insert(id);
            }
        }
        if let Some(id) = state.selected_clip_id {
            if self.timeline.find_clip(id).is_some() {
                self.selected_clip_id = Some(id);
                self.selected_clip_ids.insert(id);
            } else {
                self.selected_clip_id = self.selected_clip_ids.iter().copied().min();
            }
        } else {
            self.selected_clip_id = self.selected_clip_ids.iter().copied().min();
        }
        self.history_acted = true;
        self.rendered = None;
    }

    fn undo(&mut self, ctx: &egui::Context) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            let current = self.snapshot_undo_state();
            self.redo_stack.push(current);
            self.apply_undo_state(prev, ctx);
            true
        } else {
            false
        }
    }

    fn redo(&mut self, ctx: &egui::Context) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            let current = self.snapshot_undo_state();
            self.undo_stack.push(current);
            self.apply_undo_state(next, ctx);
            true
        } else {
            false
        }
    }

    fn target_clip_at_playhead(&self) -> Option<u64> {
        self.selected_clip_id
            .filter(|id| {
                self.timeline
                    .find_clip(*id)
                    .is_some_and(|(_, _, c)| c.contains_time(self.playhead_sec))
            })
            .or_else(|| {
                self.timeline
                    .active_clip_at(self.playhead_sec)
                    .map(|(_, c)| c.id)
            })
    }

    fn split_selected_at_playhead(&mut self) -> bool {
        if let Some(id) = self.target_clip_at_playhead() {
            if let Some(right_id) = self.timeline.split_clip_at(id, self.playhead_sec) {
                self.set_single_selected_clip(Some(right_id));
                self.rendered = None;
                return true;
            }
        }
        false
    }

    fn trim_start_to_playhead(&mut self, ctx: &egui::Context) -> bool {
        let Some(id) = self.target_clip_at_playhead() else {
            return false;
        };
        let t = self.playhead_sec;
        let (track_idx, cut_start) = {
            let Some((track_idx, _, clip)) = self.timeline.find_clip(id) else {
                return false;
            };
            if t <= clip.timeline_start + 1e-4
                || t >= clip.timeline_end() - crate::timeline::MIN_CLIP_DURATION
            {
                return false;
            }
            (track_idx, clip.timeline_start)
        };
        self.timeline.trim_clip_left(id, t);
        self.trim_ghosts.push(TrimCutGhost {
            track_idx,
            start_sec: cut_start,
            end_sec: t,
            from_left: true,
            started: Instant::now(),
        });
        if crate::timeline::TimelineProject::is_main_track(track_idx) {
            if let Some((_, _, clip)) = self.timeline.find_clip(id) {
                self.playhead_sec = clip.timeline_start;
            }
        }
        self.selected_clip_id = Some(id);
        self.rendered = None;
        self.seek_timeline(self.playhead_sec, ctx);
        ctx.request_repaint();
        true
    }

    fn trim_end_to_playhead(&mut self, ctx: &egui::Context) -> bool {
        let Some(id) = self.target_clip_at_playhead() else {
            return false;
        };
        let t = self.playhead_sec;
        let (track_idx, cut_end) = {
            let Some((track_idx, _, clip)) = self.timeline.find_clip(id) else {
                return false;
            };
            if t < clip.timeline_start + crate::timeline::MIN_CLIP_DURATION
                || t >= clip.timeline_end() - 1e-4
            {
                return false;
            }
            (track_idx, clip.timeline_end())
        };
        self.timeline.trim_clip_right(id, t);
        self.trim_ghosts.push(TrimCutGhost {
            track_idx,
            start_sec: t,
            end_sec: cut_end,
            from_left: false,
            started: Instant::now(),
        });
        self.selected_clip_id = Some(id);
        self.rendered = None;
        if self.timeline.active_clip_at(self.playhead_sec).is_none() {
            self.timeline_playing = false;
            self.extra_audio.clear();
            if let Some(doc) = &mut self.document {
                doc.pause();
            }
        } else {
            self.seek_timeline(self.playhead_sec, ctx);
        }
        ctx.request_repaint();
        true
    }

    pub(super) fn copy_selected_clips(&mut self) {
        let mut ids = self.all_selected_clip_ids();
        if ids.is_empty() {
            if let Some(c) = self.current_clip() {
                ids.push(c.id);
            }
        }
        let mut copied: Vec<TimelineClip> = ids
            .into_iter()
            .filter_map(|id| self.timeline.find_clip(id).map(|(_, _, c)| c.clone()))
            .collect();
        copied.sort_by(|a, b| a.timeline_start.total_cmp(&b.timeline_start));
        if !copied.is_empty() {
            let n = copied.len();
            self.clip_clipboard = copied;
            self.export_message = Some(if n == 1 {
                "Clip copiado (Ctrl+V para pegar)".to_owned()
            } else {
                format!("{n} clips copiados (Ctrl+V para pegar)")
            });
        }
    }

    pub(super) fn paste_clipboard_clips(&mut self) {
        if self.clip_clipboard.is_empty() {
            return;
        }
        let before = self.snapshot_undo_state();
        let pasted_ids = self
            .timeline
            .paste_clips_at(&self.clip_clipboard, self.playhead_sec);
        if pasted_ids.is_empty() {
            return;
        }
        self.push_undo_state(before);
        self.history_acted = true;
        self.selected_clip_ids.clear();
        for &id in &pasted_ids {
            self.selected_clip_ids.insert(id);
        }
        self.selected_clip_id = pasted_ids.first().copied();
        let any_video = pasted_ids.iter().any(|&id| {
            self.timeline
                .find_clip(id)
                .is_some_and(|(_, _, c)| !c.is_audio_only())
        });
        if any_video {
            self.rendered = None;
        }
    }

    fn delete_selected_clip(&mut self, ctx: &egui::Context) {
        let ids = self.all_selected_clip_ids();
        if ids.is_empty() {
            return;
        }
        self.clear_clip_selection();
        let mut removed_any = false;
        for id in ids {
            if self.timeline.remove_clip(id) {
                removed_any = true;
            }
        }
        if removed_any {
            self.stop_tracking();
            let total = self.timeline.total_duration();
            if self.playhead_sec > total {
                self.playhead_sec = total;
            }
            let active = self
                .timeline
                .active_clip_at(self.playhead_sec)
                .map(|(_, c)| c.clone());
            if let Some(clip) = active {
                self.set_single_selected_clip(Some(clip.id));
                let f = clip.source_frame_at(self.playhead_sec);
                self.ensure_clip_loaded(&clip, f, false, ctx);
            } else {
                self.timeline_playing = false;
                self.extra_audio.clear();
                if let Some(doc) = &mut self.document {
                    doc.pause();
                }
            }
            self.rendered = None;
        }
    }

    /// Resolves the best available RAM-cached frame for `clip` at `target_f` without blocking UI.
    fn resolve_scrub_frame(&self, clip: &TimelineClip, target_f: u32) -> Option<(Clip, u64, Rotation)> {
        let pk = path_key(&clip.path);
        let motion = self
            .source_cache
            .get(&pk)
            .and_then(|s| s.motion.as_ref())
            .or_else(|| {
                self.bg_layers
                    .get(&clip.id)
                    .and_then(|bg| bg.source.motion.as_ref())
            })
            .or_else(|| {
                self.document
                    .as_ref()
                    .filter(|d| same_path(&d.path, &clip.path))
                    .and_then(|d| d.source.motion.as_ref())
            });

        // During 4x/8x shuttle, read strictly from the monotonic RAM ScrubStrip (when available)
        // so playback never bounces between stale decoder buffers, async scrub_exact, and strip
        // resolutions. Crucially, ALWAYS compute IMU stabilization using `actual_f` (the exact
        // source frame whose pixels are displayed), NEVER `target_f` — otherwise holding one strip
        // frame while `target_f` moves applies sawtooth IMU shake to frozen pixels!
        let prefer_strip_only =
            self.timeline_playing && self.playback_speed > 2.5 && self.scrub_time.is_none();

        let from_strip = || -> Option<(Clip, u64, u32)> {
            self.scrub_strips.get(&pk).and_then(|strip| {
                strip.nearest(target_f).map(|(actual_f, vf, tok)| {
                    (
                        Clip {
                            lenses: strip.lenses,
                            frame: vf.clone(),
                        },
                        tok,
                        actual_f,
                    )
                })
            })
        };

        let resolved: Option<(Clip, u64, u32)> = if prefer_strip_only {
            from_strip()
                .or_else(|| {
                    self.scrub_exact
                        .as_ref()
                        .filter(|e| e.path_key == pk)
                        .map(|e| {
                            (
                                Clip {
                                    lenses: e.lenses,
                                    frame: e.video_frame.clone(),
                                },
                                e.token,
                                e.frame,
                            )
                        })
                })
                .or_else(|| {
                    self.bg_layers
                        .get(&clip.id)
                        .and_then(|bg| bg.clip.as_ref().map(|c| (c.clone(), bg.frame_token, bg.frame)))
                })
                .or_else(|| {
                    self.document
                        .as_ref()
                        .filter(|d| same_path(&d.path, &clip.path))
                        .map(|d| (d.clip.clone(), d.frame_token, d.frame))
                })
        } else {
            self.document
                .as_ref()
                .filter(|d| same_path(&d.path, &clip.path))
                .and_then(|d| {
                    d.cached_frame(target_f)
                        .map(|(vf, tok)| (vf, tok, target_f))
                        .or_else(|| {
                            (d.frame.abs_diff(target_f) <= 3)
                                .then_some((&d.clip.frame, d.frame_token, d.frame))
                        })
                        .map(|(vf, tok, actual_f)| {
                            (
                                Clip {
                                    lenses: d.clip.lenses,
                                    frame: vf.clone(),
                                },
                                tok,
                                actual_f,
                            )
                        })
                })
                .or_else(|| {
                    self.bg_layers.get(&clip.id).and_then(|bg| {
                        if bg.frame.abs_diff(target_f) <= 3 {
                            bg.clip
                                .as_ref()
                                .map(|c| (c.clone(), bg.frame_token, bg.frame))
                        } else {
                            bg.history
                                .iter()
                                .rev()
                                .find(|(f, _, _)| f.abs_diff(target_f) <= 2)
                                .map(|(hist_f, vf, tok)| {
                                    (
                                        Clip {
                                            lenses: bg.source.lenses,
                                            frame: vf.clone(),
                                        },
                                        *tok,
                                        *hist_f,
                                    )
                                })
                        }
                    })
                })
                .or_else(|| {
                    self.scrub_exact
                        .as_ref()
                        .filter(|e| e.path_key == pk && e.frame.abs_diff(target_f) <= 2)
                        .map(|e| {
                            (
                                Clip {
                                    lenses: e.lenses,
                                    frame: e.video_frame.clone(),
                                },
                                e.token,
                                e.frame,
                            )
                        })
                })
                .or_else(from_strip)
                .or_else(|| {
                    self.scrub_exact
                        .as_ref()
                        .filter(|e| e.path_key == pk)
                        .map(|e| {
                            (
                                Clip {
                                    lenses: e.lenses,
                                    frame: e.video_frame.clone(),
                                },
                                e.token,
                                e.frame,
                            )
                        })
                })
                .or_else(|| {
                    self.bg_layers
                        .get(&clip.id)
                        .and_then(|bg| bg.clip.as_ref().map(|c| (c.clone(), bg.frame_token, bg.frame)))
                })
                .or_else(|| {
                    self.document
                        .as_ref()
                        .filter(|d| same_path(&d.path, &clip.path))
                        .map(|d| (d.clip.clone(), d.frame_token, d.frame))
                })
        };

        resolved.map(|(c, tok, actual_f)| {
            let rot = motion.map_or(Rotation::IDENTITY, |m| {
                m.correction(actual_f, clip.edits.stabilization)
            });
            (c, tok, rot)
        })
    }

    fn display_view(&mut self, ui: &mut Ui, space: Vec2) {
        let (area, response) =
            ui.allocate_exact_size(space.max(Vec2::splat(1.0)), Sense::click_and_drag());
        let response = response.on_hover_cursor(if self.selecting {
            CursorIcon::Crosshair
        } else {
            CursorIcon::Grab
        });
        if self.selecting {
            self.select_subject(ui, area, &response);
        } else if response.dragged() {
            if self.tracker.is_some() {
                self.stop_tracking();
            }
            let delta = response.drag_delta();
            if delta.x != 0.0 || delta.y != 0.0 {
                let speed = self.camera.fov / area.width().max(1.0);
                self.camera.turn(-delta.x * speed, delta.y * speed);
                self.camera_user_edited = true;
            }
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        if response.hovered() {
            let (scroll, zoom) = ui.input(|input| (input.smooth_scroll_delta.y, input.zoom_delta()));
            if (zoom - 1.0).abs() > 1e-3 {
                self.camera.zoom(1.0 / zoom);
                self.camera_user_edited = true;
            } else if scroll != 0.0 {
                self.camera.zoom((-scroll * 0.0022).exp());
                self.camera_user_edited = true;
            }
        }
        let sample_t = self.scrub_time.unwrap_or(self.playhead_sec);
        if !self.timeline.is_empty() && self.timeline.active_clip_at(sample_t).is_none() {
            ui.painter().rect_filled(area, 0.0, Color32::from_rgb(13, 17, 22));
            return;
        }
        let is_fast_shuttle = self.timeline_playing && self.playback_speed > 1.05;
        let max_dim = if is_fast_shuttle {
            self.preview_quality.viewport_max_dim().min(1280.0)
        } else {
            self.preview_quality.viewport_max_dim()
        };
        let scale = (max_dim / area.width().max(area.height())).min(1.0);
        let size = [
            (area.width() * scale).round().max(2.0) as usize,
            (area.height() * scale).round().max(2.0) as usize,
        ];

        // Non-blocking multi-track fast path for BOTH live playhead scrubbing AND 2x/4x/8x shuttle:
        // renders & composites ALL visible overlapping tracks from RAM strips/caches at 60+ FPS
        // without ever blocking UI on synchronous multi-track FFmpeg decoding.
        if let Some(scrub_t) = self
            .scrub_time
            .or_else(|| is_fast_shuttle.then_some(self.playhead_sec))
        {
            let stack: Vec<TimelineClip> = self
                .timeline
                .visible_clips_at(scrub_t)
                .into_iter()
                .map(|(_, c)| c.clone())
                .collect();
            if !stack.is_empty() {
                let top_idx = stack.len() - 1;
                let mut resolved_layers: Vec<(
                    usize,
                    TimelineClip,
                    Clip,
                    u64,
                    Camera,
                    Rotation,
                )> = Vec::with_capacity(stack.len());
                for (i, layer_clip) in stack.iter().enumerate() {
                    let target_f = layer_clip.source_frame_at(scrub_t);
                    if let Some((scrub_clip, scrub_tok, scrub_rot)) =
                        self.resolve_scrub_frame(layer_clip, target_f)
                    {
                        let cam = if i == top_idx {
                            self.camera
                        } else {
                            interpolate_camera(
                                &layer_clip.edits.keyframes,
                                target_f,
                                layer_clip.edits.easing,
                            )
                            .unwrap_or_default()
                        };
                        resolved_layers.push((
                            i,
                            layer_clip.clone(),
                            scrub_clip,
                            scrub_tok,
                            cam,
                            scrub_rot,
                        ));
                    }
                }

                if !resolved_layers.is_empty() {
                    let top_layer = resolved_layers.last().unwrap();
                    let bg_meta: Vec<(u64, u64, Camera, Rotation, f32, f32, f32, f32, ImageAdjustments)> =
                        resolved_layers[..resolved_layers.len() - 1]
                            .iter()
                            .map(|(_, c, _, tok, cam, rot)| {
                                (
                                    c.id,
                                    *tok,
                                    *cam,
                                    *rot,
                                    c.edits.opacity,
                                    c.edits.scale,
                                    c.edits.pos_x,
                                    c.edits.pos_y,
                                    c.edits.image.clone(),
                                )
                            })
                            .collect();
                    let layer_sig = hash_layer_stack(Some(&top_layer.1), &bg_meta);
                    let view = (
                        top_layer.3,
                        top_layer.4,
                        top_layer.5,
                        self.stitch,
                        size,
                        layer_sig,
                    );
                    if self.rendered != Some(view) {
                        let started = Instant::now();
                        let pixels = if resolved_layers.len() == 1
                            && top_layer.1.is_opaque_fullscreen()
                        {
                            self.engine.render_and_grade_rgba(
                                &top_layer.2,
                                top_layer.3,
                                top_layer.4,
                                top_layer.5,
                                self.stitch,
                                size[0],
                                size[1],
                                &top_layer.1.edits.image,
                            )
                        } else {
                            let mut canvas = vec![0_u8; size[0] * size[1] * 4];
                            for px in canvas.chunks_exact_mut(4) {
                                px[3] = 255;
                            }
                            for (_, layer_clip, scrub_clip, scrub_tok, cam, rot) in &resolved_layers
                            {
                                let (ow, oh) =
                                    overlay_dimensions(size[0], size[1], layer_clip.edits.scale);
                                let layer_rgba = self.engine.render_and_grade_rgba(
                                    scrub_clip,
                                    *scrub_tok,
                                    *cam,
                                    *rot,
                                    self.stitch,
                                    ow,
                                    oh,
                                    &layer_clip.edits.image,
                                );
                                composite_layer_over(
                                    &mut canvas,
                                    size[0],
                                    size[1],
                                    &layer_rgba,
                                    ow,
                                    oh,
                                    layer_clip.edits.pos_x,
                                    layer_clip.edits.pos_y,
                                    layer_clip.edits.opacity,
                                    4,
                                    Some(layer_clip.edits.image.mask),
                                );
                            }
                            canvas
                        };
                        self.last_render_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
                        let image = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
                        if let Some(texture) = &mut self.texture {
                            texture.set(image, TextureOptions::LINEAR);
                        } else {
                            self.texture = Some(ui.ctx().load_texture(
                                "osv-view",
                                image,
                                TextureOptions::LINEAR,
                            ));
                        }
                        self.rendered = Some(view);
                    }
                    if let Some(texture) = &self.texture {
                        ui.painter().image(
                            texture.id(),
                            area,
                            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    if self.inspector_open
                        && self.inspector_tab == 1
                        && self.image_subtab == 2
                        && self.mask_show_guide
                    {
                        if let Some(mask) = self
                            .current_clip()
                            .map(|c| c.edits.image.mask)
                            .filter(|m| m.is_active())
                        {
                            draw_mask_overlay(&ui.painter_at(area), area, mask);
                        }
                    }
                    return;
                }
                if is_fast_shuttle {
                    // Never fall through to blocking BgLayer::sync_to during 2x/4x/8x shuttle
                    // while ScrubStrip Phase 1 is warming up in the background.
                    if let Some(texture) = &self.texture {
                        ui.painter().image(
                            texture.id(),
                            area,
                            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        ui.painter().rect_filled(area, 0.0, Color32::from_rgb(13, 17, 22));
                    }
                    return;
                }
            }
        }

        let correction = self.correction();
        if self.document.is_none() {
            ui.painter().rect_filled(area, 0.0, Color32::from_rgb(13, 17, 22));
            return;
        };

        let stack: Vec<TimelineClip> = self
            .timeline
            .visible_clips_at(sample_t)
            .into_iter()
            .map(|(_, c)| c.clone())
            .collect();
        let bg_count = stack.len().saturating_sub(1);
        let bg_ids: HashSet<u64> = stack.iter().take(bg_count).map(|c| c.id).collect();
        self.bg_layers.retain(|id, _| bg_ids.contains(id));

        let mut bg_meta: Vec<(u64, u64, Camera, Rotation, f32, f32, f32, f32, ImageAdjustments)> =
            Vec::with_capacity(bg_count);
        let ctx_ref = ui.ctx();
        for layer_clip in stack.iter().take(bg_count) {
            let quality = self.preview_quality;
            if !self.bg_layers.contains_key(&layer_clip.id) {
                let cached = self.source_cache.get(&path_key(&layer_clip.path)).cloned();
                if let Ok(bg) = BgLayer::open(layer_clip.path.clone(), cached, quality) {
                    self.source_cache
                        .entry(path_key(&layer_clip.path))
                        .or_insert_with(|| bg.source.clone());
                    self.bg_layers.insert(layer_clip.id, bg);
                }
            }
            let Some(entry) = self.bg_layers.get_mut(&layer_clip.id) else {
                continue;
            };
            let target_f = layer_clip.source_frame_at(sample_t);
            let _ = entry.sync_to(target_f, quality, ctx_ref);
            let bg_cam = interpolate_camera(
                &layer_clip.edits.keyframes,
                target_f,
                layer_clip.edits.easing,
            )
            .unwrap_or_default();
            let bg_rot = entry
                .source
                .motion
                .as_ref()
                .map_or(Rotation::IDENTITY, |m| m.correction(target_f, layer_clip.edits.stabilization));
            bg_meta.push((
                layer_clip.id,
                entry.frame_token,
                bg_cam,
                bg_rot,
                layer_clip.edits.opacity,
                layer_clip.edits.scale,
                layer_clip.edits.pos_x,
                layer_clip.edits.pos_y,
                layer_clip.edits.image.clone(),
            ));
        }

        let top_clip = stack.last();
        let layer_sig = hash_layer_stack(top_clip, &bg_meta);
        let doc_frame_token = self.document.as_ref().map_or(0, |d| d.frame_token);
        let view = (doc_frame_token, self.camera, correction, self.stitch, size, layer_sig);
        if self.rendered != Some(view) {
            let started = Instant::now();
            let top_full_opaque = top_clip.is_none_or(TimelineClip::is_opaque_fullscreen);
            let top_img_adj =
                top_clip.map_or_else(ImageAdjustments::default, |c| c.edits.image.clone());
            let pixels = if bg_meta.is_empty() && top_full_opaque {
                let doc = self.document.as_ref().unwrap();
                self.engine.render_and_grade_rgba(
                    &doc.clip,
                    doc.frame_token,
                    self.camera,
                    correction,
                    self.stitch,
                    size[0],
                    size[1],
                    &top_img_adj,
                )
            } else {
                let mut canvas = vec![0_u8; size[0] * size[1] * 4];
                for px in canvas.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                for (id, tok, bg_cam, bg_rot, opacity, scale, pos_x, pos_y, img_adj) in &bg_meta {
                    if let Some(bg) = self.bg_layers.get(id) {
                        if let Some(clip) = &bg.clip {
                            let (ow, oh) = overlay_dimensions(size[0], size[1], *scale);
                            let layer_rgba = self.engine.render_and_grade_rgba(
                                clip,
                                *tok,
                                *bg_cam,
                                *bg_rot,
                                self.stitch,
                                ow,
                                oh,
                                img_adj,
                            );
                            composite_layer_over(
                                &mut canvas,
                                size[0],
                                size[1],
                                &layer_rgba,
                                ow,
                                oh,
                                *pos_x,
                                *pos_y,
                                *opacity,
                                4,
                                Some(img_adj.mask),
                            );
                        }
                    }
                }
                if let Some(doc) = self.document.as_ref() {
                    let (op, sc, px, py) = top_clip.map_or((1.0, 1.0, 0.0, 0.0), |c| {
                        (c.edits.opacity, c.edits.scale, c.edits.pos_x, c.edits.pos_y)
                    });
                    let (ow, oh) = overlay_dimensions(size[0], size[1], sc);
                    let top_rgba = self.engine.render_and_grade_rgba(
                        &doc.clip,
                        doc.frame_token,
                        self.camera,
                        correction,
                        self.stitch,
                        ow,
                        oh,
                        &top_img_adj,
                    );
                    composite_layer_over(
                        &mut canvas,
                        size[0],
                        size[1],
                        &top_rgba,
                        ow,
                        oh,
                        px,
                        py,
                        op,
                        4,
                        Some(top_img_adj.mask),
                    );
                }
                canvas
            };
            self.last_render_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
            if let Some(texture) = &mut self.texture {
                texture.set(image, TextureOptions::LINEAR);
            } else {
                self.texture = Some(ui.ctx().load_texture(
                    "osv-view",
                    image,
                    TextureOptions::LINEAR,
                ));
            }
            self.rendered = Some(view);
        }
        if let Some(texture) = &self.texture {
            ui.painter().image(
                texture.id(),
                area,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        if self.inspector_open && self.inspector_tab == 1 && self.image_subtab == 2 && self.mask_show_guide {
            if let Some(mask) = self
                .current_clip()
                .map(|c| c.edits.image.mask)
                .filter(|m| m.is_active())
            {
                draw_mask_overlay(&ui.painter_at(area), area, mask);
            }
        }
        if let Some(tracker) = &self.tracker {
            let (point, extent) = tracker.region();
            let center = area.min + egui::vec2(area.width() * point[0], area.height() * point[1]);
            let rect = Rect::from_center_size(
                center,
                egui::vec2(area.width() * extent[0], area.height() * extent[1]),
            );
            ui.painter_at(area).rect_stroke(
                rect,
                3.0,
                Stroke::new(1.6_f32, SIGNAL),
                egui::StrokeKind::Inside,
            );
        } else if self.selecting {
            if let Some((start, end)) = self.selection_start.zip(response.interact_pointer_pos()) {
                let rect = Rect::from_two_pos(start, area.clamp(end));
                ui.painter_at(area).rect_stroke(
                    rect,
                    3.0,
                    Stroke::new(1.6_f32, SIGNAL),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }

    fn select_subject(&mut self, ui: &Ui, area: Rect, response: &egui::Response) {
        let pointer = response
            .interact_pointer_pos()
            .map(|point| area.clamp(point));
        if response.drag_started() {
            self.selection_start = ui
                .input(|input| input.pointer.press_origin())
                .map(|point| area.clamp(point));
        }
        if !response.clicked() && !response.drag_stopped() {
            return;
        }
        let Some(point) = pointer else {
            return;
        };
        let region = self
            .selection_start
            .take()
            .map(|start| Rect::from_two_pos(start, point))
            .filter(|bounds| bounds.width() > 8.0 && bounds.height() > 8.0);
        let center = region.map_or(point, |bounds| bounds.center());
        let relative = [
            (center.x - area.left()) / area.width(),
            (center.y - area.top()) / area.height(),
        ];
        let extent = region.map_or([0.16, 0.19], |bounds| {
            [
                bounds.width() / area.width(),
                bounds.height() / area.height(),
            ]
        });
        let Some(doc) = &self.document else {
            return;
        };
        self.tracker = Tracker::from_selection(
            &doc.clip,
            self.camera,
            self.correction(),
            self.ratio(),
            relative,
            extent,
        );
        if self.tracker.is_some() {
            self.tracking_curve.clear();
            self.tracking_curve.insert(doc.frame, self.camera);
        }
        self.selecting = self.tracker.is_none();
        self.tracking_note = self
            .selecting
            .then_some("Selecciona una zona con más contraste.");
    }

    pub(super) fn source_fps_hint(&self) -> f64 {
        if let Some(clip) = self
            .timeline
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .next()
        {
            return clip.fps;
        }
        if let Some(doc) = &self.document {
            return (1.0 / doc.source.timing.seconds(1)).max(1.0);
        }
        30.0
    }

    pub(super) fn export_extension(&self) -> &'static str {
        match self.export_dialog.mode {
            ExportMode::VideoAndAudio => "mp4",
            ExportMode::AudioOnly => self.export_dialog.audio_format.extension(),
        }
    }

    pub(super) fn export_target_path(&self) -> PathBuf {
        let stem = sanitize_export_stem(&self.export_dialog.file_stem);
        let name = if stem.is_empty() {
            if self.export_dialog.mode == ExportMode::AudioOnly {
                "audio_export".to_owned()
            } else if self.export_dialog.spatial_360 {
                "panorama360".to_owned()
            } else {
                "montaje".to_owned()
            }
        } else {
            stem
        };
        let ext = self.export_extension();
        self.export_dialog.output_dir.join(format!("{name}.{ext}"))
    }

    pub(super) fn open_export_modal(&mut self) {
        if self.timeline.is_empty() && self.document.is_none() {
            return;
        }
        self.timeline_playing = false;
        self.extra_audio.clear();
        if let Some(doc) = &mut self.document {
            doc.pause();
        }
        if !self.export_dialog.open {
            let spatial_360 = self.camera.panorama
                && !self
                    .timeline
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .flat_map(|c| c.edits.keyframes.values())
                    .any(|camera| !camera.panorama);
            self.export_dialog.spatial_360 = spatial_360;
            if self.export_dialog.output_dir.as_os_str().is_empty()
                || !self.export_dialog.output_dir.is_dir()
            {
                let fallback_dir = self
                    .project_path
                    .as_ref()
                    .and_then(|p| p.parent().map(Path::to_path_buf))
                    .or_else(|| {
                        self.timeline
                            .tracks
                            .iter()
                            .flat_map(|t| t.clips.iter())
                            .next()
                            .and_then(|c| c.path.parent().map(Path::to_path_buf))
                    })
                    .or_else(|| {
                        self.document
                            .as_ref()
                            .and_then(|d| d.path.parent().map(Path::to_path_buf))
                    })
                    .filter(|d| d.is_dir())
                    .unwrap_or_else(default_export_dir);
                self.export_dialog.output_dir = fallback_dir;
            }
            if self.export_dialog.file_stem.trim().is_empty() {
                let base = self
                    .project_path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .or_else(|| {
                        self.timeline
                            .tracks
                            .iter()
                            .flat_map(|t| t.clips.iter())
                            .next()
                            .and_then(|c| c.path.file_stem())
                    })
                    .or_else(|| self.document.as_ref().and_then(|d| d.path.file_stem()))
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "montaje".to_owned());
                self.export_dialog.file_stem = format!("{base}_export");
            }
            self.export_dialog.error = None;
            self.export_dialog.last_exported_path = None;
            self.export_dialog.open = true;
        }
    }

    pub(super) fn choose_export_folder(&mut self) {
        let mut dialog = rfd::FileDialog::new();
        if self.export_dialog.output_dir.is_dir() {
            dialog = dialog.set_directory(&self.export_dialog.output_dir);
        }
        if let Some(dir) = dialog.pick_folder() {
            self.export_dialog.output_dir = dir;
            self.export_dialog.error = None;
        }
    }

    pub(super) fn choose_export_save_as(&mut self) {
        let ext = self.export_extension();
        let filter_name = match self.export_dialog.mode {
            ExportMode::VideoAndAudio => "Vídeo MP4",
            ExportMode::AudioOnly => self.export_dialog.audio_format.label(),
        };
        let target = self.export_target_path();
        let file_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("montaje.mp4");
        let mut dialog = rfd::FileDialog::new()
            .add_filter(filter_name, &[ext])
            .set_file_name(file_name);
        if self.export_dialog.output_dir.is_dir() {
            dialog = dialog.set_directory(&self.export_dialog.output_dir);
        }
        if let Some(chosen) = dialog.save_file() {
            if let Some(parent) = chosen.parent() {
                if !parent.as_os_str().is_empty() {
                    self.export_dialog.output_dir = parent.to_path_buf();
                }
            }
            if let Some(stem) = chosen.file_stem().and_then(|s| s.to_str()) {
                self.export_dialog.file_stem = stem.to_owned();
            }
            self.export_dialog.overwrite = true;
            self.export_dialog.error = None;
        }
    }

    pub(super) fn start_export(&mut self, ctx: &egui::Context) {
        if self.export.is_some() || (self.timeline.is_empty() && self.document.is_none()) {
            return;
        }
        let stem = sanitize_export_stem(&self.export_dialog.file_stem);
        if stem.is_empty() {
            self.export_dialog.error = Some("Escribe un nombre de archivo válido.".to_owned());
            return;
        }
        let path = self.export_target_path();
        if path.exists() && !self.export_dialog.overwrite {
            self.export_dialog.error = Some(
                "Ese archivo ya existe. Cambia el nombre o marca «Sobrescribir si ya existe»."
                    .to_owned(),
            );
            return;
        }
        self.export_dialog.error = None;
        self.export_dialog.last_exported_path = None;

        self.timeline_playing = false;
        self.extra_audio.clear();
        if let Some(doc) = &mut self.document {
            doc.pause();
        }

        let mut tl_snapshot = crate::timeline::TimelineProject::new();
        if !self.timeline.is_empty() {
            tl_snapshot.tracks = self.timeline.tracks.clone();
        } else if let Some(doc) = &self.document {
            let timing = doc.source.timing;
            let fps = (1.0 / timing.seconds(1)).max(1.0);
            let dur = timing.seconds(timing.frames);
            if let Some(id) =
                tl_snapshot.add_clip(0, doc.path.clone(), dur, timing.frames, fps, Some(0.0))
            {
                if let Some((_, _, c)) = tl_snapshot.find_clip_mut(id) {
                    c.edits = self.fallback_edits.clone();
                }
            }
        }

        let mode = self.export_dialog.mode;
        let overwrite = self.export_dialog.overwrite;
        let (sender, receiver) = mpsc::channel();
        self.export = Some(receiver);
        self.export_progress = Some((0, 1));
        self.export_message = None;
        let ctx = ctx.clone();

        match mode {
            ExportMode::AudioOnly => {
                let options = AudioExportOptions {
                    format: self.export_dialog.audio_format,
                    bitrate: self.export_dialog.audio_bitrate,
                    sample_rate: self.export_dialog.audio_sample_rate,
                    overwrite,
                };
                thread::spawn(move || {
                    let result =
                        crate::export::write_timeline_audio(&tl_snapshot, &path, options, |done, total| {
                            sender
                                .send(ExportEvent::Progress(done, total))
                                .map_err(|_| anyhow::anyhow!("Exportación cerrada"))?;
                            ctx.request_repaint();
                            Ok(())
                        });
                    let _ = sender.send(ExportEvent::Done(result.map(|()| path)));
                    ctx.request_repaint();
                });
            }
            ExportMode::VideoAndAudio => {
                let spatial_360 = self.export_dialog.spatial_360;
                let aspect = if spatial_360 { 2.0 } else { self.ratio() };
                let size = self.export_dialog.resolution.dimensions(aspect, spatial_360);
                let mut fallback_cam = self.camera;
                if spatial_360 {
                    fallback_cam.panorama = true;
                }
                let options = TimelineExportOptions {
                    size,
                    fps: self.export_dialog.fps,
                    stitch: self.stitch,
                    backend: self.engine.requested(),
                    codec: self.export_codec,
                    bit_depth: self.export_dialog.bit_depth,
                    deband: self.export_dialog.deband,
                    video_quality: self.export_dialog.video_quality,
                    include_audio: self.export_dialog.include_audio,
                    audio_bitrate: self.export_dialog.audio_bitrate,
                    audio_sample_rate: self.export_dialog.audio_sample_rate,
                    spatial_360,
                    fallback_camera: fallback_cam,
                    overwrite,
                };
                thread::spawn(move || {
                    let result =
                        crate::export::write_timeline_mp4(&tl_snapshot, &path, options, |done, total| {
                            sender
                                .send(ExportEvent::Progress(done, total))
                                .map_err(|_| anyhow::anyhow!("Exportación cerrada"))?;
                            ctx.request_repaint();
                            Ok(())
                        });
                    let _ = sender.send(ExportEvent::Done(result.map(|()| path)));
                    ctx.request_repaint();
                });
            }
        }
    }

    fn poll_export(&mut self) {
        let Some(receiver) = &self.export else {
            return;
        };
        while let Ok(event) = receiver.try_recv() {
            match event {
                ExportEvent::Progress(done, total) => self.export_progress = Some((done, total)),
                ExportEvent::Done(result) => {
                    match result {
                        Ok(path) => {
                            self.export_message = Some(format!("Guardado · {}", path.display()));
                            self.export_dialog.last_exported_path = Some(path);
                            self.export_dialog.error = None;
                        }
                        Err(error) => {
                            let msg = format!("Error de exportación · {error:#}");
                            self.export_message = Some(msg.clone());
                            self.export_dialog.error = Some(msg);
                        }
                    }
                    self.export = None;
                    self.export_progress = None;
                    break;
                }
            }
        }
    }

    fn update_ui(&mut self, ctx: &egui::Context) {
        self.history_acted = false;
        self.poll_scan(ctx);
        self.poll_load(ctx);
        self.poll_preload();
        self.poll_scrub(ctx);
        self.poll_waveforms();
        self.poll_project_thumbs(ctx);
        self.poll_export();
        if self.projects_modal_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.projects_modal_open = false;
        }
        if self.export_dialog.open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.export_dialog.open = false;
        }
        if self.import_modal_open && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            self.import_modal_open = false;
        }
        let modal_open =
            self.import_modal_open || self.export_dialog.open || self.projects_modal_open;
        if !self.export_dialog.open {
            if ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::S)
            }) {
                self.save_project(true);
            } else if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::S)) {
                self.save_project(false);
            }
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::P)) {
                if self.projects_modal_open {
                    self.projects_modal_open = false;
                } else {
                    self.open_projects_modal(ctx);
                }
            }
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::O)) {
                self.open_import_modal(ctx);
            }
        }
        if !modal_open && !ctx.wants_keyboard_input() {
            if ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::Z)
                    || input.consume_key(egui::Modifiers::COMMAND, Key::Y)
            }) {
                self.redo(ctx);
            } else if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::Z)) {
                self.undo(ctx);
            }
            let (do_copy, do_paste) = ctx.input_mut(|input| {
                let mut cp = input.consume_key(egui::Modifiers::COMMAND, Key::C);
                let mut ps = input.consume_key(egui::Modifiers::COMMAND, Key::V);
                input.events.retain(|ev| match ev {
                    egui::Event::Copy => {
                        cp = true;
                        false
                    }
                    egui::Event::Paste(_) => {
                        ps = true;
                        false
                    }
                    _ => true,
                });
                (cp, ps)
            });
            if do_copy {
                self.copy_selected_clips();
            } else if do_paste {
                self.paste_clipboard_clips();
            }
            if ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::COMMAND, Key::Plus)
                    || input.consume_key(egui::Modifiers::COMMAND, Key::Equals)
            }) {
                self.zoom_timeline_anchored_playhead(self.timeline_zoom * 1.4);
            } else if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::Minus)) {
                self.zoom_timeline_anchored_playhead(self.timeline_zoom / 1.4);
            } else if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::Num0)) {
                self.fit_timeline_zoom();
            }
        }
        let before_edit = (!self.history_acted).then(|| self.snapshot_undo_state());

        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .filter_map(|file| file.path.clone())
                .collect()
        });
        for path in dropped {
            self.enqueue_path_or_dir(ctx, path);
        }
        if !modal_open
            && self.loading.is_none()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Space))
        {
            self.toggle_playback(ctx);
        }
        self.tick_timeline(ctx);

        // Flush any coalesced arrow-key step once the key pauses/releases or the in-flight seek finishes.
        if self.pending_playhead_sync && !self.timeline_playing && self.loading.is_none() {
            let seek_idle = self
                .document
                .as_ref()
                .is_none_or(|d| d.seek_to.is_none());
            let key_released = self.key_step_dir == 0;
            let cooldown_ok = self.last_seek_spawn.elapsed() >= std::time::Duration::from_millis(140);
            if (seek_idle || key_released) && cooldown_ok {
                self.pending_playhead_sync = false;
                self.last_seek_spawn = Instant::now();
                self.seek_timeline_impl(self.playhead_sec, !self.camera_free_look, ctx);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }

        let playhead_before_ui = self.playhead_sec;
        let clip_before_ui = self.selected_clip_id;
        let kf_before_ui = self.selected_keyframe;
        self.camera_user_edited = false;

        if !modal_open && !ctx.wants_keyboard_input() {
            let toggle_fs = ctx.input(|input| {
                let plain = !input.modifiers.command && !input.modifiers.ctrl && !input.modifiers.alt;
                (plain && input.key_pressed(Key::F))
                    || (self.preview_fullscreen && input.key_pressed(Key::Escape))
            });
            if toggle_fs {
                let next = !self.preview_fullscreen;
                self.set_preview_fullscreen(next, ctx);
            }
        }

        if !modal_open
            && (self.document.is_some() || !self.timeline.is_empty())
            && !ctx.wants_keyboard_input()
        {
            let mut do_split = false;
            let mut do_trim_start = false;
            let mut do_trim_end = false;
            let mut do_delete = false;
            let mut do_select_all = false;
            let mut do_clear_sel = false;
            let mut do_keyframe = false;
            let mut do_shuttle_l = false;
            let mut do_toggle_snap = false;
            let mut time_step = 0.0_f64;
            let mut step_wait: Option<std::time::Duration> = None;
            ctx.input(|input| {
                let plain = !input.modifiers.command && !input.modifiers.ctrl && !input.modifiers.alt;
                let no_cmd = !input.modifiers.command && !input.modifiers.ctrl;
                if (input.modifiers.command || input.modifiers.ctrl)
                    && !input.modifiers.alt
                    && !input.modifiers.shift
                    && input.key_pressed(Key::A)
                {
                    do_select_all = true;
                }
                if plain && input.key_pressed(Key::Escape) && !self.preview_fullscreen {
                    do_clear_sel = true;
                }
                if plain && input.key_pressed(Key::R) {
                    self.camera = Camera::default();
                    self.camera_user_edited = true;
                }
                if plain && input.key_pressed(Key::L) {
                    do_shuttle_l = true;
                }
                if plain && input.key_pressed(Key::N) {
                    do_toggle_snap = true;
                }
                if plain && input.key_pressed(Key::K) {
                    do_keyframe = true;
                }
                if plain && (input.key_pressed(Key::S) || input.key_pressed(Key::B)) {
                    do_split = true;
                }
                if plain && input.key_pressed(Key::Q) {
                    do_trim_start = true;
                }
                if plain && input.key_pressed(Key::W) {
                    do_trim_end = true;
                }
                if input.key_pressed(Key::Delete) || input.key_pressed(Key::Backspace) {
                    do_delete = true;
                }

                if no_cmd && !input.modifiers.alt {
                    let left = input.key_down(Key::ArrowLeft);
                    let right = input.key_down(Key::ArrowRight);
                    let dir = i32::from(right) - i32::from(left);
                    let step_amount = if input.modifiers.shift { 1.0 } else { 0.1 };
                    let now = Instant::now();
                    if dir == 0 {
                        self.key_step_dir = 0;
                    } else if dir != self.key_step_dir {
                        self.key_step_dir = dir;
                        self.key_step_next = now + std::time::Duration::from_millis(220);
                        time_step = f64::from(dir) * step_amount;
                    } else if now >= self.key_step_next {
                        self.key_step_next = now + std::time::Duration::from_millis(85);
                        time_step = f64::from(dir) * step_amount;
                    }
                    if dir != 0 {
                        step_wait = Some(
                            self.key_step_next
                                .saturating_duration_since(now)
                                .max(std::time::Duration::from_millis(16)),
                        );
                    }
                } else {
                    self.key_step_dir = 0;
                }

                let dy = i32::from(input.key_pressed(Key::ArrowUp))
                    - i32::from(input.key_pressed(Key::ArrowDown));
                let dx = if input.modifiers.alt {
                    i32::from(input.key_pressed(Key::ArrowRight))
                        - i32::from(input.key_pressed(Key::ArrowLeft))
                } else {
                    0
                };
                if dx != 0 || dy != 0 {
                    self.camera.turn(dx as f32 * 4.0, dy as f32 * 4.0);
                    self.camera_user_edited = true;
                }
            });
            if let Some(wait) = step_wait {
                ctx.request_repaint_after(wait);
            }
            if time_step != 0.0 {
                self.step_time(time_step, ctx);
            }
            if do_shuttle_l {
                self.press_shuttle_fast_forward(ctx);
            }
            if do_toggle_snap {
                self.timeline_snap_enabled = !self.timeline_snap_enabled;
            }
            if do_keyframe {
                self.add_or_update_keyframe_at_playhead();
            }
            if do_split {
                self.split_selected_at_playhead();
            }
            if do_trim_start {
                self.trim_start_to_playhead(ctx);
            }
            if do_trim_end {
                self.trim_end_to_playhead(ctx);
            }
            if do_delete {
                self.delete_selected_clip(ctx);
            }
            if do_select_all {
                self.select_all_clips();
            }
            if do_clear_sel {
                self.clear_clip_selection();
            }
        } else {
            self.key_step_dir = 0;
        }
        self.workspace(ctx);

        if self.camera_user_edited {
            if self.timeline_playing {
                self.camera_free_look = true;
            } else if (self.playhead_sec - playhead_before_ui).abs() < 1e-6
                && self.selected_clip_id == clip_before_ui
                && self.selected_keyframe == kf_before_ui
            {
                if let Some(clip) = self.playhead_clip().cloned() {
                    if let Some(active_kf) = self.active_keyframe_for_clip(&clip) {
                        let cam = self.camera;
                        if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                            c.edits.keyframes.insert(active_kf, cam);
                            self.selected_keyframe = Some((clip.id, active_kf));
                            self.camera_free_look = false;
                        }
                    } else {
                        self.camera_free_look = true;
                    }
                }
            }
        }

        let pointer_down = ctx.input(|i| i.pointer.any_down());
        if !self.history_acted {
            if let Some(before) = before_edit {
                let after = self.snapshot_undo_state();
                if Self::edit_state_changed(&before, &after) {
                    if pointer_down || self.clip_drag.is_some() {
                        self.pending_undo_before.get_or_insert(before);
                    } else if let Some(pending) = self.pending_undo_before.take() {
                        self.push_undo_state(pending);
                    } else {
                        self.push_undo_state(before);
                    }
                } else if !pointer_down && self.clip_drag.is_none() {
                    if let Some(pending) = self.pending_undo_before.take() {
                        if Self::edit_state_changed(&pending, &after) {
                            self.push_undo_state(pending);
                        }
                    }
                }
            }
        }
        self.maybe_autosave(pointer_down);
        if ctx.input(|i| i.viewport().close_requested()) {
            self.emergency_save_on_exit();
        }
    }
}

/// Normalizes high-resolution Windows Precision Touchpad scroll events so egui applies them
/// immediately 1:1 without its 100 ms `unprocessed_scroll_delta` lag or `>= 8 pt` latency cliff,
/// while preserving smooth stepping for notched physical mouse wheels.
fn normalize_touchpad_scroll(
    raw_input: &mut egui::RawInput,
    last_touchpad_scroll: &mut Option<Instant>,
) {
    let now = Instant::now();
    let recent_touchpad = last_touchpad_scroll
        .is_some_and(|t| now.saturating_duration_since(t) <= Duration::from_millis(220));
    let mut has_wheel = false;
    for ev in &raw_input.events {
        if matches!(ev, egui::Event::MouseWheel { .. }) {
            has_wheel = true;
            break;
        }
    }
    if !has_wheel {
        return;
    }

    const TOUCHPAD_PX_PER_LINE: f32 = 36.0;
    const MAX_IMMEDIATE_CHUNK: f32 = 7.0; // Strictly below egui's 8.0 pt `is_smooth` threshold

    let old_events = std::mem::take(&mut raw_input.events);
    let mut new_events = Vec::with_capacity(old_events.len() + 4);
    for ev in old_events {
        match ev {
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta,
                modifiers,
            } => {
                let frac_x = delta.x.fract().abs();
                let frac_y = delta.y.fract().abs();
                let is_fractional = (frac_x > 1e-3 && (1.0 - frac_x) > 1e-3)
                    || (frac_y > 1e-3 && (1.0 - frac_y) > 1e-3);
                let is_touchpad = is_fractional
                    || (recent_touchpad && delta.x.abs() <= 2.0 && delta.y.abs() <= 2.0);
                if is_touchpad {
                    *last_touchpad_scroll = Some(now);
                    let px = delta * TOUCHPAD_PX_PER_LINE;
                    let len = px.length();
                    let chunks = (len / MAX_IMMEDIATE_CHUNK).ceil().clamp(1.0, 16.0) as usize;
                    let step = px / chunks as f32;
                    for _ in 0..chunks {
                        new_events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: step,
                            modifiers,
                        });
                    }
                } else {
                    new_events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta,
                        modifiers,
                    });
                }
            }
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                modifiers,
            } => {
                *last_touchpad_scroll = Some(now);
                let len = delta.length();
                if len >= MAX_IMMEDIATE_CHUNK {
                    let chunks = (len / MAX_IMMEDIATE_CHUNK).ceil().clamp(1.0, 16.0) as usize;
                    let step = delta / chunks as f32;
                    for _ in 0..chunks {
                        new_events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: step,
                            modifiers,
                        });
                    }
                } else {
                    new_events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta,
                        modifiers,
                    });
                }
            }
            other => new_events.push(other),
        }
    }
    raw_input.events = new_events;
}

impl eframe::App for Viewer {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        normalize_touchpad_scroll(raw_input, &mut self.last_touchpad_scroll);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_ui(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.emergency_save_on_exit();
    }
}

fn is_project_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rdji"))
}

pub(super) const TIMELINE_BASE_SPAN_SEC: f64 = 30.0;
pub(super) const MAX_TIMELINE_ZOOM: f32 = 120.0;

pub(super) fn min_timeline_zoom(total_dur: f64) -> f32 {
    let fit_dur = (total_dur * 1.15).max(TIMELINE_BASE_SPAN_SEC);
    ((TIMELINE_BASE_SPAN_SEC / fit_dur) as f32)
        .min(0.05)
        .max(0.002)
}

fn timecode(seconds: f64) -> String {
    let tenths = (seconds.max(0.0) * 10.0 + 1e-4).floor() as u64;
    format!(
        "{:02}:{:02}.{}",
        tenths / 600,
        tenths / 10 % 60,
        tenths % 10
    )
}

fn timecode_hundredths(seconds: f64) -> String {
    let cs = (seconds.max(0.0) * 100.0).round() as u64;
    format!("{:02}:{:02}.{:02}", cs / 6000, cs / 100 % 60, cs % 100)
}

#[cfg(target_os = "windows")]
fn normalize_windows_shell_path(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = abs.to_string_lossy();
    let stripped = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        s.into_owned()
    };
    stripped.replace('/', "\\")
}

#[cfg(target_os = "windows")]
fn shell_select_item_windows(full_path: &str) -> bool {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ILCreateFromPathW(psz_path: *const u16) -> *mut c_void;
        fn ILFree(pidl: *mut c_void);
        fn SHOpenFolderAndSelectItems(
            pidl_folder: *const c_void,
            cidl: u32,
            apidl: *const *const c_void,
            dw_flags: u32,
        ) -> i32;
    }

    let wide: Vec<u16> = std::ffi::OsStr::new(full_path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        // COINIT_APARTMENTTHREADED = 0x2
        let hr_init = CoInitializeEx(ptr::null_mut(), 0x2);
        let pidl = ILCreateFromPathW(wide.as_ptr());
        let ok = if !pidl.is_null() {
            // Passing cidl = 0 with a full file PIDL opens the parent folder and selects that exact file.
            let hr = SHOpenFolderAndSelectItems(pidl, 0, ptr::null(), 0);
            ILFree(pidl);
            hr >= 0
        } else {
            false
        };
        if hr_init >= 0 {
            CoUninitialize();
        }
        ok
    }
}

pub(super) fn reveal_in_file_explorer(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        if path.exists() {
            let clean = normalize_windows_shell_path(path);
            let _ = std::thread::Builder::new()
                .name("reveal-explorer".into())
                .spawn(move || {
                    if !shell_select_item_windows(&clean) {
                        let escaped = clean.replace('"', "");
                        let _ = std::process::Command::new("explorer.exe")
                            .raw_arg(format!("/select,\"{escaped}\""))
                            .spawn();
                    }
                });
        } else if let Some(parent) = path.parent().filter(|p| p.exists()) {
            let clean = normalize_windows_shell_path(parent);
            let _ = std::process::Command::new("explorer.exe").arg(clean).spawn();
        }
    }
    #[cfg(target_os = "macos")]
    {
        if path.exists() {
            let _ = std::process::Command::new("open")
                .arg("-R")
                .arg(path)
                .spawn();
        } else if let Some(parent) = path.parent().filter(|p| p.exists()) {
            let _ = std::process::Command::new("open").arg(parent).spawn();
        }
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        if let Some(parent) = path.parent().filter(|p| p.exists()) {
            let _ = std::process::Command::new("xdg-open").arg(parent).spawn();
        }
    }
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

fn path_key(path: &Path) -> String {
    if cfg!(windows) {
        path.to_string_lossy().to_ascii_lowercase()
    } else {
        path.to_string_lossy().into_owned()
    }
}

fn draw_mask_overlay(painter: &egui::Painter, area: Rect, mask: crate::timeline::ImageMask) {
    use crate::timeline::MaskShape;
    let m = mask.clamped();
    let rad = m.rotation.to_radians();
    let (cos_r, sin_r) = (rad.cos(), rad.sin());
    let to_screen = |rx: f32, ry: f32| -> egui::Pos2 {
        let nx = m.center_x + rx * cos_r - ry * sin_r;
        let ny = m.center_y + rx * sin_r + ry * cos_r;
        egui::pos2(
            area.left() + (nx + 1.0) * 0.5 * area.width(),
            area.top() + (ny + 1.0) * 0.5 * area.height(),
        )
    };
    let stroke = Stroke::new(
        1.4_f32,
        Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 205),
    );
    let feather_stroke = Stroke::new(
        0.9_f32,
        Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 85),
    );
    let hw = m.width * 0.5;
    let hh = m.height * 0.5;
    match m.shape {
        MaskShape::None => {}
        MaskShape::Circle => {
            let pts: Vec<_> = (0..=64)
                .map(|i| {
                    let a = i as f32 * std::f32::consts::TAU / 64.0;
                    to_screen(a.cos() * hw, a.sin() * hh)
                })
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
            if m.feather > 0.02 {
                let outer: Vec<_> = (0..=64)
                    .map(|i| {
                        let a = i as f32 * std::f32::consts::TAU / 64.0;
                        to_screen(a.cos() * hw * (1.0 + m.feather), a.sin() * hh * (1.0 + m.feather))
                    })
                    .collect();
                painter.add(egui::Shape::line(outer, feather_stroke));
            }
        }
        MaskShape::Rectangle => {
            let pts = vec![
                to_screen(-hw, -hh),
                to_screen(hw, -hh),
                to_screen(hw, hh),
                to_screen(-hw, hh),
                to_screen(-hw, -hh),
            ];
            painter.add(egui::Shape::line(pts, stroke));
            if m.feather > 0.02 {
                let f = m.feather * 0.65;
                let outer = vec![
                    to_screen(-hw - f, -hh - f),
                    to_screen(hw + f, -hh - f),
                    to_screen(hw + f, hh + f),
                    to_screen(-hw - f, hh + f),
                    to_screen(-hw - f, -hh - f),
                ];
                painter.add(egui::Shape::line(outer, feather_stroke));
            }
        }
        MaskShape::Linear => {
            painter.line_segment([to_screen(-2.5, 0.0), to_screen(2.5, 0.0)], stroke);
            if m.feather > 0.02 {
                let fw = m.feather * 0.85;
                painter.line_segment([to_screen(-2.5, -fw), to_screen(2.5, -fw)], feather_stroke);
                painter.line_segment([to_screen(-2.5, fw), to_screen(2.5, fw)], feather_stroke);
            }
        }
    }
    let c = to_screen(0.0, 0.0);
    painter.circle_filled(c, 3.2, SIGNAL);
}

fn draw_axis(ui: &Ui, center: egui::Pos2, radius: f32, ink: Color32) {
    let painter = ui.painter();
    let stroke = Stroke::new(1.3_f32, ink);
    painter.circle_stroke(center, radius, stroke);
    let longitude: Vec<_> = (0..=48)
        .map(|step| {
            let phase = step as f32 * std::f32::consts::TAU / 48.0;
            center + egui::vec2(phase.cos() * radius * 0.43, phase.sin() * radius)
        })
        .collect();
    painter.add(egui::Shape::line(longitude, stroke));
    painter.line_segment(
        [
            center - egui::vec2(radius, 0.0),
            center + egui::vec2(radius, 0.0),
        ],
        stroke,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_profile_19_enables_a_single_input_transform() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        for mode in [None, Some(0), Some(9), Some(19), Some(22)] {
            let id = viewer.timeline.add_clip(0, PathBuf::from("color.osv"), 1.0, 30, 30.0, None).unwrap();
            viewer.init_clip_profile(id, mode);
            let image = &viewer.timeline.find_clip(id).unwrap().2.edits.image;
            assert_eq!(image.dlog_m_recovery || image.lut_path.is_some(), mode == Some(19));
            assert!(!(image.dlog_m_recovery && image.lut_path.is_some()));
        }
    }

    #[test]
    fn undo_redo_and_q_w_b_trim_split_workflow() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let c1 = viewer
            .timeline
            .add_clip(0, PathBuf::from("clip.osv"), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        viewer.selected_clip_id = Some(c1);

        // Split (B/S) at 4.0s
        viewer.playhead_sec = 4.0;
        let snap = viewer.snapshot_undo_state();
        assert!(viewer.split_selected_at_playhead());
        viewer.push_undo_state(snap);
        assert_eq!(viewer.timeline.tracks[0].clips.len(), 2);
        let right_id = viewer.selected_clip_id.unwrap();

        // Q at 6.0s trims start of [4..10] -> in_time=6.0, snaps flush against clip 1 at 4.0s on magnetic main track V1,
        // moves playhead to 4.0s, and spawns left trim animation ghost [4..6]
        viewer.playhead_sec = 6.0;
        let snap = viewer.snapshot_undo_state();
        assert!(viewer.trim_start_to_playhead(&ctx));
        assert_eq!(viewer.trim_ghosts.len(), 1);
        assert!(viewer.trim_ghosts[0].from_left);
        assert!((viewer.trim_ghosts[0].start_sec - 4.0).abs() < 1e-5);
        assert!((viewer.trim_ghosts[0].end_sec - 6.0).abs() < 1e-5);
        viewer.push_undo_state(snap);
        let c_q = viewer.timeline.find_clip(right_id).unwrap().2;
        assert!((c_q.timeline_start - 4.0).abs() < 1e-5);
        assert!((c_q.in_time - 6.0).abs() < 1e-5);
        assert!((c_q.out_time - 10.0).abs() < 1e-5);
        assert!((viewer.playhead_sec - 4.0).abs() < 1e-5);

        // W at 6.5s trims end of [4..8] -> [4..6.5] (out_time = 8.5s) and spawns right trim animation ghost [6.5..8]
        viewer.playhead_sec = 6.5;
        let snap = viewer.snapshot_undo_state();
        assert!(viewer.trim_end_to_playhead(&ctx));
        assert_eq!(viewer.trim_ghosts.len(), 2);
        assert!(!viewer.trim_ghosts[1].from_left);
        assert!((viewer.trim_ghosts[1].start_sec - 6.5).abs() < 1e-5);
        assert!((viewer.trim_ghosts[1].end_sec - 8.0).abs() < 1e-5);
        // Exercise rendering of active Q/W cut animations
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        viewer.push_undo_state(snap);
        let c_w = viewer.timeline.find_clip(right_id).unwrap().2;
        assert!((c_w.in_time - 6.0).abs() < 1e-5);
        assert!((c_w.out_time - 8.5).abs() < 1e-5);

        // Undo W -> back to [4..8] (in=6, out=10)
        assert!(viewer.undo(&ctx));
        assert!((viewer.timeline.find_clip(right_id).unwrap().2.out_time - 10.0).abs() < 1e-5);

        // Undo Q -> back to [4..10] (in=4, out=10)
        assert!(viewer.undo(&ctx));
        assert!((viewer.timeline.find_clip(right_id).unwrap().2.timeline_start - 4.0).abs() < 1e-5);
        assert!((viewer.timeline.find_clip(right_id).unwrap().2.in_time - 4.0).abs() < 1e-5);

        // Undo Split -> back to single clip [0..10]
        assert!(viewer.undo(&ctx));
        assert_eq!(viewer.timeline.tracks[0].clips.len(), 1);

        // On overlay track V2, Q leaves the gap intact (non-magnetic)
        let ov_id = viewer
            .timeline
            .add_clip(1, PathBuf::from("ov.osv"), 10.0, 300, 30.0, Some(2.0))
            .unwrap();
        viewer.selected_clip_id = Some(ov_id);
        viewer.playhead_sec = 5.0;
        assert!(viewer.trim_start_to_playhead(&ctx));
        let ov_after = viewer.timeline.find_clip(ov_id).unwrap().2;
        assert!((ov_after.timeline_start - 5.0).abs() < 1e-5);
        assert!((viewer.playhead_sec - 5.0).abs() < 1e-5);
        assert!((viewer.timeline.tracks[0].clips[0].duration() - 10.0).abs() < 1e-5);

        // Redo all 3 steps back to [6..8.5]
        assert!(viewer.redo(&ctx));
        assert!(viewer.redo(&ctx));
        assert!(viewer.redo(&ctx));
        let final_c = viewer.timeline.find_clip(right_id).unwrap().2;
        assert!((final_c.in_time - 6.0).abs() < 1e-5);
        assert!((final_c.out_time - 8.5).abs() < 1e-5);
    }

    #[test]
    fn step_time_left_right_advances_and_rewinds_by_fractions() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let _ = viewer
            .timeline
            .add_clip(0, PathBuf::from("clip.osv"), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        viewer.playhead_sec = 1.0;
        viewer.step_time(0.1, &ctx);
        assert!((viewer.playhead_sec - 1.1).abs() < 1e-6);
        viewer.step_time(-0.1, &ctx);
        assert!((viewer.playhead_sec - 1.0).abs() < 1e-6);
        viewer.step_time(1.0, &ctx);
        assert!((viewer.playhead_sec - 2.0).abs() < 1e-6);
        viewer.step_time(-5.0, &ctx);
        assert_eq!(viewer.playhead_sec, 0.0);
        viewer.step_time(20.0, &ctx);
        assert!((viewer.playhead_sec - 10.0).abs() < 1e-6);

        // Ensure pressing ArrowRight/ArrowLeft inside full egui update_ui never deadlocks ctx locks.
        for key in [egui::Key::ArrowRight, egui::Key::ArrowLeft] {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            ));
            raw.events.push(egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        }
    }

    #[test]
    #[ignore = "diagnostico de flechas en UI con OSV-001"]
    fn arrow_keys_with_selected_clip_do_not_stall_on_osv() {
        let path: PathBuf = std::env::var_os("REVERSE_DJI_TEST_OSV")
            .expect("Falta OSV-001")
            .into();
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, Some(path));
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while viewer.document.is_none() && Instant::now() < deadline {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1340.0, 805.0),
            ));
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        assert!(viewer.document.is_some(), "No cargó OSV-001");
        assert!(viewer.selected_clip_id.is_some(), "No seleccionó clip");

        let mut max_frame_ms = 0.0_f64;
        for step in 0..40 {
            let key = if step < 20 {
                egui::Key::ArrowRight
            } else {
                egui::Key::ArrowLeft
            };
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1340.0, 805.0),
            ));
            if step == 20 {
                raw.events.push(egui::Event::Key {
                    key: egui::Key::ArrowRight,
                    physical_key: Some(egui::Key::ArrowRight),
                    pressed: false,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            raw.events.push(egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: step != 0 && step != 20,
                modifiers: egui::Modifiers::NONE,
            });
            let t0 = Instant::now();
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            max_frame_ms = max_frame_ms.max(ms);
            eprintln!("step={step:02} key={key:?} ms={ms:.2} t={:.2} frame={} seek={:?}",
                viewer.playhead_sec,
                viewer.document.as_ref().map_or(0, |d| d.frame),
                viewer.document.as_ref().and_then(|d| d.seek_to),
            );
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        eprintln!("max_frame_ms={max_frame_ms:.2}");
        assert!(max_frame_ms < 250.0, "Frame tardó demasiado: {max_frame_ms:.2} ms");
    }

    #[test]
    fn autosave_updates_assigned_project_on_each_change() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let tmp = std::env::temp_dir().join(format!("reversedji-autosave-{}.rdji", std::process::id()));
        viewer.project_path = Some(tmp.clone());
        let cid = viewer
            .timeline
            .add_clip(0, PathBuf::from("clip.osv"), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        viewer.maybe_autosave(false);
        let first = crate::project::load_project(&tmp).unwrap();
        assert!((first.timeline.tracks[0].clips[0].edits.reverb_mix - 0.0).abs() < 1e-4);

        viewer.timeline.find_clip_mut(cid).unwrap().2.edits.reverb_mix = 0.42;
        viewer.maybe_autosave(false);
        let second = crate::project::load_project(&tmp).unwrap();
        assert!((second.timeline.tracks[0].clips[0].edits.reverb_mix - 0.42).abs() < 1e-4);
        assert_eq!(viewer.autosave_note.as_deref(), Some("Auto-guardado"));
        let _ = std::fs::remove_file(&tmp);
        crate::project::clear_pending_recovery();
    }

    #[test]
    fn panels_stay_stable_on_pointer_move() {
        for ppp in [1.0_f32, 1.25, 1.5] {
            for (init_lib, init_insp, init_tl, with_media, n_tracks) in [
                (160.0_f32, 355.0_f32, 160.0_f32, false, 1_usize),
                (200.0, 375.0, 240.0, true, 1),
                (280.0, 395.0, 360.0, true, 2),
            ] {
                let ctx = egui::Context::default();
                ctx.set_pixels_per_point(ppp);
                let mut viewer = Viewer::new(&ctx, None);
                viewer.library_width = Some(init_lib);
                viewer.inspector_width = Some(init_insp);
                viewer.timeline_height = Some(init_tl);
                if with_media {
                    let poster = ctx.load_texture(
                        "test-poster",
                        egui::ColorImage::new([16, 9], Color32::DARK_GRAY),
                        egui::TextureOptions::LINEAR,
                    );
                    viewer.media.push(MediaItem {
                        path: PathBuf::from("CAM_20260725181741_0035_D.OSV"),
                        kind: MediaKind::Video,
                        poster,
                        poster_ready: true,
                        seconds: 10.0,
                        frames: 300,
                        fps: 30.0,
                    });
                }
                if n_tracks > 1 {
                    viewer.timeline.add_track();
                }
                let cid = viewer
                    .timeline
                    .add_clip(0, PathBuf::from("CAM_20260725181741_0035_D.OSV"), 10.0, 300, 30.0, Some(0.0))
                    .unwrap();
                viewer.selected_clip_id = Some(cid);

                for tab in 0..5 {
                    viewer.inspector_tab = tab;
                    let mut base: Option<(f32, f32, f32)> = None;
                    for step in 0..8 {
                        let mut raw = egui::RawInput::default();
                        raw.screen_rect = Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1200.0, 720.0),
                        ));
                        let hover_pos = match step {
                            5 => egui::pos2(init_lib, 360.0),
                            6 => egui::pos2(1200.0 - init_insp, 360.0),
                            7 => egui::pos2(600.0, 720.0 - init_tl),
                            _ => egui::pos2(180.0 + step as f32 * 90.0, 350.0 + (step % 4) as f32 * 80.0),
                        };
                        raw.events.push(egui::Event::PointerMoved(hover_pos));
                        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
                        let cur = (
                            viewer.library_width.unwrap(),
                            viewer.inspector_width.unwrap(),
                            viewer.timeline_height.unwrap(),
                        );
                        assert!(
                            (cur.0 - init_lib).abs() <= 1.0
                                && (cur.1 - init_insp).abs() <= 1.0
                                && (cur.2 - init_tl).abs() <= 1.0,
                            "Salto respecto al tamaño elegido en ppp={ppp} init=({init_lib},{init_insp},{init_tl}) tab={tab} step={step}: cur={cur:?}"
                        );
                        if step == 1 {
                            base = Some(cur);
                        } else if let Some(b) = base {
                            assert!(
                                (cur.0 - b.0).abs() < 0.2
                                    && (cur.1 - b.1).abs() < 0.2
                                    && (cur.2 - b.2).abs() < 0.2,
                                "Deriva en ppp={ppp} init=({init_lib},{init_insp},{init_tl}) media={with_media} tracks={n_tracks} tab={tab} step={step}: base={b:?} cur={cur:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn timeline_zoom_scales_deeply_and_anchors_cursor_or_playhead() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let _cid = viewer
            .timeline
            .add_clip(0, PathBuf::from("long.osv"), 20.0, 600, 30.0, Some(0.0))
            .unwrap();
        viewer.timeline_height = Some(250.0);

        // Moving a clip far right or back left on an overlay track must NOT rescale the timeline (constant px/sec)
        let ov_id = viewer
            .timeline
            .add_clip(1, PathBuf::from("overlay.osv"), 20.0, 600, 30.0, Some(0.0))
            .unwrap();
        let span_before = viewer.timeline_view_span();
        assert!((span_before - TIMELINE_BASE_SPAN_SEC).abs() < 1e-4);
        viewer.timeline.move_clip(ov_id, 1, 120.0);
        assert!(
            (viewer.timeline_view_span() - span_before).abs() < 1e-6,
            "Dragging clip right changed timeline scale!"
        );
        viewer.timeline.move_clip(ov_id, 1, 0.0);
        assert!(
            (viewer.timeline_view_span() - span_before).abs() < 1e-6,
            "Dragging clip left changed timeline scale!"
        );

        // Deep zoom reaches 0.25s visible span and anchors accurately on cursor or playhead
        viewer.timeline.move_clip(ov_id, 1, 240.0);
        viewer.playhead_sec = 250.0;
        viewer.set_timeline_zoom(MAX_TIMELINE_ZOOM, 250.0, 0.25);
        let deep_span = viewer.timeline_view_span();
        assert!(deep_span <= 0.26, "deep_span={deep_span}");
        let anchor_frac = (250.0 - f64::from(viewer.timeline_scroll)) / deep_span;
        assert!((anchor_frac - 0.25).abs() < 1e-3, "anchor_frac={anchor_frac}");

        // Zoom out via fit_timeline_zoom fits the whole timeline cleanly
        viewer.fit_timeline_zoom();
        assert!(viewer.timeline_view_span() >= viewer.timeline_duration());
        assert_eq!(viewer.timeline_scroll, 0.0);

        // Horizontal wheel/touchpad swipe slides left and right cleanly without altering zoom or height
        viewer.set_timeline_zoom(2.0, 0.0, 0.0);
        let zoom_fixed = viewer.timeline_zoom;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        raw.events.push(egui::Event::PointerMoved(egui::pos2(500.0, 600.0)));
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(-6.0, 0.0), // swipe left -> scroll right
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(viewer.timeline_scroll > 0.0, "Horizontal scroll right failed");
        assert!((viewer.timeline_zoom - zoom_fixed).abs() < 1e-5);
        let scrolled_right = viewer.timeline_scroll;

        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        raw.events.push(egui::Event::PointerMoved(egui::pos2(500.0, 600.0)));
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(6.0, 0.0), // swipe right -> scroll left
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(viewer.timeline_scroll < scrolled_right, "Horizontal scroll left failed");
        assert!((viewer.timeline_height.unwrap() - 250.0).abs() <= 1.0);
    }

    #[test]
    fn keyframe_selection_and_live_camera_sync() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let cid = viewer
            .timeline
            .add_clip(0, PathBuf::from("kf.osv"), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        viewer.selected_clip_id = Some(cid);
        viewer.playhead_sec = 2.0; // frame 60
        viewer.camera.yaw = 35.0;
        viewer.toggle_keyframe_at_playhead();
        assert_eq!(viewer.selected_keyframe, Some((cid, 60)));
        assert!((viewer.timeline.find_clip(cid).unwrap().2.edits.keyframes[&60].yaw - 35.0).abs() < 1e-4);

        viewer.playhead_sec = 5.0; // frame 150
        viewer.camera.yaw = -80.0;
        viewer.toggle_keyframe_at_playhead();
        assert_eq!(viewer.timeline.find_clip(cid).unwrap().2.edits.keyframes.len(), 2);

        // Select keyframe 60 -> playhead jumps onto frame 60 and loads yaw=35
        viewer.select_and_seek_keyframe(cid, 60, &ctx);
        assert!((viewer.playhead_sec - 2.0).abs() < 1e-4);
        assert!((viewer.camera.yaw - 35.0).abs() < 1e-4);

        // Toggle removes active keyframe when playhead sits on it
        viewer.toggle_keyframe_at_playhead();
        assert!(!viewer.timeline.find_clip(cid).unwrap().2.edits.keyframes.contains_key(&60));

        // Pressing K inserts a keyframe at the current playhead
        viewer.playhead_sec = 3.0; // frame 90
        viewer.camera.yaw = 72.0;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        raw.events.push(egui::Event::Key {
            key: egui::Key::K,
            physical_key: Some(egui::Key::K),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!((viewer.timeline.find_clip(cid).unwrap().2.edits.keyframes[&90].yaw - 72.0).abs() < 1e-4);
        assert_eq!(viewer.selected_keyframe, Some((cid, 90)));

        // Free-look during playback overrides earlier keyframe without snapping back,
        // saves current look on K, and re-aligns to keyframe curve on pause -> play.
        viewer.loading = None;
        viewer.pending_switch = None;
        viewer.playhead_sec = 4.0;
        viewer.timeline_playing = true;
        viewer.camera_free_look = true;
        viewer.camera.yaw = -135.0;
        viewer.camera.pitch = 18.0;
        assert!((viewer.camera.yaw + 135.0).abs() < 1e-4);

        // Pausing preserves free look; pressing Play again snaps back to keyframe curve
        viewer.toggle_playback(&ctx);
        assert!(!viewer.timeline_playing);
        assert!((viewer.camera.yaw + 135.0).abs() < 1e-4);

        // Saving a keyframe while looking elsewhere stores that exact view
        viewer.add_or_update_keyframe_at_playhead();
        let kf120 = viewer.timeline.find_clip(cid).unwrap().2.edits.keyframes[&120];
        assert!((kf120.yaw + 135.0).abs() < 1e-4);
        assert!((kf120.pitch - 18.0).abs() < 1e-4);
        assert!(!viewer.camera_free_look);

        // Looking away again while paused at 4.5s, then pressing Play re-aligns to interpolated keyframe curve
        viewer.playhead_sec = 4.5; // halfway between kf 120 (-135) and kf 150 (-80) -> -107.5
        viewer.camera_free_look = true;
        viewer.camera.yaw = 10.0;
        viewer.toggle_playback(&ctx);
        assert!(viewer.timeline_playing);
        assert!(!viewer.camera_free_look);
        assert!((viewer.camera.yaw + 107.5).abs() < 1e-3, "yaw={}", viewer.camera.yaw);

        // Regression: clicking Play inside UI (causing sync_camera_to_playhead during workspace())
        // must NOT falsely re-enable camera_free_look, and camera must interpolate progressively across keyframes.
        viewer.loading = None;
        viewer.pending_switch = None;
        viewer.timeline_playing = false;
        viewer.playhead_sec = 4.0; // kf 120: -135
        viewer.camera.yaw = 25.0;
        viewer.camera_free_look = true;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        raw.events.push(egui::Event::Key {
            key: egui::Key::Space,
            physical_key: Some(egui::Key::Space),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(viewer.timeline_playing);
        assert!(!viewer.camera_free_look);
        assert!((viewer.camera.yaw + 135.0).abs() < 1e-3);

        // Check progressive interpolation between kf 120 (-135 deg) and kf 150 (-80 deg)
        // with default gentle ease-in/out ("Suave ligero", easing=4)
        // AND verify that rendering framing_controls with fractional values NEVER rounds camera or enables free_look!
        viewer.inspector_tab = 0;
        viewer.timeline_playing = true;
        viewer.camera_free_look = false;
        let mut prev_yaw = -135.0_f32;
        for (t, expected_yaw) in [(4.25, -124.52_f32), (4.5, -107.5), (4.75, -91.47), (5.0, -80.0)] {
            viewer.playhead_sec = t;
            viewer.sync_camera_at(t);
            let before_cam = viewer.camera;
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 720.0),
            ));
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
            assert!(
                !viewer.camera_free_look,
                "t={t}: idle slider unexpectedly triggered camera_free_look!"
            );
            assert!(
                (viewer.camera.yaw - before_cam.yaw).abs() < 1e-5,
                "t={t}: idle slider mutated yaw from {} to {}",
                before_cam.yaw,
                viewer.camera.yaw
            );
            assert!(viewer.camera.yaw > prev_yaw);
            prev_yaw = viewer.camera.yaw;
            assert!(
                (viewer.camera.yaw - expected_yaw).abs() < 1.5,
                "t={t}: expected {expected_yaw}, got {}",
                viewer.camera.yaw
            );
        }

        // Regression: idle sliders must not round fractional pitch/roll/fov/correction either
        viewer.camera = Camera {
            yaw: 1.5254,
            pitch: 12.34,
            roll: -4.67,
            fov: 117.42,
            correction: 0.333,
            panorama: false,
        };
        viewer.camera_free_look = false;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(!viewer.camera_free_look);
        assert!((viewer.camera.yaw - 1.5254).abs() < 1e-5);
        assert!((viewer.camera.pitch - 12.34).abs() < 1e-5);
        assert!((viewer.camera.roll + 4.67).abs() < 1e-5);
        assert!((viewer.camera.fov - 117.42).abs() < 1e-4);
        assert!((viewer.camera.correction - 0.333).abs() < 1e-5);

        // Multi-clip playhead_clip fallback: selecting clip A while playhead is on clip B still allows keyframes on B
        let cid2 = viewer
            .timeline
            .add_clip(0, PathBuf::from("dummy2.osv"), 10.0, 300, 30.0, None)
            .expect("add_clip cid2");
        viewer.selected_clip_id = Some(cid);
        viewer.playhead_sec = 12.0; // inside cid2 (10..20s), outside cid (0..10s)
        let (target_cid, target_f, _) = viewer
            .current_clip_source_frame()
            .expect("should resolve clip under playhead even when another clip is selected");
        assert_eq!(target_cid, cid2);
        assert_eq!(target_f, 60);
    }

    #[test]
    fn import_modal_closes_on_outside_click() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        viewer.scan_rx = None;
        viewer.open_import_modal(&ctx);
        viewer.import_modal_selected.insert("dummy.osv".to_owned());

        // Same frame as opening click must keep modal open
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        raw.events.push(egui::Event::PointerButton {
            pos: egui::pos2(80.0, 60.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(viewer.import_modal_open);

        // Idle frame (pointer release / hover) keeps modal open
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        raw.events.push(egui::Event::PointerButton {
            pos: egui::pos2(80.0, 60.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(viewer.import_modal_open);

        // Clicking outside (on the main editor window) closes the import window
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        raw.events.push(egui::Event::PointerButton {
            pos: egui::pos2(600.0, 360.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(!viewer.import_modal_open);
        assert!(viewer.import_modal_selected.is_empty());
    }

    #[test]
    fn keyframe_drag_moves_frame_and_preserves_other_keyframes() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        viewer.scan_rx = None;
        let cid = viewer
            .timeline
            .add_clip(0, PathBuf::from("dummy.osv"), 10.0, 300, 30.0, None)
            .expect("add clip");
        let cam_a = Camera {
            yaw: 25.0,
            ..Camera::default()
        };
        let cam_b = Camera {
            yaw: -90.0,
            ..Camera::default()
        };
        if let Some((_, _, clip)) = viewer.timeline.find_clip_mut(cid) {
            clip.edits.keyframes.insert(30, cam_a); // t = 1.0s
            clip.edits.keyframes.insert(60, cam_b); // t = 2.0s
        }

        // Dragging keyframe A onto frame 60 (occupied by B) must NOT overwrite B
        let moved1 = viewer
            .move_keyframe_to_time(cid, 30, cam_a, 2.0)
            .expect("move onto occupied frame");
        assert_ne!(moved1, 60);
        {
            let kfs = &viewer.timeline.find_clip(cid).unwrap().2.edits.keyframes;
            assert_eq!(kfs.len(), 2);
            assert!((kfs[&60].yaw + 90.0).abs() < 1e-4, "keyframe B must stay intact");
            assert!((kfs[&moved1].yaw - 25.0).abs() < 1e-4);
        }

        // Dragging keyframe A further right to t = 5.0s (frame 150) moves it cleanly
        let moved2 = viewer
            .move_keyframe_to_time(cid, moved1, cam_a, 5.0)
            .expect("move to t=5.0");
        assert_eq!(moved2, 150);
        assert_eq!(viewer.selected_keyframe, Some((cid, 150)));
        {
            let kfs = &viewer.timeline.find_clip(cid).unwrap().2.edits.keyframes;
            assert_eq!(kfs.len(), 2);
            assert!((kfs[&60].yaw + 90.0).abs() < 1e-4);
            assert!((kfs[&150].yaw - 25.0).abs() < 1e-4);
        }

        // Dragging past left/right bounds clamps cleanly inside clip [0..299]
        let clamped_left = viewer
            .move_keyframe_to_time(cid, 150, cam_a, -5.0)
            .expect("clamp left");
        assert_eq!(clamped_left, 0);
        let clamped_right = viewer
            .move_keyframe_to_time(cid, 0, cam_a, 99.0)
            .expect("clamp right");
        assert_eq!(clamped_right, 299);
    }

    #[test]
    fn export_modal_stays_open_on_outside_click_and_updates_target_extension() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        viewer.scan_rx = None;
        let _ = viewer
            .timeline
            .add_clip(0, PathBuf::from("clip.osv"), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        viewer.open_export_modal();
        assert!(viewer.export_dialog.open);
        assert_eq!(
            viewer.export_target_path().extension().and_then(|e| e.to_str()),
            Some("mp4")
        );

        // Clicking outside on the backdrop must NOT close the always-on-top export modal
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 760.0),
        ));
        raw.events.push(egui::Event::PointerButton {
            pos: egui::pos2(12.0, 12.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(viewer.export_dialog.open, "Export modal must stay open on outside click");

        // Switching to AudioOnly updates target file extension dynamically
        viewer.export_dialog.mode = ExportMode::AudioOnly;
        viewer.export_dialog.audio_format = AudioFormat::Mp3;
        assert_eq!(
            viewer.export_target_path().extension().and_then(|e| e.to_str()),
            Some("mp3")
        );
        viewer.export_dialog.audio_format = AudioFormat::Wav;
        assert_eq!(
            viewer.export_target_path().extension().and_then(|e| e.to_str()),
            Some("wav")
        );
        viewer.export_dialog.audio_format = AudioFormat::Flac;
        assert_eq!(
            viewer.export_target_path().extension().and_then(|e| e.to_str()),
            Some("flac")
        );

        // Pressing Escape explicitly closes the export modal
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 760.0),
        ));
        raw.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(!viewer.export_dialog.open);
    }

    #[test]
    #[ignore = "diagnostico real de keyframes en reproduccion con OSV-001"]
    fn diagnose_keyframes_real_osv() {
        let path = std::env::var_os("REVERSE_DJI_TEST_OSV").expect("Falta REVERSE_DJI_TEST_OSV");
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, Some(PathBuf::from(path)));
        let run_frame = |ctx: &egui::Context, viewer: &mut Viewer, events: Vec<egui::Event>| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 760.0),
            ));
            raw.events = events;
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        };
        for _ in 0..200 {
            run_frame(&ctx, &mut viewer, vec![]);
            if viewer.document.is_some() && viewer.loading.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(viewer.document.is_some(), "No cargo OSV-001");
        let cid = viewer.timeline.tracks[0].clips[0].id;
        viewer.selected_clip_id = Some(cid);
        // Keyframe 1 at t=0.0 (yaw=0, pitch=0, fov=130)
        viewer.playhead_sec = 0.0;
        viewer.camera.yaw = 0.0;
        viewer.camera.pitch = 0.0;
        viewer.add_or_update_keyframe_at_playhead();
        // Seek to t=2.0, turn camera to yaw=90, pitch=20, add Keyframe 2
        viewer.seek_timeline(2.0, &ctx);
        for _ in 0..40 {
            run_frame(&ctx, &mut viewer, vec![]);
            if viewer.document.as_ref().is_some_and(|d| d.seek_to.is_none()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        viewer.camera.yaw = 90.0;
        viewer.camera.pitch = 20.0;
        viewer.add_or_update_keyframe_at_playhead();
        eprintln!(
            "keyframes={:?}",
            viewer.timeline.find_clip(cid).unwrap().2.edits.keyframes.keys().collect::<Vec<_>>()
        );
        // Seek back to 0.0 and press Play
        viewer.seek_timeline(0.0, &ctx);
        for _ in 0..40 {
            run_frame(&ctx, &mut viewer, vec![]);
            if viewer.document.as_ref().is_some_and(|d| d.seek_to.is_none()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        viewer.toggle_playback(&ctx);
        let start = Instant::now();
        let mut yaws = Vec::new();
        while start.elapsed() < std::time::Duration::from_millis(2200) {
            run_frame(&ctx, &mut viewer, vec![]);
            if yaws.last().is_none_or(|&(prev_f, _)| prev_f != viewer.document.as_ref().unwrap().frame) {
                let f = viewer.document.as_ref().unwrap().frame;
                yaws.push((f, viewer.camera.yaw));
                assert!(!viewer.camera_free_look, "free_look activo sin interaccion en f={f}");
                if yaws.len() <= 8 || yaws.len() % 10 == 0 {
                    eprintln!(
                        "f={f:03} t={:.2} playing={} free={} yaw={:.2} pitch={:.2}",
                        viewer.playhead_sec,
                        viewer.timeline_playing,
                        viewer.camera_free_look,
                        viewer.camera.yaw,
                        viewer.camera.pitch
                    );
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        let min_y = yaws.iter().map(|&(_, y)| y).fold(f32::INFINITY, f32::min);
        let max_y = yaws.iter().map(|&(_, y)| y).fold(f32::NEG_INFINITY, f32::max);
        eprintln!("frames={} min_yaw={min_y:.2} max_yaw={max_y:.2}", yaws.len());
        assert!(yaws.len() > 20 && max_y - min_y > 70.0, "No hubo interpolacion real: {yaws:?}");
        // Verify smooth monotonic progression across the sampled frames
        for w in yaws.windows(2) {
            assert!(w[1].1 >= w[0].1 - 0.1, "Salto hacia atras en yaw: {:?} -> {:?}", w[0], w[1]);
        }

        // Verify free-look while playing, then Pause -> Play re-aligns to curve
        if viewer.timeline_playing {
            viewer.toggle_playback(&ctx);
        }
        viewer.seek_timeline(0.5, &ctx);
        for _ in 0..40 {
            run_frame(&ctx, &mut viewer, vec![]);
            if viewer.document.as_ref().is_some_and(|d| d.seek_to.is_none()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        viewer.toggle_playback(&ctx);
        // Simulate user looking away during playback
        viewer.camera.yaw = -120.0;
        viewer.camera_free_look = true;
        for _ in 0..10 {
            run_frame(&ctx, &mut viewer, vec![]);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(viewer.camera_free_look);
        assert!((viewer.camera.yaw + 120.0).abs() < 1e-3, "free_look yaw drifted: {}", viewer.camera.yaw);
        // Pause preserves free look; Play again re-aligns to keyframe curve (> 0 deg)
        viewer.toggle_playback(&ctx);
        assert!(!viewer.timeline_playing);
        assert!((viewer.camera.yaw + 120.0).abs() < 1e-3);
        viewer.toggle_playback(&ctx);
        assert!(viewer.timeline_playing);
        assert!(!viewer.camera_free_look);
        assert!(viewer.camera.yaw > 10.0, "No se recoloco la camara al reanudar: {}", viewer.camera.yaw);
    }

    #[test]
    fn next_upcoming_transition_detects_cuts_within_lookahead() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let c1 = viewer
            .timeline
            .add_clip(0, PathBuf::from("a.osv"), 10.0, 300, 30.0, None)
            .unwrap();
        let c2 = viewer
            .timeline
            .add_clip(0, PathBuf::from("b.osv"), 8.0, 240, 30.0, None)
            .unwrap();

        // Far from cut (t = 2.0s, cut at 10.0s -> 8.0s away > 2.5s): no preload yet
        assert!(viewer.next_upcoming_transition(2.0, Some(c1)).is_none());

        // Within lookahead (t = 8.0s, cut at 10.0s -> 2.0s away): detects c2 at 10.0s
        let (cut_t, next) = viewer
            .next_upcoming_transition(8.0, Some(c1))
            .expect("Expected upcoming transition to c2");
        assert!((cut_t - 10.0).abs() < 1e-5);
        assert_eq!(next.id, c2);

        // No transition after last clip
        assert!(viewer.next_upcoming_transition(16.0, Some(c2)).is_none());
    }

    #[test]
    #[ignore = "diagnostico real de transicion sin corte ni tiron entre dos clips OSV"]
    fn plays_seamlessly_across_untrimmed_clip_boundary_on_real_osv() {
        let osv1 = PathBuf::from(r"E:\DJI Studio\CAM_20260725182409_0033_D.OSV");
        if !osv1.exists() {
            return;
        }
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, Some(osv1.clone()));
        let run_frame = |ctx: &egui::Context, viewer: &mut Viewer| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 720.0),
            ));
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        };
        for _ in 0..200 {
            run_frame(&ctx, &mut viewer);
            if viewer.document.is_some() && viewer.loading.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let doc = viewer.document.as_ref().expect("osv1 should load");
        let dur1 = doc.source.timing.seconds(doc.source.timing.frames);
        let frames1 = doc.source.timing.frames;
        let fps1 = 1.0 / doc.source.timing.seconds(1);
        let c1 = viewer.timeline.tracks[0].clips[0].id;
        // Append a second full untrimmed clip right after c1 on V1 (starting at frame 0 -> jump from end to 0)
        let c2 = viewer
            .timeline
            .add_clip(0, osv1.clone(), dur1, frames1, fps1, None)
            .unwrap();
        assert!((viewer.timeline.find_clip(c2).unwrap().2.timeline_start - dur1).abs() < 1e-4);

        // Start playback 1.5s before the end of untrimmed clip 1
        viewer.seek_timeline((dur1 - 1.5).max(0.0), &ctx);
        for _ in 0..80 {
            run_frame(&ctx, &mut viewer);
            if viewer.document.as_ref().is_some_and(|d| d.seek_to.is_none()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        viewer.toggle_playback(&ctx);
        assert!(viewer.timeline_playing);

        let mut saw_preload_ready = false;
        let mut crossed_to_c2 = false;
        let mut max_playhead = 0.0_f64;
        let start = Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(5) {
            run_frame(&ctx, &mut viewer);
            if viewer.preloaded_doc.is_some() {
                saw_preload_ready = true;
            }
            max_playhead = max_playhead.max(viewer.playhead_sec);
            if viewer.active_doc_clip_id == Some(c2) && viewer.playhead_sec > dur1 + 0.3 {
                crossed_to_c2 = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        eprintln!(
            "DIAG_TRANSITION: dur1={dur1:.3} max_playhead={max_playhead:.3} playing={} active_clip={:?} c1={c1} c2={c2} preloaded={saw_preload_ready} err={:?}",
            viewer.timeline_playing, viewer.active_doc_clip_id, viewer.error
        );
        assert!(saw_preload_ready, "Pre-roll should have preloaded clip 2 before the cut!");
        assert!(crossed_to_c2, "Playback stalled at end of clip 1 instead of advancing into clip 2!");
        assert!(viewer.timeline_playing, "Playback should still be running in clip 2!");
    }

    #[test]
    fn scrub_strip_nearest_finds_closest_keyframe() {
        let mk = |tag: u8| {
            let mut img = image::RgbImage::new(8, 4);
            for px in img.pixels_mut() {
                *px = image::Rgb([tag, tag, tag]);
            }
            VideoFrame::Rgb24(img)
        };
        let entries = vec![(0_u32, mk(1), 10_u64), (60, mk(2), 20), (120, mk(3), 30)];
        let nearest = |target: u32| -> u64 {
            let idx = entries.partition_point(|(f, _, _)| *f < target);
            let chosen = if idx == 0 {
                0
            } else if idx >= entries.len() {
                entries.len() - 1
            } else if target.saturating_sub(entries[idx - 1].0)
                <= entries[idx].0.saturating_sub(target)
            {
                idx - 1
            } else {
                idx
            };
            entries[chosen].2
        };
        assert_eq!(nearest(0), 10);
        assert_eq!(nearest(29), 10);
        assert_eq!(nearest(31), 20);
        assert_eq!(nearest(95), 30);
        assert_eq!(nearest(500), 30);
    }

    #[test]
    #[ignore = "diagnostico real de scrub en vivo sin bloqueo sobre OSV"]
    fn live_scrubbing_updates_video_without_blocking_ui_on_real_osv() {
        let osv1 = PathBuf::from(r"E:\DJI Studio\CAM_20260725182409_0033_D.OSV");
        if !osv1.exists() {
            return;
        }
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, Some(osv1.clone()));
        let run_frame = |ctx: &egui::Context, viewer: &mut Viewer| -> f64 {
            let t0 = Instant::now();
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 720.0),
            ));
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
            t0.elapsed().as_secs_f64() * 1000.0
        };
        for _ in 0..350 {
            run_frame(&ctx, &mut viewer);
            if viewer.document.is_some()
                && viewer.loading.is_none()
                && viewer.scrub_strip_active.is_none()
                && viewer.scrub_strips.contains_key(&path_key(&osv1))
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let strip = viewer
            .scrub_strips
            .get(&path_key(&osv1))
            .expect("ScrubStrip should extract automatically");
        let strip_frames = strip.entries.len();
        let dur = viewer.timeline_duration();

        let mut max_ui_ms = 0.0_f64;
        let mut rendered_tokens = HashSet::new();
        for step in 0..40 {
            let t = dur * (step as f64 / 39.0);
            viewer.request_live_scrub(t, &ctx);
            let ms = run_frame(&ctx, &mut viewer);
            max_ui_ms = max_ui_ms.max(ms);
            if let Some((tok, ..)) = viewer.rendered {
                rendered_tokens.insert(tok);
            }
        }
        eprintln!(
            "DIAG_SCRUB: strip_frames={strip_frames} distinct_rendered={} max_ui_ms={max_ui_ms:.2}",
            rendered_tokens.len()
        );
        assert!(
            strip_frames >= 60,
            "Expected dense ~5 FPS scrub strip, got only {strip_frames} frames"
        );
        assert!(
            rendered_tokens.len() >= 30,
            "Scrubbing should render smooth dense frames across drag, got {}",
            rendered_tokens.len()
        );
        assert!(
            max_ui_ms < 25.0,
            "Live scrubbing blocked UI thread too long: {max_ui_ms:.2} ms"
        );
    }

    #[test]
    fn inspector_respects_min_width_and_adapts_to_window_resize() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let _ = viewer
            .timeline
            .add_clip(0, PathBuf::from("clip.osv"), 10.0, 300, 30.0, Some(0.0));
        // Even if a tiny saved width is provided, Inspector enforces the 350px floor
        viewer.inspector_width = Some(140.0);

        let run_at = |ctx: &egui::Context, viewer: &mut Viewer, w: f32, h: f32| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h)));
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        };

        run_at(&ctx, &mut viewer, 1200.0, 720.0);
        run_at(&ctx, &mut viewer, 1200.0, 720.0);
        let w_1200 = viewer.inspector_width.unwrap();
        assert!(
            w_1200 >= 349.5,
            "Inspector shrank below 350px floor: {w_1200}"
        );

        // Growing the window adapts Inspector proportionally wider
        run_at(&ctx, &mut viewer, 1800.0, 900.0);
        run_at(&ctx, &mut viewer, 1800.0, 900.0);
        let w_1800 = viewer.inspector_width.unwrap();
        assert!(
            w_1800 > w_1200 + 40.0,
            "Inspector did not expand proportionally when window grew: 1200->{w_1200}, 1800->{w_1800}"
        );

        // Shrinking the window adapts Inspector narrower while never crossing below 350px floor
        run_at(&ctx, &mut viewer, 800.0, 600.0);
        run_at(&ctx, &mut viewer, 800.0, 600.0);
        let w_800 = viewer.inspector_width.unwrap();
        assert!(
            w_800 >= 349.5 && w_800 < w_1800 - 40.0,
            "Inspector did not adapt cleanly with 350px floor: 1800->{w_1800}, 800->{w_800}"
        );
    }

    #[test]
    fn imagen_subtabs_hsl_curves_wheels_and_masks_render_cleanly() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let cid = viewer
            .timeline
            .add_clip(0, PathBuf::from("clip.osv"), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        viewer.selected_clip_id = Some(cid);
        viewer.inspector_tab = 1; // Imagen
        viewer.inspector_width = Some(350.0);

        let states = [
            (0_usize, 0_usize, crate::timeline::MaskShape::None),
            (1, 0, crate::timeline::MaskShape::None), // HSL
            (1, 1, crate::timeline::MaskShape::None), // Curvas
            (1, 2, crate::timeline::MaskShape::None), // Círculo cromático
            (2, 0, crate::timeline::MaskShape::Circle), // Máscara círculo
            (2, 0, crate::timeline::MaskShape::Rectangle), // Máscara rectángulo
            (2, 0, crate::timeline::MaskShape::Linear), // Máscara lineal
        ];
        let mut base_w: Option<f32> = None;
        for (subtab, subtool, shape) in states {
            viewer.image_subtab = subtab;
            viewer.color_subtool = subtool;
            if let Some((_, _, c)) = viewer.timeline.find_clip_mut(cid) {
                c.edits.image.mask.shape = shape;
            }
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 760.0),
            ));
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
            let w = viewer.inspector_width.unwrap();
            let anchor = *base_w.get_or_insert(w);
            assert!(
                w >= 349.5 && (w - anchor).abs() <= 0.5,
                "Imagen subtab ({subtab}, {subtool}) drifted Inspector width from {anchor} to {w}"
            );
        }
    }

    #[test]
    fn touchpad_scroll_is_immediate_without_lag_and_preserves_mouse_wheel() {
        let ctx = egui::Context::default();
        let mut last_tp: Option<Instant> = None;

        // 1. Fractional Windows Precision Touchpad event applies 100% on frame 1 with zero tail on frame 2
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        raw.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -0.45),
            modifiers: egui::Modifiers::NONE,
        });
        normalize_touchpad_scroll(&mut raw, &mut last_tp);
        assert!(last_tp.is_some());
        let mut frame1_dy = 0.0_f32;
        let _ = ctx.run(raw, |ctx| {
            frame1_dy = ctx.input(|i| i.smooth_scroll_delta.y);
        });
        assert!(
            (frame1_dy - (-0.45 * 36.0)).abs() < 0.05,
            "Touchpad delta was delayed/buffered instead of immediate 1:1: {frame1_dy}"
        );
        // Next frame with no input must have ZERO phantom rubber-band drift
        let mut raw2 = egui::RawInput::default();
        raw2.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 720.0),
        ));
        let mut frame2_dy = 0.0_f32;
        let _ = ctx.run(raw2, |ctx| {
            frame2_dy = ctx.input(|i| i.smooth_scroll_delta.y);
        });
        assert!(
            frame2_dy.abs() < 1e-4,
            "Touchpad scroll left phantom drift on next frame: {frame2_dy}"
        );

        // 2. Notched physical mouse wheel (exact integer 1.0 line, no recent touchpad) stays Line unit
        let mut raw_mouse = egui::RawInput::default();
        raw_mouse.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            modifiers: egui::Modifiers::NONE,
        });
        let mut no_tp = None;
        normalize_touchpad_scroll(&mut raw_mouse, &mut no_tp);
        assert!(no_tp.is_none());
        assert_eq!(raw_mouse.events.len(), 1);
        assert!(matches!(
            raw_mouse.events[0],
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                ..
            }
        ));
    }

    #[test]
    fn shuttle_l_cycles_playback_speed_and_resets_on_pause() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        // Place clip on overlay track V2 at 5..25s so playhead at 0s plays cleanly without hitting disk
        let _ = viewer
            .timeline
            .add_clip(1, PathBuf::from("clip.osv"), 20.0, 600, 30.0, Some(5.0))
            .unwrap();
        assert!(!viewer.timeline_playing);
        assert!((viewer.playback_speed - 1.0).abs() < 1e-6);
        assert!(viewer.timeline_snap_enabled);

        let press_key = |ctx: &egui::Context, viewer: &mut Viewer, key: egui::Key| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 720.0),
            ));
            raw.events.push(egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        };

        // Paused + L -> starts playing at 1x
        press_key(&ctx, &mut viewer, egui::Key::L);
        assert!(viewer.timeline_playing);
        assert!((viewer.playback_speed - 1.0).abs() < 1e-6);

        // Playing + L -> 2x -> 4x -> 8x -> 1x
        press_key(&ctx, &mut viewer, egui::Key::L);
        assert!((viewer.playback_speed - 2.0).abs() < 1e-6);
        press_key(&ctx, &mut viewer, egui::Key::L);
        assert!((viewer.playback_speed - 4.0).abs() < 1e-6);
        press_key(&ctx, &mut viewer, egui::Key::L);
        assert!((viewer.playback_speed - 8.0).abs() < 1e-6);
        press_key(&ctx, &mut viewer, egui::Key::L);
        assert!((viewer.playback_speed - 1.0).abs() < 1e-6);

        // Accelerate to 4x, then Space pauses & resets speed to 1x
        press_key(&ctx, &mut viewer, egui::Key::L);
        press_key(&ctx, &mut viewer, egui::Key::L);
        assert!((viewer.playback_speed - 4.0).abs() < 1e-6);
        press_key(&ctx, &mut viewer, egui::Key::Space);
        assert!(!viewer.timeline_playing);
        assert!((viewer.playback_speed - 1.0).abs() < 1e-6);

        // Play again stays at 1x
        press_key(&ctx, &mut viewer, egui::Key::Space);
        assert!(viewer.timeline_playing);
        assert!((viewer.playback_speed - 1.0).abs() < 1e-6);

        // N toggles magnetic snap
        press_key(&ctx, &mut viewer, egui::Key::N);
        assert!(!viewer.timeline_snap_enabled);
        press_key(&ctx, &mut viewer, egui::Key::N);
        assert!(viewer.timeline_snap_enabled);
    }

    #[test]
    fn media_folders_create_move_rename_delete_and_remove_media() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let poster = ctx.load_texture(
            "folder-test-poster",
            egui::ColorImage::new([16, 9], Color32::DARK_GRAY),
            egui::TextureOptions::LINEAR,
        );
        let p1 = PathBuf::from("C:\\clips\\a.osv");
        let p2 = PathBuf::from("C:\\clips\\b.osv");
        viewer.media.push(MediaItem {
            path: p1.clone(),
            kind: MediaKind::Video,
            poster: poster.clone(),
            poster_ready: true,
            seconds: 8.0,
            frames: 240,
            fps: 30.0,
        });
        viewer.media.push(MediaItem {
            path: p2.clone(),
            kind: MediaKind::Video,
            poster,
            poster_ready: true,
            seconds: 6.0,
            frames: 180,
            fps: 30.0,
        });
        let _ = viewer.timeline.add_clip(0, p1.clone(), 8.0, 240, 30.0, Some(0.0));

        // Create unique folders
        let f1 = viewer.create_media_folder("B-Roll");
        let f2 = viewer.create_media_folder("b-roll");
        assert_eq!(f1, "B-Roll");
        assert_eq!(f2, "b-roll 2");

        // Move media 0 into B-Roll
        viewer.move_media_to_folder(0, Some(&f1));
        assert_eq!(viewer.media_folder_of(&p1), Some("B-Roll"));
        assert_eq!(viewer.media_count_in_folder(&f1), 1);

        // Rename folder updates assignment & active_media_folder
        viewer.active_media_folder = Some(f1.clone());
        assert!(viewer.rename_media_folder(&f1, "Aéreos"));
        assert_eq!(viewer.media_folder_of(&p1), Some("Aéreos"));
        assert_eq!(viewer.active_media_folder.as_deref(), Some("Aéreos"));

        // Deleting folder keeps media intact and returns it to root (Todos)
        viewer.delete_media_folder("Aéreos");
        assert_eq!(viewer.media_folder_of(&p1), None);
        assert_eq!(viewer.active_media_folder, None);
        assert_eq!(viewer.media.len(), 2);

        // Removing media 0 with also_remove_from_timeline removes from both bin and timeline
        viewer.remove_media_item(0, true, &ctx);
        assert_eq!(viewer.media.len(), 1);
        assert_eq!(viewer.media[0].path, p2);
        assert!(viewer.timeline.is_empty());
    }

    #[test]
    fn live_scrub_composites_all_visible_tracks_with_opacity_and_pip() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let p_v1 = PathBuf::from("C:\\clips\\base_v1.osv");
        let p_v2 = PathBuf::from("C:\\clips\\top_v2.osv");
        let _c1 = viewer
            .timeline
            .add_clip(0, p_v1.clone(), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        let c2 = viewer
            .timeline
            .add_clip(1, p_v2.clone(), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        // Make V2 semi-transparent PiP so V1 must be visible behind it during scrub
        if let Some((_, _, clip)) = viewer.timeline.find_clip_mut(c2) {
            clip.edits.opacity = 0.5;
            clip.edits.scale = 0.5;
        }
        let make_strip = |r: u8, g: u8, b: u8, tok: u64| -> Arc<ScrubStrip> {
            let mut img = image::RgbImage::new(64, 32);
            for px in img.pixels_mut() {
                *px = image::Rgb([r, g, b]);
            }
            let lenses = [
                crate::projection::Lens {
                    dimensions: (32, 32),
                    focal: [10.0, 10.0],
                    center: [16.0, 16.0],
                    radial: [0.0; 5],
                    tangent: [0.0; 2],
                    world_to_lens: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    occlusion: [[0.0; 2]; crate::projection::MAX_OCCLUSION_POINTS],
                    occlusion_count: 0,
                };
                2
            ];
            let vf = VideoFrame::Rgb24(img);
            Arc::new(ScrubStrip {
                lenses,
                entries: vec![(0, vf, tok)],
            })
        };
        viewer
            .scrub_strips
            .insert(path_key(&p_v1), make_strip(220, 40, 40, 1001));
        viewer
            .scrub_strips
            .insert(path_key(&p_v2), make_strip(40, 40, 220, 2002));

        viewer.scrub_time = Some(2.0);
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 760.0),
        ));
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        assert!(viewer.rendered.is_some(), "Multi-track scrub did not render");
        let sig_both = viewer.rendered.unwrap().5;

        // Hiding V1 changes the rendered multi-track scrub signature (proving V1 was composited!)
        viewer.timeline.tracks[0].hidden = true;
        let mut raw2 = egui::RawInput::default();
        raw2.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 760.0),
        ));
        let _ = ctx.run(raw2, |ctx| viewer.update_ui(ctx));
        let sig_v2_only = viewer.rendered.unwrap().5;
        assert_ne!(
            sig_both, sig_v2_only,
            "Live scrub ignored visible lower track V1 behind semi-transparent PiP V2"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_shell_path_normalizes_separators_and_strips_extended_prefix() {
        let p = Path::new(r"\\?\E:/DJI Studio/CAM_001.OSV");
        let norm = normalize_windows_shell_path(p);
        assert_eq!(norm, r"E:\DJI Studio\CAM_001.OSV");
        let unc = Path::new(r"\\?\UNC\server\share\clip.osv");
        assert_eq!(normalize_windows_shell_path(unc), r"\\server\share\clip.osv");
    }

    #[test]
    fn relink_media_updates_timeline_folders_and_auto_relinks_siblings() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let poster = ctx.load_texture(
            "relink-test-poster",
            egui::ColorImage::new([16, 9], Color32::DARK_GRAY),
            egui::TextureOptions::LINEAR,
        );

        let dir = std::env::temp_dir().join(format!("reversedji-relink-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let new_a = dir.join("clip_a.osv");
        let new_b = dir.join("clip_b.osv");
        std::fs::write(&new_a, b"dummy").unwrap();
        std::fs::write(&new_b, b"dummy").unwrap();

        let old_a = PathBuf::from(r"Z:\__missing__\old\clip_a.osv");
        let old_b = PathBuf::from(r"Z:\__missing__\old\clip_b.osv");
        viewer.media.push(MediaItem {
            path: old_a.clone(),
            kind: MediaKind::Video,
            poster: poster.clone(),
            poster_ready: false,
            seconds: 10.0,
            frames: 300,
            fps: 30.0,
        });
        viewer.media.push(MediaItem {
            path: old_b.clone(),
            kind: MediaKind::Video,
            poster,
            poster_ready: false,
            seconds: 8.0,
            frames: 240,
            fps: 30.0,
        });
        let folder = viewer.create_media_folder("Viaje");
        viewer.move_media_to_folder(0, Some(&folder));
        viewer.move_media_to_folder(1, Some(&folder));

        let c1 = viewer
            .timeline
            .add_clip(0, old_a.clone(), 10.0, 300, 30.0, Some(0.0))
            .unwrap();
        let c2 = viewer
            .timeline
            .add_clip(1, old_b.clone(), 8.0, 240, 30.0, Some(2.0))
            .unwrap();
        // Add custom edits to verify they survive relinking intact
        if let Some((_, _, clip)) = viewer.timeline.find_clip_mut(c1) {
            clip.edits.image.temperature = 0.42;
            clip.edits.opacity = 0.8;
        }

        // Relinking old_a -> new_a should also auto-relink offline sibling old_b -> new_b in the same folder!
        let count = viewer.relink_media_path(&old_a, new_a.clone(), &ctx);
        assert_eq!(count, 2);
        assert_eq!(viewer.media[0].path, new_a);
        assert_eq!(viewer.media[1].path, new_b);
        assert_eq!(viewer.media_folder_of(&new_a), Some("Viaje"));
        assert_eq!(viewer.media_folder_of(&new_b), Some("Viaje"));
        let (_, _, clip1) = viewer.timeline.find_clip(c1).unwrap();
        let (_, _, clip2) = viewer.timeline.find_clip(c2).unwrap();
        assert_eq!(clip1.path, new_a);
        assert_eq!(clip2.path, new_b);
        assert!((clip1.edits.image.temperature - 0.42).abs() < 1e-5);
        assert!((clip1.edits.opacity - 0.8).abs() < 1e-5);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_fullscreen_toggles_with_f_and_esc_preserving_panel_layout() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        viewer.library_width = Some(210.0);
        viewer.inspector_width = Some(370.0);
        viewer.timeline_height = Some(240.0);
        assert!(!viewer.preview_fullscreen);

        let run_key = |ctx: &egui::Context, viewer: &mut Viewer, key: Option<egui::Key>| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 760.0),
            ));
            if let Some(k) = key {
                raw.events.push(egui::Event::Key {
                    key: k,
                    physical_key: Some(k),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        };

        run_key(&ctx, &mut viewer, None);
        // F enters fullscreen preview
        run_key(&ctx, &mut viewer, Some(egui::Key::F));
        assert!(viewer.preview_fullscreen);
        // Renders cleanly in fullscreen without clobbering saved panel sizes
        run_key(&ctx, &mut viewer, None);
        assert!((viewer.library_width.unwrap() - 210.0).abs() <= 1.0);
        assert!((viewer.inspector_width.unwrap() - 370.0).abs() <= 1.0);
        assert!((viewer.timeline_height.unwrap() - 240.0).abs() <= 1.0);

        // Esc exits fullscreen preview cleanly
        run_key(&ctx, &mut viewer, Some(egui::Key::Escape));
        assert!(!viewer.preview_fullscreen);
        run_key(&ctx, &mut viewer, None);
        assert!((viewer.library_width.unwrap() - 210.0).abs() <= 1.0);
        assert!((viewer.inspector_width.unwrap() - 370.0).abs() <= 1.0);
        assert!((viewer.timeline_height.unwrap() - 240.0).abs() <= 1.0);
    }

    #[test]
    fn fast_shuttle_2x_4x_8x_runs_smoothly_with_two_overlapping_videos() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let p_v1 = PathBuf::from("C:\\clips\\shuttle_v1.osv");
        let p_v2 = PathBuf::from("C:\\clips\\shuttle_v2.osv");
        let _c1 = viewer
            .timeline
            .add_clip(0, p_v1.clone(), 20.0, 600, 30.0, Some(0.0))
            .unwrap();
        let c2 = viewer
            .timeline
            .add_clip(1, p_v2.clone(), 20.0, 600, 30.0, Some(0.0))
            .unwrap();
        if let Some((_, _, clip)) = viewer.timeline.find_clip_mut(c2) {
            clip.edits.opacity = 0.65;
            clip.edits.scale = 0.5;
        }
        let make_strip = |base_tok: u64, color: [u8; 3]| -> Arc<ScrubStrip> {
            let lenses = [
                crate::projection::Lens {
                    dimensions: (32, 32),
                    focal: [10.0, 10.0],
                    center: [16.0, 16.0],
                    radial: [0.0; 5],
                    tangent: [0.0; 2],
                    world_to_lens: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                    occlusion: [[0.0; 2]; crate::projection::MAX_OCCLUSION_POINTS],
                    occlusion_count: 0,
                };
                2
            ];
            let entries = (0..100_u32)
                .map(|i| {
                    let mut img = image::RgbImage::new(64, 32);
                    let shade = ((i * 2) % 180) as u8;
                    for px in img.pixels_mut() {
                        *px = image::Rgb([
                            color[0].saturating_add(shade / 4),
                            color[1].saturating_add(shade / 4),
                            color[2],
                        ]);
                    }
                    (i * 6, VideoFrame::Rgb24(img), base_tok + u64::from(i))
                })
                .collect();
            Arc::new(ScrubStrip { lenses, entries })
        };
        viewer
            .scrub_strips
            .insert(path_key(&p_v1), make_strip(5000, [180, 40, 40]));
        viewer
            .scrub_strips
            .insert(path_key(&p_v2), make_strip(6000, [40, 40, 180]));

        for speed in [2.0_f64, 4.0, 8.0] {
            viewer.playhead_sec = 0.0;
            viewer.timeline_playing = true;
            viewer.playback_speed = speed;
            let mut max_frame_ms = 0.0_f64;
            let mut distinct_renders = HashSet::new();
            for _ in 0..8 {
                // Simulate ~25ms wall time per tick
                viewer.last_gap_tick = Instant::now() - Duration::from_millis(25);
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 760.0),
                ));
                let t0 = Instant::now();
                let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
                max_frame_ms = max_frame_ms.max(t0.elapsed().as_secs_f64() * 1000.0);
                if let Some(view) = viewer.rendered {
                    distinct_renders.insert(view.5);
                }
            }
            // 8 ticks * 25ms = 0.20s wall time -> playhead advances ~0.20 * speed seconds
            let expected_min = 0.16 * speed;
            assert!(
                viewer.playhead_sec >= expected_min,
                "Speed {speed}x under-advanced playhead: {} < {expected_min}",
                viewer.playhead_sec
            );
            assert!(
                distinct_renders.len() >= 2,
                "Speed {speed}x failed to render distinct composite frames: {}",
                distinct_renders.len()
            );
            assert!(
                max_frame_ms < 80.0,
                "Speed {speed}x frame time too slow with 2 overlapping videos: {max_frame_ms:.2}ms"
            );
        }
    }

    #[test]
    fn shuttle_4x_8x_matches_imu_to_displayed_frame_without_tremor() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let p = PathBuf::from("handheld_imu.osv");
        let lenses = [
            crate::projection::Lens {
                dimensions: (32, 32),
                focal: [12.0, 12.0],
                center: [16.0, 16.0],
                radial: [0.0; 5],
                tangent: [0.0; 2],
                world_to_lens: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                occlusion: [[0.0, 0.0]; 16],
                occlusion_count: 0,
            },
            crate::projection::Lens {
                dimensions: (32, 32),
                focal: [12.0, 12.0],
                center: [16.0, 16.0],
                radial: [0.0; 5],
                tangent: [0.0; 2],
                world_to_lens: [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]],
                occlusion: [[0.0, 0.0]; 16],
                occlusion_count: 0,
            },
        ];

        // Strong handheld angular oscillation across 120 frames
        let orientations: Vec<Rotation> = (0..120)
            .map(|i| {
                let a = (i as f32 * 0.14).sin() * 0.25;
                let (s, c) = (a * 0.5).sin_cos();
                Rotation::from_dji_fields(c, s, 0.0, 0.0).unwrap()
            })
            .collect();
        let motion = Arc::new(crate::motion::Motion::new(orientations, 1.0 / 30.0).unwrap());

        // Populate ScrubStrip with entries every 10 frames (0, 10, 20, 30, ...)
        let entries: Vec<(u32, VideoFrame, u64)> = (0..12)
            .map(|i| {
                let f = i * 10;
                let vf = VideoFrame::Rgb24(
                    image::RgbImage::from_raw(64, 32, vec![(i * 20) as u8; 64 * 32 * 3]).unwrap(),
                );
                (f, vf, crate::playback::next_frame_token())
            })
            .collect();
        viewer
            .scrub_strips
            .insert(path_key(&p), Arc::new(ScrubStrip { lenses, entries }));

        // Attach a synthetic Source containing the handheld IMU motion
        let src = Source::synthetic_with_motion(lenses, 120, Some(motion.clone()));
        viewer.source_cache.insert(path_key(&p), src);

        let cid = viewer.timeline.add_clip(0, p, 4.0, 120, 30.0, Some(0.0)).unwrap();
        let clip = viewer.timeline.find_clip(cid).unwrap().2.clone();

        for speed in [4.0_f64, 8.0] {
            viewer.timeline_playing = true;
            viewer.playback_speed = speed;
            viewer.scrub_time = None;

            // Every target_f that maps to strip frame 20 MUST receive motion.correction(20),
            // never motion.correction(target_f) — zero sawtooth IMU tremor!
            let expected_rot_20 = motion.correction(20, clip.edits.stabilization);
            let expected_rot_30 = motion.correction(30, clip.edits.stabilization);
            assert!(
                expected_rot_20 != expected_rot_30,
                "Test motion must vary between frame 20 and 30"
            );
            for tf in 16..=24 {
                let (_, _, rot) = viewer.resolve_scrub_frame(&clip, tf).unwrap();
                assert_eq!(
                    rot.raw(),
                    expected_rot_20.raw(),
                    "Speed {speed}x applied wrong IMU rotation at target_f={tf} for strip frame 20"
                );
            }
            for tf in 26..=34 {
                let (_, _, rot) = viewer.resolve_scrub_frame(&clip, tf).unwrap();
                assert_eq!(
                    rot.raw(),
                    expected_rot_30.raw(),
                    "Speed {speed}x applied wrong IMU rotation at target_f={tf} for strip frame 30"
                );
            }
        }
    }

    #[test]
    fn timeline_marquee_box_selects_moves_and_deletes_multiple_clips() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let c1 = viewer
            .timeline
            .add_clip(0, PathBuf::from("a.osv"), 4.0, 120, 30.0, Some(0.0))
            .unwrap();
        let c2 = viewer
            .timeline
            .add_clip(0, PathBuf::from("b.osv"), 4.0, 120, 30.0, Some(4.0))
            .unwrap();
        let c3 = viewer
            .timeline
            .add_clip(1, PathBuf::from("c.osv"), 4.0, 120, 30.0, Some(3.0))
            .unwrap();
        let c4 = viewer
            .timeline
            .add_clip(1, PathBuf::from("d.osv"), 3.0, 90, 30.0, Some(10.0))
            .unwrap();
        viewer.timeline_height = Some(280.0);

        let run_frame = |viewer: &mut Viewer, events: Vec<egui::Event>| {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 760.0),
            ));
            raw.events = events;
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
        };

        // Warm up layout
        run_frame(&mut viewer, vec![]);
        run_frame(&mut viewer, vec![]);

        // Timeline panel is at bottom: y in ~480..760.
        // Empty space far to the right of all clips (~x=1100, y=565) dragged down-left across V2 & V1 (~x=150, y=690)
        let start = egui::pos2(1100.0, 565.0);
        let mid = egui::pos2(500.0, 620.0);
        let end = egui::pos2(150.0, 695.0);

        run_frame(&mut viewer, vec![egui::Event::PointerMoved(start)]);
        run_frame(
            &mut viewer,
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_frame(&mut viewer, vec![egui::Event::PointerMoved(mid)]);
        run_frame(&mut viewer, vec![egui::Event::PointerMoved(end)]);
        assert!(
            viewer.timeline_marquee.as_ref().is_some_and(|m| m.active),
            "Marquee selection should be active while dragging on empty timeline area"
        );
        run_frame(
            &mut viewer,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(viewer.timeline_marquee.is_none());
        let selected = viewer.all_selected_clip_ids();
        assert!(
            selected.len() >= 3,
            "Marquee drag should select multiple clips across V1 and V2, got {:?}",
            selected
        );
        assert!(selected.contains(&c1) && selected.contains(&c2) && selected.contains(&c3));

        // Group move on overlay clips c3 & c4 preserves exact relative spacing (+2.5s)
        let items = vec![(c3, 1, 3.0), (c4, 1, 10.0)];
        assert!(viewer.timeline.move_clip_group(&items, 2.5, 0));
        let t3 = viewer.timeline.find_clip(c3).unwrap().2.timeline_start;
        let t4 = viewer.timeline.find_clip(c4).unwrap().2.timeline_start;
        assert!((t3 - 5.5).abs() < 1e-4 && (t4 - 12.5).abs() < 1e-4);

        // Multi-delete removes all selected clips in one undoable step, and Ctrl+Z restores all of them
        viewer.set_multi_selected_clips([c2, c3]);
        let before = viewer.snapshot_undo_state();
        viewer.push_undo_state(before);
        viewer.delete_selected_clip(&ctx);
        assert!(viewer.timeline.find_clip(c2).is_none());
        assert!(viewer.timeline.find_clip(c3).is_none());
        assert!(viewer.timeline.find_clip(c1).is_some());
        assert!(viewer.timeline.find_clip(c4).is_some());

        assert!(viewer.undo(&ctx));
        assert!(viewer.timeline.find_clip(c2).is_some());
        assert!(viewer.timeline.find_clip(c3).is_some());
        let restored_sel = viewer.all_selected_clip_ids();
        assert_eq!(restored_sel, vec![c2, c3]);
    }

    #[test]
    fn projects_modal_opens_renders_cards_and_closes_on_escape() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let tmp_dir = std::env::temp_dir().join("reversedji_projects_modal_test");
        let _ = std::fs::create_dir_all(&tmp_dir);
        let p1 = tmp_dir.join("Viaje 360.rdji");
        let p2 = tmp_dir.join("Montaje Playa.rdji");

        let mut tl = TimelineProject::new();
        tl.add_clip(0, PathBuf::from("clip1.osv"), 12.5, 375, 30.0, Some(0.0));
        tl.add_clip(1, PathBuf::from("clip2.osv"), 6.0, 180, 30.0, Some(4.0));
        let saved = crate::project::SavedProject {
            media_paths: vec![PathBuf::from("clip1.osv"), PathBuf::from("clip2.osv")],
            media_folders: Vec::new(),
            media_folder_map: Vec::new(),
            timeline: tl,
            playhead_sec: 2.0,
            timeline_zoom: 1.0,
            selected_clip_idx: Some(0),
            preview_quality: PreviewQuality::Medium,
            backend: ComputeBackend::Auto,
            export_codec: ExportCodec::Auto,
            volume: 1.0,
            stitch: StitchOptions::default(),
        };
        crate::project::save_project(&p1, &saved).unwrap();
        crate::project::save_project(&p2, &saved).unwrap();

        let rgba = vec![140_u8; 320 * 180 * 4];
        assert!(crate::project::save_project_thumbnail(&p1, 320, 180, &rgba));
        let loaded_thumb = crate::project::load_project_thumbnail_rgba(&p1).unwrap();
        assert_eq!((loaded_thumb.0, loaded_thumb.1), (480, 270));

        let summary = crate::project::load_project_summary(&p1);
        assert_eq!(summary.title, "Viaje 360");
        assert_eq!(summary.clip_count, 2);
        assert!((summary.duration_sec - 12.5).abs() < 1e-3);

        viewer.recent_projects = vec![p1.clone(), p2.clone()];
        viewer.project_path = Some(p1.clone());
        viewer.projects_modal_open = true;
        let tex = ctx.load_texture(
            "test-proj-thumb",
            egui::ColorImage::from_rgba_unmultiplied([480, 270], &loaded_thumb.2),
            TextureOptions::LINEAR,
        );
        viewer.project_cards.insert(
            path_key(&p1),
            ProjectCardEntry {
                summary,
                texture: Some(tex),
            },
        );

        // Render cleanly across compact, standard, and ultra-wide window sizes
        for (sw, sh) in [(480.0, 420.0), (1280.0, 760.0), (2200.0, 1200.0)] {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(sw, sh),
            ));
            let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
            assert!(viewer.projects_modal_open);
        }

        // Pressing Escape closes the superposed Projects modal cleanly
        let mut raw_esc = egui::RawInput::default();
        raw_esc.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 760.0),
        ));
        raw_esc.events.push(egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(raw_esc, |ctx| viewer.update_ui(ctx));
        assert!(!viewer.projects_modal_open);

        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
        if let Some(tp) = crate::project::project_thumbnail_path(&p1) {
            let _ = std::fs::remove_file(tp);
        }
    }

    #[test]
    #[ignore = "diagnostico real de 2x/4x/8x con 2 videos OSV simultaneos"]
    fn benchmark_fast_shuttle_two_real_osv_videos() {
        let e1 = PathBuf::from(r"E:\DJI Studio\CAM_20260725182409_0033_D.OSV");
        let e2 = PathBuf::from(r"E:\DJI Studio\CAM_20260725181741_0035_D.OSV");
        let c1 = PathBuf::from(r"C:\Users\sdani\Videos\Tests DJI\CAM_20261208162750_0043_D.OSV");
        let (p1, p2) = if e1.is_file() && e2.is_file() {
            (e1, e2)
        } else if c1.is_file() {
            (c1.clone(), c1)
        } else {
            panic!("No real .OSV sample found on E:\\DJI Studio or C:\\Users\\sdani\\Videos\\Tests DJI");
        };
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let s1 = Source::open_with_quality(&p1, PreviewQuality::Original).unwrap();
        let s2 = if same_path(&p1, &p2) {
            s1.clone()
        } else {
            Source::open_with_quality(&p2, PreviewQuality::Original).unwrap()
        };
        let d1 = s1.timing.seconds(s1.timing.frames);
        let d2 = s2.timing.seconds(s2.timing.frames);
        let fps1 = 1.0 / s1.timing.seconds(1);
        let fps2 = 1.0 / s2.timing.seconds(1);
        viewer.source_cache.insert(path_key(&p1), s1.clone());
        viewer.source_cache.insert(path_key(&p2), s2.clone());
        let mut strip1 = None;
        s1.extract_scrub_strip_progressive(&p1, crate::playback::next_frame_token, |st| {
            strip1 = Some(st);
            true
        })
        .unwrap();
        let strip1 = Arc::new(strip1.unwrap());
        let strip2 = if same_path(&p1, &p2) {
            strip1.clone()
        } else {
            let mut st2 = None;
            s2.extract_scrub_strip_progressive(&p2, crate::playback::next_frame_token, |st| {
                st2 = Some(st);
                true
            })
            .unwrap();
            Arc::new(st2.unwrap())
        };
        viewer.scrub_strips.insert(path_key(&p1), strip1.clone());
        viewer.scrub_strips.insert(path_key(&p2), strip2);

        let _c1 = viewer
            .timeline
            .add_clip(0, p1, d1, s1.timing.frames, fps1, Some(0.0))
            .unwrap();
        let c2 = viewer
            .timeline
            .add_clip(1, p2, d2, s2.timing.frames, fps2, Some(0.0))
            .unwrap();
        if let Some((_, _, clip)) = viewer.timeline.find_clip_mut(c2) {
            clip.in_time = (d2 * 0.2).min(2.0);
            clip.edits.opacity = 0.65;
            clip.edits.scale = 0.5;
        }

        // Verify real OSV IMU stability at 4x and 8x: every resolved strip frame uses its own IMU frame
        if let Some(motion) = &s1.motion {
            let c1_clip = viewer.timeline.find_clip(_c1).unwrap().2.clone();
            viewer.timeline_playing = true;
            viewer.playback_speed = 8.0;
            for tf in 0..120 {
                let (actual_f, _, _) = strip1.nearest(tf).unwrap();
                let (_, _, rot) = viewer.resolve_scrub_frame(&c1_clip, tf).unwrap();
                assert_eq!(
                    rot.raw(),
                    motion.correction(actual_f, c1_clip.edits.stabilization).raw(),
                    "Real OSV 8x IMU mismatch at target_f={tf} (actual_f={actual_f})"
                );
            }
        }

        for speed in [2.0_f64, 4.0, 8.0] {
            viewer.playhead_sec = 0.0;
            viewer.timeline_playing = true;
            viewer.playback_speed = speed;
            let mut times_ms = Vec::new();
            let mut distinct = HashSet::new();
            for _ in 0..30 {
                viewer.last_gap_tick = Instant::now() - Duration::from_millis(33);
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1440.0, 900.0),
                ));
                let t0 = Instant::now();
                let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));
                times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                if let Some(v) = viewer.rendered {
                    distinct.insert(v.5);
                }
            }
            let avg = times_ms.iter().sum::<f64>() / times_ms.len() as f64;
            let max = times_ms.iter().copied().fold(0.0_f64, f64::max);
            eprintln!(
                "SHUTTLE {speed:.0}x (2x 8K OSV simultaneous, Original mode): avg={avg:.2}ms max={max:.2}ms playhead={:.2}s distinct_frames={}",
                viewer.playhead_sec,
                distinct.len()
            );
            assert!(avg < 16.0, "Average frame time exceeded 16ms at {speed}x: {avg:.2}ms");
        }
    }

    #[test]
    fn audio_zone_drag_and_playback_do_not_panic_and_move_cleanly() {
        let ctx = egui::Context::default();
        let mut viewer = Viewer::new(&ctx, None);
        let audio_path = PathBuf::from("test_bgm.mp3");
        let poster = ctx.load_texture(
            "audio-poster-test",
            egui::ColorImage::new([4, 4], Color32::from_rgb(13, 46, 86)),
            TextureOptions::LINEAR,
        );
        viewer.media.push(MediaItem {
            path: audio_path.clone(),
            kind: MediaKind::Audio,
            poster,
            poster_ready: true,
            seconds: 12.0,
            frames: 360,
            fps: 30.0,
        });
        viewer.waveforms.insert(
            path_key(&audio_path),
            Some(Arc::new(crate::waveform::AudioWaveform {
                bins_per_sec: 30.0,
                peaks: vec![0.4; 360],
            })),
        );

        let a1 = viewer.timeline.ensure_audio_track();
        let cid = viewer
            .timeline
            .add_clip(a1, audio_path.clone(), 12.0, 360, 30.0, Some(1.0))
            .unwrap();

        // Render initial frame
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1440.0, 900.0),
        ));
        let _ = ctx.run(raw, |ctx| viewer.update_ui(ctx));

        // Simulate dragging the audio clip horizontally & vertically (including up over V1 and down to A2)
        viewer.clip_drag = Some(ClipDragMode::Move {
            clip_id: cid,
            grab_offset_sec: 1.0,
        });
        for (px, py) in [(480.0, 820.0), (560.0, 720.0), (620.0, 855.0)] {
            let mut drag_raw = egui::RawInput::default();
            drag_raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1440.0, 900.0),
            ));
            drag_raw.events.push(egui::Event::PointerMoved(egui::pos2(px, py)));
            drag_raw.events.push(egui::Event::PointerButton {
                pos: egui::pos2(px, py),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run(drag_raw, |ctx| viewer.update_ui(ctx));
        }
        // Release drag
        let mut rel_raw = egui::RawInput::default();
        rel_raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1440.0, 900.0),
        ));
        rel_raw.events.push(egui::Event::PointerButton {
            pos: egui::pos2(620.0, 855.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run(rel_raw, |ctx| viewer.update_ui(ctx));

        // Audio clip must still be in an audio track (never in V1/V2)
        let (ti, _, _) = viewer.timeline.find_clip(cid).unwrap();
        assert!(viewer.timeline.tracks[ti].is_audio_track());

        // Selecting an audio clip under an overlapping video clip and seeking must select ONLY the audio clip
        let vid = viewer
            .timeline
            .add_clip(0, PathBuf::from("video.osv"), 12.0, 360, 30.0, Some(0.0))
            .unwrap();
        let aud_start = viewer.timeline.find_clip(cid).unwrap().2.timeline_start;
        viewer.set_single_selected_clip(Some(cid));
        viewer.seek_timeline(aud_start + 0.5, &ctx);
        assert_eq!(viewer.selected_clip_id, Some(cid));
        assert!(viewer.is_clip_selected(cid));
        assert!(!viewer.is_clip_selected(vid));

        // Simulate dragging audio media item from Medios onto timeline
        viewer.dragging_media = Some(0);
        let mut media_drag = egui::RawInput::default();
        media_drag.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1440.0, 900.0),
        ));
        media_drag
            .events
            .push(egui::Event::PointerMoved(egui::pos2(500.0, 820.0)));
        let _ = ctx.run(media_drag, |ctx| viewer.update_ui(ctx));
        viewer.dragging_media = None;
    }
}
