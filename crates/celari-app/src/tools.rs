//! Alpha 1 interactive vector & transform toolset dispatching mutations through `CommandHistory`.

use std::collections::HashSet;

use celari_model::{
    AddElementCommand, ColorRef, ColorRgba8, CommandHistory, DisplayElement, ElementId, FillRule,
    FillStyle, LayerId, PathElement, Project, ReplaceKeyframeElementsCommand, SceneId,
    SerializableBezPath, StrokeCap, StrokeJoin, StrokeStyle, SymbolId, SymbolPlayback, Transform2D,
    UpdateElementTransformCommand, UpdateShapeStyleCommand, VectorGroup, VectorShape,
};
use celari_vector::{
    BrushConfig, BrushSample, CurveDragOptions, EdgeHit, EraserMode, EraserStroke, GapCloseSize,
    MarqueeMode, PaintBucketAction, SpatialIndex, StabilizerConfig, StrokeStabilizer,
    deform_path_segment, ellipse_in_rect, erase_stroke_from_groups, expand_brush_stroke,
    line_path, rect_path, resolve_paint_bucket,
};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, Vec2};

use crate::shortcuts::ToolKind;

/// Shared configurable tool parameters edited in the Inspector and applied when drawing.
#[derive(Debug, Clone)]
pub struct ToolSettings {
    pub stroke_color: ColorRef,
    pub fill_color: ColorRef,
    pub use_stroke: bool,
    pub use_fill: bool,
    pub stroke_width: f64,
    pub stroke_cap: StrokeCap,
    pub stroke_join: StrokeJoin,
    pub pencil_config: StabilizerConfig,
    pub brush_config: BrushConfig,
    pub rect_corner_radius: f64,
    pub eraser_mode: EraserMode,
    pub eraser_radius: f64,
    pub gap_close: GapCloseSize,
    pub auto_close_pencil: bool,
    pub pencil_close_distance: f64,
}

impl Default for ToolSettings {
    fn default() -> Self {
        Self {
            stroke_color: ColorRef::Literal(ColorRgba8::new(0x18, 0x1B, 0x22, 255)),
            fill_color: ColorRef::Literal(ColorRgba8::new(0xE5, 0x90, 0x4D, 255)),
            use_stroke: true,
            use_fill: true,
            stroke_width: 4.0,
            stroke_cap: StrokeCap::Round,
            stroke_join: StrokeJoin::Round,
            pencil_config: StabilizerConfig::default(),
            brush_config: BrushConfig::default(),
            rect_corner_radius: 0.0,
            eraser_mode: EraserMode::Normal,
            eraser_radius: 14.0,
            gap_close: GapCloseSize::Small,
            auto_close_pencil: true,
            pencil_close_distance: 18.0,
        }
    }
}

impl ToolSettings {
    pub fn build_stroke(&self) -> Option<StrokeStyle> {
        if !self.use_stroke || self.stroke_width <= 0.0 {
            return None;
        }
        Some(StrokeStyle {
            color: self.stroke_color,
            width: self.stroke_width,
            cap: self.stroke_cap,
            join: self.stroke_join,
            miter_limit: 4.0,
        })
    }

    pub fn build_fill(&self) -> Option<FillStyle> {
        self.use_fill.then_some(FillStyle::Solid(self.fill_color))
    }
}

/// Which control point of a `PathElement` is being inspected or dragged by Subselection (`A`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodePointKind {
    Anchor,
    Control1,
    Control2,
}

/// Identifies a single Bezier anchor or handle inside a `VectorShape`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubselectionNodeRef {
    pub group_id: ElementId,
    pub shape_id: ElementId,
    pub element_index: usize,
    pub kind: NodePointKind,
}

/// Visual subselection node data projected in Stage coordinates.
#[derive(Debug, Clone, Copy)]
pub struct SubselectionNodeOverlay {
    pub node_ref: SubselectionNodeRef,
    pub world_pos: Point,
    pub anchor_world_pos: Option<Point>,
}

/// Handle kinds on the Free Transform (`Q`) bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformHandle {
    TopLeft,
    TopCenter,
    TopRight,
    MidLeft,
    MidRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
    Rotate,
    Pivot,
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimitiveKind {
    Line,
    Oval,
    Rectangle,
}

/// Overlay geometry passed from `ToolController` to `StageViewport` for crisp 2D drawing.
#[derive(Debug, Clone, Default)]
pub struct ToolOverlayData {
    pub hovered_edge: Option<EdgeHit>,
    pub marquee_rect: Option<Rect>,
    pub live_stroke_points: Vec<Point>,
    pub live_pencil_close_snap: Option<Point>,
    pub live_preview_path: Option<BezPath>,
    pub live_preview_filled: bool,
    pub live_eraser_points: Vec<Point>,
    pub live_eraser_radius: f64,
    pub selection_bounds: Vec<Rect>,
    pub free_transform: Option<FreeTransformOverlay>,
    pub subselection_nodes: Vec<SubselectionNodeOverlay>,
}

#[derive(Debug, Clone)]
pub struct FreeTransformOverlay {
    pub corners_world: [Point; 4],
    pub edge_mids_world: [Point; 4],
    pub pivot_world: Point,
    pub rotate_handle_world: Point,
}

#[derive(Debug, Clone)]
enum ActiveDrag {
    MoveElements {
        start_world: Point,
        initial: Vec<(ElementId, Transform2D)>,
        current_delta: Vec2,
    },
    BendCurve {
        group_id: ElementId,
        shape_id: ElementId,
        segment_index: usize,
        t: f64,
        start_world: Point,
        original_local_path: BezPath,
        inv_linear: Affine,
    },
    Marquee {
        start_world: Point,
        current_world: Point,
    },
    SubselectNode {
        target: SubselectionNodeRef,
        initial_elements: Vec<PathElement>,
        inv_affine: Affine,
    },
    FreeTransform {
        element_id: ElementId,
        handle: TransformHandle,
        initial: Transform2D,
        local_bbox: Rect,
        start_world: Point,
    },
    Pencil {
        stabilizer: StrokeStabilizer,
        start_world: Point,
        last_raw: Point,
        sample_count: usize,
    },
    Brush {
        samples: Vec<BrushSample>,
        last_pos: Point,
        last_time: f64,
    },
    Primitive {
        kind: PrimitiveKind,
        start_world: Point,
        current_world: Point,
        shift: bool,
    },
    Eraser {
        points: Vec<Point>,
    },
}

/// Stateful controller managing active tool, selection, hover hit-testing, and drag gestures.
#[derive(Debug)]
pub struct ToolController {
    pub active_tool: ToolKind,
    pub settings: ToolSettings,
    pub selected_ids: Vec<ElementId>,
    pub hovered_edge: Option<EdgeHit>,
    drag: Option<ActiveDrag>,
}

impl Default for ToolController {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolController {
    pub fn new() -> Self {
        Self {
            active_tool: ToolKind::Selection,
            settings: ToolSettings::default(),
            selected_ids: Vec::new(),
            hovered_edge: None,
            drag: None,
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn clear_selection(&mut self) {
        self.selected_ids.clear();
    }

    pub fn select_only(&mut self, id: ElementId) {
        self.selected_ids.clear();
        self.selected_ids.push(id);
    }

    pub fn select_all(&mut self, project: &Project, scene_idx: usize, layer_idx: usize, frame: u32) {
        self.selected_ids.clear();
        if let Some(elements) = active_elements(project, scene_idx, layer_idx, frame) {
            self.selected_ids.extend(elements.iter().map(|e| e.id()));
        }
    }

    /// Hit-tests the topmost element at `world_pt` without starting a drag (used for right-click context menu).
    pub fn hit_test_at(
        &self,
        world_pt: Point,
        tolerance_world: f64,
        project: &Project,
        scene_idx: usize,
        layer_idx: usize,
        frame: u32,
    ) -> Option<ElementId> {
        let elements = active_elements(project, scene_idx, layer_idx, frame)?;
        let groups = collect_groups(elements);
        let index = SpatialIndex::build(&groups);
        hit_test_any_element(elements, &index, project, world_pt, tolerance_world)
    }

    /// Cancels any active drag and restores temporary mutations on `project`.
    pub fn cancel_drag(
        &mut self,
        project: &mut Project,
        scene_idx: usize,
        layer_idx: usize,
        frame: u32,
    ) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        restore_drag_initial(drag, project, scene_idx, layer_idx, frame);
    }

    /// Updates hover feedback (e.g., Flash curve-edge highlight for Selection `V`).
    pub fn on_hover(
        &mut self,
        world_pt: Point,
        tolerance_world: f64,
        project: &Project,
        scene_idx: usize,
        layer_idx: usize,
        frame: u32,
    ) {
        if self.drag.is_some() {
            return;
        }
        self.hovered_edge = None;
        if self.active_tool != ToolKind::Selection {
            return;
        }
        let Some(elements) = active_elements(project, scene_idx, layer_idx, frame) else {
            return;
        };
        let groups = collect_groups(elements);
        if groups.is_empty() {
            return;
        }
        let index = SpatialIndex::build(&groups);
        if let Some(edge) = index.nearest_edge(world_pt, tolerance_world) {
            self.hovered_edge = Some(edge);
        }
    }

    /// Handles pointer press in Stage world coordinates.
    /// Returns `true` if the project was immediately mutated (e.g. Paint Bucket click).
    #[allow(clippy::too_many_arguments)]
    pub fn on_pointer_down(
        &mut self,
        world_pt: Point,
        shift: bool,
        tolerance_world: f64,
        project: &mut Project,
        history: &mut CommandHistory,
        scene_idx: usize,
        layer_idx: usize,
        frame: u32,
        now_secs: f64,
    ) -> bool {
        self.drag = None;
        let Some((scene_id, layer_id, locked)) = layer_ids(project, scene_idx, layer_idx) else {
            return false;
        };
        if locked {
            return false;
        }

        match self.active_tool {
            ToolKind::Selection => {
                let elements = active_elements(project, scene_idx, layer_idx, frame)
                    .unwrap_or(&[])
                    .to_vec();
                let groups = collect_groups(&elements);
                let index = SpatialIndex::build(&groups);

                // Direct curve bending (RF-03) takes priority when clicking near a curve edge.
                if !shift
                    && let Some(edge) = index.nearest_edge(world_pt, tolerance_world * 0.85)
                    && let Some(group) = groups.iter().find(|g| g.id == edge.group_id)
                    && let Some(shape) = group.shapes.iter().find(|s| s.id == edge.shape_id)
                {
                    let inv = group.transform.to_affine().inverse();
                    let inv_linear = linear_only(inv);
                    self.select_only(group.id);
                    self.drag = Some(ActiveDrag::BendCurve {
                        group_id: edge.group_id,
                        shape_id: edge.shape_id,
                        segment_index: edge.segment_index,
                        t: edge.t,
                        start_world: world_pt,
                        original_local_path: shape.path.to_kurbo(),
                        inv_linear,
                    });
                    return false;
                }

                // Otherwise hit-test filled/stroked objects or symbol/bitmap instances.
                let hit_id =
                    hit_test_any_element(&elements, &index, project, world_pt, tolerance_world);
                if let Some(id) = hit_id {
                    if shift {
                        if let Some(pos) = self.selected_ids.iter().position(|x| *x == id) {
                            self.selected_ids.remove(pos);
                        } else {
                            self.selected_ids.push(id);
                        }
                    } else if !self.selected_ids.contains(&id) {
                        self.select_only(id);
                    }

                    let initial: Vec<(ElementId, Transform2D)> = elements
                        .iter()
                        .filter(|el| self.selected_ids.contains(&el.id()))
                        .filter_map(|el| el.transform().copied().map(|t| (el.id(), t)))
                        .collect();
                    if !initial.is_empty() {
                        self.drag = Some(ActiveDrag::MoveElements {
                            start_world: world_pt,
                            initial,
                            current_delta: Vec2::ZERO,
                        });
                    }
                } else {
                    if !shift {
                        self.clear_selection();
                    }
                    self.drag = Some(ActiveDrag::Marquee {
                        start_world: world_pt,
                        current_world: world_pt,
                    });
                }
            }
            ToolKind::Subselection => {
                let elements = active_elements(project, scene_idx, layer_idx, frame)
                    .unwrap_or(&[])
                    .to_vec();
                let nodes = collect_subselection_nodes(&elements, &self.selected_ids);
                if let Some(node) = nodes
                    .iter()
                    .find(|n| n.world_pos.distance(world_pt) <= tolerance_world * 1.25)
                    && let Some(group) = find_group(&elements, node.node_ref.group_id)
                    && let Some(shape) = group.shapes.iter().find(|s| s.id == node.node_ref.shape_id)
                {
                    let inv_affine = group.transform.to_affine().inverse();
                    self.drag = Some(ActiveDrag::SubselectNode {
                        target: node.node_ref,
                        initial_elements: shape.path.elements.clone(),
                        inv_affine,
                    });
                    return false;
                }

                let groups = collect_groups(&elements);
                let index = SpatialIndex::build(&groups);
                if let Some(id) =
                    hit_test_any_element(&elements, &index, project, world_pt, tolerance_world)
                {
                    self.select_only(id);
                } else if !shift {
                    self.clear_selection();
                }
            }
            ToolKind::FreeTransform => {
                let elements = active_elements(project, scene_idx, layer_idx, frame)
                    .unwrap_or(&[])
                    .to_vec();
                if let Some(primary_id) = self.selected_ids.first().copied()
                    && let Some(el) = elements.iter().find(|e| e.id() == primary_id)
                    && let Some(transform) = el.transform().copied()
                {
                    let local_bbox = element_local_bbox(el, project);
                    if let Some(handle) =
                        hit_test_transform_handles(transform, local_bbox, world_pt, tolerance_world)
                    {
                        self.drag = Some(ActiveDrag::FreeTransform {
                            element_id: primary_id,
                            handle,
                            initial: transform,
                            local_bbox,
                            start_world: world_pt,
                        });
                        return false;
                    }
                }

                let groups = collect_groups(&elements);
                let index = SpatialIndex::build(&groups);
                if let Some(id) =
                    hit_test_any_element(&elements, &index, project, world_pt, tolerance_world)
                {
                    self.select_only(id);
                    if let Some(el) = elements.iter().find(|e| e.id() == id)
                        && let Some(transform) = el.transform().copied()
                    {
                        let local_bbox = element_local_bbox(el, project);
                        self.drag = Some(ActiveDrag::FreeTransform {
                            element_id: id,
                            handle: TransformHandle::Body,
                            initial: transform,
                            local_bbox,
                            start_world: world_pt,
                        });
                    }
                } else {
                    self.clear_selection();
                }
            }
            ToolKind::Pencil => {
                let mut stabilizer = StrokeStabilizer::new(self.settings.pencil_config);
                stabilizer.push(world_pt.x, world_pt.y);
                self.drag = Some(ActiveDrag::Pencil {
                    stabilizer,
                    start_world: world_pt,
                    last_raw: world_pt,
                    sample_count: 1,
                });
            }
            ToolKind::Brush => {
                self.drag = Some(ActiveDrag::Brush {
                    samples: vec![BrushSample::new(world_pt.x, world_pt.y, 0.7)],
                    last_pos: world_pt,
                    last_time: now_secs,
                });
            }
            ToolKind::Line => {
                self.drag = Some(ActiveDrag::Primitive {
                    kind: PrimitiveKind::Line,
                    start_world: world_pt,
                    current_world: world_pt,
                    shift,
                });
            }
            ToolKind::Oval => {
                self.drag = Some(ActiveDrag::Primitive {
                    kind: PrimitiveKind::Oval,
                    start_world: world_pt,
                    current_world: world_pt,
                    shift,
                });
            }
            ToolKind::Rectangle => {
                self.drag = Some(ActiveDrag::Primitive {
                    kind: PrimitiveKind::Rectangle,
                    start_world: world_pt,
                    current_world: world_pt,
                    shift,
                });
            }
            ToolKind::PaintBucket => {
                let Some(elements) =
                    active_elements(project, scene_idx, layer_idx, frame).map(|e| e.to_vec())
                else {
                    return false;
                };
                let groups = collect_groups(&elements);
                let Some(action) =
                    resolve_paint_bucket(&groups, world_pt, self.settings.gap_close)
                else {
                    return false;
                };
                let new_fill = Some(FillStyle::Solid(self.settings.fill_color));
                match action {
                    PaintBucketAction::RecolorShape(hit) => {
                        let existing_stroke = groups[hit.group_index].shapes[hit.shape_index]
                            .stroke
                            .clone();
                        let cmd = UpdateShapeStyleCommand::new(
                            scene_id,
                            layer_id,
                            frame,
                            hit.group_id,
                            hit.shape_id,
                            new_fill,
                            existing_stroke,
                        );
                        if history.execute(Box::new(cmd), project).is_ok() {
                            self.select_only(hit.group_id);
                            return true;
                        }
                    }
                    PaintBucketAction::CloseAndFillShape {
                        hit,
                        closed_local_path,
                    } => {
                        let mut updated = elements;
                        if let Some(shape) = find_shape_mut(&mut updated, hit.group_id, hit.shape_id)
                        {
                            shape.path = SerializableBezPath::from(&closed_local_path);
                            shape.fill = new_fill;
                        }
                        let cmd =
                            ReplaceKeyframeElementsCommand::new(scene_id, layer_id, frame, updated);
                        if history.execute(Box::new(cmd), project).is_ok() {
                            self.select_only(hit.group_id);
                            return true;
                        }
                    }
                    PaintBucketAction::CreateFillRegion {
                        world_path,
                        insert_index,
                    } => {
                        let fill_shape = VectorShape {
                            id: ElementId::new(),
                            path: SerializableBezPath::from(&world_path),
                            fill: new_fill,
                            stroke: None,
                            fill_rule: FillRule::EvenOdd,
                        };
                        let fill_group = VectorGroup {
                            id: ElementId::new(),
                            shapes: vec![fill_shape],
                            transform: Transform2D::IDENTITY,
                        };
                        let fill_group_id = fill_group.id;
                        let mut updated = elements;
                        let pos = insert_index.min(updated.len());
                        updated.insert(pos, DisplayElement::VectorObject(fill_group));
                        let cmd =
                            ReplaceKeyframeElementsCommand::new(scene_id, layer_id, frame, updated);
                        if history.execute(Box::new(cmd), project).is_ok() {
                            self.select_only(fill_group_id);
                            return true;
                        }
                    }
                }
            }
            ToolKind::Eraser => {
                self.drag = Some(ActiveDrag::Eraser {
                    points: vec![world_pt],
                });
            }
        }
        false
    }

    /// Handles pointer movement while dragging.
    #[allow(clippy::too_many_arguments)]
    pub fn on_pointer_drag(
        &mut self,
        world_pt: Point,
        shift: bool,
        project: &mut Project,
        scene_idx: usize,
        layer_idx: usize,
        frame: u32,
        now_secs: f64,
    ) {
        let Some(mut drag) = self.drag.take() else {
            return;
        };

        match &mut drag {
            ActiveDrag::MoveElements {
                start_world,
                initial,
                current_delta,
            } => {
                let delta = world_pt - *start_world;
                *current_delta = delta;
                if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame) {
                    for (id, init_t) in initial.iter() {
                        if let Some(el) = elements.iter_mut().find(|e| e.id() == *id)
                            && let Some(t) = el.transform_mut()
                        {
                            *t = *init_t;
                            t.x += delta.x;
                            t.y += delta.y;
                        }
                    }
                }
            }
            ActiveDrag::BendCurve {
                group_id,
                shape_id,
                segment_index,
                t,
                start_world,
                original_local_path,
                inv_linear,
            } => {
                let world_delta = world_pt - *start_world;
                let local_delta = (*inv_linear * world_delta.to_point()).to_vec2();
                if let Ok(deformed) = deform_path_segment(
                    original_local_path,
                    *segment_index,
                    *t,
                    local_delta,
                    CurveDragOptions::default(),
                ) && let Some(elements) =
                    active_elements_mut(project, scene_idx, layer_idx, frame)
                    && let Some(shape) = find_shape_mut(elements, *group_id, *shape_id)
                {
                    shape.path = SerializableBezPath::from(&deformed);
                }
            }
            ActiveDrag::Marquee { current_world, .. } => {
                *current_world = world_pt;
            }
            ActiveDrag::SubselectNode {
                target, inv_affine, ..
            } => {
                let local_pt = *inv_affine * world_pt;
                if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame)
                    && let Some(shape) = find_shape_mut(elements, target.group_id, target.shape_id)
                    && let Some(path_el) = shape.path.elements.get_mut(target.element_index)
                {
                    let pt = [local_pt.x, local_pt.y];
                    match (path_el, target.kind) {
                        (PathElement::MoveTo(p), NodePointKind::Anchor)
                        | (PathElement::LineTo(p), NodePointKind::Anchor) => *p = pt,
                        (PathElement::QuadTo(c1, _), NodePointKind::Control1) => *c1 = pt,
                        (PathElement::QuadTo(_, p), NodePointKind::Anchor) => *p = pt,
                        (PathElement::CurveTo(c1, _, _), NodePointKind::Control1) => *c1 = pt,
                        (PathElement::CurveTo(_, c2, _), NodePointKind::Control2) => *c2 = pt,
                        (PathElement::CurveTo(_, _, p), NodePointKind::Anchor) => *p = pt,
                        _ => {}
                    }
                }
            }
            ActiveDrag::FreeTransform {
                element_id,
                handle,
                initial,
                local_bbox,
                start_world,
            } => {
                let updated = compute_free_transform(
                    *initial,
                    *local_bbox,
                    *handle,
                    *start_world,
                    world_pt,
                    shift,
                );
                if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame)
                    && let Some(el) = elements.iter_mut().find(|e| e.id() == *element_id)
                    && let Some(t) = el.transform_mut()
                {
                    *t = updated;
                }
            }
            ActiveDrag::Pencil {
                stabilizer,
                last_raw,
                sample_count,
                ..
            } => {
                stabilizer.push(world_pt.x, world_pt.y);
                *last_raw = world_pt;
                *sample_count += 1;
            }
            ActiveDrag::Brush {
                samples,
                last_pos,
                last_time,
            } => {
                let dt = (now_secs - *last_time).max(1e-3);
                let dist = last_pos.distance(world_pt);
                if dist >= 0.75 {
                    // Velocity-modulated pressure feel when using a mouse.
                    let speed = dist / dt;
                    let pressure = (1.0 - (speed / 2200.0)).clamp(0.25, 1.0);
                    samples.push(BrushSample::new(world_pt.x, world_pt.y, pressure));
                    *last_pos = world_pt;
                    *last_time = now_secs;
                }
            }
            ActiveDrag::Primitive {
                current_world,
                shift: drag_shift,
                ..
            } => {
                *current_world = world_pt;
                *drag_shift = shift;
            }
            ActiveDrag::Eraser { points } => {
                if points
                    .last()
                    .is_none_or(|p| p.distance(world_pt) >= 1.5)
                {
                    points.push(world_pt);
                }
            }
        }

        self.drag = Some(drag);
    }

    /// Commits the finished drag gesture as an Undoable `Command` into `CommandHistory`.
    #[allow(clippy::too_many_arguments)]
    pub fn on_pointer_up(
        &mut self,
        shift: bool,
        project: &mut Project,
        history: &mut CommandHistory,
        scene_idx: usize,
        layer_idx: usize,
        frame: u32,
    ) -> Result<bool, String> {
        let Some(drag) = self.drag.take() else {
            return Ok(false);
        };
        let Some((scene_id, layer_id, locked)) = layer_ids(project, scene_idx, layer_idx) else {
            return Ok(false);
        };
        if locked {
            return Ok(false);
        }

        match drag {
            ActiveDrag::MoveElements {
                initial,
                current_delta,
                ..
            } => {
                if current_delta.hypot() < 1e-4 {
                    return Ok(false);
                }
                // Restore initial transforms, then execute clean undoable commands.
                if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame) {
                    for (id, init_t) in &initial {
                        if let Some(el) = elements.iter_mut().find(|e| e.id() == *id)
                            && let Some(t) = el.transform_mut()
                        {
                            *t = *init_t;
                        }
                    }
                }
                for (id, init_t) in initial {
                    let mut final_t = init_t;
                    final_t.x += current_delta.x;
                    final_t.y += current_delta.y;
                    let cmd = UpdateElementTransformCommand::new(
                        scene_id, layer_id, frame, id, final_t,
                    );
                    history
                        .execute(Box::new(cmd), project)
                        .map_err(|e| e.to_string())?;
                }
                Ok(true)
            }
            ActiveDrag::BendCurve {
                group_id,
                shape_id,
                original_local_path,
                ..
            } => {
                let Some(mut updated_elements) =
                    active_elements(project, scene_idx, layer_idx, frame).map(|s| s.to_vec())
                else {
                    return Ok(false);
                };
                let new_ser = find_shape(&updated_elements, group_id, shape_id)
                    .map(|s| s.path.clone());
                let orig_ser = SerializableBezPath::from(&original_local_path);
                if new_ser.as_ref() == Some(&orig_ser) {
                    return Ok(false);
                }
                // Restore original path in project before executing ReplaceKeyframeElementsCommand
                // so Undo reverts back to `original_local_path`.
                if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame)
                    && let Some(shape) = find_shape_mut(elements, group_id, shape_id)
                {
                    shape.path = orig_ser;
                }
                let cmd = ReplaceKeyframeElementsCommand::new(
                    scene_id,
                    layer_id,
                    frame,
                    std::mem::take(&mut updated_elements),
                );
                history
                    .execute(Box::new(cmd), project)
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }
            ActiveDrag::Marquee {
                start_world,
                current_world,
            } => {
                let rect = Rect::from_points(start_world, current_world);
                if rect.width() < 2.0 && rect.height() < 2.0 {
                    return Ok(false);
                }
                if let Some(elements) = active_elements(project, scene_idx, layer_idx, frame) {
                    let groups = collect_groups(elements);
                    let index = SpatialIndex::build(&groups);
                    let hits = index.marquee_select(rect, MarqueeMode::Intersecting);
                    let mut seen: HashSet<ElementId> = if shift {
                        self.selected_ids.iter().copied().collect()
                    } else {
                        self.selected_ids.clear();
                        HashSet::new()
                    };
                    for h in hits {
                        if seen.insert(h.group_id) {
                            self.selected_ids.push(h.group_id);
                        }
                    }
                    // Also include SymbolInstance / BitmapInstance whose world bbox intersects marquee.
                    for el in elements {
                        if !matches!(el, DisplayElement::VectorObject(_))
                            && element_world_bbox(el, project).intersect(rect).area() > 0.0
                            && seen.insert(el.id())
                        {
                            self.selected_ids.push(el.id());
                        }
                    }
                }
                Ok(false)
            }
            ActiveDrag::SubselectNode {
                target,
                initial_elements,
                ..
            } => {
                let Some(updated_elements) =
                    active_elements(project, scene_idx, layer_idx, frame).map(|s| s.to_vec())
                else {
                    return Ok(false);
                };
                if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame)
                    && let Some(shape) = find_shape_mut(elements, target.group_id, target.shape_id)
                {
                    if shape.path.elements == initial_elements {
                        return Ok(false);
                    }
                    shape.path.elements = initial_elements;
                }
                let cmd = ReplaceKeyframeElementsCommand::new(
                    scene_id,
                    layer_id,
                    frame,
                    updated_elements,
                );
                history
                    .execute(Box::new(cmd), project)
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }
            ActiveDrag::FreeTransform {
                element_id,
                initial,
                ..
            } => {
                let Some(final_t) = active_elements(project, scene_idx, layer_idx, frame)
                    .and_then(|els| els.iter().find(|e| e.id() == element_id))
                    .and_then(|el| el.transform().copied())
                else {
                    return Ok(false);
                };
                if final_t == initial {
                    return Ok(false);
                }
                if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame)
                    && let Some(el) = elements.iter_mut().find(|e| e.id() == element_id)
                    && let Some(t) = el.transform_mut()
                {
                    *t = initial;
                }
                let cmd = UpdateElementTransformCommand::new(
                    scene_id, layer_id, frame, element_id, final_t,
                );
                history
                    .execute(Box::new(cmd), project)
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }
            ActiveDrag::Pencil {
                mut stabilizer,
                start_world,
                last_raw,
                sample_count,
            } => {
                let auto_closed = self.settings.auto_close_pencil
                    && sample_count >= 4
                    && start_world.distance(last_raw) <= self.settings.pencil_close_distance;
                let mut bez = stabilizer.finish_to_bezpath();
                if bez.elements().len() < 2 {
                    return Ok(false);
                }
                if auto_closed {
                    bez.close_path();
                }
                let stroke = self
                    .settings
                    .build_stroke()
                    .unwrap_or_else(|| StrokeStyle::new(self.settings.stroke_color, 3.0));
                let fill = if auto_closed {
                    self.settings.build_fill()
                } else {
                    None
                };
                let shape = VectorShape {
                    id: ElementId::new(),
                    path: SerializableBezPath::from(&bez),
                    fill,
                    stroke: Some(stroke),
                    fill_rule: FillRule::NonZero,
                };
                let group = VectorGroup {
                    id: ElementId::new(),
                    shapes: vec![shape],
                    transform: Transform2D::IDENTITY,
                };
                let group_id = group.id;
                let cmd = AddElementCommand::new(
                    scene_id,
                    layer_id,
                    frame,
                    DisplayElement::VectorObject(group),
                );
                history
                    .execute(Box::new(cmd), project)
                    .map_err(|e| e.to_string())?;
                self.select_only(group_id);
                Ok(true)
            }
            ActiveDrag::Brush { samples, .. } => {
                let contour = expand_brush_stroke(&samples, &self.settings.brush_config);
                if contour.elements().is_empty() {
                    return Ok(false);
                }
                let fill_color = if self.settings.use_fill {
                    self.settings.fill_color
                } else {
                    self.settings.stroke_color
                };
                let shape = VectorShape {
                    id: ElementId::new(),
                    path: SerializableBezPath::from(&contour),
                    fill: Some(FillStyle::Solid(fill_color)),
                    stroke: None,
                    fill_rule: FillRule::NonZero,
                };
                let group = VectorGroup {
                    id: ElementId::new(),
                    shapes: vec![shape],
                    transform: Transform2D::IDENTITY,
                };
                let group_id = group.id;
                let cmd = AddElementCommand::new(
                    scene_id,
                    layer_id,
                    frame,
                    DisplayElement::VectorObject(group),
                );
                history
                    .execute(Box::new(cmd), project)
                    .map_err(|e| e.to_string())?;
                self.select_only(group_id);
                Ok(true)
            }
            ActiveDrag::Primitive {
                kind,
                start_world,
                current_world,
                shift: drag_shift,
            } => {
                if start_world.distance(current_world) < 2.0 {
                    return Ok(false);
                }
                let (path, is_line) = build_primitive_path(
                    kind,
                    start_world,
                    current_world,
                    drag_shift,
                    self.settings.rect_corner_radius,
                )?;
                let fill = if is_line {
                    None
                } else {
                    self.settings.build_fill()
                };
                let stroke = if is_line {
                    Some(
                        self.settings
                            .build_stroke()
                            .unwrap_or_else(|| StrokeStyle::new(self.settings.stroke_color, 3.0)),
                    )
                } else {
                    self.settings.build_stroke()
                };
                if fill.is_none() && stroke.is_none() {
                    return Ok(false);
                }
                let shape = VectorShape {
                    id: ElementId::new(),
                    path: SerializableBezPath::from(&path),
                    fill,
                    stroke,
                    fill_rule: FillRule::NonZero,
                };
                let group = VectorGroup {
                    id: ElementId::new(),
                    shapes: vec![shape],
                    transform: Transform2D::IDENTITY,
                };
                let group_id = group.id;
                let cmd = AddElementCommand::new(
                    scene_id,
                    layer_id,
                    frame,
                    DisplayElement::VectorObject(group),
                );
                history
                    .execute(Box::new(cmd), project)
                    .map_err(|e| e.to_string())?;
                self.select_only(group_id);
                Ok(true)
            }
            ActiveDrag::Eraser { points } => {
                let Some(elements) = active_elements(project, scene_idx, layer_idx, frame) else {
                    return Ok(false);
                };
                let mut groups = collect_groups(elements);
                if groups.is_empty() {
                    return Ok(false);
                }
                let eraser = EraserStroke::new(points, self.settings.eraser_radius);
                let report = erase_stroke_from_groups(&mut groups, &eraser, self.settings.eraser_mode);
                if !report.changed() {
                    return Ok(false);
                }
                let mut new_elements: Vec<DisplayElement> = groups
                    .into_iter()
                    .map(DisplayElement::VectorObject)
                    .collect();
                for el in elements {
                    if !matches!(el, DisplayElement::VectorObject(_)) {
                        new_elements.push(el.clone());
                    }
                }
                let valid_ids: HashSet<ElementId> = new_elements.iter().map(|e| e.id()).collect();
                self.selected_ids.retain(|id| valid_ids.contains(id));

                let cmd =
                    ReplaceKeyframeElementsCommand::new(scene_id, layer_id, frame, new_elements);
                history
                    .execute(Box::new(cmd), project)
                    .map_err(|e| e.to_string())?;
                Ok(true)
            }
        }
    }

    /// Computes live overlay geometry (selection bounds, pivots, handles, live stroke preview).
    pub fn build_overlay(
        &self,
        project: &Project,
        scene_idx: usize,
        layer_idx: usize,
        frame: u32,
    ) -> ToolOverlayData {
        let mut overlay = ToolOverlayData {
            hovered_edge: self.hovered_edge,
            ..ToolOverlayData::default()
        };

        let elements = active_elements(project, scene_idx, layer_idx, frame).unwrap_or(&[]);

        if !self.selected_ids.is_empty() {
            for el in elements {
                if self.selected_ids.contains(&el.id()) {
                    overlay
                        .selection_bounds
                        .push(element_world_bbox(el, project));
                }
            }
        }

        if self.active_tool == ToolKind::Subselection {
            overlay.subselection_nodes = collect_subselection_nodes(elements, &self.selected_ids);
        }

        if self.active_tool == ToolKind::FreeTransform
            && let Some(primary_id) = self.selected_ids.first().copied()
            && let Some(el) = elements.iter().find(|e| e.id() == primary_id)
            && let Some(transform) = el.transform().copied()
        {
            overlay.free_transform = Some(build_free_transform_overlay(
                primary_id,
                transform,
                element_local_bbox(el, project),
            ));
        }

        if let Some(drag) = &self.drag {
            match drag {
                ActiveDrag::Marquee {
                    start_world,
                    current_world,
                } => {
                    overlay.marquee_rect = Some(Rect::from_points(*start_world, *current_world));
                }
                ActiveDrag::Pencil {
                    stabilizer,
                    start_world,
                    last_raw,
                    sample_count,
                } => {
                    let pts = stabilizer.points().to_vec();
                    if self.settings.auto_close_pencil
                        && *sample_count >= 4
                        && start_world.distance(*last_raw) <= self.settings.pencil_close_distance
                    {
                        overlay.live_pencil_close_snap = Some(*start_world);
                    }
                    overlay.live_stroke_points = pts;
                }
                ActiveDrag::Brush { samples, .. } => {
                    let contour = expand_brush_stroke(samples, &self.settings.brush_config);
                    if !contour.elements().is_empty() {
                        overlay.live_preview_path = Some(contour);
                        overlay.live_preview_filled = true;
                    }
                }
                ActiveDrag::Primitive {
                    kind,
                    start_world,
                    current_world,
                    shift,
                } => {
                    if let Ok((path, is_line)) = build_primitive_path(
                        *kind,
                        *start_world,
                        *current_world,
                        *shift,
                        self.settings.rect_corner_radius,
                    ) {
                        overlay.live_preview_path = Some(path);
                        overlay.live_preview_filled = !is_line && self.settings.use_fill;
                    }
                }
                ActiveDrag::Eraser { points } => {
                    overlay.live_eraser_points = points.clone();
                    overlay.live_eraser_radius = self.settings.eraser_radius;
                }
                _ => {}
            }
        }

        overlay
    }
}

fn restore_drag_initial(
    drag: ActiveDrag,
    project: &mut Project,
    scene_idx: usize,
    layer_idx: usize,
    frame: u32,
) {
    match drag {
        ActiveDrag::MoveElements { initial, .. } => {
            if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame) {
                for (id, init_t) in initial {
                    if let Some(el) = elements.iter_mut().find(|e| e.id() == id)
                        && let Some(t) = el.transform_mut()
                    {
                        *t = init_t;
                    }
                }
            }
        }
        ActiveDrag::BendCurve {
            group_id,
            shape_id,
            original_local_path,
            ..
        } => {
            if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame)
                && let Some(shape) = find_shape_mut(elements, group_id, shape_id)
            {
                shape.path = SerializableBezPath::from(&original_local_path);
            }
        }
        ActiveDrag::SubselectNode {
            target,
            initial_elements,
            ..
        } => {
            if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame)
                && let Some(shape) = find_shape_mut(elements, target.group_id, target.shape_id)
            {
                shape.path.elements = initial_elements;
            }
        }
        ActiveDrag::FreeTransform {
            element_id,
            initial,
            ..
        } => {
            if let Some(elements) = active_elements_mut(project, scene_idx, layer_idx, frame)
                && let Some(el) = elements.iter_mut().find(|e| e.id() == element_id)
                && let Some(t) = el.transform_mut()
            {
                *t = initial;
            }
        }
        _ => {}
    }
}

fn layer_ids(
    project: &Project,
    scene_idx: usize,
    layer_idx: usize,
) -> Option<(SceneId, LayerId, bool)> {
    let scene = project.scenes.get(scene_idx)?;
    let layer = scene.timeline.layers.get(layer_idx)?;
    Some((scene.id, layer.id, layer.locked))
}

fn active_elements(
    project: &Project,
    scene_idx: usize,
    layer_idx: usize,
    frame: u32,
) -> Option<&[DisplayElement]> {
    let scene = project.scenes.get(scene_idx)?;
    let layer = scene.timeline.layers.get(layer_idx)?;
    let (_, kf) = layer.keyframe_at(frame)?;
    kf.content.as_vector()
}

fn active_elements_mut(
    project: &mut Project,
    scene_idx: usize,
    layer_idx: usize,
    frame: u32,
) -> Option<&mut Vec<DisplayElement>> {
    let scene = project.scenes.get_mut(scene_idx)?;
    let layer = scene.timeline.layers.get_mut(layer_idx)?;
    let (_, kf) = layer.keyframe_at_mut(frame)?;
    kf.content.as_vector_mut()
}

fn collect_groups(elements: &[DisplayElement]) -> Vec<VectorGroup> {
    elements
        .iter()
        .filter_map(|el| match el {
            DisplayElement::VectorObject(g) => Some(g.clone()),
            _ => None,
        })
        .collect()
}

fn find_group(elements: &[DisplayElement], group_id: ElementId) -> Option<&VectorGroup> {
    elements.iter().find_map(|el| match el {
        DisplayElement::VectorObject(g) if g.id == group_id => Some(g),
        _ => None,
    })
}

fn find_shape<'a>(
    elements: &'a [DisplayElement],
    group_id: ElementId,
    shape_id: ElementId,
) -> Option<&'a VectorShape> {
    find_group(elements, group_id)?
        .shapes
        .iter()
        .find(|s| s.id == shape_id)
}

fn find_shape_mut<'a>(
    elements: &'a mut [DisplayElement],
    group_id: ElementId,
    shape_id: ElementId,
) -> Option<&'a mut VectorShape> {
    for el in elements {
        if let DisplayElement::VectorObject(g) = el
            && g.id == group_id
        {
            return g.shapes.iter_mut().find(|s| s.id == shape_id);
        }
    }
    None
}

fn linear_only(affine: Affine) -> Affine {
    let c = affine.as_coeffs();
    Affine::new([c[0], c[1], c[2], c[3], 0.0, 0.0])
}

fn hit_test_any_element(
    elements: &[DisplayElement],
    index: &SpatialIndex,
    project: &Project,
    world_pt: Point,
    tolerance_world: f64,
) -> Option<ElementId> {
    if let Some(hit) = index.hit_test_point(world_pt, tolerance_world).first() {
        return Some(hit.group_id);
    }
    for el in elements.iter().rev() {
        if !matches!(el, DisplayElement::VectorObject(_))
            && element_world_bbox(el, project)
                .inflate(tolerance_world, tolerance_world)
                .contains(world_pt)
        {
            return Some(el.id());
        }
    }
    None
}

/// Computes local-space bounding box for an element (used for Free Transform & selection bounds).
/// Resolves actual geometry bounds for `SymbolInstance` (recursively with cycle guard) and
/// `BitmapInstance` dimensions from `project.library`.
pub fn element_local_bbox(el: &DisplayElement, project: &Project) -> Rect {
    let mut visited = HashSet::new();
    element_local_bbox_inner(el, project, &mut visited)
}

fn element_local_bbox_inner(
    el: &DisplayElement,
    project: &Project,
    visited: &mut HashSet<SymbolId>,
) -> Rect {
    match el {
        DisplayElement::VectorObject(g) => {
            let mut acc: Option<Rect> = None;
            for shape in &g.shapes {
                let bb = shape.path.to_kurbo().bounding_box();
                acc = Some(match acc {
                    Some(prev) => prev.union(bb),
                    None => bb,
                });
            }
            acc.unwrap_or_else(|| Rect::new(-24.0, -24.0, 24.0, 24.0))
        }
        DisplayElement::SymbolInstance(inst) => {
            let sym_frame = match inst.playback {
                SymbolPlayback::SingleFrame { frame } => frame,
                SymbolPlayback::Loop | SymbolPlayback::PlayOnce => inst.first_frame,
            };
            symbol_local_bbox_inner(inst.symbol_id, sym_frame, project, visited)
                .unwrap_or_else(|| Rect::new(-32.0, -32.0, 32.0, 32.0))
        }
        DisplayElement::BitmapInstance(bmp) => project
            .library
            .bitmap_assets
            .get(&bmp.asset_id)
            .map(|m| Rect::new(0.0, 0.0, f64::from(m.width), f64::from(m.height)))
            .unwrap_or_else(|| Rect::new(-64.0, -64.0, 64.0, 64.0)),
        DisplayElement::Text(_) => Rect::new(-64.0, -64.0, 64.0, 64.0),
        DisplayElement::PlanarCanvas(_) => Rect::new(0.0, 0.0, 100.0, 100.0),
    }
}

fn symbol_local_bbox_inner(
    symbol_id: SymbolId,
    frame: u32,
    project: &Project,
    visited: &mut HashSet<SymbolId>,
) -> Option<Rect> {
    if !visited.insert(symbol_id) {
        return None;
    }
    let symbol = project.library.symbols.get(&symbol_id)?;
    let mut acc: Option<Rect> = None;
    for layer in &symbol.timeline.layers {
        if !layer.visible
            || matches!(
                layer.kind,
                celari_model::timeline::LayerKind::Audio | celari_model::timeline::LayerKind::Folder
            )
        {
            continue;
        }
        let Some((_, kf)) = layer.keyframe_at(frame).or_else(|| layer.keyframe_at(0)) else {
            continue;
        };
        let Some(els) = kf.content.as_vector() else {
            continue;
        };
        for child in els {
            let child_bb = element_world_bbox_inner(child, project, visited);
            acc = Some(match acc {
                Some(prev) => prev.union(child_bb),
                None => child_bb,
            });
        }
    }
    visited.remove(&symbol_id);
    acc
}

/// Computes world-space axis-aligned bounding box for an element.
pub fn element_world_bbox(el: &DisplayElement, project: &Project) -> Rect {
    let mut visited = HashSet::new();
    element_world_bbox_inner(el, project, &mut visited)
}

fn element_world_bbox_inner(
    el: &DisplayElement,
    project: &Project,
    visited: &mut HashSet<SymbolId>,
) -> Rect {
    let local = element_local_bbox_inner(el, project, visited);
    let affine = el
        .transform()
        .map(|t| t.to_affine())
        .unwrap_or(Affine::IDENTITY);
    let corners = [
        affine * Point::new(local.x0, local.y0),
        affine * Point::new(local.x1, local.y0),
        affine * Point::new(local.x1, local.y1),
        affine * Point::new(local.x0, local.y1),
    ];
    let mut bb = Rect::from_points(corners[0], corners[2]);
    for &p in &corners {
        bb = bb.union_pt(p);
    }
    bb
}

/// Computes the union world bounding box of all currently selected elements on the active layer.
pub fn selection_world_bbox(
    project: &Project,
    scene_idx: usize,
    layer_idx: usize,
    frame: u32,
    selected_ids: &[ElementId],
) -> Option<Rect> {
    let elements = active_elements(project, scene_idx, layer_idx, frame)?;
    let mut acc: Option<Rect> = None;
    for el in elements {
        if selected_ids.contains(&el.id()) {
            let bb = element_world_bbox(el, project);
            acc = Some(match acc {
                Some(prev) => prev.union(bb),
                None => bb,
            });
        }
    }
    acc
}

fn build_free_transform_overlay(
    _element_id: ElementId,
    transform: Transform2D,
    local_bbox: Rect,
) -> FreeTransformOverlay {
    let affine = transform.to_affine();
    let tl = affine * Point::new(local_bbox.x0, local_bbox.y0);
    let tr = affine * Point::new(local_bbox.x1, local_bbox.y0);
    let br = affine * Point::new(local_bbox.x1, local_bbox.y1);
    let bl = affine * Point::new(local_bbox.x0, local_bbox.y1);

    let tc = tl.midpoint(tr);
    let mr = tr.midpoint(br);
    let bc = br.midpoint(bl);
    let ml = bl.midpoint(tl);

    let pivot_world = affine * Point::new(transform.pivot_x, transform.pivot_y);
    let up_dir = (tc - bc).normalize();
    let rotate_handle_world = if up_dir.x.is_finite() && up_dir.y.is_finite() {
        tc + up_dir * 24.0
    } else {
        tc + Vec2::new(0.0, -24.0)
    };

    FreeTransformOverlay {
        corners_world: [tl, tr, br, bl],
        edge_mids_world: [tc, mr, bc, ml],
        pivot_world,
        rotate_handle_world,
    }
}

fn hit_test_transform_handles(
    transform: Transform2D,
    local_bbox: Rect,
    world_pt: Point,
    tolerance: f64,
) -> Option<TransformHandle> {
    let ov = build_free_transform_overlay(ElementId::new(), transform, local_bbox);
    let tol = tolerance * 1.4;
    if ov.pivot_world.distance(world_pt) <= tol {
        return Some(TransformHandle::Pivot);
    }
    if ov.rotate_handle_world.distance(world_pt) <= tol {
        return Some(TransformHandle::Rotate);
    }
    let corner_handles = [
        (ov.corners_world[0], TransformHandle::TopLeft),
        (ov.corners_world[1], TransformHandle::TopRight),
        (ov.corners_world[2], TransformHandle::BottomRight),
        (ov.corners_world[3], TransformHandle::BottomLeft),
    ];
    for (pos, h) in corner_handles {
        if pos.distance(world_pt) <= tol {
            return Some(h);
        }
    }
    let mid_handles = [
        (ov.edge_mids_world[0], TransformHandle::TopCenter),
        (ov.edge_mids_world[1], TransformHandle::MidRight),
        (ov.edge_mids_world[2], TransformHandle::BottomCenter),
        (ov.edge_mids_world[3], TransformHandle::MidLeft),
    ];
    for (pos, h) in mid_handles {
        if pos.distance(world_pt) <= tol {
            return Some(h);
        }
    }

    let inv = transform.to_affine().inverse();
    let local_pt = inv * world_pt;
    if local_bbox.inflate(tolerance, tolerance).contains(local_pt) {
        return Some(TransformHandle::Body);
    }
    None
}

fn compute_free_transform(
    initial: Transform2D,
    local_bbox: Rect,
    handle: TransformHandle,
    start_world: Point,
    world_pt: Point,
    shift: bool,
) -> Transform2D {
    let mut out = initial;
    let init_affine = initial.to_affine();
    let pivot_world = init_affine * Point::new(initial.pivot_x, initial.pivot_y);

    match handle {
        TransformHandle::Body => {
            let delta = world_pt - start_world;
            out.x += delta.x;
            out.y += delta.y;
        }
        TransformHandle::Pivot => {
            // Move pivot in local space while adjusting translation so world geometry stays pinned.
            let inv = init_affine.inverse();
            let new_local_pivot = inv * world_pt;
            out.pivot_x = new_local_pivot.x;
            out.pivot_y = new_local_pivot.y;
            let new_world_of_old_origin = out.to_affine() * Point::ZERO;
            let old_world_of_old_origin = init_affine * Point::ZERO;
            let drift = old_world_of_old_origin - new_world_of_old_origin;
            out.x += drift.x;
            out.y += drift.y;
        }
        TransformHandle::Rotate => {
            let v0 = start_world - pivot_world;
            let v1 = world_pt - pivot_world;
            if v0.hypot() > 1e-4 && v1.hypot() > 1e-4 {
                let mut d_angle = v1.atan2() - v0.atan2();
                if shift {
                    let step = std::f64::consts::FRAC_PI_4;
                    d_angle = ((initial.rotation + d_angle) / step).round() * step - initial.rotation;
                }
                out.rotation = initial.rotation + d_angle;
            }
        }
        _ => {
            let inv = init_affine.inverse();
            let local_start = inv * start_world;
            let local_cur = inv * world_pt;
            let ref_x = match handle {
                TransformHandle::TopLeft | TransformHandle::MidLeft | TransformHandle::BottomLeft => {
                    local_bbox.x0 - initial.pivot_x
                }
                TransformHandle::TopRight | TransformHandle::MidRight | TransformHandle::BottomRight => {
                    local_bbox.x1 - initial.pivot_x
                }
                _ => 0.0,
            };
            let ref_y = match handle {
                TransformHandle::TopLeft | TransformHandle::TopCenter | TransformHandle::TopRight => {
                    local_bbox.y0 - initial.pivot_y
                }
                TransformHandle::BottomLeft
                | TransformHandle::BottomCenter
                | TransformHandle::BottomRight => local_bbox.y1 - initial.pivot_y,
                _ => 0.0,
            };

            let dx = local_cur.x - local_start.x;
            let dy = local_cur.y - local_start.y;
            let sx_factor = if ref_x.abs() > 1e-3 {
                ((ref_x + dx) / ref_x).clamp(-10.0, 10.0)
            } else {
                1.0
            };
            let sy_factor = if ref_y.abs() > 1e-3 {
                ((ref_y + dy) / ref_y).clamp(-10.0, 10.0)
            } else {
                1.0
            };

            match handle {
                TransformHandle::MidLeft | TransformHandle::MidRight => {
                    if sx_factor.abs() > 0.05 {
                        out.scale_x = initial.scale_x * sx_factor;
                    }
                }
                TransformHandle::TopCenter | TransformHandle::BottomCenter => {
                    if sy_factor.abs() > 0.05 {
                        out.scale_y = initial.scale_y * sy_factor;
                    }
                }
                _ => {
                    let (fx, fy) = if shift {
                        let uniform = if sx_factor.abs() > sy_factor.abs() {
                            sx_factor
                        } else {
                            sy_factor
                        };
                        (uniform, uniform)
                    } else {
                        (sx_factor, sy_factor)
                    };
                    if fx.abs() > 0.05 {
                        out.scale_x = initial.scale_x * fx;
                    }
                    if fy.abs() > 0.05 {
                        out.scale_y = initial.scale_y * fy;
                    }
                }
            }
        }
    }

    out
}

fn collect_subselection_nodes(
    elements: &[DisplayElement],
    selected_ids: &[ElementId],
) -> Vec<SubselectionNodeOverlay> {
    let mut nodes = Vec::new();
    for el in elements {
        let DisplayElement::VectorObject(group) = el else {
            continue;
        };
        if !selected_ids.is_empty() && !selected_ids.contains(&group.id) {
            continue;
        }
        let affine = group.transform.to_affine();
        for shape in &group.shapes {
            let mut prev_anchor = Point::ZERO;
            for (idx, path_el) in shape.path.elements.iter().enumerate() {
                match *path_el {
                    PathElement::MoveTo([x, y]) => {
                        let p = affine * Point::new(x, y);
                        prev_anchor = p;
                        nodes.push(SubselectionNodeOverlay {
                            node_ref: SubselectionNodeRef {
                                group_id: group.id,
                                shape_id: shape.id,
                                element_index: idx,
                                kind: NodePointKind::Anchor,
                            },
                            world_pos: p,
                            anchor_world_pos: None,
                        });
                    }
                    PathElement::LineTo([x, y]) => {
                        let p = affine * Point::new(x, y);
                        prev_anchor = p;
                        nodes.push(SubselectionNodeOverlay {
                            node_ref: SubselectionNodeRef {
                                group_id: group.id,
                                shape_id: shape.id,
                                element_index: idx,
                                kind: NodePointKind::Anchor,
                            },
                            world_pos: p,
                            anchor_world_pos: None,
                        });
                    }
                    PathElement::QuadTo([cx, cy], [x, y]) => {
                        let c = affine * Point::new(cx, cy);
                        let p = affine * Point::new(x, y);
                        nodes.push(SubselectionNodeOverlay {
                            node_ref: SubselectionNodeRef {
                                group_id: group.id,
                                shape_id: shape.id,
                                element_index: idx,
                                kind: NodePointKind::Control1,
                            },
                            world_pos: c,
                            anchor_world_pos: Some(prev_anchor),
                        });
                        nodes.push(SubselectionNodeOverlay {
                            node_ref: SubselectionNodeRef {
                                group_id: group.id,
                                shape_id: shape.id,
                                element_index: idx,
                                kind: NodePointKind::Anchor,
                            },
                            world_pos: p,
                            anchor_world_pos: None,
                        });
                        prev_anchor = p;
                    }
                    PathElement::CurveTo([c1x, c1y], [c2x, c2y], [x, y]) => {
                        let c1 = affine * Point::new(c1x, c1y);
                        let c2 = affine * Point::new(c2x, c2y);
                        let p = affine * Point::new(x, y);
                        nodes.push(SubselectionNodeOverlay {
                            node_ref: SubselectionNodeRef {
                                group_id: group.id,
                                shape_id: shape.id,
                                element_index: idx,
                                kind: NodePointKind::Control1,
                            },
                            world_pos: c1,
                            anchor_world_pos: Some(prev_anchor),
                        });
                        nodes.push(SubselectionNodeOverlay {
                            node_ref: SubselectionNodeRef {
                                group_id: group.id,
                                shape_id: shape.id,
                                element_index: idx,
                                kind: NodePointKind::Control2,
                            },
                            world_pos: c2,
                            anchor_world_pos: Some(p),
                        });
                        nodes.push(SubselectionNodeOverlay {
                            node_ref: SubselectionNodeRef {
                                group_id: group.id,
                                shape_id: shape.id,
                                element_index: idx,
                                kind: NodePointKind::Anchor,
                            },
                            world_pos: p,
                            anchor_world_pos: None,
                        });
                        prev_anchor = p;
                    }
                    PathElement::ClosePath => {}
                }
            }
        }
    }
    nodes
}

fn build_primitive_path(
    kind: PrimitiveKind,
    start: Point,
    end: Point,
    shift: bool,
    corner_radius: f64,
) -> Result<(BezPath, bool), String> {
    let constrained_end = if shift {
        match kind {
            PrimitiveKind::Line => {
                let d = end - start;
                let len = d.hypot();
                let step = std::f64::consts::FRAC_PI_4;
                let angle = (d.atan2() / step).round() * step;
                start + Vec2::new(angle.cos() * len, angle.sin() * len)
            }
            PrimitiveKind::Oval | PrimitiveKind::Rectangle => {
                let dx = end.x - start.x;
                let dy = end.y - start.y;
                let side = dx.abs().max(dy.abs());
                Point::new(
                    start.x + side * dx.signum(),
                    start.y + side * dy.signum(),
                )
            }
        }
    } else {
        end
    };

    match kind {
        PrimitiveKind::Line => line_path(start, constrained_end)
            .map(|p| (p, true))
            .map_err(|e| e.to_string()),
        PrimitiveKind::Oval => ellipse_in_rect(Rect::from_points(start, constrained_end))
            .map(|p| (p, false))
            .map_err(|e| e.to_string()),
        PrimitiveKind::Rectangle => {
            rect_path(Rect::from_points(start, constrained_end), corner_radius)
                .map(|p| (p, false))
                .map_err(|e| e.to_string())
        }
    }
}

/// Converts a `kurbo::BezPath` into flattened screen points for crisp live preview painting.
pub fn flatten_bezpath_for_preview(path: &BezPath, tolerance: f64) -> Vec<Vec<Point>> {
    let mut subpaths = Vec::new();
    let mut current = Vec::new();
    kurbo::flatten(path.path_elements(tolerance), tolerance, |el| match el {
        PathEl::MoveTo(p) => {
            if !current.is_empty() {
                subpaths.push(std::mem::take(&mut current));
            }
            current.push(p);
        }
        PathEl::LineTo(p) => current.push(p),
        PathEl::ClosePath => {
            if let Some(&first) = current.first() {
                current.push(first);
            }
            subpaths.push(std::mem::take(&mut current));
        }
        _ => {}
    });
    if !current.is_empty() {
        subpaths.push(current);
    }
    subpaths
}
