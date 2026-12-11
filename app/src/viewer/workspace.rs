use std::path::PathBuf;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Key, Layout, Margin, Rect, RichText,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};

use super::{ALERT, EDGE, INK, MUTED, SHELL, SIGNAL, VIEWPORT, Viewer, draw_axis, name, timecode};
use crate::projection::Camera;

const PANEL: Color32 = Color32::from_rgb(28, 30, 34);
const SUBTLE: Color32 = Color32::from_rgb(32, 35, 40);
const CLIP: Color32 = Color32::from_rgb(83, 61, 39);
const UV: Rect = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));

impl Viewer {
    pub(super) fn workspace(&mut self, ctx: &egui::Context) {
        self.toolbar(ctx);
        self.timeline(ctx);
        let width = ctx.available_rect().width();
        let library_width = (width * 0.174).clamp(150.0, 238.0);
        let inspector_width = (width * 0.179).clamp(172.0, 244.0);
        self.library(ctx, library_width);
        if self.inspector_open {
            self.inspector(ctx, inspector_width);
        }
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(SHELL)
                    .inner_margin(Margin::symmetric(8, 0)),
            )
            .show(ctx, |ui| self.player(ui));
    }

    fn toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("editor-toolbar")
            .frame(
                Frame::new()
                    .fill(SHELL)
                    .inner_margin(Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (mark, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                    draw_axis(ui, mark.center(), 8.5, SIGNAL);
                    ui.label(RichText::new("ReverseDJI").size(21.0).strong());
                    ui.separator();
                    ui.label(RichText::new("Edición 360°").size(13.0).color(MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let import = egui::Button::new(
                            RichText::new("Importar OSV").color(VIEWPORT).strong(),
                        )
                        .min_size(egui::vec2(109.0, 32.0))
                        .fill(SIGNAL)
                        .stroke(Stroke::NONE);
                        if ui
                            .add_enabled(self.loading.is_none(), import)
                            .on_hover_text("Ctrl+O")
                            .clicked()
                        {
                            self.choose(ctx);
                        }
                        let export_ready = self.document.is_some() && self.export.is_none();
                        if ui
                            .add_enabled(
                                export_ready,
                                egui::Button::new("Exportar MP4").min_size(egui::vec2(109.0, 32.0)),
                            )
                            .on_disabled_hover_text(
                                "Importa un clip para exportar en Reencuadre o Esfera 360°.",
                            )
                            .clicked()
                        {
                            self.export_mp4(ctx);
                        }
                        if ui
                            .selectable_label(self.inspector_open, "Cámara")
                            .on_hover_text("Mostrar u ocultar el inspector")
                            .clicked()
                        {
                            self.inspector_open = !self.inspector_open;
                        }
                    });
                });
            });
    }

    fn library(&mut self, ctx: &egui::Context, width: f32) {
        let mut selected: Option<PathBuf> = None;
        egui::SidePanel::left("editor-media")
            .exact_width(width)
            .resizable(false)
            .frame(panel_frame())
            .show(ctx, |ui| {
                section(ui, "Medios");
                if self.media.is_empty() {
                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("Arrastra un archivo .OSV aquí o usa Importar OSV.")
                            .color(MUTED),
                    );
                    return;
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for item in &self.media {
                        let active = self
                            .document
                            .as_ref()
                            .is_some_and(|doc| doc.path == item.path);
                        let tile =
                            (ui.available_width() - 2.0 * ui.spacing().button_padding.x - 3.0)
                                .max(1.0);
                        let button = ui
                            .add_enabled(
                                self.loading.is_none(),
                                egui::ImageButton::new(
                                    egui::Image::new(&item.poster)
                                        .fit_to_exact_size(egui::vec2(tile, tile * 9.0 / 16.0)),
                                )
                                .selected(active),
                            )
                            .on_hover_text(item.path.display().to_string());
                        button.widget_info(|| {
                            WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                self.loading.is_none(),
                                name(&item.path),
                            )
                        });
                        ui.add(
                            egui::Label::new(
                                RichText::new(name(&item.path)).size(12.0).color(if active {
                                    INK
                                } else {
                                    MUTED
                                }),
                            )
                            .truncate(),
                        )
                        .on_hover_text(item.path.display().to_string());
                        ui.label(
                            RichText::new(timecode(item.seconds))
                                .size(11.0)
                                .monospace()
                                .color(MUTED),
                        );
                        ui.add_space(10.0);
                        if button.clicked() && !active {
                            selected = Some(item.path.clone());
                        }
                    }
                });
            });
        if let Some(path) = selected {
            self.load(ctx, path);
        }
    }

    fn inspector(&mut self, ctx: &egui::Context, width: f32) {
        egui::SidePanel::right("editor-inspector")
            .exact_width(width)
            .resizable(false)
            .frame(panel_frame())
            .show(ctx, |ui| {
                section(ui, "Inspector");
                if self.document.is_none() {
                    ui.label(
                        RichText::new("Importa un vídeo para ajustar la cámara.").color(MUTED),
                    );
                    return;
                }
                ui.horizontal(|ui| {
                    let motion = if width < 205.0 { "IMU" } else { "Movimiento" };
                    for (index, label) in ["Vista", motion, "Clip"].into_iter().enumerate() {
                        ui.selectable_value(&mut self.inspector_tab, index, label);
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt(self.inspector_tab)
                    .show(ui, |ui| match self.inspector_tab {
                        1 => self.motion_controls(ui),
                        2 => self.clip_controls(ui),
                        _ => self.framing_controls(ui),
                    });
            });
    }

    fn framing_controls(&mut self, ui: &mut Ui) {
        let frame = self.document.as_ref().unwrap().frame;
        ui.label(RichText::new("Proyección").strong());
        ui.horizontal(|ui| {
            let previous = self.camera.panorama;
            ui.selectable_value(&mut self.camera.panorama, false, "Reencuadre");
            ui.selectable_value(&mut self.camera.panorama, true, "Esfera");
            if previous != self.camera.panorama {
                self.stop_tracking();
            }
        });
        if !self.camera.panorama {
            let labels = ["16:9", "9:16", "1:1", "4:3", "21:9"];
            let previous = self.edits.aspect_index;
            egui::ComboBox::from_id_salt("framing-aspect")
                .selected_text(labels[previous])
                .show_ui(ui, |ui| {
                    for (index, label) in labels.into_iter().enumerate() {
                        ui.selectable_value(&mut self.edits.aspect_index, index, label);
                    }
                });
            if previous != self.edits.aspect_index {
                self.stop_tracking();
            }
            ui.menu_button("Ajustes predefinidos", |ui| {
                for (label, fov, correction, pitch) in [
                    ("Rectilínea", 90.0, 0.0, 0.0),
                    ("Ancha", 120.0, 0.15, 0.0),
                    ("Ultrapanorámica", 150.0, 0.40, 0.0),
                    ("Bola de cristal", 240.0, 1.0, 0.0),
                    ("Asteroide", 300.0, 1.0, -89.5),
                ] {
                    if ui.button(label).clicked() {
                        self.stop_tracking();
                        self.camera.correction = correction;
                        self.camera.fov = fov;
                        self.camera.pitch = pitch;
                        self.camera.roll = 0.0;
                        ui.close_menu();
                    }
                }
            });
            let max_fov = self.camera.max_fov();
            angle(
                ui,
                "Campo de visión horizontal",
                &mut self.camera.fov,
                15.0..=max_fov,
            );
            ui.label(
                RichText::new("Corrección de perspectiva")
                    .size(12.0)
                    .color(MUTED),
            );
            if ui
                .add(egui::Slider::new(&mut self.camera.correction, 0.0..=1.0).fixed_decimals(2))
                .changed()
            {
                self.camera.fov = self.camera.fov.min(self.camera.max_fov());
                self.stop_tracking();
            }
        }
        angle(ui, "Giro", &mut self.camera.yaw, -180.0..=180.0);
        angle(ui, "Inclinación", &mut self.camera.pitch, -89.5..=89.5);
        angle(ui, "Rotación", &mut self.camera.roll, -180.0..=180.0);
        if ui.button("Centrar cámara").on_hover_text("R").clicked() {
            self.camera = Camera::default();
            self.stop_tracking();
        }
        ui.separator();
        ui.label(RichText::new("Fotogramas clave").strong());
        let present = self.edits.keyframes.contains_key(&frame);
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(if present {
                    "Actualizar"
                } else {
                    "Añadir clave"
                })
                .clicked()
            {
                self.edits.keyframes.insert(frame, self.camera);
            }
            if present && ui.button("Quitar").clicked() {
                self.edits.keyframes.remove(&frame);
            }
        });
        let labels = ["Lineal", "Suave", "Entrada", "Salida"];
        egui::ComboBox::from_id_salt("camera-easing")
            .selected_text(labels[self.edits.easing])
            .show_ui(ui, |ui| {
                for (index, label) in labels.into_iter().enumerate() {
                    ui.selectable_value(&mut self.edits.easing, index, label);
                }
            });
        let previous = self
            .edits
            .keyframes
            .range(..frame)
            .next_back()
            .map(|(frame, _)| *frame);
        let next = self
            .edits
            .keyframes
            .range(frame.saturating_add(1)..)
            .next()
            .map(|(frame, _)| *frame);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(previous.is_some(), egui::Button::new("Anterior"))
                .clicked()
            {
                self.seek_frame(previous.unwrap(), ui.ctx());
            }
            if ui
                .add_enabled(next.is_some(), egui::Button::new("Siguiente"))
                .clicked()
            {
                self.seek_frame(next.unwrap(), ui.ctx());
            }
        });
        ui.separator();
        ui.label(RichText::new("Costura y calibración").strong());
        ui.checkbox(&mut self.stitch.use_tangent, "Corrección tangencial (p1, p2)");
        ui.checkbox(&mut self.stitch.use_occlusion, "Máscara de oclusión");
        let mut feather_deg = f32::from(self.stitch.feather_tenths_deg) * 0.1;
        ui.label(
            RichText::new("Suavizado de costura")
                .size(12.0)
                .color(MUTED),
        );
        if ui
            .add(
                egui::Slider::new(&mut feather_deg, 0.5..=16.0)
                    .fixed_decimals(1)
                    .suffix("°"),
            )
            .changed()
        {
            self.stitch.feather_tenths_deg = (feather_deg * 10.0).round().clamp(5.0, 160.0) as u16;
        }
    }

    fn motion_controls(&mut self, ui: &mut Ui) {
        let has_motion = self
            .document
            .as_ref()
            .is_some_and(|doc| doc.source.motion.is_some());
        ui.label(RichText::new("Estabilización IMU").strong());
        ui.add_enabled_ui(has_motion, |ui| {
            let before = self.edits.stabilization;
            egui::ComboBox::from_id_salt("stabilization-mode")
                .width(ui.available_width())
                .selected_text(before.label())
                .show_ui(ui, |ui| {
                    for mode in crate::motion::Stabilization::ALL {
                        ui.selectable_value(&mut self.edits.stabilization, mode, mode.label());
                    }
                });
            if before != self.edits.stabilization {
                self.stop_tracking();
            }
        });
        if !has_motion {
            ui.label(
                RichText::new("No hay orientación por fotograma compatible en este clip.")
                    .color(MUTED),
            );
        }
        ui.separator();
        ui.label(RichText::new("Seguimiento de sujeto").strong());
        if self.selecting || self.tracker.is_some() {
            ui.label(if self.selecting {
                "Dibuja un recuadro sobre el sujeto en el visor."
            } else {
                "Sujeto seleccionado"
            });
            if ui.button("Detener seguimiento").clicked() {
                self.stop_tracking();
            }
        } else if ui
            .add_enabled(
                !self.camera.panorama,
                egui::Button::new("Seleccionar sujeto"),
            )
            .on_disabled_hover_text("Cambia a Reencuadre para seleccionar un sujeto.")
            .clicked()
        {
            if let Some(doc) = &mut self.document {
                doc.pause();
            }
            self.selecting = true;
            self.tracking_note = None;
        }
        if let Some(note) = self.tracking_note {
            ui.label(RichText::new(note).color(MUTED));
        }
        if self.tracking_curve.len() > 1 && ui.button("Guardar recorrido como claves").clicked() {
            self.stop_tracking();
            for (frame, pose) in std::mem::take(&mut self.tracking_curve) {
                self.edits.keyframes.entry(frame).or_insert(pose);
            }
            self.tracking_note = Some("Recorrido guardado en la línea de tiempo.");
        }
    }

    fn clip_controls(&mut self, ui: &mut Ui) {
        let doc = self.document.as_ref().unwrap();
        ui.label(RichText::new("Grabación").size(14.0).strong());
        let timing = doc.source.timing;
        property(
            ui,
            "Cadencia",
            &format!("{:.2} fps", 1.0 / timing.seconds(1)),
        );
        property(ui, "Fotogramas", &timing.frames.to_string());
        property(ui, "Formato", "OSV · HEVC");
        ui.separator();
        ui.label(RichText::new("Aceleración GPU").strong());
        let before_backend = self.engine.requested();
        let mut chosen_backend = before_backend;
        egui::ComboBox::from_id_salt("compute-backend")
            .width(ui.available_width())
            .selected_text(chosen_backend.label())
            .show_ui(ui, |ui| {
                for mode in crate::backend::ComputeBackend::ALL {
                    ui.selectable_value(&mut chosen_backend, mode, mode.label());
                }
            });
        if chosen_backend != before_backend {
            self.engine.select(chosen_backend);
            self.rendered = None;
        }
        ui.label(
            RichText::new(format!("Activo: {}", self.engine.status_label()))
                .size(11.0)
                .color(MUTED),
        );
        ui.label(
            RichText::new("Códec de exportación")
                .size(12.0)
                .color(MUTED),
        );
        egui::ComboBox::from_id_salt("export-codec")
            .width(ui.available_width())
            .selected_text(self.export_codec.label())
            .show_ui(ui, |ui| {
                for codec in crate::export::ExportCodec::ALL {
                    ui.selectable_value(&mut self.export_codec, codec, codec.label());
                }
            });
        ui.separator();
        ui.label(RichText::new("Rango de exportación").strong());
        let last = timing.frames - 1;
        let end = self.edits.trim_end.unwrap_or(last);
        property(
            ui,
            "Entrada",
            &timecode(timing.seconds(self.edits.trim_start)),
        );
        property(ui, "Salida", &timecode(timing.seconds(end + 1)));
        ui.horizontal_wrapped(|ui| {
            if ui.button("Marcar entrada").clicked() {
                self.edits.trim_start = doc.frame.min(end);
            }
            if ui.button("Marcar salida").clicked() {
                self.edits.trim_end = Some(doc.frame.max(self.edits.trim_start));
            }
            if ui.button("Restablecer").clicked() {
                self.edits.trim_start = 0;
                self.edits.trim_end = None;
            }
        });
        if doc.source.has_audio {
            ui.add_space(9.0);
            ui.separator();
            ui.add_space(5.0);
            ui.label(RichText::new("Audio").size(14.0).strong());
            ui.spacing_mut().slider_width = (ui.available_width() - 66.0).max(24.0);
            let mut percent = (self.volume * 100.0).round() as u32;
            if ui
                .add(egui::Slider::new(&mut percent, 0..=100).suffix("%"))
                .on_hover_text("Volumen de reproducción")
                .changed()
            {
                self.volume = percent as f32 / 100.0;
            }
            if let Some(error) = &doc.audio_error {
                ui.label(RichText::new("Audio no disponible").color(ALERT))
                    .on_hover_text(error);
            }
        }
    }

    fn player(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Visor 360°").size(14.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some((path, _)) = &self.loading {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Abriendo {}", name(path))).color(MUTED),
                        )
                        .truncate(),
                    );
                    ui.spinner();
                } else if self
                    .document
                    .as_ref()
                    .is_some_and(|doc| doc.seek_to.is_some())
                {
                    ui.label(RichText::new("Buscando fotograma…").color(MUTED));
                } else if self.document.is_some() {
                    ui.label(
                        RichText::new("Arrastra para mirar · Rueda para acercar")
                            .size(12.0)
                            .color(MUTED),
                    );
                }
            });
        });
        if let Some(error) = &self.error {
            let limit = ui.available_width();
            ui.add_sized(
                [limit, 26.0],
                egui::Label::new(RichText::new(error).color(ALERT)).truncate(),
            )
            .on_hover_text(error);
        }
        let canvas = egui::vec2(
            ui.available_width(),
            (ui.available_height() - 52.0).max(8.0),
        );
        ui.allocate_ui_with_layout(canvas, Layout::top_down(Align::Center), |ui| {
            let stage = Rect::from_min_size(ui.max_rect().min, canvas);
            ui.painter().rect_filled(stage, 4.0, VIEWPORT);
            if self.document.is_some() {
                let aspect = self.ratio();
                let width = (canvas.x - 12.0).min((canvas.y - 12.0) * aspect).max(4.0);
                let height = width / aspect;
                ui.add_space(((canvas.y - height) * 0.5).max(0.0));
                self.display_view(ui, egui::vec2(width, height));
            } else {
                ui.add_space((canvas.y * 0.33 - 20.0).max(4.0));
                let (mark, _) = ui.allocate_exact_size(Vec2::splat(56.0), Sense::hover());
                draw_axis(ui, mark.center(), 21.0, EDGE);
                ui.label(RichText::new("Vista previa").size(18.0).strong());
                ui.label(
                    RichText::new("Aquí puedes explorar el vídeo en 360°")
                        .size(12.0)
                        .color(MUTED),
                );
            }
            ui.allocate_space(egui::vec2(
                1.0,
                (stage.bottom() - ui.next_widget_position().y).max(0.0),
            ));
        });
        self.transport(ui);
    }

    fn transport(&mut self, ui: &mut Ui) {
        let enabled = self.loading.is_none()
            && self
                .document
                .as_ref()
                .is_some_and(|doc| doc.source.timing.frames > 1);
        let playing = self.document.as_ref().is_some_and(|doc| doc.playing);
        let (position, duration) = self.document.as_ref().map_or((0.0, 0.0), |doc| {
            let timing = doc.source.timing;
            (
                timing.seconds(self.scrub.or(doc.seek_to).unwrap_or(doc.frame)),
                timing.seconds(timing.frames),
            )
        });
        let mut toggle = false;
        let mut target = None;
        let group_width = 3.0 * 36.0 + 2.0 * ui.spacing().item_spacing.x;
        let group_left = ui.max_rect().center().x - group_width * 0.5;
        ui.horizontal(|ui| {
            ui.label(RichText::new(timecode(position)).monospace());
            ui.label(
                RichText::new(format!("/ {}", timecode(duration)))
                    .monospace()
                    .color(MUTED),
            );
            let context = ui.ctx().clone();
            ui.add_space((group_left - ui.next_widget_position().x).max(0.0));
            if icon_button(ui, enabled, "Primer fotograma", Control::Start).clicked() {
                target = Some(0);
            }
            let label = if playing { "Pausar" } else { "Reproducir" };
            if icon_button(
                ui,
                enabled,
                label,
                if playing {
                    Control::Pause
                } else {
                    Control::Play
                },
            )
            .on_hover_text(format!("{label} · Espacio"))
            .clicked()
            {
                toggle = true;
            }
            if icon_button(ui, enabled, "Último fotograma", Control::End).clicked() {
                target = self
                    .document
                    .as_ref()
                    .map(|doc| doc.source.timing.frames - 1);
            }
            if let Some(doc) = &mut self.document {
                if toggle {
                    self.error = doc.toggle(&context).err().map(|error| format!("{error:#}"));
                }
            }
            if let Some(frame) = target {
                self.seek_frame(frame, &context);
            }
        });
    }

    fn seek_frame(&mut self, frame: u32, ctx: &egui::Context) {
        self.scrub = None;
        self.stop_tracking();
        if let Some(doc) = &mut self.document {
            if frame != doc.frame || doc.seek_to.is_some() {
                self.error = doc.seek(frame, ctx).err().map(|error| {
                    doc.pause();
                    format!("{error:#}")
                });
            }
        }
    }

    fn timeline(&mut self, ctx: &egui::Context) {
        let height = ctx.screen_rect().height();
        egui::TopBottomPanel::bottom("editor-timeline")
            .default_height((height * 0.25).clamp(158.0, 248.0))
            .height_range(155.0..=(height * 0.46).max(160.0))
            .resizable(true)
            .frame(panel_frame().inner_margin(Margin::symmetric(14, 10)))
            .show(ctx, |ui| self.timeline_content(ui));
    }

    fn timeline_content(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Línea de tiempo").size(15.0).strong());
            if let Some((done, total)) = self.export_progress {
                ui.add(
                    egui::ProgressBar::new(done as f32 / total as f32)
                        .desired_width(160.0)
                        .text(format!("Exportando {done}/{total}")),
                );
            } else if let Some(message) = &self.export_message {
                ui.add(egui::Label::new(RichText::new(message).color(MUTED)).truncate())
                    .on_hover_text(message);
            } else if self.document.is_some() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new("Haz clic o arrastra para buscar")
                            .size(12.0)
                            .color(MUTED),
                    );
                });
            }
        });
        ui.separator();
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), ui.available_height().max(107.0)),
            Sense::click_and_drag(),
        );
        let enabled = self.loading.is_none()
            && self
                .document
                .as_ref()
                .is_some_and(|doc| doc.source.timing.frames > 1);
        let head_width = 92.0;
        let start = rect.left() + head_width;
        let end = (rect.right() - 21.0).max(start + 1.0);
        let track = Rect::from_min_max(
            egui::pos2(start, rect.top() + 34.0),
            egui::pos2(end, rect.top() + 94.0),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, SUBTLE);
        painter.rect_filled(
            Rect::from_min_max(rect.min, egui::pos2(start - 6.0, rect.bottom())),
            4.0,
            SHELL,
        );
        painter.text(
            egui::pos2(rect.left() + 12.0, track.center().y),
            Align2::LEFT_CENTER,
            "Vídeo 360°",
            FontId::proportional(12.0),
            MUTED,
        );
        painter.line_segment(
            [
                egui::pos2(start, track.top() - 5.0),
                egui::pos2(end, track.top() - 5.0),
            ],
            Stroke::new(1.0_f32, EDGE),
        );

        let Some(doc) = &self.document else {
            painter.rect_stroke(track, 4.0, Stroke::new(1.0_f32, EDGE), StrokeKind::Inside);
            painter.text(
                track.left_center() + egui::vec2(12.0, 0.0),
                Align2::LEFT_CENTER,
                "El clip importado aparecerá aquí",
                FontId::proportional(12.0),
                MUTED,
            );
            return;
        };
        let timing = doc.source.timing;
        let last = timing.frames - 1;
        let position = self.scrub.or(doc.seek_to).unwrap_or(doc.frame);
        response.widget_info(|| {
            WidgetInfo::slider(enabled, timing.seconds(position), "Posición en el vídeo")
        });
        let response = if enabled {
            response.on_hover_cursor(CursorIcon::PointingHand)
        } else {
            response
        };
        let mut seek = None;
        if enabled {
            if let Some(pointer) = response.interact_pointer_pos() {
                let fraction = ((pointer.x - start) / (end - start)).clamp(0.0, 1.0);
                let frame = (fraction * last as f32).round() as u32;
                if response.dragged() {
                    self.scrub = Some(frame);
                }
                if response.clicked() || response.drag_stopped() {
                    response.request_focus();
                    seek = Some(frame);
                }
            } else if response.drag_stopped() {
                seek = self.scrub;
            }
            if response.has_focus() {
                ui.input_mut(|input| {
                    if input.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) {
                        seek = Some(position.saturating_sub(1));
                    } else if input.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
                        seek = Some(position.saturating_add(1).min(last));
                    }
                });
            }
        }

        let duration = timing.seconds(last);
        ruler(ui, rect, start, end, duration);
        painter.rect_filled(track, 5.0, CLIP);
        painter.rect_stroke(
            track,
            5.0,
            Stroke::new(1.0_f32, SIGNAL.gamma_multiply(0.7)),
            StrokeKind::Inside,
        );
        if self.edits.trim_start > 0 || self.edits.trim_end.is_some() {
            let map = |frame: u32| egui::lerp(start..=end, frame as f32 / last.max(1) as f32);
            let a = map(self.edits.trim_start);
            let b = map(self.edits.trim_end.unwrap_or(last));
            for (left, right) in [(start, a), (b, end)] {
                painter.rect_filled(
                    Rect::from_min_max(
                        egui::pos2(left, track.top()),
                        egui::pos2(right, track.bottom()),
                    ),
                    0.0,
                    VIEWPORT.gamma_multiply(0.65),
                );
            }
            for x in [a, b] {
                painter.line_segment(
                    [egui::pos2(x, track.top()), egui::pos2(x, track.bottom())],
                    Stroke::new(2.0_f32, SIGNAL),
                );
            }
        }
        let has_poster = track.width() > 270.0;
        if has_poster {
            if let Some(item) = self.media.iter().find(|item| item.path == doc.path) {
                let thumb = Rect::from_min_size(
                    track.left_top() + egui::vec2(5.0, 5.0),
                    egui::vec2(88.0, 50.0),
                );
                painter.image(item.poster.id(), thumb, UV, Color32::WHITE);
            }
        }
        let offset = if has_poster { 105.0 } else { 10.0 };
        let clip_painter = ui.painter_at(track.shrink(4.0));
        clip_painter.text(
            track.left_top() + egui::vec2(offset, 13.0),
            Align2::LEFT_TOP,
            name(&doc.path),
            FontId::proportional(13.0),
            INK,
        );
        clip_painter.text(
            track.left_top() + egui::vec2(offset, 33.0),
            Align2::LEFT_TOP,
            timecode(timing.seconds(timing.frames)),
            FontId::monospace(11.0),
            SIGNAL,
        );
        for frame in self.edits.keyframes.keys() {
            let x = egui::lerp(start..=end, *frame as f32 / last.max(1) as f32);
            let y = track.bottom() - 11.0;
            painter.add(Shape::convex_polygon(
                vec![
                    egui::pos2(x, y - 5.0),
                    egui::pos2(x + 5.0, y),
                    egui::pos2(x, y + 5.0),
                    egui::pos2(x - 5.0, y),
                ],
                INK,
                Stroke::NONE,
            ));
        }
        let displayed = seek.or(self.scrub).unwrap_or(position);
        let x = egui::lerp(start..=end, displayed as f32 / last.max(1) as f32);
        painter.line_segment(
            [
                egui::pos2(x, rect.top() + 19.0),
                egui::pos2(x, rect.bottom()),
            ],
            Stroke::new(1.5_f32, SIGNAL),
        );
        painter.add(Shape::convex_polygon(
            vec![
                egui::pos2(x - 5.0, rect.top() + 18.0),
                egui::pos2(x + 5.0, rect.top() + 18.0),
                egui::pos2(x, rect.top() + 24.0),
            ],
            SIGNAL,
            Stroke::NONE,
        ));
        if response.has_focus() {
            painter.rect_stroke(
                rect.shrink(1.0),
                4.0,
                Stroke::new(1.0_f32, EDGE),
                StrokeKind::Inside,
            );
        }
        if let Some(frame) = seek {
            self.seek_frame(frame, ui.ctx());
        }
    }
}

fn panel_frame() -> Frame {
    Frame::new()
        .fill(PANEL)
        .inner_margin(Margin::symmetric(13, 9))
        .stroke(Stroke::new(1.0_f32, EDGE))
}

fn section(ui: &mut Ui, label: &str) {
    ui.label(RichText::new(label).size(15.0).strong());
    ui.separator();
    ui.add_space(5.0);
}

fn angle(ui: &mut Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>) {
    ui.label(RichText::new(label).size(12.0).color(MUTED));
    ui.spacing_mut().slider_width = (ui.available_width() - 67.0).max(24.0);
    ui.add(
        egui::Slider::new(value, range)
            .fixed_decimals(0)
            .suffix("°"),
    )
    .on_hover_text(label);
    ui.add_space(5.0);
}

fn property(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value).size(12.0));
        });
    });
}

fn ruler(ui: &Ui, rect: Rect, start: f32, end: f32, duration: f64) {
    if duration <= 0.0 {
        return;
    }
    let painter = ui.painter_at(rect);
    let minimum = duration * 65.0 / f64::from(end - start);
    let magnitude = 10.0_f64.powf(minimum.log10().floor());
    let major = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|step| step * magnitude)
        .find(|step| *step >= minimum)
        .unwrap_or(magnitude * 10.0);
    let steps = ((duration / (major / 5.0)).floor() as usize).min(500);
    for tick in 0..=steps {
        let seconds = tick as f64 * major / 5.0;
        let x = egui::lerp(start..=end, (seconds / duration) as f32);
        let baseline = rect.top() + 29.0;
        let long = tick % 5 == 0;
        let extent = if long { 7.0 } else { 3.0 };
        painter.line_segment(
            [egui::pos2(x, baseline), egui::pos2(x, baseline - extent)],
            Stroke::new(1.0_f32, if long { MUTED } else { EDGE }),
        );
        if long {
            let label = timecode(seconds);
            let label = if major >= 1.0 {
                &label[..label.len() - 2]
            } else {
                &label
            };
            if x + 44.0 <= rect.right() {
                painter.text(
                    egui::pos2(x + 2.0, rect.top() + 3.0),
                    Align2::LEFT_TOP,
                    label,
                    FontId::monospace(11.0),
                    MUTED,
                );
            }
        }
    }
}

enum Control {
    Play,
    Pause,
    Start,
    End,
}

fn icon_button(ui: &mut Ui, enabled: bool, label: &str, control: Control) -> egui::Response {
    let button = egui::Button::new("").min_size(egui::vec2(36.0, 32.0));
    let response = ui.add_enabled(enabled, button).on_hover_text(label);
    response.widget_info(|| WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let painter = ui.painter();
    let p = response.rect.center();
    let color = if enabled {
        INK
    } else {
        MUTED.gamma_multiply(0.55)
    };
    match control {
        Control::Pause => {
            for x in [-3.0, 3.0] {
                painter.line_segment(
                    [p + egui::vec2(x, -6.0), p + egui::vec2(x, 6.0)],
                    Stroke::new(2.2_f32, color),
                );
            }
        }
        control => {
            let direction = if matches!(control, Control::Start) {
                -1.0
            } else {
                1.0
            };
            painter.add(Shape::convex_polygon(
                vec![
                    p + egui::vec2(-4.0 * direction, -6.0),
                    p + egui::vec2(-4.0 * direction, 6.0),
                    p + egui::vec2(5.0 * direction, 0.0),
                ],
                color,
                Stroke::NONE,
            ));
            if !matches!(control, Control::Play) {
                let x = 7.0 * direction;
                painter.line_segment(
                    [p + egui::vec2(x, -6.0), p + egui::vec2(x, 6.0)],
                    Stroke::new(1.4_f32, color),
                );
            }
        }
    }
    response
}
