//! Dockable Timeline panel (`egui_dock 0.22`) with inverted Z-order layer list (Audit C-04),
//! transport controls, Onion Skin settings, tween bands, audio waveforms, and playhead scrubbing.

use std::collections::HashMap;

use celari_audio::WaveformPeaks;
use celari_model::eval_types::OnionSkinConfig;
use celari_model::ids::AudioAssetId;
use celari_model::project::{BlendMode, Project};
use celari_model::timeline::{KeyframeContent, Layer, LayerKind};
use celari_model::{
    AddLayerCommand, CommandHistory, InsertBlankKeyframeCommand, InsertFrameCommand,
    InsertKeyframeCommand, LayerStateChange, RemoveFrameCommand, RemoveLayerCommand,
    ReorderLayerCommand, SetTweenCommand, TweenConfig, UpdateLayerStateCommand,
};
use egui::epaint::StrokeKind;
use egui::{Color32, CornerRadius, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::theme::ThemeTokens;

const LAYER_HEADER_WIDTH: f32 = 224.0;
const FRAME_CELL_WIDTH: f32 = 14.0;
const LAYER_ROW_HEIGHT: f32 = 26.0;
const RULER_HEIGHT: f32 = 24.0;

/// Events emitted from the Timeline panel to the main app controller.
#[derive(Debug, Clone, Default)]
pub struct TimelineUiActions {
    pub toggle_play: bool,
    pub scrub_to_frame: Option<u32>,
    pub request_import_audio: bool,
}

/// Interactive Timeline UI state.
#[derive(Debug)]
pub struct TimelinePanel {
    pub active_layer_idx: usize,
    pub loop_playback: bool,
    pub min_visible_frames: u32,
}

impl Default for TimelinePanel {
    fn default() -> Self {
        Self::new()
    }
}

impl TimelinePanel {
    pub fn new() -> Self {
        Self {
            active_layer_idx: 0,
            loop_playback: true,
            min_visible_frames: 72,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &mut Project,
        history: &mut CommandHistory,
        scene_idx: usize,
        current_frame: &mut u32,
        is_playing: bool,
        onion_skin: &mut OnionSkinConfig,
        waveforms: &HashMap<AudioAssetId, WaveformPeaks>,
    ) -> TimelineUiActions {
        let mut actions = TimelineUiActions::default();

        let Some(scene) = project.scenes.get(scene_idx) else {
            ui.label("Sin escena activa");
            return actions;
        };
        let scene_id = scene.id;
        let total_frames = scene.timeline.total_frames().max(1);
        let layer_count = scene.timeline.layers.len();
        if layer_count > 0 && self.active_layer_idx >= layer_count {
            self.active_layer_idx = layer_count - 1;
        }
        let fps_f64 = project.settings.fps.as_f64().max(1.0);
        let secs = f64::from(*current_frame) / fps_f64;

        // 1. Transport & Quick Action Bar (40 px)
        egui::Frame::NONE
            .fill(tokens.bg_panel)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button(if is_playing { "⏸ Pausa" } else { "▶ Play" })
                        .on_hover_text("Reproducir / Pausar (Enter)")
                        .clicked()
                    {
                        actions.toggle_play = true;
                    }
                    if ui
                        .button("⏮")
                        .on_hover_text("Ir al fotograma 1")
                        .clicked()
                    {
                        *current_frame = 0;
                        actions.scrub_to_frame = Some(0);
                    }
                    ui.toggle_value(&mut self.loop_playback, "Loop")
                        .on_hover_text("Reproducción en bucle");

                    ui.separator();
                    let counter = format!(
                        "{:02} / {:02} · {:.2}s",
                        current_frame.saturating_add(1),
                        total_frames,
                        secs
                    );
                    ui.label(
                        RichText::new(counter)
                            .monospace()
                            .size(12.0)
                            .color(tokens.text_primary),
                    );

                    ui.separator();
                    let onion_btn = ui
                        .selectable_label(onion_skin.enabled, "Cebolla")
                        .on_hover_text("Papel Cebolla (Alt+O)");
                    if onion_btn.clicked() {
                        onion_skin.enabled = !onion_skin.enabled;
                    }
                    if onion_skin.enabled {
                        ui.add(
                            egui::DragValue::new(&mut onion_skin.prev_frames)
                                .range(0..=8)
                                .prefix("-"),
                        );
                        ui.add(
                            egui::DragValue::new(&mut onion_skin.next_frames)
                                .range(0..=8)
                                .prefix("+"),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button("+ Audio")
                            .on_hover_text("Importar pista de audio")
                            .clicked()
                        {
                            actions.request_import_audio = true;
                        }
                        if ui
                            .button("+ Capa")
                            .on_hover_text("Añadir capa normal")
                            .clicked()
                            && let Some(scene) = project.scenes.get(scene_idx)
                        {
                            let num = scene.timeline.layers.len() + 1;
                            let layer = Layer::new_default(format!("Capa {num}"));
                            let cmd = AddLayerCommand::new(scene_id, layer, None);
                            if history.execute(Box::new(cmd), project).is_ok() {
                                self.active_layer_idx =
                                    project.scenes[scene_idx].timeline.layers.len() - 1;
                            }
                        }
                        if ui
                            .button("Vacío F7")
                            .on_hover_text("Insertar fotograma clave vacío (F7)")
                            .clicked()
                            && let Some(layer_id) = active_layer_id(project, scene_idx, self.active_layer_idx)
                        {
                            let cmd = InsertBlankKeyframeCommand::new(
                                scene_id,
                                layer_id,
                                *current_frame,
                            );
                            let _ = history.execute(Box::new(cmd), project);
                        }
                        if ui
                            .button("Clave F6")
                            .on_hover_text("Insertar fotograma clave (F6)")
                            .clicked()
                            && let Some(layer_id) = active_layer_id(project, scene_idx, self.active_layer_idx)
                        {
                            let cmd =
                                InsertKeyframeCommand::new(scene_id, layer_id, *current_frame);
                            let _ = history.execute(Box::new(cmd), project);
                        }
                        if ui
                            .button("F5")
                            .on_hover_text("Extender fotograma (F5)")
                            .clicked()
                            && let Some(layer_id) = active_layer_id(project, scene_idx, self.active_layer_idx)
                        {
                            let cmd = InsertFrameCommand::new(scene_id, layer_id, *current_frame);
                            let _ = history.execute(Box::new(cmd), project);
                        }
                    });
                });
            });

        let divider = tokens.divider_color();
        ui.separator();

        // 2. Split Timeline Body: Inverted Layer Stack (left) + Frame Grid (right)
        let grid_frames = total_frames.max(self.min_visible_frames).max(*current_frame + 12);
        let layers_snapshot: Vec<Layer> = project.scenes[scene_idx].timeline.layers.clone();
        let fps = project.settings.fps;
        let sample_rate = project.settings.audio_sample_rate;

        egui::ScrollArea::vertical()
            .id_salt("timeline_vertical_scroll")
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    // Left column: Layer headers (visually inverted relative to Z-order 0..len, audit C-04).
                    ui.vertical(|ui| {
                        ui.set_width(LAYER_HEADER_WIDTH);
                        let (hdr_rect, _) = ui.allocate_exact_size(
                            vec2(LAYER_HEADER_WIDTH, RULER_HEIGHT),
                            Sense::hover(),
                        );
                        ui.painter()
                            .rect_filled(hdr_rect, CornerRadius::ZERO, tokens.bg_panel);
                        ui.painter().text(
                            hdr_rect.left_center() + vec2(8.0, 0.0),
                            egui::Align2::LEFT_CENTER,
                            "CAPAS",
                            egui::FontId::proportional(11.0),
                            tokens.text_muted,
                        );
                        ui.painter().line_segment(
                            [hdr_rect.left_bottom(), hdr_rect.right_bottom()],
                            Stroke::new(1.0, divider),
                        );

                        for (z_idx, layer) in layers_snapshot.iter().enumerate().rev() {
                            let is_active = z_idx == self.active_layer_idx;
                            let row_bg = if is_active {
                                tokens.bg_elevated
                            } else {
                                tokens.bg_panel
                            };

                            egui::Frame::NONE
                                .fill(row_bg)
                                .stroke(Stroke::new(1.0, divider))
                                .show(ui, |ui| {
                                    ui.set_min_size(vec2(LAYER_HEADER_WIDTH, LAYER_ROW_HEIGHT));
                                    ui.set_max_height(LAYER_ROW_HEIGHT);
                                    ui.horizontal_centered(|ui| {
                                        let kind_glyph = match layer.kind {
                                            LayerKind::Normal => "●",
                                            LayerKind::Audio => "♪",
                                            LayerKind::Guide => "G",
                                            LayerKind::Mask => "M",
                                            LayerKind::Masked { .. } => "↳",
                                            LayerKind::Folder => "▸",
                                        };
                                        let kind_color = match layer.kind {
                                            LayerKind::Audio => tokens.audio_wave,
                                            _ if is_active => tokens.accent,
                                            _ => tokens.text_secondary,
                                        };
                                        ui.label(RichText::new(kind_glyph).color(kind_color));

                                        let name_resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(&layer.name)
                                                    .size(12.0)
                                                    .color(if is_active {
                                                        tokens.text_primary
                                                    } else {
                                                        tokens.text_secondary
                                                    }),
                                            )
                                            .sense(Sense::click()),
                                        );
                                        if name_resp.clicked() {
                                            self.active_layer_idx = z_idx;
                                        }

                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                // Remove layer (if more than 1).
                                                if layers_snapshot.len() > 1
                                                    && ui
                                                        .small_button("×")
                                                        .on_hover_text("Eliminar capa")
                                                        .clicked()
                                                {
                                                    let cmd =
                                                        RemoveLayerCommand::new(scene_id, layer.id);
                                                    let _ = history.execute(Box::new(cmd), project);
                                                }

                                                // Move layer down in UI (lower Z index).
                                                if z_idx > 0
                                                    && ui
                                                        .small_button("↓")
                                                        .on_hover_text("Bajar capa en Z-order")
                                                        .clicked()
                                                {
                                                    let cmd = ReorderLayerCommand::new(
                                                        scene_id,
                                                        z_idx,
                                                        z_idx - 1,
                                                    );
                                                    if history.execute(Box::new(cmd), project).is_ok()
                                                        && is_active
                                                    {
                                                        self.active_layer_idx = z_idx - 1;
                                                    }
                                                }

                                                // Move layer up in UI (higher Z index).
                                                if z_idx + 1 < layers_snapshot.len()
                                                    && ui
                                                        .small_button("↑")
                                                        .on_hover_text("Subir capa en Z-order")
                                                        .clicked()
                                                {
                                                    let cmd = ReorderLayerCommand::new(
                                                        scene_id,
                                                        z_idx,
                                                        z_idx + 1,
                                                    );
                                                    if history.execute(Box::new(cmd), project).is_ok()
                                                        && is_active
                                                    {
                                                        self.active_layer_idx = z_idx + 1;
                                                    }
                                                }

                                                // BlendMode compact selector.
                                                let blend_tag = blend_short(layer.blend_mode);
                                                egui::ComboBox::from_id_salt(("blend", layer.id))
                                                    .width(34.0)
                                                    .selected_text(
                                                        RichText::new(blend_tag).size(10.0),
                                                    )
                                                    .show_ui(ui, |ui| {
                                                        for mode in [
                                                            BlendMode::Normal,
                                                            BlendMode::Multiply,
                                                            BlendMode::Screen,
                                                            BlendMode::Add,
                                                            BlendMode::Overlay,
                                                            BlendMode::Darken,
                                                            BlendMode::Lighten,
                                                        ] {
                                                            if ui
                                                                .selectable_label(
                                                                    layer.blend_mode == mode,
                                                                    format!("{mode:?}"),
                                                                )
                                                                .clicked()
                                                            {
                                                                let cmd =
                                                                    UpdateLayerStateCommand::new(
                                                                        scene_id,
                                                                        layer.id,
                                                                        LayerStateChange::BlendMode(
                                                                            mode,
                                                                        ),
                                                                    );
                                                                let _ = history.execute(
                                                                    Box::new(cmd),
                                                                    project,
                                                                );
                                                            }
                                                        }
                                                    });

                                                // Outline mode toggle.
                                                let out_lbl = if layer.outline_mode { "▣" } else { "▢" };
                                                if ui
                                                    .small_button(out_lbl)
                                                    .on_hover_text("Modo contorno")
                                                    .clicked()
                                                {
                                                    let cmd = UpdateLayerStateCommand::new(
                                                        scene_id,
                                                        layer.id,
                                                        LayerStateChange::OutlineMode(
                                                            !layer.outline_mode,
                                                        ),
                                                    );
                                                    let _ = history.execute(Box::new(cmd), project);
                                                }

                                                // Lock toggle.
                                                let lock_lbl = if layer.locked { "🔒" } else { "🔓" };
                                                if ui
                                                    .small_button(lock_lbl)
                                                    .on_hover_text("Bloquear capa")
                                                    .clicked()
                                                {
                                                    let cmd = UpdateLayerStateCommand::new(
                                                        scene_id,
                                                        layer.id,
                                                        LayerStateChange::Locked(!layer.locked),
                                                    );
                                                    let _ = history.execute(Box::new(cmd), project);
                                                }

                                                // Visibility toggle.
                                                let vis_lbl = if layer.visible { "👁" } else { "—" };
                                                if ui
                                                    .small_button(vis_lbl)
                                                    .on_hover_text("Mostrar / ocultar capa")
                                                    .clicked()
                                                {
                                                    let cmd = UpdateLayerStateCommand::new(
                                                        scene_id,
                                                        layer.id,
                                                        LayerStateChange::Visible(!layer.visible),
                                                    );
                                                    let _ = history.execute(Box::new(cmd), project);
                                                }
                                            },
                                        );
                                    });
                                });
                        }
                    });

                    // Right side: Horizontal scrollable frame ruler + grid + playhead.
                    egui::ScrollArea::horizontal()
                        .id_salt("timeline_horizontal_scroll")
                        .show(ui, |ui| {
                            let grid_w = grid_frames as f32 * FRAME_CELL_WIDTH;
                            let total_h =
                                RULER_HEIGHT + layers_snapshot.len() as f32 * LAYER_ROW_HEIGHT;
                            let (grid_rect, grid_resp) =
                                ui.allocate_exact_size(vec2(grid_w, total_h), Sense::click_and_drag());

                            let painter = ui.painter_at(grid_rect);
                            painter.rect_filled(grid_rect, CornerRadius::ZERO, tokens.bg_canvas);

                            // Ruler background & tick marks.
                            let ruler_rect = Rect::from_min_size(
                                grid_rect.min,
                                vec2(grid_w, RULER_HEIGHT),
                            );
                            painter.rect_filled(ruler_rect, CornerRadius::ZERO, tokens.bg_panel);
                            for f in 0..grid_frames {
                                let x = grid_rect.min.x + f as f32 * FRAME_CELL_WIDTH;
                                let is_major = f == 0 || (f + 1) % 5 == 0;
                                if is_major {
                                    painter.text(
                                        pos2(x + 3.0, ruler_rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        format!("{}", f + 1),
                                        egui::FontId::monospace(10.0),
                                        tokens.text_muted,
                                    );
                                }
                                painter.line_segment(
                                    [
                                        pos2(x, ruler_rect.bottom() - if is_major { 6.0 } else { 3.0 }),
                                        pos2(x, ruler_rect.bottom()),
                                    ],
                                    Stroke::new(1.0, divider),
                                );
                            }

                            // Handle playhead scrub / cell click.
                            if (grid_resp.clicked() || grid_resp.dragged())
                                && let Some(pos) = grid_resp.interact_pointer_pos()
                            {
                                let rel_x = (pos.x - grid_rect.min.x).max(0.0);
                                let target_frame =
                                    ((rel_x / FRAME_CELL_WIDTH).floor() as u32).min(grid_frames - 1);
                                if target_frame != *current_frame {
                                    *current_frame = target_frame;
                                    actions.scrub_to_frame = Some(target_frame);
                                }

                                let rel_y = pos.y - (grid_rect.min.y + RULER_HEIGHT);
                                if rel_y >= 0.0 && !layers_snapshot.is_empty() {
                                    let rev_row = (rel_y / LAYER_ROW_HEIGHT).floor() as usize;
                                    if rev_row < layers_snapshot.len() {
                                        self.active_layer_idx = layers_snapshot.len() - 1 - rev_row;
                                    }
                                }
                            }

                            // Draw layer rows (inverted Z-order: foreground len-1 at top).
                            for (ui_row, (z_idx, layer)) in
                                layers_snapshot.iter().enumerate().rev().enumerate()
                            {
                                let row_y = grid_rect.min.y
                                    + RULER_HEIGHT
                                    + ui_row as f32 * LAYER_ROW_HEIGHT;
                                let row_rect = Rect::from_min_size(
                                    pos2(grid_rect.min.x, row_y),
                                    vec2(grid_w, LAYER_ROW_HEIGHT),
                                );
                                if z_idx == self.active_layer_idx {
                                    painter.rect_filled(
                                        row_rect,
                                        CornerRadius::ZERO,
                                        Color32::from_rgba_unmultiplied(
                                            tokens.bg_elevated.r(),
                                            tokens.bg_elevated.g(),
                                            tokens.bg_elevated.b(),
                                            110,
                                        ),
                                    );
                                }

                                // Subtle vertical cell lines.
                                for f in 0..grid_frames {
                                    let x = grid_rect.min.x + f as f32 * FRAME_CELL_WIDTH;
                                    painter.line_segment(
                                        [pos2(x, row_rect.top()), pos2(x, row_rect.bottom())],
                                        Stroke::new(1.0, divider),
                                    );
                                }
                                painter.line_segment(
                                    [row_rect.left_bottom(), row_rect.right_bottom()],
                                    Stroke::new(1.0, divider),
                                );

                                // Render each keyframe span.
                                for (&start, kf) in &layer.keyframes {
                                    let x0 = grid_rect.min.x + start as f32 * FRAME_CELL_WIDTH;
                                    let x1 = grid_rect.min.x
                                        + (start + kf.duration) as f32 * FRAME_CELL_WIDTH;
                                    let span_rect = Rect::from_min_max(
                                        pos2(x0 + 1.0, row_rect.top() + 2.0),
                                        pos2(x1 - 1.0, row_rect.bottom() - 2.0),
                                    );

                                    if kf.tween.is_some() {
                                        painter.rect_filled(
                                            span_rect,
                                            CornerRadius::same(3),
                                            tokens.tween_band_fill(),
                                        );
                                        let mid_y = span_rect.center().y;
                                        painter.line_segment(
                                            [pos2(x0 + 9.0, mid_y), pos2(x1 - 5.0, mid_y)],
                                            Stroke::new(1.5, tokens.tween_accent),
                                        );
                                    } else {
                                        painter.rect_filled(
                                            span_rect,
                                            CornerRadius::same(3),
                                            tokens.bg_elevated,
                                        );
                                    }
                                    painter.rect_stroke(
                                        span_rect,
                                        CornerRadius::same(3),
                                        Stroke::new(1.0, divider),
                                        StrokeKind::Inside,
                                    );

                                    // Keyframe dot (● filled vs ○ blank).
                                    let dot_pos =
                                        pos2(x0 + FRAME_CELL_WIDTH * 0.5, span_rect.center().y);
                                    if kf.content.is_empty() {
                                        painter.circle_stroke(
                                            dot_pos,
                                            3.5,
                                            Stroke::new(1.4, tokens.text_secondary),
                                        );
                                    } else {
                                        painter.circle_filled(dot_pos, 3.8, tokens.text_primary);
                                    }

                                    // Audio waveform rendering (#4DB6AC) inside Audio layers.
                                    if let KeyframeContent::Audio(audio_kf) = &kf.content {
                                        for clip in &audio_kf.clips {
                                            if let Some(peaks) = waveforms.get(&clip.asset_id) {
                                                let bins = (span_rect.width() as usize).clamp(4, 512);
                                                let span_samples = fps
                                                    .frame_to_sample(kf.duration, sample_rate)
                                                    .max(1);
                                                let s0 = clip.trim_start_samples;
                                                let s1 = (s0 + span_samples).min(peaks.total_frames);
                                                let buckets = peaks.query_range(s0, s1, bins);
                                                let mid_y = span_rect.center().y;
                                                let half_h = span_rect.height() * 0.44;
                                                for (i, b) in buckets.iter().enumerate() {
                                                    let bx = span_rect.left()
                                                        + (i as f32 / buckets.len().max(1) as f32)
                                                            * span_rect.width();
                                                    let y_top = mid_y - b.max.abs().min(1.0) * half_h;
                                                    let y_bot = mid_y + b.min.abs().min(1.0) * half_h;
                                                    painter.line_segment(
                                                        [pos2(bx, y_top), pos2(bx, y_bot.max(y_top + 1.0))],
                                                        Stroke::new(1.0, tokens.audio_wave),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            // Context menu on the frame grid.
                            grid_resp.context_menu(|ui| {
                                if let Some(layer_id) =
                                    active_layer_id(project, scene_idx, self.active_layer_idx)
                                {
                                    if ui.button("Insertar Fotograma (F5)").clicked() {
                                        let _ = history.execute(
                                            Box::new(InsertFrameCommand::new(
                                                scene_id,
                                                layer_id,
                                                *current_frame,
                                            )),
                                            project,
                                        );
                                        ui.close();
                                    }
                                    if ui.button("Quitar Fotograma (Shift+F5)").clicked() {
                                        let _ = history.execute(
                                            Box::new(RemoveFrameCommand::new(
                                                scene_id,
                                                layer_id,
                                                *current_frame,
                                            )),
                                            project,
                                        );
                                        ui.close();
                                    }
                                    if ui.button("Insertar Clave (F6)").clicked() {
                                        let _ = history.execute(
                                            Box::new(InsertKeyframeCommand::new(
                                                scene_id,
                                                layer_id,
                                                *current_frame,
                                            )),
                                            project,
                                        );
                                        ui.close();
                                    }
                                    if ui.button("Insertar Clave Vacío (F7)").clicked() {
                                        let _ = history.execute(
                                            Box::new(InsertBlankKeyframeCommand::new(
                                                scene_id,
                                                layer_id,
                                                *current_frame,
                                            )),
                                            project,
                                        );
                                        ui.close();
                                    }
                                    let has_tween = project.scenes[scene_idx]
                                        .timeline
                                        .layers
                                        .get(self.active_layer_idx)
                                        .and_then(|l| l.keyframe_at(*current_frame))
                                        .is_some_and(|(_, kf)| kf.tween.is_some());
                                    let tween_label = if has_tween {
                                        "Quitar Classic Tween"
                                    } else {
                                        "Crear Classic Tween"
                                    };
                                    if ui.button(tween_label).clicked() {
                                        let next = (!has_tween).then(TweenConfig::ease_in_out);
                                        let _ = history.execute(
                                            Box::new(SetTweenCommand::new(
                                                scene_id,
                                                layer_id,
                                                *current_frame,
                                                next,
                                            )),
                                            project,
                                        );
                                        ui.close();
                                    }
                                }
                            });

                            // Playhead vertical line + cap (#E5904D).
                            let ph_x = grid_rect.min.x
                                + (*current_frame as f32 + 0.5) * FRAME_CELL_WIDTH;
                            let cap_rect = Rect::from_center_size(
                                pos2(ph_x, ruler_rect.center().y),
                                vec2(10.0, 14.0),
                            );
                            painter.rect_filled(cap_rect, CornerRadius::same(2), tokens.accent);
                            painter.line_segment(
                                [pos2(ph_x, ruler_rect.bottom()), pos2(ph_x, grid_rect.bottom())],
                                Stroke::new(1.8, tokens.accent),
                            );
                        });
                });
            });

        actions
    }
}

fn active_layer_id(
    project: &Project,
    scene_idx: usize,
    layer_idx: usize,
) -> Option<celari_model::LayerId> {
    project
        .scenes
        .get(scene_idx)?
        .timeline
        .layers
        .get(layer_idx)
        .map(|l| l.id)
}

fn blend_short(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => "N",
        BlendMode::Multiply => "Mul",
        BlendMode::Screen => "Scr",
        BlendMode::Add => "Add",
        BlendMode::Overlay => "Ovl",
        BlendMode::Darken => "Drk",
        BlendMode::Lighten => "Lgt",
    }
}
