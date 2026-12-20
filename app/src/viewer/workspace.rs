use std::path::PathBuf;

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Frame, Layout, Margin, Rect, RichText,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};

use super::{
    ACCENT_BLUE, ALERT, ClipDragMode, EDGE, INK, MUTED, MediaKind, SHELL, SIGNAL, TimelineMarquee,
    VIEWPORT, Viewer, draw_axis, name, path_key, reveal_in_file_explorer, same_path, timecode,
    timecode_hundredths,
};
use crate::{discover::format_size, projection::Camera};

const PANEL: Color32 = Color32::from_rgb(22, 24, 29);
const SUBTLE: Color32 = Color32::from_rgb(29, 32, 39);
const CLIP: Color32 = Color32::from_rgb(33, 52, 74);
const CLIP_STRIPE: Color32 = Color32::from_rgb(76, 158, 255);
const CLIP_ALT: Color32 = Color32::from_rgb(52, 42, 74);
const CLIP_ALT_STRIPE: Color32 = Color32::from_rgb(165, 126, 255);
const KF_ACTIVE: Color32 = Color32::from_rgb(48, 232, 196);
const UV: Rect = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
const INSPECTOR_MIN_WIDTH: f32 = 350.0;

impl Viewer {
    pub(super) fn workspace(&mut self, ctx: &egui::Context) {
        if self.preview_fullscreen {
            self.fullscreen_preview_workspace(ctx);
            return;
        }
        self.toolbar(ctx);
        let avail_rect = ctx.available_rect();
        let width = avail_rect.width();
        let height = avail_rect.height();
        let screen_w = ctx.screen_rect().width().max(1.0);
        let ppp = ctx.pixels_per_point();
        let insp_min_w = INSPECTOR_MIN_WIDTH.min((screen_w * 0.50).max(290.0));
        let insp_max_w = (screen_w * 0.50).max(insp_min_w);
        let adapted_insp = if ctx.cumulative_pass_nr() >= 1 {
            match self.last_screen_width {
                Some((prev_sw, prev_ppp))
                    if (screen_w - prev_sw).abs() >= 2.0 && (ppp - prev_ppp).abs() < 1e-3 =>
                {
                    let prev_w = self
                        .inspector_width
                        .unwrap_or_else(|| (prev_sw * 0.26).clamp(insp_min_w, 420.0));
                    let ratio = (prev_w / prev_sw.max(1.0)).clamp(0.20, 0.50);
                    Some((screen_w * ratio).clamp(insp_min_w, insp_max_w))
                }
                _ => None,
            }
        } else {
            None
        };
        if ctx.cumulative_pass_nr() >= 1 {
            self.last_screen_width = Some((screen_w, ppp));
        }

        let default_lib = self
            .library_width
            .unwrap_or_else(|| (width * 0.174).clamp(150.0, 238.0));
        let default_insp = adapted_insp
            .or(self.inspector_width)
            .unwrap_or_else(|| (width * 0.26).clamp(insp_min_w, 420.0))
            .clamp(insp_min_w, insp_max_w);
        let default_tl = self
            .timeline_height
            .unwrap_or_else(|| (height * 0.28).clamp(185.0, 290.0));

        let tl_h = self.timeline(ctx, default_tl);
        let lib_w = self.library(ctx, default_lib);
        let insp_w = if self.inspector_open {
            self.inspector(ctx, default_insp, adapted_insp)
        } else {
            default_insp
        };
        self.timeline_height = Some(tl_h);
        self.library_width = Some(lib_w);
        if self.inspector_open {
            self.inspector_width = Some(insp_w);
        }

        let current_layout = crate::project::WorkspaceLayout {
            library_width: lib_w,
            inspector_width: self.inspector_width.unwrap_or(default_insp),
            timeline_height: tl_h,
        };
        if let Some(prev) = self.last_saved_layout {
            let changed = (prev.library_width - current_layout.library_width).abs() >= 1.0
                || (prev.inspector_width - current_layout.inspector_width).abs() >= 1.0
                || (prev.timeline_height - current_layout.timeline_height).abs() >= 1.0;
            if changed && !ctx.input(|i| i.pointer.any_down()) {
                crate::project::save_workspace_layout(current_layout);
                self.last_saved_layout = Some(current_layout);
            }
        } else {
            self.last_saved_layout = Some(current_layout);
        }
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(SHELL)
                    .inner_margin(Margin::symmetric(8, 0)),
            )
            .show(ctx, |ui| self.player(ui));

        if self.import_modal_open {
            self.media_import_modal(ctx);
        }
        if self.export_dialog.open {
            self.export_modal(ctx);
        }
        if self.projects_modal_open {
            self.projects_modal(ctx);
        }

        if let Some(idx) = self.dragging_media {
            if let Some(pos) = ctx.pointer_hover_pos() {
                if let Some(item) = self.media.get(idx) {
                    let painter = ctx.layer_painter(egui::LayerId::new(
                        egui::Order::Tooltip,
                        egui::Id::new("drag-media-ghost"),
                    ));
                    let badge = Rect::from_min_size(pos + egui::vec2(12.0, 12.0), egui::vec2(170.0, 28.0));
                    painter.rect_filled(badge, 4.0, CLIP);
                    painter.rect_stroke(badge, 4.0, Stroke::new(1.5_f32, SIGNAL), StrokeKind::Inside);
                    painter.text(
                        badge.center(),
                        Align2::CENTER_CENTER,
                        name(&item.path),
                        FontId::proportional(12.0),
                        INK,
                    );
                }
            }
            if ctx.input(|i| i.pointer.any_released()) {
                self.dragging_media = None;
            }
        }
    }

    fn toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("editor-toolbar")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(13, 15, 19))
                    .stroke(Stroke::new(1.0_f32, EDGE))
                    .inner_margin(Margin::symmetric(14, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (mark, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                    amber_glow_circle(ui.painter(), mark.center(), 6.5, 0.9);
                    draw_axis(ui, mark.center(), 8.5, SIGNAL);
                    ui.label(RichText::new("ReverseDJI").size(18.0).strong().color(INK));
                    Frame::new()
                        .fill(SUBTLE)
                        .stroke(Stroke::new(1.0_f32, EDGE))
                        .corner_radius(10.0)
                        .inner_margin(Margin::symmetric(8, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("{} · 360°", self.engine.status_label()))
                                    .size(11.0)
                                    .color(ACCENT_BLUE),
                            );
                        });
                    ui.add_space(4.0);
                    let proj_btn = egui::Button::new(
                        RichText::new("Proyectos")
                            .size(12.5)
                            .color(if self.projects_modal_open { SIGNAL } else { INK })
                            .strong(),
                    )
                    .min_size(egui::vec2(84.0, 26.0))
                    .corner_radius(5.0)
                    .fill(if self.projects_modal_open {
                        SIGNAL.gamma_multiply(0.14)
                    } else {
                        SUBTLE
                    })
                    .stroke(Stroke::new(
                        1.0_f32,
                        if self.projects_modal_open {
                            SIGNAL.gamma_multiply(0.65)
                        } else {
                            EDGE
                        },
                    ));
                    let proj_resp = ui
                        .add(proj_btn)
                        .on_hover_text("Abrir gestor de proyectos recientes y guardado (Ctrl+P)");
                    if self.projects_modal_open {
                        amber_glow_rect(ui.painter(), proj_resp.rect, 5.0, 0.8);
                    }
                    if proj_resp.clicked() {
                        if self.projects_modal_open {
                            self.projects_modal_open = false;
                        } else {
                            self.open_projects_modal(ctx);
                        }
                    }
                    let proj_label = match (&self.project_path, &self.autosave_note) {
                        (Some(p), Some(note)) => format!("{} · {note}", name(p)),
                        (Some(p), None) => name(p),
                        (None, Some(note)) => format!("Sin guardar · {note}"),
                        (None, None) => "Sin guardar".to_owned(),
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new(proj_label).size(11.5).color(MUTED))
                                .frame(false),
                        )
                        .on_hover_text("Haz clic para ver proyectos recientes y opciones de guardado")
                        .clicked()
                    {
                        self.open_projects_modal(ctx);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let can_open_export = self.document.is_some() || !self.timeline.is_empty();
                        let exporting = self.export.is_some();
                        let export_label = if let Some((done, total)) = self.export_progress {
                            let pct = (done as f32 / total.max(1) as f32 * 100.0).round() as u32;
                            format!("Exportando {pct}%")
                        } else {
                            "Exportar".to_owned()
                        };
                        let export_btn = egui::Button::new(
                            RichText::new(export_label)
                                .color(if can_open_export { VIEWPORT } else { MUTED })
                                .strong(),
                        )
                        .min_size(egui::vec2(if exporting { 126.0 } else { 96.0 }, 30.0))
                        .corner_radius(6.0)
                        .fill(if can_open_export { SIGNAL } else { SUBTLE })
                        .stroke(Stroke::NONE);
                        let export_resp = ui
                            .add_enabled(can_open_export, export_btn)
                            .on_disabled_hover_text("Importa al menos un clip para exportar.")
                            .on_hover_text("Abrir ventana de opciones de exportación");
                        if can_open_export {
                            amber_glow_rect(
                                ui.painter(),
                                export_resp.rect,
                                6.0,
                                if export_resp.hovered() { 1.45 } else { 1.0 },
                            );
                        }
                        if export_resp.clicked() {
                            self.open_export_modal();
                        }
                        if ui
                            .button("Guardar")
                            .on_hover_text("Guardar proyecto (.rdji) · Ctrl+S")
                            .clicked()
                        {
                            self.save_project(false);
                        }
                        if ui
                            .selectable_label(self.inspector_open, "Inspector")
                            .on_hover_text("Mostrar u ocultar el inspector lateral")
                            .clicked()
                        {
                            self.inspector_open = !self.inspector_open;
                        }
                    });
                });
            });
    }

    fn library(&mut self, ctx: &egui::Context, default_width: f32) -> f32 {
        let mut selected_open: Option<PathBuf> = None;
        let mut quick_add: Option<usize> = None;
        let mut open_modal = false;
        let mut open_file_picker = false;
        let mut reveal_path: Option<PathBuf> = None;
        let mut relink_path: Option<PathBuf> = None;
        let mut copy_path: Option<PathBuf> = None;
        let mut remove_media_req: Option<(usize, bool)> = None;
        let mut move_media_req: Option<(usize, Option<String>)> = None;
        let mut create_folder_and_move: Option<usize> = None;
        let mut open_folder_req: Option<Option<String>> = None;
        let mut delete_folder_req: Option<String> = None;
        let mut start_rename_folder: Option<String> = None;
        let mut commit_new_folder: Option<String> = None;
        let mut cancel_new_folder = false;
        let mut commit_rename: Option<(String, String)> = None;
        let mut cancel_rename = false;
        let mut start_new_folder = false;

        let available_count = self
            .discovered
            .iter()
            .filter(|d| !self.is_media_loaded(&d.path))
            .count();
        let max_w = (ctx.screen_rect().width() * 0.45).max(180.0);
        let pointer_released = ctx.input(|i| i.pointer.any_released());

        let panel_resp = egui::SidePanel::left("editor-media")
            .default_width(default_width.clamp(140.0, max_w))
            .width_range(140.0..=max_w)
            .resizable(true)
            .frame(panel_frame())
            .show(ctx, |ui| locked_panel_body(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Medios").size(14.0).strong().color(INK));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = if available_count > 0 {
                            format!("+ Importar ({available_count})")
                        } else {
                            "+ Importar".to_owned()
                        };
                        let imp_resp = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(label).size(11.5).color(VIEWPORT).strong(),
                                )
                                .corner_radius(4.0)
                                .fill(SIGNAL)
                                .stroke(Stroke::NONE),
                            )
                            .on_hover_text("Abrir ventana visual con portadas .OSV");
                        amber_glow_rect(
                            ui.painter(),
                            imp_resp.rect,
                            4.0,
                            if imp_resp.hovered() { 1.45 } else { 1.0 },
                        );
                        if imp_resp.clicked() {
                            open_modal = true;
                        }
                        if new_folder_icon_button(ui).clicked() {
                            start_new_folder = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("+ Audio").size(11.0).color(ACCENT_BLUE))
                                    .corner_radius(4.0)
                                    .fill(Color32::from_rgb(16, 36, 62))
                                    .stroke(Stroke::new(0.8_f32, Color32::from_rgb(42, 92, 148))),
                            )
                            .on_hover_text("Añadir archivos de audio (.mp3, .wav, .m4a, .ogg, .flac…) o vídeos")
                            .clicked()
                        {
                            open_file_picker = true;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(6.0);

                // Inline creation bar for a new folder
                if self.creating_media_folder {
                    Frame::new()
                        .fill(SUBTLE)
                        .stroke(Stroke::new(
                            0.9_f32,
                            Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 120),
                        ))
                        .corner_radius(4.0)
                        .inner_margin(Margin::symmetric(6, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let edit_w = (ui.available_width() - 62.0).max(60.0);
                                let resp = ui.add(
                                    egui::TextEdit::singleline(&mut self.new_folder_name)
                                        .hint_text("Nombre de carpeta…")
                                        .desired_width(edit_w),
                                );
                                if resp.gained_focus() || !resp.has_focus() {
                                    resp.request_focus();
                                }
                                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                if ui.small_button("Crear").clicked() || enter {
                                    commit_new_folder = Some(self.new_folder_name.clone());
                                }
                                if ui.small_button("×").clicked() || esc {
                                    cancel_new_folder = true;
                                }
                            });
                        });
                    ui.add_space(6.0);
                }

                // Inline rename bar when renaming an existing folder
                if let Some((old_name, draft)) = &mut self.renaming_media_folder {
                    Frame::new()
                        .fill(SUBTLE)
                        .stroke(Stroke::new(
                            0.9_f32,
                            Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 120),
                        ))
                        .corner_radius(4.0)
                        .inner_margin(Margin::symmetric(6, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let edit_w = (ui.available_width() - 56.0).max(60.0);
                                let resp = ui.add(
                                    egui::TextEdit::singleline(draft)
                                        .hint_text("Nuevo nombre…")
                                        .desired_width(edit_w),
                                );
                                if !resp.has_focus() {
                                    resp.request_focus();
                                }
                                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                if ui.small_button("OK").clicked() || enter {
                                    commit_rename = Some((old_name.clone(), draft.clone()));
                                }
                                if ui.small_button("×").clicked() || esc {
                                    cancel_rename = true;
                                }
                            });
                        });
                    ui.add_space(6.0);
                }

                if self.media.is_empty() && self.media_folders.is_empty() {
                    let empty_resp = Frame::new()
                        .fill(SUBTLE)
                        .stroke(Stroke::new(1.0_f32, EDGE))
                        .corner_radius(6.0)
                        .inner_margin(Margin::symmetric(12, 16))
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| {
                                let (ic, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                                amber_glow_circle(ui.painter(), ic.center(), 9.0, 0.85);
                                draw_axis(ui, ic.center(), 12.0, SIGNAL);
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("Sin clips aún")
                                        .size(13.0)
                                        .strong()
                                        .color(INK),
                                );
                                ui.label(
                                    RichText::new("Importa vídeos .OSV o archivos de audio desde tus discos o arrástralos aquí.")
                                        .size(11.5)
                                        .color(MUTED),
                                );
                                ui.add_space(6.0);
                                if self.scan_rx.is_some() {
                                    ui.spinner();
                                }
                            });
                        })
                        .response;
                    empty_resp.context_menu(|ui| {
                        if ui.button("Nueva carpeta…").clicked() {
                            start_new_folder = true;
                            ui.close_menu();
                        }
                        if ui.button("Importar vídeos…").clicked() {
                            open_modal = true;
                            ui.close_menu();
                        }
                        if ui.button("Importar audio o archivo…").clicked() {
                            open_file_picker = true;
                            ui.close_menu();
                        }
                    });
                } else {
                    // Breadcrumb bar ("Todos" or "← Todos › Carpeta") with drag-out drop target
                    ui.horizontal(|ui| {
                        if let Some(active_folder) = self.active_media_folder.clone() {
                            let (back_rect, back_resp) = ui.allocate_exact_size(
                                egui::vec2(66.0, 22.0),
                                Sense::click(),
                            );
                            let drag_over_back = self.dragging_media.is_some()
                                && ui
                                    .ctx()
                                    .pointer_hover_pos()
                                    .is_some_and(|pos| back_rect.contains(pos));
                            if back_resp.hovered() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                            let bp = ui.painter();
                            if drag_over_back {
                                amber_glow_rect(bp, back_rect, 4.0, 1.3);
                                bp.rect_filled(
                                    back_rect,
                                    4.0,
                                    Color32::from_rgba_unmultiplied(
                                        SIGNAL.r(),
                                        SIGNAL.g(),
                                        SIGNAL.b(),
                                        34,
                                    ),
                                );
                                bp.rect_stroke(
                                    back_rect,
                                    4.0,
                                    Stroke::new(1.2_f32, SIGNAL),
                                    StrokeKind::Inside,
                                );
                            } else if back_resp.hovered() {
                                bp.rect_filled(
                                    back_rect,
                                    4.0,
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 12),
                                );
                            }
                            bp.text(
                                back_rect.center(),
                                Align2::CENTER_CENTER,
                                "← Todos",
                                FontId::proportional(11.5),
                                if drag_over_back {
                                    SIGNAL
                                } else if back_resp.hovered() {
                                    INK
                                } else {
                                    MUTED
                                },
                            );
                            if back_resp.clicked() {
                                open_folder_req = Some(None);
                            }
                            if drag_over_back && pointer_released {
                                if let Some(idx) = self.dragging_media.take() {
                                    move_media_req = Some((idx, None));
                                }
                            }
                            ui.label(RichText::new("›").size(12.0).color(MUTED));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&active_folder)
                                        .size(12.5)
                                        .strong()
                                        .color(INK),
                                )
                                .truncate(),
                            );
                        } else {
                            ui.label(
                                RichText::new("Todos")
                                    .size(13.0)
                                    .color(Color32::from_rgb(220, 224, 232)),
                            );
                        }
                    });
                    ui.add_space(6.0);

                    let active_folder = self.active_media_folder.clone();
                    let visible_folders: Vec<String> = if active_folder.is_none() {
                        self.media_folders.clone()
                    } else {
                        Vec::new()
                    };
                    let visible_media_indices: Vec<usize> = self
                        .media
                        .iter()
                        .enumerate()
                        .filter(|(_, m)| {
                            self.media_folder_of(&m.path) == active_folder.as_deref()
                        })
                        .map(|(i, _)| i)
                        .collect();

                    enum BinTile {
                        Folder(String),
                        Media(usize),
                    }
                    let mut tiles: Vec<BinTile> =
                        Vec::with_capacity(visible_folders.len() + visible_media_indices.len());
                    for f in visible_folders {
                        tiles.push(BinTile::Folder(f));
                    }
                    for idx in visible_media_indices {
                        tiles.push(BinTile::Media(idx));
                    }

                    egui::ScrollArea::vertical()
                        .id_salt("media-imported-scroll")
                        .drag_to_scroll(false)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if tiles.is_empty() {
                                ui.add_space(8.0);
                                let empty_msg = if active_folder.is_some() {
                                    "Carpeta vacía.\nArrastra archivos desde Todos o usa clic derecho → Mover a carpeta."
                                } else {
                                    "Todos tus archivos están dentro de carpetas."
                                };
                                let resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(empty_msg).size(11.5).color(MUTED),
                                    )
                                    .wrap(),
                                );
                                resp.context_menu(|ui| {
                                    if ui.button("Nueva carpeta…").clicked() {
                                        start_new_folder = true;
                                        ui.close_menu();
                                    }
                                    if ui.button("Importar vídeos…").clicked() {
                                        open_modal = true;
                                        ui.close_menu();
                                    }
                                });
                                return;
                            }

                            let spacing = 8.0_f32;
                            let row_gap = 10.0_f32;
                            let avail_w = ui.available_width().max(1.0);
                            let cols = ((avail_w + spacing) / 96.0).floor().max(1.0) as usize;
                            let tile_w = ((avail_w - spacing * (cols.saturating_sub(1)) as f32)
                                / cols as f32)
                                .floor()
                                .max(64.0);
                            let thumb_h = (tile_w * 9.0 / 16.0).round().max(38.0);
                            let label_h = 16.0_f32;
                            let max_chars = ((tile_w / 6.0).floor() as usize).clamp(10, 28);
                            let folders_snapshot = self.media_folders.clone();

                            for row_start in (0..tiles.len()).step_by(cols) {
                                let row_end = (row_start + cols).min(tiles.len());
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing = egui::vec2(spacing, 0.0);
                                    for tile in &tiles[row_start..row_end] {
                                        match tile {
                                            BinTile::Folder(folder_name) => {
                                                let count = self.media_count_in_folder(folder_name);
                                                let short_name =
                                                    middle_truncate(folder_name, max_chars);
                                                let (card_rect, _) = ui.allocate_exact_size(
                                                    egui::vec2(tile_w, thumb_h + 3.0 + label_h),
                                                    Sense::hover(),
                                                );
                                                let img_rect = Rect::from_min_size(
                                                    card_rect.min,
                                                    egui::vec2(tile_w, thumb_h),
                                                );
                                                let label_rect = Rect::from_min_size(
                                                    egui::pos2(
                                                        card_rect.left(),
                                                        img_rect.bottom() + 3.0,
                                                    ),
                                                    egui::vec2(tile_w, label_h),
                                                );
                                                let resp = ui
                                                    .interact(
                                                        card_rect,
                                                        egui::Id::new(("media-folder-tile", folder_name)),
                                                        Sense::click(),
                                                    )
                                                    .on_hover_cursor(CursorIcon::PointingHand)
                                                    .on_hover_text(format!(
                                                        "Carpeta «{folder_name}» ({count} archivos)\nClic para abrir · Arrastra vídeos aquí · Clic derecho para opciones"
                                                    ));
                                                let pointer_pos = ui.ctx().pointer_hover_pos();
                                                let drag_over = self.dragging_media.is_some()
                                                    && pointer_pos
                                                        .is_some_and(|pos| card_rect.contains(pos));
                                                let hovered = resp.hovered() || drag_over;

                                                if drag_over && pointer_released {
                                                    if let Some(drag_idx) = self.dragging_media.take() {
                                                        move_media_req =
                                                            Some((drag_idx, Some(folder_name.clone())));
                                                    }
                                                } else if resp.clicked() || resp.double_clicked() {
                                                    open_folder_req = Some(Some(folder_name.clone()));
                                                }

                                                let fname_for_menu = folder_name.clone();
                                                resp.context_menu(|ui| {
                                                    ui.label(
                                                        RichText::new(format!("Carpeta: {fname_for_menu}"))
                                                            .size(11.0)
                                                            .color(MUTED),
                                                    );
                                                    ui.separator();
                                                    if ui.button("Abrir carpeta").clicked() {
                                                        open_folder_req =
                                                            Some(Some(fname_for_menu.clone()));
                                                        ui.close_menu();
                                                    }
                                                    if ui.button("Renombrar…").clicked() {
                                                        start_rename_folder =
                                                            Some(fname_for_menu.clone());
                                                        ui.close_menu();
                                                    }
                                                    ui.separator();
                                                    if ui
                                                        .button(
                                                            RichText::new("Eliminar carpeta")
                                                                .color(ALERT),
                                                        )
                                                        .on_hover_text(
                                                            "Borra la carpeta y devuelve sus archivos a Todos",
                                                        )
                                                        .clicked()
                                                    {
                                                        delete_folder_req =
                                                            Some(fname_for_menu.clone());
                                                        ui.close_menu();
                                                    }
                                                });

                                                let p = ui.painter();
                                                draw_folder_media_card(
                                                    p,
                                                    img_rect,
                                                    5.0,
                                                    count,
                                                    hovered,
                                                    drag_over,
                                                );
                                                p.text(
                                                    label_rect.left_center(),
                                                    Align2::LEFT_CENTER,
                                                    short_name,
                                                    FontId::proportional(10.5),
                                                    if hovered {
                                                        INK
                                                    } else {
                                                        Color32::from_rgb(176, 182, 194)
                                                    },
                                                );
                                            }
                                            BinTile::Media(idx_val) => {
                                                let idx = *idx_val;
                                                let item = &self.media[idx];
                                                let active = self.document.as_ref().is_some_and(
                                                    |doc| same_path(&doc.path, &item.path),
                                                );
                                                let in_timeline =
                                                    self.is_media_in_timeline(&item.path);
                                                let full_name = name(&item.path);
                                                let short_name =
                                                    middle_truncate(&full_name, max_chars);
                                                let item_path = item.path.clone();
                                                let is_offline = !item_path.exists();
                                                let item_secs = item.seconds;
                                                let item_fps = item.fps;
                                                let cur_folder = self
                                                    .media_folder_of(&item.path)
                                                    .map(str::to_owned);

                                                let (card_rect, _) = ui.allocate_exact_size(
                                                    egui::vec2(tile_w, thumb_h + 3.0 + label_h),
                                                    Sense::hover(),
                                                );
                                                let img_rect = Rect::from_min_size(
                                                    card_rect.min,
                                                    egui::vec2(tile_w, thumb_h),
                                                );
                                                let label_rect = Rect::from_min_size(
                                                    egui::pos2(
                                                        card_rect.left(),
                                                        img_rect.bottom() + 3.0,
                                                    ),
                                                    egui::vec2(tile_w, label_h),
                                                );
                                                let plus_rect = Rect::from_min_size(
                                                    img_rect.right_bottom() - egui::vec2(22.0, 22.0),
                                                    egui::vec2(18.0, 18.0),
                                                );

                                                let pointer_pos = ui.ctx().pointer_hover_pos();
                                                let card_hovered = pointer_pos
                                                    .is_some_and(|pos| card_rect.contains(pos));
                                                let plus_hovered = pointer_pos
                                                    .is_some_and(|pos| plus_rect.contains(pos));

                                                let mut clicked_plus = false;
                                                if card_hovered {
                                                    let plus_resp = ui
                                                        .interact(
                                                            plus_rect,
                                                            egui::Id::new(("media-plus", idx)),
                                                            Sense::click(),
                                                        )
                                                        .on_hover_cursor(CursorIcon::PointingHand)
                                                        .on_hover_text("Añadir al final de V1");
                                                    if plus_resp.clicked() {
                                                        quick_add = Some(idx);
                                                        clicked_plus = true;
                                                    }
                                                }

                                                let img_resp = ui
                                                    .interact(
                                                        img_rect,
                                                        egui::Id::new(("media-card", idx)),
                                                        Sense::click_and_drag(),
                                                    )
                                                    .on_hover_cursor(CursorIcon::Grab)
                                                    .on_hover_text(format!(
                                                        "{full_name}\nDuración: {} · Arrastra a una pista o carpeta · Clic derecho para más opciones",
                                                        timecode(item.seconds)
                                                    ));
                                                img_resp.widget_info(|| {
                                                    WidgetInfo::labeled(
                                                        egui::WidgetType::Button,
                                                        self.loading.is_none(),
                                                        &full_name,
                                                    )
                                                });
                                                if img_resp.drag_started() {
                                                    self.dragging_media = Some(idx);
                                                }
                                                if !clicked_plus {
                                                    if is_offline && img_resp.clicked() {
                                                        relink_path = Some(item_path.clone());
                                                    } else if img_resp.double_clicked() {
                                                        quick_add = Some(idx);
                                                    } else if img_resp.clicked()
                                                        && !active
                                                        && self.loading.is_none()
                                                    {
                                                        selected_open = Some(item.path.clone());
                                                    }
                                                }

                                                // Right-click context menu on imported media file
                                                img_resp.context_menu(|ui| {
                                                    ui.set_min_width(210.0);
                                                    ui.label(
                                                        RichText::new(middle_truncate(&full_name, 28))
                                                            .size(11.0)
                                                            .strong()
                                                            .color(INK),
                                                    );
                                                    ui.label(
                                                        RichText::new(if is_offline {
                                                            "Archivo no encontrado en disco".to_owned()
                                                        } else {
                                                            format!(
                                                                "{} · {:.0} fps",
                                                                timecode(item_secs),
                                                                item_fps
                                                            )
                                                        })
                                                        .size(10.0)
                                                        .color(if is_offline { ALERT } else { MUTED }),
                                                    );
                                                    ui.separator();
                                                    if !is_offline
                                                        && ui
                                                            .button("Añadir a la línea de tiempo")
                                                            .clicked()
                                                    {
                                                        quick_add = Some(idx);
                                                        ui.close_menu();
                                                    }
                                                    if ui
                                                        .button(if is_offline {
                                                            RichText::new("Reasignar ubicación…")
                                                                .color(SIGNAL)
                                                                .strong()
                                                        } else {
                                                            RichText::new("Reasignar ubicación…")
                                                        })
                                                        .on_hover_text(
                                                            "Elegir la nueva ruta del archivo (conserva todos los recortes, keyframes y color)",
                                                        )
                                                        .clicked()
                                                    {
                                                        relink_path = Some(item_path.clone());
                                                        ui.close_menu();
                                                    }
                                                    if ui
                                                        .button("Abrir ubicación del archivo")
                                                        .clicked()
                                                    {
                                                        reveal_path = Some(item_path.clone());
                                                        ui.close_menu();
                                                    }
                                                    if ui.button("Copiar ruta del archivo").clicked() {
                                                        copy_path = Some(item_path.clone());
                                                        ui.close_menu();
                                                    }
                                                    ui.menu_button("Mover a carpeta", |ui| {
                                                        let in_root = cur_folder.is_none();
                                                        if ui
                                                            .add_enabled(
                                                                !in_root,
                                                                egui::Button::new(if in_root {
                                                                    "✓ Todos (Raíz)"
                                                                } else {
                                                                    "Todos (Raíz)"
                                                                }),
                                                            )
                                                            .clicked()
                                                        {
                                                            move_media_req = Some((idx, None));
                                                            ui.close_menu();
                                                        }
                                                        if !folders_snapshot.is_empty() {
                                                            ui.separator();
                                                            for fname in &folders_snapshot {
                                                                let is_here =
                                                                    cur_folder.as_deref()
                                                                        == Some(fname.as_str());
                                                                let lbl = if is_here {
                                                                    format!("✓ {fname}")
                                                                } else {
                                                                    fname.clone()
                                                                };
                                                                if ui
                                                                    .add_enabled(
                                                                        !is_here,
                                                                        egui::Button::new(lbl),
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    move_media_req = Some((
                                                                        idx,
                                                                        Some(fname.clone()),
                                                                    ));
                                                                    ui.close_menu();
                                                                }
                                                            }
                                                        }
                                                        ui.separator();
                                                        if ui
                                                            .button("+ Nueva carpeta y mover")
                                                            .clicked()
                                                        {
                                                            create_folder_and_move = Some(idx);
                                                            ui.close_menu();
                                                        }
                                                    });
                                                    ui.separator();
                                                    if ui
                                                        .button(
                                                            RichText::new("Eliminar de Medios")
                                                                .color(ALERT),
                                                        )
                                                        .clicked()
                                                    {
                                                        remove_media_req = Some((idx, false));
                                                        ui.close_menu();
                                                    }
                                                    if in_timeline
                                                        && ui
                                                            .button(
                                                                RichText::new(
                                                                    "Eliminar de Medios y línea de tiempo",
                                                                )
                                                                .color(ALERT),
                                                            )
                                                            .clicked()
                                                    {
                                                        remove_media_req = Some((idx, true));
                                                        ui.close_menu();
                                                    }
                                                });

                                                let p = ui.painter();
                                                let radius = 5.0_f32;
                                                match item.kind {
                                                    MediaKind::Video | MediaKind::Image => {
                                                        p.rect_filled(
                                                            img_rect,
                                                            radius,
                                                            Color32::from_rgb(16, 18, 22),
                                                        );
                                                        egui::Image::from_texture((
                                                            item.poster.id(),
                                                            img_rect.size(),
                                                        ))
                                                        .corner_radius(radius)
                                                        .paint_at(ui, img_rect);
                                                        if item.kind == MediaKind::Video {
                                                            let top_strip = Rect::from_min_max(
                                                                img_rect.left_top(),
                                                                egui::pos2(
                                                                    img_rect.right(),
                                                                    (img_rect.top() + 18.0)
                                                                        .min(img_rect.bottom()),
                                                                ),
                                                            );
                                                            p.rect_filled(
                                                                top_strip,
                                                                egui::CornerRadius {
                                                                    nw: radius as u8,
                                                                    ne: radius as u8,
                                                                    sw: 0,
                                                                    se: 0,
                                                                },
                                                                Color32::from_rgba_unmultiplied(
                                                                    10, 12, 16, 82,
                                                                ),
                                                            );
                                                        }
                                                    }
                                                    MediaKind::Audio => {
                                                        let wf = self
                                                            .waveforms
                                                            .get(&path_key(&item.path))
                                                            .and_then(|w| w.as_deref());
                                                        draw_audio_media_card(
                                                            p,
                                                            img_rect,
                                                            radius,
                                                            wf,
                                                            &item.path,
                                                        );
                                                    }
                                                }

                                                if is_offline {
                                                    let badge = Rect::from_min_size(
                                                        img_rect.left_top()
                                                            + egui::vec2(4.0, 4.0),
                                                        egui::vec2(64.0, 14.0),
                                                    );
                                                    p.rect_filled(
                                                        badge,
                                                        3.0,
                                                        Color32::from_rgba_unmultiplied(
                                                            168, 38, 38, 225,
                                                        ),
                                                    );
                                                    p.text(
                                                        badge.center(),
                                                        Align2::CENTER_CENTER,
                                                        "Sin conexión",
                                                        FontId::proportional(9.5),
                                                        Color32::from_rgb(255, 242, 242),
                                                    );
                                                } else if in_timeline {
                                                    let badge = Rect::from_min_size(
                                                        img_rect.left_top()
                                                            + egui::vec2(4.0, 4.0),
                                                        egui::vec2(44.0, 14.0),
                                                    );
                                                    p.rect_filled(
                                                        badge,
                                                        3.0,
                                                        Color32::from_rgba_unmultiplied(
                                                            12, 14, 18, 205,
                                                        ),
                                                    );
                                                    p.text(
                                                        badge.center(),
                                                        Align2::CENTER_CENTER,
                                                        "Añadido",
                                                        FontId::proportional(9.5),
                                                        Color32::from_rgb(238, 241, 246),
                                                    );
                                                }

                                                if item.kind != MediaKind::Image {
                                                    let dur = timecode(item.seconds);
                                                    let pos = img_rect.right_top()
                                                        + egui::vec2(-5.0, 3.5);
                                                    p.text(
                                                        pos + egui::vec2(0.8, 0.8),
                                                        Align2::RIGHT_TOP,
                                                        &dur,
                                                        FontId::proportional(10.5),
                                                        Color32::from_black_alpha(185),
                                                    );
                                                    p.text(
                                                        pos,
                                                        Align2::RIGHT_TOP,
                                                        dur,
                                                        FontId::proportional(10.5),
                                                        Color32::from_rgb(242, 245, 250),
                                                    );
                                                }

                                                let border = if is_offline {
                                                    Stroke::new(1.4_f32, ALERT)
                                                } else if active {
                                                    Stroke::new(1.5_f32, SIGNAL)
                                                } else if card_hovered {
                                                    Stroke::new(
                                                        1.1_f32,
                                                        Color32::from_rgba_unmultiplied(
                                                            255, 255, 255, 115,
                                                        ),
                                                    )
                                                } else if item.kind == MediaKind::Audio {
                                                    Stroke::new(
                                                        1.0_f32,
                                                        Color32::from_rgb(24, 66, 112),
                                                    )
                                                } else {
                                                    Stroke::new(
                                                        0.8_f32,
                                                        Color32::from_rgba_unmultiplied(
                                                            255, 255, 255, 18,
                                                        ),
                                                    )
                                                };
                                                p.rect_stroke(
                                                    img_rect,
                                                    radius,
                                                    border,
                                                    StrokeKind::Inside,
                                                );
                                                if active {
                                                    amber_glow_rect(p, img_rect, radius, 0.85);
                                                }

                                                if card_hovered {
                                                    let fill = if plus_hovered {
                                                        SIGNAL
                                                    } else {
                                                        Color32::from_rgba_unmultiplied(
                                                            18, 21, 27, 225,
                                                        )
                                                    };
                                                    let plus_col = if plus_hovered {
                                                        VIEWPORT
                                                    } else {
                                                        INK
                                                    };
                                                    if plus_hovered {
                                                        amber_glow_rect(p, plus_rect, 4.0, 1.35);
                                                    }
                                                    p.rect_filled(plus_rect, 4.0, fill);
                                                    if !plus_hovered {
                                                        p.rect_stroke(
                                                            plus_rect,
                                                            4.0,
                                                            Stroke::new(
                                                                0.8_f32,
                                                                Color32::from_rgba_unmultiplied(
                                                                    255, 255, 255, 70,
                                                                ),
                                                            ),
                                                            StrokeKind::Inside,
                                                        );
                                                    }
                                                    let c = plus_rect.center();
                                                    let arm = 3.6_f32;
                                                    p.line_segment(
                                                        [
                                                            c - egui::vec2(arm, 0.0),
                                                            c + egui::vec2(arm, 0.0),
                                                        ],
                                                        Stroke::new(1.5_f32, plus_col),
                                                    );
                                                    p.line_segment(
                                                        [
                                                            c - egui::vec2(0.0, arm),
                                                            c + egui::vec2(0.0, arm),
                                                        ],
                                                        Stroke::new(1.5_f32, plus_col),
                                                    );
                                                }

                                                p.text(
                                                    label_rect.left_center(),
                                                    Align2::LEFT_CENTER,
                                                    short_name,
                                                    FontId::proportional(10.5),
                                                    if active || card_hovered {
                                                        INK
                                                    } else {
                                                        Color32::from_rgb(164, 170, 182)
                                                    },
                                                );
                                            }
                                        }
                                    }
                                });
                                ui.add_space(row_gap);
                            }

                            // Empty filler below grid so right-clicking blank space also offers folder creation
                            let rem_h = ui.available_height().max(24.0);
                            let (_, bg_resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width().max(1.0), rem_h),
                                Sense::click(),
                            );
                            bg_resp.context_menu(|ui| {
                                if ui.button("Nueva carpeta…").clicked() {
                                    start_new_folder = true;
                                    ui.close_menu();
                                }
                                if ui.button("Importar vídeos…").clicked() {
                                    open_modal = true;
                                    ui.close_menu();
                                }
                                if ui.button("Importar audio o archivo…").clicked() {
                                    open_file_picker = true;
                                    ui.close_menu();
                                }
                            });
                        });
                }
            }));

        if start_new_folder {
            self.creating_media_folder = true;
            self.new_folder_name.clear();
            self.renaming_media_folder = None;
        }
        if cancel_new_folder {
            self.creating_media_folder = false;
            self.new_folder_name.clear();
        }
        if let Some(raw_name) = commit_new_folder {
            let _ = self.create_media_folder(&raw_name);
            self.creating_media_folder = false;
            self.new_folder_name.clear();
        }
        if let Some(old_name) = start_rename_folder {
            self.creating_media_folder = false;
            self.renaming_media_folder = Some((old_name.clone(), old_name));
        }
        if cancel_rename {
            self.renaming_media_folder = None;
        }
        if let Some((old_name, new_name)) = commit_rename {
            self.rename_media_folder(&old_name, &new_name);
            self.renaming_media_folder = None;
        }
        if let Some(folder_name) = delete_folder_req {
            self.delete_media_folder(&folder_name);
        }
        if let Some(target_folder) = open_folder_req {
            self.active_media_folder = target_folder;
        }
        if let Some((idx, folder)) = move_media_req {
            self.move_media_to_folder(idx, folder.as_deref());
        }
        if let Some(idx) = create_folder_and_move {
            let created = self.create_media_folder("");
            self.move_media_to_folder(idx, Some(&created));
            self.renaming_media_folder = Some((created.clone(), created));
        }
        if let Some(path) = reveal_path {
            reveal_in_file_explorer(&path);
        }
        if let Some(path) = relink_path {
            self.relink_media_dialog(path, ctx);
        }
        if let Some(path) = copy_path {
            ctx.copy_text(path.display().to_string());
            self.export_message = Some("Ruta copiada al portapapeles".to_owned());
        }
        if let Some((idx, also_timeline)) = remove_media_req {
            self.remove_media_item(idx, also_timeline, ctx);
        }
        if open_modal {
            self.open_import_modal(ctx);
        }
        if open_file_picker {
            self.choose(ctx);
        }
        if let Some(path) = selected_open {
            self.load(ctx, path);
        }
        if let Some(idx) = quick_add {
            if let Some(item) = self.media.get(idx).cloned() {
                let (target_track, start_at) = if item.kind == MediaKind::Audio {
                    (self.timeline.ensure_audio_track(), Some(self.playhead_sec))
                } else {
                    (0, None)
                };
                if let Some(cid) =
                    self.timeline
                        .add_clip(target_track, item.path.clone(), item.seconds, item.frames, item.fps, start_at)
                {
                    if item.kind != MediaKind::Audio {
                        let mode = self.source_cache.get(&path_key(&item.path)).and_then(|src| src.color_mode);
                        self.init_clip_profile(cid, mode);
                    }
                    self.selected_clip_id = Some(cid);
                    if item.kind != MediaKind::Audio
                        && let Some((_, _, clip)) = self.timeline.find_clip(cid)
                    {
                        let start = clip.timeline_start;
                        self.seek_timeline(start, ctx);
                    }
                }
            }
        }
        panel_resp.response.rect.width()
    }

    fn media_import_modal(&mut self, ctx: &egui::Context) {
        let mut close_modal = false;
        let mut trigger_scan = false;
        let mut trigger_folder = false;
        let mut trigger_files = false;
        let mut import_paths: Vec<PathBuf> = Vec::new();
        let mut toggle_select_all = false;

        let query = self.import_modal_filter.trim().to_ascii_lowercase();
        let filtered: Vec<_> = self
            .discovered
            .iter()
            .filter(|d| {
                if query.is_empty() {
                    true
                } else {
                    name(&d.path).to_ascii_lowercase().contains(&query)
                        || d.folder.to_ascii_lowercase().contains(&query)
                        || d.path.to_string_lossy().to_ascii_lowercase().contains(&query)
                }
            })
            .cloned()
            .collect();

        let unimported_filtered: Vec<PathBuf> = filtered
            .iter()
            .filter(|d| !self.is_media_loaded(&d.path))
            .map(|d| d.path.clone())
            .collect();

        let sel_count = self
            .import_modal_selected
            .iter()
            .filter(|k| {
                filtered
                    .iter()
                    .any(|d| path_key(&d.path) == **k && !self.is_media_loaded(&d.path))
            })
            .count();
        let all_selected = !unimported_filtered.is_empty() && sel_count == unimported_filtered.len();

        let opened_this_frame = std::mem::take(&mut self.import_modal_opened_this_frame);
        let mut lost_focus = false;

        let viewport_id = egui::ViewportId::from_hash_of("reversedji-import-media-window");
        let builder = egui::ViewportBuilder::default()
            .with_title("Importar vídeos .OSV · ReverseDJI")
            .with_inner_size([900.0, 600.0])
            .with_min_inner_size([560.0, 380.0]);

        ctx.show_viewport_immediate(viewport_id, builder, |vp_ctx, _class| {
            let vp_focused = vp_ctx.input(|i| i.viewport().focused);
            if vp_focused == Some(true) {
                self.import_modal_had_focus = true;
            } else if !opened_this_frame && self.import_modal_had_focus && vp_focused == Some(false)
            {
                lost_focus = true;
            }
            if vp_ctx.input(|i| i.viewport().close_requested())
                || vp_ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
            {
                close_modal = true;
            }

            // Top bar: search, status, and source actions
            egui::TopBottomPanel::top("import-win-top")
                .frame(
                    Frame::new()
                        .fill(Color32::from_rgb(15, 17, 21))
                        .stroke(Stroke::new(1.0_f32, EDGE))
                        .inner_margin(Margin::symmetric(16, 10)),
                )
                .show(vp_ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.import_modal_filter)
                                .desired_width(230.0)
                                .hint_text("Buscar por nombre o carpeta…"),
                        );
                        if !self.import_modal_filter.is_empty()
                            && ui
                                .small_button("×")
                                .on_hover_text("Limpiar búsqueda")
                                .clicked()
                        {
                            self.import_modal_filter.clear();
                        }
                        Frame::new()
                            .fill(SUBTLE)
                            .stroke(Stroke::new(1.0_f32, EDGE))
                            .corner_radius(10.0)
                            .inner_margin(Margin::symmetric(8, 2))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} vídeos · {} nuevos",
                                        filtered.len(),
                                        unimported_filtered.len()
                                    ))
                                    .size(11.0)
                                    .color(MUTED),
                                );
                            });
                        if self.scan_rx.is_some() || self.preview_rx.is_some() {
                            ui.spinner();
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    self.scan_rx.is_none(),
                                    egui::Button::new("Actualizar").corner_radius(5.0),
                                )
                                .on_hover_text("Reescanear discos conectados y carpetas")
                                .clicked()
                            {
                                trigger_scan = true;
                            }
                            if ui
                                .add(egui::Button::new("+ Carpeta").corner_radius(5.0))
                                .on_hover_text("Añadir una carpeta personalizada al explorador")
                                .clicked()
                            {
                                trigger_folder = true;
                            }
                            if ui
                                .add(egui::Button::new("Archivo…").corner_radius(5.0))
                                .on_hover_text("Elegir .OSV o archivos de audio manualmente en Windows")
                                .clicked()
                            {
                                trigger_files = true;
                            }
                        });
                    });
                });

            // Bottom bar: selection toggle on left, Cancel + primary Import on right
            egui::TopBottomPanel::bottom("import-win-bottom")
                .frame(
                    Frame::new()
                        .fill(Color32::from_rgb(15, 17, 21))
                        .stroke(Stroke::new(1.0_f32, EDGE))
                        .inner_margin(Margin::symmetric(16, 10)),
                )
                .show(vp_ctx, |ui| {
                    ui.horizontal(|ui| {
                        let sel_label = if all_selected {
                            "Deseleccionar todos"
                        } else {
                            "Seleccionar todos"
                        };
                        if ui
                            .add_enabled(
                                !unimported_filtered.is_empty(),
                                egui::Button::new(sel_label).corner_radius(5.0),
                            )
                            .clicked()
                        {
                            toggle_select_all = true;
                        }
                        let status = if sel_count > 0 {
                            format!("{sel_count} seleccionados")
                        } else {
                            "Clic para seleccionar · Doble clic para importar al instante"
                                .to_owned()
                        };
                        ui.add(
                            egui::Label::new(RichText::new(status).size(11.5).color(MUTED))
                                .truncate(),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let import_label = if sel_count > 0 {
                                format!("Importar ({sel_count})")
                            } else {
                                "Importar".to_owned()
                            };
                            let import_btn = egui::Button::new(
                                RichText::new(import_label)
                                    .color(if sel_count > 0 { VIEWPORT } else { MUTED })
                                    .strong(),
                            )
                            .min_size(egui::vec2(110.0, 30.0))
                            .corner_radius(6.0)
                            .fill(if sel_count > 0 { SIGNAL } else { SUBTLE })
                            .stroke(Stroke::NONE);
                            let import_resp = ui
                                .add_enabled(sel_count > 0, import_btn)
                                .on_disabled_hover_text("Selecciona uno o más vídeos arriba");
                            if sel_count > 0 {
                                amber_glow_rect(
                                    ui.painter(),
                                    import_resp.rect,
                                    6.0,
                                    if import_resp.hovered() { 1.45 } else { 1.0 },
                                );
                            }
                            if import_resp.clicked() {
                                for d in &filtered {
                                    if !self.is_media_loaded(&d.path)
                                        && self.import_modal_selected.contains(&path_key(&d.path))
                                    {
                                        import_paths.push(d.path.clone());
                                    }
                                }
                                self.import_modal_selected.clear();
                                close_modal = true;
                            }
                            if ui
                                .add(
                                    egui::Button::new("Cancelar")
                                        .min_size(egui::vec2(84.0, 30.0))
                                        .corner_radius(6.0),
                                )
                                .on_hover_text("Cerrar sin importar (Esc)")
                                .clicked()
                            {
                                close_modal = true;
                            }
                        });
                    });
                });

            // Central responsive visual media grid
            egui::CentralPanel::default()
                .frame(
                    Frame::new()
                        .fill(SHELL)
                        .inner_margin(Margin::symmetric(16, 14)),
                )
                .show(vp_ctx, |ui| {
                    if filtered.is_empty() {
                        ui.centered_and_justified(|ui| {
                            ui.vertical_centered(|ui| {
                                let (ic, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                                draw_axis(ui, ic.center(), 17.0, SIGNAL.gamma_multiply(0.5));
                                ui.add_space(6.0);
                                let msg = if self.scan_rx.is_some() {
                                    "Escaneando unidades (D:–Z:), DCIM y carpetas locales…"
                                } else {
                                    "No se encontraron vídeos .OSV aquí. Usa «+ Carpeta» o «Archivo…»."
                                };
                                ui.label(RichText::new(msg).size(13.0).color(MUTED));
                            });
                        });
                        return;
                    }

                    egui::ScrollArea::vertical()
                        .id_salt("visual-import-grid-vp")
                        .drag_to_scroll(false)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let avail_w = (ui.available_width() - 10.0).max(240.0);
                            let col_gap = 12.0_f32;
                            let cols =
                                ((avail_w + col_gap) / 214.0).floor().clamp(2.0, 7.0) as usize;
                            let card_outer_w =
                                ((avail_w - col_gap * (cols as f32 - 1.0)) / cols as f32).floor();
                            let inner_w = (card_outer_w - 16.0).max(120.0);
                            let thumb_h = (inner_w * 9.0 / 16.0).round();

                            for row in filtered.chunks(cols) {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = col_gap;
                                    for item in row {
                                        let key = path_key(&item.path);
                                        let loaded = self.is_media_loaded(&item.path);
                                        let selected = !loaded
                                            && self.import_modal_selected.contains(&key);
                                        let cover_info = self
                                            .media
                                            .iter()
                                            .find(|m| same_path(&m.path, &item.path))
                                            .map(|m| {
                                                (m.poster.id(), m.poster.size_vec2(), Some(m.seconds))
                                            })
                                            .or_else(|| {
                                                self.cover_cache.get(&key).and_then(|c| {
                                                    c.texture.as_ref().map(|t| {
                                                        (t.id(), t.size_vec2(), c.duration_secs)
                                                    })
                                                })
                                            });
                                        let duration = cover_info
                                            .as_ref()
                                            .and_then(|(_, _, dur)| *dur)
                                            .or_else(|| {
                                                self.cover_cache
                                                    .get(&key)
                                                    .and_then(|c| c.duration_secs)
                                            });

                                        let border = if selected {
                                            Stroke::new(2.0_f32, SIGNAL)
                                        } else {
                                            Stroke::new(1.0_f32, EDGE)
                                        };
                                        let card_resp = Frame::new()
                                            .fill(if selected {
                                                Color32::from_rgb(42, 38, 28)
                                            } else {
                                                PANEL
                                            })
                                            .stroke(border)
                                            .corner_radius(8.0)
                                            .inner_margin(Margin::same(7))
                                            .show(ui, |ui| {
                                                ui.set_width(inner_w);
                                                ui.set_max_width(inner_w);
                                                let (img_rect, img_resp) = ui.allocate_exact_size(
                                                    egui::vec2(inner_w, thumb_h),
                                                    Sense::click(),
                                                );
                                                let hovered = img_resp.hovered();
                                                if hovered && !loaded {
                                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                                }
                                                let p = ui.painter();
                                                p.rect_filled(img_rect, 5.0, VIEWPORT);
                                                if let Some((tex_id, tex_size, _)) = cover_info {
                                                    let tex_aspect =
                                                        (tex_size.x / tex_size.y.max(1.0)).max(0.1);
                                                    let box_aspect =
                                                        img_rect.width() / img_rect.height().max(1.0);
                                                    let fit_rect = if tex_aspect > box_aspect {
                                                        let h = img_rect.width() / tex_aspect;
                                                        Rect::from_center_size(
                                                            img_rect.center(),
                                                            egui::vec2(img_rect.width(), h),
                                                        )
                                                    } else {
                                                        let w = img_rect.height() * tex_aspect;
                                                        Rect::from_center_size(
                                                            img_rect.center(),
                                                            egui::vec2(w, img_rect.height()),
                                                        )
                                                    };
                                                    p.image(tex_id, fit_rect, UV, Color32::WHITE);
                                                } else {
                                                    let c = img_rect.center();
                                                    draw_axis(ui, c - egui::vec2(0.0, 5.0), 13.0, EDGE);
                                                    p.text(
                                                        c + egui::vec2(0.0, 15.0),
                                                        Align2::CENTER_CENTER,
                                                        "OSV 360°",
                                                        FontId::proportional(10.5),
                                                        MUTED,
                                                    );
                                                }

                                                if hovered && !selected && !loaded {
                                                    p.rect_stroke(
                                                        img_rect,
                                                        5.0,
                                                        Stroke::new(1.2_f32, INK.gamma_multiply(0.45)),
                                                        StrokeKind::Inside,
                                                    );
                                                }

                                                if let Some(dur) = duration {
                                                    let badge = Rect::from_min_max(
                                                        img_rect.right_bottom()
                                                            - egui::vec2(50.0, 19.0),
                                                        img_rect.right_bottom()
                                                            - egui::vec2(4.0, 4.0),
                                                    );
                                                    p.rect_filled(
                                                        badge,
                                                        4.0,
                                                        Color32::from_black_alpha(195),
                                                    );
                                                    p.text(
                                                        badge.center(),
                                                        Align2::CENTER_CENTER,
                                                        timecode(dur),
                                                        FontId::monospace(10.5),
                                                        INK,
                                                    );
                                                }

                                                if loaded {
                                                    let tag = Rect::from_min_size(
                                                        img_rect.left_top() + egui::vec2(5.0, 5.0),
                                                        egui::vec2(68.0, 18.0),
                                                    );
                                                    p.rect_filled(
                                                        tag,
                                                        4.0,
                                                        Color32::from_rgb(34, 84, 56),
                                                    );
                                                    p.text(
                                                        tag.center(),
                                                        Align2::CENTER_CENTER,
                                                        "En Medios",
                                                        FontId::proportional(10.0),
                                                        INK,
                                                    );
                                                } else {
                                                    let chk_c = img_rect.right_top()
                                                        + egui::vec2(-13.0, 13.0);
                                                    if selected {
                                                        amber_glow_circle(p, chk_c, 9.0, 1.1);
                                                    }
                                                    p.circle_filled(
                                                        chk_c,
                                                        9.0,
                                                        if selected {
                                                            SIGNAL
                                                        } else {
                                                            Color32::from_black_alpha(150)
                                                        },
                                                    );
                                                    p.circle_stroke(
                                                        chk_c,
                                                        9.0,
                                                        Stroke::new(
                                                            1.2_f32,
                                                            if selected {
                                                                SIGNAL
                                                            } else if hovered {
                                                                INK
                                                            } else {
                                                                MUTED
                                                            },
                                                        ),
                                                    );
                                                    if selected {
                                                        p.text(
                                                            chk_c,
                                                            Align2::CENTER_CENTER,
                                                            "✓",
                                                            FontId::proportional(11.0),
                                                            VIEWPORT,
                                                        );
                                                    }
                                                }

                                                ui.add_space(5.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(name(&item.path))
                                                            .size(12.0)
                                                            .color(if loaded { MUTED } else { INK }),
                                                    )
                                                    .truncate(),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!(
                                                            "{} · {}",
                                                            item.folder,
                                                            format_size(item.size_bytes)
                                                        ))
                                                        .size(10.5)
                                                        .color(MUTED),
                                                    )
                                                    .truncate(),
                                                );

                                                if img_resp.double_clicked() && !loaded {
                                                    import_paths.push(item.path.clone());
                                                    self.import_modal_selected.remove(&key);
                                                    close_modal = true;
                                                } else if img_resp.clicked() && !loaded {
                                                    if selected {
                                                        self.import_modal_selected.remove(&key);
                                                    } else {
                                                        self.import_modal_selected.insert(key);
                                                    }
                                                }
                                            });
                                        let _ = card_resp
                                            .response
                                            .on_hover_text(item.path.display().to_string());
                                    }
                                });
                                ui.add_space(10.0);
                            }
                        });
                });
        });

        if toggle_select_all {
            if all_selected {
                self.import_modal_selected.clear();
            } else {
                for p in unimported_filtered {
                    self.import_modal_selected.insert(path_key(&p));
                }
            }
        }
        let clicked_main_window = !opened_this_frame && ctx.input(|i| i.pointer.any_pressed());
        if !trigger_folder && !trigger_files && (lost_focus || clicked_main_window) {
            close_modal = true;
        }
        if trigger_scan {
            self.start_scan(ctx);
        }
        if trigger_folder {
            self.choose_folder(ctx);
            self.import_modal_had_focus = false;
            self.import_modal_opened_this_frame = true;
            ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Focus);
        }
        if trigger_files {
            if self.choose(ctx) {
                close_modal = true;
            } else {
                self.import_modal_had_focus = false;
                self.import_modal_opened_this_frame = true;
                ctx.send_viewport_cmd_to(viewport_id, egui::ViewportCommand::Focus);
            }
        }
        for path in import_paths {
            self.enqueue_import(ctx, path);
        }
        if close_modal {
            self.import_modal_open = false;
            self.import_modal_had_focus = false;
            self.import_modal_opened_this_frame = false;
            self.import_modal_selected.clear();
        }
    }

    fn export_modal(&mut self, ctx: &egui::Context) {
        use crate::export::{
            AudioBitrate, AudioFormat, AudioSampleRate, ExportBitDepth, ExportCodec, ExportFps, ExportMode,
            ExportResolution, VideoQuality,
        };

        let screen = ctx.screen_rect();
        let modal_w = (screen.width() - 48.0).clamp(360.0, 560.0);
        let max_body_h = (screen.height() - 180.0).max(220.0);
        let is_exporting = self.export.is_some();
        let mut close_modal = false;
        let mut pick_folder = false;
        let mut pick_save_as = false;
        let mut trigger_export = false;
        let mut reveal_path: Option<PathBuf> = None;

        let frame = Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.2_f32, Color32::from_rgb(72, 78, 92)))
            .corner_radius(10.0)
            .inner_margin(Margin::same(18));

        egui::Modal::new(egui::Id::new("reversedji-export-modal"))
            .backdrop_color(Color32::from_rgba_unmultiplied(6, 8, 12, 190))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(modal_w);
                ui.set_max_width(modal_w);

                // Header
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Exportar proyecto")
                            .size(16.0)
                            .strong()
                            .color(INK),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("×").size(16.0).color(MUTED))
                                    .min_size(egui::vec2(26.0, 24.0))
                                    .corner_radius(5.0),
                            )
                            .on_hover_text("Cerrar ventana (Esc)")
                            .clicked()
                        {
                            close_modal = true;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(6.0);

                // Mode toggle: Video + Audio vs Audio Only
                ui.add_enabled_ui(!is_exporting, |ui| {
                    Frame::new()
                        .fill(VIEWPORT)
                        .stroke(Stroke::new(1.0_f32, EDGE))
                        .corner_radius(7.0)
                        .inner_margin(Margin::same(3))
                        .show(ui, |ui| {
                            let btn_w = ((ui.available_width() - 4.0) * 0.5).max(110.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                for (mode, label) in [
                                    (ExportMode::VideoAndAudio, "Vídeo + Audio (MP4)"),
                                    (ExportMode::AudioOnly, "Solo audio"),
                                ] {
                                    let active = self.export_dialog.mode == mode;
                                    let btn = egui::Button::new(
                                        RichText::new(label)
                                            .size(12.5)
                                            .color(if active { VIEWPORT } else { INK })
                                            .strong(),
                                    )
                                    .min_size(egui::vec2(btn_w, 28.0))
                                    .corner_radius(5.0)
                                    .fill(if active { SIGNAL } else { Color32::TRANSPARENT })
                                    .stroke(Stroke::NONE);
                                    let mode_resp = ui.add(btn);
                                    if active {
                                        amber_glow_rect(
                                            ui.painter(),
                                            mode_resp.rect,
                                            5.0,
                                            if mode_resp.hovered() { 1.3 } else { 0.9 },
                                        );
                                    }
                                    if mode_resp.clicked() {
                                        self.export_dialog.mode = mode;
                                        self.export_dialog.error = None;
                                    }
                                }
                            });
                        });
                });
                ui.add_space(8.0);

                let target_path = self.export_target_path();
                let target_exists = target_path.exists();
                let ext = self.export_extension();
                let src_fps = self.source_fps_hint();
                let aspect = if self.export_dialog.spatial_360 {
                    2.0
                } else {
                    self.ratio()
                };
                let dims = self
                    .export_dialog
                    .resolution
                    .dimensions(aspect, self.export_dialog.spatial_360);

                egui::ScrollArea::vertical()
                    .id_salt("export-modal-body-scroll")
                    .drag_to_scroll(false)
                    .max_height(max_body_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!is_exporting, |ui| {
                            // 1. Destination file & folder (collapsible)
                            let dest_badge = name(&target_path);
                            collapsible_export_section(
                                ui,
                                "export-sec-dest",
                                "Ubicación y archivo",
                                &dest_badge,
                                true,
                                |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("Nombre").size(12.0).color(MUTED));
                                        let edit_w = (ui.available_width() - 56.0).max(140.0);
                                        if ui
                                            .add(
                                                egui::TextEdit::singleline(
                                                    &mut self.export_dialog.file_stem,
                                                )
                                                .desired_width(edit_w)
                                                .hint_text("nombre_del_archivo"),
                                            )
                                            .changed()
                                        {
                                            self.export_dialog.error = None;
                                        }
                                        ui.label(
                                            RichText::new(format!(".{ext}"))
                                                .monospace()
                                                .size(12.0)
                                                .color(SIGNAL),
                                        );
                                    });
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new("Carpeta").size(12.0).color(MUTED));
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(
                                                    self.export_dialog.output_dir.display().to_string(),
                                                )
                                                .size(11.5)
                                                .color(INK),
                                            )
                                            .truncate(),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui
                                                .button("Guardar como…")
                                                .on_hover_text("Elegir carpeta y nombre directamente")
                                                .clicked()
                                            {
                                                pick_save_as = true;
                                            }
                                            if ui
                                                .button("Elegir carpeta…")
                                                .on_hover_text("Cambiar la carpeta de salida")
                                                .clicked()
                                            {
                                                pick_folder = true;
                                            }
                                        });
                                    });
                                    ui.add_space(3.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("Salida: {}", target_path.display()))
                                                .monospace()
                                                .size(10.5)
                                                .color(MUTED),
                                        )
                                        .truncate(),
                                    );
                                    if target_exists {
                                        ui.add_space(2.0);
                                        ui.checkbox(
                                            &mut self.export_dialog.overwrite,
                                            RichText::new("Sobrescribir archivo existente")
                                                .size(11.5)
                                                .color(SIGNAL),
                                        );
                                    }
                                },
                            );

                            ui.add_space(6.0);

                            // 2. Video section (collapsible, only in Video + Audio mode)
                            if self.export_dialog.mode == ExportMode::VideoAndAudio {
                                let fps_short = match self.export_dialog.fps.value() {
                                    Some((_, s)) => format!("{s} fps"),
                                    None => format!("{src_fps:.2} fps"),
                                };
                                let video_badge = format!(
                                    "{}×{} · {fps_short} · {} · {}",
                                    dims[0],
                                    dims[1],
                                    self.export_dialog.video_quality.label(),
                                    self.export_dialog.bit_depth.label()
                                );
                                collapsible_export_section(
                                    ui,
                                    "export-sec-video",
                                    "Vídeo",
                                    &video_badge,
                                    true,
                                    |ui| {
                                        let combo_w = (ui.available_width() - 165.0).clamp(170.0, 320.0);
                                        egui::Grid::new("export-video-grid")
                                            .num_columns(2)
                                            .spacing([12.0, 8.0])
                                            .min_col_width(140.0)
                                            .show(ui, |ui| {
                                                // Projection mode
                                                ui.label(RichText::new("Formato").size(12.0).color(MUTED));
                                                let proj_label = if self.export_dialog.spatial_360 {
                                                    "Esfera 360° (st3d/sv3d)"
                                                } else {
                                                    "Reencuadre plano"
                                                };
                                                egui::ComboBox::from_id_salt("export-modal-proj")
                                                    .width(combo_w)
                                                    .selected_text(proj_label)
                                                    .show_ui(ui, |ui| {
                                                        ui.selectable_value(
                                                            &mut self.export_dialog.spatial_360,
                                                            false,
                                                            "Reencuadre plano",
                                                        );
                                                        ui.selectable_value(
                                                            &mut self.export_dialog.spatial_360,
                                                            true,
                                                            "Esfera 360° (st3d/sv3d)",
                                                        );
                                                    });
                                                ui.end_row();

                                                // Resolution
                                                ui.label(RichText::new("Resolución").size(12.0).color(MUTED));
                                                let cur_res_label = format!(
                                                    "{} · {}×{}",
                                                    self.export_dialog
                                                        .resolution
                                                        .label(self.export_dialog.spatial_360),
                                                    dims[0],
                                                    dims[1]
                                                );
                                                egui::ComboBox::from_id_salt("export-modal-res")
                                                    .width(combo_w)
                                                    .selected_text(cur_res_label)
                                                    .show_ui(ui, |ui| {
                                                        for res in ExportResolution::ALL {
                                                            let d = res.dimensions(
                                                                aspect,
                                                                self.export_dialog.spatial_360,
                                                            );
                                                            let lbl = format!(
                                                                "{} · {}×{}",
                                                                res.label(
                                                                    self.export_dialog.spatial_360
                                                                ),
                                                                d[0],
                                                                d[1]
                                                            );
                                                            ui.selectable_value(
                                                                &mut self.export_dialog.resolution,
                                                                res,
                                                                lbl,
                                                            );
                                                        }
                                                    });
                                                ui.end_row();

                                                // FPS
                                                ui.label(
                                                    RichText::new("Fotogramas (FPS)")
                                                        .size(12.0)
                                                        .color(MUTED),
                                                );
                                                let cur_fps_label =
                                                    if self.export_dialog.fps == ExportFps::Original
                                                    {
                                                        format!("Original ({src_fps:.2} fps)")
                                                    } else {
                                                        self.export_dialog.fps.label().to_owned()
                                                    };
                                                egui::ComboBox::from_id_salt("export-modal-fps")
                                                    .width(combo_w)
                                                    .selected_text(cur_fps_label)
                                                    .show_ui(ui, |ui| {
                                                        for fps_opt in ExportFps::ALL {
                                                            let lbl = if fps_opt
                                                                == ExportFps::Original
                                                            {
                                                                format!(
                                                                    "Original ({src_fps:.2} fps)"
                                                                )
                                                            } else {
                                                                fps_opt.label().to_owned()
                                                            };
                                                            ui.selectable_value(
                                                                &mut self.export_dialog.fps,
                                                                fps_opt,
                                                                lbl,
                                                            );
                                                        }
                                                    });
                                                ui.end_row();

                                                // Video Quality
                                                ui.label(
                                                    RichText::new("Calidad de vídeo")
                                                        .size(12.0)
                                                        .color(MUTED),
                                                );
                                                egui::ComboBox::from_id_salt("export-modal-quality")
                                                    .width(combo_w)
                                                    .selected_text(
                                                        self.export_dialog.video_quality.label(),
                                                    )
                                                    .show_ui(ui, |ui| {
                                                        for q in VideoQuality::ALL {
                                                            ui.selectable_value(
                                                                &mut self.export_dialog.video_quality,
                                                                q,
                                                                q.label(),
                                                            );
                                                        }
                                                    });
                                                ui.end_row();

                                                ui.label(RichText::new("Profundidad").size(12.0).color(MUTED));
                                                egui::ComboBox::from_id_salt("export-bit-depth")
                                                    .width(combo_w)
                                                    .selected_text(self.export_dialog.bit_depth.label())
                                                    .show_ui(ui, |ui| {
                                                        for depth in ExportBitDepth::ALL {
                                                            ui.selectable_value(&mut self.export_dialog.bit_depth, depth, depth.label());
                                                        }
                                                    });
                                                ui.end_row();
                                                let main10 = self.export_dialog.bit_depth == ExportBitDepth::Bit10;
                                                if main10 {
                                                    self.export_codec = match self.export_codec {
                                                        ExportCodec::H264Cpu => ExportCodec::HevcCpu,
                                                        ExportCodec::H264Nvenc => ExportCodec::HevcNvenc,
                                                        c => c,
                                                    };
                                                }
                                                ui.label(RichText::new("Degradados").size(12.0).color(MUTED));
                                                ui.checkbox(&mut self.export_dialog.deband, "Reducir bandas de color")
                                                    .on_hover_text("Suaviza escalones de color. Puede reducir el detalle fino.");
                                                ui.end_row();
                                                // Codec
                                                ui.label(RichText::new("Códec").size(12.0).color(MUTED));
                                                egui::ComboBox::from_id_salt("export-modal-codec")
                                                    .width(combo_w)
                                                    .selected_text(self.export_codec.label())
                                                    .show_ui(ui, |ui| {
                                                        for c in ExportCodec::ALL {
                                                            if main10 && matches!(c, ExportCodec::H264Cpu | ExportCodec::H264Nvenc) { continue; }
                                                            ui.selectable_value(
                                                                &mut self.export_codec,
                                                                c,
                                                                c.label(),
                                                            );
                                                        }
                                                    });
                                                ui.end_row();
                                            });
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            ui.checkbox(
                                                &mut self.export_dialog.include_audio,
                                                "Incluir pista de audio mezclada",
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "Nativa 100% · BT.709 · {}",
                                                            self.engine.status_label()
                                                        ))
                                                        .size(11.0)
                                                        .color(MUTED),
                                                    );
                                                },
                                            );
                                        });
                                    },
                                );
                                ui.add_space(6.0);
                            }

                            // 3. Audio section (collapsible; dropdowns for format, bitrate, and sample rate)
                            if self.export_dialog.mode == ExportMode::AudioOnly
                                || self.export_dialog.include_audio
                            {
                                let is_audio_only = self.export_dialog.mode == ExportMode::AudioOnly;
                                let audio_badge = if is_audio_only {
                                    if self.export_dialog.audio_format.is_lossless() {
                                        format!(
                                            "{} · {}",
                                            self.export_dialog.audio_format.extension().to_ascii_uppercase(),
                                            self.export_dialog.audio_sample_rate.label()
                                        )
                                    } else {
                                        format!(
                                            "{} · {} · {}",
                                            self.export_dialog.audio_format.extension().to_ascii_uppercase(),
                                            self.export_dialog.audio_bitrate.ffmpeg_arg(),
                                            self.export_dialog.audio_sample_rate.label()
                                        )
                                    }
                                } else {
                                    format!(
                                        "AAC {} · {}",
                                        self.export_dialog.audio_bitrate.ffmpeg_arg(),
                                        self.export_dialog.audio_sample_rate.label()
                                    )
                                };
                                let audio_sec_id = if is_audio_only {
                                    "export-sec-audio-only"
                                } else {
                                    "export-sec-audio-video"
                                };
                                collapsible_export_section(
                                    ui,
                                    audio_sec_id,
                                    "Audio",
                                    &audio_badge,
                                    is_audio_only,
                                    |ui| {
                                        let combo_w = (ui.available_width() - 165.0).clamp(170.0, 320.0);
                                        egui::Grid::new("export-audio-grid")
                                            .num_columns(2)
                                            .spacing([12.0, 8.0])
                                            .min_col_width(140.0)
                                            .show(ui, |ui| {
                                                if is_audio_only {
                                                    ui.label(
                                                        RichText::new("Formato de audio")
                                                            .size(12.0)
                                                            .color(MUTED),
                                                    );
                                                    egui::ComboBox::from_id_salt("export-modal-afmt")
                                                        .width(combo_w)
                                                        .selected_text(
                                                            self.export_dialog.audio_format.label(),
                                                        )
                                                        .show_ui(ui, |ui| {
                                                            for fmt in AudioFormat::ALL {
                                                                ui.selectable_value(
                                                                    &mut self
                                                                        .export_dialog
                                                                        .audio_format,
                                                                    fmt,
                                                                    fmt.label(),
                                                                );
                                                            }
                                                        });
                                                    ui.end_row();
                                                }

                                                let lossless = is_audio_only
                                                    && self.export_dialog.audio_format.is_lossless();
                                                ui.label(
                                                    RichText::new("Calidad de audio")
                                                        .size(12.0)
                                                        .color(MUTED),
                                                );
                                                if lossless {
                                                    ui.label(
                                                        RichText::new("Sin pérdida (PCM / FLAC)")
                                                            .size(12.0)
                                                            .color(KF_ACTIVE),
                                                    );
                                                } else {
                                                    egui::ComboBox::from_id_salt("export-modal-abr")
                                                        .width(combo_w)
                                                        .selected_text(
                                                            self.export_dialog.audio_bitrate.label(),
                                                        )
                                                        .show_ui(ui, |ui| {
                                                            for br in AudioBitrate::ALL {
                                                                ui.selectable_value(
                                                                    &mut self
                                                                        .export_dialog
                                                                        .audio_bitrate,
                                                                    br,
                                                                    br.label(),
                                                                );
                                                            }
                                                        });
                                                }
                                                ui.end_row();

                                                ui.label(
                                                    RichText::new("Frecuencia")
                                                        .size(12.0)
                                                        .color(MUTED),
                                                );
                                                egui::ComboBox::from_id_salt("export-modal-asr")
                                                    .width(combo_w)
                                                    .selected_text(
                                                        self.export_dialog
                                                            .audio_sample_rate
                                                            .label(),
                                                    )
                                                    .show_ui(ui, |ui| {
                                                        for sr in AudioSampleRate::ALL {
                                                            ui.selectable_value(
                                                                &mut self
                                                                    .export_dialog
                                                                    .audio_sample_rate,
                                                                sr,
                                                                sr.label(),
                                                            );
                                                        }
                                                    });
                                                ui.end_row();
                                            });
                                    },
                                );
                            }
                        });
                    });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                // Live summary / progress / result banner
                let total_dur = self.timeline_duration();
                let summary = match self.export_dialog.mode {
                    ExportMode::AudioOnly => {
                        let q = if self.export_dialog.audio_format.is_lossless() {
                            "Sin pérdida"
                        } else {
                            self.export_dialog.audio_bitrate.ffmpeg_arg()
                        };
                        format!(
                            "Solo audio · {} · {} · {} · Duración {}",
                            self.export_dialog.audio_format.label(),
                            q,
                            self.export_dialog.audio_sample_rate.label(),
                            timecode(total_dur),
                        )
                    }
                    ExportMode::VideoAndAudio => {
                        let fps_txt = match self.export_dialog.fps.value() {
                            Some((_, s)) => format!("{s} fps"),
                            None => format!("{src_fps:.2} fps"),
                        };
                        let aud_txt = if self.export_dialog.include_audio {
                            format!(
                                "AAC {} {}",
                                self.export_dialog.audio_bitrate.ffmpeg_arg(),
                                self.export_dialog.audio_sample_rate.label()
                            )
                        } else {
                            "Sin audio".to_owned()
                        };
                        format!(
                            "{}×{} · {} · {} · {} · {}",
                            dims[0],
                            dims[1],
                            fps_txt,
                            self.export_dialog.video_quality.label(),
                            aud_txt,
                            timecode(total_dur),
                        )
                    }
                };
                ui.label(RichText::new(summary).size(11.5).color(MUTED));

                if let Some((done, total)) = self.export_progress {
                    ui.add_space(5.0);
                    let frac = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
                    let pct = (frac * 100.0).round() as u32;
                    let text = if self.export_dialog.mode == ExportMode::AudioOnly {
                        "Mezclando y codificando audio…".to_owned()
                    } else {
                        format!("Exportando {pct}% ({done}/{total} fotogramas)")
                    };
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(ui.available_width())
                            .text(text),
                    );
                } else if let Some(err) = &self.export_dialog.error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).size(12.0).color(ALERT));
                } else if let Some(done_path) = &self.export_dialog.last_exported_path {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("✓ Exportado: {}", name(done_path)))
                                .size(12.0)
                                .strong()
                                .color(KF_ACTIVE),
                        );
                        if ui.button("Abrir carpeta").clicked() {
                            reveal_path = Some(done_path.clone());
                        }
                    });
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let primary_label = if is_exporting {
                            "Exportando…"
                        } else if self.export_dialog.mode == ExportMode::AudioOnly {
                            "Exportar audio"
                        } else {
                            "Exportar vídeo"
                        };
                        let primary_btn = egui::Button::new(
                            RichText::new(primary_label)
                                .color(if !is_exporting { VIEWPORT } else { MUTED })
                                .strong(),
                        )
                        .min_size(egui::vec2(132.0, 32.0))
                        .corner_radius(6.0)
                        .fill(if !is_exporting { SIGNAL } else { SUBTLE })
                        .stroke(Stroke::NONE);
                        let primary_resp = ui.add_enabled(!is_exporting, primary_btn);
                        if !is_exporting {
                            amber_glow_rect(
                                ui.painter(),
                                primary_resp.rect,
                                6.0,
                                if primary_resp.hovered() { 1.45 } else { 1.0 },
                            );
                        }
                        if primary_resp.clicked() {
                            trigger_export = true;
                        }
                        let cancel_label = if is_exporting {
                            "Ocultar"
                        } else if self.export_dialog.last_exported_path.is_some() {
                            "Cerrar"
                        } else {
                            "Cancelar"
                        };
                        if ui
                            .add(
                                egui::Button::new(cancel_label)
                                    .min_size(egui::vec2(88.0, 32.0))
                                    .corner_radius(6.0),
                            )
                            .clicked()
                        {
                            close_modal = true;
                        }
                    });
                });
            });

        if pick_folder {
            self.choose_export_folder();
        }
        if pick_save_as {
            self.choose_export_save_as();
        }
        if trigger_export {
            self.start_export(ctx);
        }
        if let Some(p) = reveal_path {
            reveal_in_file_explorer(&p);
        }
        if close_modal {
            self.export_dialog.open = false;
        }
    }

    fn projects_modal(&mut self, ctx: &egui::Context) {
        let screen = ctx.screen_rect();
        let pad = if screen.width() < 640.0 { 12i8 } else { 18i8 };
        let pad_f = f32::from(pad);
        let outer_margin_x = (screen.width() * 0.055).clamp(12.0, 64.0);
        let outer_margin_y = (screen.height() * 0.06).clamp(12.0, 56.0);
        let modal_w = (screen.width() - outer_margin_x * 2.0 - pad_f * 2.0).max(240.0);
        let compact_header = modal_w < 680.0;
        let has_recovery = self.pending_recovery.as_ref().is_some_and(|p| p.is_file());
        let chrome_h = (if compact_header { 174.0 } else { 136.0 })
            + if has_recovery { 98.0 } else { 0.0 }
            + pad_f * 2.0;
        let body_h = (screen.height() - outer_margin_y * 2.0 - chrome_h).max(110.0);

        let mut close_modal = false;
        let mut action_save = false;
        let mut action_save_as = false;
        let mut action_open_dialog = false;
        let mut action_new_project = false;
        let mut open_project_path: Option<PathBuf> = None;
        let mut reveal_project_path: Option<PathBuf> = None;
        let mut remove_recent_path: Option<PathBuf> = None;
        let mut clear_all_recents = false;
        let mut dismiss_recovery = false;

        let frame = Frame::new()
            .fill(PANEL)
            .stroke(Stroke::new(1.2_f32, Color32::from_rgb(72, 78, 92)))
            .corner_radius(10.0)
            .inner_margin(Margin::same(pad));

        let has_work = self.document.is_some() || !self.timeline.is_empty() || !self.media.is_empty();
        let cur_status = match (&self.project_path, &self.autosave_note) {
            (Some(p), Some(note)) => format!("Editando: {} · {note}", name(p)),
            (Some(p), None) => format!("Editando: {}", name(p)),
            (None, Some(note)) => format!("Proyecto sin guardar · {note}"),
            (None, None) => {
                if has_work {
                    "Proyecto actual sin guardar".to_owned()
                } else {
                    "Selecciona un proyecto reciente o crea uno nuevo".to_owned()
                }
            }
        };

        let modal_resp = egui::Modal::new(egui::Id::new("reversedji-projects-modal"))
            .backdrop_color(Color32::from_rgba_unmultiplied(6, 8, 12, 198))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(modal_w);
                ui.set_max_width(modal_w);

                // Header (single row on desktop, two clean rows on narrow windows)
                let draw_project_actions =
                    |ui: &mut Ui,
                     has_work: bool,
                     action_save: &mut bool,
                     action_save_as: &mut bool,
                     action_open_dialog: &mut bool,
                     action_new_project: &mut bool| {
                        let save_btn = egui::Button::new(
                            RichText::new("Guardar")
                                .size(12.0)
                                .strong()
                                .color(if has_work { VIEWPORT } else { MUTED }),
                        )
                        .min_size(egui::vec2(78.0, 28.0))
                        .corner_radius(5.5)
                        .fill(if has_work { SIGNAL } else { SUBTLE })
                        .stroke(Stroke::NONE);
                        let save_resp = ui
                            .add_enabled(has_work, save_btn)
                            .on_hover_text("Guardar proyecto actual (Ctrl+S)");
                        if has_work {
                            amber_glow_rect(
                                ui.painter(),
                                save_resp.rect,
                                5.5,
                                if save_resp.hovered() { 1.35 } else { 0.85 },
                            );
                        }
                        if save_resp.clicked() {
                            *action_save = true;
                        }
                        if ui
                            .add_enabled(
                                has_work,
                                egui::Button::new(RichText::new("Guardar como…").size(12.0))
                                    .min_size(egui::vec2(104.0, 28.0))
                                    .corner_radius(5.5),
                            )
                            .on_hover_text("Guardar en un archivo .rdji nuevo (Ctrl+Shift+S)")
                            .clicked()
                        {
                            *action_save_as = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Abrir .rdji…").size(12.0))
                                    .min_size(egui::vec2(88.0, 28.0))
                                    .corner_radius(5.5),
                            )
                            .on_hover_text("Explorar archivo de proyecto .rdji en el equipo")
                            .clicked()
                        {
                            *action_open_dialog = true;
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("+ Nuevo").size(12.0))
                                    .min_size(egui::vec2(72.0, 28.0))
                                    .corner_radius(5.5),
                            )
                            .on_hover_text("Empezar un proyecto vacío nuevo")
                            .clicked()
                        {
                            *action_new_project = true;
                        }
                    };

                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            RichText::new("Proyectos")
                                .size(17.5)
                                .strong()
                                .color(INK),
                        );
                        ui.add(
                            egui::Label::new(RichText::new(&cur_status).size(11.5).color(MUTED))
                                .truncate(),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("×").size(16.0).color(MUTED))
                                    .min_size(egui::vec2(28.0, 26.0))
                                    .corner_radius(5.0),
                            )
                            .on_hover_text("Cerrar (Esc)")
                            .clicked()
                        {
                            close_modal = true;
                        }
                        if !compact_header {
                            ui.add_space(4.0);
                            draw_project_actions(
                                ui,
                                has_work,
                                &mut action_save,
                                &mut action_save_as,
                                &mut action_open_dialog,
                                &mut action_new_project,
                            );
                        }
                    });
                });
                if compact_header {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                        draw_project_actions(
                            ui,
                            has_work,
                            &mut action_save,
                            &mut action_save_as,
                            &mut action_open_dialog,
                            &mut action_new_project,
                        );
                    });
                }

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(8.0);

                // Pending auto/emergency recovery banner (with preview frame)
                if let Some(rec_path) = self.pending_recovery.clone().filter(|p| p.is_file()) {
                    let rec_key = path_key(&rec_path);
                    let rec_entry = self.project_cards.get(&rec_key);
                    Frame::new()
                        .fill(Color32::from_rgb(26, 23, 18))
                        .stroke(Stroke::new(1.1_f32, SIGNAL.gamma_multiply(0.65)))
                        .corner_radius(8.0)
                        .inner_margin(Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (thumb_rect, _) = ui.allocate_exact_size(
                                    egui::vec2(116.0, 65.0),
                                    Sense::hover(),
                                );
                                ui.painter().rect_filled(
                                    thumb_rect,
                                    6.0,
                                    Color32::from_rgb(14, 16, 22),
                                );
                                if let Some(tex) = rec_entry.and_then(|e| e.texture.as_ref()) {
                                    ui.painter().image(tex.id(), thumb_rect, UV, Color32::WHITE);
                                } else {
                                    draw_axis(ui, thumb_rect.center(), 11.0, SIGNAL);
                                }
                                ui.painter().rect_stroke(
                                    thumb_rect,
                                    6.0,
                                    Stroke::new(1.0_f32, SIGNAL.gamma_multiply(0.45)),
                                    StrokeKind::Inside,
                                );
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new("Guardado automático / de emergencia disponible")
                                            .size(12.5)
                                            .strong()
                                            .color(SIGNAL),
                                    );
                                    let rec_title = rec_entry
                                        .map(|e| e.summary.title.as_str())
                                        .unwrap_or("autoguardado");
                                    let rec_rel = rec_entry
                                        .map(|e| {
                                            crate::project::format_relative_time(
                                                e.summary.modified_secs,
                                            )
                                        })
                                        .unwrap_or_default();
                                    let sub = if rec_rel.is_empty() {
                                        rec_title.to_owned()
                                    } else {
                                        format!("{rec_title} · {rec_rel}")
                                    };
                                    ui.label(RichText::new(sub).size(11.5).color(MUTED));
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new("Descartar")
                                                .min_size(egui::vec2(76.0, 28.0))
                                                .corner_radius(5.0),
                                        )
                                        .clicked()
                                    {
                                        dismiss_recovery = true;
                                    }
                                    let rec_btn = egui::Button::new(
                                        RichText::new("Recuperar")
                                            .size(12.0)
                                            .strong()
                                            .color(VIEWPORT),
                                    )
                                    .min_size(egui::vec2(92.0, 28.0))
                                    .corner_radius(5.0)
                                    .fill(SIGNAL)
                                    .stroke(Stroke::NONE);
                                    let r_resp = ui.add(rec_btn);
                                    amber_glow_rect(
                                        ui.painter(),
                                        r_resp.rect,
                                        5.0,
                                        if r_resp.hovered() { 1.35 } else { 0.85 },
                                    );
                                    if r_resp.clicked() {
                                        open_project_path = Some(rec_path.clone());
                                    }
                                });
                            });
                        });
                    ui.add_space(10.0);
                }

                // Section header
                let recent_list: Vec<PathBuf> = self.recent_projects.clone();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Proyectos recientes")
                            .size(13.0)
                            .strong()
                            .color(INK),
                    );
                    if !recent_list.is_empty() {
                        ui.label(
                            RichText::new(format!("({})", recent_list.len()))
                                .size(11.5)
                                .color(MUTED),
                        );
                    }
                });
                ui.add_space(8.0);

                // Large card grid (same clean CapCut look as Medios, dynamically adapting to window size)
                egui::ScrollArea::vertical()
                    .id_salt("projects-modal-grid-scroll")
                    .drag_to_scroll(false)
                    .min_scrolled_height(body_h)
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if recent_list.is_empty() {
                            let (empty_rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), (body_h - 8.0).max(120.0)),
                                Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                empty_rect,
                                8.0,
                                Color32::from_rgb(17, 19, 24),
                            );
                            ui.painter().rect_stroke(
                                empty_rect,
                                8.0,
                                Stroke::new(1.0_f32, EDGE),
                                StrokeKind::Inside,
                            );
                            draw_axis(
                                ui,
                                empty_rect.center() - egui::vec2(0.0, 26.0),
                                18.0,
                                MUTED,
                            );
                            ui.painter().text(
                                empty_rect.center() + egui::vec2(0.0, 10.0),
                                Align2::CENTER_CENTER,
                                "Todavía no hay proyectos recientes",
                                FontId::proportional(14.0),
                                INK,
                            );
                            ui.painter().text(
                                empty_rect.center() + egui::vec2(0.0, 32.0),
                                Align2::CENTER_CENTER,
                                "Guarda tu edición actual con Guardar (Ctrl+S) o abre un archivo .rdji",
                                FontId::proportional(11.5),
                                MUTED,
                            );
                        } else {
                            let gap = if modal_w < 540.0 { 10.0_f32 } else { 14.0_f32 };
                            let avail_w = (ui.available_width() - 6.0).max(180.0);
                            let cols = (((avail_w + gap) / 270.0).floor() as usize).clamp(1, 5);
                            let card_w =
                                ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(160.0);
                            let thumb_h = (card_w * 9.0 / 16.0).round();
                            let card_h = thumb_h + 46.0;

                            for row in recent_list.chunks(cols) {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    for proj_path in row {
                                        let key = path_key(proj_path);
                                        let entry = self.project_cards.get(&key);
                                        let summary = entry
                                            .map(|e| e.summary.clone())
                                            .unwrap_or_else(|| {
                                                crate::project::load_project_summary(proj_path)
                                            });
                                        let is_current = self
                                            .project_path
                                            .as_ref()
                                            .is_some_and(|p| same_path(p, proj_path));

                                        let (card_rect, resp) = ui.allocate_exact_size(
                                            egui::vec2(card_w, card_h),
                                            Sense::click(),
                                        );
                                        let thumb_rect = Rect::from_min_size(
                                            card_rect.min,
                                            egui::vec2(card_w, thumb_h),
                                        );
                                        let hovered = resp.hovered();
                                        let p = ui.painter();

                                        // Card thumbnail background
                                        p.rect_filled(
                                            thumb_rect,
                                            8.0,
                                            Color32::from_rgb(16, 18, 24),
                                        );
                                        if let Some(tex) = entry.and_then(|e| e.texture.as_ref()) {
                                            p.image(tex.id(), thumb_rect, UV, Color32::WHITE);
                                            // Subtle dark scrim at bottom for contrast
                                            let scrim = Rect::from_min_max(
                                                egui::pos2(thumb_rect.left(), thumb_rect.bottom() - 34.0),
                                                thumb_rect.max,
                                            );
                                            p.rect_filled(
                                                scrim,
                                                egui::CornerRadius {
                                                    nw: 0,
                                                    ne: 0,
                                                    sw: 8,
                                                    se: 8,
                                                },
                                                Color32::from_rgba_unmultiplied(8, 10, 14, 115),
                                            );
                                        } else {
                                            // Clean dark 360° project placeholder
                                            let c = thumb_rect.center();
                                            p.circle_stroke(
                                                c,
                                                22.0,
                                                Stroke::new(
                                                    1.2_f32,
                                                    Color32::from_rgb(56, 62, 76),
                                                ),
                                            );
                                            draw_axis(
                                                ui,
                                                c,
                                                12.0,
                                                Color32::from_rgb(104, 112, 130),
                                            );
                                            p.text(
                                                c + egui::vec2(0.0, 34.0),
                                                Align2::CENTER_CENTER,
                                                if summary.exists {
                                                    "Vista previa 360°"
                                                } else {
                                                    "Archivo no encontrado"
                                                },
                                                FontId::proportional(10.5),
                                                if summary.exists { MUTED } else { ALERT },
                                            );
                                        }

                                        // Border + amber glow on hover / active project
                                        let border_col = if is_current {
                                            SIGNAL
                                        } else if hovered && summary.exists {
                                            SIGNAL.gamma_multiply(0.85)
                                        } else {
                                            Color32::from_rgb(48, 53, 64)
                                        };
                                        p.rect_stroke(
                                            thumb_rect,
                                            8.0,
                                            Stroke::new(
                                                if is_current || hovered { 1.5_f32 } else { 1.0_f32 },
                                                border_col,
                                            ),
                                            StrokeKind::Inside,
                                        );
                                        if is_current || (hovered && summary.exists) {
                                            amber_glow_rect(
                                                p,
                                                thumb_rect,
                                                8.0,
                                                if hovered { 1.1 } else { 0.65 },
                                            );
                                        }

                                        // Top-left badge ("Abierto" if current, matching "Añadido" in Medios)
                                        if is_current {
                                            let badge = Rect::from_min_size(
                                                thumb_rect.left_top() + egui::vec2(8.0, 8.0),
                                                egui::vec2(56.0, 19.0),
                                            );
                                            p.rect_filled(
                                                badge,
                                                4.0,
                                                Color32::from_rgba_unmultiplied(18, 16, 12, 220),
                                            );
                                            p.rect_stroke(
                                                badge,
                                                4.0,
                                                Stroke::new(0.9_f32, SIGNAL.gamma_multiply(0.75)),
                                                StrokeKind::Inside,
                                            );
                                            p.text(
                                                badge.center(),
                                                Align2::CENTER_CENTER,
                                                "Abierto",
                                                FontId::proportional(10.5),
                                                SIGNAL,
                                            );
                                        } else if !summary.exists {
                                            let badge = Rect::from_min_size(
                                                thumb_rect.left_top() + egui::vec2(8.0, 8.0),
                                                egui::vec2(76.0, 19.0),
                                            );
                                            p.rect_filled(
                                                badge,
                                                4.0,
                                                Color32::from_rgba_unmultiplied(45, 16, 18, 225),
                                            );
                                            p.text(
                                                badge.center(),
                                                Align2::CENTER_CENTER,
                                                "Sin archivo",
                                                FontId::proportional(10.0),
                                                ALERT,
                                            );
                                        }

                                        // Top-right duration pill (matching Medios!)
                                        if summary.duration_sec > 0.05 {
                                            let dur_txt = timecode(summary.duration_sec);
                                            let dur_rect = Rect::from_min_size(
                                                egui::pos2(
                                                    thumb_rect.right() - 56.0,
                                                    thumb_rect.top() + 8.0,
                                                ),
                                                egui::vec2(48.0, 19.0),
                                            );
                                            p.rect_filled(
                                                dur_rect,
                                                4.0,
                                                Color32::from_rgba_unmultiplied(10, 12, 16, 200),
                                            );
                                            p.text(
                                                dur_rect.center(),
                                                Align2::CENTER_CENTER,
                                                dur_txt,
                                                FontId::monospace(10.5),
                                                INK,
                                            );
                                        }

                                        // Bottom-left hover "Abrir" pill
                                        if hovered && summary.exists {
                                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                            let open_pill = Rect::from_min_size(
                                                egui::pos2(
                                                    thumb_rect.left() + 8.0,
                                                    thumb_rect.bottom() - 28.0,
                                                ),
                                                egui::vec2(62.0, 20.0),
                                            );
                                            p.rect_filled(open_pill, 4.5, SIGNAL);
                                            p.text(
                                                open_pill.center(),
                                                Align2::CENTER_CENTER,
                                                "Abrir",
                                                FontId::proportional(11.0),
                                                VIEWPORT,
                                            );
                                        }

                                        // Title & metadata below thumbnail
                                        let max_chars = ((card_w / 7.8) as usize).clamp(14, 48);
                                        let title_str = middle_truncate(&summary.title, max_chars);
                                        p.text(
                                            egui::pos2(card_rect.left() + 2.0, thumb_rect.bottom() + 8.0),
                                            Align2::LEFT_TOP,
                                            title_str,
                                            FontId::proportional(13.0),
                                            if summary.exists { INK } else { MUTED },
                                        );
                                        let clips_lbl = match summary.clip_count {
                                            0 => "Sin clips".to_owned(),
                                            1 => "1 clip".to_owned(),
                                            n => format!("{n} clips"),
                                        };
                                        let rel = crate::project::format_relative_time(
                                            summary.modified_secs,
                                        );
                                        let meta_line = if rel.is_empty() {
                                            clips_lbl
                                        } else {
                                            format!("{clips_lbl} · {rel}")
                                        };
                                        p.text(
                                            egui::pos2(
                                                card_rect.left() + 2.0,
                                                thumb_rect.bottom() + 26.0,
                                            ),
                                            Align2::LEFT_TOP,
                                            meta_line,
                                            FontId::proportional(11.0),
                                            MUTED,
                                        );

                                        let resp = resp.on_hover_text(
                                            proj_path.display().to_string(),
                                        );
                                        if resp.clicked() && summary.exists {
                                            open_project_path = Some(proj_path.clone());
                                        }
                                        let path_ctx = proj_path.clone();
                                        let exists_ctx = summary.exists;
                                        resp.context_menu(|ui| {
                                            ui.set_min_width(195.0);
                                            if ui
                                                .add_enabled(
                                                    exists_ctx,
                                                    egui::Button::new("Abrir proyecto"),
                                                )
                                                .clicked()
                                            {
                                                open_project_path = Some(path_ctx.clone());
                                                ui.close_menu();
                                            }
                                            if ui
                                                .add_enabled(
                                                    exists_ctx,
                                                    egui::Button::new("Abrir ubicación del archivo"),
                                                )
                                                .clicked()
                                            {
                                                reveal_project_path = Some(path_ctx.clone());
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui.button("Quitar de recientes").clicked() {
                                                remove_recent_path = Some(path_ctx.clone());
                                                ui.close_menu();
                                            }
                                        });
                                    }
                                });
                                ui.add_space(10.0);
                            }
                        }
                    });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(8.0);

                // Footer
                ui.horizontal(|ui| {
                    if !recent_list.is_empty() {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Limpiar recientes").size(11.5).color(MUTED),
                                )
                                .corner_radius(5.0),
                            )
                            .clicked()
                        {
                            clear_all_recents = true;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new("Cerrar")
                                    .min_size(egui::vec2(86.0, 30.0))
                                    .corner_radius(5.5),
                            )
                            .clicked()
                        {
                            close_modal = true;
                        }
                    });
                });
            });

        if modal_resp.should_close() {
            close_modal = true;
        }
        if action_save {
            self.save_project(false);
            if let Some(p) = self.project_path.clone() {
                self.save_preview_thumbnail_for(&p, Some(ctx));
            }
        }
        if action_save_as {
            self.save_project(true);
            if let Some(p) = self.project_path.clone() {
                self.save_preview_thumbnail_for(&p, Some(ctx));
            }
        }
        if action_open_dialog {
            self.projects_modal_open = false;
            self.open_project_dialog(ctx);
            return;
        }
        if action_new_project {
            self.new_empty_project();
            close_modal = true;
        }
        if let Some(p) = open_project_path {
            self.projects_modal_open = false;
            self.open_project(ctx, p);
            return;
        }
        if let Some(p) = reveal_project_path {
            reveal_in_file_explorer(&p);
        }
        if let Some(p) = remove_recent_path {
            crate::project::remove_recent_project(&p);
            self.recent_projects = crate::project::load_recent_projects();
            self.project_cards.remove(&path_key(&p));
        }
        if clear_all_recents {
            crate::project::clear_recent_projects();
            self.recent_projects.clear();
            self.project_cards.clear();
        }
        if dismiss_recovery {
            crate::project::clear_pending_recovery();
            self.pending_recovery = None;
        }
        if close_modal {
            self.projects_modal_open = false;
        }
    }

    fn inspector(&mut self, ctx: &egui::Context, default_width: f32, adapted_width: Option<f32>) -> f32 {
        let screen_w = ctx.screen_rect().width().max(1.0);
        let min_w = INSPECTOR_MIN_WIDTH.min((screen_w * 0.50).max(290.0));
        let max_w = (screen_w * 0.50).max(min_w);
        let mut panel = egui::SidePanel::right("editor-inspector")
            .default_width(default_width.clamp(min_w, max_w))
            .width_range(min_w..=max_w)
            .resizable(true)
            .frame(panel_frame());
        if let Some(target_w) = adapted_width {
            panel = panel.exact_width(target_w.clamp(min_w, max_w));
        }
        let panel_resp = panel
            .show(ctx, |ui| locked_panel_body(ui, |ui| {
                apply_clean_inspector_style(ui);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Inspector")
                            .size(13.5)
                            .strong()
                            .color(Color32::from_rgb(235, 238, 245)),
                    );
                    if let Some(clip) = self.current_clip() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(name(&clip.path))
                                        .size(10.5)
                                        .color(Color32::from_rgb(122, 130, 144)),
                                )
                                .truncate(),
                            );
                        });
                    }
                });
                ui.add_space(6.0);
                if self.document.is_none() && self.timeline.is_empty() {
                    inspector_card(ui, "Sin vídeo activo", None, |ui| {
                        ui.label(
                            RichText::new("Importa un vídeo para ajustar vista, imagen, estabilización, clip y audio.")
                                .size(11.5)
                                .color(MUTED),
                        );
                    });
                    return;
                }
                let tabs = ["Vista", "Imagen", "Movim.", "Clip", "Audio"];
                if let Some(chosen) = clean_segmented_row(ui, &tabs, self.inspector_tab, true) {
                    self.inspector_tab = chosen;
                }
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .id_salt(self.inspector_tab)
                    .drag_to_scroll(false)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        match self.inspector_tab {
                            1 => self.image_controls(ui),
                            2 => self.motion_controls(ui),
                            3 => self.clip_controls(ui),
                            4 => self.audio_controls(ui),
                            _ => self.framing_controls(ui),
                        }
                        ui.add_space(4.0);
                    });
            }));
        panel_resp.response.rect.width()
    }

    fn framing_controls(&mut self, ui: &mut Ui) {
        let frame = self.document.as_ref().map_or(0, |d| d.frame);
        inspector_card(ui, "Proyección y encuadre", None, |ui| {
            let mode_idx = usize::from(self.camera.panorama);
            if let Some(chosen) = clean_segmented_row(ui, &["Reencuadre", "Esfera 360°"], mode_idx, false) {
                let next_pano = chosen == 1;
                if next_pano != self.camera.panorama {
                    self.camera.panorama = next_pano;
                    self.camera_user_edited = true;
                    self.stop_tracking();
                }
            }
            if !self.camera.panorama {
                ui.add_space(4.0);
                let labels = ["16:9", "9:16", "1:1", "4:3", "21:9"];
                let previous = self.current_edits().aspect_index.min(4);
                let mut chosen = previous;
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Relación").size(11.5).color(MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("framing-aspect")
                            .width(116.0)
                            .selected_text(labels[previous])
                            .show_ui(ui, |ui| {
                                for (index, label) in labels.into_iter().enumerate() {
                                    ui.selectable_value(&mut chosen, index, label);
                                }
                            });
                    });
                });
                if chosen != previous {
                    self.current_edits_mut().aspect_index = chosen;
                    self.stop_tracking();
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Preset óptico").size(11.5).color(MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.menu_button(
                            RichText::new("Predefinidos ▾").size(11.5).color(INK),
                            |ui| {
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
                                        self.camera_user_edited = true;
                                        ui.close_menu();
                                    }
                                }
                            },
                        );
                    });
                });
                ui.add_space(4.0);
                let max_fov = self.camera.max_fov();
                if angle(
                    ui,
                    "Campo de visión horizontal",
                    &mut self.camera.fov,
                    15.0..=max_fov,
                ) {
                    self.camera_user_edited = true;
                }
                ui.label(
                    RichText::new("Corrección de perspectiva")
                        .size(11.5)
                        .color(MUTED),
                );
                let mut corr = self.camera.correction;
                if thin_glow_slider(
                    ui,
                    "framing-correction",
                    &mut corr,
                    0.0..=1.0,
                    2,
                    None,
                    "",
                    None,
                    true,
                    "Corrección de perspectiva (0.00 rectilínea a 1.00 esférica)",
                ) {
                    self.camera.correction = corr.clamp(0.0, 1.0);
                    self.camera.fov = self.camera.fov.min(self.camera.max_fov());
                    self.camera_user_edited = true;
                    self.stop_tracking();
                }
            }
        });

        inspector_card(ui, "Orientación de cámara", None, |ui| {
            if angle(ui, "Giro", &mut self.camera.yaw, -180.0..=180.0) {
                self.camera_user_edited = true;
            }
            if angle(ui, "Inclinación", &mut self.camera.pitch, -89.5..=89.5) {
                self.camera_user_edited = true;
            }
            if angle(ui, "Rotación", &mut self.camera.roll, -180.0..=180.0) {
                self.camera_user_edited = true;
            }
            ui.add_space(2.0);
            if clean_action_button(ui, true, "Centrar cámara (R)", true)
                .on_hover_text("Restablece orientación, FOV 130° y corrección 0.50 (R)")
                .clicked()
            {
                self.camera = Camera::default();
                self.camera_user_edited = true;
                self.stop_tracking();
            }
        });

        let active_clip_for_kf = self.playhead_clip().cloned();
        let active_kf = active_clip_for_kf
            .as_ref()
            .and_then(|c| self.active_keyframe_for_clip(c));
        let kf_badge = active_kf.map(|k| format!("Clave #{k}"));
        inspector_card(ui, "Fotogramas clave", kf_badge.as_deref(), |ui| {
            let can_add_kf = self.current_clip_source_frame().is_some();
            ui.horizontal(|ui| {
                let tip = if active_kf.is_some() {
                    "Quitar este fotograma clave (los cambios de cámara mientras estás encima se guardan automáticamente)"
                } else {
                    "Añadir fotograma clave de cámara en esta posición (K)"
                };
                if diamond_keyframe_button(ui, can_add_kf, active_kf.is_some(), tip).clicked() {
                    self.toggle_keyframe_at_playhead();
                }
                ui.label(
                    RichText::new(if active_kf.is_some() {
                        "Editando clave actual"
                    } else {
                        "Añadir clave (K)"
                    })
                    .size(11.5)
                    .color(if active_kf.is_some() { KF_ACTIVE } else { INK }),
                );
                if let Some(kf) = active_kf {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if clean_action_button(ui, true, "Quitar", false).clicked() {
                            if let Some(clip) = &active_clip_for_kf {
                                if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                                    c.edits.keyframes.remove(&kf);
                                }
                            }
                            self.selected_keyframe = None;
                        }
                    });
                }
            });
            if active_kf.is_some() {
                ui.add(
                    egui::Label::new(
                        RichText::new("Mueve el visor o los controles para actualizar esta clave al instante.")
                            .size(10.5)
                            .color(MUTED),
                    )
                    .wrap(),
                );
            }
            let easing_options: [(usize, &str); 5] = [
                (4, "Suave ligero"),
                (1, "Suave"),
                (0, "Lineal"),
                (2, "Entrada"),
                (3, "Salida"),
            ];
            let mut easing = active_clip_for_kf
                .as_ref()
                .map_or_else(|| self.current_edits().easing, |c| c.edits.easing);
            let selected_label = easing_options
                .iter()
                .find(|(id, _)| *id == easing)
                .map_or("Suave ligero", |(_, label)| *label);
            let prev_easing = easing;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Transición").size(11.5).color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    egui::ComboBox::from_id_salt("camera-easing")
                        .width(134.0)
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (id, label) in easing_options {
                                ui.selectable_value(&mut easing, id, label);
                            }
                        });
                });
            });
            if easing != prev_easing {
                if let Some(clip) = &active_clip_for_kf {
                    if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                        c.edits.easing = easing;
                    }
                } else {
                    self.current_edits_mut().easing = easing;
                }
            }

            let kf_frame = active_clip_for_kf
                .as_ref()
                .map(|c| c.source_frame_at(self.playhead_sec))
                .unwrap_or(frame);
            let kf_map = active_clip_for_kf
                .as_ref()
                .map(|c| &c.edits.keyframes)
                .unwrap_or(&self.current_edits().keyframes);
            let previous = kf_map.range(..kf_frame).next_back().map(|(f, _)| *f);
            let next = kf_map
                .range(kf_frame.saturating_add(1)..)
                .next()
                .map(|(f, _)| *f);
            let active_clip = active_clip_for_kf;
            let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui
                    .add_enabled(
                        previous.is_some() && active_clip.is_some(),
                        egui::Button::new(RichText::new("‹ Anterior").size(11.5))
                            .min_size(egui::vec2(half_w, 25.0)),
                    )
                    .clicked()
                {
                    if let (Some(f), Some(clip)) = (previous, &active_clip) {
                        self.select_and_seek_keyframe(clip.id, f, ui.ctx());
                    }
                }
                if ui
                    .add_enabled(
                        next.is_some() && active_clip.is_some(),
                        egui::Button::new(RichText::new("Siguiente ›").size(11.5))
                            .min_size(egui::vec2(half_w, 25.0)),
                    )
                    .clicked()
                {
                    if let (Some(f), Some(clip)) = (next, &active_clip) {
                        self.select_and_seek_keyframe(clip.id, f, ui.ctx());
                    }
                }
            });
        });

        inspector_card(ui, "Costura y calibración", None, |ui| {
            clean_toggle(
                ui,
                &mut self.stitch.use_tangent,
                "Corrección tangencial (p1, p2)",
                "Aplica coeficientes tangenciales Brown de calibración de lente",
            );
            clean_toggle(
                ui,
                &mut self.stitch.use_occlusion,
                "Máscara de oclusión",
                "Suaviza el borde oculto por el cuerpo de la cámara",
            );
            clean_toggle(
                ui,
                &mut self.stitch.use_seam_align,
                "Alineación y color en costura",
                "Iguala exposición y tono RGB entre lente delantera y trasera",
            );
            ui.add_space(4.0);
            let mut feather_deg = f32::from(self.stitch.feather_tenths_deg) * 0.1;
            ui.label(
                RichText::new("Suavizado de costura")
                    .size(11.5)
                    .color(MUTED),
            );
            if thin_glow_slider(
                ui,
                "stitch-feather",
                &mut feather_deg,
                0.5..=16.0,
                1,
                Some(0.1),
                "°",
                None,
                true,
                "Anchura angular de mezcla en la costura entre lentes",
            ) {
                self.stitch.feather_tenths_deg = (feather_deg * 10.0).round().clamp(5.0, 160.0) as u16;
            }
        });
    }

    fn image_controls(&mut self, ui: &mut Ui) {
        use crate::timeline::{ColorCurves, ColorWheel, ColorWheels, HslBand, ImageAdjustments, ImageMask, MaskMode, MaskShape};

        let Some(cid) = self.current_clip().or_else(|| self.playhead_clip()).map(|c| c.id) else {
            inspector_card(ui, "Imagen", None, |ui| {
                ui.label(
                    RichText::new("Selecciona un clip para ajustar color, HSL, curvas, círculo cromático y máscaras.")
                        .size(11.5)
                        .color(MUTED),
                );
            });
            return;
        };
        let Some((_, _, clip)) = self.timeline.find_clip(cid) else {
            return;
        };
        let profile = self.source_cache.get(&path_key(&clip.path)).and_then(|src| src.color_mode);
        let mut opacity = clip.edits.opacity;
        let mut img = clip.edits.image.clone();
        let orig_opacity = opacity;
        let orig_img = img.clone();

        // 3 sub-sections inside Imagen: Básico | Color | Máscara
        if let Some(sub) = clean_segmented_row(ui, &["Básico", "Color", "Máscara"], self.image_subtab, true) {
            self.image_subtab = sub;
        }
        ui.add_space(6.0);

        match self.image_subtab {
            0 => {
                // ---- BÁSICO ----
                inspector_card(ui, "Color", None, |ui| {
                    let mut temp_pct = (img.temperature * 100.0).round() as i32;
                    if color_gradient_slider(
                        ui,
                        "img-grad-temp",
                        "Temp",
                        &mut temp_pct,
                        -100..=100,
                        &[
                            (0.0, Color32::from_rgb(0, 74, 255)),
                            (0.5, Color32::from_rgb(138, 146, 158)),
                            (1.0, Color32::from_rgb(255, 234, 0)),
                        ],
                        "Temperatura de color: frío azul (-100) a cálido amarillo (+100) · Doble clic para restablecer",
                    ) {
                        img.temperature = (temp_pct as f32 / 100.0).clamp(-1.0, 1.0);
                    }
                    ui.add_space(5.0);

                    let mut tint_pct = (img.tint * 100.0).round() as i32;
                    if color_gradient_slider(
                        ui,
                        "img-grad-tint",
                        "Tinte",
                        &mut tint_pct,
                        -100..=100,
                        &[
                            (0.0, Color32::from_rgb(0, 190, 20)),
                            (0.5, Color32::from_rgb(142, 136, 148)),
                            (1.0, Color32::from_rgb(228, 0, 255)),
                        ],
                        "Tinte verde (-100) a magenta (+100) · Doble clic para restablecer",
                    ) {
                        img.tint = (tint_pct as f32 / 100.0).clamp(-1.0, 1.0);
                    }
                    ui.add_space(5.0);

                    let mut sat_pct = (img.saturation * 100.0).round() as i32;
                    if color_gradient_slider(
                        ui,
                        "img-grad-sat",
                        "Saturación",
                        &mut sat_pct,
                        -100..=100,
                        &[
                            (0.0, Color32::from_rgb(66, 68, 74)),
                            (0.5, Color32::from_rgb(154, 48, 48)),
                            (1.0, Color32::from_rgb(255, 18, 18)),
                        ],
                        "Intensidad de color (-100 = blanco y negro) · Doble clic para restablecer",
                    ) {
                        img.saturation = (sat_pct as f32 / 100.0).clamp(-1.0, 1.0);
                    }
                });

                inspector_card(ui, "Luz", None, |ui| {
                    let lb_pct_label = format!("{}%", (img.light_balance * 100.0).round() as i32);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Balanceo de luces")
                                .size(11.5)
                                .strong()
                                .color(if img.light_balance > 1e-3 { SIGNAL } else { INK }),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(lb_pct_label)
                                    .size(10.5)
                                    .monospace()
                                    .color(if img.light_balance > 1e-3 { SIGNAL } else { MUTED }),
                            );
                        });
                    });
                    let mut lb_pct = (img.light_balance * 100.0).round() as i32;
                    if thin_glow_slider_i32(
                        ui,
                        "img-light-balance",
                        &mut lb_pct,
                        0..=100,
                        "%",
                        Some(0),
                        true,
                        "Equilibra zonas demasiado brillantes y levanta sombras oscuras sin alterar los tonos medios bien expuestos · Doble clic para restablecer",
                    ) {
                        img.light_balance = (lb_pct as f32 / 100.0).clamp(0.0, 1.0);
                    }
                    ui.add_space(5.0);

                    let dn_pct_label = format!("{}%", (img.denoise * 100.0).round() as i32);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Reducción de ruido")
                                .size(11.5)
                                .strong()
                                .color(if img.denoise > 1e-3 { SIGNAL } else { INK }),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(dn_pct_label)
                                    .size(10.5)
                                    .monospace()
                                    .color(if img.denoise > 1e-3 { SIGNAL } else { MUTED }),
                            );
                        });
                    });
                    let mut dn_pct = (img.denoise * 100.0).round() as i32;
                    if thin_glow_slider_i32(
                        ui,
                        "img-denoise",
                        &mut dn_pct,
                        0..=100,
                        "%",
                        Some(0),
                        true,
                        "Reduce ruido de color y grano preservando bordes en vivo + limpieza temporal (atadenoise/hqdn3d) al exportar · Doble clic para restablecer",
                    ) {
                        img.denoise = (dn_pct as f32 / 100.0).clamp(0.0, 1.0);
                    }
                    ui.add_space(5.0);

                    let pct_slider = |ui: &mut Ui, label: &str, val: &mut f32, scale: f32, tip: &str| {
                        ui.label(RichText::new(label).size(11.5).color(MUTED));
                        let mut pct = (*val / scale * 100.0).round() as i32;
                        if thin_glow_slider_i32(ui, ("img-adj", label), &mut pct, -100..=100, "", Some(0), true, tip) {
                            *val = (pct as f32 / 100.0 * scale).clamp(-scale, scale);
                        }
                        ui.add_space(3.0);
                    };

                    pct_slider(
                        ui,
                        "Exposición",
                        &mut img.exposure,
                        2.0,
                        "Compensación de exposición en pasos de luz (-2 EV a +2 EV)",
                    );
                    pct_slider(
                        ui,
                        "Brillo",
                        &mut img.brightness,
                        1.0,
                        "Luminosidad general de la imagen",
                    );
                    pct_slider(
                        ui,
                        "Contraste",
                        &mut img.contrast,
                        1.0,
                        "Diferencia entre tonos claros y oscuros",
                    );
                    pct_slider(
                        ui,
                        "Luces",
                        &mut img.highlights,
                        1.0,
                        "Recupera o realza las zonas más brillantes",
                    );
                    pct_slider(
                        ui,
                        "Sombras",
                        &mut img.shadows,
                        1.0,
                        "Levanta o profundiza las zonas oscuras",
                    );
                    pct_slider(ui, "Blancos", &mut img.whites, 1.0, "Ajusta el extremo luminoso");
                    pct_slider(ui, "Negros", &mut img.blacks, 1.0, "Ajusta el extremo oscuro");
                    pct_slider(ui, "Intensidad", &mut img.vibrance, 1.0, "Refuerza los colores poco saturados");
                    pct_slider(ui, "Claridad", &mut img.clarity, 1.0, "Contraste local en tonos medios");
                    pct_slider(ui, "Textura", &mut img.texture, 1.0, "Detalle fino");
                    if profile == Some(19) {
                        ui.label(RichText::new("Perfil 19 · posible D-Log M").size(11.5).color(MUTED));
                    }
                    if let Some(path) = crate::lut3d::osmo_profile() {
                        let linked = img.lut_path.as_deref() == Some(path);
                        if linked {
                            ui.label(RichText::new("DJI Osmo 360 · D-Log M → Rec.709").size(11.5).color(SIGNAL));
                        } else if img.lut_path.is_none() && ui.button("Usar LUT DJI Osmo 360").clicked() {
                            img.lut_path = Some(path.to_owned());
                            img.lut_intensity = 1.0;
                            img.dlog_m_recovery = false;
                        }
                    }
                    let native_lut = img.lut_path.is_some() && img.lut_path.as_deref() == crate::lut3d::osmo_profile();
                    ui.add_enabled(!native_lut, egui::Checkbox::new(&mut img.dlog_m_recovery, "D-Log M aproximado"))
                        .on_hover_text("Conversión aproximada a Rec.709. Actívala solo si grabaste en D-Log M.");
                    ui.horizontal(|ui| {
                        if ui.button("Cargar LUT 3D…").clicked()
                            && let Some(path) = rfd::FileDialog::new().add_filter("LUT 3D", &["cube"]).pick_file()
                        {
                            match crate::lut3d::Lut3D::from_cube_file(&path) {
                                Ok(_) => {
                                    if Some(path.as_path()) == crate::lut3d::osmo_profile() {
                                        img.dlog_m_recovery = false;
                                    }
                                    img.lut_path = Some(path);
                                    img.lut_intensity = 1.0;
                                }
                                Err(e) => self.error = Some(format!("LUT no válida · {e:#}")),
                            }
                        }
                        if img.lut_path.is_some() && ui.button("Quitar").clicked() {
                            img.lut_path = None;
                            img.lut_intensity = 1.0;
                        }
                    });
                    if let Some(path) = &img.lut_path {
                        ui.label(RichText::new(name(path)).size(11.5).color(MUTED)).on_hover_text(path.display().to_string());
                        if crate::lut3d::load_cached_lut(path).is_none() {
                            ui.colored_label(ALERT, "LUT no disponible. Vuelve a cargarla.");
                        }
                        let mut pct = (img.lut_intensity * 100.0).round() as i32;
                        if thin_glow_slider_i32(ui, "lut-strength", &mut pct, 0..=100, "%", Some(100), true, "Mezcla de la LUT") {
                            img.lut_intensity = pct as f32 / 100.0;
                        }
                    }
                    ui.add_space(5.0);
                    ui.label(RichText::new("Nitidez").size(11.5).color(MUTED));
                    let mut sharp_pct = (img.sharpness * 100.0).round() as i32;
                    if thin_glow_slider_i32(
                        ui,
                        "img-sharpness",
                        &mut sharp_pct,
                        0..=100,
                        "%",
                        Some(0),
                        true,
                        "Enfoque adaptativo de bordes sin halos (vista previa y exportación)",
                    ) {
                        img.sharpness = (sharp_pct as f32 / 100.0).clamp(0.0, 1.0);
                    }
                });

                let op_badge = format!("{}%", (opacity * 100.0).round() as i32);
                inspector_card(ui, "Opacidad del vídeo", Some(&op_badge), |ui| {
                    let mut op_pct = (opacity * 100.0).round() as i32;
                    if thin_glow_slider_i32(
                        ui,
                        "img-opacity",
                        &mut op_pct,
                        0..=100,
                        "%",
                        None,
                        true,
                        "Transparencia del vídeo (permite mezclar pistas superpuestas)",
                    ) {
                        opacity = (op_pct as f32 / 100.0).clamp(0.0, 1.0);
                    }
                    ui.add_space(4.0);
                    let presets = [100_i32, 75, 50, 25, 0];
                    let active_idx = presets
                        .iter()
                        .position(|&p| (opacity - p as f32 / 100.0).abs() < 0.015)
                        .unwrap_or(usize::MAX);
                    if let Some(chosen) =
                        clean_segmented_row(ui, &["100%", "75%", "50%", "25%", "0%"], active_idx, false)
                    {
                        opacity = presets[chosen] as f32 / 100.0;
                    }
                });

                let basic_mod = img.lut_path.is_some() || img.dlog_m_recovery || !img.basic_is_identity() || (opacity - 1.0).abs() > 1e-3;
                let any_mod = basic_mod || !img.is_identity() || (opacity - 1.0).abs() > 1e-3;
                let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui
                        .add_enabled(
                            basic_mod,
                            egui::Button::new(RichText::new("Restablecer básico").size(11.0))
                                .min_size(egui::vec2(half_w, 25.0)),
                        )
                        .clicked()
                    {
                        opacity = 1.0;
                        img.brightness = 0.0;
                        img.contrast = 0.0;
                        img.saturation = 0.0;
                        img.exposure = 0.0;
                        img.temperature = 0.0;
                        img.tint = 0.0;
                        img.highlights = 0.0;
                        img.shadows = 0.0;
                        img.light_balance = 0.0;
                        img.denoise = 0.0;
                        img.vibrance = 0.0;
                        img.whites = 0.0;
                        img.blacks = 0.0;
                        img.clarity = 0.0;
                        img.texture = 0.0;
                        img.dlog_m_recovery = false;
                        img.lut_path = None;
                        img.lut_intensity = 1.0;
                        img.sharpness = 0.0;
                    }
                    if ui
                        .add_enabled(
                            any_mod,
                            egui::Button::new(RichText::new("Restablecer todo").size(11.0))
                                .min_size(egui::vec2(half_w, 25.0)),
                        )
                        .on_hover_text("Restablece básico, HSL, curvas, círculo cromático, máscara y opacidad")
                        .clicked()
                    {
                        opacity = 1.0;
                        img = ImageAdjustments::default();
                    }
                });
            }
            1 => {
                // ---- COLOR GRADING PRO: HSL | Curvas | Círculo cromático ----
                if let Some(tool) =
                    clean_segmented_row(ui, &["HSL", "Curvas", "Círculo"], self.color_subtool, false)
                {
                    self.color_subtool = tool;
                }
                ui.add_space(6.0);

                match self.color_subtool {
                    0 => {
                        // HSL (8 bandas de color)
                        const BAND_NAMES: [&str; 8] = [
                            "Rojo", "Naranja", "Amarillo", "Verde", "Cian", "Azul", "Púrpura", "Magenta",
                        ];
                        let bi = self.hsl_band.min(7);
                        let badge = BAND_NAMES[bi];
                        inspector_card(ui, "HSL por color", Some(badge), |ui| {
                            hsl_swatch_row(ui, &mut self.hsl_band, &img.hsl);
                            ui.add_space(8.0);
                            let bi = self.hsl_band.min(7);
                            let center_h = crate::backend::HSL_BAND_CENTERS[bi];
                            let prev_h = crate::backend::HSL_BAND_CENTERS[(bi + 7) % 8];
                            let next_h = crate::backend::HSL_BAND_CENTERS[(bi + 1) % 8];
                            let col_from_h = |h: f32, s: f32, v: f32| -> Color32 {
                                let [r, g, b] = crate::backend::hsv_to_rgb(h, s, v);
                                Color32::from_rgb(
                                    (r * 255.0).round() as u8,
                                    (g * 255.0).round() as u8,
                                    (b * 255.0).round() as u8,
                                )
                            };
                            let c_prev = col_from_h(prev_h, 0.92, 0.96);
                            let c_mid = col_from_h(center_h, 0.95, 0.98);
                            let c_next = col_from_h(next_h, 0.92, 0.96);

                            let band = &mut img.hsl[bi];
                            let mut h_pct = (band.hue * 100.0).round() as i32;
                            if color_gradient_slider(
                                ui,
                                ("hsl-h", bi),
                                "Tono",
                                &mut h_pct,
                                -100..=100,
                                &[(0.0, c_prev), (0.5, c_mid), (1.0, c_next)],
                                "Desplaza el matiz de la banda de color seleccionada",
                            ) {
                                band.hue = (h_pct as f32 / 100.0).clamp(-1.0, 1.0);
                            }
                            ui.add_space(5.0);

                            let mut s_pct = (band.saturation * 100.0).round() as i32;
                            if color_gradient_slider(
                                ui,
                                ("hsl-s", bi),
                                "Saturación",
                                &mut s_pct,
                                -100..=100,
                                &[
                                    (0.0, Color32::from_rgb(76, 80, 88)),
                                    (0.5, col_from_h(center_h, 0.50, 0.72)),
                                    (1.0, c_mid),
                                ],
                                "Aumenta o reduce la viveza de esta banda de color",
                            ) {
                                band.saturation = (s_pct as f32 / 100.0).clamp(-1.0, 1.0);
                            }
                            ui.add_space(5.0);

                            let mut l_pct = (band.luminance * 100.0).round() as i32;
                            if color_gradient_slider(
                                ui,
                                ("hsl-l", bi),
                                "Luminosidad",
                                &mut l_pct,
                                -100..=100,
                                &[
                                    (0.0, Color32::from_rgb(24, 26, 30)),
                                    (0.5, c_mid),
                                    (1.0, Color32::from_rgb(244, 246, 252)),
                                ],
                                "Oscurece o aclara los píxeles de esta banda de color",
                            ) {
                                band.luminance = (l_pct as f32 / 100.0).clamp(-1.0, 1.0);
                            }

                            ui.add_space(8.0);
                            let band_mod = !img.hsl[bi].is_identity();
                            let hsl_mod = !img.hsl_is_identity();
                            let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if ui
                                    .add_enabled(
                                        band_mod,
                                        egui::Button::new(RichText::new("Restablecer color").size(11.0))
                                            .min_size(egui::vec2(half_w, 24.0)),
                                    )
                                    .clicked()
                                {
                                    img.hsl[bi] = HslBand::default();
                                }
                                if ui
                                    .add_enabled(
                                        hsl_mod,
                                        egui::Button::new(RichText::new("Restablecer HSL").size(11.0))
                                            .min_size(egui::vec2(half_w, 24.0)),
                                    )
                                    .clicked()
                                {
                                    img.hsl = [HslBand::default(); 8];
                                }
                            });
                        });
                    }
                    1 => {
                        // Curvas de tono (RGB, Rojo, Verde, Azul)
                        const CH_LABELS: [&str; 4] = ["RGB", "Rojo", "Verde", "Azul"];
                        let ch = self.curve_channel.min(3);
                        let pts_badge = format!("{} pts", img.curves.channel(ch).len());
                        inspector_card(ui, "Curvas de tono", Some(&pts_badge), |ui| {
                            if let Some(c) = clean_segmented_row(ui, &CH_LABELS, ch, false) {
                                self.curve_channel = c;
                            }
                            let ch = self.curve_channel.min(3);
                            ui.add_space(8.0);
                            tone_curve_editor(ui, &mut img.curves, ch);
                            ui.add_space(5.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Clic para añadir punto · Arrastra para curvar · Clic der. o doble clic para quitar")
                                        .size(10.0)
                                        .color(MUTED),
                                )
                                .wrap(),
                            );
                            ui.add_space(6.0);
                            let ch_mod = !ColorCurves::channel_is_identity(img.curves.channel(ch));
                            let all_mod = !img.curves.is_identity();
                            let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if ui
                                    .add_enabled(
                                        ch_mod,
                                        egui::Button::new(RichText::new("Restablecer canal").size(11.0))
                                            .min_size(egui::vec2(half_w, 24.0)),
                                    )
                                    .clicked()
                                {
                                    *img.curves.channel_mut(ch) = ColorCurves::identity_points();
                                }
                                if ui
                                    .add_enabled(
                                        all_mod,
                                        egui::Button::new(RichText::new("Restablecer curvas").size(11.0))
                                            .min_size(egui::vec2(half_w, 24.0)),
                                    )
                                    .clicked()
                                {
                                    img.curves = ColorCurves::default();
                                }
                            });
                        });
                    }
                    _ => {
                        // Círculo cromático (Sombras / Medios / Luces)
                        const WHEEL_NAMES: [&str; 3] = ["Sombras", "Medios", "Luces"];
                        let wi = self.wheel_channel.min(2);
                        inspector_card(ui, "Círculo cromático", Some(WHEEL_NAMES[wi]), |ui| {
                            if let Some(chosen) =
                                clean_segmented_row(ui, &WHEEL_NAMES, wi, false)
                            {
                                self.wheel_channel = chosen;
                            }
                            let wi = self.wheel_channel.min(2);
                            ui.add_space(8.0);

                            // Mini overview dots for all 3 wheels
                            let wheels_preview = [
                                ("Sombras", img.wheels.shadows),
                                ("Medios", img.wheels.midtones),
                                ("Luces", img.wheels.highlights),
                            ];
                            ui.horizontal(|ui| {
                                let w = ((ui.available_width() - 12.0) / 3.0).max(56.0);
                                ui.spacing_mut().item_spacing.x = 6.0;
                                for (idx, (lbl, wh)) in wheels_preview.iter().enumerate() {
                                    let active = idx == wi;
                                    let (rect, resp) =
                                        ui.allocate_exact_size(egui::vec2(w, 22.0), Sense::click());
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    let p = ui.painter();
                                    p.rect_filled(
                                        rect,
                                        3.0,
                                        if active {
                                            Color32::from_rgb(32, 36, 45)
                                        } else {
                                            Color32::from_rgb(20, 22, 28)
                                        },
                                    );
                                    let mag = (wh.x * wh.x + wh.y * wh.y).sqrt().min(1.0);
                                    let dot_col = if mag < 0.02 {
                                        Color32::from_rgb(132, 138, 150)
                                    } else {
                                        let hue = (-wh.y).atan2(wh.x).to_degrees().rem_euclid(360.0);
                                        let [r, g, b] = crate::backend::hsv_to_rgb(hue, mag.powf(0.65), 1.0);
                                        Color32::from_rgb(
                                            (r * 255.0).round() as u8,
                                            (g * 255.0).round() as u8,
                                            (b * 255.0).round() as u8,
                                        )
                                    };
                                    p.circle_filled(
                                        egui::pos2(rect.left() + 10.0, rect.center().y),
                                        4.0,
                                        dot_col,
                                    );
                                    p.text(
                                        egui::pos2(rect.left() + 19.0, rect.center().y),
                                        Align2::LEFT_CENTER,
                                        *lbl,
                                        FontId::proportional(10.5),
                                        if active { INK } else { MUTED },
                                    );
                                    if resp.clicked() {
                                        self.wheel_channel = idx;
                                    }
                                }
                            });

                            ui.add_space(8.0);
                            let mut wheel = match wi {
                                0 => img.wheels.shadows,
                                1 => img.wheels.midtones,
                                _ => img.wheels.highlights,
                            };
                            chromatic_color_wheel(ui, ("color-wheel", wi), &mut wheel);

                            ui.add_space(8.0);
                            ui.label(RichText::new("Luminancia").size(11.5).color(MUTED));
                            let mut luma_pct = (wheel.luma * 100.0).round() as i32;
                            if thin_glow_slider_i32(
                                ui,
                                ("wheel-luma", wi),
                                &mut luma_pct,
                                -100..=100,
                                "",
                                Some(0),
                                true,
                                "Ajuste de nivel tonal de esta zona (Sombras, Medios o Luces)",
                            ) {
                                wheel.luma = (luma_pct as f32 / 100.0).clamp(-1.0, 1.0);
                            }

                            let [dr, dg, db] = crate::backend::wheel_xy_to_chroma(wheel.x, wheel.y);
                            ui.add_space(4.0);
                            property(
                                ui,
                                "Desplazamiento RGB",
                                &format!(
                                    "{:+.0} / {:+.0} / {:+.0}",
                                    dr * 100.0,
                                    dg * 100.0,
                                    db * 100.0
                                ),
                            );

                            match wi {
                                0 => img.wheels.shadows = wheel,
                                1 => img.wheels.midtones = wheel,
                                _ => img.wheels.highlights = wheel,
                            }

                            ui.add_space(6.0);
                            let w_mod = !wheel.is_identity();
                            let all_mod = !img.wheels.is_identity();
                            let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if ui
                                    .add_enabled(
                                        w_mod,
                                        egui::Button::new(RichText::new("Restablecer rueda").size(11.0))
                                            .min_size(egui::vec2(half_w, 24.0)),
                                    )
                                    .clicked()
                                {
                                    match wi {
                                        0 => img.wheels.shadows = ColorWheel::default(),
                                        1 => img.wheels.midtones = ColorWheel::default(),
                                        _ => img.wheels.highlights = ColorWheel::default(),
                                    }
                                }
                                if ui
                                    .add_enabled(
                                        all_mod,
                                        egui::Button::new(RichText::new("Restablecer ruedas").size(11.0))
                                            .min_size(egui::vec2(half_w, 24.0)),
                                    )
                                    .clicked()
                                {
                                    img.wheels = ColorWheels::default();
                                }
                            });
                        });
                    }
                }
            }
            _ => {
                // ---- MÁSCARA ----
                let shape_idx = match img.mask.shape {
                    MaskShape::None => 0,
                    MaskShape::Circle => 1,
                    MaskShape::Rectangle => 2,
                    MaskShape::Linear => 3,
                };
                let mode_idx = match img.mask.mode {
                    MaskMode::ColorOnly => 0,
                    MaskMode::OpacityCut => 1,
                };
                let mask_badge = if img.mask.is_active() {
                    Some(match img.mask.mode {
                        MaskMode::ColorOnly => "Color",
                        MaskMode::OpacityCut => "Recorte",
                    })
                } else {
                    Some("Inactiva")
                };

                inspector_card(ui, "Máscara", mask_badge, |ui| {
                    ui.label(RichText::new("Forma").size(11.5).color(MUTED));
                    if let Some(s) = clean_segmented_row(
                        ui,
                        &["Ninguna", "Círculo", "Rect.", "Lineal"],
                        shape_idx,
                        false,
                    ) {
                        img.mask.shape = MaskShape::from_id(s as u8);
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new("Aplicar a").size(11.5).color(MUTED));
                    if let Some(m) = clean_segmented_row(
                        ui,
                        &["Gradación color", "Recorte (Opacidad)"],
                        mode_idx,
                        false,
                    ) {
                        img.mask.mode = MaskMode::from_id(m as u8);
                    }
                    if !img.mask.is_active() {
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Elige Círculo, Rectángulo o Lineal para limitar la gradación de color a una zona o recortar la capa sobre pistas inferiores.",
                                )
                                .size(10.5)
                                .color(MUTED),
                            )
                            .wrap(),
                        );
                    }
                });

                if img.mask.is_active() {
                    inspector_card(ui, "Geometría y borde", None, |ui| {
                        let mut cx_pct = (img.mask.center_x * 100.0).round() as i32;
                        ui.label(RichText::new("Posición X").size(11.5).color(MUTED));
                        if thin_glow_slider_i32(
                            ui,
                            "mask-cx",
                            &mut cx_pct,
                            -100..=100,
                            "%",
                            Some(0),
                            true,
                            "Desplazamiento horizontal del centro de la máscara",
                        ) {
                            img.mask.center_x = (cx_pct as f32 / 100.0).clamp(-1.0, 1.0);
                        }
                        ui.add_space(3.0);

                        let mut cy_pct = (img.mask.center_y * 100.0).round() as i32;
                        ui.label(RichText::new("Posición Y").size(11.5).color(MUTED));
                        if thin_glow_slider_i32(
                            ui,
                            "mask-cy",
                            &mut cy_pct,
                            -100..=100,
                            "%",
                            Some(0),
                            true,
                            "Desplazamiento vertical del centro de la máscara",
                        ) {
                            img.mask.center_y = (cy_pct as f32 / 100.0).clamp(-1.0, 1.0);
                        }
                        ui.add_space(3.0);

                        if img.mask.shape != MaskShape::Linear {
                            let mut w_pct = (img.mask.width * 100.0).round() as i32;
                            ui.label(RichText::new("Ancho").size(11.5).color(MUTED));
                            if thin_glow_slider_i32(
                                ui,
                                "mask-w",
                                &mut w_pct,
                                5..=160,
                                "%",
                                None,
                                true,
                                "Anchura horizontal de la máscara",
                            ) {
                                img.mask.width = (w_pct as f32 / 100.0).clamp(0.05, 1.6);
                            }
                            ui.add_space(3.0);

                            let mut h_pct = (img.mask.height * 100.0).round() as i32;
                            ui.label(RichText::new("Alto").size(11.5).color(MUTED));
                            if thin_glow_slider_i32(
                                ui,
                                "mask-h",
                                &mut h_pct,
                                5..=160,
                                "%",
                                None,
                                true,
                                "Altura vertical de la máscara",
                            ) {
                                img.mask.height = (h_pct as f32 / 100.0).clamp(0.05, 1.6);
                            }
                            ui.add_space(3.0);
                        }

                        let mut rot_deg = img.mask.rotation.round() as i32;
                        ui.label(RichText::new("Rotación").size(11.5).color(MUTED));
                        if thin_glow_slider_i32(
                            ui,
                            "mask-rot",
                            &mut rot_deg,
                            -180..=180,
                            "°",
                            Some(0),
                            true,
                            "Ángulo de rotación de la máscara",
                        ) {
                            img.mask.rotation = (rot_deg as f32).clamp(-180.0, 180.0);
                        }
                        ui.add_space(3.0);

                        let mut feather_pct = (img.mask.feather * 100.0).round() as i32;
                        ui.label(RichText::new("Difuminado (Pluma)").size(11.5).color(MUTED));
                        if thin_glow_slider_i32(
                            ui,
                            "mask-feather",
                            &mut feather_pct,
                            0..=100,
                            "%",
                            None,
                            true,
                            "Suavidad del borde de la máscara",
                        ) {
                            img.mask.feather = (feather_pct as f32 / 100.0).clamp(0.0, 1.0);
                        }

                        ui.add_space(6.0);
                        clean_toggle(
                            ui,
                            &mut img.mask.invert,
                            "Invertir máscara",
                            "Aplica el efecto fuera de la forma en lugar de dentro",
                        );
                        clean_toggle(
                            ui,
                            &mut self.mask_show_guide,
                            "Mostrar guía en visor",
                            "Muestra el contorno de la máscara sobre el vídeo mientras editas",
                        );

                        ui.add_space(6.0);
                        if clean_action_button(ui, true, "Restablecer máscara", true).clicked() {
                            img.mask = ImageMask::default();
                        }
                    });
                }
            }
        }

        if (opacity - orig_opacity).abs() > 1e-5 || img != orig_img {
            if let Some((_, _, c)) = self.timeline.find_clip_mut(cid) {
                c.edits.opacity = opacity.clamp(0.0, 1.0);
                c.edits.image = img.clamped();
            }
            self.rendered = None;
        }
    }

    fn motion_controls(&mut self, ui: &mut Ui) {
        let has_motion = self
            .document
            .as_ref()
            .is_some_and(|doc| doc.source.motion.is_some());
        inspector_card(
            ui,
            "Estabilización IMU",
            Some(if has_motion { "1000 Hz" } else { "Sin datos" }),
            |ui| {
                ui.add_enabled_ui(has_motion, |ui| {
                    let before = self.current_edits().stabilization;
                    let mut chosen = before;
                    egui::ComboBox::from_id_salt("stabilization-mode")
                        .width(ui.available_width())
                        .selected_text(before.label())
                        .show_ui(ui, |ui| {
                            for mode in crate::motion::Stabilization::ALL {
                                ui.selectable_value(&mut chosen, mode, mode.label());
                            }
                        });
                    if chosen != before {
                        self.current_edits_mut().stabilization = chosen;
                        self.stop_tracking();
                    }
                });
                if !has_motion {
                    ui.label(
                        RichText::new("No hay orientación por fotograma compatible en este clip.")
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            },
        );

        inspector_card(ui, "Seguimiento de sujeto", None, |ui| {
            if self.selecting || self.tracker.is_some() {
                ui.label(
                    RichText::new(if self.selecting {
                        "Dibuja un recuadro sobre el sujeto en el visor."
                    } else {
                        "Sujeto seleccionado y activo"
                    })
                    .size(11.5)
                    .color(INK),
                );
                ui.add_space(4.0);
                if clean_action_button(ui, true, "Detener seguimiento", true).clicked() {
                    self.stop_tracking();
                }
            } else if clean_action_button(
                ui,
                !self.camera.panorama && self.document.is_some(),
                "Seleccionar sujeto",
                true,
            )
            .on_disabled_hover_text("Cambia a Reencuadre para seleccionar un sujeto.")
            .clicked()
            {
                self.timeline_playing = false;
                if let Some(doc) = &mut self.document {
                    doc.pause();
                }
                self.selecting = true;
                self.tracking_note = None;
            }
            if let Some(note) = self.tracking_note {
                ui.label(RichText::new(note).size(11.0).color(MUTED));
            }
            if self.tracking_curve.len() > 1
                && clean_action_button(ui, true, "Guardar recorrido como claves", true).clicked()
            {
                self.stop_tracking();
                let curve = std::mem::take(&mut self.tracking_curve);
                let edits = self.current_edits_mut();
                for (frame, pose) in curve {
                    edits.keyframes.entry(frame).or_insert(pose);
                }
                self.tracking_note = Some("Recorrido guardado en la línea de tiempo.");
            }
        });
    }

    fn clip_controls(&mut self, ui: &mut Ui) {
        if let Some(cid) = self.current_clip().map(|c| c.id) {
            if let Some((_, _, clip)) = self.timeline.find_clip(cid) {
                let mut opacity = clip.edits.opacity;
                let mut scale = clip.edits.scale;
                let mut pos_x = clip.edits.pos_x;
                let mut pos_y = clip.edits.pos_y;
                inspector_card(ui, "Superposición y escala", None, |ui| {
                    ui.label(RichText::new("Opacidad").size(11.5).color(MUTED));
                    let mut op_pct = (opacity * 100.0).round() as i32;
                    if thin_glow_slider_i32(
                        ui,
                        "clip-opacity",
                        &mut op_pct,
                        0..=100,
                        "%",
                        None,
                        true,
                        "Transparencia del clip sobre las pistas inferiores (V1 detrás)",
                    ) {
                        opacity = op_pct as f32 / 100.0;
                    }
                    ui.add_space(3.0);
                    ui.label(RichText::new("Escala (PiP)").size(11.5).color(MUTED));
                    let mut sc_pct = (scale * 100.0).round() as i32;
                    if thin_glow_slider_i32(
                        ui,
                        "clip-scale",
                        &mut sc_pct,
                        15..=100,
                        "%",
                        None,
                        true,
                        "Tamaño sobre el vídeo de fondo (imagen dentro de imagen)",
                    ) {
                        scale = sc_pct as f32 / 100.0;
                    }
                    if scale < 0.995 {
                        ui.add_space(3.0);
                        ui.label(RichText::new("Posición horizontal").size(11.5).color(MUTED));
                        let mut px_pct = (pos_x * 100.0).round() as i32;
                        if thin_glow_slider_i32(
                            ui,
                            "clip-pos-x",
                            &mut px_pct,
                            -100..=100,
                            "%",
                            Some(0),
                            true,
                            "Posición horizontal en pantalla",
                        ) {
                            pos_x = px_pct as f32 / 100.0;
                        }
                        ui.add_space(3.0);
                        ui.label(RichText::new("Posición vertical").size(11.5).color(MUTED));
                        let mut py_pct = (pos_y * 100.0).round() as i32;
                        if thin_glow_slider_i32(
                            ui,
                            "clip-pos-y",
                            &mut py_pct,
                            -100..=100,
                            "%",
                            Some(0),
                            true,
                            "Posición vertical en pantalla",
                        ) {
                            pos_y = py_pct as f32 / 100.0;
                        }
                    }
                    ui.add_space(4.0);
                    let presets = [
                        ("Completa", 1.0_f32, 1.0_f32, 0.0_f32, 0.0_f32),
                        ("PiP sup. der.", 1.0, 0.34, 0.88, -0.82),
                        ("PiP inf. der.", 1.0, 0.34, 0.88, 0.82),
                        ("Mezcla 50%", 0.5, 1.0, 0.0, 0.0),
                    ];
                    let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                    for row in presets.chunks(2) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for &(label, o, s, x, y) in row {
                                let active = (opacity - o).abs() < 0.02
                                    && (scale - s).abs() < 0.02
                                    && (pos_x - x).abs() < 0.04
                                    && (pos_y - y).abs() < 0.04;
                                if ui
                                    .add_sized(
                                        egui::vec2(half_w, 24.0),
                                        egui::SelectableLabel::new(active, RichText::new(label).size(11.0)),
                                    )
                                    .clicked()
                                {
                                    opacity = o;
                                    scale = s;
                                    pos_x = x;
                                    pos_y = y;
                                }
                            }
                        });
                    }
                    ui.add_space(2.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new("Usa V2 encima de V1 para que el vídeo inferior siga avanzando detrás.")
                                .size(10.5)
                                .color(MUTED),
                        )
                        .wrap(),
                    );
                });
                if let Some((_, _, c)) = self.timeline.find_clip_mut(cid) {
                    c.edits.opacity = opacity.clamp(0.0, 1.0);
                    c.edits.scale = scale.clamp(0.15, 1.0);
                    c.edits.pos_x = pos_x.clamp(-1.0, 1.0);
                    c.edits.pos_y = pos_y.clamp(-1.0, 1.0);
                }
            }
        }
        if let Some(doc) = &self.document {
            let timing = doc.source.timing;
            inspector_card(ui, "Grabación", Some("OSV · HEVC"), |ui| {
                property(
                    ui,
                    "Cadencia",
                    &format!("{:.2} fps", 1.0 / timing.seconds(1)),
                );
                property(ui, "Fotogramas", &timing.frames.to_string());
                property(ui, "Duración", &timecode(timing.seconds(timing.frames)));
            });
        }
        let render_badge = self
            .last_render_ms
            .map(|ms| format!("{ms:.1} ms"));
        inspector_card(ui, "Rendimiento y GPU", render_badge.as_deref(), |ui| {
            ui.label(RichText::new("Motor de procesamiento").size(11.5).color(MUTED));
            let before_backend = self.engine.requested();
            let mut chosen_backend = before_backend;
            let combo_w = ui.available_width();
            egui::ComboBox::from_id_salt("compute-backend")
                .width(combo_w)
                .truncate()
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
            ui.add(
                egui::Label::new(
                    RichText::new(format!("Activo: {}", self.engine.status_label()))
                        .size(10.5)
                        .color(MUTED),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Calidad de vista previa")
                    .size(11.5)
                    .color(MUTED),
            );
            let before_quality = self.preview_quality;
            let mut chosen_quality = before_quality;
            egui::ComboBox::from_id_salt("clip-preview-quality")
                .width(combo_w)
                .truncate()
                .selected_text(chosen_quality.label())
                .show_ui(ui, |ui| {
                    for q in crate::osv::PreviewQuality::ALL {
                        ui.selectable_value(&mut chosen_quality, q, q.label());
                    }
                });
            if chosen_quality != before_quality {
                let ctx_clone = ui.ctx().clone();
                self.set_preview_quality(chosen_quality, &ctx_clone);
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new("Códec de exportación")
                    .size(11.5)
                    .color(MUTED),
            );
            egui::ComboBox::from_id_salt("export-codec")
                .width(combo_w)
                .truncate()
                .selected_text(self.export_codec.label())
                .show_ui(ui, |ui| {
                    for codec in crate::export::ExportCodec::ALL {
                        ui.selectable_value(&mut self.export_codec, codec, codec.label());
                    }
                });
            if self.document.is_some() {
                ui.add_space(4.0);
                if clean_action_button(ui, true, "Comparar CPU vs wgpu vs CUDA", true).clicked() {
                    let stitch = self.stitch;
                    let clip = &self.document.as_ref().unwrap().clip;
                    self.bench_results =
                        crate::backend::benchmark_clip(clip, stitch, [1280, 720], 12);
                }
            }
            for row in &self.bench_results {
                if row.camera_ms.is_finite() {
                    ui.label(
                        RichText::new(format!(
                            "{}: cámara {:.2} ms · frame {:.2} ms",
                            row.backend.label(),
                            row.camera_ms,
                            row.upload_ms
                        ))
                        .size(10.5)
                        .color(MUTED),
                    );
                } else {
                    ui.label(
                        RichText::new(format!("{}: {}", row.backend.label(), row.device))
                            .size(10.5)
                            .color(MUTED),
                    );
                }
            }
        });

        let clip_missing = self
            .current_clip()
            .is_some_and(|c| !c.path.exists());
        inspector_card(
            ui,
            "Recorte y archivo fuente",
            if clip_missing { Some("Sin conexión") } else { None },
            |ui| {
                if let Some(clip) = self.current_clip().cloned() {
                    property(ui, "Archivo", &name(&clip.path));
                    property(ui, "Entrada fuente", &timecode(clip.in_time));
                    property(ui, "Salida fuente", &timecode(clip.out_time));
                    property(ui, "Duración recorte", &timecode(clip.duration()));
                    ui.add_space(4.0);
                    let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Reasignar ubicación…").size(11.0))
                                    .min_size(egui::vec2(half_w, 24.0)),
                            )
                            .on_hover_text(
                                "Elegir la nueva ruta de este vídeo si se movió o renombró en disco",
                            )
                            .clicked()
                        {
                            let ctx_clone = ui.ctx().clone();
                            self.relink_media_dialog(clip.path.clone(), &ctx_clone);
                        }
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Abrir ubicación").size(11.0))
                                    .min_size(egui::vec2(half_w, 24.0)),
                            )
                            .on_hover_text("Abrir la carpeta en el Explorador seleccionando el archivo")
                            .clicked()
                        {
                            reveal_in_file_explorer(&clip.path);
                        }
                    });
                    ui.add_space(4.0);
                    let playhead = self.playhead_sec;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Recortar inicio").size(11.0))
                                .min_size(egui::vec2(half_w, 25.0)),
                        )
                        .clicked()
                    {
                        if let Some(ti) = self.timeline.trim_clip_left(clip.id, playhead) {
                            if crate::timeline::TimelineProject::is_main_track(ti) {
                                if let Some((_, _, c)) = self.timeline.find_clip(clip.id) {
                                    self.playhead_sec = c.timeline_start;
                                }
                            }
                        }
                        self.rendered = None;
                    }
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Recortar fin").size(11.0))
                                .min_size(egui::vec2(half_w, 25.0)),
                        )
                        .clicked()
                    {
                        self.timeline.trim_clip_right(clip.id, playhead);
                        self.rendered = None;
                    }
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Dividir (B)").size(11.0))
                                .min_size(egui::vec2(half_w, 25.0)),
                        )
                        .on_hover_text("Dividir el clip en el cabezal (B o S)")
                        .clicked()
                    {
                        self.split_selected_at_playhead();
                    }
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Restablecer").size(11.0))
                                .min_size(egui::vec2(half_w, 25.0)),
                        )
                        .clicked()
                    {
                        self.timeline.reset_clip_trim(clip.id);
                        self.rendered = None;
                    }
                });
            } else {
                ui.label(
                    RichText::new("Selecciona un clip en la línea de tiempo.")
                        .size(11.5)
                        .color(MUTED),
                );
            }
        });
    }

    fn audio_controls(&mut self, ui: &mut Ui) {
        if let Some(clip) = self.current_clip().cloned() {
            let db_str = crate::waveform::format_db(clip.edits.volume);
            let pct = (clip.edits.volume * 100.0).round() as u32;
            let vol_badge = format!("{db_str} · {pct}%");
            inspector_card(ui, "Volumen del clip", Some(&vol_badge), |ui| {
                let mut db = if clip.edits.volume <= 0.001 {
                    -36.0
                } else {
                    crate::waveform::linear_to_db(clip.edits.volume).clamp(-36.0, 6.0)
                };
                if thin_glow_slider(
                    ui,
                    "audio-clip-db",
                    &mut db,
                    -36.0..=6.0,
                    1,
                    Some(0.2),
                    " dB",
                    Some(0.0),
                    true,
                    "Ganancia del clip en decibelios (-36 a +6 dB)",
                ) {
                    let next_vol = if db <= -35.8 {
                        0.0
                    } else {
                        crate::waveform::db_to_linear(db)
                    };
                    if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                        c.edits.volume = next_vol;
                    }
                }
                ui.add_space(4.0);
                let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui
                        .add_enabled(
                            (clip.edits.volume - 1.0).abs() > 0.01,
                            egui::Button::new(RichText::new("0.0 dB (100%)").size(11.0))
                                .min_size(egui::vec2(half_w, 25.0)),
                        )
                        .clicked()
                    {
                        if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                            c.edits.volume = 1.0;
                        }
                    }
                    if ui
                        .add_enabled(
                            clip.edits.volume > 0.001,
                            egui::Button::new(RichText::new("Silenciar (-∞)").size(11.0))
                                .min_size(egui::vec2(half_w, 25.0)),
                        )
                        .clicked()
                    {
                        if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                            c.edits.volume = 0.0;
                        }
                    }
                });
                if let Some((ti, _, _)) = self.timeline.find_clip(clip.id) {
                    ui.add_space(4.0);
                    let mut track_muted = self.timeline.tracks[ti].muted;
                    let label = format!("Silenciar pista {}", self.timeline.tracks[ti].name);
                    if clean_toggle(ui, &mut track_muted, &label, "Silencia todos los clips de esta pista") {
                        self.timeline.tracks[ti].muted = track_muted;
                    }
                }
            });

            let lim_badge = if clip.edits.limit_enabled {
                format!("{:.1} dB", clip.edits.limit_db)
            } else {
                "Off".to_owned()
            };
            inspector_card(ui, "Normalizador / Limitador", Some(&lim_badge), |ui| {
                let mut lim_enabled = clip.edits.limit_enabled;
                if clean_toggle(
                    ui,
                    &mut lim_enabled,
                    "Limitar pico máximo (dBFS)",
                    "Evita que la intensidad supere el techo de decibelios tanto en reproducción como en exportación",
                ) {
                    if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                        c.edits.limit_enabled = lim_enabled;
                    }
                }
                ui.add_space(2.0);
                let mut lim_db = clip.edits.limit_db.clamp(-24.0, 0.0);
                ui.label(RichText::new("Techo máximo").size(11.5).color(MUTED));
                if thin_glow_slider(
                    ui,
                    "audio-limit-db",
                    &mut lim_db,
                    -24.0..=0.0,
                    1,
                    Some(0.5),
                    " dB",
                    None,
                    lim_enabled,
                    "Techo máximo de decibelios del limitador",
                ) {
                    if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                        c.edits.limit_db = lim_db;
                    }
                }
                let raw_peak = self
                    .waveforms
                    .get(&path_key(&clip.path))
                    .and_then(|w| w.as_ref())
                    .map(|wf| wf.peak_range(clip.in_time, clip.out_time));
                if let Some(peak) = raw_peak {
                    let effective = if clip.edits.limit_enabled {
                        (peak * clip.edits.volume)
                            .min(crate::waveform::db_to_linear(clip.edits.limit_db))
                    } else {
                        peak * clip.edits.volume
                    };
                    ui.add_space(2.0);
                    property(ui, "Pico del clip", &crate::waveform::format_db(effective));
                    ui.add_space(3.0);
                    if clean_action_button(ui, peak > 0.001, "Normalizar pico al techo", true)
                        .on_hover_text("Ajusta el volumen del clip para llevar su pico al techo dBFS y activa el limitador")
                        .clicked()
                    {
                        let target_lin = crate::waveform::db_to_linear(clip.edits.limit_db).clamp(0.0625, 1.0);
                        let next_vol = (target_lin / peak).clamp(0.0, 2.0);
                        if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                            c.edits.volume = next_vol;
                            c.edits.limit_enabled = true;
                        }
                    }
                } else {
                    ui.label(
                        RichText::new("Analizando picos de onda…")
                            .size(11.0)
                            .color(MUTED),
                    );
                }
            });

            let rev_pct = (clip.edits.reverb_mix * 100.0).round() as u32;
            let rev_badge = if rev_pct == 0 {
                "Seco".to_owned()
            } else {
                format!("{rev_pct}%")
            };
            inspector_card(ui, "Reverb estéreo", Some(&rev_badge), |ui| {
                let mut rev_slider = rev_pct as i32;
                if thin_glow_slider_i32(
                    ui,
                    "audio-reverb",
                    &mut rev_slider,
                    0..=100,
                    "%",
                    None,
                    true,
                    "Añade reverberación estéreo al audio del clip (en vivo y al exportar)",
                ) {
                    if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                        c.edits.reverb_mix = rev_slider as f32 / 100.0;
                    }
                }
                ui.add_space(4.0);
                let presets = [0.0_f32, 0.25, 0.55];
                let active_idx = presets
                    .iter()
                    .position(|&p| (clip.edits.reverb_mix - p).abs() < 0.02)
                    .unwrap_or(usize::MAX);
                if let Some(chosen) =
                    clean_segmented_row(ui, &["Seco", "Sala", "Amplio"], active_idx, false)
                {
                    if let Some((_, _, c)) = self.timeline.find_clip_mut(clip.id) {
                        c.edits.reverb_mix = presets[chosen];
                    }
                }
            });
        } else {
            inspector_card(ui, "Audio del clip", None, |ui| {
                ui.label(
                    RichText::new("Selecciona un clip en la línea de tiempo para ajustar su ganancia y normalizador.")
                        .size(11.5)
                        .color(MUTED),
                );
            });
        }

        let master_badge = crate::waveform::format_db(self.volume);
        inspector_card(ui, "Salida del editor", Some(&master_badge), |ui| {
            let mut percent = (self.volume * 100.0).round() as i32;
            if thin_glow_slider_i32(
                ui,
                "audio-master-vol",
                &mut percent,
                0..=100,
                "%",
                None,
                true,
                "Volumen general de previsualización",
            ) {
                self.volume = percent as f32 / 100.0;
            }
            if let Some(doc) = &self.document {
                if let Some(error) = &doc.audio_error {
                    ui.label(RichText::new("Audio no disponible").size(11.0).color(ALERT))
                        .on_hover_text(error);
                }
            }
        });
    }

    fn fullscreen_preview_workspace(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(VIEWPORT).inner_margin(Margin::symmetric(12, 8)))
            .show(ctx, |ui| {
                let hud_h = 56.0_f32;
                let canvas = egui::vec2(
                    ui.available_width().max(8.0),
                    (ui.available_height() - hud_h).max(8.0),
                );
                ui.allocate_ui_with_layout(canvas, Layout::top_down(Align::Center), |ui| {
                    let stage = Rect::from_min_size(ui.max_rect().min, canvas);
                    ui.painter().rect_filled(stage, 0.0, VIEWPORT);
                    if self.document.is_some()
                        || ((self.scrub_time.is_some()
                            || (self.timeline_playing && self.playback_speed > 1.05))
                            && !self.timeline.is_empty())
                    {
                        let aspect = self.ratio();
                        let width = canvas.x.min(canvas.y * aspect).max(4.0);
                        let height = width / aspect;
                        ui.add_space(((canvas.y - height) * 0.5).max(0.0));
                        self.display_view(ui, egui::vec2(width, height));
                    } else {
                        ui.add_space((canvas.y * 0.42).max(4.0));
                        ui.label(
                            RichText::new("Sin vídeo cargado · Pulsa Esc o F para salir")
                                .size(14.0)
                                .color(MUTED),
                        );
                    }
                    ui.allocate_space(egui::vec2(
                        1.0,
                        (stage.bottom() - ui.next_widget_position().y).max(0.0),
                    ));
                });

                // Compact live-scrub bar spanning full width above fullscreen transport controls
                let duration = self.timeline_duration();
                let cur_t = self.scrub_time.unwrap_or(self.playhead_sec);
                let (bar_rect, bar_resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width().max(40.0), 14.0),
                    if duration > 0.0 {
                        Sense::click_and_drag()
                    } else {
                        Sense::hover()
                    },
                );
                if duration > 0.0 && (bar_resp.hovered() || bar_resp.dragged()) {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let cy = bar_rect.center().y;
                let x0 = bar_rect.left() + 4.0;
                let x1 = (bar_rect.right() - 4.0).max(x0 + 1.0);
                let frac = if duration > 1e-4 {
                    (cur_t / duration).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                let hx = egui::lerp(x0..=x1, frac);
                let p = ui.painter();
                p.rect_filled(
                    Rect::from_min_max(egui::pos2(x0, cy - 1.5), egui::pos2(x1, cy + 1.5)),
                    1.5,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 34),
                );
                if hx > x0 + 0.5 {
                    p.rect_filled(
                        Rect::from_min_max(egui::pos2(x0, cy - 1.5), egui::pos2(hx, cy + 1.5)),
                        1.5,
                        SIGNAL,
                    );
                }
                let knob_active = bar_resp.hovered() || bar_resp.dragged();
                let kr = if knob_active { 5.2 } else { 4.0 };
                amber_glow_circle(p, egui::pos2(hx, cy), kr, if knob_active { 1.4 } else { 0.9 });
                p.circle_filled(egui::pos2(hx, cy), kr, SIGNAL);
                if duration > 0.0 {
                    if let Some(pos) = bar_resp.interact_pointer_pos() {
                        let f = ((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64;
                        let target_t = f * duration;
                        if bar_resp.dragged() {
                            let ctx_clone = ui.ctx().clone();
                            self.request_live_scrub(target_t, &ctx_clone);
                        }
                        if bar_resp.clicked() || bar_resp.drag_stopped() {
                            let ctx_clone = ui.ctx().clone();
                            self.seek_timeline(target_t, &ctx_clone);
                        }
                    }
                }
                ui.add_space(2.0);
                self.transport(ui);
            });
    }

    fn player(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Visor 360°").size(13.0).strong().color(INK));
            if self.document.is_some() {
                let mode_text = if self.camera.panorama {
                    "Esfera 360°".to_owned()
                } else {
                    let labels = ["16:9", "9:16", "1:1", "4:3", "21:9"];
                    format!("Reencuadre · {}", labels[self.current_edits().aspect_index.min(4)])
                };
                Frame::new()
                    .fill(SUBTLE)
                    .stroke(Stroke::new(1.0_f32, EDGE))
                    .corner_radius(10.0)
                    .inner_margin(Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.label(RichText::new(mode_text).size(11.0).color(INK));
                    });
                let before_q = self.preview_quality;
                let mut chosen_q = before_q;
                egui::ComboBox::from_id_salt("viewer-preview-quality")
                    .selected_text(RichText::new(chosen_q.short_label()).size(11.0))
                    .show_ui(ui, |ui| {
                        for q in crate::osv::PreviewQuality::ALL {
                            ui.selectable_value(&mut chosen_q, q, q.label());
                        }
                    });
                if chosen_q != before_q {
                    let ctx_clone = ui.ctx().clone();
                    self.set_preview_quality(chosen_q, &ctx_clone);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some((path, _)) = &self.loading {
                    let msg = if self.import_queue.is_empty() {
                        format!("Abriendo {}", name(path))
                    } else {
                        format!("Abriendo {} (+{} en cola)", name(path), self.import_queue.len())
                    };
                    ui.add(
                        egui::Label::new(RichText::new(msg).size(11.5).color(MUTED)).truncate(),
                    );
                    ui.spinner();
                } else if self
                    .document
                    .as_ref()
                    .is_some_and(|doc| doc.seek_to.is_some())
                {
                    ui.label(RichText::new("Buscando fotograma…").size(11.5).color(MUTED));
                } else if let Some(ms) = self.last_render_ms {
                    ui.label(
                        RichText::new(format!(
                            "{ms:.1} ms · {} · Arrastra para girar",
                            self.engine.status_label()
                        ))
                        .size(11.0)
                        .color(MUTED),
                    );
                } else if self.document.is_some() {
                    ui.label(
                        RichText::new("Arrastra para mirar · Rueda para acercar")
                            .size(11.5)
                            .color(MUTED),
                    );
                }
            });
        });
        if let Some(error) = &self.error {
            let limit = ui.available_width();
            ui.add_sized(
                [limit, 24.0],
                egui::Label::new(RichText::new(error).color(ALERT)).truncate(),
            )
            .on_hover_text(error);
        }
        let canvas = egui::vec2(
            ui.available_width(),
            (ui.available_height() - 48.0).max(8.0),
        );
        ui.allocate_ui_with_layout(canvas, Layout::top_down(Align::Center), |ui| {
            let stage = Rect::from_min_size(ui.max_rect().min, canvas);
            ui.painter().rect_filled(stage, 8.0, VIEWPORT);
            ui.painter()
                .rect_stroke(stage, 8.0, Stroke::new(1.0_f32, EDGE), StrokeKind::Inside);
            if self.document.is_some()
                || ((self.scrub_time.is_some()
                    || (self.timeline_playing && self.playback_speed > 1.05))
                    && !self.timeline.is_empty())
            {
                let aspect = self.ratio();
                let width = (canvas.x - 16.0).min((canvas.y - 16.0) * aspect).max(4.0);
                let height = width / aspect;
                ui.add_space(((canvas.y - height) * 0.5).max(0.0));
                self.display_view(ui, egui::vec2(width, height));
            } else {
                ui.add_space((canvas.y * 0.24 - 20.0).max(4.0));
                let (mark, _) = ui.allocate_exact_size(Vec2::splat(52.0), Sense::hover());
                draw_axis(ui, mark.center(), 20.0, SIGNAL.gamma_multiply(0.55));
                ui.label(RichText::new("Lienzo 360°").size(16.0).strong().color(INK));
                ui.label(
                    RichText::new("Pulsa «+ Importar» en Medios o arrastra tus .OSV / .rdji aquí")
                        .size(12.0)
                        .color(MUTED),
                );
                if let Some(rec_path) = self.pending_recovery.clone().filter(|p| p.is_file()) {
                    ui.add_space(12.0);
                    let mut action_recover = false;
                    let mut action_dismiss = false;
                    Frame::new()
                        .fill(Color32::from_rgb(36, 31, 20))
                        .stroke(Stroke::new(1.2_f32, SIGNAL))
                        .corner_radius(8.0)
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(360.0);
                            ui.label(
                                RichText::new("Guardado automático / emergencia disponible")
                                    .size(12.5)
                                    .strong()
                                    .color(SIGNAL),
                            );
                            ui.label(
                                RichText::new(name(&rec_path))
                                    .size(11.0)
                                    .color(MUTED),
                            );
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let rec_resp = ui.add(
                                    egui::Button::new(
                                        RichText::new("Recuperar proyecto")
                                            .size(11.5)
                                            .color(VIEWPORT)
                                            .strong(),
                                    )
                                    .fill(SIGNAL)
                                    .stroke(Stroke::NONE),
                                );
                                amber_glow_rect(
                                    ui.painter(),
                                    rec_resp.rect,
                                    4.0,
                                    if rec_resp.hovered() { 1.4 } else { 0.95 },
                                );
                                if rec_resp.clicked() {
                                    action_recover = true;
                                }
                                if ui.button("Descartar").clicked() {
                                    action_dismiss = true;
                                }
                            });
                        });
                    if action_recover {
                        let ctx_clone = ui.ctx().clone();
                        self.open_project(&ctx_clone, rec_path);
                    } else if action_dismiss {
                        crate::project::clear_pending_recovery();
                        self.pending_recovery = None;
                    }
                }
                if !self.recent_projects.is_empty() {
                    ui.add_space(12.0);
                    let count = self.recent_projects.iter().filter(|p| p.exists()).count();
                    if count > 0 {
                        let btn = egui::Button::new(
                            RichText::new(format!("Proyectos recientes ({count})"))
                                .size(12.5)
                                .strong()
                                .color(INK),
                        )
                        .min_size(egui::vec2(210.0, 32.0))
                        .corner_radius(6.0)
                        .fill(Color32::from_rgb(24, 27, 34))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(64, 70, 84)));
                        if ui
                            .add(btn)
                            .on_hover_text("Abrir la ventana superpuesta de proyectos recientes (Ctrl+P)")
                            .clicked()
                        {
                            let ctx_clone = ui.ctx().clone();
                            self.open_projects_modal(&ctx_clone);
                        }
                    }
                }
            }
            ui.allocate_space(egui::vec2(
                1.0,
                (stage.bottom() - ui.next_widget_position().y).max(0.0),
            ));
        });
        ui.add_space(4.0);
        self.transport(ui);
    }

    fn transport(&mut self, ui: &mut Ui) {
        let duration = self.timeline_duration();
        let enabled = self.loading.is_none() && duration > 0.0;
        let playing = self.timeline_playing;
        let position = self.scrub_time.unwrap_or(self.playhead_sec);
        let mut toggle = false;
        let mut target: Option<f64> = None;
        let group_width = 36.0 * 2.0 + 38.0 + 2.0 * ui.spacing().item_spacing.x;
        let group_left = ui.max_rect().center().x - group_width * 0.5;
        ui.horizontal(|ui| {
            ui.label(RichText::new(timecode(position)).size(12.5).monospace().color(INK));
            ui.label(
                RichText::new(format!("/ {}", timecode(duration)))
                    .size(12.0)
                    .monospace()
                    .color(MUTED),
            );
            let context = ui.ctx().clone();
            ui.add_space((group_left - ui.next_widget_position().x).max(0.0));
            if icon_button(ui, enabled, "Inicio de línea", Control::Start).clicked() {
                target = Some(0.0);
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
            if icon_button(ui, enabled, "Fin de línea", Control::End).clicked() {
                target = Some((duration - 0.01).max(0.0));
            }
            if playing && self.playback_speed > 1.05 {
                let speed_lbl = format!("{}x", self.playback_speed.round() as u32);
                let speed_btn = egui::Button::new(
                    RichText::new(speed_lbl)
                        .size(11.0)
                        .strong()
                        .color(VIEWPORT),
                )
                .min_size(egui::vec2(30.0, 22.0))
                .corner_radius(11.0)
                .fill(SIGNAL)
                .stroke(Stroke::NONE);
                let speed_resp = ui
                    .add(speed_btn)
                    .on_hover_text("Velocidad de reproducción · Pulsa L para cambiar (1x→2x→4x→8x→1x) · Clic para volver a 1x");
                amber_glow_rect(
                    ui.painter(),
                    speed_resp.rect,
                    11.0,
                    if speed_resp.hovered() { 1.4 } else { 0.95 },
                );
                if speed_resp.clicked() {
                    self.reset_shuttle_to_1x(&context);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Fullscreen preview button sits immediately to the right of the diamond Add Keyframe button
                if fullscreen_preview_button(ui, self.preview_fullscreen).clicked() {
                    let next = !self.preview_fullscreen;
                    self.set_preview_fullscreen(next, &context);
                }
                let active_kf = self
                    .playhead_clip()
                    .and_then(|c| self.active_keyframe_for_clip(c));
                let can_kf = self.current_clip_source_frame().is_some();
                let kf_tip = if active_kf.is_some() {
                    "Quitar fotograma clave activo (K para fijar/actualizar)"
                } else {
                    "Añadir fotograma clave de cámara en esta posición (K)"
                };
                if diamond_keyframe_button(ui, can_kf, active_kf.is_some(), kf_tip).clicked() {
                    self.toggle_keyframe_at_playhead();
                }
                if ui
                    .add_enabled(
                        self.document.is_some(),
                        egui::Button::new(
                            RichText::new(if self.camera.panorama {
                                "Ver plano"
                            } else {
                                "Esfera 360°"
                            })
                            .size(11.5),
                        )
                        .min_size(egui::vec2(84.0, 26.0)),
                    )
                    .on_hover_text("Alternar entre Reencuadre plano y Esfera 360°")
                    .clicked()
                {
                    self.camera.panorama = !self.camera.panorama;
                    self.camera_user_edited = true;
                    self.stop_tracking();
                }
            });
            if toggle {
                self.toggle_playback(&context);
            }
            if let Some(t) = target {
                self.seek_timeline(t, &context);
            }
        });
    }

    fn timeline(&mut self, ctx: &egui::Context, default_height: f32) -> f32 {
        let height = ctx.screen_rect().height();
        let max_h = (height * 0.65).max(190.0);
        let panel_resp = egui::TopBottomPanel::bottom("editor-timeline")
            .default_height(default_height.clamp(140.0, max_h))
            .height_range(140.0..=max_h)
            .resizable(true)
            .frame(panel_frame().inner_margin(Margin::symmetric(14, 10)))
            .show(ctx, |ui| locked_panel_body(ui, |ui| self.timeline_content(ui)));
        panel_resp.response.rect.height()
    }

    fn timeline_content(&mut self, ui: &mut Ui) {
        let target_clip = self
            .target_clip_at_playhead()
            .and_then(|id| self.timeline.find_clip(id).map(|(_, _, c)| c));
        let can_split = target_clip.is_some_and(|c| {
            self.playhead_sec > c.timeline_start + crate::timeline::MIN_CLIP_DURATION
                && self.playhead_sec < c.timeline_end() - crate::timeline::MIN_CLIP_DURATION
        });
        let can_trim_start = target_clip.is_some_and(|c| {
            self.playhead_sec > c.timeline_start + 1e-4
                && self.playhead_sec <= c.timeline_end() - crate::timeline::MIN_CLIP_DURATION
        });
        let can_trim_end = target_clip.is_some_and(|c| {
            self.playhead_sec >= c.timeline_start + crate::timeline::MIN_CLIP_DURATION
                && self.playhead_sec < c.timeline_end() - 1e-4
        });
        let selected_count = self.selected_clip_count();
        let can_delete = selected_count > 0;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if timeline_tool_button(
                ui,
                !self.undo_stack.is_empty(),
                "Deshacer (Ctrl+Z)",
                TimelineToolIcon::Undo,
            )
            .clicked()
            {
                let ctx_clone = ui.ctx().clone();
                self.undo(&ctx_clone);
            }
            if timeline_tool_button(
                ui,
                !self.redo_stack.is_empty(),
                "Rehacer (Ctrl+Y / Ctrl+Shift+Z)",
                TimelineToolIcon::Redo,
            )
            .clicked()
            {
                let ctx_clone = ui.ctx().clone();
                self.redo(&ctx_clone);
            }
            ui.add_space(6.0);
            if timeline_tool_button(
                ui,
                can_split,
                "Dividir el clip activo en el cabezal (B o S)",
                TimelineToolIcon::Split,
            )
            .clicked()
            {
                self.split_selected_at_playhead();
            }
            if timeline_tool_button(
                ui,
                can_trim_start,
                "Cortar y borrar la parte previa al cabezal (Q)",
                TimelineToolIcon::TrimLeft,
            )
            .clicked()
            {
                let ctx_clone = ui.ctx().clone();
                self.trim_start_to_playhead(&ctx_clone);
            }
            if timeline_tool_button(
                ui,
                can_trim_end,
                "Cortar y borrar lo restante después del cabezal (W)",
                TimelineToolIcon::TrimRight,
            )
            .clicked()
            {
                let ctx_clone = ui.ctx().clone();
                self.trim_end_to_playhead(&ctx_clone);
            }
            let delete_tip = if selected_count > 1 {
                format!("Eliminar {selected_count} clips seleccionados (Supr)")
            } else {
                "Eliminar clip seleccionado (Supr)".to_string()
            };
            if timeline_tool_button(
                ui,
                can_delete,
                &delete_tip,
                TimelineToolIcon::Delete,
            )
            .clicked()
            {
                self.delete_selected_clip(ui.ctx());
            }
            if selected_count > 1 {
                Frame::new()
                    .fill(SIGNAL.gamma_multiply(0.14))
                    .stroke(Stroke::new(1.0_f32, SIGNAL.gamma_multiply(0.45)))
                    .corner_radius(3.5)
                    .inner_margin(Margin::symmetric(6, 2))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("{selected_count} selec."))
                                .size(11.0)
                                .strong()
                                .color(SIGNAL),
                        );
                    });
            }
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(2.0);
            if timeline_tool_button(
                ui,
                true,
                "Añadir nueva pista de vídeo",
                TimelineToolIcon::AddTrack,
            )
            .clicked()
            {
                self.timeline.add_track();
            }
            let snap_tip = if self.timeline_snap_enabled {
                "Imán de ajuste activado (N) · Mantén Alt al arrastrar para desactivar temporalmente"
            } else {
                "Imán de ajuste desactivado (N) · Actívalo para alinear bordes y cabezal entre pistas"
            };
            if timeline_tool_button(
                ui,
                true,
                snap_tip,
                TimelineToolIcon::Snap(self.timeline_snap_enabled),
            )
            .clicked()
            {
                self.timeline_snap_enabled = !self.timeline_snap_enabled;
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let min_zoom = super::min_timeline_zoom(self.timeline_duration());
                let max_zoom = super::MAX_TIMELINE_ZOOM;
                let zoom_text = if self.timeline_zoom >= 10.0 {
                    format!("{:.0}x", self.timeline_zoom)
                } else if self.timeline_zoom >= 1.0 {
                    format!("{:.1}x", self.timeline_zoom)
                } else {
                    format!("{:.2}x", self.timeline_zoom)
                };
                if ui
                    .selectable_label(
                        (self.timeline_zoom - 1.0).abs() > 0.02,
                        RichText::new(zoom_text).size(11.5),
                    )
                    .on_hover_text("Ajustar zoom para ver todo el proyecto (Ctrl+0)")
                    .clicked()
                {
                    self.fit_timeline_zoom();
                }
                if timeline_tool_button(
                    ui,
                    true,
                    "Acercar zoom en línea de tiempo (Ctrl++ / Ctrl+Rueda)",
                    TimelineToolIcon::ZoomIn,
                )
                .clicked()
                {
                    self.zoom_timeline_anchored_playhead(self.timeline_zoom * 1.4);
                }
                let log_span = (max_zoom / min_zoom).ln().max(1.0);
                let mut zoom_pos = ((self.timeline_zoom.clamp(min_zoom, max_zoom) / min_zoom).ln()
                    / log_span)
                    .clamp(0.0, 1.0);
                let old_slider_w = ui.spacing().slider_width;
                ui.spacing_mut().slider_width = 76.0;
                if ui
                    .add(egui::Slider::new(&mut zoom_pos, 0.0..=1.0).show_value(false))
                    .on_hover_text("Ajustar zoom de la línea de tiempo (Ctrl+Rueda)")
                    .changed()
                {
                    self.zoom_timeline_anchored_playhead(min_zoom * (zoom_pos * log_span).exp());
                }
                ui.spacing_mut().slider_width = old_slider_w;
                if timeline_tool_button(
                    ui,
                    true,
                    "Alejar zoom en línea de tiempo (Ctrl+- / Ctrl+Rueda)",
                    TimelineToolIcon::ZoomOut,
                )
                .clicked()
                {
                    self.zoom_timeline_anchored_playhead(self.timeline_zoom / 1.4);
                }

                if let Some((done, total)) = self.export_progress {
                    ui.add_space(8.0);
                    ui.add(
                        egui::ProgressBar::new(done as f32 / total.max(1) as f32)
                            .desired_width(150.0)
                            .text(format!("Exportando {done}/{total}")),
                    );
                } else if let Some(message) = &self.export_message {
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(RichText::new(message).size(11.5).color(MUTED)).truncate())
                        .on_hover_text(message);
                }
            });
        });
        ui.separator();

        let hbar_h = 15.0_f32;
        let ruler_height = 28.0_f32;
        let avail_rect = ui.available_rect_before_wrap();
        let avail = avail_rect.size();
        let scroll_avail_h = (avail.y - ruler_height - hbar_h - 4.0).max(52.0);
        let head_width = 96.0;
        let lane_height = 54.0;
        let lane_gap = 5.0;
        let top_drop_gap = 12.0;
        let audio_sep_h = 16.0;
        let bottom_drop_gap = lane_height + 10.0;
        let n_tracks = self.timeline.tracks.len().max(1);
        let v_count = self.timeline.video_track_count();
        let a_count = self.timeline.audio_track_count();
        let needed_h =
            top_drop_gap + n_tracks as f32 * (lane_height + lane_gap) + audio_sep_h + bottom_drop_gap;
        let canvas_h = scroll_avail_h.max(needed_h);

        // Intercept Ctrl+Wheel/pinch zoom and horizontal swipe / Shift+Wheel / middle-drag
        // BEFORE ScrollArea::vertical() so vertical ScrollArea never consumes or fights horizontal sliding.
        let lanes_viewport_rect = Rect::from_min_size(
            avail_rect.min,
            egui::vec2(avail.x.max(1.0), ruler_height + scroll_avail_h),
        );
        let pre_lane_left = lanes_viewport_rect.left() + head_width;
        let pre_visible_w = (lanes_viewport_rect.right() - 14.0 - pre_lane_left).max(60.0);
        let hover_pos = ui.input(|i| i.pointer.hover_pos());
        if let Some(hp) = hover_pos.filter(|p| lanes_viewport_rect.contains(*p)) {
            let (zoom_delta, smooth_delta, shift_down, mid_down, mid_dx) = ui.input(|i| {
                (
                    i.zoom_delta(),
                    i.smooth_scroll_delta,
                    i.modifiers.shift,
                    i.pointer.button_down(egui::PointerButton::Middle),
                    i.pointer.delta().x,
                )
            });
            let initial_span = self.timeline_view_span();
            let canvas_dur = self.timeline_canvas_duration();
            if (zoom_delta - 1.0).abs() > 1e-3 {
                let frac = ((hp.x - pre_lane_left) / pre_visible_w).clamp(0.0, 1.0);
                let anchor_t = (f64::from(self.timeline_scroll)
                    + f64::from(frac) * initial_span)
                    .clamp(0.0, canvas_dur);
                self.set_timeline_zoom(self.timeline_zoom * zoom_delta, anchor_t, f64::from(frac));
                ui.ctx().input_mut(|i| {
                    i.smooth_scroll_delta = egui::Vec2::ZERO;
                });
            }
            let cur_span = self.timeline_view_span();
            let max_scroll = self.timeline_max_scroll() as f32;
            let cur_px_per_sec = pre_visible_w as f64 / cur_span;
            // Dominant-axis lock for smooth touchpad sliding:
            // - Shift+Wheel always pans horizontally.
            // - Horizontal touchpad swipe (|x| >= 1.15 * |y|) pans horizontally & suppresses vertical jitter.
            // - Vertical touchpad swipe (|y| >= 1.15 * |x|) scrolls tracks vertically & suppresses horizontal drift.
            let mut pan_px = 0.0_f32;
            if shift_down {
                pan_px = if smooth_delta.x != 0.0 {
                    smooth_delta.x
                } else {
                    smooth_delta.y
                };
                if pan_px != 0.0 {
                    ui.ctx().input_mut(|i| {
                        i.smooth_scroll_delta = egui::Vec2::ZERO;
                    });
                }
            } else if smooth_delta.x.abs() > 0.0 || smooth_delta.y.abs() > 0.0 {
                let ax = smooth_delta.x.abs();
                let ay = smooth_delta.y.abs();
                if ax >= ay * 1.15 {
                    pan_px = smooth_delta.x;
                    ui.ctx().input_mut(|i| {
                        i.smooth_scroll_delta = egui::Vec2::ZERO;
                    });
                } else if ay >= ax * 1.15 {
                    ui.ctx().input_mut(|i| {
                        i.smooth_scroll_delta.x = 0.0;
                    });
                } else {
                    pan_px = smooth_delta.x;
                    ui.ctx().input_mut(|i| {
                        i.smooth_scroll_delta.x = 0.0;
                    });
                }
            }
            if mid_down && mid_dx != 0.0 {
                pan_px += mid_dx;
            }
            if pan_px != 0.0 {
                self.timeline_scroll =
                    (self.timeline_scroll - pan_px / cur_px_per_sec as f32).clamp(0.0, max_scroll);
            }
        }

        let mut pending_seek: Option<f64> = None;
        let mut toggle_hide: Option<usize> = None;
        let mut toggle_mute: Option<usize> = None;
        let mut remove_track: Option<usize> = None;
        let mut drop_media_request: Option<(usize, usize, f64)> = None;
        let mut drop_media_new_track: Option<(usize, bool, f64)> = None;
        let mut move_clip_new_track: Option<(u64, bool, f64)> = None;
        let mut select_and_seek: Option<(u64, f64)> = None;
        let mut toggle_clip_sel: Option<u64> = None;
        let mut select_keyframe: Option<(u64, u32)> = None;
        let mut deselect_clip = false;
        let mut copy_clip_req: Option<u64> = None;
        let mut paste_clip_req = false;
        let mut delete_clip_req: Option<u64> = None;

        // Pinned sticky time ruler row (ALWAYS visible above the scrollable tracks)
        let saved_spacing_y = ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y = 0.0;
        let (ruler_row_rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width().max(1.0), ruler_height),
            Sense::hover(),
        );
        let lane_left = ruler_row_rect.left() + head_width;
        let visible_w = (ruler_row_rect.right() - 14.0 - lane_left).max(60.0);
        let view_span = self.timeline_view_span();
        let max_scroll = self.timeline_max_scroll() as f32;
        self.timeline_scroll = self.timeline_scroll.clamp(0.0, max_scroll);

        // Auto-pan smoothly when dragging a clip, clip group, marquee, keyframe, media, or playhead near the left/right edges
        if matches!(
            self.clip_drag,
            Some(
                ClipDragMode::Move { .. }
                    | ClipDragMode::MoveGroup { .. }
                    | ClipDragMode::TrimLeft { .. }
                    | ClipDragMode::TrimRight { .. }
                    | ClipDragMode::Keyframe { moved: true, .. }
            )
        ) || self.timeline_marquee.as_ref().is_some_and(|m| m.active)
            || self.dragging_media.is_some()
            || self.scrub_time.is_some()
        {
            if let Some(pointer) = ui.ctx().pointer_interact_pos().or(hover_pos) {
                let edge = 36.0_f32;
                let lane_right = lane_left + visible_w;
                let dt = ui.ctx().input(|i| i.stable_dt).clamp(0.004, 0.05);
                if pointer.x > lane_right - edge {
                    let strength = ((pointer.x - (lane_right - edge)) / edge).clamp(0.0, 2.0);
                    let step = (view_span as f32 * 0.45 * strength * dt).max(0.0);
                    self.timeline_scroll = (self.timeline_scroll + step).max(0.0);
                    ui.ctx().request_repaint();
                } else if pointer.x < lane_left + edge && self.timeline_scroll > 0.0 {
                    let strength = (((lane_left + edge) - pointer.x) / edge).clamp(0.0, 2.0);
                    let step = (view_span as f32 * 0.45 * strength * dt).max(0.0);
                    self.timeline_scroll = (self.timeline_scroll - step).max(0.0);
                    ui.ctx().request_repaint();
                }
            }
        }

        let view_start = f64::from(self.timeline_scroll);
        let view_end = view_start + view_span;
        let px_per_sec = visible_w as f64 / view_span;
        let x_to_t = |x: f32| -> f64 {
            (view_start + f64::from(x - lane_left) / px_per_sec).max(0.0)
        };
        let t_to_x = |t: f64| -> f32 {
            lane_left + ((t - view_start) * px_per_sec) as f32
        };
        let alt_down = ui.ctx().input(|i| i.modifiers.alt);
        let snap_active = self.timeline_snap_enabled && !alt_down;
        let snap_thresh_sec = if snap_active { 9.0 / px_per_sec } else { 0.0 };
        let mut active_snap_line: Option<f64> = None;

        // Sticky ruler background, live timecode header, ruler ticks & scrubbing interaction
        let ruler_rect = Rect::from_min_max(
            egui::pos2(lane_left, ruler_row_rect.top()),
            egui::pos2(lane_left + visible_w, ruler_row_rect.bottom()),
        );
        let ruler_resp = ui.interact(
            ruler_rect,
            egui::Id::new("timeline-ruler"),
            Sense::click_and_drag(),
        );
        if ruler_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if let Some(pointer) = ruler_resp.interact_pointer_pos() {
            let raw_t = x_to_t(pointer.x).min(self.timeline_duration());
            let (t, snapped) = if snap_active {
                let targets = self.timeline.snap_targets(None, None);
                let (st, guide) =
                    crate::timeline::snap_single_time(raw_t, &targets, snap_thresh_sec);
                (st.min(self.timeline_duration()), guide)
            } else {
                (raw_t, None)
            };
            if ruler_resp.dragged() {
                if snapped.is_some() {
                    active_snap_line = snapped;
                }
                let ctx_clone = ui.ctx().clone();
                self.request_live_scrub(t, &ctx_clone);
            }
            if ruler_resp.clicked() || ruler_resp.drag_stopped() {
                pending_seek = Some(t);
            }
        }
        {
            let rp = ui.painter_at(ruler_row_rect);
            rp.rect_filled(
                ruler_row_rect,
                egui::CornerRadius {
                    nw: 4,
                    ne: 4,
                    sw: 0,
                    se: 0,
                },
                SUBTLE,
            );
            let corner_rect = Rect::from_min_max(
                ruler_row_rect.min,
                egui::pos2(ruler_row_rect.left() + head_width - 4.0, ruler_row_rect.bottom()),
            );
            rp.rect_filled(
                corner_rect,
                egui::CornerRadius {
                    nw: 4,
                    ne: 0,
                    sw: 0,
                    se: 0,
                },
                SHELL,
            );
            let displayed_hdr = pending_seek.or(self.scrub_time).unwrap_or(self.playhead_sec);
            rp.text(
                corner_rect.center(),
                Align2::CENTER_CENTER,
                timecode_hundredths(displayed_hdr),
                FontId::monospace(11.0),
                if self.scrub_time.is_some() { SIGNAL } else { INK },
            );
            ruler_range(&rp, ruler_rect, view_start, view_end);
            let px = t_to_x(displayed_hdr);
            if px >= lane_left && px <= lane_left + visible_w {
                let ph_glow = if self.scrub_time.is_some() { 1.4 } else { 0.95 };
                amber_glow_circle(&rp, egui::pos2(px, ruler_rect.top() + 18.0), 4.5, ph_glow);
                amber_glow_line(
                    &rp,
                    egui::pos2(px, ruler_rect.top() + 17.0),
                    egui::pos2(px, ruler_rect.bottom()),
                    ph_glow * 0.8,
                );
                rp.line_segment(
                    [egui::pos2(px, ruler_rect.top() + 17.0), egui::pos2(px, ruler_rect.bottom())],
                    Stroke::new(1.6_f32, SIGNAL),
                );
                rp.add(Shape::convex_polygon(
                    vec![
                        egui::pos2(px - 5.5, ruler_rect.top() + 15.0),
                        egui::pos2(px + 5.5, ruler_rect.top() + 15.0),
                        egui::pos2(px, ruler_rect.top() + 23.0),
                    ],
                    SIGNAL,
                    Stroke::NONE,
                ));
            }
        }

        egui::ScrollArea::vertical()
            .id_salt("timeline-lanes-scroll")
            .drag_to_scroll(false)
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .max_height(scroll_avail_h)
            .show(ui, |ui| {
                let (rect, bg_resp) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), needed_h.max(canvas_h - 1.0)),
                    Sense::click_and_drag(),
                );
            let painter = ui.painter_at(rect);
            painter.rect_filled(
                rect,
                egui::CornerRadius {
                    nw: 0,
                    ne: 0,
                    sw: 4,
                    se: 4,
                },
                SUBTLE,
            );
            painter.rect_filled(
                Rect::from_min_max(rect.min, egui::pos2(rect.left() + head_width - 4.0, rect.bottom())),
                egui::CornerRadius {
                    nw: 0,
                    ne: 0,
                    sw: 4,
                    se: 0,
                },
                SHELL,
            );

            // Render tracks top-to-bottom:
            // 1) Video tracks in reverse order (Vn .. V2 .. V1 Principal)
            // 2) Audio divider below V1
            // 3) Audio tracks in ascending order (A1, A2, ...)
            let first_lane_top = rect.top() + top_drop_gap;
            let visual_order: Vec<usize> = (0..v_count)
                .rev()
                .chain(v_count..n_tracks)
                .collect();
            let mut last_lane_bottom = first_lane_top;
            let mut lane_rects: Vec<(usize, Rect)> = Vec::with_capacity(n_tracks);
            for (visual_row, &track_idx) in visual_order.iter().enumerate() {
                let is_audio_tr = self.timeline.tracks[track_idx].is_audio_track();
                let sep_offset = if is_audio_tr { audio_sep_h } else { 0.0 };
                let top = first_lane_top + visual_row as f32 * (lane_height + lane_gap) + sep_offset;
                last_lane_bottom = top + lane_height;
                if is_audio_tr && track_idx == v_count {
                    let sep_y = top - (audio_sep_h + lane_gap) * 0.5;
                    painter.text(
                        egui::pos2(rect.left() + 8.0, sep_y),
                        Align2::LEFT_CENTER,
                        "AUDIO",
                        FontId::proportional(9.5),
                        ACCENT_BLUE.gamma_multiply(0.75),
                    );
                    painter.line_segment(
                        [
                            egui::pos2(lane_left, sep_y),
                            egui::pos2(lane_left + visible_w, sep_y),
                        ],
                        Stroke::new(1.0_f32, Color32::from_rgb(38, 60, 88)),
                    );
                }
                let header_rect = Rect::from_min_size(
                    egui::pos2(rect.left() + 6.0, top),
                    egui::vec2(head_width - 14.0, lane_height),
                );
                let lane_rect = Rect::from_min_size(
                    egui::pos2(lane_left, top),
                    egui::vec2(visible_w, lane_height),
                );
                lane_rects.push((track_idx, lane_rect));

                let track = &self.timeline.tracks[track_idx];
                let is_main = crate::timeline::TimelineProject::is_main_track(track_idx);
                let lane_fill = if is_audio_tr {
                    Color32::from_rgb(18, 24, 34)
                } else if is_main {
                    Color32::from_rgb(26, 30, 38)
                } else {
                    Color32::from_rgb(24, 27, 32)
                };
                let lane_stroke = if is_audio_tr {
                    Color32::from_rgb(34, 54, 82)
                } else if is_main {
                    Color32::from_rgb(54, 68, 88)
                } else {
                    EDGE
                };
                painter.rect_filled(lane_rect, 4.0, lane_fill);
                painter.rect_stroke(lane_rect, 4.0, Stroke::new(1.0_f32, lane_stroke), StrokeKind::Inside);
                if is_main || (is_audio_tr && track_idx == v_count) {
                    let accent = Rect::from_min_max(
                        egui::pos2(lane_rect.left() + 1.0, lane_rect.top() + 3.0),
                        egui::pos2(lane_rect.left() + 3.5, lane_rect.bottom() - 3.0),
                    );
                    painter.rect_filled(accent, 1.5, ACCENT_BLUE.gamma_multiply(0.8));
                }

                // Track header controls
                let track_label = &track.name;
                painter.text(
                    header_rect.left_top() + egui::vec2(2.0, 4.0),
                    Align2::LEFT_TOP,
                    track_label,
                    FontId::proportional(12.0),
                    if is_audio_tr {
                        Color32::from_rgb(156, 206, 255)
                    } else if track.hidden {
                        MUTED
                    } else {
                        INK
                    },
                );
                if is_main {
                    let badge_rect = Rect::from_min_size(
                        header_rect.left_top() + egui::vec2(22.0, 3.0),
                        egui::vec2(56.0, 15.0),
                    );
                    painter.rect_filled(badge_rect, 3.5, ACCENT_BLUE.gamma_multiply(0.16));
                    painter.rect_stroke(
                        badge_rect,
                        3.5,
                        Stroke::new(0.8_f32, ACCENT_BLUE.gamma_multiply(0.45)),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        badge_rect.center(),
                        Align2::CENTER_CENTER,
                        "Principal",
                        FontId::proportional(9.5),
                        ACCENT_BLUE,
                    );
                    ui.interact(
                        badge_rect,
                        egui::Id::new("main-track-badge"),
                        Sense::hover(),
                    )
                    .on_hover_text(
                        "Capa principal magnética: los clips siempre se mantienen pegados sin huecos.",
                    );
                } else if is_audio_tr && track_idx == v_count {
                    let badge_rect = Rect::from_min_size(
                        header_rect.left_top() + egui::vec2(22.0, 3.0),
                        egui::vec2(46.0, 15.0),
                    );
                    painter.rect_filled(badge_rect, 3.5, ACCENT_BLUE.gamma_multiply(0.14));
                    painter.rect_stroke(
                        badge_rect,
                        3.5,
                        Stroke::new(0.8_f32, ACCENT_BLUE.gamma_multiply(0.35)),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        badge_rect.center(),
                        Align2::CENTER_CENTER,
                        "Audio",
                        FontId::proportional(9.5),
                        ACCENT_BLUE,
                    );
                }
                let btn_y = header_rect.bottom() - 20.0;
                if is_audio_tr {
                    let mute_rect = Rect::from_min_size(egui::pos2(header_rect.left(), btn_y), egui::vec2(22.0, 18.0));
                    let del_rect = Rect::from_min_size(egui::pos2(header_rect.left() + 24.0, btn_y), egui::vec2(22.0, 18.0));
                    if ui.put(mute_rect, egui::SelectableLabel::new(!track.muted, "A")).on_hover_text("Silenciar / Activar pista de audio").clicked() {
                        toggle_mute = Some(track_idx);
                    }
                    if a_count > 1 && track.clips.is_empty() {
                        if ui.put(del_rect, egui::Button::new("×")).on_hover_text("Eliminar pista de audio vacía").clicked() {
                            remove_track = Some(track_idx);
                        }
                    }
                } else {
                    let eye_rect = Rect::from_min_size(egui::pos2(header_rect.left(), btn_y), egui::vec2(22.0, 18.0));
                    let mute_rect = Rect::from_min_size(egui::pos2(header_rect.left() + 24.0, btn_y), egui::vec2(22.0, 18.0));
                    let del_rect = Rect::from_min_size(egui::pos2(header_rect.left() + 48.0, btn_y), egui::vec2(22.0, 18.0));

                    if ui.put(eye_rect, egui::SelectableLabel::new(!track.hidden, "V")).on_hover_text("Mostrar/Ocultar pista").clicked() {
                        toggle_hide = Some(track_idx);
                    }
                    if ui.put(mute_rect, egui::SelectableLabel::new(!track.muted, "A")).on_hover_text("Audio pista").clicked() {
                        toggle_mute = Some(track_idx);
                    }
                    if !is_main && v_count > 1 && track.clips.is_empty() {
                        if ui.put(del_rect, egui::Button::new("×")).on_hover_text("Eliminar pista vacía").clicked() {
                            remove_track = Some(track_idx);
                        }
                    }
                }

                // Drag from Media Library preview & drop (strictly matches video->video or audio->audio)
                if let Some(media_idx) = self.dragging_media {
                    let drag_is_audio = self
                        .media
                        .get(media_idx)
                        .is_some_and(|m| m.kind == MediaKind::Audio);
                    if drag_is_audio == is_audio_tr {
                        if let Some(hover) = ui.ctx().pointer_hover_pos() {
                            if lane_rect.contains(hover) {
                                let hi_col = if is_audio_tr { ACCENT_BLUE } else { SIGNAL };
                                painter.rect_stroke(
                                    lane_rect,
                                    4.0,
                                    Stroke::new(1.5_f32, hi_col),
                                    StrokeKind::Inside,
                                );
                                if let Some(item) = self.media.get(media_idx) {
                                    let raw_t = x_to_t(hover.x);
                                    let preview_t = if is_main {
                                        self.timeline.main_track_slot_time(raw_t, None)
                                    } else if snap_active {
                                        let targets = self.timeline.snap_targets(None, Some(self.playhead_sec));
                                        let (st, guide) = crate::timeline::snap_clip_range(
                                            raw_t,
                                            item.seconds,
                                            &targets,
                                            snap_thresh_sec,
                                        );
                                        if guide.is_some() {
                                            active_snap_line = guide;
                                        }
                                        st
                                    } else {
                                        raw_t
                                    };
                                    let gx0 = t_to_x(preview_t).max(lane_rect.left());
                                    let gx1 = t_to_x(preview_t + item.seconds).min(lane_rect.right());
                                    if gx1 > gx0 + 2.0 {
                                        let ghost = Rect::from_min_max(
                                            egui::pos2(gx0, lane_rect.top() + 2.0),
                                            egui::pos2(gx1, lane_rect.bottom() - 2.0),
                                        );
                                        painter.rect_filled(ghost, 4.0, hi_col.gamma_multiply(0.25));
                                        painter.rect_stroke(ghost, 4.0, Stroke::new(1.5_f32, hi_col), StrokeKind::Inside);
                                    }
                                    if is_main {
                                        let sx = t_to_x(preview_t).clamp(lane_rect.left(), lane_rect.right());
                                        painter.line_segment(
                                            [
                                                egui::pos2(sx, lane_rect.top() + 1.0),
                                                egui::pos2(sx, lane_rect.bottom() - 1.0),
                                            ],
                                            Stroke::new(2.0_f32, SIGNAL),
                                        );
                                    }
                                    if ui.ctx().input(|i| i.pointer.any_released()) {
                                        let drop_t = if is_main { raw_t } else { preview_t };
                                        drop_media_request = Some((media_idx, track_idx, drop_t));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Drop / drag above the top video track creates a new video overlay track;
            // drop / drag below the bottom audio track creates a new audio track.
            let above_zone = Rect::from_min_max(
                egui::pos2(lane_left, (rect.top() - 20.0).max(0.0)),
                egui::pos2(lane_left + visible_w, first_lane_top),
            );
            let below_zone = Rect::from_min_max(
                egui::pos2(lane_left, last_lane_bottom),
                egui::pos2(lane_left + visible_w, (last_lane_bottom + 36.0).min(rect.bottom())),
            );
            let released = ui.ctx().input(|i| i.pointer.any_released());
            if let Some(media_idx) = self.dragging_media {
                let drag_is_audio = self
                    .media
                    .get(media_idx)
                    .is_some_and(|m| m.kind == MediaKind::Audio);
                if let Some(hover) = ui.ctx().pointer_hover_pos() {
                    if !drag_is_audio && above_zone.contains(hover) {
                        let highlight = Rect::from_min_max(
                            egui::pos2(lane_left, first_lane_top - 22.0),
                            egui::pos2(lane_left + visible_w, first_lane_top - 2.0),
                        );
                        painter.rect_filled(highlight, 4.0, SIGNAL.gamma_multiply(0.18));
                        painter.rect_stroke(highlight, 4.0, Stroke::new(1.5_f32, SIGNAL), StrokeKind::Inside);
                        let label = format!("+ Nueva pista superior (V{})", v_count + 1);
                        painter.text(
                            highlight.left_center() + egui::vec2(10.0, 0.0),
                            Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(11.5),
                            SIGNAL,
                        );
                        if let Some(item) = self.media.get(media_idx) {
                            let raw_t = x_to_t(hover.x);
                            let drop_t = if snap_active {
                                let targets = self.timeline.snap_targets(None, Some(self.playhead_sec));
                                let (st, guide) = crate::timeline::snap_clip_range(
                                    raw_t,
                                    item.seconds,
                                    &targets,
                                    snap_thresh_sec,
                                );
                                if guide.is_some() {
                                    active_snap_line = guide;
                                }
                                st
                            } else {
                                raw_t
                            };
                            let gx0 = t_to_x(drop_t).max(highlight.left());
                            let gx1 = t_to_x(drop_t + item.seconds).min(highlight.right());
                            if gx1 > gx0 + 2.0 {
                                let ghost = Rect::from_min_max(
                                    egui::pos2(gx0, highlight.top() + 2.0),
                                    egui::pos2(gx1, highlight.bottom() - 2.0),
                                );
                                painter.rect_filled(ghost, 4.0, SIGNAL.gamma_multiply(0.28));
                                painter.rect_stroke(ghost, 4.0, Stroke::new(1.5_f32, SIGNAL), StrokeKind::Inside);
                            }
                            if released {
                                drop_media_new_track = Some((media_idx, true, drop_t));
                            }
                        }
                    } else if drag_is_audio && below_zone.contains(hover) {
                        let highlight = Rect::from_min_max(
                            egui::pos2(lane_left, last_lane_bottom + 4.0),
                            egui::pos2(lane_left + visible_w, last_lane_bottom + 24.0),
                        );
                        painter.rect_filled(highlight, 4.0, ACCENT_BLUE.gamma_multiply(0.18));
                        painter.rect_stroke(highlight, 4.0, Stroke::new(1.5_f32, ACCENT_BLUE), StrokeKind::Inside);
                        let label = format!("+ Nueva pista de audio (A{})", a_count + 1);
                        painter.text(
                            highlight.left_center() + egui::vec2(10.0, 0.0),
                            Align2::LEFT_CENTER,
                            label,
                            FontId::proportional(11.5),
                            ACCENT_BLUE,
                        );
                        if let Some(item) = self.media.get(media_idx) {
                            let raw_t = x_to_t(hover.x);
                            let drop_t = if snap_active {
                                let targets = self.timeline.snap_targets(None, Some(self.playhead_sec));
                                let (st, guide) = crate::timeline::snap_clip_range(
                                    raw_t,
                                    item.seconds,
                                    &targets,
                                    snap_thresh_sec,
                                );
                                if guide.is_some() {
                                    active_snap_line = guide;
                                }
                                st
                            } else {
                                raw_t
                            };
                            let gx0 = t_to_x(drop_t).max(highlight.left());
                            let gx1 = t_to_x(drop_t + item.seconds).min(highlight.right());
                            if gx1 > gx0 + 2.0 {
                                let ghost = Rect::from_min_max(
                                    egui::pos2(gx0, highlight.top() + 2.0),
                                    egui::pos2(gx1, highlight.bottom() - 2.0),
                                );
                                painter.rect_filled(ghost, 4.0, ACCENT_BLUE.gamma_multiply(0.28));
                                painter.rect_stroke(ghost, 4.0, Stroke::new(1.5_f32, ACCENT_BLUE), StrokeKind::Inside);
                            }
                            if released {
                                drop_media_new_track = Some((media_idx, false, drop_t));
                            }
                        }
                    }
                }
            }

            // Render & interact with clips on each track
            let clip_list: Vec<(usize, crate::timeline::TimelineClip)> = self
                .timeline
                .tracks
                .iter()
                .enumerate()
                .flat_map(|(ti, tr)| tr.clips.iter().cloned().map(move |c| (ti, c)))
                .collect();

            for (track_idx, clip) in clip_list {
                let Some((_, lane_rect)) = lane_rects.iter().find(|(ti, _)| *ti == track_idx) else {
                    continue;
                };
                let x0 = t_to_x(clip.timeline_start);
                let x1 = t_to_x(clip.timeline_end());
                if x1 < lane_rect.left() || x0 > lane_rect.right() {
                    continue;
                }
                let vx0 = x0.max(lane_rect.left());
                let vx1 = x1.min(lane_rect.right());
                if vx1 - vx0 < 4.0 {
                    continue;
                }
                let clip_rect = Rect::from_min_max(
                    egui::pos2(vx0, lane_rect.top() + 2.0),
                    egui::pos2(vx1, lane_rect.bottom() - 2.0),
                );
                let selected = self.is_clip_selected(clip.id);
                let is_audio = clip.is_audio_only();
                let fill = if is_audio {
                    Color32::from_rgb(16, 46, 82)
                } else if track_idx % 2 == 0 {
                    CLIP
                } else {
                    CLIP_ALT
                };
                let stripe = if is_audio {
                    Color32::from_rgb(56, 152, 236)
                } else if track_idx % 2 == 0 {
                    CLIP_STRIPE
                } else {
                    CLIP_ALT_STRIPE
                };
                painter.rect_filled(clip_rect, 5.0, fill);
                let accent_bar = Rect::from_min_max(
                    clip_rect.left_top() + egui::vec2(1.0, 1.0),
                    egui::pos2(clip_rect.right() - 1.0, (clip_rect.top() + 4.0).min(clip_rect.bottom())),
                );
                painter.rect_filled(accent_bar, 2.0, stripe);
                painter.rect_stroke(
                    clip_rect,
                    5.0,
                    Stroke::new(
                        if selected { 1.8_f32 } else { 1.0_f32 },
                        if selected {
                            SIGNAL
                        } else if is_audio {
                            Color32::from_rgb(40, 106, 174)
                        } else {
                            Color32::from_rgb(66, 76, 94)
                        },
                    ),
                    StrokeKind::Inside,
                );
                if selected {
                    amber_glow_rect(&painter, clip_rect, 5.0, 0.85);
                }

                // Audio waveform across the full height of the clip bar (blue -> yellow -> red above thresholds)
                let clip_painter = ui.painter_at(clip_rect.shrink(2.0));
                if clip_rect.width() > 110.0 && !is_audio {
                    if let Some(item) = self.media.iter().find(|m| m.path == clip.path) {
                        let thumb = Rect::from_min_size(
                            clip_rect.left_top() + egui::vec2(4.0, 5.0),
                            egui::vec2(46.0, 28.0),
                        );
                        clip_painter.image(item.poster.id(), thumb, UV, Color32::WHITE);
                    }
                } else if is_audio && clip_rect.width() > 48.0 {
                    let badge = Rect::from_min_size(
                        clip_rect.left_top() + egui::vec2(5.0, 6.0),
                        egui::vec2(20.0, 15.0),
                    );
                    clip_painter.rect_filled(
                        badge,
                        3.0,
                        Color32::from_rgba_unmultiplied(12, 24, 42, 200),
                    );
                    clip_painter.text(
                        badge.center(),
                        Align2::CENTER_CENTER,
                        "♪",
                        FontId::proportional(10.5),
                        Color32::from_rgb(130, 205, 255),
                    );
                }
                let track_muted = self
                    .timeline
                    .tracks
                    .get(track_idx)
                    .is_some_and(|t| t.muted);
                let wave_top = clip_rect.top() + 12.0;
                let wave_bot = clip_rect.bottom() - 4.0;
                let wave_h = (wave_bot - wave_top).max(16.0);
                let yellow_th = 0.65_f32;
                let red_th = 0.86_f32;
                let y_yellow = wave_bot - yellow_th * wave_h;
                let y_red = wave_bot - red_th * wave_h;
                let blue_col = if track_muted || clip.edits.volume <= 0.005 {
                    Color32::from_rgba_unmultiplied(120, 128, 140, 85)
                } else {
                    Color32::from_rgba_unmultiplied(74, 178, 240, 175)
                };
                let yellow_col = Color32::from_rgba_unmultiplied(245, 202, 56, 215);
                let red_col = Color32::from_rgba_unmultiplied(238, 68, 68, 230);
                let lim_ceiling = clip
                    .edits
                    .limit_enabled
                    .then(|| crate::waveform::db_to_linear(clip.edits.limit_db).clamp(0.0625, 1.0));
                if let Some(Some(wf)) = self.waveforms.get(&path_key(&clip.path)) {
                    let step = 3.0_f32;
                    let mut x = clip_rect.left() + 3.0;
                    while x + 2.0 <= clip_rect.right() - 3.0 {
                        let s0 = clip.source_time_at(x_to_t(x));
                        let s1 = clip.source_time_at(x_to_t(x + step));
                        let amp = wf.peak_range(s0, s1);
                        let eff_amp = match lim_ceiling {
                            Some(ceil) => (amp * clip.edits.volume).min(ceil),
                            None => amp * clip.edits.volume,
                        };
                        let frac = (eff_amp * 1.25).clamp(0.0, 1.0);
                        if clip.edits.volume > 0.005 && amp > 0.005 {
                            let bar_h = (frac * wave_h).max(2.0);
                            let y_top_bar = wave_bot - bar_h;
                            let blue_top = y_top_bar.max(y_yellow);
                            if wave_bot > blue_top {
                                clip_painter.rect_filled(
                                    Rect::from_min_max(
                                        egui::pos2(x, blue_top),
                                        egui::pos2(x + 2.0, wave_bot),
                                    ),
                                    0.5,
                                    blue_col,
                                );
                            }
                            if !track_muted && frac > yellow_th {
                                let yellow_top = y_top_bar.max(y_red);
                                if y_yellow > yellow_top {
                                    clip_painter.rect_filled(
                                        Rect::from_min_max(
                                            egui::pos2(x, yellow_top),
                                            egui::pos2(x + 2.0, y_yellow),
                                        ),
                                        0.0,
                                        yellow_col,
                                    );
                                }
                            }
                            if !track_muted && frac > red_th && y_red > y_top_bar {
                                clip_painter.rect_filled(
                                    Rect::from_min_max(
                                        egui::pos2(x, y_top_bar),
                                        egui::pos2(x + 2.0, y_red),
                                    ),
                                    0.5,
                                    red_col,
                                );
                            }
                        }
                        x += step;
                    }
                }
                if let Some(ceil) = lim_ceiling {
                    let lim_frac = (ceil * 1.25).clamp(0.0, 1.0);
                    let lim_y = wave_bot - lim_frac * wave_h;
                    clip_painter.line_segment(
                        [
                            egui::pos2(clip_rect.left() + 2.0, lim_y),
                            egui::pos2(clip_rect.right() - 2.0, lim_y),
                        ],
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(238, 92, 92, 160)),
                    );
                }

                // Clip title & duration badge
                let text_off = if clip_rect.width() > 110.0 && self.media.iter().any(|m| m.path == clip.path) {
                    55.0
                } else {
                    6.0
                };
                clip_painter.text(
                    clip_rect.left_top() + egui::vec2(text_off + 1.0, 6.0),
                    Align2::LEFT_TOP,
                    name(&clip.path),
                    FontId::proportional(11.5),
                    Color32::from_rgba_unmultiplied(10, 12, 16, 190),
                );
                clip_painter.text(
                    clip_rect.left_top() + egui::vec2(text_off, 5.0),
                    Align2::LEFT_TOP,
                    name(&clip.path),
                    FontId::proportional(11.5),
                    INK,
                );
                let db_text = crate::waveform::format_db(clip.edits.volume);
                let mut meta_text = match ((clip.edits.volume - 1.0).abs() >= 0.01, clip.edits.limit_enabled) {
                    (false, false) => timecode(clip.duration()),
                    (true, false) => format!("{} · {db_text}", timecode(clip.duration())),
                    (false, true) => format!("{} · Lim {:.1} dB", timecode(clip.duration()), clip.edits.limit_db),
                    (true, true) => format!("{} · {db_text} · Lim {:.1}", timecode(clip.duration()), clip.edits.limit_db),
                };
                if clip.edits.scale < 0.99 {
                    meta_text.push_str(&format!(" · PiP {:.0}%", clip.edits.scale * 100.0));
                }
                if clip.edits.opacity < 0.99 {
                    meta_text.push_str(&format!(" · Op {:.0}%", clip.edits.opacity * 100.0));
                }
                clip_painter.text(
                    clip_rect.left_top() + egui::vec2(text_off, 20.0),
                    Align2::LEFT_TOP,
                    meta_text,
                    FontId::monospace(10.5),
                    SIGNAL,
                );

                // Left & right trim handles + body drag + CapCut horizontal volume line
                let can_trim_l = x0 >= lane_rect.left() - 2.0;
                let can_trim_r = x1 <= lane_rect.right() + 2.0;
                let handle_w = (clip_rect.width() * 0.22).clamp(4.0, 8.0);
                let l_w = if can_trim_l { handle_w } else { 0.0 };
                let r_w = if can_trim_r { handle_w } else { 0.0 };
                let left_handle = Rect::from_min_max(
                    clip_rect.min,
                    egui::pos2(clip_rect.left() + l_w, clip_rect.bottom()),
                );
                let right_handle = Rect::from_min_max(
                    egui::pos2(clip_rect.right() - r_w, clip_rect.top()),
                    clip_rect.max,
                );
                let body_rect = Rect::from_min_max(
                    egui::pos2(left_handle.right(), clip_rect.top()),
                    egui::pos2(right_handle.left(), clip_rect.bottom()),
                );

                let vol_top = clip_rect.top() + 8.0;
                let vol_bot = clip_rect.bottom() - 5.0;
                let vol_frac = (clip.edits.volume / 2.0).clamp(0.0, 1.0);
                let vol_y = egui::lerp(vol_bot..=vol_top, vol_frac);
                let vol_band = Rect::from_min_max(
                    egui::pos2(left_handle.right(), (vol_y - 3.0).max(clip_rect.top() + 2.0)),
                    egui::pos2(right_handle.left(), (vol_y + 3.0).min(clip_rect.bottom() - 2.0)),
                );

                let l_resp = if can_trim_l {
                    Some(ui.interact(
                        left_handle,
                        egui::Id::new(("clip-trim-l", clip.id)),
                        Sense::click_and_drag(),
                    ))
                } else {
                    None
                };
                let r_resp = if can_trim_r {
                    Some(ui.interact(
                        right_handle,
                        egui::Id::new(("clip-trim-r", clip.id)),
                        Sense::click_and_drag(),
                    ))
                } else {
                    None
                };
                let b_resp = ui.interact(
                    body_rect,
                    egui::Id::new(("clip-body", clip.id)),
                    Sense::click_and_drag(),
                );
                let has_clipboard = !self.clip_clipboard.is_empty();
                b_resp.context_menu(|ui| {
                    if ui.button("Copiar (Ctrl+C)").clicked() {
                        copy_clip_req = Some(clip.id);
                        ui.close_menu();
                    }
                    if ui
                        .add_enabled(has_clipboard, egui::Button::new("Pegar en cabezal (Ctrl+V)"))
                        .clicked()
                    {
                        paste_clip_req = true;
                        ui.close_menu();
                    }
                    ui.separator();
                    if ui.button(RichText::new("Eliminar (Supr)").color(ALERT)).clicked() {
                        delete_clip_req = Some(clip.id);
                        ui.close_menu();
                    }
                });
                let v_resp = ui.interact(
                    vol_band,
                    egui::Id::new(("clip-vol", clip.id)),
                    Sense::click_and_drag(),
                );

                let ky_mid = clip_rect.center().y;
                let visible_kfs: Vec<(u32, f64, f32, Rect)> = clip
                    .edits
                    .keyframes
                    .keys()
                    .filter_map(|&kf| {
                        let kf_src_t = f64::from(kf) / clip.fps;
                        if kf_src_t < clip.in_time - 1e-4 || kf_src_t > clip.out_time + 1e-4 {
                            return None;
                        }
                        let kx = t_to_x(clip.timeline_start + (kf_src_t - clip.in_time));
                        if kx < clip_rect.left() - 8.0 || kx > clip_rect.right() + 8.0 {
                            return None;
                        }
                        let hit =
                            Rect::from_center_size(egui::pos2(kx, ky_mid), egui::vec2(18.0, 18.0));
                        Some((kf, kf_src_t, kx, hit))
                    })
                    .collect();
                let pointer_over_kf = ui
                    .ctx()
                    .pointer_hover_pos()
                    .is_some_and(|p| visible_kfs.iter().any(|(_, _, _, h)| h.contains(p)));

                let dragging_any_kf = matches!(self.clip_drag, Some(ClipDragMode::Keyframe { .. }));
                let dragging_this_vol = matches!(
                    self.clip_drag,
                    Some(ClipDragMode::Volume { clip_id, .. }) if clip_id == clip.id
                );
                let vol_active =
                    !dragging_any_kf && ((v_resp.hovered() && !pointer_over_kf) || dragging_this_vol);
                if vol_active {
                    let mid_y = 0.5 * (vol_top + vol_bot);
                    clip_painter.line_segment(
                        [
                            egui::pos2(clip_rect.left() + 2.0, mid_y),
                            egui::pos2(clip_rect.right() - 2.0, mid_y),
                        ],
                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(180, 195, 215, 70)),
                    );
                }
                let vol_line_color = if dragging_this_vol {
                    SIGNAL
                } else if vol_active {
                    Color32::from_rgb(245, 250, 255)
                } else if track_muted {
                    Color32::from_rgba_unmultiplied(150, 155, 165, 120)
                } else {
                    Color32::from_rgba_unmultiplied(230, 242, 255, 185)
                };
                if dragging_this_vol {
                    amber_glow_line(
                        &clip_painter,
                        egui::pos2(clip_rect.left() + 2.0, vol_y),
                        egui::pos2(clip_rect.right() - 2.0, vol_y),
                        1.1,
                    );
                }
                clip_painter.line_segment(
                    [
                        egui::pos2(clip_rect.left() + 2.0, vol_y),
                        egui::pos2(clip_rect.right() - 2.0, vol_y),
                    ],
                    Stroke::new(if vol_active { 2.2_f32 } else { 1.4_f32 }, vol_line_color),
                );
                if vol_active {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
                    let gx = ui
                        .ctx()
                        .pointer_hover_pos()
                        .map(|p| {
                            let lo = clip_rect.left() + 26.0;
                            let hi = clip_rect.right() - 26.0;
                            if lo <= hi {
                                p.x.clamp(lo, hi)
                            } else {
                                clip_rect.center().x
                            }
                        })
                        .unwrap_or(clip_rect.center().x);
                    if dragging_this_vol {
                        amber_glow_circle(&clip_painter, egui::pos2(gx, vol_y), 3.5, 1.35);
                    }
                    clip_painter.circle_filled(egui::pos2(gx, vol_y), 3.5, vol_line_color);
                    let badge_y = if vol_y - 16.0 > clip_rect.top() {
                        vol_y - 12.0
                    } else {
                        vol_y + 12.0
                    };
                    let vol_pct = (clip.edits.volume * 100.0).round() as u32;
                    let badge = format!("{} ({vol_pct}%)", crate::waveform::format_db(clip.edits.volume));
                    let bx = {
                        let lo = lane_rect.left() + 46.0;
                        let hi = lane_rect.right() - 46.0;
                        if lo <= hi {
                            gx.clamp(lo, hi)
                        } else {
                            lane_rect.center().x
                        }
                    };
                    let badge_rect = Rect::from_center_size(
                        egui::pos2(bx, badge_y),
                        egui::vec2(84.0, 16.0),
                    );
                    painter.rect_filled(badge_rect, 4.0, Color32::from_rgba_unmultiplied(12, 15, 20, 230));
                    painter.rect_stroke(badge_rect, 4.0, Stroke::new(1.0_f32, vol_line_color), StrokeKind::Inside);
                    painter.text(
                        badge_rect.center(),
                        Align2::CENTER_CENTER,
                        badge,
                        FontId::monospace(10.0),
                        vol_line_color,
                    );
                }

                let l_hov = l_resp.as_ref().is_some_and(|r| r.hovered());
                let r_hov = r_resp.as_ref().is_some_and(|r| r.hovered());
                if l_hov || r_hov || selected {
                    if (l_hov || r_hov) && !vol_active {
                        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    }
                    for (resp_opt, handle) in [(l_resp.as_ref(), left_handle), (r_resp.as_ref(), right_handle)] {
                        if let Some(resp) = resp_opt {
                            if resp.hovered() || selected {
                                painter.rect_filled(
                                    handle,
                                    3.0,
                                    if resp.hovered() {
                                        SIGNAL.gamma_multiply(0.85)
                                    } else {
                                        INK.gamma_multiply(0.28)
                                    },
                                );
                                let cx = handle.center().x;
                                let cy = handle.center().y;
                                painter.line_segment(
                                    [egui::pos2(cx, cy - 6.0), egui::pos2(cx, cy + 6.0)],
                                    Stroke::new(1.5_f32, if resp.hovered() { VIEWPORT } else { INK }),
                                );
                            }
                        }
                    }
                } else if b_resp.hovered() && !vol_active {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                }

                // Interactive mid-height keyframe diamonds (registered after clip/vol rects so clicks target them first)
                let active_kf_on_clip = self.active_keyframe_for_clip(&clip);
                let mut kf_clicked = false;
                for (kf, kf_src_t, kx, hit) in visible_kfs {
                    let kf_resp = ui
                        .interact(
                            hit,
                            egui::Id::new(("clip-kf", clip.id, kf)),
                            Sense::click_and_drag(),
                        )
                        .on_hover_text(format!(
                            "Fotograma clave #{} ({}) · Clic para ir y editar · Arrastra izq./der. para mover",
                            kf,
                            timecode(kf_src_t)
                        ));
                    let is_dragging_this_kf = matches!(
                        self.clip_drag,
                        Some(ClipDragMode::Keyframe { clip_id, current_frame, moved: true, .. })
                            if clip_id == clip.id && current_frame == kf
                    );
                    if is_dragging_this_kf {
                        ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                    } else if kf_resp.hovered() && !dragging_any_kf {
                        ui.ctx().set_cursor_icon(CursorIcon::Grab);
                    }
                    let is_selected_kf = is_dragging_this_kf
                        || active_kf_on_clip == Some(kf)
                        || self.selected_keyframe == Some((clip.id, kf));
                    let r = if is_dragging_this_kf {
                        9.5
                    } else if is_selected_kf || kf_resp.hovered() {
                        8.5
                    } else {
                        7.0
                    };
                    let fill = if is_selected_kf {
                        KF_ACTIVE
                    } else if kf_resp.hovered() {
                        ACCENT_BLUE
                    } else {
                        INK
                    };
                    let outline = if is_selected_kf {
                        Stroke::new(1.8_f32, Color32::from_rgb(10, 14, 18))
                    } else {
                        Stroke::new(1.5_f32, Color32::from_rgb(16, 20, 26))
                    };
                    if is_dragging_this_kf {
                        clip_painter.line_segment(
                            [
                                egui::pos2(kx, clip_rect.top() + 1.0),
                                egui::pos2(kx, clip_rect.bottom() - 1.0),
                            ],
                            Stroke::new(1.2_f32, KF_ACTIVE.gamma_multiply(0.85)),
                        );
                    }
                    let diamond = vec![
                        egui::pos2(kx, ky_mid - r),
                        egui::pos2(kx + r, ky_mid),
                        egui::pos2(kx, ky_mid + r),
                        egui::pos2(kx - r, ky_mid),
                    ];
                    clip_painter.add(Shape::convex_polygon(diamond, fill, outline));
                    if is_selected_kf {
                        let ir = 4.0;
                        clip_painter.add(Shape::convex_polygon(
                            vec![
                                egui::pos2(kx, ky_mid - ir),
                                egui::pos2(kx + ir, ky_mid),
                                egui::pos2(kx, ky_mid + ir),
                                egui::pos2(kx - ir, ky_mid),
                            ],
                            Color32::TRANSPARENT,
                            Stroke::new(1.3_f32, INK),
                        ));
                    }
                    if is_dragging_this_kf {
                        let kf_tl_t = clip.timeline_start + (kf_src_t - clip.in_time);
                        let badge = timecode_hundredths(kf_tl_t);
                        let kbx = {
                            let lo = lane_rect.left() + 34.0;
                            let hi = lane_rect.right() - 34.0;
                            if lo <= hi {
                                kx.clamp(lo, hi)
                            } else {
                                lane_rect.center().x
                            }
                        };
                        let badge_rect = Rect::from_center_size(
                            egui::pos2(
                                kbx,
                                (clip_rect.top() + 10.0).min(ky_mid - 14.0),
                            ),
                            egui::vec2(64.0, 15.0),
                        );
                        clip_painter.rect_filled(
                            badge_rect,
                            4.0,
                            Color32::from_rgba_unmultiplied(12, 16, 22, 235),
                        );
                        clip_painter.rect_stroke(
                            badge_rect,
                            4.0,
                            Stroke::new(1.0_f32, KF_ACTIVE),
                            StrokeKind::Inside,
                        );
                        clip_painter.text(
                            badge_rect.center(),
                            Align2::CENTER_CENTER,
                            badge,
                            FontId::monospace(10.0),
                            KF_ACTIVE,
                        );
                    }
                    if kf_resp.drag_started() {
                        if let Some(&cam) = clip.edits.keyframes.get(&kf) {
                            let kf_tl_t = clip.timeline_start + (kf_src_t - clip.in_time);
                            let grab_pos = kf_resp.interact_pointer_pos();
                            let grab_t = grab_pos.map_or(kf_tl_t, |p| x_to_t(p.x));
                            let start_x = grab_pos.map_or(kx, |p| p.x);
                            self.set_single_selected_clip(Some(clip.id));
                            self.selected_keyframe = Some((clip.id, kf));
                            self.clip_drag = Some(ClipDragMode::Keyframe {
                                clip_id: clip.id,
                                current_frame: kf,
                                camera: cam,
                                grab_offset_sec: grab_t - kf_tl_t,
                                start_x,
                                moved: false,
                            });
                            kf_clicked = true;
                        }
                    } else if kf_resp.clicked() {
                        select_keyframe = Some((clip.id, kf));
                        kf_clicked = true;
                    }
                }

                if kf_clicked || pointer_over_kf || dragging_any_kf {
                    // Keyframe click/drag already handled; skip body/trim/volume handling.
                } else if v_resp.drag_started() {
                    self.set_single_selected_clip(Some(clip.id));
                    self.clip_drag = Some(ClipDragMode::Volume {
                        clip_id: clip.id,
                        top: vol_top,
                        bot: vol_bot,
                    });
                } else if l_resp.as_ref().is_some_and(|r| r.drag_started()) {
                    self.set_single_selected_clip(Some(clip.id));
                    self.clip_drag = Some(ClipDragMode::TrimLeft { clip_id: clip.id });
                } else if r_resp.as_ref().is_some_and(|r| r.drag_started()) {
                    self.set_single_selected_clip(Some(clip.id));
                    self.clip_drag = Some(ClipDragMode::TrimRight { clip_id: clip.id });
                } else if b_resp.drag_started() {
                    let grab_t = b_resp
                        .interact_pointer_pos()
                        .map_or(clip.timeline_start, |p| x_to_t(p.x));
                    let grab_offset_sec = (grab_t - clip.timeline_start).max(0.0);
                    let sel_ids = self.all_selected_clip_ids();
                    if sel_ids.len() > 1 && sel_ids.contains(&clip.id) {
                        let items: Vec<(u64, usize, f64)> = sel_ids
                            .into_iter()
                            .filter_map(|id| {
                                self.timeline
                                    .find_clip(id)
                                    .map(|(ti, _, c)| (id, ti, c.timeline_start))
                            })
                            .collect();
                        self.selected_clip_id = Some(clip.id);
                        self.clip_drag = Some(ClipDragMode::MoveGroup {
                            anchor_clip_id: clip.id,
                            anchor_start_sec: clip.timeline_start,
                            anchor_track: track_idx,
                            grab_offset_sec,
                            items,
                        });
                    } else {
                        self.set_single_selected_clip(Some(clip.id));
                        self.clip_drag = Some(ClipDragMode::Move {
                            clip_id: clip.id,
                            grab_offset_sec,
                        });
                    }
                } else if v_resp.clicked()
                    || b_resp.clicked()
                    || l_resp.as_ref().is_some_and(|r| r.clicked())
                    || r_resp.as_ref().is_some_and(|r| r.clicked())
                {
                    let multi_mod = ui
                        .ctx()
                        .input(|i| i.modifiers.ctrl || i.modifiers.command || i.modifiers.shift);
                    if multi_mod {
                        toggle_clip_sel = Some(clip.id);
                    } else {
                        let click_t = ui
                            .ctx()
                            .pointer_interact_pos()
                            .map_or(clip.timeline_start, |p| x_to_t(p.x));
                        select_and_seek = Some((clip.id, click_t));
                    }
                }
            }

            // Apply active clip trim / move / group-move drag
            if let Some(drag) = self.clip_drag.clone() {
                if let Some(pointer) = ui.ctx().pointer_interact_pos() {
                    let t = x_to_t(pointer.x);
                    match drag {
                        ClipDragMode::MoveGroup {
                            anchor_clip_id,
                            anchor_start_sec,
                            anchor_track,
                            grab_offset_sec,
                            items,
                        } => {
                            let raw_anchor_start = (t - grab_offset_sec).max(0.0);
                            let anchor_dur = self
                                .timeline
                                .find_clip(anchor_clip_id)
                                .map_or(0.0, |(_, _, c)| c.duration());
                            let exclude_ids: Vec<u64> =
                                items.iter().map(|(id, _, _)| *id).collect();
                            let target_track = lane_rects
                                .iter()
                                .find(|(_, lr)| pointer.y >= lr.top() && pointer.y <= lr.bottom())
                                .map(|(ti, _)| *ti)
                                .unwrap_or(anchor_track);
                            let track_delta = target_track as isize - anchor_track as isize;
                            let snapped_anchor_start = if snap_active {
                                let targets = self
                                    .timeline
                                    .snap_targets_excluding(&exclude_ids, Some(self.playhead_sec));
                                let (st, guide) = crate::timeline::snap_clip_range(
                                    raw_anchor_start,
                                    anchor_dur,
                                    &targets,
                                    snap_thresh_sec,
                                );
                                if guide.is_some() {
                                    active_snap_line = guide;
                                }
                                st
                            } else {
                                raw_anchor_start
                            };
                            let delta_sec = snapped_anchor_start - anchor_start_sec;
                            self.timeline
                                .move_clip_group(&items, delta_sec, track_delta);
                            let any_video = items.iter().any(|(id, _, _)| {
                                self.timeline
                                    .find_clip(*id)
                                    .is_some_and(|(_, _, c)| !c.is_audio_only())
                            });
                            if any_video {
                                self.rendered = None;
                            }
                        }
                        ClipDragMode::TrimLeft { clip_id } => {
                            let trim_t = if snap_active {
                                let targets = self
                                    .timeline
                                    .snap_targets(Some(clip_id), Some(self.playhead_sec));
                                let (st, guide) =
                                    crate::timeline::snap_single_time(t, &targets, snap_thresh_sec);
                                if guide.is_some() {
                                    active_snap_line = guide;
                                }
                                st
                            } else {
                                t
                            };
                            let is_audio = self
                                .timeline
                                .find_clip(clip_id)
                                .is_some_and(|(_, _, c)| c.is_audio_only());
                            if let Some((_, _, c)) = self.timeline.find_clip_mut(clip_id) {
                                c.trim_left_to(trim_t);
                            }
                            if !is_audio {
                                self.rendered = None;
                            }
                        }
                        ClipDragMode::TrimRight { clip_id } => {
                            let trim_t = if snap_active {
                                let targets = self
                                    .timeline
                                    .snap_targets(Some(clip_id), Some(self.playhead_sec));
                                let (st, guide) =
                                    crate::timeline::snap_single_time(t, &targets, snap_thresh_sec);
                                if guide.is_some() {
                                    active_snap_line = guide;
                                }
                                st
                            } else {
                                t
                            };
                            let is_audio = self
                                .timeline
                                .find_clip(clip_id)
                                .is_some_and(|(_, _, c)| c.is_audio_only());
                            self.timeline.trim_clip_right(clip_id, trim_t);
                            if !is_audio {
                                self.rendered = None;
                            }
                        }
                        ClipDragMode::Volume { clip_id, top, bot } => {
                            let frac = ((bot - pointer.y) / (bot - top).max(1.0)).clamp(0.0, 1.0);
                            let mut new_vol = (frac * 200.0).round() / 100.0;
                            if (new_vol - 1.0).abs() < 0.03 {
                                new_vol = 1.0;
                            }
                            if let Some((_, _, c)) = self.timeline.find_clip_mut(clip_id) {
                                c.edits.volume = new_vol;
                            }
                        }
                        ClipDragMode::Keyframe {
                            clip_id,
                            current_frame,
                            camera,
                            grab_offset_sec,
                            start_x,
                            moved,
                        } => {
                            let is_moving = moved || (pointer.x - start_x).abs() >= 3.0;
                            if is_moving {
                                ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                                let next_frame = self
                                    .move_keyframe_to_time(
                                        clip_id,
                                        current_frame,
                                        camera,
                                        t - grab_offset_sec,
                                    )
                                    .unwrap_or(current_frame);
                                self.clip_drag = Some(ClipDragMode::Keyframe {
                                    clip_id,
                                    current_frame: next_frame,
                                    camera,
                                    grab_offset_sec,
                                    start_x,
                                    moved: true,
                                });
                            } else if released {
                                select_keyframe = Some((clip_id, current_frame));
                            }
                        }
                        ClipDragMode::Move {
                            clip_id,
                            grab_offset_sec,
                        } => {
                            let raw_start = (t - grab_offset_sec).max(0.0);
                            let (clip_dur, clip_is_audio) = self
                                .timeline
                                .find_clip(clip_id)
                                .map_or((0.0, false), |(_, _, c)| (c.duration(), c.is_audio_only()));
                            let in_x = pointer.x >= lane_left - 24.0 && pointer.x <= lane_left + visible_w + 24.0;
                            let top_hit = !clip_is_audio && in_x && pointer.y < first_lane_top && pointer.y >= rect.top() - 28.0;
                            let bottom_audio_hit = clip_is_audio && in_x && pointer.y > last_lane_bottom && pointer.y <= rect.bottom();
                            let target_track = if top_hit || bottom_audio_hit {
                                usize::MAX
                            } else {
                                lane_rects
                                    .iter()
                                    .find(|(ti, lr)| {
                                        pointer.y >= lr.top()
                                            && pointer.y <= lr.bottom()
                                            && self.timeline.tracks[*ti].is_audio_track() == clip_is_audio
                                    })
                                    .map(|(ti, _)| *ti)
                                    .or_else(|| self.timeline.find_clip(clip_id).map(|(ti, _, _)| ti))
                                    .unwrap_or(0)
                            };
                            let allow_snap = snap_active
                                && (top_hit
                                    || bottom_audio_hit
                                    || !crate::timeline::TimelineProject::is_main_track(target_track));
                            let new_start = if allow_snap {
                                let targets = self
                                    .timeline
                                    .snap_targets(Some(clip_id), Some(self.playhead_sec));
                                let (st, guide) = crate::timeline::snap_clip_range(
                                    raw_start,
                                    clip_dur,
                                    &targets,
                                    snap_thresh_sec,
                                );
                                if guide.is_some() {
                                    active_snap_line = guide;
                                }
                                st
                            } else {
                                raw_start
                            };
                            if top_hit {
                                let highlight = Rect::from_min_max(
                                    egui::pos2(lane_left, first_lane_top - 22.0),
                                    egui::pos2(lane_left + visible_w, first_lane_top - 2.0),
                                );
                                painter.rect_filled(highlight, 4.0, SIGNAL.gamma_multiply(0.18));
                                painter.rect_stroke(highlight, 4.0, Stroke::new(1.5_f32, SIGNAL), StrokeKind::Inside);
                                let label = format!("+ Soltar para crear pista superior (V{})", v_count + 1);
                                painter.text(
                                    highlight.left_center() + egui::vec2(10.0, 0.0),
                                    Align2::LEFT_CENTER,
                                    label,
                                    FontId::proportional(11.5),
                                    SIGNAL,
                                );
                                if clip_dur > 0.0 {
                                    let gx0 = t_to_x(new_start).max(highlight.left());
                                    let gx1 = t_to_x(new_start + clip_dur).min(highlight.right());
                                    if gx1 > gx0 + 2.0 {
                                        let ghost = Rect::from_min_max(
                                            egui::pos2(gx0, highlight.top() + 2.0),
                                            egui::pos2(gx1, highlight.bottom() - 2.0),
                                        );
                                        painter.rect_filled(ghost, 4.0, SIGNAL.gamma_multiply(0.28));
                                        painter.rect_stroke(ghost, 4.0, Stroke::new(1.5_f32, SIGNAL), StrokeKind::Inside);
                                    }
                                }
                                if released {
                                    move_clip_new_track = Some((clip_id, true, new_start));
                                } else if let Some((cur_track, _, _)) = self.timeline.find_clip(clip_id) {
                                    let slot_t = if crate::timeline::TimelineProject::is_main_track(cur_track) {
                                        t.max(0.0)
                                    } else {
                                        new_start
                                    };
                                    self.timeline.move_clip(clip_id, cur_track, slot_t);
                                    self.rendered = None;
                                }
                            } else if bottom_audio_hit {
                                let highlight = Rect::from_min_max(
                                    egui::pos2(lane_left, last_lane_bottom + 4.0),
                                    egui::pos2(lane_left + visible_w, last_lane_bottom + 24.0),
                                );
                                painter.rect_filled(highlight, 4.0, ACCENT_BLUE.gamma_multiply(0.18));
                                painter.rect_stroke(highlight, 4.0, Stroke::new(1.5_f32, ACCENT_BLUE), StrokeKind::Inside);
                                let label = format!("+ Soltar para crear pista de audio (A{})", a_count + 1);
                                painter.text(
                                    highlight.left_center() + egui::vec2(10.0, 0.0),
                                    Align2::LEFT_CENTER,
                                    label,
                                    FontId::proportional(11.5),
                                    ACCENT_BLUE,
                                );
                                if clip_dur > 0.0 {
                                    let gx0 = t_to_x(new_start).max(highlight.left());
                                    let gx1 = t_to_x(new_start + clip_dur).min(highlight.right());
                                    if gx1 > gx0 + 2.0 {
                                        let ghost = Rect::from_min_max(
                                            egui::pos2(gx0, highlight.top() + 2.0),
                                            egui::pos2(gx1, highlight.bottom() - 2.0),
                                        );
                                        painter.rect_filled(ghost, 4.0, ACCENT_BLUE.gamma_multiply(0.28));
                                        painter.rect_stroke(ghost, 4.0, Stroke::new(1.5_f32, ACCENT_BLUE), StrokeKind::Inside);
                                    }
                                }
                                if released {
                                    move_clip_new_track = Some((clip_id, false, new_start));
                                } else if let Some((cur_track, _, _)) = self.timeline.find_clip(clip_id) {
                                    self.timeline.move_clip(clip_id, cur_track, new_start);
                                }
                            } else {
                                let slot_t = if crate::timeline::TimelineProject::is_main_track(target_track) {
                                    t.max(0.0)
                                } else {
                                    new_start
                                };
                                self.timeline.move_clip(clip_id, target_track, slot_t);
                                if !clip_is_audio {
                                    self.rendered = None;
                                }
                            }
                        }
                    }
                }
                if ui.ctx().input(|i| i.pointer.any_released()) {
                    if let Some(ClipDragMode::TrimLeft { clip_id }) = self.clip_drag {
                        if self
                            .timeline
                            .find_clip(clip_id)
                            .is_some_and(|(ti, _, _)| crate::timeline::TimelineProject::is_main_track(ti))
                        {
                            self.timeline.compact_main_track();
                            self.rendered = None;
                        }
                    }
                    self.clip_drag = None;
                }
            }

            // Apple-style clean hairline wipe animation for Q / W trims (no shrinking box)
            const TRIM_ANIM_SECS: f32 = 0.28;
            self.trim_ghosts
                .retain(|g| g.started.elapsed().as_secs_f32() < TRIM_ANIM_SECS);
            if !self.trim_ghosts.is_empty() {
                let ghosts_clip_rect = Rect::from_min_max(
                    egui::pos2(lane_left, rect.top()),
                    egui::pos2(lane_left + visible_w, rect.bottom()),
                );
                let ghost_painter = ui.painter_at(ghosts_clip_rect);
                for ghost in &self.trim_ghosts {
                    let Some((_, lane_rect)) =
                        lane_rects.iter().find(|(ti, _)| *ti == ghost.track_idx)
                    else {
                        continue;
                    };
                    let p = (ghost.started.elapsed().as_secs_f32() / TRIM_ANIM_SECS).clamp(0.0, 1.0);
                    // Smooth cubic/quintic Apple-style deceleration curve
                    let sweep = 1.0 - (1.0 - p).powi(4);
                    let fade = (1.0 - p).powi(2);

                    let raw_x0 = t_to_x(ghost.start_sec);
                    let raw_x1 = t_to_x(ghost.end_sec);
                    let top0 = lane_rect.top() + 2.0;
                    let bot0 = lane_rect.bottom() - 2.0;

                    // Sweeping razor edge travels from the cut boundary across the removed piece
                    let (cut_x, sweep_x, rem_x0, rem_x1) = if ghost.from_left {
                        let sx = egui::lerp(raw_x1..=raw_x0, sweep);
                        (raw_x1, sx, raw_x0, sx)
                    } else {
                        let sx = egui::lerp(raw_x0..=raw_x1, sweep);
                        (raw_x0, sx, sx, raw_x1)
                    };

                    // Remaining unswept portion stays full clip height with ultra-clean frosted hairline
                    if rem_x1 - rem_x0 > 1.0
                        && rem_x1 >= lane_rect.left()
                        && rem_x0 <= lane_rect.right()
                    {
                        let rem_rect = Rect::from_min_max(
                            egui::pos2(rem_x0.max(lane_rect.left()), top0),
                            egui::pos2(rem_x1.min(lane_rect.right()), bot0),
                        );
                        ghost_painter.rect_filled(
                            rem_rect,
                            4.0,
                            Color32::from_rgba_unmultiplied(
                                215,
                                228,
                                245,
                                (fade * 34.0).round() as u8,
                            ),
                        );
                        ghost_painter.rect_stroke(
                            rem_rect,
                            4.0,
                            Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(
                                    238,
                                    244,
                                    252,
                                    (fade * 115.0).round() as u8,
                                ),
                            ),
                            StrokeKind::Inside,
                        );
                    }

                    // Crisp 1px sweeping razor hairline + subtle soft tail glow
                    if sweep_x >= lane_rect.left() && sweep_x <= lane_rect.right() {
                        let trail_w = 18.0_f32 * (1.0 - p * 0.6);
                        let (t0, t1) = if ghost.from_left {
                            (sweep_x, (sweep_x + trail_w).min(raw_x1))
                        } else {
                            ((sweep_x - trail_w).max(raw_x0), sweep_x)
                        };
                        if t1 - t0 > 0.5 {
                            ghost_painter.rect_filled(
                                Rect::from_min_max(egui::pos2(t0, top0), egui::pos2(t1, bot0)),
                                0.0,
                                Color32::from_rgba_unmultiplied(
                                    245,
                                    248,
                                    255,
                                    (fade * 26.0).round() as u8,
                                ),
                            );
                        }
                        ghost_painter.line_segment(
                            [egui::pos2(sweep_x, top0), egui::pos2(sweep_x, bot0)],
                            Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(
                                    250,
                                    252,
                                    255,
                                    (fade * 235.0).round() as u8,
                                ),
                            ),
                        );
                    }

                    // Minimal precision hairline & corner ticks at the exact cut seam
                    if p < 0.65 && cut_x >= lane_rect.left() && cut_x <= lane_rect.right() {
                        let seam = (1.0 - p / 0.65).powi(2);
                        let seam_col = Color32::from_rgba_unmultiplied(
                            255,
                            255,
                            255,
                            (seam * 210.0).round() as u8,
                        );
                        ghost_painter.line_segment(
                            [egui::pos2(cut_x, top0 - 1.0), egui::pos2(cut_x, bot0 + 1.0)],
                            Stroke::new(1.0_f32, seam_col),
                        );
                        let tick = if ghost.from_left { 5.0_f32 } else { -5.0_f32 };
                        ghost_painter.line_segment(
                            [egui::pos2(cut_x, top0), egui::pos2(cut_x + tick, top0)],
                            Stroke::new(1.0_f32, seam_col),
                        );
                        ghost_painter.line_segment(
                            [egui::pos2(cut_x, bot0), egui::pos2(cut_x + tick, bot0)],
                            Stroke::new(1.0_f32, seam_col),
                        );
                    }
                }
                ui.ctx().request_repaint();
            }

            // Magnetic snap guide line spanning all tracks when aligned to an edge or playhead
            if let Some(snap_t) = active_snap_line {
                let sx = t_to_x(snap_t);
                if sx >= lane_left && sx <= lane_left + visible_w {
                    let guide_col = Color32::from_rgb(122, 214, 255);
                    painter.line_segment(
                        [egui::pos2(sx, rect.top()), egui::pos2(sx, rect.bottom())],
                        Stroke::new(4.5_f32, Color32::from_rgba_unmultiplied(122, 214, 255, 28)),
                    );
                    painter.line_segment(
                        [egui::pos2(sx, rect.top()), egui::pos2(sx, rect.bottom())],
                        Stroke::new(1.25_f32, guide_col),
                    );
                    let rp_snap = ui.painter_at(ruler_row_rect);
                    rp_snap.line_segment(
                        [
                            egui::pos2(sx, ruler_rect.top() + 4.0),
                            egui::pos2(sx, ruler_rect.bottom()),
                        ],
                        Stroke::new(1.25_f32, guide_col),
                    );
                }
            }

            // Playhead vertical line spanning all scrolled tracks seamlessly below the pinned ruler
            let displayed = pending_seek.or(self.scrub_time).unwrap_or(self.playhead_sec);
            let px = t_to_x(displayed);
            if px >= lane_left && px <= lane_left + visible_w {
                amber_glow_line(
                    &painter,
                    egui::pos2(px, rect.top()),
                    egui::pos2(px, rect.bottom()),
                    if self.scrub_time.is_some() { 1.1 } else { 0.75 },
                );
                painter.line_segment(
                    [egui::pos2(px, rect.top()), egui::pos2(px, rect.bottom())],
                    Stroke::new(1.6_f32, SIGNAL),
                );
            }
            // Marquee / rubber-band multi-clip box selection by dragging on empty timeline area
            if self.clip_drag.is_none()
                && self.dragging_media.is_none()
                && bg_resp.drag_started_by(egui::PointerButton::Primary)
            {
                if let Some(start_pos) = bg_resp
                    .interact_pointer_pos()
                    .or_else(|| ui.ctx().input(|i| i.pointer.press_origin()))
                {
                    if start_pos.x >= lane_left - 4.0 {
                        let additive = ui.ctx().input(|i| {
                            i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command
                        });
                        let initial_selection = if additive {
                            self.all_selected_clip_ids().into_iter().collect()
                        } else {
                            std::collections::HashSet::new()
                        };
                        self.timeline_marquee = Some(TimelineMarquee {
                            start_time: x_to_t(start_pos.x),
                            start_rel_y: start_pos.y - rect.top(),
                            start_screen: start_pos,
                            current_screen: start_pos,
                            additive,
                            initial_selection,
                            active: false,
                        });
                    }
                }
            }
            if let Some(mut marquee) = self.timeline_marquee.take() {
                if let Some(pos) = ui
                    .ctx()
                    .pointer_interact_pos()
                    .or_else(|| ui.ctx().pointer_hover_pos())
                {
                    marquee.current_screen = egui::pos2(
                        pos.x.clamp(lane_left, lane_left + visible_w),
                        pos.y.clamp(rect.top(), rect.bottom()),
                    );
                }
                if !marquee.active
                    && marquee.start_screen.distance(marquee.current_screen) >= 4.0
                {
                    marquee.active = true;
                }
                if marquee.active {
                    let anchor_screen = egui::pos2(
                        t_to_x(marquee.start_time).clamp(lane_left, lane_left + visible_w),
                        (rect.top() + marquee.start_rel_y).clamp(rect.top(), rect.bottom()),
                    );
                    let sel_rect = Rect::from_two_pos(anchor_screen, marquee.current_screen);
                    let mut hit_ids: Vec<u64> = marquee.initial_selection.iter().copied().collect();
                    for (track_idx, lane_rect) in &lane_rects {
                        if let Some(track) = self.timeline.tracks.get(*track_idx) {
                            let top = lane_rect.top() + 2.0;
                            let bot = lane_rect.bottom() - 2.0;
                            for clip in &track.clips {
                                let cx0 = t_to_x(clip.timeline_start);
                                let cx1 = t_to_x(clip.timeline_end());
                                let full_rect = Rect::from_min_max(
                                    egui::pos2(cx0, top),
                                    egui::pos2(cx1.max(cx0 + 4.0), bot),
                                );
                                if full_rect.intersects(sel_rect) && !hit_ids.contains(&clip.id) {
                                    hit_ids.push(clip.id);
                                }
                            }
                        }
                    }
                    self.set_multi_selected_clips(hit_ids);

                    // Draw frosted amber marquee selection box
                    painter.rect_filled(
                        sel_rect,
                        3.0,
                        Color32::from_rgba_unmultiplied(
                            SIGNAL.r(),
                            SIGNAL.g(),
                            SIGNAL.b(),
                            28,
                        ),
                    );
                    painter.rect_stroke(
                        sel_rect,
                        3.0,
                        Stroke::new(
                            1.25_f32,
                            Color32::from_rgba_unmultiplied(
                                SIGNAL.r(),
                                SIGNAL.g(),
                                SIGNAL.b(),
                                215,
                            ),
                        ),
                        StrokeKind::Inside,
                    );
                    let count = self.selected_clip_count();
                    if count > 0 && sel_rect.width() > 22.0 && sel_rect.height() > 14.0 {
                        let label = if count == 1 {
                            "1 clip".to_string()
                        } else {
                            format!("{count} clips")
                        };
                        let bx_lo = lane_left + 44.0;
                        let bx_hi = lane_left + visible_w - 6.0;
                        let by_lo = rect.top() + 18.0;
                        let by_hi = rect.bottom() - 6.0;
                        let badge_pos = egui::pos2(
                            if bx_lo <= bx_hi {
                                (sel_rect.right() - 6.0).clamp(bx_lo, bx_hi)
                            } else {
                                lane_left + visible_w * 0.5
                            },
                            if by_lo <= by_hi {
                                (sel_rect.bottom() - 6.0).clamp(by_lo, by_hi)
                            } else {
                                rect.center().y
                            },
                        );
                        let badge_rect = Rect::from_min_max(
                            badge_pos - egui::vec2(52.0, 17.0),
                            badge_pos,
                        );
                        painter.rect_filled(
                            badge_rect,
                            3.0,
                            Color32::from_rgba_unmultiplied(16, 18, 22, 220),
                        );
                        painter.rect_stroke(
                            badge_rect,
                            3.0,
                            Stroke::new(0.8_f32, SIGNAL.gamma_multiply(0.6)),
                            StrokeKind::Inside,
                        );
                        painter.text(
                            badge_rect.center(),
                            Align2::CENTER_CENTER,
                            label,
                            FontId::proportional(10.5),
                            SIGNAL,
                        );
                    }
                }
                if ui.ctx().input(|i| i.pointer.any_released()) {
                    if !marquee.active && !marquee.additive {
                        deselect_clip = true;
                    }
                    ui.ctx().request_repaint();
                } else {
                    self.timeline_marquee = Some(marquee);
                }
            } else if bg_resp.clicked() {
                deselect_clip = true;
            }
        });
        ui.spacing_mut().item_spacing.y = saved_spacing_y;
        ui.add_space(3.0);

        {
            let canvas_dur = self.timeline_canvas_duration();
            let view_span = self.timeline_view_span();
            let max_scroll = (canvas_dur - view_span).max(0.0) as f32;
            let (row_rect, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 12.0), Sense::hover());
            let bar_left = lane_left;
            let bar_w = visible_w;
            let bar_rect = Rect::from_min_size(
                egui::pos2(bar_left, row_rect.top() + 2.0),
                egui::vec2(bar_w, 8.0),
            );
            let bar_resp = ui.interact(
                bar_rect.expand2(egui::vec2(0.0, 3.0)),
                egui::Id::new("timeline-h-scrollbar"),
                Sense::click_and_drag(),
            );
            let thumb_frac = (view_span / canvas_dur.max(view_span)).clamp(0.05, 1.0) as f32;
            let thumb_w = (bar_w * thumb_frac).max(24.0).min(bar_w);
            let travel = (bar_w - thumb_w).max(0.0);
            let scroll_ratio = if max_scroll > 1e-3 {
                (self.timeline_scroll / max_scroll).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb_x = bar_left + travel * scroll_ratio;
            let thumb_rect = Rect::from_min_size(
                egui::pos2(thumb_x, bar_rect.top() + 1.0),
                egui::vec2(thumb_w, 6.0),
            );
            if max_scroll > 1e-3 && travel > 0.5 {
                if bar_resp.drag_started() {
                    if let Some(p) = bar_resp.interact_pointer_pos() {
                        if p.x >= thumb_rect.left() - 2.0 && p.x <= thumb_rect.right() + 2.0 {
                            self.hscroll_drag_offset = Some(p.x - thumb_rect.left());
                        } else {
                            let offset = thumb_w * 0.5;
                            self.hscroll_drag_offset = Some(offset);
                            let ratio = ((p.x - bar_left - offset) / travel).clamp(0.0, 1.0);
                            self.timeline_scroll = ratio * max_scroll;
                        }
                    }
                }
                if bar_resp.dragged() {
                    if let Some(p) = bar_resp.interact_pointer_pos() {
                        let offset = self.hscroll_drag_offset.unwrap_or(thumb_w * 0.5);
                        let ratio = ((p.x - bar_left - offset) / travel).clamp(0.0, 1.0);
                        self.timeline_scroll = ratio * max_scroll;
                    }
                } else if bar_resp.clicked() {
                    if let Some(p) = bar_resp.interact_pointer_pos() {
                        let ratio = ((p.x - bar_left - thumb_w * 0.5) / travel).clamp(0.0, 1.0);
                        self.timeline_scroll = ratio * max_scroll;
                    }
                }
                if ui.ctx().input(|i| i.pointer.any_released()) {
                    self.hscroll_drag_offset = None;
                }
                if bar_resp.hovered() || bar_resp.dragged() {
                    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
            } else {
                self.hscroll_drag_offset = None;
            }
            let p = ui.painter();
            p.rect_filled(bar_rect, 4.0, SUBTLE);
            let thumb_color = if bar_resp.dragged() {
                SIGNAL
            } else if bar_resp.hovered() && max_scroll > 1e-3 {
                INK.gamma_multiply(0.75)
            } else if max_scroll > 1e-3 {
                MUTED.gamma_multiply(0.75)
            } else {
                MUTED.gamma_multiply(0.32)
            };
            if bar_resp.dragged() {
                amber_glow_rect(p, thumb_rect, 3.0, 1.2);
            }
            p.rect_filled(thumb_rect, 3.0, thumb_color);
        }

        if let Some(cid) = copy_clip_req {
            if !self.is_clip_selected(cid) {
                self.set_single_selected_clip(Some(cid));
            }
            self.copy_selected_clips();
        }
        if paste_clip_req {
            self.paste_clipboard_clips();
        }
        if let Some(cid) = delete_clip_req {
            if !self.is_clip_selected(cid) {
                self.set_single_selected_clip(Some(cid));
            }
            self.delete_selected_clip(ui.ctx());
        }
        if let Some(ti) = toggle_hide {
            if let Some(t) = self.timeline.tracks.get_mut(ti) {
                t.hidden = !t.hidden;
                self.rendered = None;
            }
        }
        if let Some(ti) = toggle_mute {
            if let Some(t) = self.timeline.tracks.get_mut(ti) {
                t.muted = !t.muted;
            }
        }
        if let Some(ti) = remove_track {
            self.timeline.remove_empty_track(ti);
        }
        if let Some((media_idx, is_top_video, drop_t)) = drop_media_new_track {
            let track_idx = if is_top_video {
                self.timeline.add_track()
            } else {
                self.timeline.add_audio_track()
            };
            drop_media_request = Some((media_idx, track_idx, drop_t));
        }
        if let Some((clip_id, is_top_video, new_start)) = move_clip_new_track {
            let track_idx = if is_top_video {
                self.timeline.add_track()
            } else {
                self.timeline.add_audio_track()
            };
            self.timeline.move_clip(clip_id, track_idx, new_start);
            self.set_single_selected_clip(Some(clip_id));
            if is_top_video {
                self.rendered = None;
            }
        }
        if let Some((media_idx, track_idx, drop_t)) = drop_media_request {
            if let Some(item) = self.media.get(media_idx).cloned() {
                if let Some(cid) = self.timeline.add_clip(
                    track_idx,
                    item.path.clone(),
                    item.seconds,
                    item.frames,
                    item.fps,
                    Some(drop_t),
                ) {
                    if item.kind != MediaKind::Audio {
                        let mode = self.source_cache.get(&path_key(&item.path)).and_then(|src| src.color_mode);
                        self.init_clip_profile(cid, mode);
                    }
                    self.set_single_selected_clip(Some(cid));
                    if item.kind != MediaKind::Audio {
                        self.seek_timeline(drop_t, ui.ctx());
                    }
                }
            }
            self.dragging_media = None;
        }
        if let Some((cid, kf)) = select_keyframe {
            self.set_single_selected_clip(Some(cid));
            self.select_and_seek_keyframe(cid, kf, ui.ctx());
        } else if let Some(cid) = toggle_clip_sel {
            self.toggle_clip_selection(cid);
        } else if let Some((cid, t)) = select_and_seek {
            self.set_single_selected_clip(Some(cid));
            self.seek_timeline(t, ui.ctx());
        } else if let Some(t) = pending_seek {
            let hit_selected = self
                .selected_clip_id
                .and_then(|id| self.timeline.find_clip(id))
                .is_some_and(|(_, _, c)| c.contains_time(t));
            self.seek_timeline(t, ui.ctx());
            if !hit_selected && self.timeline.active_clip_at(t).is_none() {
                self.clear_clip_selection();
            }
        } else if deselect_clip {
            self.clear_clip_selection();
        }
    }
}

fn collapsible_export_section(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    badge: &str,
    default_open: bool,
    body: impl FnOnce(&mut Ui),
) {
    let id = ui.make_persistent_id(id_salt);
    let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        id,
        default_open,
    );
    let is_open = state.is_open();

    Frame::new()
        .fill(SUBTLE)
        .stroke(Stroke::new(1.0_f32, EDGE))
        .corner_radius(7.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            let header_w = ui.available_width().max(120.0);
            let (hdr_rect, hdr_resp) =
                ui.allocate_exact_size(egui::vec2(header_w, 22.0), Sense::click());
            if hdr_resp.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                ui.painter().rect_filled(
                    hdr_rect.expand2(egui::vec2(4.0, 2.0)),
                    5.0,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 10),
                );
            }
            if hdr_resp.clicked() {
                state.toggle(ui);
            }
            let arrow = if is_open { "▾" } else { "▸" };
            let p = ui.painter();
            p.text(
                egui::pos2(hdr_rect.left() + 2.0, hdr_rect.center().y),
                Align2::LEFT_CENTER,
                format!("{arrow}  {title}"),
                FontId::proportional(13.0),
                INK,
            );
            if !badge.is_empty() {
                p.text(
                    egui::pos2(hdr_rect.right() - 2.0, hdr_rect.center().y),
                    Align2::RIGHT_CENTER,
                    badge,
                    FontId::proportional(11.0),
                    if is_open { MUTED } else { SIGNAL },
                );
            }
            state.show_body_unindented(ui, |ui| {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
                body(ui);
            });
        });
}

fn panel_frame() -> Frame {
    Frame::new()
        .fill(PANEL)
        .inner_margin(Margin::symmetric(13, 9))
        .stroke(Stroke::new(1.0_f32, EDGE))
}

/// Locks a resizable panel's inner frame to its assigned rect so wrapped widgets or scrollbars cannot push or shrink it.
fn locked_panel_body(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    let rect = ui.max_rect();
    ui.set_min_size(rect.size().max(Vec2::ZERO));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("locked-panel-body")
            .max_rect(rect)
            .layout(*ui.layout()),
    );
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    child.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    add_contents(&mut child);
}

fn apply_clean_inspector_style(ui: &mut Ui) {
    let style = ui.style_mut();
    style.spacing.button_padding = egui::vec2(9.0, 4.5);
    style.spacing.item_spacing = egui::vec2(7.0, 5.5);
    let v = &mut style.visuals;
    v.widgets.inactive.bg_fill = Color32::from_rgb(24, 27, 33);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(24, 27, 33);
    v.widgets.inactive.bg_stroke =
        Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 18));
    v.widgets.inactive.corner_radius = egui::CornerRadius::same(3);
    v.widgets.hovered.bg_fill = Color32::from_rgb(33, 37, 46);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(33, 37, 46);
    v.widgets.hovered.bg_stroke =
        Stroke::new(0.9_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 40));
    v.widgets.hovered.corner_radius = egui::CornerRadius::same(3);
    v.widgets.active.bg_fill = Color32::from_rgb(39, 44, 54);
    v.widgets.active.bg_stroke = Stroke::new(
        1.0_f32,
        Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 125),
    );
    v.widgets.active.corner_radius = egui::CornerRadius::same(3);
    v.widgets.open.bg_fill = Color32::from_rgb(32, 36, 45);
    v.widgets.open.bg_stroke =
        Stroke::new(0.9_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 48));
    v.widgets.open.corner_radius = egui::CornerRadius::same(3);
    v.selection.bg_fill =
        Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 28);
    v.selection.stroke = Stroke::new(
        0.9_f32,
        Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 120),
    );
}

fn inspector_card(
    ui: &mut Ui,
    title: &str,
    badge: Option<&str>,
    body: impl FnOnce(&mut Ui),
) {
    Frame::new()
        .fill(Color32::from_rgb(18, 20, 25))
        .stroke(Stroke::new(
            0.8_f32,
            Color32::from_rgba_unmultiplied(255, 255, 255, 15),
        ))
        .corner_radius(4.5)
        .inner_margin(Margin::symmetric(11, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(12.0)
                        .strong()
                        .color(Color32::from_rgb(228, 232, 240)),
                );
                if let Some(text) = badge {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 8))
                            .stroke(Stroke::new(
                                0.6_f32,
                                Color32::from_rgba_unmultiplied(255, 255, 255, 16),
                            ))
                            .corner_radius(3.0)
                            .inner_margin(Margin::symmetric(6, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(text)
                                        .size(10.0)
                                        .monospace()
                                        .color(Color32::from_rgb(196, 202, 214)),
                                );
                            });
                    });
                }
            });
            ui.add_space(6.0);
            body(ui);
        });
}

fn clean_segmented_row(
    ui: &mut Ui,
    labels: &[&str],
    active_index: usize,
    primary: bool,
) -> Option<usize> {
    if labels.is_empty() {
        return None;
    }
    let mut clicked_idx = None;
    let n = labels.len();
    let total_w = ui.available_width().max(60.0);
    let item_h = if primary { 27.0_f32 } else { 24.0_f32 };
    let radius = 4.5_f32;

    let (bar_rect, _) = ui.allocate_exact_size(egui::vec2(total_w, item_h), Sense::hover());
    let p = ui.painter();
    p.rect_filled(bar_rect, radius, Color32::from_rgb(16, 17, 20));

    let seg_w = bar_rect.width() / n as f32;
    let font_size = if primary { 11.5 } else { 11.0 };
    for (idx, &label) in labels.iter().enumerate() {
        let x0 = bar_rect.left() + idx as f32 * seg_w;
        let x1 = if idx + 1 == n {
            bar_rect.right()
        } else {
            x0 + seg_w
        };
        let seg_rect = Rect::from_min_max(
            egui::pos2(x0, bar_rect.top()),
            egui::pos2(x1, bar_rect.bottom()),
        );
        let resp = ui.interact(
            seg_rect,
            ui.id().with(("seg-tab", n, idx, label)),
            Sense::click(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let active = idx == active_index;
        if active {
            p.rect_filled(seg_rect, radius, Color32::from_rgb(52, 54, 60));
        } else if resp.hovered() {
            p.rect_filled(
                seg_rect,
                radius,
                Color32::from_rgba_unmultiplied(255, 255, 255, 9),
            );
        }
        p.text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(font_size),
            if active {
                Color32::from_rgb(242, 244, 248)
            } else if resp.hovered() {
                Color32::from_rgb(208, 213, 222)
            } else {
                Color32::from_rgb(156, 162, 174)
            },
        );
        if resp.clicked() {
            clicked_idx = Some(idx);
        }
    }
    clicked_idx
}

fn clean_toggle(ui: &mut Ui, checked: &mut bool, label: &str, tooltip: &str) -> bool {
    let mut changed = false;
    let avail_w = ui.available_width().max(80.0);
    let (row_rect, resp) = ui.allocate_exact_size(egui::vec2(avail_w, 22.0), Sense::click());
    let resp = resp.on_hover_text(tooltip);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if resp.clicked() {
        *checked = !*checked;
        changed = true;
    }
    let p = ui.painter();
    p.text(
        egui::pos2(row_rect.left(), row_rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(11.5),
        if resp.hovered() { INK } else { Color32::from_rgb(196, 202, 214) },
    );
    let sw_w = 30.0_f32;
    let sw_h = 16.0_f32;
    let sw_rect = Rect::from_min_size(
        egui::pos2(row_rect.right() - sw_w, row_rect.center().y - sw_h * 0.5),
        egui::vec2(sw_w, sw_h),
    );
    let track_fill = if *checked {
        Color32::from_rgb(194, 146, 48)
    } else if resp.hovered() {
        Color32::from_rgb(42, 46, 56)
    } else {
        Color32::from_rgb(31, 35, 43)
    };
    if *checked {
        amber_glow_rect(p, sw_rect, sw_h * 0.5, if resp.hovered() { 1.3 } else { 0.9 });
    }
    p.rect_filled(sw_rect, sw_h * 0.5, track_fill);
    p.rect_stroke(
        sw_rect,
        sw_h * 0.5,
        Stroke::new(
            0.7_f32,
            Color32::from_rgba_unmultiplied(255, 255, 255, if *checked { 36 } else { 20 }),
        ),
        StrokeKind::Inside,
    );
    let knob_r = 5.6_f32;
    let knob_x = if *checked {
        sw_rect.right() - sw_h * 0.5
    } else {
        sw_rect.left() + sw_h * 0.5
    };
    p.circle_filled(
        egui::pos2(knob_x, sw_rect.center().y),
        knob_r,
        if *checked {
            Color32::from_rgb(248, 250, 253)
        } else {
            Color32::from_rgb(168, 174, 188)
        },
    );
    changed
}

fn clean_action_button(ui: &mut Ui, enabled: bool, label: &str, full_width: bool) -> egui::Response {
    let min_size = if full_width {
        egui::vec2(ui.available_width(), 26.0)
    } else {
        egui::vec2(0.0, 24.0)
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(11.5)).min_size(min_size),
    )
}

fn amber_glow_circle(painter: &egui::Painter, center: egui::Pos2, radius: f32, intensity: f32) {
    for (extra_r, base_a) in [(5.5_f32, 1.5_f32), (3.6, 3.0), (1.8, 5.0)] {
        let a = (base_a * intensity).round().clamp(0.0, 255.0) as u8;
        if a > 0 {
            painter.circle_filled(
                center,
                radius + extra_r,
                Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), a),
            );
        }
    }
}

fn amber_glow_rect(painter: &egui::Painter, rect: Rect, radius: f32, intensity: f32) {
    for (spread, base_a) in [(5.5_f32, 1.5_f32), (3.5, 3.0), (1.7, 5.0)] {
        let a = (base_a * intensity).round().clamp(0.0, 255.0) as u8;
        if a > 0 {
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(
                    spread,
                    Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), a),
                ),
                StrokeKind::Outside,
            );
        }
    }
}

fn amber_glow_line(painter: &egui::Painter, a: egui::Pos2, b: egui::Pos2, intensity: f32) {
    for (width, base_a) in [(6.5_f32, 1.5_f32), (3.6, 3.2)] {
        let alpha = (base_a * intensity).round().clamp(0.0, 255.0) as u8;
        if alpha > 0 {
            painter.line_segment(
                [a, b],
                Stroke::new(
                    width,
                    Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), alpha),
                ),
            );
        }
    }
}

fn sample_gradient(stops: &[(f32, Color32)], t: f32) -> Color32 {
    if stops.is_empty() {
        return Color32::WHITE;
    }
    if stops.len() == 1 || t <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let (t0, c0) = w[0];
        let (t1, c1) = w[1];
        if t <= t1 {
            let f = ((t - t0) / (t1 - t0).max(1e-5)).clamp(0.0, 1.0);
            return Color32::from_rgb(
                (f32::from(c0.r()) + (f32::from(c1.r()) - f32::from(c0.r())) * f).round() as u8,
                (f32::from(c0.g()) + (f32::from(c1.g()) - f32::from(c0.g())) * f).round() as u8,
                (f32::from(c0.b()) + (f32::from(c1.b()) - f32::from(c0.b())) * f).round() as u8,
            );
        }
    }
    stops[stops.len() - 1].1
}

/// Color-gradient horizontal slider with vertical rounded pill handle, dark numeric box, and up/down stepper.
#[allow(clippy::too_many_arguments)]
fn color_gradient_slider(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    label: &str,
    value: &mut i32,
    range: std::ops::RangeInclusive<i32>,
    stops: &[(f32, Color32)],
    tooltip: &str,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1) as f32;
    let mut v = (*value).clamp(min, max);
    let mut changed = false;

    ui.label(
        RichText::new(label)
            .size(11.5)
            .color(Color32::from_rgb(206, 212, 222)),
    );

    let avail_w = ui.available_width().max(130.0);
    let num_w = 40.0_f32;
    let step_w = 18.0_f32;
    let gap = 6.0_f32;
    let track_box_w = (avail_w - num_w - step_w - gap * 2.0).max(60.0);
    let row_h = 22.0_f32;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let (track_rect, track_resp) =
            ui.allocate_exact_size(egui::vec2(track_box_w, row_h), Sense::click_and_drag());
        let track_resp = track_resp.on_hover_text(tooltip);
        if track_resp.hovered() || track_resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }

        let pad = 4.0_f32;
        let x0 = track_rect.left() + pad;
        let x1 = (track_rect.right() - pad).max(x0 + 1.0);
        let cy = track_rect.center().y;

        if track_resp.double_clicked() {
            v = 0.clamp(min, max);
            changed = true;
        } else if track_resp.dragged() || track_resp.clicked() {
            if let Some(pos) = track_resp.interact_pointer_pos() {
                let frac = ((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0);
                v = (min as f32 + frac * span).round() as i32;
                v = v.clamp(min, max);
                changed = true;
            }
        }

        let p = ui.painter();
        let segs = 28_usize;
        let bar_h = 2.6_f32;
        let y0 = cy - bar_h * 0.5;
        let y1 = cy + bar_h * 0.5;
        let step_x = (x1 - x0) / segs as f32;
        for i in 0..segs {
            let t = (i as f32 + 0.5) / segs as f32;
            let col = sample_gradient(stops, t);
            let sx0 = x0 + i as f32 * step_x;
            let sx1 = (sx0 + step_x + 0.6).min(x1);
            p.rect_filled(
                Rect::from_min_max(egui::pos2(sx0, y0), egui::pos2(sx1, y1)),
                if i == 0 || i + 1 == segs { 1.3 } else { 0.0 },
                col,
            );
        }

        let frac = ((v - min) as f32 / span).clamp(0.0, 1.0);
        let hx = egui::lerp(x0..=x1, frac);
        let active = track_resp.hovered() || track_resp.dragged();
        let pill_w = if active { 6.0_f32 } else { 5.4_f32 };
        let pill_h = if active { 14.0_f32 } else { 12.6_f32 };
        let pill_rect = Rect::from_center_size(egui::pos2(hx, cy), egui::vec2(pill_w, pill_h));
        if active {
            amber_glow_rect(p, pill_rect, 2.0, 1.35);
        }
        p.rect_filled(pill_rect, 2.0, Color32::from_rgb(245, 247, 252));
        p.rect_stroke(
            pill_rect,
            2.0,
            Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(12, 14, 18, 175)),
            StrokeKind::Outside,
        );

        // Dark rounded numeric input box
        let mut dv_val = v;
        let dv_resp = ui
            .push_id(id_salt, |ui| {
                ui.add_sized(
                    egui::vec2(num_w, 21.0),
                    egui::DragValue::new(&mut dv_val)
                        .range(range.clone())
                        .speed(0.6),
                )
            })
            .inner;
        if dv_resp.changed() && (dv_resp.dragged() || dv_resp.has_focus() || dv_resp.lost_focus()) {
            v = dv_val.clamp(min, max);
            changed = true;
        }

        // Compact vertical up/down chevron stepper matching reference UI
        let (st_rect, st_resp) =
            ui.allocate_exact_size(egui::vec2(step_w, 21.0), Sense::click());
        if st_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let sp = ui.painter();
        sp.rect_filled(
            st_rect,
            3.0,
            if st_resp.hovered() {
                Color32::from_rgb(42, 46, 56)
            } else {
                Color32::from_rgb(28, 31, 38)
            },
        );
        sp.rect_stroke(
            st_rect,
            3.0,
            Stroke::new(0.7_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 18)),
            StrokeKind::Inside,
        );
        let cx = st_rect.center().x;
        let top_y = st_rect.center().y - 3.6;
        let bot_y = st_rect.center().y + 3.6;
        let chev = Stroke::new(1.3_f32, Color32::from_rgb(206, 212, 224));
        sp.add(Shape::line(
            vec![
                egui::pos2(cx - 3.0, top_y + 1.5),
                egui::pos2(cx, top_y - 1.5),
                egui::pos2(cx + 3.0, top_y + 1.5),
            ],
            chev,
        ));
        sp.add(Shape::line(
            vec![
                egui::pos2(cx - 3.0, bot_y - 1.5),
                egui::pos2(cx, bot_y + 1.5),
                egui::pos2(cx + 3.0, bot_y - 1.5),
            ],
            chev,
        ));
        if st_resp.clicked() {
            if let Some(pos) = st_resp.interact_pointer_pos() {
                if pos.y < st_rect.center().y {
                    v = (v + 1).clamp(min, max);
                } else {
                    v = (v - 1).clamp(min, max);
                }
                changed = true;
            }
        }
    });

    if changed {
        *value = v;
    }
    changed
}

fn hsl_swatch_row(
    ui: &mut Ui,
    selected_band: &mut usize,
    bands: &[crate::timeline::HslBand; 8],
) {
    const NAMES: [&str; 8] = [
        "Rojo", "Naranja", "Amarillo", "Verde", "Cian", "Azul", "Púrpura", "Magenta",
    ];
    let avail_w = ui.available_width().max(180.0);
    let slot_w = avail_w / 8.0;
    let (row_rect, _) = ui.allocate_exact_size(egui::vec2(avail_w, 28.0), Sense::hover());
    for (i, &hue) in crate::backend::HSL_BAND_CENTERS.iter().enumerate() {
        let cx = row_rect.left() + (i as f32 + 0.5) * slot_w;
        let cy = row_rect.top() + 11.5;
        let hit = Rect::from_center_size(egui::pos2(cx, cy), egui::vec2(slot_w.min(28.0), 26.0));
        let resp = ui
            .interact(hit, egui::Id::new(("hsl-swatch", i)), Sense::click())
            .on_hover_text(NAMES[i]);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if resp.clicked() {
            *selected_band = i;
        }
        let active = *selected_band == i;
        let modified = !bands[i].is_identity();
        let [r, g, b] = crate::backend::hsv_to_rgb(hue, 0.90, 0.96);
        let col = Color32::from_rgb(
            (r * 255.0).round() as u8,
            (g * 255.0).round() as u8,
            (b * 255.0).round() as u8,
        );
        let p = ui.painter();
        let rad = if active { 8.2 } else if resp.hovered() { 7.6 } else { 6.8 };
        if active {
            p.circle_stroke(
                egui::pos2(cx, cy),
                rad + 2.4,
                Stroke::new(1.5_f32, Color32::from_rgb(242, 245, 250)),
            );
        }
        p.circle_filled(egui::pos2(cx, cy), rad, col);
        if modified {
            p.circle_filled(egui::pos2(cx, row_rect.bottom() - 2.5), 2.1, SIGNAL);
        }
    }
}

fn tone_curve_editor(ui: &mut Ui, curves: &mut crate::timeline::ColorCurves, channel: usize) -> bool {
    let mut changed = false;
    let side = ui.available_width().clamp(160.0, 236.0);
    let pad_l = ((ui.available_width() - side) * 0.5).max(0.0);
    ui.horizontal(|ui| {
        if pad_l > 0.5 {
            ui.add_space(pad_l);
        }
        let (rect, resp) =
            ui.allocate_exact_size(egui::vec2(side, side), Sense::click_and_drag());
        let p = ui.painter();
        p.rect_filled(rect, 4.5, Color32::from_rgb(13, 15, 19));
        p.rect_stroke(
            rect,
            4.5,
            Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 22)),
            StrokeKind::Inside,
        );

        let inner = rect.shrink(10.0);
        let grid_col = Color32::from_rgba_unmultiplied(255, 255, 255, 14);
        for step in 1..4 {
            let f = step as f32 * 0.25;
            let gx = egui::lerp(inner.left()..=inner.right(), f);
            let gy = egui::lerp(inner.bottom()..=inner.top(), f);
            p.line_segment(
                [egui::pos2(gx, inner.top()), egui::pos2(gx, inner.bottom())],
                Stroke::new(0.7_f32, grid_col),
            );
            p.line_segment(
                [egui::pos2(inner.left(), gy), egui::pos2(inner.right(), gy)],
                Stroke::new(0.7_f32, grid_col),
            );
        }
        // Diagonal identity reference line
        p.line_segment(
            [inner.left_bottom(), inner.right_top()],
            Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
        );

        let to_screen = |pt: [f32; 2]| -> egui::Pos2 {
            egui::pos2(
                egui::lerp(inner.left()..=inner.right(), pt[0].clamp(0.0, 1.0)),
                egui::lerp(inner.bottom()..=inner.top(), pt[1].clamp(0.0, 1.0)),
            )
        };
        let from_screen = |pos: egui::Pos2| -> [f32; 2] {
            let x = ((pos.x - inner.left()) / inner.width().max(1.0)).clamp(0.0, 1.0);
            let y = ((inner.bottom() - pos.y) / inner.height().max(1.0)).clamp(0.0, 1.0);
            [x, y]
        };

        let ch_colors = [
            Color32::from_rgb(236, 240, 248),
            Color32::from_rgb(245, 92, 86),
            Color32::from_rgb(78, 214, 118),
            Color32::from_rgb(86, 158, 255),
        ];

        // Ghost preview of inactive modified channels
        for (ci, &col) in ch_colors.iter().enumerate() {
            if ci == channel {
                continue;
            }
            let pts_ch = curves.channel(ci);
            if crate::timeline::ColorCurves::channel_is_identity(pts_ch) {
                continue;
            }
            let lut = crate::timeline::ColorCurves::build_lut(pts_ch);
            let line: Vec<egui::Pos2> = (0..=64)
                .map(|i| {
                    let idx = (i * 255) / 64;
                    to_screen([idx as f32 / 255.0, lut[idx]])
                })
                .collect();
            p.add(Shape::line(
                line,
                Stroke::new(
                    1.1_f32,
                    Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 65),
                ),
            ));
        }

        // Interaction on active channel
        let drag_id = egui::Id::new(("curve-drag-idx", channel));
        let mut active_drag: Option<usize> =
            ui.ctx().data(|d| d.get_temp::<usize>(drag_id));

        let pts = curves.channel_mut(channel);
        if pts.len() < 2 {
            *pts = crate::timeline::ColorCurves::identity_points();
        }

        if let Some(pos) = resp.interact_pointer_pos() {
            let find_near = |pts: &[[f32; 2]], radius: f32| -> Option<usize> {
                pts.iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        to_screen(**a)
                            .distance(pos)
                            .total_cmp(&to_screen(**b).distance(pos))
                    })
                    .and_then(|(idx, pt)| (to_screen(*pt).distance(pos) <= radius).then_some(idx))
            };

            if resp.secondary_clicked() || resp.double_clicked() {
                if let Some(idx) = find_near(pts, 12.0) {
                    if idx > 0 && idx + 1 < pts.len() {
                        pts.remove(idx);
                        active_drag = None;
                        changed = true;
                    }
                }
            } else if resp.drag_started() || resp.clicked() {
                if let Some(idx) = find_near(pts, 11.0) {
                    active_drag = Some(idx);
                } else if pts.len() < 12 {
                    let np = from_screen(pos);
                    let ins = pts
                        .iter()
                        .position(|pt| pt[0] > np[0])
                        .unwrap_or(pts.len().saturating_sub(1))
                        .clamp(1, pts.len().saturating_sub(1));
                    let left_x = pts[ins - 1][0] + 0.025;
                    let right_x = pts[ins][0] - 0.025;
                    if left_x < right_x {
                        pts.insert(ins, [np[0].clamp(left_x, right_x), np[1]]);
                        active_drag = Some(ins);
                        changed = true;
                    }
                }
            }

            if resp.dragged() {
                if let Some(idx) = active_drag.filter(|&i| i < pts.len()) {
                    let np = from_screen(pos);
                    if idx == 0 {
                        pts[0] = [0.0, np[1]];
                    } else if idx + 1 == pts.len() {
                        pts[idx] = [1.0, np[1]];
                    } else {
                        let min_x = pts[idx - 1][0] + 0.02;
                        let max_x = pts[idx + 1][0] - 0.02;
                        pts[idx] = [np[0].clamp(min_x, max_x), np[1]];
                    }
                    changed = true;
                }
            }
        }
        if !resp.dragged() && ui.ctx().input(|i| !i.pointer.primary_down()) {
            active_drag = None;
        }
        ui.ctx().data_mut(|d| {
            if let Some(idx) = active_drag {
                d.insert_temp(drag_id, idx);
            } else {
                d.remove_temp::<usize>(drag_id);
            }
        });
        if resp.hovered() || active_drag.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }

        // Draw active curve
        let active_col = ch_colors[channel.min(3)];
        let lut = crate::timeline::ColorCurves::build_lut(pts);
        let curve_pts: Vec<egui::Pos2> = (0..=80)
            .map(|i| {
                let idx = (i * 255) / 80;
                to_screen([idx as f32 / 255.0, lut[idx]])
            })
            .collect();
        p.add(Shape::line(curve_pts, Stroke::new(1.8_f32, active_col)));

        // Draw control points
        for (idx, &pt) in pts.iter().enumerate() {
            let sp = to_screen(pt);
            let is_active = active_drag == Some(idx);
            let r = if is_active { 5.2 } else { 4.2 };
            if is_active {
                amber_glow_circle(p, sp, r, 1.3);
            }
            p.circle_filled(sp, r, Color32::from_rgb(16, 18, 22));
            p.circle_stroke(sp, r, Stroke::new(1.6_f32, active_col));
            p.circle_filled(sp, 1.8, Color32::from_rgb(245, 247, 252));
        }
    });
    changed
}

fn chromatic_color_wheel(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    wheel: &mut crate::timeline::ColorWheel,
) -> bool {
    let mut changed = false;
    let diam = ui.available_width().clamp(140.0, 172.0);
    let pad_l = ((ui.available_width() - diam) * 0.5).max(0.0);
    ui.horizontal(|ui| {
        if pad_l > 0.5 {
            ui.add_space(pad_l);
        }
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(diam, diam), Sense::click_and_drag());
        let resp = resp.on_hover_text("Arrastra para teñir esta zona tonal · Doble clic para centrar");
        let center = rect.center();
        let radius = diam * 0.5 - 6.0;

        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        if resp.double_clicked() {
            wheel.x = 0.0;
            wheel.y = 0.0;
            changed = true;
        } else if resp.dragged() || resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let mut dx = (pos.x - center.x) / radius.max(1.0);
                let mut dy = (pos.y - center.y) / radius.max(1.0);
                let len = (dx * dx + dy * dy).sqrt();
                if len > 1.0 {
                    dx /= len;
                    dy /= len;
                }
                wheel.x = dx;
                wheel.y = dy;
                changed = true;
            }
        }

        let _ = id_salt;
        let p = ui.painter();
        // Smooth radial-angular color wheel mesh
        let rings = 10_usize;
        let sectors = 48_usize;
        let mut mesh = egui::Mesh::default();
        let center_idx = 0_u32;
        mesh.colored_vertex(center, Color32::from_rgb(136, 138, 144));
        for ring in 1..=rings {
            let s = ring as f32 / rings as f32;
            let rr = radius * s;
            for sec in 0..sectors {
                let a = sec as f32 * std::f32::consts::TAU / sectors as f32;
                let px = center.x + a.cos() * rr;
                let py = center.y - a.sin() * rr;
                let hue = a.to_degrees().rem_euclid(360.0);
                let [r, g, b] = crate::backend::hsv_to_rgb(hue, s.powf(0.85), 0.92);
                let col = Color32::from_rgb(
                    (r * 255.0).round() as u8,
                    (g * 255.0).round() as u8,
                    (b * 255.0).round() as u8,
                );
                mesh.colored_vertex(egui::pos2(px, py), col);
            }
        }
        let ring_start = |r: usize| -> u32 { 1 + ((r - 1) * sectors) as u32 };
        for sec in 0..sectors {
            let next = (sec + 1) % sectors;
            let r1 = ring_start(1);
            mesh.add_triangle(center_idx, r1 + sec as u32, r1 + next as u32);
        }
        for ring in 1..rings {
            let i0 = ring_start(ring);
            let i1 = ring_start(ring + 1);
            for sec in 0..sectors {
                let next = (sec + 1) % sectors;
                let a = i0 + sec as u32;
                let b = i0 + next as u32;
                let c = i1 + sec as u32;
                let d = i1 + next as u32;
                mesh.add_triangle(a, c, d);
                mesh.add_triangle(a, d, b);
            }
        }
        p.add(Shape::mesh(mesh));

        // Outer bezel + subtle center crosshair
        p.circle_stroke(
            center,
            radius,
            Stroke::new(1.2_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 36)),
        );
        let cross_col = Color32::from_rgba_unmultiplied(18, 20, 26, 120);
        p.line_segment(
            [center - egui::vec2(6.0, 0.0), center + egui::vec2(6.0, 0.0)],
            Stroke::new(1.0_f32, cross_col),
        );
        p.line_segment(
            [center - egui::vec2(0.0, 6.0), center + egui::vec2(0.0, 6.0)],
            Stroke::new(1.0_f32, cross_col),
        );

        let puck = egui::pos2(center.x + wheel.x * radius, center.y + wheel.y * radius);
        if puck.distance(center) > 2.0 {
            p.line_segment(
                [center, puck],
                Stroke::new(1.1_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 130)),
            );
        }
        let active = resp.hovered() || resp.dragged();
        let puck_r = if active { 6.2 } else { 5.4 };
        if active {
            amber_glow_circle(p, puck, puck_r, 1.3);
        }
        p.circle_filled(puck, puck_r, Color32::from_rgb(20, 22, 27));
        p.circle_stroke(
            puck,
            puck_r,
            Stroke::new(1.8_f32, Color32::from_rgb(248, 250, 254)),
        );
        p.circle_filled(puck, 2.2, SIGNAL);
    });
    changed
}

#[allow(clippy::too_many_arguments)]
fn thin_glow_slider(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    decimals: usize,
    step: Option<f32>,
    suffix: &str,
    center_anchor: Option<f32>,
    enabled: bool,
    tooltip: &str,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let span = (max - min).max(1e-6);
    let mut v = (*value).clamp(min, max);
    let mut changed = false;

    let avail_w = ui.available_width().max(110.0);
    let value_w = if suffix.len() > 2 { 64.0_f32 } else { 54.0_f32 };
    let gap = 8.0_f32;
    let track_box_w = (avail_w - value_w - gap).max(48.0);
    let row_h = 22.0_f32;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let (track_rect, track_resp) = ui.allocate_exact_size(
            egui::vec2(track_box_w, row_h),
            if enabled {
                Sense::click_and_drag()
            } else {
                Sense::hover()
            },
        );
        let track_resp = track_resp.on_hover_text(tooltip);
        if enabled && (track_resp.hovered() || track_resp.dragged()) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }

        let pad = 6.0_f32;
        let x0 = track_rect.left() + pad;
        let x1 = (track_rect.right() - pad).max(x0 + 1.0);
        let cy = track_rect.center().y;

        if enabled && (track_resp.dragged() || track_resp.clicked()) {
            if let Some(pos) = track_resp.interact_pointer_pos() {
                let frac = ((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0);
                let mut next = min + frac * span;
                if let Some(s) = step.filter(|s| *s > 0.0) {
                    next = (next / s).round() * s;
                }
                v = next.clamp(min, max);
                changed = true;
            }
        }

        let to_x = |val: f32| -> f32 {
            let f = ((val - min) / span).clamp(0.0, 1.0);
            egui::lerp(x0..=x1, f)
        };
        let hx = to_x(v);
        let active = enabled && (track_resp.hovered() || track_resp.dragged());
        let p = ui.painter();

        // Clean Apple-style thin base hairline (no glow on line)
        let base_rect = Rect::from_min_max(
            egui::pos2(x0, cy - 0.75),
            egui::pos2(x1, cy + 0.75),
        );
        p.rect_filled(
            base_rect,
            0.75,
            Color32::from_rgba_unmultiplied(255, 255, 255, if enabled { 32 } else { 16 }),
        );

        // Subtle zero/center reference tick
        if let Some(anchor_v) = center_anchor {
            if anchor_v > min && anchor_v < max {
                let ax = to_x(anchor_v);
                p.line_segment(
                    [egui::pos2(ax, cy - 3.2), egui::pos2(ax, cy + 3.2)],
                    Stroke::new(
                        1.0_f32,
                        Color32::from_rgba_unmultiplied(255, 255, 255, if enabled { 52 } else { 24 }),
                    ),
                );
            }
        }

        // Crisp clean active hairline (quiet Apple-style silver-gray, no glow)
        let anchor_x = center_anchor.map_or(x0, to_x);
        let fx0 = anchor_x.min(hx);
        let fx1 = anchor_x.max(hx);
        if fx1 > fx0 + 0.5 {
            let line_col = if !enabled {
                Color32::from_rgba_unmultiplied(140, 148, 162, 55)
            } else if active {
                Color32::from_rgb(206, 212, 222)
            } else {
                Color32::from_rgb(154, 162, 176)
            };
            p.rect_filled(
                Rect::from_min_max(egui::pos2(fx0, cy - 0.8), egui::pos2(fx1, cy + 0.8)),
                0.8,
                line_col,
            );
        }

        // Restrained warm amber-orange knob with whisper-subtle diffused ambient glow
        let center = egui::pos2(hx, cy);
        if enabled {
            let r = if active { 4.4_f32 } else { 3.8_f32 };
            let glow_scale = if active { 1.6_f32 } else { 1.0_f32 };
            amber_glow_circle(p, center, r, glow_scale);
            let knob_col = if active {
                SIGNAL
            } else {
                Color32::from_rgb(232, 174, 58)
            };
            p.circle_filled(center, r, knob_col);
        } else {
            p.circle_filled(center, 3.4, Color32::from_rgb(94, 100, 112));
        }

        // Compact editable numeric readout on the right (safe against idle rounding)
        let mut dv_val = v;
        let dv_speed = step.map_or_else(|| (span / 200.0).max(0.01), |s| s * 0.5);
        let dv_resp = ui
            .push_id(id_salt, |ui| {
                ui.add_enabled(
                    enabled,
                    egui::DragValue::new(&mut dv_val)
                        .range(range.clone())
                        .speed(dv_speed)
                        .fixed_decimals(decimals)
                        .suffix(suffix),
                )
            })
            .inner;
        if enabled
            && dv_resp.changed()
            && (dv_resp.dragged() || dv_resp.has_focus() || dv_resp.lost_focus())
        {
            v = dv_val.clamp(min, max);
            changed = true;
        }
    });

    if changed {
        *value = v;
    }
    changed
}

#[allow(clippy::too_many_arguments)]
fn thin_glow_slider_i32(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    value: &mut i32,
    range: std::ops::RangeInclusive<i32>,
    suffix: &str,
    center_anchor: Option<i32>,
    enabled: bool,
    tooltip: &str,
) -> bool {
    let mut fv = *value as f32;
    let changed = thin_glow_slider(
        ui,
        id_salt,
        &mut fv,
        (*range.start() as f32)..=(*range.end() as f32),
        0,
        Some(1.0),
        suffix,
        center_anchor.map(|c| c as f32),
        enabled,
        tooltip,
    );
    if changed {
        *value = (fv.round() as i32).clamp(*range.start(), *range.end());
    }
    changed
}

fn angle(ui: &mut Ui, label: &str, value: &mut f32, range: std::ops::RangeInclusive<f32>) -> bool {
    ui.label(RichText::new(label).size(12.0).color(MUTED));
    let anchor = (*range.start() < 0.0 && *range.end() > 0.0).then_some(0.0);
    let changed = thin_glow_slider(
        ui,
        ("angle", label),
        value,
        range,
        0,
        None,
        "°",
        anchor,
        true,
        label,
    );
    ui.add_space(4.0);
    changed
}

fn property(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.5).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(value)
                        .size(11.5)
                        .monospace()
                        .color(Color32::from_rgb(212, 218, 228)),
                )
                .truncate(),
            );
        });
    });
}

fn ruler_range(painter: &egui::Painter, rect: Rect, start_sec: f64, end_sec: f64) {
    let span = end_sec - start_sec;
    if span <= 0.0 || rect.width() <= 1.0 {
        return;
    }
    let minimum = span * 65.0 / f64::from(rect.width());
    let magnitude = 10.0_f64.powf(minimum.log10().floor());
    let major = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|step| step * magnitude)
        .find(|step| *step >= minimum)
        .unwrap_or(magnitude * 10.0);
    let sub_step = major / 5.0;
    let first_tick = (start_sec / sub_step).ceil() as i64;
    let last_tick = (end_sec / sub_step).floor() as i64;
    let baseline = rect.bottom() - 2.0;
    let min_label_gap = if major < 0.2 { 68.0 } else { 44.0 };
    for tick in first_tick..=last_tick.min(first_tick + 500) {
        let seconds = tick as f64 * sub_step;
        let frac = ((seconds - start_sec) / span) as f32;
        let x = egui::lerp(rect.left()..=rect.right(), frac);
        let long = tick.rem_euclid(5) == 0;
        let extent = if long { 7.0 } else { 3.0 };
        painter.line_segment(
            [egui::pos2(x, baseline), egui::pos2(x, baseline - extent)],
            Stroke::new(1.0_f32, if long { MUTED } else { EDGE }),
        );
        if long && x + min_label_gap <= rect.right() {
            let label_owned;
            let label = if major < 0.2 {
                label_owned = timecode_hundredths(seconds);
                label_owned.as_str()
            } else {
                label_owned = timecode(seconds);
                if major >= 1.0 {
                    &label_owned[..label_owned.len() - 2]
                } else {
                    label_owned.as_str()
                }
            };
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

enum Control {
    Play,
    Pause,
    Start,
    End,
}

fn icon_button(ui: &mut Ui, enabled: bool, label: &str, control: Control) -> egui::Response {
    let is_play_toggle = matches!(control, Control::Play | Control::Pause);
    let size = if is_play_toggle {
        egui::vec2(38.0, 32.0)
    } else {
        egui::vec2(32.0, 30.0)
    };
    let button = if is_play_toggle {
        egui::Button::new("")
            .min_size(size)
            .corner_radius(16.0)
            .fill(if enabled { SIGNAL } else { SUBTLE })
            .stroke(Stroke::NONE)
    } else {
        egui::Button::new("").min_size(size).corner_radius(6.0)
    };
    let response = ui.add_enabled(enabled, button).on_hover_text(label);
    response.widget_info(|| WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let painter = ui.painter();
    if is_play_toggle && enabled {
        amber_glow_rect(
            painter,
            response.rect,
            16.0,
            if response.hovered() { 1.5 } else { 1.0 },
        );
    }
    let p = response.rect.center();
    let color = if is_play_toggle {
        if enabled { VIEWPORT } else { MUTED }
    } else if enabled {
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

/// Expand/collapse corners button to toggle fullscreen cinema preview.
fn fullscreen_preview_button(ui: &mut Ui, active: bool) -> egui::Response {
    let tip = if active {
        "Salir de pantalla completa (Esc o F)"
    } else {
        "Pantalla completa del visor (F)"
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(30.0, 28.0), Sense::click());
    let response = response.on_hover_text(tip);
    response.widget_info(|| WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let hovered = response.hovered();
    let p = ui.painter();
    if active {
        amber_glow_rect(p, rect, 5.0, if hovered { 1.3 } else { 0.85 });
        p.rect_filled(
            rect,
            5.0,
            Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 28),
        );
        p.rect_stroke(
            rect,
            5.0,
            Stroke::new(
                0.9_f32,
                Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 110),
            ),
            StrokeKind::Inside,
        );
    } else if hovered {
        p.rect_filled(
            rect,
            5.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, 16),
        );
    }
    let fg = if active {
        SIGNAL
    } else if hovered {
        Color32::from_rgb(245, 247, 252)
    } else {
        Color32::from_rgb(210, 215, 224)
    };
    let st = Stroke::new(1.55_f32, fg);
    let c = rect.center();
    let dx = 5.4_f32;
    let dy = 4.4_f32;
    let arm = 3.2_f32;
    for (sx, sy) in [(-1.0_f32, -1.0_f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        if active {
            // Inward corner brackets (exit fullscreen)
            let corner = c + egui::vec2(sx * (dx - arm), sy * (dy - arm));
            p.add(Shape::line(
                vec![
                    corner + egui::vec2(sx * arm, 0.0),
                    corner,
                    corner + egui::vec2(0.0, sy * arm),
                ],
                st,
            ));
        } else {
            // Outward corner brackets (enter fullscreen)
            let corner = c + egui::vec2(sx * dx, sy * dy);
            p.add(Shape::line(
                vec![
                    corner + egui::vec2(-sx * arm, 0.0),
                    corner,
                    corner + egui::vec2(0.0, -sy * arm),
                ],
                st,
            ));
        }
    }
    response
}

/// Diamond-shaped button to add or toggle a camera keyframe at the current playhead.
fn diamond_keyframe_button(ui: &mut Ui, enabled: bool, active: bool, tooltip: &str) -> egui::Response {
    let size = egui::vec2(30.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let response = response.on_hover_text(tooltip);
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let p = rect.center();
    let hovered = enabled && response.hovered();
    let r = if hovered { 10.5 } else { 9.5 };
    let outer = vec![
        p + egui::vec2(0.0, -r),
        p + egui::vec2(r, 0.0),
        p + egui::vec2(0.0, r),
        p + egui::vec2(-r, 0.0),
    ];
    let fill = if !enabled {
        SUBTLE.gamma_multiply(0.5)
    } else if active {
        KF_ACTIVE
    } else if hovered {
        ACCENT_BLUE.gamma_multiply(0.32)
    } else {
        SUBTLE
    };
    let stroke = if !enabled {
        Stroke::new(1.2_f32, EDGE)
    } else if active {
        Stroke::new(1.6_f32, INK)
    } else if hovered {
        Stroke::new(1.6_f32, ACCENT_BLUE)
    } else {
        Stroke::new(1.6_f32, INK)
    };
    let painter = ui.painter();
    painter.add(Shape::convex_polygon(outer, fill, stroke));
    if !active {
        let arm = 3.2;
        let plus_color = if enabled { INK } else { MUTED.gamma_multiply(0.55) };
        painter.line_segment([p - egui::vec2(arm, 0.0), p + egui::vec2(arm, 0.0)], Stroke::new(1.5_f32, plus_color));
        painter.line_segment([p - egui::vec2(0.0, arm), p + egui::vec2(0.0, arm)], Stroke::new(1.5_f32, plus_color));
    }
    response
}

#[derive(Clone, Copy)]
enum TimelineToolIcon {
    Undo,
    Redo,
    Split,
    TrimLeft,
    TrimRight,
    Delete,
    AddTrack,
    Snap(bool),
    ZoomOut,
    ZoomIn,
}

fn timeline_tool_button(
    ui: &mut Ui,
    enabled: bool,
    tooltip: &str,
    icon: TimelineToolIcon,
) -> egui::Response {
    let compact = matches!(icon, TimelineToolIcon::ZoomOut | TimelineToolIcon::ZoomIn);
    let size = if compact {
        egui::vec2(24.0, 24.0)
    } else {
        egui::vec2(30.0, 26.0)
    };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let response = response.on_hover_text(tooltip);
    response.widget_info(|| WidgetInfo::labeled(egui::WidgetType::Button, enabled, tooltip));
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let painter = ui.painter();
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let snap_on = matches!(icon, TimelineToolIcon::Snap(true));
    if snap_on {
        amber_glow_rect(painter, rect, 6.0, if hovered { 1.2 } else { 0.8 });
        painter.rect_filled(
            rect,
            6.0,
            Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 26),
        );
        painter.rect_stroke(
            rect,
            6.0,
            Stroke::new(
                0.8_f32,
                Color32::from_rgba_unmultiplied(SIGNAL.r(), SIGNAL.g(), SIGNAL.b(), 95),
            ),
            StrokeKind::Inside,
        );
    } else if pressed {
        painter.rect_filled(rect, 6.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28));
    } else if hovered {
        painter.rect_filled(rect, 6.0, Color32::from_rgba_unmultiplied(255, 255, 255, 16));
    } else if matches!(icon, TimelineToolIcon::Undo | TimelineToolIcon::Redo) && !enabled {
        painter.rect_filled(rect, 6.0, Color32::from_rgba_unmultiplied(255, 255, 255, 4));
    }

    let fg = if !enabled {
        Color32::from_rgb(84, 89, 100)
    } else if snap_on {
        SIGNAL
    } else if hovered || pressed {
        Color32::from_rgb(245, 247, 252)
    } else {
        Color32::from_rgb(214, 219, 228)
    };
    let muted_fg = if !enabled {
        Color32::from_rgb(64, 68, 78)
    } else if hovered || pressed {
        Color32::from_rgb(138, 144, 156)
    } else {
        Color32::from_rgb(108, 114, 126)
    };
    let p = rect.center();
    let stroke = Stroke::new(1.65_f32, fg);
    let muted_stroke = Stroke::new(1.65_f32, muted_fg);

    let draw_uturn = |dir: f32| {
        // dir = -1.0 -> Undo (arrow pointing left), dir = +1.0 -> Redo (arrow pointing right)
        let pt = |x: f32, y: f32| p + egui::vec2(x * dir, y);
        let mut loop_pts = Vec::with_capacity(16);
        loop_pts.push(pt(3.6, 5.0));
        loop_pts.push(pt(-1.8, 5.0));
        let cx = -1.8_f32;
        let cy = 1.5_f32;
        let r = 3.5_f32;
        for i in 1..=12 {
            let a = std::f32::consts::FRAC_PI_2 + std::f32::consts::PI * (i as f32 / 12.0);
            loop_pts.push(pt(cx + r * a.cos(), cy + r * a.sin()));
        }
        loop_pts.push(pt(5.1, -2.0));
        painter.add(Shape::line(loop_pts, stroke));
        painter.add(Shape::line(
            vec![pt(2.0, -5.1), pt(5.1, -2.0), pt(2.0, 1.1)],
            stroke,
        ));
    };

    let draw_bracket = |side: f32, dashed: bool, st: Stroke| {
        // side = -1.0 -> left ']', side = +1.0 -> right '['
        let sx = 1.9 * side;
        let ox = 5.6 * side;
        let h = 5.2_f32;
        let cr = 0.85_f32;
        let ix = sx + cr * side;
        if dashed {
            painter.add(Shape::line(
                vec![
                    p + egui::vec2(ox, -h),
                    p + egui::vec2(ix, -h),
                    p + egui::vec2(sx, -h + cr),
                    p + egui::vec2(sx, -2.7),
                ],
                st,
            ));
            painter.line_segment(
                [p + egui::vec2(sx, -1.05), p + egui::vec2(sx, 1.05)],
                st,
            );
            painter.add(Shape::line(
                vec![
                    p + egui::vec2(sx, 2.7),
                    p + egui::vec2(sx, h - cr),
                    p + egui::vec2(ix, h),
                    p + egui::vec2(ox, h),
                ],
                st,
            ));
        } else {
            painter.add(Shape::line(
                vec![
                    p + egui::vec2(ox, -h),
                    p + egui::vec2(ix, -h),
                    p + egui::vec2(sx, -h + cr),
                    p + egui::vec2(sx, h - cr),
                    p + egui::vec2(ix, h),
                    p + egui::vec2(ox, h),
                ],
                st,
            ));
        }
    };

    match icon {
        TimelineToolIcon::Undo => draw_uturn(-1.0),
        TimelineToolIcon::Redo => draw_uturn(1.0),
        TimelineToolIcon::Split => {
            draw_bracket(-1.0, false, stroke);
            draw_bracket(1.0, false, stroke);
        }
        TimelineToolIcon::TrimLeft => {
            draw_bracket(-1.0, true, muted_stroke);
            draw_bracket(1.0, false, stroke);
        }
        TimelineToolIcon::TrimRight => {
            draw_bracket(-1.0, false, stroke);
            draw_bracket(1.0, true, muted_stroke);
        }
        TimelineToolIcon::Delete => {
            // Top handle bar
            painter.line_segment(
                [p + egui::vec2(-2.0, -5.6), p + egui::vec2(2.0, -5.6)],
                stroke,
            );
            // Horizontal lid bar
            painter.line_segment(
                [p + egui::vec2(-5.8, -3.2), p + egui::vec2(5.8, -3.2)],
                stroke,
            );
            // Clean rounded trapezoid bin body
            painter.add(Shape::line(
                vec![
                    p + egui::vec2(-4.2, -3.2),
                    p + egui::vec2(-3.8, 4.2),
                    p + egui::vec2(-3.4, 5.1),
                    p + egui::vec2(-2.5, 5.5),
                    p + egui::vec2(2.5, 5.5),
                    p + egui::vec2(3.4, 5.1),
                    p + egui::vec2(3.8, 4.2),
                    p + egui::vec2(4.2, -3.2),
                ],
                stroke,
            ));
        }
        TimelineToolIcon::AddTrack => {
            let thin = Stroke::new(1.4_f32, fg);
            let top_track = Rect::from_min_max(
                p + egui::vec2(-5.8, -4.6),
                p + egui::vec2(0.4, -1.2),
            );
            let bot_track = Rect::from_min_max(
                p + egui::vec2(-5.8, 1.0),
                p + egui::vec2(5.8, 4.4),
            );
            painter.rect_stroke(top_track, 1.5, thin, StrokeKind::Middle);
            painter.rect_stroke(bot_track, 1.5, thin, StrokeKind::Middle);
            let plus = p + egui::vec2(4.2, -2.9);
            painter.line_segment(
                [plus - egui::vec2(2.2, 0.0), plus + egui::vec2(2.2, 0.0)],
                thin,
            );
            painter.line_segment(
                [plus - egui::vec2(0.0, 2.2), plus + egui::vec2(0.0, 2.2)],
                thin,
            );
        }
        TimelineToolIcon::Snap(_) => {
            // Crisp U-shaped magnet icon with pole tips
            let r = 4.2_f32;
            let cy = 0.8_f32;
            let mut u_pts = Vec::with_capacity(18);
            u_pts.push(p + egui::vec2(-r, -5.0));
            u_pts.push(p + egui::vec2(-r, cy));
            for i in 1..=12 {
                let a = std::f32::consts::PI - std::f32::consts::PI * (i as f32 / 12.0);
                u_pts.push(p + egui::vec2(r * a.cos(), cy + r * a.sin()));
            }
            u_pts.push(p + egui::vec2(r, -5.0));
            painter.add(Shape::line(u_pts, stroke));
            let tip_st = Stroke::new(1.4_f32, fg);
            painter.line_segment(
                [p + egui::vec2(-r - 1.2, -2.5), p + egui::vec2(-r + 1.2, -2.5)],
                tip_st,
            );
            painter.line_segment(
                [p + egui::vec2(r - 1.2, -2.5), p + egui::vec2(r + 1.2, -2.5)],
                tip_st,
            );
        }
        TimelineToolIcon::ZoomOut => {
            let zst = Stroke::new(1.5_f32, fg);
            painter.line_segment([p - egui::vec2(4.0, 0.0), p + egui::vec2(4.0, 0.0)], zst);
        }
        TimelineToolIcon::ZoomIn => {
            let zst = Stroke::new(1.5_f32, fg);
            painter.line_segment([p - egui::vec2(4.0, 0.0), p + egui::vec2(4.0, 0.0)], zst);
            painter.line_segment([p - egui::vec2(0.0, 4.0), p + egui::vec2(0.0, 4.0)], zst);
        }
    }

    response
}

fn middle_truncate(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars || max_chars < 6 {
        return text.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let tail = (keep / 2).max(4).min(keep.saturating_sub(2));
    let head = keep.saturating_sub(tail);
    let mut out = String::with_capacity(max_chars + 2);
    for ch in &chars[..head] {
        out.push(*ch);
    }
    out.push_str("...");
    for ch in &chars[chars.len() - tail..] {
        out.push(*ch);
    }
    out
}

fn new_folder_icon_button(ui: &mut Ui) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(26.0, 22.0), Sense::click());
    let resp = resp.on_hover_text("Crear nueva carpeta en Medios");
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let p = ui.painter();
    p.rect_filled(
        rect,
        4.0,
        if resp.hovered() {
            Color32::from_rgb(42, 46, 56)
        } else {
            SUBTLE
        },
    );
    p.rect_stroke(
        rect,
        4.0,
        Stroke::new(
            0.8_f32,
            if resp.hovered() {
                Color32::from_rgba_unmultiplied(255, 255, 255, 48)
            } else {
                EDGE
            },
        ),
        StrokeKind::Inside,
    );
    let c = rect.center();
    let fg = if resp.hovered() { INK } else { Color32::from_rgb(196, 202, 214) };
    let st = Stroke::new(1.3_f32, fg);
    // Crisp folder outline
    p.add(Shape::line(
        vec![
            c + egui::vec2(-6.5, -4.5),
            c + egui::vec2(-2.2, -4.5),
            c + egui::vec2(-0.8, -2.8),
            c + egui::vec2(6.5, -2.8),
            c + egui::vec2(6.5, 4.8),
            c + egui::vec2(-6.5, 4.8),
            c + egui::vec2(-6.5, -4.5),
        ],
        st,
    ));
    // Small '+' inside folder
    let pc = c + egui::vec2(0.0, 1.1);
    p.line_segment([pc - egui::vec2(2.3, 0.0), pc + egui::vec2(2.3, 0.0)], st);
    p.line_segment([pc - egui::vec2(0.0, 2.3), pc + egui::vec2(0.0, 2.3)], st);
    resp
}

fn draw_folder_media_card(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    count: usize,
    hovered: bool,
    drag_over: bool,
) {
    let bg = if drag_over {
        Color32::from_rgb(44, 38, 24)
    } else if hovered {
        Color32::from_rgb(33, 37, 46)
    } else {
        Color32::from_rgb(25, 28, 35)
    };
    painter.rect_filled(rect, radius, bg);

    // Clean vector folder silhouette centered in the card
    let c = rect.center() + egui::vec2(0.0, 1.5);
    let fw = (rect.width() * 0.36).clamp(20.0, 34.0);
    let fh = (rect.height() * 0.44).clamp(14.0, 24.0);
    let x0 = c.x - fw * 0.5;
    let x1 = c.x + fw * 0.5;
    let y0 = c.y - fh * 0.5;
    let y1 = c.y + fh * 0.5;
    let tab_x = x0 + fw * 0.42;
    let tab_y = y0 + fh * 0.22;
    let folder_col = if drag_over {
        SIGNAL
    } else if hovered {
        Color32::from_rgb(232, 178, 66)
    } else {
        Color32::from_rgb(196, 152, 62)
    };
    let tab_rect = Rect::from_min_max(egui::pos2(x0, y0), egui::pos2(tab_x, tab_y + 2.0));
    painter.rect_filled(tab_rect, 2.0, folder_col.gamma_multiply(0.82));
    let body_rect = Rect::from_min_max(egui::pos2(x0, tab_y), egui::pos2(x1, y1));
    painter.rect_filled(body_rect, 2.5, folder_col);

    // Subtle item count badge at top-right
    let badge_txt = if drag_over {
        "Soltar".to_owned()
    } else {
        count.to_string()
    };
    let badge_w = if drag_over { 36.0 } else { 20.0 };
    let badge = Rect::from_min_size(
        rect.right_top() + egui::vec2(-(badge_w + 4.0), 4.0),
        egui::vec2(badge_w, 14.0),
    );
    painter.rect_filled(
        badge,
        3.0,
        if drag_over {
            SIGNAL
        } else {
            Color32::from_rgba_unmultiplied(12, 14, 18, 195)
        },
    );
    painter.text(
        badge.center(),
        Align2::CENTER_CENTER,
        badge_txt,
        FontId::proportional(9.5),
        if drag_over {
            VIEWPORT
        } else {
            Color32::from_rgb(220, 224, 232)
        },
    );

    let border = if drag_over {
        Stroke::new(1.5_f32, SIGNAL)
    } else if hovered {
        Stroke::new(1.1_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 105))
    } else {
        Stroke::new(0.8_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 20))
    };
    painter.rect_stroke(rect, radius, border, StrokeKind::Inside);
    if drag_over {
        amber_glow_rect(painter, rect, radius, 1.35);
    }
}

fn draw_audio_media_card(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    waveform: Option<&crate::waveform::AudioWaveform>,
    path: &std::path::Path,
) {
    painter.rect_filled(rect, radius, Color32::from_rgb(12, 42, 78));
    let inner = rect.shrink2(egui::vec2(3.0, 3.0));
    if inner.width() < 6.0 || inner.height() < 6.0 {
        return;
    }
    let step = 3.0_f32;
    let bar_w = 2.0_f32;
    let bars = ((inner.width() / step).floor() as usize).max(1);
    let base_col = Color32::from_rgb(24, 134, 202);
    let warn_col = Color32::from_rgb(242, 158, 52);
    let peak_col = Color32::from_rgb(232, 86, 56);
    let warn_y = inner.bottom() - inner.height() * 0.82;
    let peak_y = inner.bottom() - inner.height() * 0.92;
    let seed = path_key(path)
        .bytes()
        .fold(0x9e37_79b9_u32, |acc, b| acc.wrapping_mul(31).wrapping_add(u32::from(b)));

    for i in 0..bars {
        let frac0 = i as f32 / bars as f32;
        let frac1 = (i + 1) as f32 / bars as f32;
        let wf_dur = waveform
            .filter(|w| !w.peaks.is_empty() && w.bins_per_sec > 0.0)
            .map(|w| w.peaks.len() as f64 / w.bins_per_sec);
        let amp = if let (Some(wf), Some(dur)) = (waveform, wf_dur) {
            wf.peak_range(f64::from(frac0) * dur, f64::from(frac1) * dur)
                .clamp(0.06, 1.0)
        } else {
            let t = frac0 * std::f32::consts::TAU;
            let h1 = ((t * 2.3 + (seed % 17) as f32).sin() * 0.5 + 0.5) * 0.65;
            let h2 = ((t * 7.1 + (seed % 31) as f32).cos() * 0.5 + 0.5) * 0.35;
            (0.18 + h1 + h2).clamp(0.12, 0.96)
        };
        let x0 = inner.left() + i as f32 * step;
        let x1 = (x0 + bar_w).min(inner.right());
        let top_y = inner.bottom() - amp * inner.height();
        let blue_top = top_y.max(warn_y);
        if inner.bottom() > blue_top {
            painter.rect_filled(
                Rect::from_min_max(egui::pos2(x0, blue_top), egui::pos2(x1, inner.bottom())),
                0.5,
                base_col,
            );
        }
        if top_y < warn_y {
            let orange_top = top_y.max(peak_y);
            painter.rect_filled(
                Rect::from_min_max(egui::pos2(x0, orange_top), egui::pos2(x1, warn_y)),
                0.5,
                warn_col,
            );
        }
        if top_y < peak_y {
            painter.rect_filled(
                Rect::from_min_max(egui::pos2(x0, top_y), egui::pos2(x1, peak_y)),
                0.5,
                peak_col,
            );
        }
    }
}
