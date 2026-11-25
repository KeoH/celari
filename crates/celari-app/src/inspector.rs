//! Unified right dock panel (`264 px` default) with `[Propiedades | Biblioteca]`
//! segmented toggle, progressive disclosure, linked ColorSwatches, visual cubic Bezier
//! easing curve editor, F8 Convert to Symbol, and audio/bitmap import.

use std::collections::HashMap;

use celari_model::elements::{
    BitmapInstance, ColorEffect, DisplayElement, FillStyle, SymbolInstance,
    SymbolKind, SymbolPlayback, Transform2D, TweenConfig,
};
use celari_model::ids::{ColorSwatchId, SymbolId};
use celari_model::project::{BlendMode, ColorRef, ColorSwatch, FrameRate, Project};
use celari_model::{
    AddElementCommand, AddSwatchCommand, CommandHistory, ConvertSelectionToSymbolCommand,
    SetTweenCommand, UpdateElementTransformCommand, UpdateShapeStyleCommand, UpdateSwatchCommand,
};
use celari_vector::EraserMode;
use egui::epaint::StrokeKind;
use egui::{Color32, CornerRadius, Pos2, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::shortcuts::ToolKind;
use crate::theme::{ThemeTokens, color32_to_rgba8, format_hex_rgb, rgba8_to_color32};
use crate::tools::ToolController;

/// Segmented tab inside the right Inspector dock panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    Propiedades,
    Biblioteca,
}

/// Actions requested from the Inspector that require App-level asset decoding or audio updates.
#[derive(Debug, Clone, Default)]
pub struct InspectorActions {
    pub import_audio: bool,
    pub import_bitmap: bool,
}

/// Right Inspector state.
#[derive(Debug)]
pub struct InspectorPanel {
    pub active_tab: InspectorTab,
    pub new_swatch_name: String,
    pub new_swatch_color: Color32,
    pub symbol_modal_open: bool,
    pub symbol_name_buf: String,
    pub symbol_kind: SymbolKind,
}

impl Default for InspectorPanel {
    fn default() -> Self {
        Self::new()
    }
}

impl InspectorPanel {
    pub fn new() -> Self {
        Self {
            active_tab: InspectorTab::Propiedades,
            new_swatch_name: "Nuevo Color".to_string(),
            new_swatch_color: Color32::from_rgb(0x4D, 0xB6, 0xAC),
            symbol_modal_open: false,
            symbol_name_buf: "Simbolo_1".to_string(),
            symbol_kind: SymbolKind::Graphic,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &mut Project,
        history: &mut CommandHistory,
        tools: &mut ToolController,
        scene_idx: usize,
        layer_idx: usize,
        current_frame: u32,
    ) -> InspectorActions {
        let mut actions = InspectorActions::default();

        // Top segmented control: [Propiedades | Biblioteca]
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 6.0) * 0.5;
            if ui
                .add_sized(
                    [w, 26.0],
                    egui::Button::new("Propiedades")
                        .selected(self.active_tab == InspectorTab::Propiedades),
                )
                .clicked()
            {
                self.active_tab = InspectorTab::Propiedades;
            }
            if ui
                .add_sized(
                    [w, 26.0],
                    egui::Button::new("Biblioteca")
                        .selected(self.active_tab == InspectorTab::Biblioteca),
                )
                .clicked()
            {
                self.active_tab = InspectorTab::Biblioteca;
            }
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .id_salt("inspector_scroll")
            .show(ui, |ui| match self.active_tab {
                InspectorTab::Propiedades => {
                    self.show_properties(
                        ui,
                        tokens,
                        project,
                        history,
                        tools,
                        scene_idx,
                        layer_idx,
                        current_frame,
                        &mut actions,
                    );
                }
                InspectorTab::Biblioteca => {
                    self.show_library(
                        ui,
                        tokens,
                        project,
                        history,
                        tools,
                        scene_idx,
                        layer_idx,
                        current_frame,
                        &mut actions,
                    );
                }
            });

        // F8 Convert to Symbol Modal
        if self.symbol_modal_open {
            let mut open = self.symbol_modal_open;
            egui::Window::new("Convertir en Símbolo (F8)")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ui.ctx(), |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Nombre:");
                        ui.text_edit_singleline(&mut self.symbol_name_buf);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Tipo:");
                        ui.selectable_value(&mut self.symbol_kind, SymbolKind::Graphic, "Graphic");
                        ui.selectable_value(
                            &mut self.symbol_kind,
                            SymbolKind::MovieClip,
                            "MovieClip",
                        );
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Crear Símbolo").clicked() {
                            if let Some((scene_id, layer_id)) =
                                scene_layer_ids(project, scene_idx, layer_idx)
                                && !tools.selected_ids.is_empty()
                            {
                                let pivot = [
                                    f64::from(project.settings.width) * 0.5,
                                    f64::from(project.settings.height) * 0.5,
                                ];
                                let cmd = ConvertSelectionToSymbolCommand::new(
                                    scene_id,
                                    layer_id,
                                    current_frame,
                                    tools.selected_ids.clone(),
                                    self.symbol_name_buf.clone(),
                                    self.symbol_kind,
                                    pivot,
                                );
                                let instance_id = cmd.instance_id();
                                if history.execute(Box::new(cmd), project).is_ok() {
                                    tools.select_only(instance_id);
                                }
                            }
                            self.symbol_modal_open = false;
                        }
                        if ui.button("Cancelar").clicked() {
                            self.symbol_modal_open = false;
                        }
                    });
                });
            if !open {
                self.symbol_modal_open = false;
            }
        }

        actions
    }

    #[allow(clippy::too_many_arguments)]
    fn show_properties(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &mut Project,
        history: &mut CommandHistory,
        tools: &mut ToolController,
        scene_idx: usize,
        layer_idx: usize,
        current_frame: u32,
        _actions: &mut InspectorActions,
    ) {
        // 1. Selected Element Properties (Progressive Disclosure)
        if let Some(primary_id) = tools.selected_ids.first().copied() {
            section_card(ui, tokens, "SELECCIÓN", |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("{} seleccionado(s)", tools.selected_ids.len()));
                    if ui.button("F8 Símbolo").clicked() {
                        let count = project.library.symbols.len() + 1;
                        self.symbol_name_buf = format!("Simbolo_{count}");
                        self.symbol_modal_open = true;
                    }
                });

                let selected_el = project
                    .scenes
                    .get(scene_idx)
                    .and_then(|s| s.timeline.layers.get(layer_idx))
                    .and_then(|l| l.keyframe_at(current_frame))
                    .and_then(|(_, kf)| kf.content.as_vector())
                    .and_then(|els| els.iter().find(|e| e.id() == primary_id))
                    .cloned();

                if let Some(el) = selected_el {
                    if let Some(mut tr) = el.transform().copied() {
                        let orig = tr;
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Transformación")
                                .size(11.0)
                                .color(tokens.text_secondary),
                        );
                        egui::Grid::new("sel_transform_grid")
                            .num_columns(2)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("X / Y");
                                ui.horizontal(|ui| {
                                    ui.add(egui::DragValue::new(&mut tr.x).speed(1.0).prefix("X:"));
                                    ui.add(egui::DragValue::new(&mut tr.y).speed(1.0).prefix("Y:"));
                                });
                                ui.end_row();

                                ui.label("Pivote");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut tr.pivot_x)
                                            .speed(1.0)
                                            .prefix("PX:"),
                                    );
                                    ui.add(
                                        egui::DragValue::new(&mut tr.pivot_y)
                                            .speed(1.0)
                                            .prefix("PY:"),
                                    );
                                });
                                ui.end_row();

                                ui.label("Escala");
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut tr.scale_x)
                                            .speed(0.02)
                                            .prefix("SX:"),
                                    );
                                    ui.add(
                                        egui::DragValue::new(&mut tr.scale_y)
                                            .speed(0.02)
                                            .prefix("SY:"),
                                    );
                                });
                                ui.end_row();

                                ui.label("Rotación");
                                let mut deg = tr.rotation.to_degrees();
                                if ui
                                    .add(egui::DragValue::new(&mut deg).speed(1.0).suffix("°"))
                                    .changed()
                                {
                                    tr.rotation = deg.to_radians();
                                }
                                ui.end_row();
                            });

                        if tr != orig
                            && let Some((scene_id, layer_id)) =
                                scene_layer_ids(project, scene_idx, layer_idx)
                        {
                            let cmd = UpdateElementTransformCommand::new(
                                scene_id,
                                layer_id,
                                current_frame,
                                primary_id,
                                tr,
                            );
                            let _ = history.execute(Box::new(cmd), project);
                        }
                    }

                    if let DisplayElement::VectorObject(group) = &el
                        && let Some(shape) = group.shapes.first()
                    {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Estilo de forma")
                                .size(11.0)
                                .color(tokens.text_secondary),
                        );
                        let mut new_fill = shape.fill.clone();
                        let mut new_stroke = shape.stroke.clone();
                        let mut style_changed = false;

                        if let Some(FillStyle::Solid(ref mut fill_ref)) = new_fill {
                            style_changed |= color_ref_picker(
                                ui,
                                "Relleno",
                                fill_ref,
                                &project.library.swatches,
                            );
                        }
                        if let Some(ref mut st) = new_stroke {
                            style_changed |= color_ref_picker(
                                ui,
                                "Trazo",
                                &mut st.color,
                                &project.library.swatches,
                            );
                            style_changed |= ui
                                .add(
                                    egui::Slider::new(&mut st.width, 0.5..=48.0)
                                        .text("Grosor"),
                                )
                                .changed();
                        }
                        if style_changed
                            && let Some((scene_id, layer_id)) =
                                scene_layer_ids(project, scene_idx, layer_idx)
                        {
                            let cmd = UpdateShapeStyleCommand::new(
                                scene_id,
                                layer_id,
                                current_frame,
                                group.id,
                                shape.id,
                                new_fill,
                                new_stroke,
                            );
                            let _ = history.execute(Box::new(cmd), project);
                        }
                    }

                    if let DisplayElement::SymbolInstance(sym_inst) = &el {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Instancia de Símbolo")
                                .size(11.0)
                                .color(tokens.text_secondary),
                        );
                        if let Some(sym) = project.library.symbols.get(&sym_inst.symbol_id) {
                            ui.label(format!("Símbolo: {}", sym.name));
                        }
                        let mut playback = sym_inst.playback;
                        let mut first_frame = sym_inst.first_frame;
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(
                                    matches!(playback, SymbolPlayback::Loop),
                                    "Loop",
                                )
                                .clicked()
                            {
                                playback = SymbolPlayback::Loop;
                            }
                            if ui
                                .selectable_label(
                                    matches!(playback, SymbolPlayback::PlayOnce),
                                    "1x",
                                )
                                .clicked()
                            {
                                playback = SymbolPlayback::PlayOnce;
                            }
                            if ui
                                .selectable_label(
                                    matches!(playback, SymbolPlayback::SingleFrame { .. }),
                                    "Fijo",
                                )
                                .clicked()
                            {
                                playback = SymbolPlayback::SingleFrame {
                                    frame: first_frame,
                                };
                            }
                        });
                        if let SymbolPlayback::SingleFrame { ref mut frame } = playback {
                            ui.add(egui::DragValue::new(frame).prefix("Fotograma: "));
                        } else {
                            ui.add(egui::DragValue::new(&mut first_frame).prefix("Inicio: "));
                        }
                        if (playback != sym_inst.playback || first_frame != sym_inst.first_frame)
                            && let Some(els) = project
                                .scenes
                                .get_mut(scene_idx)
                                .and_then(|s| s.timeline.layers.get_mut(layer_idx))
                                .and_then(|l| l.keyframe_at_mut(current_frame))
                                .and_then(|(_, kf)| kf.content.as_vector_mut())
                            && let Some(DisplayElement::SymbolInstance(inst)) =
                                els.iter_mut().find(|e| e.id() == primary_id)
                        {
                            inst.playback = playback;
                            inst.first_frame = first_frame;
                        }
                    }
                }
            });
        }

        // 2. Active Tool Card (only shows options relevant to active_tool)
        section_card(
            ui,
            tokens,
            &format!("HERRAMIENTA · {}", tools.active_tool.label().to_uppercase()),
            |ui| {
                let shows_colors = matches!(
                    tools.active_tool,
                    ToolKind::Pencil
                        | ToolKind::Brush
                        | ToolKind::Line
                        | ToolKind::Oval
                        | ToolKind::Rectangle
                        | ToolKind::PaintBucket
                        | ToolKind::Selection
                );
                if shows_colors {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut tools.settings.use_stroke, "Trazo");
                        if tools.settings.use_stroke {
                            color_ref_picker(
                                ui,
                                "",
                                &mut tools.settings.stroke_color,
                                &project.library.swatches,
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut tools.settings.use_fill, "Relleno");
                        if tools.settings.use_fill {
                            color_ref_picker(
                                ui,
                                "",
                                &mut tools.settings.fill_color,
                                &project.library.swatches,
                            );
                        }
                    });
                    if tools.settings.use_stroke {
                        ui.add(
                            egui::Slider::new(&mut tools.settings.stroke_width, 0.5..=48.0)
                                .text("Grosor"),
                        );
                    }
                }

                match tools.active_tool {
                    ToolKind::Pencil => {
                        ui.add(
                            egui::Slider::new(&mut tools.settings.pencil_config.smoothing, 0.0..=0.95)
                                .text("Estabilizador"),
                        );
                        ui.add(
                            egui::Slider::new(
                                &mut tools.settings.pencil_config.fit_accuracy,
                                0.2..=4.0,
                            )
                            .text("Ajuste Bézier"),
                        );
                    }
                    ToolKind::Brush => {
                        ui.add(
                            egui::Slider::new(&mut tools.settings.brush_config.min_width, 0.5..=24.0)
                                .text("Ancho mín."),
                        );
                        ui.add(
                            egui::Slider::new(&mut tools.settings.brush_config.max_width, 1.0..=64.0)
                                .text("Ancho máx."),
                        );
                    }
                    ToolKind::Rectangle => {
                        ui.add(
                            egui::Slider::new(&mut tools.settings.rect_corner_radius, 0.0..=64.0)
                                .text("Radio esquina"),
                        );
                    }
                    ToolKind::Eraser => {
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut tools.settings.eraser_mode,
                                EraserMode::Normal,
                                "Normal",
                            );
                            ui.selectable_value(
                                &mut tools.settings.eraser_mode,
                                EraserMode::FillsOnly,
                                "Rellenos",
                            );
                            ui.selectable_value(
                                &mut tools.settings.eraser_mode,
                                EraserMode::StrokesOnly,
                                "Trazos",
                            );
                        });
                        ui.add(
                            egui::Slider::new(&mut tools.settings.eraser_radius, 2.0..=64.0)
                                .text("Radio"),
                        );
                    }
                    ToolKind::Selection => {
                        ui.label(
                            RichText::new("Arrastra bordes directamente para curvarlos")
                                .size(11.0)
                                .color(tokens.text_secondary),
                        );
                    }
                    _ => {}
                }
            },
        );

        // 3. Keyframe / Classic Tween + Visual Cubic Bezier Easing Curve Editor
        let kf_tween = project
            .scenes
            .get(scene_idx)
            .and_then(|s| s.timeline.layers.get(layer_idx))
            .and_then(|l| l.keyframe_at(current_frame))
            .map(|(_, kf)| kf.tween.clone());
        if let Some(current_tween_opt) = kf_tween {
            section_card(ui, tokens, "INTERPOLACIÓN · CURVA EASE", |ui| {
                let mut enabled = current_tween_opt.is_some();
                if ui.checkbox(&mut enabled, "Classic Tween activo").changed()
                    && let Some((scene_id, layer_id)) =
                        scene_layer_ids(project, scene_idx, layer_idx)
                {
                    let next = enabled.then(TweenConfig::ease_in_out);
                    let _ = history.execute(
                        Box::new(SetTweenCommand::new(
                            scene_id,
                            layer_id,
                            current_frame,
                            next,
                        )),
                        project,
                    );
                }

                if let Some(mut tween) = current_tween_opt {
                    let orig_tween = tween.clone();
                    ui.horizontal(|ui| {
                        if ui.small_button("Lineal").clicked() {
                            tween = TweenConfig::linear();
                        }
                        if ui.small_button("In").clicked() {
                            tween = TweenConfig::ease_in();
                        }
                        if ui.small_button("Out").clicked() {
                            tween = TweenConfig::ease_out();
                        }
                        if ui.small_button("In-Out").clicked() {
                            tween = TweenConfig::ease_in_out();
                        }
                    });
                    ui.add(
                        egui::DragValue::new(&mut tween.extra_rotations)
                            .range(-10..=10)
                            .prefix("Giros extra: "),
                    );

                    draw_bezier_ease_editor(ui, tokens, &mut tween);

                    if tween != orig_tween
                        && let Some((scene_id, layer_id)) =
                            scene_layer_ids(project, scene_idx, layer_idx)
                    {
                        let _ = history.execute(
                            Box::new(SetTweenCommand::new(
                                scene_id,
                                layer_id,
                                current_frame,
                                Some(tween),
                            )),
                            project,
                        );
                    }
                }
            });
        }

        // 4. Escenario (Stage) Card
        section_card(ui, tokens, "ESCENARIO", |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut project.settings.width)
                        .range(64..=7680)
                        .prefix("W: "),
                );
                ui.add(
                    egui::DragValue::new(&mut project.settings.height)
                        .range(64..=4320)
                        .prefix("H: "),
                );
            });
            ui.horizontal(|ui| {
                ui.label("FPS:");
                for (label, preset) in [
                    ("12", FrameRate::FPS_12),
                    ("23.98", FrameRate::FPS_23_976),
                    ("24", FrameRate::FPS_24),
                    ("30", FrameRate::FPS_30),
                    ("60", FrameRate::FPS_60),
                ] {
                    if ui
                        .selectable_label(project.settings.fps == preset, label)
                        .clicked()
                    {
                        project.settings.fps = preset;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Fondo:");
                let mut c32 = rgba8_to_color32(project.settings.background_color);
                if ui.color_edit_button_srgba(&mut c32).changed() {
                    project.settings.background_color = color32_to_rgba8(c32);
                }
                ui.label(
                    RichText::new(format_hex_rgb(c32))
                        .monospace()
                        .size(11.0)
                        .color(tokens.text_secondary),
                );
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn show_library(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &mut Project,
        history: &mut CommandHistory,
        tools: &mut ToolController,
        scene_idx: usize,
        layer_idx: usize,
        current_frame: u32,
        actions: &mut InspectorActions,
    ) {
        // 1. Linked Swatches Palette (Audit F-03)
        section_card(ui, tokens, "PALETA VINCULADA (SWATCHES)", |ui| {
            let mut swatches: Vec<ColorSwatch> =
                project.library.swatches.values().cloned().collect();
            swatches.sort_by(|a, b| a.name.cmp(&b.name));

            for mut sw in swatches {
                let mut c32 = rgba8_to_color32(sw.color);
                ui.horizontal(|ui| {
                    if ui.color_edit_button_srgba(&mut c32).changed() {
                        sw.color = color32_to_rgba8(c32);
                        let _ = history.execute(Box::new(UpdateSwatchCommand::new(sw.clone())), project);
                    }
                    ui.label(&sw.name);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Relleno").clicked() {
                            tools.settings.fill_color = ColorRef::Swatch(sw.id);
                            tools.settings.use_fill = true;
                        }
                        if ui.small_button("Trazo").clicked() {
                            tools.settings.stroke_color = ColorRef::Swatch(sw.id);
                            tools.settings.use_stroke = true;
                        }
                    });
                });
            }

            ui.separator();
            ui.horizontal(|ui| {
                ui.color_edit_button_srgba(&mut self.new_swatch_color);
                ui.text_edit_singleline(&mut self.new_swatch_name);
                if ui.button("+").on_hover_text("Añadir swatch vinculado").clicked() {
                    let swatch = ColorSwatch {
                        id: ColorSwatchId::new(),
                        name: if self.new_swatch_name.trim().is_empty() {
                            "Swatch".to_string()
                        } else {
                            self.new_swatch_name.clone()
                        },
                        color: color32_to_rgba8(self.new_swatch_color),
                    };
                    let _ = history.execute(Box::new(AddSwatchCommand::new(swatch)), project);
                }
            });
        });

        // 2. Symbols
        section_card(ui, tokens, "SÍMBOLOS", |ui| {
            let mut syms: Vec<(SymbolId, String, SymbolKind)> = project
                .library
                .symbols
                .values()
                .map(|s| (s.id, s.name.clone(), s.kind))
                .collect();
            syms.sort_by(|a, b| a.1.cmp(&b.1));

            if syms.is_empty() {
                ui.label(
                    RichText::new("Usa F8 sobre una selección para crear un símbolo.")
                        .size(11.0)
                        .color(tokens.text_muted),
                );
            } else {
                for (sym_id, name, kind) in syms {
                    ui.horizontal(|ui| {
                        ui.label(format!("{name} ({kind:?})"));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Instanciar").clicked()
                                && let Some((scene_id, layer_id)) =
                                    scene_layer_ids(project, scene_idx, layer_idx)
                            {
                                let inst = SymbolInstance {
                                    id: celari_model::ElementId::new(),
                                    symbol_id: sym_id,
                                    transform: Transform2D {
                                        x: f64::from(project.settings.width) * 0.5,
                                        y: f64::from(project.settings.height) * 0.5,
                                        ..Transform2D::IDENTITY
                                    },
                                    color_effect: ColorEffect::default(),
                                    playback: SymbolPlayback::Loop,
                                    first_frame: 0,
                                    blend_mode: BlendMode::Normal,
                                };
                                let inst_id = inst.id;
                                let cmd = AddElementCommand::new(
                                    scene_id,
                                    layer_id,
                                    current_frame,
                                    DisplayElement::SymbolInstance(inst),
                                );
                                if history.execute(Box::new(cmd), project).is_ok() {
                                    tools.select_only(inst_id);
                                }
                            }
                        });
                    });
                }
            }
        });

        // 3. Audio Assets
        section_card(ui, tokens, "AUDIO", |ui| {
            if ui.button("Importar Audio (WAV/MP3/OGG/FLAC)...").clicked() {
                actions.import_audio = true;
            }
            let mut audio_list: Vec<_> = project.library.audio_assets.values().collect();
            audio_list.sort_by(|a, b| a.name.cmp(&b.name));
            for meta in audio_list {
                ui.label(format!(
                    "♪ {} ({:.2}s · {} Hz)",
                    meta.name, meta.duration_secs, meta.sample_rate
                ));
            }
        });

        // 4. Bitmap Assets
        section_card(ui, tokens, "IMÁGENES / BITMAPS", |ui| {
            if ui.button("Importar Imagen (PNG/JPG)...").clicked() {
                actions.import_bitmap = true;
            }
            let mut imgs: Vec<_> = project.library.bitmap_assets.values().cloned().collect();
            imgs.sort_by(|a, b| a.name.cmp(&b.name));
            for meta in imgs {
                ui.horizontal(|ui| {
                    ui.label(format!("🖼 {} ({}x{})", meta.name, meta.width, meta.height));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Colocar").clicked()
                            && let Some((scene_id, layer_id)) =
                                scene_layer_ids(project, scene_idx, layer_idx)
                        {
                            let bmp = BitmapInstance {
                                id: celari_model::ElementId::new(),
                                asset_id: meta.id,
                                transform: Transform2D::IDENTITY,
                                color_effect: ColorEffect::default(),
                                blend_mode: BlendMode::Normal,
                            };
                            let bmp_id = bmp.id;
                            let cmd = AddElementCommand::new(
                                scene_id,
                                layer_id,
                                current_frame,
                                DisplayElement::BitmapInstance(bmp),
                            );
                            if history.execute(Box::new(cmd), project).is_ok() {
                                tools.select_only(bmp_id);
                            }
                        }
                    });
                });
            }
        });
    }
}

fn section_card(ui: &mut Ui, tokens: &ThemeTokens, title: &str, body: impl FnOnce(&mut Ui)) {
    egui::Frame::NONE
        .fill(tokens.bg_elevated)
        .stroke(Stroke::new(1.0, tokens.divider_color()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .size(11.0)
                    .strong()
                    .color(tokens.text_muted),
            );
            ui.add_space(4.0);
            body(ui);
        });
    ui.add_space(6.0);
}

fn color_ref_picker(
    ui: &mut Ui,
    label: &str,
    color_ref: &mut ColorRef,
    swatches: &HashMap<ColorSwatchId, ColorSwatch>,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        if !label.is_empty() {
            ui.label(label);
        }
        let resolved = color_ref.resolve(swatches);
        let mut c32 = rgba8_to_color32(resolved);
        if ui.color_edit_button_srgba(&mut c32).changed() {
            *color_ref = ColorRef::Literal(color32_to_rgba8(c32));
            changed = true;
        }
        let tag = match color_ref {
            ColorRef::Literal(_) => format_hex_rgb(c32),
            ColorRef::Swatch(id) => swatches
                .get(id)
                .map(|s| format!("🔗 {}", s.name))
                .unwrap_or_else(|| "🔗 Swatch".to_string()),
        };
        egui::ComboBox::from_id_salt(("color_ref_swatch", label, ui.next_auto_id()))
            .width(105.0)
            .selected_text(RichText::new(tag).size(11.0))
            .show_ui(ui, |ui| {
                let mut sorted: Vec<&ColorSwatch> = swatches.values().collect();
                sorted.sort_by(|a, b| a.name.cmp(&b.name));
                for sw in sorted {
                    if ui
                        .selectable_label(*color_ref == ColorRef::Swatch(sw.id), &sw.name)
                        .clicked()
                    {
                        *color_ref = ColorRef::Swatch(sw.id);
                        changed = true;
                    }
                }
            });
    });
    changed
}

fn draw_bezier_ease_editor(ui: &mut Ui, tokens: &ThemeTokens, tween: &mut TweenConfig) {
    let size = vec2(150.0, 120.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let inner = rect.shrink(12.0);
    let painter = ui.painter_at(rect);

    painter.rect_filled(rect, CornerRadius::same(6), tokens.bg_panel);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, tokens.divider_color()),
        StrokeKind::Inside,
    );

    let to_screen = |pt: [f64; 2]| -> Pos2 {
        pos2(
            inner.left() + pt[0] as f32 * inner.width(),
            inner.bottom() - pt[1] as f32 * inner.height(),
        )
    };
    let from_screen = |p: Pos2| -> [f64; 2] {
        [
            f64::from(((p.x - inner.left()) / inner.width().max(1.0)).clamp(0.0, 1.0)),
            f64::from(((inner.bottom() - p.y) / inner.height().max(1.0)).clamp(-0.25, 1.25)),
        ]
    };

    let p0 = to_screen([0.0, 0.0]);
    let p1 = to_screen(tween.p1);
    let p2 = to_screen(tween.p2);
    let p3 = to_screen([1.0, 1.0]);

    // Interactive dragging of nearest control point P1 or P2.
    if (response.dragged() || response.clicked())
        && let Some(ptr) = response.interact_pointer_pos()
    {
        if ptr.distance(p1) <= ptr.distance(p2) {
            tween.p1 = from_screen(ptr);
        } else {
            tween.p2 = from_screen(ptr);
        }
    }

    // Diagonal reference line.
    painter.line_segment([p0, p3], Stroke::new(1.0, tokens.divider_color()));

    // Sample cubic Bezier curve.
    let mut curve_pts = Vec::with_capacity(25);
    for i in 0..=24 {
        let t = i as f64 / 24.0;
        let inv = 1.0 - t;
        let x = 3.0 * inv * inv * t * tween.p1[0]
            + 3.0 * inv * t * t * tween.p2[0]
            + t * t * t;
        let y = 3.0 * inv * inv * t * tween.p1[1]
            + 3.0 * inv * t * t * tween.p2[1]
            + t * t * t;
        curve_pts.push(to_screen([x, y]));
    }
    painter.add(egui::Shape::line(
        curve_pts,
        Stroke::new(2.0, tokens.tween_accent),
    ));

    // Handle arms & draggable dots.
    painter.line_segment([p0, p1], Stroke::new(1.0, tokens.text_muted));
    painter.line_segment([p3, p2], Stroke::new(1.0, tokens.text_muted));
    painter.circle_filled(p1, 5.0, tokens.accent);
    painter.circle_filled(p2, 5.0, tokens.accent);
}

fn scene_layer_ids(
    project: &Project,
    scene_idx: usize,
    layer_idx: usize,
) -> Option<(celari_model::SceneId, celari_model::LayerId)> {
    let scene = project.scenes.get(scene_idx)?;
    let layer = scene.timeline.layers.get(layer_idx)?;
    Some((scene.id, layer.id))
}
