use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
};

use eframe::egui::{
    self, Color32, CursorIcon, Key, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2,
};

use crate::{
    backend::{BackendEngine, ComputeBackend},
    export::ExportCodec,
    motion::{Rotation, Stabilization},
    playback::Document,
    projection::{Camera, StitchOptions},
    tracking::Tracker,
};

mod workspace;

const SHELL: Color32 = Color32::from_rgb(24, 26, 30);
const VIEWPORT: Color32 = Color32::from_rgb(12, 14, 17);
const EDGE: Color32 = Color32::from_rgb(55, 59, 65);
const INK: Color32 = Color32::from_rgb(237, 239, 242);
const MUTED: Color32 = Color32::from_rgb(170, 176, 185);
const SIGNAL: Color32 = Color32::from_rgb(246, 191, 110);
const ALERT: Color32 = Color32::from_rgb(255, 170, 154);

struct MediaItem {
    path: PathBuf,
    poster: TextureHandle,
    seconds: f64,
}

#[derive(Default)]
struct Edits {
    keyframes: BTreeMap<u32, Camera>,
    stabilization: Stabilization,
    aspect_index: usize,
    easing: usize,
    trim_start: u32,
    trim_end: Option<u32>,
}

type ViewKey = (u64, Camera, Rotation, StitchOptions, [usize; 2]);

enum ExportEvent {
    Progress(u32, u32),
    Done(anyhow::Result<PathBuf>),
}

pub struct Viewer {
    document: Option<Document>,
    loading: Option<(PathBuf, Receiver<anyhow::Result<Document>>)>,
    scrub: Option<u32>,
    error: Option<String>,
    camera: Camera,
    stitch: StitchOptions,
    engine: BackendEngine,
    export_codec: ExportCodec,
    texture: Option<TextureHandle>,
    rendered: Option<ViewKey>,
    media: Vec<MediaItem>,
    inspector_open: bool,
    volume: f32,
    inspector_tab: usize,
    edits: Edits,
    saved_edits: HashMap<PathBuf, Edits>,
    tracker: Option<Tracker>,
    selecting: bool,
    selection_start: Option<egui::Pos2>,
    tracking_note: Option<&'static str>,
    tracking_curve: BTreeMap<u32, Camera>,
    export: Option<Receiver<ExportEvent>>,
    export_progress: Option<(u32, u32)>,
    export_message: Option<String>,
}

impl Viewer {
    pub fn new(ctx: &egui::Context, source: Option<PathBuf>) -> Self {
        ctx.set_theme(egui::Theme::Dark);
        let mut visuals = egui::Visuals::dark();
        visuals.override_text_color = Some(INK);
        visuals.panel_fill = SHELL;
        visuals.window_fill = SHELL;
        visuals.selection.bg_fill = Color32::from_rgb(113, 85, 49);
        visuals.selection.stroke = Stroke::new(1.0_f32, SIGNAL);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(36, 39, 44);
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(52, 56, 63);
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, MUTED);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, SIGNAL);
        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(12.0, 8.0);
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
        });
        let mut viewer = Self {
            document: None,
            loading: None,
            scrub: None,
            error: None,
            camera: Camera::default(),
            stitch: StitchOptions::default(),
            engine: BackendEngine::new(ComputeBackend::Auto),
            export_codec: ExportCodec::Auto,
            texture: None,
            rendered: None,
            media: Vec::new(),
            inspector_open: true,
            volume: 1.0,
            inspector_tab: 0,
            edits: Edits::default(),
            saved_edits: HashMap::new(),
            tracker: None,
            selecting: false,
            selection_start: None,
            tracking_note: None,
            tracking_curve: BTreeMap::new(),
            export: None,
            export_progress: None,
            export_message: None,
        };
        if let Some(path) = source {
            viewer.load(ctx, path);
        }
        viewer
    }

    fn choose(&mut self, ctx: &egui::Context) {
        if self.loading.is_none() {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Vídeo DJI 360", &["osv"])
                .pick_file()
            {
                self.load(ctx, path);
            }
        }
    }

    fn load(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.loading.is_some() {
            return;
        }
        self.error = None;
        self.scrub = None;
        if let Some(doc) = &mut self.document {
            doc.pause();
        }
        let (send, receive) = mpsc::channel();
        let worker_path = path.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let _ = send.send(Document::open(worker_path, &ctx));
            ctx.request_repaint();
        });
        self.loading = Some((path, receive));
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
            Ok(document) => {
                if !self.media.iter().any(|item| item.path == document.path) {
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
                    self.media.push(MediaItem {
                        path: document.path.clone(),
                        poster: ctx.load_texture(
                            "clip-poster",
                            egui::ColorImage::from_rgba_unmultiplied(size, &pixels),
                            TextureOptions::LINEAR,
                        ),
                        seconds: document
                            .source
                            .timing
                            .seconds(document.source.timing.frames),
                    });
                }
                if let Some(previous) = &self.document {
                    self.saved_edits
                        .insert(previous.path.clone(), std::mem::take(&mut self.edits));
                }
                self.edits = self.saved_edits.remove(&document.path).unwrap_or_default();
                let last = document.source.timing.frames - 1;
                self.edits.trim_start = self.edits.trim_start.min(last);
                self.edits.trim_end = self
                    .edits
                    .trim_end
                    .map(|end| end.clamp(self.edits.trim_start, last));
                self.edits.keyframes.retain(|frame, _| *frame <= last);
                self.document = Some(document);
                self.stop_tracking();
                self.tracking_note = None;
                self.tracking_curve.clear();
                self.camera =
                    camera_at(&self.edits.keyframes, 0, self.edits.easing).unwrap_or_default();
                self.rendered = None;
            }
            Err(error) => self.error = Some(format!("{} · {error:#}", name(&path))),
        }
    }

    fn correction(&self) -> Rotation {
        self.document
            .as_ref()
            .and_then(|doc| {
                doc.source
                    .motion
                    .as_ref()
                    .map(|motion| motion.correction(doc.frame, self.edits.stabilization))
            })
            .unwrap_or(Rotation::IDENTITY)
    }

    fn ratio(&self) -> f32 {
        if self.camera.panorama {
            2.0
        } else {
            [16.0 / 9.0, 9.0 / 16.0, 1.0, 4.0 / 3.0, 21.0 / 9.0][self.edits.aspect_index]
        }
    }

    fn stop_tracking(&mut self) {
        self.tracker = None;
        self.selecting = false;
        self.selection_start = None;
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
        } else if let Some(camera) = camera_at(&self.edits.keyframes, doc.frame, self.edits.easing)
        {
            self.camera = camera;
        }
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
            let speed = self.camera.fov / area.width().max(1.0);
            self.camera.turn(-delta.x * speed, delta.y * speed);
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        if response.hovered() {
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.zoom((-scroll * 0.002).exp());
            }
        }
        let scale = (960.0 / area.width().max(area.height())).min(1.0);
        let size = [
            (area.width() * scale).round().max(2.0) as usize,
            (area.height() * scale).round().max(2.0) as usize,
        ];
        let correction = self.correction();
        let doc = self.document.as_ref().unwrap();
        let view = (doc.frame_token, self.camera, correction, self.stitch, size);
        if self.rendered != Some(view) {
            let pixels = self.engine.render_rgba(
                &doc.clip,
                doc.frame_token,
                self.camera,
                correction,
                self.stitch,
                size[0],
                size[1],
            );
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

    fn export_mp4(&mut self, ctx: &egui::Context) {
        let Some(doc) = &mut self.document else {
            return;
        };
        let spatial_360 = self.camera.panorama
            && !self.edits.keyframes.values().any(|camera| !camera.panorama);
        let default_name = if spatial_360 {
            "panorama360.mp4"
        } else {
            "reencuadre.mp4"
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Vídeo MP4", &["mp4"])
            .set_file_name(default_name)
            .save_file()
        else {
            return;
        };
        let path = if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
        {
            path
        } else {
            path.with_extension("mp4")
        };
        doc.pause();
        let input = doc.path.clone();
        let end = self.edits.trim_end.unwrap_or(doc.source.timing.frames - 1);
        let (width, height) = if spatial_360 {
            (2560, 1280)
        } else {
            let aspect = self.ratio();
            let width = if aspect >= 1.0 {
                1280
            } else {
                (1280.0 * aspect / 2.0).round() as usize * 2
            };
            let height = if aspect <= 1.0 {
                1280
            } else {
                (1280.0 / aspect / 2.0).round() as usize * 2
            };
            (width, height)
        };
        let options = crate::export::ExportOptions {
            frames: self.edits.trim_start..=end,
            size: [width, height],
            stabilization: self.edits.stabilization,
            stitch: self.stitch,
            backend: self.engine.requested(),
            codec: self.export_codec,
            spatial_360,
        };
        let camera = self.camera;
        let keys = self.edits.keyframes.clone();
        let easing = self.edits.easing;
        let (sender, receiver) = mpsc::channel();
        self.export = Some(receiver);
        self.export_progress = Some((0, end - self.edits.trim_start + 1));
        self.export_message = None;
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = crate::export::write_mp4(
                &input,
                &path,
                options,
                |frame| camera_at(&keys, frame, easing).unwrap_or(camera),
                |done, total| {
                    sender
                        .send(ExportEvent::Progress(done, total))
                        .map_err(|_| anyhow::anyhow!("Exportación cerrada"))?;
                    ctx.request_repaint();
                    Ok(())
                },
            );
            let _ = sender.send(ExportEvent::Done(result.map(|()| path)));
            ctx.request_repaint();
        });
    }

    fn poll_export(&mut self) {
        let Some(receiver) = &self.export else {
            return;
        };
        while let Ok(event) = receiver.try_recv() {
            match event {
                ExportEvent::Progress(done, total) => self.export_progress = Some((done, total)),
                ExportEvent::Done(result) => {
                    self.export_message = Some(match result {
                        Ok(path) => format!("MP4 guardado · {}", path.display()),
                        Err(error) => format!("Error de exportación · {error:#}"),
                    });
                    self.export = None;
                    self.export_progress = None;
                    break;
                }
            }
        }
    }
}

impl eframe::App for Viewer {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_load(ctx);
        self.poll_export();
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::O)) {
            self.choose(ctx);
        }
        if let Some(path) = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .find_map(|file| file.path.clone())
        }) {
            self.load(ctx, path);
        }
        if let Some(doc) = &mut self.document {
            if self.loading.is_none()
                && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Space))
            {
                if let Err(error) = doc.toggle(ctx) {
                    self.error = Some(format!("{error:#}"));
                }
            }
            match doc.tick(ctx, self.scrub.is_some(), self.volume) {
                Ok(true) => {
                    self.rendered = None;
                    self.advance_camera();
                }
                Ok(false) => {}
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        if self.document.is_some() && !ctx.wants_keyboard_input() {
            ctx.input(|input| {
                if input.key_pressed(Key::R) {
                    self.camera = Camera::default();
                }
                let dy = i32::from(input.key_pressed(Key::ArrowUp))
                    - i32::from(input.key_pressed(Key::ArrowDown));
                let dx = i32::from(input.key_pressed(Key::ArrowRight))
                    - i32::from(input.key_pressed(Key::ArrowLeft));
                self.camera.turn(dx as f32 * 4.0, dy as f32 * 4.0);
            });
        }
        self.workspace(ctx);
    }
}

fn camera_at(keyframes: &BTreeMap<u32, Camera>, frame: u32, easing: usize) -> Option<Camera> {
    let before = keyframes.range(..=frame).next_back();
    let after = keyframes.range(frame..).next();
    match (before, after) {
        (Some((a, first)), Some((b, last))) if a != b => {
            let t = (frame - a) as f32 / (b - a) as f32;
            let t = match easing {
                1 => t * t * (3.0 - 2.0 * t),
                2 => t * t,
                3 => 1.0 - (1.0 - t) * (1.0 - t),
                _ => t,
            };
            Some(first.blend(*last, t))
        }
        (Some((_, camera)), _) | (_, Some((_, camera))) => Some(*camera),
        _ => None,
    }
}

fn timecode(seconds: f64) -> String {
    let tenths = (seconds * 10.0).floor() as u64;
    format!(
        "{:02}:{:02}.{}",
        tenths / 600,
        tenths / 10 % 60,
        tenths % 10
    )
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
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
