//! Interactive Stage viewport embedded in the central `egui_dock` tab.
//!
//! Renders `EvaluatedScene` + `OnionSkinGhost`s via `celari-render` (`GpuRenderer` wgpu texture
//! when available, falling back automatically to `CpuRenderer` + `egui::TextureHandle`) and
//! overlays crisp Stage bounds, selection handles, Free Transform pivot, and live stroke previews.

use std::collections::HashMap;

use celari_model::CommandHistory;
use celari_model::elements::{DisplayElement, PathElement};
use celari_model::eval_types::OnionSkinConfig;
use celari_model::ids::{BitmapAssetId, SymbolId};
use celari_model::project::Project;
use celari_render::{CpuRenderer, GpuRenderer, StageRenderOptions, unpremultiply_rgba8};
use celari_timeline::{evaluate_onion_skin, evaluate_scene};
use egui::epaint::StrokeKind;
use egui::{Color32, ColorImage, CornerRadius, CursorIcon, Pos2, Rect, Sense, Stroke, TextureOptions, Ui, pos2, vec2};
use kurbo::Point;
use peniko::ImageData;

use crate::coords::StageViewportTransform;
use crate::shortcuts::ToolKind;
use crate::theme::ThemeTokens;
use crate::tools::{ToolController, flatten_bezpath_for_preview};

/// Context-menu action triggered by right-clicking on the Stage canvas.
#[derive(Debug, Clone)]
pub enum StageContextAction {
    ConvertToSymbol,
    DuplicateSelection,
    BreakApartSymbol,
    DeleteSelection,
    FillSelectionWithCurrentColor,
    ClearSelectionFill,
    CloseSelectedPaths,
    BringToFront,
    SendToBack,
    SelectTool(ToolKind),
    InstantiateSymbolAt { symbol_id: SymbolId, world_pos: Point },
    InsertKeyframe,
    InsertBlankKeyframe,
    ToggleOnionSkin,
    OpenDocumentSettings,
}

/// Output of `StageViewport::show`.
#[derive(Debug, Default)]
pub struct StageShowResult {
    pub modified: bool,
    pub context_action: Option<StageContextAction>,
    pub dropped_library_at: Option<Point>,
}

enum ViewportBackend {
    Gpu {
        renderer: GpuRenderer,
        device: wgpu::Device,
        render_state_renderer: std::sync::Arc<egui::epaint::mutex::RwLock<egui_wgpu::Renderer>>,
        wgpu_texture: wgpu::Texture,
        wgpu_view: wgpu::TextureView,
        tex_id: egui::TextureId,
        width: u32,
        height: u32,
    },
    Cpu {
        renderer: CpuRenderer,
        tex_handle: Option<egui::TextureHandle>,
    },
}

/// Interactive Stage viewport state and renderer backend.
pub struct StageViewport {
    pub coords: StageViewportTransform,
    pub has_fitted_initially: bool,
    pub clip_to_stage: bool,
    context_menu_world_pt: Point,
    backend: ViewportBackend,
}

impl StageViewport {
    /// Initializes the viewport with `GpuRenderer` if `egui_wgpu::RenderState` is available,
    /// falling back gracefully to `CpuRenderer` in headless or software environments.
    pub fn new(
        wgpu_state: Option<&egui_wgpu::RenderState>,
        stage_width: u32,
        stage_height: u32,
    ) -> Self {
        let coords = StageViewportTransform::new(stage_width, stage_height);

        if let Some(rs) = wgpu_state {
            match GpuRenderer::new_from_wgpu(rs.device.clone(), rs.queue.clone(), 64, 64) {
                Ok(renderer) => {
                    let init_w = 256u32;
                    let init_h = 256u32;
                    let (wgpu_texture, wgpu_view) =
                        create_viewport_wgpu_texture(&rs.device, init_w, init_h);
                    let tex_id = rs.renderer.write().register_native_texture(
                        &rs.device,
                        &wgpu_view,
                        wgpu::FilterMode::Linear,
                    );
                    return Self {
                        coords,
                        has_fitted_initially: false,
                        clip_to_stage: false,
                        context_menu_world_pt: Point::new(
                            f64::from(stage_width) * 0.5,
                            f64::from(stage_height) * 0.5,
                        ),
                        backend: ViewportBackend::Gpu {
                            renderer,
                            device: rs.device.clone(),
                            render_state_renderer: rs.renderer.clone(),
                            wgpu_texture,
                            wgpu_view,
                            tex_id,
                            width: init_w,
                            height: init_h,
                        },
                    };
                }
                Err(err) => {
                    tracing::warn!("GPU viewport unavailable ({err}); falling back to CpuRenderer");
                }
            }
        }

        let cpu = CpuRenderer::new(64, 64).expect("64x64 CpuRenderer allocation cannot fail");
        Self {
            coords,
            has_fitted_initially: false,
            clip_to_stage: false,
            context_menu_world_pt: Point::new(
                f64::from(stage_width) * 0.5,
                f64::from(stage_height) * 0.5,
            ),
            backend: ViewportBackend::Cpu {
                renderer: cpu,
                tex_handle: None,
            },
        }
    }

    pub fn is_gpu_active(&self) -> bool {
        matches!(self.backend, ViewportBackend::Gpu { .. })
    }

    /// Renders the Stage, handles zoom/pan & pointer tool input, and paints crisp UI overlays.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &mut Project,
        history: &mut CommandHistory,
        tools: &mut ToolController,
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
        scene_idx: usize,
        active_layer_idx: usize,
        current_frame: u32,
        onion_skin: &OnionSkinConfig,
        space_pan_held: bool,
        is_playing: bool,
        library_drag_active: bool,
    ) -> StageShowResult {
        let mut modified = false;
        let mut context_action: Option<StageContextAction> = None;
        let mut dropped_library_at: Option<Point> = None;
        let avail_rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(avail_rect, Sense::click_and_drag());
        let rect = response.rect;

        self.coords.update_metrics(
            rect,
            ui.ctx().pixels_per_point(),
            project.settings.width,
            project.settings.height,
        );

        if !self.has_fitted_initially && rect.width() > 32.0 && rect.height() > 32.0 {
            self.coords.fit_stage(28.0);
            self.has_fitted_initially = true;
        }

        // Handle smooth cursor-centered zoom (scroll wheel / pinch).
        let hovered_pos = ui.input(|i| i.pointer.hover_pos());
        if response.hovered() {
            let (scroll_y, zoom_delta) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            if (zoom_delta - 1.0).abs() > 1e-4
                && let Some(cursor) = hovered_pos
            {
                self.coords.zoom_at_screen_pos(f64::from(zoom_delta), cursor);
            } else if scroll_y.abs() > 0.1
                && let Some(cursor) = hovered_pos
            {
                let factor = (1.0 + f64::from(scroll_y) * 0.0018).clamp(0.75, 1.35);
                self.coords.zoom_at_screen_pos(factor, cursor);
            }
        }

        // Handle Pan via Space + drag or Middle Mouse Button drag (Audit C-03).
        let middle_down = ui.input(|i| i.pointer.middle_down());
        let panning = space_pan_held || middle_down;
        if panning && response.hovered() {
            ui.ctx().set_cursor_icon(if response.dragged() {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Grab
            });
        }

        if panning && response.dragged() {
            self.coords.pan_by_screen_delta(response.drag_delta());
        } else if library_drag_active {
            if let Some(pos) = ui.input(|i| i.pointer.latest_pos())
                && rect.contains(pos)
                && ui.input(|i| i.pointer.primary_released() || !i.pointer.primary_down())
            {
                dropped_library_at = Some(self.coords.screen_to_stage(pos));
            }
        } else if !is_playing && !panning {
            let shift = ui.input(|i| i.modifiers.shift);
            let now_secs = ui.input(|i| i.time);
            let tol = self.coords.screen_tolerance_to_stage(8.0);

            if response.drag_started()
                || (response.is_pointer_button_down_on()
                    && ui.input(|i| i.pointer.primary_pressed()))
            {
                if let Some(pos) = response.interact_pointer_pos().or(hovered_pos)
                    && rect.contains(pos)
                {
                    let world_pt = self.coords.screen_to_stage(pos);
                    modified |= tools.on_pointer_down(
                        world_pt,
                        shift,
                        tol,
                        project,
                        history,
                        scene_idx,
                        active_layer_idx,
                        current_frame,
                        now_secs,
                    );
                }
            }

            if response.dragged_by(egui::PointerButton::Primary)
                && let Some(pos) = response.interact_pointer_pos().or(hovered_pos)
            {
                let world_pt = self.coords.screen_to_stage(pos);
                tools.on_pointer_drag(
                    world_pt,
                    shift,
                    project,
                    scene_idx,
                    active_layer_idx,
                    current_frame,
                    now_secs,
                );
            }

            if response.drag_stopped_by(egui::PointerButton::Primary)
                || (tools.is_dragging() && ui.input(|i| i.pointer.primary_released()))
            {
                match tools.on_pointer_up(
                    shift,
                    project,
                    history,
                    scene_idx,
                    active_layer_idx,
                    current_frame,
                ) {
                    Ok(changed) => modified |= changed,
                    Err(err) => tracing::warn!("tool command failed: {err}"),
                }
            }

            if response.hovered()
                && !tools.is_dragging()
                && let Some(pos) = hovered_pos
            {
                let world_pt = self.coords.screen_to_stage(pos);
                tools.on_hover(world_pt, tol, project, scene_idx, active_layer_idx, current_frame);
            }

            // Right-click selects the hovered element if it is not already part of the selection,
            // and records the world position for the context menu.
            if ui.input(|i| i.pointer.secondary_pressed())
                && let Some(pos) = hovered_pos
                && rect.contains(pos)
            {
                let world_pt = self.coords.screen_to_stage(pos);
                self.context_menu_world_pt = world_pt;
                if let Some(hit_id) =
                    tools.hit_test_at(world_pt, tol, project, scene_idx, active_layer_idx, current_frame)
                {
                    if !tools.selected_ids.contains(&hit_id) {
                        tools.select_only(hit_id);
                    }
                } else {
                    tools.clear_selection();
                }
            }
        }

        // Context-aware right-click menu on the Stage canvas.
        let ctx_world_pt = self.context_menu_world_pt;
        response.context_menu(|ui| {
            ui.set_min_width(210.0);
            let active_els = project
                .scenes
                .get(scene_idx)
                .and_then(|s| s.timeline.layers.get(active_layer_idx))
                .and_then(|l| l.keyframe_at(current_frame))
                .and_then(|(_, kf)| kf.content.as_vector());

            let has_selection = !tools.selected_ids.is_empty();
            if has_selection {
                let mut has_vector = false;
                let mut has_open_vector = false;
                let mut has_symbol = false;
                if let Some(els) = active_els {
                    for el in els {
                        if !tools.selected_ids.contains(&el.id()) {
                            continue;
                        }
                        match el {
                            DisplayElement::VectorObject(g) => {
                                has_vector = true;
                                if g.shapes.iter().any(|s| {
                                    s.path.elements.len() >= 3
                                        && !s
                                            .path
                                            .elements
                                            .iter()
                                            .any(|e| matches!(e, PathElement::ClosePath))
                                }) {
                                    has_open_vector = true;
                                }
                            }
                            DisplayElement::SymbolInstance(_) => {
                                has_symbol = true;
                            }
                            _ => {}
                        }
                    }
                }

                if ui
                    .add(egui::Button::new("Convertir en Símbolo...").shortcut_text("F8"))
                    .clicked()
                {
                    context_action = Some(StageContextAction::ConvertToSymbol);
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("Duplicar").shortcut_text("Ctrl+D"))
                    .clicked()
                {
                    context_action = Some(StageContextAction::DuplicateSelection);
                    ui.close();
                }
                if has_symbol
                    && ui
                        .add(egui::Button::new("Romper símbolo").shortcut_text("Ctrl+B"))
                        .clicked()
                {
                    context_action = Some(StageContextAction::BreakApartSymbol);
                    ui.close();
                }

                if has_vector {
                    ui.separator();
                    if ui.button("Rellenar con color actual").clicked() {
                        context_action = Some(StageContextAction::FillSelectionWithCurrentColor);
                        ui.close();
                    }
                    if ui.button("Quitar relleno").clicked() {
                        context_action = Some(StageContextAction::ClearSelectionFill);
                        ui.close();
                    }
                    if has_open_vector && ui.button("Cerrar forma").clicked() {
                        context_action = Some(StageContextAction::CloseSelectedPaths);
                        ui.close();
                    }
                }

                ui.separator();
                ui.menu_button("Ordenar", |ui| {
                    if ui.button("Traer al frente").clicked() {
                        context_action = Some(StageContextAction::BringToFront);
                        ui.close();
                    }
                    if ui.button("Enviar al fondo").clicked() {
                        context_action = Some(StageContextAction::SendToBack);
                        ui.close();
                    }
                });
                if ui
                    .add(egui::Button::new("Transformación Libre").shortcut_text("Q"))
                    .clicked()
                {
                    context_action = Some(StageContextAction::SelectTool(ToolKind::FreeTransform));
                    ui.close();
                }
                if has_vector
                    && ui
                        .add(egui::Button::new("Editar nodos Bézier").shortcut_text("A"))
                        .clicked()
                {
                    context_action = Some(StageContextAction::SelectTool(ToolKind::Subselection));
                    ui.close();
                }

                ui.separator();
                if ui
                    .add(egui::Button::new("Eliminar").shortcut_text("Supr"))
                    .clicked()
                {
                    context_action = Some(StageContextAction::DeleteSelection);
                    ui.close();
                }
            } else {
                // Empty canvas context menu
                let mut syms: Vec<(SymbolId, String)> = project
                    .library
                    .symbols
                    .values()
                    .map(|s| (s.id, s.name.clone()))
                    .collect();
                syms.sort_by(|a, b| a.1.cmp(&b.1));
                if !syms.is_empty() {
                    ui.menu_button("Instanciar símbolo aquí", |ui| {
                        for (sym_id, name) in syms {
                            if ui.button(&name).clicked() {
                                context_action = Some(StageContextAction::InstantiateSymbolAt {
                                    symbol_id: sym_id,
                                    world_pos: ctx_world_pt,
                                });
                                ui.close();
                            }
                        }
                    });
                    ui.separator();
                }

                if active_els.is_some_and(|els| !els.is_empty())
                    && ui.button("Seleccionar todo").clicked()
                {
                    tools.select_all(project, scene_idx, active_layer_idx, current_frame);
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("Insertar fotograma clave").shortcut_text("F6"))
                    .clicked()
                {
                    context_action = Some(StageContextAction::InsertKeyframe);
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("Insertar fotograma clave vacío").shortcut_text("F7"))
                    .clicked()
                {
                    context_action = Some(StageContextAction::InsertBlankKeyframe);
                    ui.close();
                }
                ui.separator();
                if ui.button("Ajustar escenario").clicked() {
                    self.coords.fit_stage(28.0);
                    ui.close();
                }
                if ui.button("Zoom al 100%").clicked() {
                    self.coords.reset_100();
                    ui.close();
                }
                if ui
                    .add(egui::Button::new("Alternar Papel Cebolla").shortcut_text("Alt+O"))
                    .clicked()
                {
                    context_action = Some(StageContextAction::ToggleOnionSkin);
                    ui.close();
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Propiedades del documento...").shortcut_text("Ctrl+J"))
                    .clicked()
                {
                    context_action = Some(StageContextAction::OpenDocumentSettings);
                    ui.close();
                }
            }
        });

        // Render EvaluatedScene + OnionSkinGhosts into GPU or CPU viewport texture.
        let tex_id = self.render_scene_texture(
            ui.ctx(),
            tokens,
            project,
            bitmaps,
            scene_idx,
            current_frame,
            onion_skin,
        );

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, tokens.bg_canvas);

        let stage_rect = self.coords.stage_bounds_screen_rect();
        if project.settings.background_color.a < 255 {
            paint_transparency_checkerboard(&painter, stage_rect.intersect(rect));
        }

        if let Some(tid) = tex_id {
            painter.image(
                tid,
                rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        // Crisp 1px stage bounds & tool overlays drawn in logical screen space.
        painter.rect_stroke(
            stage_rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, tokens.text_muted),
            StrokeKind::Outside,
        );

        self.paint_tool_overlays(&painter, tokens, tools, project, scene_idx, active_layer_idx, current_frame);

        if library_drag_active
            && let Some(pos) = ui.input(|i| i.pointer.latest_pos())
            && rect.contains(pos)
        {
            painter.rect_stroke(
                rect.shrink(1.0),
                CornerRadius::ZERO,
                Stroke::new(2.0, tokens.accent),
                StrokeKind::Inside,
            );
            painter.line_segment(
                [pos2(pos.x - 10.0, pos.y), pos2(pos.x + 10.0, pos.y)],
                Stroke::new(1.5, tokens.accent),
            );
            painter.line_segment(
                [pos2(pos.x, pos.y - 10.0), pos2(pos.x, pos.y + 10.0)],
                Stroke::new(1.5, tokens.accent),
            );
        }

        StageShowResult {
            modified,
            context_action,
            dropped_library_at,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_scene_texture(
        &mut self,
        ctx: &egui::Context,
        tokens: &ThemeTokens,
        project: &Project,
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
        scene_idx: usize,
        current_frame: u32,
        onion_skin: &OnionSkinConfig,
    ) -> Option<egui::TextureId> {
        let [phys_w, phys_h] = self.coords.viewport_physical_size();
        let mut eval_scene = match evaluate_scene(project, scene_idx, current_frame) {
            Ok(scene) => scene,
            Err(err) => {
                tracing::warn!("evaluate_scene failed: {err}");
                return None;
            }
        };

        let ghosts = if onion_skin.enabled {
            evaluate_onion_skin(project, scene_idx, current_frame, onion_skin).unwrap_or_default()
        } else {
            Vec::new()
        };

        let viewport_affine = self.coords.stage_to_viewport_physical_affine();
        eval_scene.camera_transform = viewport_affine * eval_scene.camera_transform;

        let mut options = StageRenderOptions::editor_default();
        options.target_width = Some(phys_w);
        options.target_height = Some(phys_h);
        options.clip_to_stage = self.clip_to_stage;
        if project.settings.background_color.a < 255 {
            options.pasteboard_color = None;
            options.draw_stage_background = project.settings.background_color.a > 0;
        } else {
            options.pasteboard_color = Some(tokens.pasteboard_rgba8());
            options.draw_stage_background = true;
        }
        options.stage_border = None;

        let onion_slice = (!ghosts.is_empty()).then_some(ghosts.as_slice());

        match &mut self.backend {
            ViewportBackend::Gpu {
                renderer,
                device,
                render_state_renderer,
                wgpu_texture,
                wgpu_view,
                tex_id,
                width,
                height,
            } => {
                if *width != phys_w || *height != phys_h {
                    let (new_tex, new_view) = create_viewport_wgpu_texture(device, phys_w, phys_h);
                    *wgpu_texture = new_tex;
                    *wgpu_view = new_view;
                    *width = phys_w;
                    *height = phys_h;
                    render_state_renderer
                        .write()
                        .update_egui_texture_from_wgpu_texture(
                            device,
                            wgpu_view,
                            wgpu::FilterMode::Linear,
                            *tex_id,
                        );
                }

                if let Err(err) = renderer.render_to_texture_view_with_swatches(
                    wgpu_view,
                    phys_w,
                    phys_h,
                    &eval_scene,
                    onion_slice,
                    Some(bitmaps),
                    Some(&project.library.swatches),
                    &options,
                ) {
                    tracing::error!("GPU stage render failed: {err}");
                    return None;
                }
                Some(*tex_id)
            }
            ViewportBackend::Cpu {
                renderer,
                tex_handle,
            } => {
                let mut pixels = match renderer.render_to_premul_rgba8_with_swatches(
                    &eval_scene,
                    onion_slice,
                    Some(bitmaps),
                    Some(&project.library.swatches),
                    &options,
                ) {
                    Ok(p) => p,
                    Err(err) => {
                        tracing::error!("CPU stage render failed: {err}");
                        return None;
                    }
                };
                unpremultiply_rgba8(&mut pixels);
                let img =
                    ColorImage::from_rgba_unmultiplied([phys_w as usize, phys_h as usize], &pixels);
                let handle = tex_handle.get_or_insert_with(|| {
                    ctx.load_texture("celari_stage_cpu", img.clone(), TextureOptions::LINEAR)
                });
                handle.set(img, TextureOptions::LINEAR);
                Some(handle.id())
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_tool_overlays(
        &self,
        painter: &egui::Painter,
        tokens: &ThemeTokens,
        tools: &ToolController,
        project: &Project,
        scene_idx: usize,
        active_layer_idx: usize,
        current_frame: u32,
    ) {
        let overlay = tools.build_overlay(project, scene_idx, active_layer_idx, current_frame);
        let accent = tokens.accent;

        // Selection bounding boxes.
        for bb in &overlay.selection_bounds {
            let min = self.coords.stage_to_screen(Point::new(bb.x0, bb.y0));
            let max = self.coords.stage_to_screen(Point::new(bb.x1, bb.y1));
            let srect = Rect::from_min_max(min, max);
            painter.rect_stroke(
                srect,
                CornerRadius::ZERO,
                Stroke::new(1.2, accent),
                StrokeKind::Outside,
            );
        }

        // Hovered curve edge highlight for direct curve bending (V).
        if let Some(edge) = &overlay.hovered_edge {
            let p = self.coords.stage_to_screen(edge.point);
            painter.circle_stroke(p, 5.0, Stroke::new(1.5, accent));
        }

        // Free Transform handles & pivot point (Q).
        if let Some(ft) = &overlay.free_transform {
            let c: [Pos2; 4] = ft
                .corners_world
                .map(|p| self.coords.stage_to_screen(p));
            for i in 0..4 {
                painter.line_segment([c[i], c[(i + 1) % 4]], Stroke::new(1.2, accent));
            }
            let rot_pos = self.coords.stage_to_screen(ft.rotate_handle_world);
            let top_mid = self.coords.stage_to_screen(ft.edge_mids_world[0]);
            painter.line_segment([top_mid, rot_pos], Stroke::new(1.0, accent));
            painter.circle_filled(rot_pos, 4.5, accent);

            for pt in c {
                let hrect = Rect::from_center_size(pt, vec2(7.0, 7.0));
                painter.rect_filled(hrect, CornerRadius::same(1), Color32::WHITE);
                painter.rect_stroke(hrect, CornerRadius::same(1), Stroke::new(1.2, accent), StrokeKind::Outside);
            }
            for mid in ft.edge_mids_world {
                let mp = self.coords.stage_to_screen(mid);
                let hrect = Rect::from_center_size(mp, vec2(6.0, 6.0));
                painter.rect_filled(hrect, CornerRadius::same(1), Color32::WHITE);
                painter.rect_stroke(hrect, CornerRadius::same(1), Stroke::new(1.2, accent), StrokeKind::Outside);
            }
            // Pivot point handle.
            let piv = self.coords.stage_to_screen(ft.pivot_world);
            painter.circle_filled(piv, 5.0, Color32::WHITE);
            painter.circle_stroke(piv, 5.0, Stroke::new(1.6, accent));
        }

        // Subselection Bezier anchor & control nodes (A).
        for node in &overlay.subselection_nodes {
            let p = self.coords.stage_to_screen(node.world_pos);
            if let Some(anchor) = node.anchor_world_pos {
                let ap = self.coords.stage_to_screen(anchor);
                painter.line_segment([ap, p], Stroke::new(1.0, tokens.text_secondary));
                painter.circle_filled(p, 3.5, accent);
            } else {
                let r = Rect::from_center_size(p, vec2(6.5, 6.5));
                painter.rect_filled(r, CornerRadius::ZERO, Color32::WHITE);
                painter.rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.2, accent), StrokeKind::Outside);
            }
        }

        // Marquee rectangle.
        if let Some(mrect) = overlay.marquee_rect {
            let min = self.coords.stage_to_screen(Point::new(mrect.x0, mrect.y0));
            let max = self.coords.stage_to_screen(Point::new(mrect.x1, mrect.y1));
            let srect = Rect::from_min_max(min, max);
            painter.rect_filled(
                srect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 32),
            );
            painter.rect_stroke(srect, CornerRadius::ZERO, Stroke::new(1.0, accent), StrokeKind::Inside);
        }

        // Live Pencil polyline preview.
        if overlay.live_stroke_points.len() >= 2 {
            let pts: Vec<Pos2> = overlay
                .live_stroke_points
                .iter()
                .map(|&p| self.coords.stage_to_screen(p))
                .collect();
            painter.add(egui::Shape::line(
                pts,
                Stroke::new(
                    ((tools.settings.stroke_width * self.coords.zoom) as f32).max(1.5),
                    accent,
                ),
            ));
            if let Some(snap_pt) = overlay.live_pencil_close_snap {
                let sp = self.coords.stage_to_screen(snap_pt);
                painter.circle_filled(
                    sp,
                    6.5,
                    Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 64),
                );
                painter.circle_stroke(sp, 6.5, Stroke::new(1.8, accent));
            }
        }

        // Live Brush or Primitive path preview.
        if let Some(path) = &overlay.live_preview_path {
            let subpaths = flatten_bezpath_for_preview(path, 0.5 / self.coords.zoom.max(0.1));
            for poly in subpaths {
                if poly.len() >= 2 {
                    let pts: Vec<Pos2> =
                        poly.iter().map(|&p| self.coords.stage_to_screen(p)).collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(1.5, accent)));
                }
            }
        }

        // Live Eraser trail & tip circle.
        if !overlay.live_eraser_points.is_empty() {
            let r_px = (overlay.live_eraser_radius * self.coords.zoom) as f32;
            let pts: Vec<Pos2> = overlay
                .live_eraser_points
                .iter()
                .map(|&p| self.coords.stage_to_screen(p))
                .collect();
            if pts.len() >= 2 {
                painter.add(egui::Shape::line(
                    pts.clone(),
                    Stroke::new(2.0, tokens.onion_prev),
                ));
            }
            if let Some(&tip) = pts.last() {
                painter.circle_stroke(tip, r_px.max(3.0), Stroke::new(1.5, tokens.onion_prev));
            }
        }
    }
}

fn create_viewport_wgpu_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("celari-stage-viewport-tex"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

/// Paints a classic subtle checkerboard inside `stage_rect` to visualize transparent stage backgrounds.
fn paint_transparency_checkerboard(painter: &egui::Painter, stage_rect: Rect) {
    if !stage_rect.is_positive() {
        return;
    }
    let tile = 12.0f32;
    let light = Color32::from_rgb(0xD4, 0xD7, 0xDD);
    let dark = Color32::from_rgb(0xA8, 0xAE, 0xB8);
    painter.rect_filled(stage_rect, CornerRadius::ZERO, light);

    let cols = (stage_rect.width() / tile).ceil().min(200.0) as i32;
    let rows = (stage_rect.height() / tile).ceil().min(200.0) as i32;
    for r in 0..rows {
        let y0 = stage_rect.min.y + r as f32 * tile;
        let y1 = (y0 + tile).min(stage_rect.max.y);
        for c in 0..cols {
            if (r + c) % 2 == 0 {
                continue;
            }
            let x0 = stage_rect.min.x + c as f32 * tile;
            let x1 = (x0 + tile).min(stage_rect.max.x);
            painter.rect_filled(
                Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)),
                CornerRadius::ZERO,
                dark,
            );
        }
    }
}
