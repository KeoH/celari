//! Unified right dock panel (`264 px` default) with `[Propiedades | Biblioteca]`
//! segmented toggle, progressive disclosure, linked ColorSwatches, visual cubic Bezier
//! easing curve editor, F8 Convert to Symbol, and audio/bitmap import.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use celari_audio::WaveformPeaks;
use celari_model::elements::{
    BitmapInstance, ColorEffect, DisplayElement, FillStyle, PathElement, StrokeStyle,
    SymbolInstance, SymbolKind, SymbolPlayback, Transform2D, TweenConfig,
};
use celari_model::ids::{
    AudioAssetId, BitmapAssetId, ColorSwatchId, ExternalLibraryId, SymbolId,
};
use celari_model::project::{BlendMode, ColorRef, ColorSwatch, FrameRate, Project};
use celari_model::{
    AddElementCommand, AddSwatchCommand, AssetStore, BreakApartSymbolInstanceCommand,
    CommandHistory, ConvertSelectionToSymbolCommand, DeleteSymbolCommand,
    DuplicateElementsCommand, ReplaceKeyframeElementsCommand, SetTweenCommand,
    UpdateElementTransformCommand, UpdateShapeStyleCommand, UpdateSwatchCommand,
};
use celari_render::{CpuRenderer, StageRenderOptions, unpremultiply_rgba8};
use celari_timeline::evaluate_scene;
use celari_vector::{EraserMode, GapCloseSize};
use egui::epaint::StrokeKind;
use egui::{
    Color32, ColorImage, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, TextureHandle,
    TextureOptions, Ui, pos2, vec2,
};
use peniko::ImageData;

use crate::shortcuts::ToolKind;
use crate::theme::{ThemeTokens, color32_to_rgba8, format_hex_rgb, rgba8_to_color32};
use crate::tools::{ToolController, element_local_bbox, selection_world_bbox};

/// Segmented tab inside the right Inspector dock panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    Propiedades,
    Biblioteca,
}

/// Item currently being dragged from the Library preview onto the Stage canvas.
#[derive(Debug, Clone)]
pub enum LibraryDragItem {
    Symbol {
        symbol_id: SymbolId,
        name: String,
        tex_id: Option<egui::TextureId>,
    },
    Bitmap {
        asset_id: BitmapAssetId,
        name: String,
        width: u32,
        height: u32,
        tex_id: Option<egui::TextureId>,
    },
}

/// A loaded external master `.clr` / `.clrlib` library opened for browsing & Authortime Sharing.
pub struct LoadedExternalLibrary {
    pub id: ExternalLibraryId,
    pub name: String,
    pub resolved_path: PathBuf,
    pub stored_path: String,
    pub project: Project,
    pub assets: AssetStore,
    pub bitmaps: HashMap<BitmapAssetId, ImageData>,
}

/// Which library is currently displayed in the Inspector's Biblioteca tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LibraryViewSource {
    #[default]
    Local,
    External(ExternalLibraryId),
}

/// Actions requested from the Inspector that require App-level asset decoding or audio updates.
#[derive(Debug, Clone, Default)]
pub struct InspectorActions {
    pub import_audio: bool,
    pub import_bitmap: bool,
    pub open_document_settings: bool,
    pub stage_resized: bool,
    pub open_external_library: bool,
    pub save_library_master: bool,
    pub import_external_symbol: Option<(ExternalLibraryId, SymbolId, bool, bool)>,
    pub import_external_palette: Option<(ExternalLibraryId, bool)>,
    pub sync_all_external_libraries: bool,
    pub sync_single_symbol: Option<SymbolId>,
    pub unlink_symbol: Option<SymbolId>,
    pub close_external_library: Option<ExternalLibraryId>,
    pub status_message: Option<String>,
    pub start_drag: Option<LibraryDragItem>,
}

/// Target channel when clicking a color swatch tile in the Library palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SwatchApplyTarget {
    #[default]
    Fill,
    Stroke,
}

/// Right Inspector state.
pub struct InspectorPanel {
    pub active_tab: InspectorTab,
    pub swatch_apply_target: SwatchApplyTarget,
    pub new_swatch_name: String,
    pub new_swatch_color: Color32,
    pub symbol_modal_open: bool,
    pub symbol_name_buf: String,
    pub symbol_kind: SymbolKind,
    pub lock_stage_aspect: bool,
    pub library_source: LibraryViewSource,
    pub external_import_linked: bool,
    pub external_search: String,
    symbol_thumbs: HashMap<SymbolId, (u64, TextureHandle)>,
    bitmap_thumbs: HashMap<BitmapAssetId, TextureHandle>,
}

impl std::fmt::Debug for InspectorPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InspectorPanel")
            .field("active_tab", &self.active_tab)
            .field("swatch_apply_target", &self.swatch_apply_target)
            .field("symbol_modal_open", &self.symbol_modal_open)
            .field("symbol_thumbs_count", &self.symbol_thumbs.len())
            .field("bitmap_thumbs_count", &self.bitmap_thumbs.len())
            .finish()
    }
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
            swatch_apply_target: SwatchApplyTarget::Fill,
            new_swatch_name: "Nuevo Color".to_string(),
            new_swatch_color: Color32::from_rgb(0x4D, 0xB6, 0xAC),
            symbol_modal_open: false,
            symbol_name_buf: "Simbolo_1".to_string(),
            symbol_kind: SymbolKind::Graphic,
            lock_stage_aspect: true,
            library_source: LibraryViewSource::Local,
            external_import_linked: true,
            external_search: String::new(),
            symbol_thumbs: HashMap::new(),
            bitmap_thumbs: HashMap::new(),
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
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
        waveforms: &HashMap<AudioAssetId, WaveformPeaks>,
        scene_idx: usize,
        layer_idx: usize,
        current_frame: u32,
    ) -> InspectorActions {
        self.show_with_visibility(
            ui,
            tokens,
            project,
            history,
            tools,
            bitmaps,
            waveforms,
            scene_idx,
            layer_idx,
            current_frame,
            true,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_with_visibility(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &mut Project,
        history: &mut CommandHistory,
        tools: &mut ToolController,
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
        waveforms: &HashMap<AudioAssetId, WaveformPeaks>,
        scene_idx: usize,
        layer_idx: usize,
        current_frame: u32,
        show_properties: bool,
        show_library: bool,
    ) -> InspectorActions {
        self.show_with_external_libraries(
            ui,
            tokens,
            project,
            history,
            tools,
            bitmaps,
            waveforms,
            &[],
            scene_idx,
            layer_idx,
            current_frame,
            show_properties,
            show_library,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_with_external_libraries(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &mut Project,
        history: &mut CommandHistory,
        tools: &mut ToolController,
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
        waveforms: &HashMap<AudioAssetId, WaveformPeaks>,
        external_libraries: &[LoadedExternalLibrary],
        scene_idx: usize,
        layer_idx: usize,
        current_frame: u32,
        show_properties: bool,
        show_library: bool,
    ) -> InspectorActions {
        let mut actions = InspectorActions::default();

        if !show_properties && !show_library {
            return actions;
        }

        if show_properties && show_library {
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
        } else if show_properties {
            self.active_tab = InspectorTab::Propiedades;
            ui.label(
                RichText::new("Propiedades")
                    .strong()
                    .size(12.5)
                    .color(tokens.text_primary),
            );
            ui.separator();
        } else {
            self.active_tab = InspectorTab::Biblioteca;
            ui.label(
                RichText::new("Biblioteca")
                    .strong()
                    .size(12.5)
                    .color(tokens.text_primary),
            );
            ui.separator();
        }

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
                        bitmaps,
                        waveforms,
                        external_libraries,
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
            let mut confirm = false;
            egui::Window::new("Convertir en Símbolo (F8)")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ui.ctx(), |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Nombre:");
                        let resp = ui.text_edit_singleline(&mut self.symbol_name_buf);
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            confirm = true;
                        }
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
                            confirm = true;
                        }
                        if ui.button("Cancelar").clicked() {
                            self.symbol_modal_open = false;
                        }
                    });
                });
            if confirm {
                if let Some((scene_id, layer_id)) =
                    scene_layer_ids(project, scene_idx, layer_idx)
                    && !tools.selected_ids.is_empty()
                {
                    let pivot = selection_world_bbox(
                        project,
                        scene_idx,
                        layer_idx,
                        current_frame,
                        &tools.selected_ids,
                    )
                    .map(|bb| [bb.center().x, bb.center().y])
                    .unwrap_or([
                        f64::from(project.settings.width) * 0.5,
                        f64::from(project.settings.height) * 0.5,
                    ]);
                    let sym_name = if self.symbol_name_buf.trim().is_empty() {
                        format!("Simbolo_{}", project.library.symbols.len() + 1)
                    } else {
                        self.symbol_name_buf.trim().to_string()
                    };
                    let cmd = ConvertSelectionToSymbolCommand::new(
                        scene_id,
                        layer_id,
                        current_frame,
                        tools.selected_ids.clone(),
                        sym_name.clone(),
                        self.symbol_kind,
                        pivot,
                    );
                    let instance_id = cmd.instance_id();
                    if history.execute(Box::new(cmd), project).is_ok() {
                        tools.select_only(instance_id);
                        tools.active_tool = ToolKind::Selection;
                        actions.status_message = Some(format!(
                            "Símbolo '{sym_name}' creado y guardado en Biblioteca"
                        ));
                    }
                }
                self.symbol_modal_open = false;
            }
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
        actions: &mut InspectorActions,
    ) {
        // 1. Selected Element Properties (Progressive Disclosure)
        if let Some(primary_id) = tools.selected_ids.first().copied() {
            section_card(ui, tokens, "SELECCIÓN", |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("{} seleccionado(s)", tools.selected_ids.len()));
                    if ui
                        .small_button("Duplicar")
                        .on_hover_text("Duplicar selección (Ctrl+D)")
                        .clicked()
                        && let Some((scene_id, layer_id)) =
                            scene_layer_ids(project, scene_idx, layer_idx)
                    {
                        let before_len = project
                            .scenes
                            .get(scene_idx)
                            .and_then(|s| s.timeline.layers.get(layer_idx))
                            .and_then(|l| l.keyframe_at(current_frame))
                            .and_then(|(_, kf)| kf.content.as_vector())
                            .map(|els| els.len())
                            .unwrap_or(0);
                        let cmd = DuplicateElementsCommand::new(
                            scene_id,
                            layer_id,
                            current_frame,
                            tools.selected_ids.clone(),
                            [24.0, 24.0],
                        );
                        if history.execute(Box::new(cmd), project).is_ok()
                            && let Some(els) = project
                                .scenes
                                .get(scene_idx)
                                .and_then(|s| s.timeline.layers.get(layer_idx))
                                .and_then(|l| l.keyframe_at(current_frame))
                                .and_then(|(_, kf)| kf.content.as_vector())
                            && els.len() > before_len
                        {
                            tools.selected_ids =
                                els[before_len..].iter().map(|e| e.id()).collect();
                            actions.status_message = Some("Selección duplicada".to_string());
                        }
                    }
                    if ui
                        .small_button("F8 Símbolo")
                        .on_hover_text("Convertir selección en Símbolo reutilizable (F8)")
                        .clicked()
                    {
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

                        // Fill toggle + color picker (works even if shape currently has no fill)
                        let mut has_fill = new_fill.is_some();
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut has_fill, "Relleno").changed() {
                                new_fill = has_fill
                                    .then_some(FillStyle::Solid(tools.settings.fill_color));
                                style_changed = true;
                            }
                            if let Some(FillStyle::Solid(ref mut fill_ref)) = new_fill {
                                style_changed |= color_ref_picker(
                                    ui,
                                    "",
                                    fill_ref,
                                    &project.library.swatches,
                                );
                            }
                        });

                        // Stroke toggle + color picker + width slider
                        let mut has_stroke = new_stroke.is_some();
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut has_stroke, "Trazo").changed() {
                                new_stroke = has_stroke.then(|| {
                                    tools.settings.build_stroke().unwrap_or_else(|| {
                                        StrokeStyle::new(tools.settings.stroke_color, 3.0)
                                    })
                                });
                                style_changed = true;
                            }
                            if let Some(ref mut st) = new_stroke {
                                style_changed |= color_ref_picker(
                                    ui,
                                    "",
                                    &mut st.color,
                                    &project.library.swatches,
                                );
                            }
                        });
                        if let Some(ref mut st) = new_stroke {
                            style_changed |= ui
                                .add(
                                    egui::Slider::new(&mut st.width, 0.5..=48.0)
                                        .text("Grosor"),
                                )
                                .changed();
                        }

                        // Close open path helper button
                        let is_closed = shape
                            .path
                            .elements
                            .iter()
                            .any(|e| matches!(e, PathElement::ClosePath));
                        if !is_closed
                            && shape.path.elements.len() >= 3
                            && ui
                                .small_button("Cerrar forma")
                                .on_hover_text("Cierra el trazado abierto para rellenarlo limpiamente")
                                .clicked()
                            && let Some((scene_id, layer_id)) =
                                scene_layer_ids(project, scene_idx, layer_idx)
                            && let Some(mut updated_els) = project
                                .scenes
                                .get(scene_idx)
                                .and_then(|s| s.timeline.layers.get(layer_idx))
                                .and_then(|l| l.keyframe_at(current_frame))
                                .and_then(|(_, kf)| kf.content.as_vector())
                                .map(|els| els.to_vec())
                        {
                            for uel in &mut updated_els {
                                if let DisplayElement::VectorObject(ug) = uel
                                    && ug.id == group.id
                                    && let Some(us) = ug.shapes.iter_mut().find(|s| s.id == shape.id)
                                {
                                    us.path.elements.push(PathElement::ClosePath);
                                    if us.fill.is_none() && tools.settings.use_fill {
                                        us.fill = Some(FillStyle::Solid(tools.settings.fill_color));
                                    }
                                }
                            }
                            let cmd = ReplaceKeyframeElementsCommand::new(
                                scene_id,
                                layer_id,
                                current_frame,
                                updated_els,
                            );
                            let _ = history.execute(Box::new(cmd), project);
                        }

                        if style_changed
                            && let Some((scene_id, layer_id)) =
                                scene_layer_ids(project, scene_idx, layer_idx)
                        {
                            // Apply to all selected vector objects.
                            let targets: Vec<(celari_model::ElementId, celari_model::ElementId)> =
                                project
                                    .scenes
                                    .get(scene_idx)
                                    .and_then(|s| s.timeline.layers.get(layer_idx))
                                    .and_then(|l| l.keyframe_at(current_frame))
                                    .and_then(|(_, kf)| kf.content.as_vector())
                                    .map(|els| {
                                        els.iter()
                                            .filter(|e| tools.selected_ids.contains(&e.id()))
                                            .filter_map(|e| match e {
                                                DisplayElement::VectorObject(g) => {
                                                    Some((g.id, g.shapes.first()?.id))
                                                }
                                                _ => None,
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                            for (gid, sid) in targets {
                                let cmd = UpdateShapeStyleCommand::new(
                                    scene_id,
                                    layer_id,
                                    current_frame,
                                    gid,
                                    sid,
                                    new_fill.clone(),
                                    new_stroke.clone(),
                                );
                                let _ = history.execute(Box::new(cmd), project);
                            }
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
                        ui.horizontal(|ui| {
                            if ui
                                .small_button("Romper (Ctrl+B)")
                                .on_hover_text("Descompone la instancia en formas vectoriales editables")
                                .clicked()
                                && let Some((scene_id, layer_id)) =
                                    scene_layer_ids(project, scene_idx, layer_idx)
                            {
                                let cmd = BreakApartSymbolInstanceCommand::new(
                                    scene_id,
                                    layer_id,
                                    current_frame,
                                    primary_id,
                                );
                                if history.execute(Box::new(cmd), project).is_ok() {
                                    tools.clear_selection();
                                    actions.status_message = Some(
                                        "Instancia de símbolo descompuesta en formas editables"
                                            .to_string(),
                                    );
                                }
                            }
                        });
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
                    ToolKind::PaintBucket => {
                        color_ref_picker(
                            ui,
                            "Relleno",
                            &mut tools.settings.fill_color,
                            &project.library.swatches,
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Cierre de huecos")
                                .size(11.0)
                                .color(tokens.text_secondary),
                        );
                        ui.horizontal_wrapped(|ui| {
                            for preset in [
                                GapCloseSize::None,
                                GapCloseSize::Small,
                                GapCloseSize::Medium,
                                GapCloseSize::Large,
                            ] {
                                ui.selectable_value(
                                    &mut tools.settings.gap_close,
                                    preset,
                                    preset.label(),
                                );
                            }
                        });
                        ui.label(
                            RichText::new(
                                "Haz clic dentro de una forma o área rodeada de trazos.",
                            )
                            .size(11.0)
                            .color(tokens.text_muted),
                        );
                    }
                    ToolKind::Pencil => {
                        ui.checkbox(
                            &mut tools.settings.auto_close_pencil,
                            "Auto-cerrar y rellenar trazos",
                        );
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
            let ratio_text = crate::document_dialog::format_aspect_ratio(
                project.settings.width,
                project.settings.height,
            );
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{}×{} px",
                        project.settings.width, project.settings.height
                    ))
                    .monospace()
                    .size(11.0)
                    .color(tokens.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(ratio_text)
                            .monospace()
                            .size(10.5)
                            .color(tokens.accent),
                    );
                });
            });

            ui.horizontal(|ui| {
                let prev_w = project.settings.width.max(16);
                let prev_h = project.settings.height.max(16);
                let ratio = f64::from(prev_w) / f64::from(prev_h);

                let w_resp = ui.add(
                    egui::DragValue::new(&mut project.settings.width)
                        .range(16..=7680)
                        .prefix("W: "),
                );
                let h_resp = ui.add(
                    egui::DragValue::new(&mut project.settings.height)
                        .range(16..=4320)
                        .prefix("H: "),
                );
                if w_resp.changed() {
                    if self.lock_stage_aspect {
                        project.settings.height = (f64::from(project.settings.width) / ratio)
                            .round()
                            .clamp(16.0, 4320.0) as u32;
                    }
                    actions.stage_resized = true;
                } else if h_resp.changed() {
                    if self.lock_stage_aspect {
                        project.settings.width = (f64::from(project.settings.height) * ratio)
                            .round()
                            .clamp(16.0, 7680.0) as u32;
                    }
                    actions.stage_resized = true;
                }

                let lock_txt = if self.lock_stage_aspect { "🔒" } else { "🔓" };
                if ui
                    .selectable_label(self.lock_stage_aspect, lock_txt)
                    .on_hover_text("Bloquear relación de aspecto")
                    .clicked()
                {
                    self.lock_stage_aspect = !self.lock_stage_aspect;
                }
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
                let mut transparent = project.settings.background_color.a == 0;
                ui.add_enabled_ui(!transparent, |ui| {
                    let mut c32 = rgba8_to_color32(project.settings.background_color);
                    if ui.color_edit_button_srgba(&mut c32).changed() {
                        project.settings.background_color = color32_to_rgba8(c32);
                    }
                    ui.label(
                        RichText::new(if transparent {
                            "Transp.".to_string()
                        } else {
                            format_hex_rgb(c32)
                        })
                        .monospace()
                        .size(11.0)
                        .color(tokens.text_secondary),
                    );
                });
                if ui
                    .checkbox(&mut transparent, "Transp.")
                    .on_hover_text("Fondo transparente para sprites / alfa")
                    .changed()
                {
                    project.settings.background_color.a = if transparent { 0 } else { 255 };
                }
            });

            ui.add_space(4.0);
            if ui
                .add_sized(
                    vec2(ui.available_width(), 24.0),
                    egui::Button::new("Configurar documento... (Ctrl+J)"),
                )
                .clicked()
            {
                actions.open_document_settings = true;
            }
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
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
        waveforms: &HashMap<AudioAssetId, WaveformPeaks>,
        external_libraries: &[LoadedExternalLibrary],
        scene_idx: usize,
        layer_idx: usize,
        current_frame: u32,
        actions: &mut InspectorActions,
    ) {
        // Ensure active LibraryViewSource still points to an open library.
        if let LibraryViewSource::External(ext_id) = self.library_source
            && !external_libraries.iter().any(|l| l.id == ext_id)
        {
            self.library_source = LibraryViewSource::Local;
        }

        // 0. Master / External Libraries Selector Card
        let has_linked_assets = project
            .library
            .symbols
            .values()
            .any(|s| s.source_link.is_some())
            || project
                .library
                .swatches
                .values()
                .any(|sw| sw.source_link.is_some());

        section_card(ui, tokens, "BIBLIOTECAS MAESTRAS", |ui| {
            let current_label = match self.library_source {
                LibraryViewSource::Local => "Biblioteca del proyecto".to_string(),
                LibraryViewSource::External(id) => external_libraries
                    .iter()
                    .find(|l| l.id == id)
                    .map(|l| format!("🔗 {}", l.name))
                    .unwrap_or_else(|| "Biblioteca del proyecto".to_string()),
            };

            egui::ComboBox::from_id_salt("celari_library_source_combo")
                .selected_text(RichText::new(current_label).size(11.5))
                .width(ui.available_width() - 4.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.library_source,
                        LibraryViewSource::Local,
                        "Biblioteca del proyecto",
                    );
                    if !external_libraries.is_empty() {
                        ui.separator();
                        for ext in external_libraries {
                            ui.selectable_value(
                                &mut self.library_source,
                                LibraryViewSource::External(ext.id),
                                format!("🔗 {}", ext.name),
                            );
                        }
                    }
                });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui
                    .small_button("+ Abrir externa...")
                    .on_hover_text("Abrir un archivo .clr o .clrlib como biblioteca maestra reutilizable")
                    .clicked()
                {
                    actions.open_external_library = true;
                }
                if ui
                    .small_button("Guardar maestra...")
                    .on_hover_text("Exportar esta biblioteca como archivo maestro (.clrlib)")
                    .clicked()
                {
                    actions.save_library_master = true;
                }
            });

            if has_linked_assets {
                ui.add_space(3.0);
                if ui
                    .add_sized(
                        vec2(ui.available_width(), 22.0),
                        egui::Button::new("↻ Sincronizar enlazados"),
                    )
                    .on_hover_text(
                        "Actualiza todos los símbolos y colores vinculados desde sus archivos maestros",
                    )
                    .clicked()
                {
                    actions.sync_all_external_libraries = true;
                }
            }
        });

        // If viewing an External Library, show its read-only asset browser instead of the local library.
        if let LibraryViewSource::External(ext_id) = self.library_source
            && let Some(ext) = external_libraries.iter().find(|l| l.id == ext_id)
        {
            self.show_external_library_browser(ui, tokens, project, ext, actions);
            return;
        }

        // 1. Visual Linked Color Palette (Swatches)
        section_card(ui, tokens, "PALETA DE COLORES", |ui| {
            // Active target toggle + live Fill / Stroke chips
            let fill_c32 = rgba8_to_color32(tools.settings.fill_color.resolve(&project.library.swatches));
            let stroke_c32 =
                rgba8_to_color32(tools.settings.stroke_color.resolve(&project.library.swatches));

            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Aplicar a:")
                        .size(11.0)
                        .color(tokens.text_secondary),
                );
                let fill_selected = self.swatch_apply_target == SwatchApplyTarget::Fill;
                if color_chip_toggle(ui, tokens, "Relleno", fill_c32, fill_selected) {
                    self.swatch_apply_target = SwatchApplyTarget::Fill;
                }
                let stroke_selected = self.swatch_apply_target == SwatchApplyTarget::Stroke;
                if color_chip_toggle(ui, tokens, "Trazo", stroke_c32, stroke_selected) {
                    self.swatch_apply_target = SwatchApplyTarget::Stroke;
                }
            });

            ui.add_space(6.0);

            let mut swatches: Vec<ColorSwatch> =
                project.library.swatches.values().cloned().collect();
            swatches.sort_by(|a, b| a.name.cmp(&b.name));

            if swatches.is_empty() {
                ui.label(
                    RichText::new("Sin colores guardados. Añade uno abajo.")
                        .size(11.0)
                        .color(tokens.text_muted),
                );
            } else {
                let tile_size = 28.0_f32;
                let spacing = 6.0_f32;
                let cols = ((ui.available_width() + spacing) / (tile_size + spacing))
                    .floor()
                    .max(4.0) as usize;

                for row in swatches.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = spacing;
                        for sw in row {
                            let c32 = rgba8_to_color32(sw.color);
                            let is_active = match self.swatch_apply_target {
                                SwatchApplyTarget::Fill => {
                                    tools.settings.fill_color == ColorRef::Swatch(sw.id)
                                }
                                SwatchApplyTarget::Stroke => {
                                    tools.settings.stroke_color == ColorRef::Swatch(sw.id)
                                }
                            };

                            let (rect, resp) =
                                ui.allocate_exact_size(vec2(tile_size, tile_size), Sense::click());
                            let painter = ui.painter_at(rect);
                            painter.rect_filled(rect, CornerRadius::same(6), c32);
                            let border = if is_active {
                                Stroke::new(2.0, tokens.accent)
                            } else if resp.hovered() {
                                Stroke::new(1.5, tokens.text_primary)
                            } else {
                                Stroke::new(1.0, tokens.divider_color())
                            };
                            painter.rect_stroke(
                                rect,
                                CornerRadius::same(6),
                                border,
                                StrokeKind::Inside,
                            );

                            let tip = format!(
                                "{} ({})\nClic: aplicar a {}\nClic derecho: editar",
                                sw.name,
                                format_hex_rgb(c32),
                                match self.swatch_apply_target {
                                    SwatchApplyTarget::Fill => "Relleno",
                                    SwatchApplyTarget::Stroke => "Trazo",
                                }
                            );
                            let resp = resp.on_hover_text(tip);

                            if resp.clicked() {
                                let is_fill = self.swatch_apply_target == SwatchApplyTarget::Fill;
                                if is_fill {
                                    tools.settings.fill_color = ColorRef::Swatch(sw.id);
                                    tools.settings.use_fill = true;
                                } else {
                                    tools.settings.stroke_color = ColorRef::Swatch(sw.id);
                                    tools.settings.use_stroke = true;
                                }
                                apply_swatch_to_selection(
                                    project,
                                    history,
                                    tools,
                                    scene_idx,
                                    layer_idx,
                                    current_frame,
                                    ColorRef::Swatch(sw.id),
                                    is_fill,
                                );
                            }

                            let mut sw_edit = sw.clone();
                            resp.context_menu(|ui| {
                                ui.set_min_width(170.0);
                                ui.label(RichText::new(&sw_edit.name).strong().size(12.0));
                                ui.horizontal(|ui| {
                                    ui.label("Color:");
                                    let mut edit_c32 = rgba8_to_color32(sw_edit.color);
                                    if ui.color_edit_button_srgba(&mut edit_c32).changed() {
                                        sw_edit.color = color32_to_rgba8(edit_c32);
                                        let _ = history.execute(
                                            Box::new(UpdateSwatchCommand::new(sw_edit.clone())),
                                            project,
                                        );
                                    }
                                    ui.label(
                                        RichText::new(format_hex_rgb(edit_c32))
                                            .monospace()
                                            .size(11.0),
                                    );
                                });
                                ui.separator();
                                if ui.button("Aplicar a Relleno").clicked() {
                                    tools.settings.fill_color = ColorRef::Swatch(sw_edit.id);
                                    tools.settings.use_fill = true;
                                    apply_swatch_to_selection(
                                        project,
                                        history,
                                        tools,
                                        scene_idx,
                                        layer_idx,
                                        current_frame,
                                        ColorRef::Swatch(sw_edit.id),
                                        true,
                                    );
                                    ui.close();
                                }
                                if ui.button("Aplicar a Trazo").clicked() {
                                    tools.settings.stroke_color = ColorRef::Swatch(sw_edit.id);
                                    tools.settings.use_stroke = true;
                                    apply_swatch_to_selection(
                                        project,
                                        history,
                                        tools,
                                        scene_idx,
                                        layer_idx,
                                        current_frame,
                                        ColorRef::Swatch(sw_edit.id),
                                        false,
                                    );
                                    ui.close();
                                }
                            });
                        }
                    });
                    ui.add_space(4.0);
                }
            }

            ui.separator();
            ui.horizontal(|ui| {
                ui.color_edit_button_srgba(&mut self.new_swatch_color);
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_swatch_name)
                        .desired_width(110.0)
                        .hint_text("Nombre"),
                );
                if ui
                    .button("+ Añadir")
                    .on_hover_text("Guardar color vinculado en la paleta")
                    .clicked()
                {
                    let swatch = ColorSwatch {
                        id: ColorSwatchId::new(),
                        name: if self.new_swatch_name.trim().is_empty() {
                            format_hex_rgb(self.new_swatch_color)
                        } else {
                            self.new_swatch_name.trim().to_string()
                        },
                        color: color32_to_rgba8(self.new_swatch_color),
                        source_link: None,
                    };
                    let _ = history.execute(Box::new(AddSwatchCommand::new(swatch)), project);
                }
            });
            if ui
                .small_button("Guardar color activo")
                .on_hover_text("Añade el color actual de Relleno/Trazo a la paleta")
                .clicked()
            {
                let active_c = match self.swatch_apply_target {
                    SwatchApplyTarget::Fill => fill_c32,
                    SwatchApplyTarget::Stroke => stroke_c32,
                };
                let swatch = ColorSwatch {
                    id: ColorSwatchId::new(),
                    name: format!("Color {}", project.library.swatches.len() + 1),
                    color: color32_to_rgba8(active_c),
                    source_link: None,
                };
                let _ = history.execute(Box::new(AddSwatchCommand::new(swatch)), project);
            }
        });

        // 2. Symbols with Live Rendered Thumbnails
        section_card(ui, tokens, "SÍMBOLOS", |ui| {
            let mut syms: Vec<(SymbolId, String, SymbolKind)> = project
                .library
                .symbols
                .values()
                .map(|s| (s.id, s.name.clone(), s.kind))
                .collect();
            syms.sort_by(|a, b| a.1.cmp(&b.1));

            // Evict thumbnails of deleted symbols.
            self.symbol_thumbs
                .retain(|id, _| project.library.symbols.contains_key(id));

            if syms.is_empty() {
                ui.label(
                    RichText::new("Usa F8 o clic derecho sobre una selección para crear un símbolo.")
                        .size(11.0)
                        .color(tokens.text_muted),
                );
            } else {
                let thumb_bg = color32_to_rgba8(tokens.bg_panel);
                for (sym_id, name, kind) in syms {
                    let tex_id = self.get_or_render_symbol_thumb(
                        ui.ctx(),
                        project,
                        bitmaps,
                        sym_id,
                        thumb_bg,
                    );
                    let kind_tag = match kind {
                        SymbolKind::Graphic => "Gráfico",
                        SymbolKind::MovieClip => "Clip",
                    };

                    egui::Frame::NONE
                        .fill(tokens.bg_panel)
                        .stroke(Stroke::new(1.0, tokens.divider_color()))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                // Visual preview thumbnail (64x48) — press & drag onto Stage to instantiate
                                let (thumb_rect, thumb_resp) = ui.allocate_exact_size(
                                    vec2(64.0, 48.0),
                                    Sense::click_and_drag(),
                                );
                                let painter = ui.painter_at(thumb_rect);
                                painter.rect_filled(
                                    thumb_rect,
                                    CornerRadius::same(4),
                                    tokens.bg_canvas,
                                );
                                if let Some(tid) = tex_id {
                                    painter.image(
                                        tid,
                                        thumb_rect.shrink(1.0),
                                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                }
                                let thumb_border = if thumb_resp.hovered() || thumb_resp.dragged() {
                                    Stroke::new(1.5, tokens.accent)
                                } else {
                                    Stroke::new(1.0, tokens.divider_color())
                                };
                                painter.rect_stroke(
                                    thumb_rect,
                                    CornerRadius::same(4),
                                    thumb_border,
                                    StrokeKind::Inside,
                                );
                                if thumb_resp.drag_started_by(egui::PointerButton::Primary) {
                                    actions.start_drag = Some(LibraryDragItem::Symbol {
                                        symbol_id: sym_id,
                                        name: name.clone(),
                                        tex_id,
                                    });
                                }
                                thumb_resp
                                    .on_hover_cursor(egui::CursorIcon::Grab)
                                    .on_hover_text("Arrastra al escenario para colocar una instancia");

                                ui.vertical(|ui| {
                                    let link_info = project
                                        .library
                                        .symbols
                                        .get(&sym_id)
                                        .and_then(|s| s.source_link.as_ref())
                                        .map(|link| {
                                            project
                                                .library
                                                .external_library(link.library_id)
                                                .map(|lib| format!("{} ({})", lib.name, lib.path))
                                                .unwrap_or_else(|| "Biblioteca externa".to_string())
                                        });
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&name)
                                                .strong()
                                                .size(12.0)
                                                .color(tokens.text_primary),
                                        );
                                        if let Some(ref info) = link_info {
                                            ui.label(
                                                RichText::new("🔗")
                                                    .size(11.0)
                                                    .color(tokens.accent),
                                            )
                                            .on_hover_text(format!("Enlazado a: {info}"));
                                        }
                                    });
                                    ui.label(
                                        RichText::new(kind_tag)
                                            .size(10.5)
                                            .color(tokens.text_muted),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui
                                            .small_button("Instanciar")
                                            .on_hover_text(
                                                "Colocar una nueva instancia en el escenario",
                                            )
                                            .clicked()
                                            && let Some((scene_id, layer_id)) =
                                                scene_layer_ids(project, scene_idx, layer_idx)
                                        {
                                            let (px, py) = next_instance_position(
                                                project,
                                                scene_idx,
                                                layer_idx,
                                                current_frame,
                                            );
                                            let inst = SymbolInstance {
                                                id: celari_model::ElementId::new(),
                                                symbol_id: sym_id,
                                                transform: Transform2D {
                                                    x: px,
                                                    y: py,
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
                                                tools.active_tool = ToolKind::Selection;
                                                actions.status_message = Some(format!(
                                                    "Instancia de '{name}' añadida al escenario"
                                                ));
                                            }
                                        }
                                        if link_info.is_some() {
                                            if ui
                                                .small_button("↻")
                                                .on_hover_text(
                                                    "Sincronizar este símbolo desde su biblioteca maestra",
                                                )
                                                .clicked()
                                            {
                                                actions.sync_single_symbol = Some(sym_id);
                                            }
                                            if ui
                                                .small_button("⊘")
                                                .on_hover_text(
                                                    "Desvincular de la biblioteca maestra (hacer local)",
                                                )
                                                .clicked()
                                            {
                                                actions.unlink_symbol = Some(sym_id);
                                            }
                                        }
                                        if ui
                                            .small_button("×")
                                            .on_hover_text("Eliminar símbolo de la Biblioteca")
                                            .clicked()
                                        {
                                            let _ = history.execute(
                                                Box::new(DeleteSymbolCommand::new(sym_id)),
                                                project,
                                            );
                                        }
                                    });
                                });
                            });
                        });
                    ui.add_space(4.0);
                }
            }
        });

        // 3. Audio Assets with Mini Waveform Previews
        section_card(ui, tokens, "AUDIO", |ui| {
            if ui.button("Importar Audio (WAV/MP3/OGG/FLAC)...").clicked() {
                actions.import_audio = true;
            }
            let mut audio_list: Vec<_> = project.library.audio_assets.values().cloned().collect();
            audio_list.sort_by(|a, b| a.name.cmp(&b.name));
            if !audio_list.is_empty() {
                ui.add_space(4.0);
            }
            for meta in audio_list {
                egui::Frame::NONE
                    .fill(tokens.bg_panel)
                    .stroke(Stroke::new(1.0, tokens.divider_color()))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("♪ {}", meta.name))
                                .strong()
                                .size(11.5)
                                .color(tokens.text_primary),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{:.2}s · {} Hz · {} ch",
                                meta.duration_secs, meta.sample_rate, meta.channels
                            ))
                            .size(10.5)
                            .color(tokens.text_muted),
                        );
                        ui.add_space(3.0);
                        paint_audio_waveform_preview(ui, tokens, waveforms.get(&meta.id));
                    });
                ui.add_space(4.0);
            }
        });

        // 4. Bitmap Assets with Image Thumbnails
        section_card(ui, tokens, "IMÁGENES / BITMAPS", |ui| {
            if ui.button("Importar Imagen (BMP/PPM)...").clicked() {
                actions.import_bitmap = true;
            }
            self.bitmap_thumbs
                .retain(|id, _| project.library.bitmap_assets.contains_key(id));

            let mut imgs: Vec<_> = project.library.bitmap_assets.values().cloned().collect();
            imgs.sort_by(|a, b| a.name.cmp(&b.name));
            if !imgs.is_empty() {
                ui.add_space(4.0);
            }
            for meta in imgs {
                let tex_id = self.get_or_load_bitmap_thumb(ui.ctx(), meta.id, bitmaps);
                egui::Frame::NONE
                    .fill(tokens.bg_panel)
                    .stroke(Stroke::new(1.0, tokens.divider_color()))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (thumb_rect, thumb_resp) = ui.allocate_exact_size(
                                vec2(64.0, 48.0),
                                Sense::click_and_drag(),
                            );
                            let painter = ui.painter_at(thumb_rect);
                            painter.rect_filled(
                                thumb_rect,
                                CornerRadius::same(4),
                                tokens.bg_canvas,
                            );
                            if let Some(tid) = tex_id {
                                let fit = aspect_fit_rect(
                                    thumb_rect.shrink(2.0),
                                    meta.width as f32,
                                    meta.height as f32,
                                );
                                painter.image(
                                    tid,
                                    fit,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                            let thumb_border = if thumb_resp.hovered() || thumb_resp.dragged() {
                                Stroke::new(1.5, tokens.accent)
                            } else {
                                Stroke::new(1.0, tokens.divider_color())
                            };
                            painter.rect_stroke(
                                thumb_rect,
                                CornerRadius::same(4),
                                thumb_border,
                                StrokeKind::Inside,
                            );
                            if thumb_resp.drag_started_by(egui::PointerButton::Primary) {
                                actions.start_drag = Some(LibraryDragItem::Bitmap {
                                    asset_id: meta.id,
                                    name: meta.name.clone(),
                                    width: meta.width,
                                    height: meta.height,
                                    tex_id,
                                });
                            }
                            thumb_resp
                                .on_hover_cursor(egui::CursorIcon::Grab)
                                .on_hover_text("Arrastra al escenario para colocar la imagen");

                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(&meta.name)
                                        .strong()
                                        .size(11.5)
                                        .color(tokens.text_primary),
                                );
                                ui.label(
                                    RichText::new(format!("{}×{} px", meta.width, meta.height))
                                        .size(10.5)
                                        .color(tokens.text_muted),
                                );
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
                                        tools.active_tool = ToolKind::Selection;
                                    }
                                }
                            });
                        });
                    });
                ui.add_space(4.0);
            }
        });
    }

    fn show_external_library_browser(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &Project,
        ext: &LoadedExternalLibrary,
        actions: &mut InspectorActions,
    ) {
        section_card(ui, tokens, "EXPLORADOR MAESTRO", |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(&ext.name)
                        .strong()
                        .size(12.0)
                        .color(tokens.accent),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("Cerrar")
                        .on_hover_text("Cerrar esta biblioteca externa de la vista")
                        .clicked()
                    {
                        actions.close_external_library = Some(ext.id);
                    }
                });
            });

            ui.label(
                RichText::new(&ext.stored_path)
                    .monospace()
                    .size(10.0)
                    .color(tokens.text_muted),
            );
            ui.add_space(4.0);

            ui.checkbox(&mut self.external_import_linked, "Importar enlazado (Maestra)")
                .on_hover_text(
                    "Si está activo, el símbolo importado guarda enlace a este archivo maestro para poder sincronizar cambios futuros.",
                );

            ui.add_space(4.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.external_search)
                    .desired_width(ui.available_width())
                    .hint_text("Buscar símbolo..."),
            );

            if !ext.project.library.swatches.is_empty() {
                ui.add_space(4.0);
                if ui
                    .small_button(format!(
                        "Importar paleta de colores ({})",
                        ext.project.library.swatches.len()
                    ))
                    .on_hover_text(
                        "Importa todas las muestras de color de esta biblioteca maestra al proyecto actual",
                    )
                    .clicked()
                {
                    actions.import_external_palette =
                        Some((ext.id, self.external_import_linked));
                }
            }
        });

        section_card(ui, tokens, "SÍMBOLOS EN MAESTRA", |ui| {
            let query = self.external_search.trim().to_lowercase();
            let mut syms: Vec<(SymbolId, String, SymbolKind)> = ext
                .project
                .library
                .symbols
                .values()
                .filter(|s| query.is_empty() || s.name.to_lowercase().contains(&query))
                .map(|s| (s.id, s.name.clone(), s.kind))
                .collect();
            syms.sort_by(|a, b| a.1.cmp(&b.1));

            if syms.is_empty() {
                ui.label(
                    RichText::new("No hay símbolos que coincidan en esta biblioteca.")
                        .size(11.0)
                        .color(tokens.text_muted),
                );
                return;
            }

            let linked_lib_id = project
                .library
                .external_libraries
                .iter()
                .find(|l| l.id == ext.id || l.path == ext.stored_path)
                .map(|l| l.id);

            for (sym_id, name, kind) in syms {
                let already_linked = linked_lib_id
                    .and_then(|lid| project.library.find_linked_symbol(lid, sym_id))
                    .is_some();
                let kind_tag = match kind {
                    SymbolKind::Graphic => "Gráfico",
                    SymbolKind::MovieClip => "Clip",
                };

                egui::Frame::NONE
                    .fill(tokens.bg_panel)
                    .stroke(Stroke::new(1.0, tokens.divider_color()))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(&name)
                                    .strong()
                                    .size(12.0)
                                    .color(tokens.text_primary),
                            );
                            if already_linked {
                                ui.label(
                                    RichText::new("🔗 Enlazado")
                                        .size(10.0)
                                        .color(tokens.accent),
                                );
                            }
                        });
                        ui.label(
                            RichText::new(kind_tag)
                                .size(10.5)
                                .color(tokens.text_muted),
                        );
                        ui.horizontal(|ui| {
                            if ui
                                .small_button("Importar")
                                .on_hover_text(
                                    "Importa el símbolo (y sus dependencias) a la biblioteca del proyecto",
                                )
                                .clicked()
                            {
                                actions.import_external_symbol = Some((
                                    ext.id,
                                    sym_id,
                                    self.external_import_linked,
                                    false,
                                ));
                            }
                            if ui
                                .small_button("+ Escenario")
                                .on_hover_text(
                                    "Importa el símbolo y coloca una instancia en la escena actual",
                                )
                                .clicked()
                            {
                                actions.import_external_symbol = Some((
                                    ext.id,
                                    sym_id,
                                    self.external_import_linked,
                                    true,
                                ));
                            }
                        });
                    });
                ui.add_space(4.0);
            }
        });
    }

    fn get_or_render_symbol_thumb(
        &mut self,
        ctx: &egui::Context,
        project: &Project,
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
        symbol_id: SymbolId,
        bg: celari_model::project::ColorRgba8,
    ) -> Option<egui::TextureId> {
        let key_hash = symbol_preview_hash(project, symbol_id, bg);
        if let Some((cached_hash, handle)) = self.symbol_thumbs.get(&symbol_id)
            && *cached_hash == key_hash
        {
            return Some(handle.id());
        }
        let img = render_symbol_thumbnail(project, symbol_id, bitmaps, 128, 96, bg)?;
        let handle = ctx.load_texture(
            format!("celari_sym_thumb_{symbol_id}"),
            img,
            TextureOptions::LINEAR,
        );
        let id = handle.id();
        self.symbol_thumbs.insert(symbol_id, (key_hash, handle));
        Some(id)
    }

    fn get_or_load_bitmap_thumb(
        &mut self,
        ctx: &egui::Context,
        asset_id: BitmapAssetId,
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
    ) -> Option<egui::TextureId> {
        if let Some(handle) = self.bitmap_thumbs.get(&asset_id) {
            return Some(handle.id());
        }
        let img_data = bitmaps.get(&asset_id)?;
        let raw = img_data.data.data();
        let expected = (img_data.width as usize)
            .saturating_mul(img_data.height as usize)
            .saturating_mul(4);
        if raw.len() < expected || img_data.width == 0 || img_data.height == 0 {
            return None;
        }
        let color_img = ColorImage::from_rgba_unmultiplied(
            [img_data.width as usize, img_data.height as usize],
            &raw[..expected],
        );
        let handle = ctx.load_texture(
            format!("celari_bmp_thumb_{asset_id}"),
            color_img,
            TextureOptions::LINEAR,
        );
        let id = handle.id();
        self.bitmap_thumbs.insert(asset_id, handle);
        Some(id)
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

#[allow(clippy::too_many_arguments)]
fn apply_swatch_to_selection(
    project: &mut Project,
    history: &mut CommandHistory,
    tools: &ToolController,
    scene_idx: usize,
    layer_idx: usize,
    current_frame: u32,
    color_ref: ColorRef,
    is_fill: bool,
) {
    if tools.selected_ids.is_empty() {
        return;
    }
    let Some((scene_id, layer_id)) = scene_layer_ids(project, scene_idx, layer_idx) else {
        return;
    };
    let targets: Vec<(
        celari_model::ElementId,
        celari_model::ElementId,
        Option<FillStyle>,
        Option<StrokeStyle>,
    )> = project
        .scenes
        .get(scene_idx)
        .and_then(|s| s.timeline.layers.get(layer_idx))
        .and_then(|l| l.keyframe_at(current_frame))
        .and_then(|(_, kf)| kf.content.as_vector())
        .map(|els| {
            els.iter()
                .filter(|e| tools.selected_ids.contains(&e.id()))
                .filter_map(|e| match e {
                    DisplayElement::VectorObject(g) => {
                        let s = g.shapes.first()?;
                        Some((g.id, s.id, s.fill.clone(), s.stroke.clone()))
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    for (gid, sid, cur_fill, cur_stroke) in targets {
        let (next_fill, next_stroke) = if is_fill {
            (Some(FillStyle::Solid(color_ref)), cur_stroke)
        } else {
            let mut st = cur_stroke.unwrap_or_else(|| {
                tools
                    .settings
                    .build_stroke()
                    .unwrap_or_else(|| StrokeStyle::new(color_ref, 3.0))
            });
            st.color = color_ref;
            (cur_fill, Some(st))
        };
        let cmd = UpdateShapeStyleCommand::new(
            scene_id,
            layer_id,
            current_frame,
            gid,
            sid,
            next_fill,
            next_stroke,
        );
        let _ = history.execute(Box::new(cmd), project);
    }
}

/// Computes a non-overlapping placement position for a newly instantiated symbol,
/// starting at the stage center and cascading by `(+28, +28)` if another element is already there.
fn next_instance_position(
    project: &Project,
    scene_idx: usize,
    layer_idx: usize,
    current_frame: u32,
) -> (f64, f64) {
    let mut x = f64::from(project.settings.width) * 0.5;
    let mut y = f64::from(project.settings.height) * 0.5;
    let existing: Vec<(f64, f64)> = project
        .scenes
        .get(scene_idx)
        .and_then(|s| s.timeline.layers.get(layer_idx))
        .and_then(|l| l.keyframe_at(current_frame))
        .and_then(|(_, kf)| kf.content.as_vector())
        .map(|els| {
            els.iter()
                .filter_map(|e| e.transform().map(|t| (t.x, t.y)))
                .collect()
        })
        .unwrap_or_default();

    for _ in 0..16 {
        let occupied = existing
            .iter()
            .any(|&(ex, ey)| (ex - x).hypot(ey - y) < 12.0);
        if !occupied {
            break;
        }
        x += 28.0;
        y += 28.0;
    }
    (x, y)
}

fn color_chip_toggle(
    ui: &mut Ui,
    tokens: &ThemeTokens,
    label: &str,
    chip_color: Color32,
    selected: bool,
) -> bool {
    let desired = vec2(74.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let painter = ui.painter_at(rect);
    let bg = if selected {
        Color32::from_rgba_unmultiplied(tokens.accent.r(), tokens.accent.g(), tokens.accent.b(), 36)
    } else if resp.hovered() {
        tokens.bg_hover
    } else {
        tokens.bg_panel
    };
    let stroke = if selected {
        Stroke::new(1.2, tokens.accent)
    } else {
        Stroke::new(1.0, tokens.divider_color())
    };
    painter.rect_filled(rect, CornerRadius::same(5), bg);
    painter.rect_stroke(rect, CornerRadius::same(5), stroke, StrokeKind::Inside);

    let chip_rect = Rect::from_min_size(pos2(rect.left() + 6.0, rect.center().y - 6.0), vec2(12.0, 12.0));
    painter.rect_filled(chip_rect, CornerRadius::same(3), chip_color);
    painter.rect_stroke(
        chip_rect,
        CornerRadius::same(3),
        Stroke::new(1.0, tokens.divider_color()),
        StrokeKind::Inside,
    );

    let text_color = if selected {
        tokens.text_primary
    } else {
        tokens.text_secondary
    };
    painter.text(
        pos2(chip_rect.right() + 6.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(11.0),
        text_color,
    );
    resp.clicked()
}

fn aspect_fit_rect(bounds: Rect, src_w: f32, src_h: f32) -> Rect {
    if src_w <= 0.0 || src_h <= 0.0 || bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return bounds;
    }
    let scale = (bounds.width() / src_w).min(bounds.height() / src_h);
    let w = src_w * scale;
    let h = src_h * scale;
    Rect::from_center_size(bounds.center(), vec2(w, h))
}

fn paint_audio_waveform_preview(
    ui: &mut Ui,
    tokens: &ThemeTokens,
    peaks: Option<&WaveformPeaks>,
) {
    let w = ui.available_width().max(80.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 28.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(4), tokens.bg_canvas);
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0, tokens.divider_color()),
        StrokeKind::Inside,
    );

    let mid_y = rect.center().y;
    painter.line_segment(
        [pos2(rect.left() + 2.0, mid_y), pos2(rect.right() - 2.0, mid_y)],
        Stroke::new(1.0, tokens.divider_color()),
    );

    let Some(peaks) = peaks else {
        return;
    };
    if peaks.total_frames == 0 {
        return;
    }
    let inner = rect.shrink2(vec2(3.0, 3.0));
    let bins = (inner.width() / 2.0).floor().clamp(8.0, 120.0) as usize;
    let buckets = peaks.query_range(0, peaks.total_frames, bins);
    let half_h = inner.height() * 0.5;
    let step_x = inner.width() / bins.max(1) as f32;

    for (i, b) in buckets.iter().enumerate() {
        let x = inner.left() + (i as f32 + 0.5) * step_x;
        let y_top = mid_y - b.max.clamp(0.0, 1.0) * half_h;
        let y_bot = mid_y - b.min.clamp(-1.0, 0.0) * half_h;
        painter.line_segment(
            [pos2(x, y_top.min(mid_y - 0.5)), pos2(x, y_bot.max(mid_y + 0.5))],
            Stroke::new(1.4, tokens.audio_wave),
        );
    }
}

fn symbol_preview_hash(
    project: &Project,
    symbol_id: SymbolId,
    bg: celari_model::project::ColorRgba8,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    symbol_id.hash(&mut hasher);
    bg.r.hash(&mut hasher);
    bg.g.hash(&mut hasher);
    bg.b.hash(&mut hasher);
    bg.a.hash(&mut hasher);
    if let Some(sym) = project.library.symbols.get(&symbol_id) {
        format!("{sym:?}").hash(&mut hasher);
    }
    let mut sw: Vec<_> = project.library.swatches.values().collect();
    sw.sort_by_key(|s| s.id);
    for s in sw {
        s.id.hash(&mut hasher);
        s.color.r.hash(&mut hasher);
        s.color.g.hash(&mut hasher);
        s.color.b.hash(&mut hasher);
        s.color.a.hash(&mut hasher);
    }
    hasher.finish()
}

/// Renders a crisp, aspect-fitted CPU preview thumbnail of a library [`Symbol`] at frame 0.
pub(crate) fn render_symbol_thumbnail(
    project: &Project,
    symbol_id: SymbolId,
    bitmaps: &HashMap<BitmapAssetId, ImageData>,
    thumb_w: u32,
    thumb_h: u32,
    bg: celari_model::project::ColorRgba8,
) -> Option<ColorImage> {
    if !project.library.symbols.contains_key(&symbol_id) || thumb_w == 0 || thumb_h == 0 {
        return None;
    }

    let inst = SymbolInstance {
        id: celari_model::ElementId::new(),
        symbol_id,
        transform: Transform2D::IDENTITY,
        color_effect: ColorEffect::default(),
        playback: SymbolPlayback::SingleFrame { frame: 0 },
        first_frame: 0,
        blend_mode: BlendMode::Normal,
    };
    let inst_el = DisplayElement::SymbolInstance(inst);
    let local_bb = element_local_bbox(&inst_el, project);

    let mut temp = Project::new_default();
    temp.settings.width = thumb_w;
    temp.settings.height = thumb_h;
    temp.settings.background_color = bg;
    temp.library = project.library.clone();
    if let Some(kf) = temp.scenes[0].timeline.layers[0].keyframes.get_mut(&0) {
        kf.content = celari_model::timeline::KeyframeContent::Vector(vec![inst_el]);
    }

    let mut eval = evaluate_scene(&temp, 0, 0).ok()?;

    let pad = 8.0;
    let avail_w = (f64::from(thumb_w) - pad * 2.0).max(8.0);
    let avail_h = (f64::from(thumb_h) - pad * 2.0).max(8.0);
    let src_w = local_bb.width().max(1.0);
    let src_h = local_bb.height().max(1.0);
    let scale = (avail_w / src_w).min(avail_h / src_h).clamp(1e-3, 100.0);
    let cx = local_bb.center().x;
    let cy = local_bb.center().y;

    let fit_affine = kurbo::Affine::translate((f64::from(thumb_w) * 0.5, f64::from(thumb_h) * 0.5))
        * kurbo::Affine::scale(scale)
        * kurbo::Affine::translate((-cx, -cy));
    eval.camera_transform = fit_affine;

    let mut options = StageRenderOptions::editor_default();
    options.target_width = Some(thumb_w);
    options.target_height = Some(thumb_h);
    options.pasteboard_color = Some(bg);
    options.stage_border = None;

    let mut cpu = CpuRenderer::new(thumb_w, thumb_h).ok()?;
    let mut pixels = cpu
        .render_to_premul_rgba8_with_swatches(
            &eval,
            None,
            Some(bitmaps),
            Some(&project.library.swatches),
            &options,
        )
        .ok()?;
    unpremultiply_rgba8(&mut pixels);
    Some(ColorImage::from_rgba_unmultiplied(
        [thumb_w as usize, thumb_h as usize],
        &pixels,
    ))
}
