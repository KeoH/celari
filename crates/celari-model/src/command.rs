use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::elements::{
    DisplayElement, FillStyle, StrokeStyle, Symbol, SymbolInstance, SymbolKind, SymbolPlayback,
    Transform2D, TweenConfig, ColorEffect,
};
use crate::error::ModelError;
use crate::ids::{ColorSwatchId, ElementId, LayerId, SceneId, SymbolId};
use crate::project::{BlendMode, ColorSwatch, Project};
use crate::timeline::{Keyframe, KeyframeContent, Layer, Timeline};

/// Reversible document mutation following the Command pattern.
pub trait Command: std::fmt::Debug + Send + Sync {
    /// Human-readable description shown in Undo/Redo menus.
    fn description(&self) -> &str;
    /// Applies the command to `project`.
    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError>;
    /// Reverts the command on `project`.
    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError>;
}

/// Unlimited Undo/Redo command history with dirty-state tracking.
#[derive(Debug, Default)]
pub struct CommandHistory {
    undo_stack: Vec<Box<dyn Command>>,
    redo_stack: Vec<Box<dyn Command>>,
    saved_depth: Option<usize>,
}

impl CommandHistory {
    pub fn new() -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            saved_depth: Some(0),
        }
    }

    /// Executes `cmd` against `project` and pushes it onto the undo stack.
    pub fn execute(
        &mut self,
        mut cmd: Box<dyn Command>,
        project: &mut Project,
    ) -> Result<(), ModelError> {
        cmd.execute(project)?;
        if let Some(depth) = self.saved_depth
            && self.undo_stack.len() < depth
        {
            self.saved_depth = None;
        }
        self.redo_stack.clear();
        self.undo_stack.push(cmd);
        Ok(())
    }

    /// Undoes the most recent command, returning `Ok(false)` if the undo stack is empty.
    pub fn undo(&mut self, project: &mut Project) -> Result<bool, ModelError> {
        let Some(mut cmd) = self.undo_stack.pop() else {
            return Ok(false);
        };
        if let Err(err) = cmd.undo(project) {
            self.undo_stack.push(cmd);
            return Err(err);
        }
        self.redo_stack.push(cmd);
        Ok(true)
    }

    /// Redoes the most recently undone command, returning `Ok(false)` if the redo stack is empty.
    pub fn redo(&mut self, project: &mut Project) -> Result<bool, ModelError> {
        let Some(mut cmd) = self.redo_stack.pop() else {
            return Ok(false);
        };
        if let Err(err) = cmd.execute(project) {
            self.redo_stack.push(cmd);
            return Err(err);
        }
        self.undo_stack.push(cmd);
        Ok(true)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_description(&self) -> Option<&str> {
        self.undo_stack.last().map(|c| c.description())
    }

    pub fn redo_description(&self) -> Option<&str> {
        self.redo_stack.last().map(|c| c.description())
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Marks the current history depth as clean (saved to disk).
    pub fn mark_saved(&mut self) {
        self.saved_depth = Some(self.undo_stack.len());
    }

    /// Returns `true` if the project has unsaved modifications relative to the last `mark_saved()`.
    pub fn is_dirty(&self) -> bool {
        self.saved_depth != Some(self.undo_stack.len())
    }

    /// Clears all undo/redo entries and resets the saved marker.
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.saved_depth = Some(0);
    }
}

fn find_layer_mut(
    project: &mut Project,
    scene_id: SceneId,
    layer_id: LayerId,
) -> Result<&mut Layer, ModelError> {
    let scene = project
        .scene_mut(scene_id)
        .ok_or_else(|| ModelError::SceneNotFound(scene_id.to_string()))?;
    scene
        .timeline
        .layer_mut(layer_id)
        .ok_or_else(|| ModelError::LayerNotFound(layer_id.to_string()))
}

fn find_timeline_mut(project: &mut Project, scene_id: SceneId) -> Result<&mut Timeline, ModelError> {
    let scene = project
        .scene_mut(scene_id)
        .ok_or_else(|| ModelError::SceneNotFound(scene_id.to_string()))?;
    Ok(&mut scene.timeline)
}

/// Adds a [`DisplayElement`] to the active keyframe at `frame`.
#[derive(Debug, Clone)]
pub struct AddElementCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub element: DisplayElement,
    resolved_keyframe_start: Option<u32>,
    upgraded_from_empty: bool,
}

impl AddElementCommand {
    pub fn new(
        scene_id: SceneId,
        layer_id: LayerId,
        frame: u32,
        element: DisplayElement,
    ) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            element,
            resolved_keyframe_start: None,
            upgraded_from_empty: false,
        }
    }
}

impl Command for AddElementCommand {
    fn description(&self) -> &str {
        "Add Element"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let (kf_start, kf) = layer
            .keyframe_at_mut(self.frame)
            .ok_or(ModelError::KeyframeNotFound(self.frame))?;
        self.upgraded_from_empty = matches!(kf.content, KeyframeContent::Empty);
        let elements = kf.content.ensure_vector_mut()?;
        elements.push(self.element.clone());
        self.resolved_keyframe_start = Some(kf_start);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let kf_start = self
            .resolved_keyframe_start
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&kf_start)
            .ok_or(ModelError::KeyframeNotFound(kf_start))?;
        let target_id = self.element.id();
        if let KeyframeContent::Vector(elements) = &mut kf.content {
            elements.retain(|el| el.id() != target_id);
            if self.upgraded_from_empty && elements.is_empty() {
                kf.content = KeyframeContent::Empty;
            }
        }
        Ok(())
    }
}

/// Removes a [`DisplayElement`] by `ElementId` from the keyframe active at `frame`.
#[derive(Debug, Clone)]
pub struct RemoveElementCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub element_id: ElementId,
    removed: Option<(u32, usize, DisplayElement)>,
}

impl RemoveElementCommand {
    pub fn new(
        scene_id: SceneId,
        layer_id: LayerId,
        frame: u32,
        element_id: ElementId,
    ) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            element_id,
            removed: None,
        }
    }
}

impl Command for RemoveElementCommand {
    fn description(&self) -> &str {
        "Remove Element"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let (kf_start, kf) = layer
            .keyframe_at_mut(self.frame)
            .ok_or(ModelError::KeyframeNotFound(self.frame))?;
        let elements = kf
            .content
            .as_vector_mut()
            .ok_or_else(|| ModelError::ElementNotFound(self.element_id.to_string()))?;
        let idx = elements
            .iter()
            .position(|el| el.id() == self.element_id)
            .ok_or_else(|| ModelError::ElementNotFound(self.element_id.to_string()))?;
        let el = elements.remove(idx);
        self.removed = Some((kf_start, idx, el));
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let (kf_start, idx, el) = self
            .removed
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&kf_start)
            .ok_or(ModelError::KeyframeNotFound(kf_start))?;
        let elements = kf.content.ensure_vector_mut()?;
        let insert_idx = idx.min(elements.len());
        elements.insert(insert_idx, el);
        Ok(())
    }
}

/// Replaces all elements in a single keyframe (used for eraser / Merge Drawing deltas).
#[derive(Debug, Clone)]
pub struct ReplaceKeyframeElementsCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub new_elements: Vec<DisplayElement>,
    previous_content: Option<(u32, KeyframeContent)>,
}

impl ReplaceKeyframeElementsCommand {
    pub fn new(
        scene_id: SceneId,
        layer_id: LayerId,
        frame: u32,
        new_elements: Vec<DisplayElement>,
    ) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            new_elements,
            previous_content: None,
        }
    }
}

impl Command for ReplaceKeyframeElementsCommand {
    fn description(&self) -> &str {
        "Replace Keyframe Shapes"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let (kf_start, kf) = layer
            .keyframe_at_mut(self.frame)
            .ok_or(ModelError::KeyframeNotFound(self.frame))?;
        let prev = std::mem::replace(
            &mut kf.content,
            KeyframeContent::Vector(self.new_elements.clone()),
        );
        self.previous_content = Some((kf_start, prev));
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let (kf_start, prev) = self
            .previous_content
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&kf_start)
            .ok_or(ModelError::KeyframeNotFound(kf_start))?;
        kf.content = prev;
        Ok(())
    }
}

/// Updates the `Transform2D` of a [`DisplayElement`].
#[derive(Debug, Clone)]
pub struct UpdateElementTransformCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub element_id: ElementId,
    pub new_transform: Transform2D,
    old_transform: Option<Transform2D>,
    resolved_keyframe_start: Option<u32>,
}

impl UpdateElementTransformCommand {
    pub fn new(
        scene_id: SceneId,
        layer_id: LayerId,
        frame: u32,
        element_id: ElementId,
        new_transform: Transform2D,
    ) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            element_id,
            new_transform,
            old_transform: None,
            resolved_keyframe_start: None,
        }
    }
}

impl Command for UpdateElementTransformCommand {
    fn description(&self) -> &str {
        "Transform Element"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let (kf_start, kf) = layer
            .keyframe_at_mut(self.frame)
            .ok_or(ModelError::KeyframeNotFound(self.frame))?;
        let elements = kf
            .content
            .as_vector_mut()
            .ok_or_else(|| ModelError::ElementNotFound(self.element_id.to_string()))?;
        let el = elements
            .iter_mut()
            .find(|e| e.id() == self.element_id)
            .ok_or_else(|| ModelError::ElementNotFound(self.element_id.to_string()))?;
        let transform = el.transform_mut().ok_or_else(|| {
            ModelError::CommandError("element does not have a Transform2D".to_string())
        })?;
        self.old_transform = Some(*transform);
        self.resolved_keyframe_start = Some(kf_start);
        *transform = self.new_transform;
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let old = self
            .old_transform
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let kf_start = self
            .resolved_keyframe_start
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&kf_start)
            .ok_or(ModelError::KeyframeNotFound(kf_start))?;
        let elements = kf
            .content
            .as_vector_mut()
            .ok_or_else(|| ModelError::ElementNotFound(self.element_id.to_string()))?;
        let el = elements
            .iter_mut()
            .find(|e| e.id() == self.element_id)
            .ok_or_else(|| ModelError::ElementNotFound(self.element_id.to_string()))?;
        let transform = el.transform_mut().ok_or_else(|| {
            ModelError::CommandError("element does not have a Transform2D".to_string())
        })?;
        *transform = old;
        Ok(())
    }
}

/// Updates fill and/or stroke styles of a `VectorShape` inside a `VectorObject`.
#[derive(Debug, Clone)]
pub struct UpdateShapeStyleCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub group_id: ElementId,
    pub shape_id: ElementId,
    pub new_fill: Option<FillStyle>,
    pub new_stroke: Option<StrokeStyle>,
    old_styles: Option<(u32, Option<FillStyle>, Option<StrokeStyle>)>,
}

impl UpdateShapeStyleCommand {
    pub fn new(
        scene_id: SceneId,
        layer_id: LayerId,
        frame: u32,
        group_id: ElementId,
        shape_id: ElementId,
        new_fill: Option<FillStyle>,
        new_stroke: Option<StrokeStyle>,
    ) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            group_id,
            shape_id,
            new_fill,
            new_stroke,
            old_styles: None,
        }
    }
}

impl Command for UpdateShapeStyleCommand {
    fn description(&self) -> &str {
        "Update Shape Style"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let (kf_start, kf) = layer
            .keyframe_at_mut(self.frame)
            .ok_or(ModelError::KeyframeNotFound(self.frame))?;
        let elements = kf
            .content
            .as_vector_mut()
            .ok_or_else(|| ModelError::ElementNotFound(self.group_id.to_string()))?;
        for el in elements {
            if let DisplayElement::VectorObject(group) = el
                && group.id == self.group_id
                && let Some(shape) = group.shapes.iter_mut().find(|s| s.id == self.shape_id)
            {
                let old_fill = std::mem::replace(&mut shape.fill, self.new_fill.clone());
                let old_stroke = std::mem::replace(&mut shape.stroke, self.new_stroke.clone());
                self.old_styles = Some((kf_start, old_fill, old_stroke));
                return Ok(());
            }
        }
        Err(ModelError::ElementNotFound(self.shape_id.to_string()))
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let (kf_start, old_fill, old_stroke) = self
            .old_styles
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&kf_start)
            .ok_or(ModelError::KeyframeNotFound(kf_start))?;
        let elements = kf
            .content
            .as_vector_mut()
            .ok_or_else(|| ModelError::ElementNotFound(self.group_id.to_string()))?;
        for el in elements {
            if let DisplayElement::VectorObject(group) = el
                && group.id == self.group_id
                && let Some(shape) = group.shapes.iter_mut().find(|s| s.id == self.shape_id)
            {
                shape.fill = old_fill;
                shape.stroke = old_stroke;
                return Ok(());
            }
        }
        Err(ModelError::ElementNotFound(self.shape_id.to_string()))
    }
}

/// Inserts a frame (`F5`) on a layer.
#[derive(Debug, Clone)]
pub struct InsertFrameCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    prev_keyframes: Option<BTreeMap<u32, Keyframe>>,
}

impl InsertFrameCommand {
    pub fn new(scene_id: SceneId, layer_id: LayerId, frame: u32) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            prev_keyframes: None,
        }
    }
}

impl Command for InsertFrameCommand {
    fn description(&self) -> &str {
        "Insert Frame (F5)"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let snapshot = layer.keyframes.clone();
        layer.insert_frame(self.frame)?;
        self.prev_keyframes = Some(snapshot);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let snapshot = self
            .prev_keyframes
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        layer.keyframes = snapshot;
        Ok(())
    }
}

/// Removes a frame (`Shift+F5`) on a layer.
#[derive(Debug, Clone)]
pub struct RemoveFrameCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    prev_keyframes: Option<BTreeMap<u32, Keyframe>>,
}

impl RemoveFrameCommand {
    pub fn new(scene_id: SceneId, layer_id: LayerId, frame: u32) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            prev_keyframes: None,
        }
    }
}

impl Command for RemoveFrameCommand {
    fn description(&self) -> &str {
        "Remove Frame"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let snapshot = layer.keyframes.clone();
        layer.remove_frame(self.frame)?;
        self.prev_keyframes = Some(snapshot);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let snapshot = self
            .prev_keyframes
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        layer.keyframes = snapshot;
        Ok(())
    }
}

/// Inserts a keyframe (`F6`) on a layer.
#[derive(Debug, Clone)]
pub struct InsertKeyframeCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    prev_keyframes: Option<BTreeMap<u32, Keyframe>>,
}

impl InsertKeyframeCommand {
    pub fn new(scene_id: SceneId, layer_id: LayerId, frame: u32) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            prev_keyframes: None,
        }
    }
}

impl Command for InsertKeyframeCommand {
    fn description(&self) -> &str {
        "Insert Keyframe (F6)"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let snapshot = layer.keyframes.clone();
        layer.insert_keyframe(self.frame)?;
        self.prev_keyframes = Some(snapshot);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let snapshot = self
            .prev_keyframes
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        layer.keyframes = snapshot;
        Ok(())
    }
}

/// Inserts a blank keyframe (`F7`) on a layer.
#[derive(Debug, Clone)]
pub struct InsertBlankKeyframeCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    prev_keyframes: Option<BTreeMap<u32, Keyframe>>,
}

impl InsertBlankKeyframeCommand {
    pub fn new(scene_id: SceneId, layer_id: LayerId, frame: u32) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            prev_keyframes: None,
        }
    }
}

impl Command for InsertBlankKeyframeCommand {
    fn description(&self) -> &str {
        "Insert Blank Keyframe (F7)"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let snapshot = layer.keyframes.clone();
        layer.insert_blank_keyframe(self.frame)?;
        self.prev_keyframes = Some(snapshot);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let snapshot = self
            .prev_keyframes
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        layer.keyframes = snapshot;
        Ok(())
    }
}

/// Moves a keyframe from `from` to `to` on a layer.
#[derive(Debug, Clone)]
pub struct MoveKeyframeCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub from: u32,
    pub to: u32,
}

impl MoveKeyframeCommand {
    pub fn new(scene_id: SceneId, layer_id: LayerId, from: u32, to: u32) -> Self {
        Self {
            scene_id,
            layer_id,
            from,
            to,
        }
    }
}

impl Command for MoveKeyframeCommand {
    fn description(&self) -> &str {
        "Move Keyframe"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        layer.move_keyframe(self.from, self.to)
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        layer.move_keyframe(self.to, self.from)
    }
}

/// Sets or clears a classic tween on the keyframe active at `frame`.
#[derive(Debug, Clone)]
pub struct SetTweenCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub tween: Option<TweenConfig>,
    old_tween: Option<(u32, Option<TweenConfig>)>,
}

impl SetTweenCommand {
    pub fn new(
        scene_id: SceneId,
        layer_id: LayerId,
        frame: u32,
        tween: Option<TweenConfig>,
    ) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            tween,
            old_tween: None,
        }
    }
}

impl Command for SetTweenCommand {
    fn description(&self) -> &str {
        "Set Tween"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let (kf_start, kf) = layer
            .keyframe_at_mut(self.frame)
            .ok_or(ModelError::KeyframeNotFound(self.frame))?;
        let prev = std::mem::replace(&mut kf.tween, self.tween.clone());
        self.old_tween = Some((kf_start, prev));
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let (kf_start, prev) = self
            .old_tween
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&kf_start)
            .ok_or(ModelError::KeyframeNotFound(kf_start))?;
        kf.tween = prev;
        Ok(())
    }
}

/// Adds a new layer at `index` (or at the top of the stack if `index` is `None`).
#[derive(Debug, Clone)]
pub struct AddLayerCommand {
    pub scene_id: SceneId,
    pub layer: Layer,
    pub index: Option<usize>,
    inserted_at: Option<usize>,
}

impl AddLayerCommand {
    pub fn new(scene_id: SceneId, layer: Layer, index: Option<usize>) -> Self {
        Self {
            scene_id,
            layer,
            index,
            inserted_at: None,
        }
    }
}

impl Command for AddLayerCommand {
    fn description(&self) -> &str {
        "Add Layer"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let timeline = find_timeline_mut(project, self.scene_id)?;
        let idx = self.index.unwrap_or(timeline.layers.len());
        if idx > timeline.layers.len() {
            return Err(ModelError::InvalidLayerIndex {
                index: idx,
                len: timeline.layers.len(),
            });
        }
        timeline.layers.insert(idx, self.layer.clone());
        self.inserted_at = Some(idx);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let idx = self
            .inserted_at
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let timeline = find_timeline_mut(project, self.scene_id)?;
        if idx >= timeline.layers.len() {
            return Err(ModelError::InvalidLayerIndex {
                index: idx,
                len: timeline.layers.len(),
            });
        }
        timeline.layers.remove(idx);
        Ok(())
    }
}

/// Removes a layer by [`LayerId`].
#[derive(Debug, Clone)]
pub struct RemoveLayerCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    removed: Option<(usize, Layer)>,
}

impl RemoveLayerCommand {
    pub fn new(scene_id: SceneId, layer_id: LayerId) -> Self {
        Self {
            scene_id,
            layer_id,
            removed: None,
        }
    }
}

impl Command for RemoveLayerCommand {
    fn description(&self) -> &str {
        "Remove Layer"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let timeline = find_timeline_mut(project, self.scene_id)?;
        let idx = timeline
            .layer_index(self.layer_id)
            .ok_or_else(|| ModelError::LayerNotFound(self.layer_id.to_string()))?;
        let layer = timeline.layers.remove(idx);
        self.removed = Some((idx, layer));
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let (idx, layer) = self
            .removed
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let timeline = find_timeline_mut(project, self.scene_id)?;
        let insert_idx = idx.min(timeline.layers.len());
        timeline.layers.insert(insert_idx, layer);
        Ok(())
    }
}

/// Reorders a layer from `from_index` to `to_index` in the layer Z-order stack.
#[derive(Debug, Clone)]
pub struct ReorderLayerCommand {
    pub scene_id: SceneId,
    pub from_index: usize,
    pub to_index: usize,
}

impl ReorderLayerCommand {
    pub fn new(scene_id: SceneId, from_index: usize, to_index: usize) -> Self {
        Self {
            scene_id,
            from_index,
            to_index,
        }
    }
}

impl Command for ReorderLayerCommand {
    fn description(&self) -> &str {
        "Reorder Layer"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let timeline = find_timeline_mut(project, self.scene_id)?;
        let len = timeline.layers.len();
        if self.from_index >= len {
            return Err(ModelError::InvalidLayerIndex {
                index: self.from_index,
                len,
            });
        }
        if self.to_index >= len {
            return Err(ModelError::InvalidLayerIndex {
                index: self.to_index,
                len,
            });
        }
        let layer = timeline.layers.remove(self.from_index);
        timeline.layers.insert(self.to_index, layer);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let timeline = find_timeline_mut(project, self.scene_id)?;
        let len = timeline.layers.len();
        if self.to_index >= len || self.from_index >= len {
            return Err(ModelError::InvalidLayerIndex {
                index: self.to_index,
                len,
            });
        }
        let layer = timeline.layers.remove(self.to_index);
        timeline.layers.insert(self.from_index, layer);
        Ok(())
    }
}

/// Property update variant for [`UpdateLayerStateCommand`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LayerStateChange {
    Visible(bool),
    Locked(bool),
    OutlineMode(bool),
    Name(String),
    Opacity(f32),
    BlendMode(BlendMode),
}

/// Updates visibility, lock, outline mode, name, opacity, or blend mode on a layer.
#[derive(Debug, Clone)]
pub struct UpdateLayerStateCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub change: LayerStateChange,
    previous: Option<LayerStateChange>,
}

impl UpdateLayerStateCommand {
    pub fn new(scene_id: SceneId, layer_id: LayerId, change: LayerStateChange) -> Self {
        Self {
            scene_id,
            layer_id,
            change,
            previous: None,
        }
    }
}

impl Command for UpdateLayerStateCommand {
    fn description(&self) -> &str {
        "Update Layer State"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let prev = match &self.change {
            LayerStateChange::Visible(v) => {
                let old = layer.visible;
                layer.visible = *v;
                LayerStateChange::Visible(old)
            }
            LayerStateChange::Locked(v) => {
                let old = layer.locked;
                layer.locked = *v;
                LayerStateChange::Locked(old)
            }
            LayerStateChange::OutlineMode(v) => {
                let old = layer.outline_mode;
                layer.outline_mode = *v;
                LayerStateChange::OutlineMode(old)
            }
            LayerStateChange::Name(name) => {
                let old = std::mem::replace(&mut layer.name, name.clone());
                LayerStateChange::Name(old)
            }
            LayerStateChange::Opacity(opacity) => {
                let old = layer.opacity;
                layer.opacity = *opacity;
                LayerStateChange::Opacity(old)
            }
            LayerStateChange::BlendMode(mode) => {
                let old = layer.blend_mode;
                layer.blend_mode = *mode;
                LayerStateChange::BlendMode(old)
            }
        };
        self.previous = Some(prev);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let prev = self
            .previous
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        match prev {
            LayerStateChange::Visible(v) => layer.visible = v,
            LayerStateChange::Locked(v) => layer.locked = v,
            LayerStateChange::OutlineMode(v) => layer.outline_mode = v,
            LayerStateChange::Name(name) => layer.name = name,
            LayerStateChange::Opacity(opacity) => layer.opacity = opacity,
            LayerStateChange::BlendMode(mode) => layer.blend_mode = mode,
        }
        Ok(())
    }
}

/// Adds a linked [`ColorSwatch`] to the project library.
#[derive(Debug, Clone)]
pub struct AddSwatchCommand {
    pub swatch: ColorSwatch,
}

impl AddSwatchCommand {
    pub fn new(swatch: ColorSwatch) -> Self {
        Self { swatch }
    }
}

impl Command for AddSwatchCommand {
    fn description(&self) -> &str {
        "Add Color Swatch"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        project
            .library
            .swatches
            .insert(self.swatch.id, self.swatch.clone());
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        project.library.swatches.remove(&self.swatch.id);
        Ok(())
    }
}

/// Updates an existing [`ColorSwatch`] in the project library.
#[derive(Debug, Clone)]
pub struct UpdateSwatchCommand {
    pub swatch: ColorSwatch,
    old_swatch: Option<ColorSwatch>,
}

impl UpdateSwatchCommand {
    pub fn new(swatch: ColorSwatch) -> Self {
        Self {
            swatch,
            old_swatch: None,
        }
    }
}

impl Command for UpdateSwatchCommand {
    fn description(&self) -> &str {
        "Update Color Swatch"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let entry = project
            .library
            .swatches
            .get_mut(&self.swatch.id)
            .ok_or_else(|| ModelError::SwatchNotFound(self.swatch.id.to_string()))?;
        let prev = std::mem::replace(entry, self.swatch.clone());
        self.old_swatch = Some(prev);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let prev = self
            .old_swatch
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let id: ColorSwatchId = prev.id;
        project.library.swatches.insert(id, prev);
        Ok(())
    }
}

/// Converts selected elements in a keyframe into a reusable [`Symbol`] (`F8`)
/// and replaces them with a [`SymbolInstance`].
#[derive(Debug, Clone)]
pub struct ConvertSelectionToSymbolCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub element_ids: Vec<ElementId>,
    pub symbol_name: String,
    pub symbol_kind: SymbolKind,
    pub pivot: [f64; 2],
    symbol_id: SymbolId,
    instance_id: ElementId,
    saved_state: Option<ConvertToSymbolUndoState>,
}

#[derive(Debug, Clone)]
struct ConvertToSymbolUndoState {
    keyframe_start: u32,
    removed_elements: Vec<(usize, DisplayElement)>,
}

impl ConvertSelectionToSymbolCommand {
    pub fn new(
        scene_id: SceneId,
        layer_id: LayerId,
        frame: u32,
        element_ids: Vec<ElementId>,
        symbol_name: impl Into<String>,
        symbol_kind: SymbolKind,
        pivot: [f64; 2],
    ) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            element_ids,
            symbol_name: symbol_name.into(),
            symbol_kind,
            pivot,
            symbol_id: SymbolId::new(),
            instance_id: ElementId::new(),
            saved_state: None,
        }
    }

    pub fn symbol_id(&self) -> SymbolId {
        self.symbol_id
    }

    pub fn instance_id(&self) -> ElementId {
        self.instance_id
    }
}

impl Command for ConvertSelectionToSymbolCommand {
    fn description(&self) -> &str {
        "Convert to Symbol (F8)"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        if self.element_ids.is_empty() {
            return Err(ModelError::CommandError(
                "cannot convert empty selection to symbol".to_string(),
            ));
        }

        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let (kf_start, kf) = layer
            .keyframe_at_mut(self.frame)
            .ok_or(ModelError::KeyframeNotFound(self.frame))?;
        let elements = kf
            .content
            .as_vector_mut()
            .ok_or_else(|| ModelError::ElementNotFound(self.element_ids[0].to_string()))?;

        // Collect selected elements in their original order.
        let mut removed_elements = Vec::new();
        for (idx, el) in elements.iter().enumerate() {
            if self.element_ids.contains(&el.id()) {
                removed_elements.push((idx, el.clone()));
            }
        }
        if removed_elements.len() != self.element_ids.len() {
            return Err(ModelError::ElementNotFound(
                "one or more selected elements not found".to_string(),
            ));
        }

        let insert_pos = removed_elements[0].0;
        let symbol_elements: Vec<DisplayElement> = removed_elements
            .iter()
            .map(|(_, el)| {
                let mut cloned = el.clone();
                if let Some(t) = cloned.transform_mut() {
                    t.x -= self.pivot[0];
                    t.y -= self.pivot[1];
                }
                cloned
            })
            .collect();

        // Remove selected elements from the source keyframe.
        for &(idx, _) in removed_elements.iter().rev() {
            elements.remove(idx);
        }

        // Insert SymbolInstance at the earliest selected index.
        let instance = DisplayElement::SymbolInstance(SymbolInstance {
            id: self.instance_id,
            symbol_id: self.symbol_id,
            transform: Transform2D {
                x: self.pivot[0],
                y: self.pivot[1],
                ..Transform2D::IDENTITY
            },
            color_effect: ColorEffect::default(),
            playback: SymbolPlayback::Loop,
            first_frame: 0,
            blend_mode: BlendMode::Normal,
        });
        let clamped_pos = insert_pos.min(elements.len());
        elements.insert(clamped_pos, instance);

        // Register symbol in the project library.
        let mut sym_layer = Layer::new_default("Layer 1");
        if let Some(sym_kf) = sym_layer.keyframes.get_mut(&0) {
            sym_kf.content = KeyframeContent::Vector(symbol_elements);
        }
        let symbol = Symbol {
            id: self.symbol_id,
            name: self.symbol_name.clone(),
            kind: self.symbol_kind,
            timeline: Timeline {
                layers: vec![sym_layer],
            },
            pivot: [0.0, 0.0],
            folder_id: None,
        };
        project.library.symbols.insert(self.symbol_id, symbol);

        self.saved_state = Some(ConvertToSymbolUndoState {
            keyframe_start: kf_start,
            removed_elements,
        });
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let state = self
            .saved_state
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;

        project.library.symbols.remove(&self.symbol_id);

        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&state.keyframe_start)
            .ok_or(ModelError::KeyframeNotFound(state.keyframe_start))?;
        let elements = kf.content.ensure_vector_mut()?;
        elements.retain(|el| el.id() != self.instance_id);
        for (idx, el) in state.removed_elements {
            let insert_idx = idx.min(elements.len());
            elements.insert(insert_idx, el);
        }
        Ok(())
    }
}
