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
            source_link: None,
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

/// Duplicates one or more selected elements in a keyframe with a positional offset (`Ctrl+D`).
#[derive(Debug, Clone)]
pub struct DuplicateElementsCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub source_ids: Vec<ElementId>,
    pub offset: [f64; 2],
    created_ids: Vec<ElementId>,
    keyframe_start: Option<u32>,
}

impl DuplicateElementsCommand {
    pub fn new(
        scene_id: SceneId,
        layer_id: LayerId,
        frame: u32,
        source_ids: Vec<ElementId>,
        offset: [f64; 2],
    ) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            source_ids,
            offset,
            created_ids: Vec::new(),
            keyframe_start: None,
        }
    }

    pub fn created_ids(&self) -> &[ElementId] {
        &self.created_ids
    }
}

impl Command for DuplicateElementsCommand {
    fn description(&self) -> &str {
        "Duplicate Selection (Ctrl+D)"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        if self.source_ids.is_empty() {
            return Err(ModelError::CommandError(
                "cannot duplicate empty selection".to_string(),
            ));
        }

        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let (kf_start, kf) = layer
            .keyframe_at_mut(self.frame)
            .ok_or(ModelError::KeyframeNotFound(self.frame))?;
        let elements = kf
            .content
            .as_vector_mut()
            .ok_or_else(|| ModelError::ElementNotFound(self.source_ids[0].to_string()))?;

        let mut clones = Vec::new();
        let mut new_ids = Vec::new();
        for el in elements.iter() {
            if !self.source_ids.contains(&el.id()) {
                continue;
            }
            let mut cloned = clone_element_with_fresh_ids(el);
            if let Some(t) = cloned.transform_mut() {
                t.x += self.offset[0];
                t.y += self.offset[1];
            }
            new_ids.push(cloned.id());
            clones.push(cloned);
        }

        if clones.is_empty() {
            return Err(ModelError::ElementNotFound(
                "no matching elements to duplicate".to_string(),
            ));
        }

        elements.extend(clones);
        self.created_ids = new_ids;
        self.keyframe_start = Some(kf_start);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let kf_start = self
            .keyframe_start
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&kf_start)
            .ok_or(ModelError::KeyframeNotFound(kf_start))?;
        let elements = kf.content.ensure_vector_mut()?;
        elements.retain(|el| !self.created_ids.contains(&el.id()));
        Ok(())
    }
}

/// Breaks a [`SymbolInstance`] apart into editable elements in world space (`Ctrl+B`).
#[derive(Debug, Clone)]
pub struct BreakApartSymbolInstanceCommand {
    pub scene_id: SceneId,
    pub layer_id: LayerId,
    pub frame: u32,
    pub instance_id: ElementId,
    created_ids: Vec<ElementId>,
    saved_state: Option<BreakApartUndoState>,
}

#[derive(Debug, Clone)]
struct BreakApartUndoState {
    keyframe_start: u32,
    index: usize,
    original: DisplayElement,
}

impl BreakApartSymbolInstanceCommand {
    pub fn new(scene_id: SceneId, layer_id: LayerId, frame: u32, instance_id: ElementId) -> Self {
        Self {
            scene_id,
            layer_id,
            frame,
            instance_id,
            created_ids: Vec::new(),
            saved_state: None,
        }
    }

    pub fn created_ids(&self) -> &[ElementId] {
        &self.created_ids
    }
}

impl Command for BreakApartSymbolInstanceCommand {
    fn description(&self) -> &str {
        "Break Apart Symbol (Ctrl+B)"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let (kf_start, inst_idx, inst) = {
            let scene = project
                .scene(self.scene_id)
                .ok_or_else(|| ModelError::SceneNotFound(self.scene_id.to_string()))?;
            let layer = scene
                .timeline
                .layers
                .iter()
                .find(|l| l.id == self.layer_id)
                .ok_or_else(|| ModelError::LayerNotFound(self.layer_id.to_string()))?;
            let (kf_start, kf) = layer
                .keyframe_at(self.frame)
                .ok_or(ModelError::KeyframeNotFound(self.frame))?;
            let elements = kf
                .content
                .as_vector()
                .ok_or_else(|| ModelError::ElementNotFound(self.instance_id.to_string()))?;
            let (idx, el) = elements
                .iter()
                .enumerate()
                .find(|(_, e)| e.id() == self.instance_id)
                .ok_or_else(|| ModelError::ElementNotFound(self.instance_id.to_string()))?;
            let DisplayElement::SymbolInstance(sym_inst) = el else {
                return Err(ModelError::CommandError(
                    "selected element is not a SymbolInstance".to_string(),
                ));
            };
            (kf_start, idx, sym_inst.clone())
        };

        let symbol = project
            .library
            .symbols
            .get(&inst.symbol_id)
            .ok_or_else(|| ModelError::SymbolNotFound(inst.symbol_id.to_string()))?
            .clone();

        let sym_frame = match inst.playback {
            SymbolPlayback::SingleFrame { frame } => frame,
            SymbolPlayback::Loop | SymbolPlayback::PlayOnce => inst.first_frame,
        };

        let parent_affine = inst.transform.to_affine();
        let mut unpacked: Vec<DisplayElement> = Vec::new();
        for sym_layer in &symbol.timeline.layers {
            if !sym_layer.visible
                || matches!(
                    sym_layer.kind,
                    crate::timeline::LayerKind::Audio | crate::timeline::LayerKind::Folder
                )
            {
                continue;
            }
            let Some((_, sym_kf)) = sym_layer
                .keyframe_at(sym_frame)
                .or_else(|| sym_layer.keyframe_at(0))
            else {
                continue;
            };
            let Some(sym_els) = sym_kf.content.as_vector() else {
                continue;
            };
            for child in sym_els {
                let mut cloned = clone_element_with_fresh_ids(child);
                match &mut cloned {
                    DisplayElement::VectorObject(group) => {
                        let combined = parent_affine * group.transform.to_affine();
                        for shape in &mut group.shapes {
                            let mut bez = shape.path.to_kurbo();
                            bez.apply_affine(combined);
                            shape.path = crate::elements::SerializableBezPath::from(&bez);
                        }
                        group.transform = Transform2D::IDENTITY;
                    }
                    other => {
                        if let Some(t) = other.transform_mut() {
                            let pos = parent_affine * kurbo::Point::new(t.x, t.y);
                            t.x = pos.x;
                            t.y = pos.y;
                            t.scale_x *= inst.transform.scale_x;
                            t.scale_y *= inst.transform.scale_y;
                            t.rotation += inst.transform.rotation;
                        }
                    }
                }
                unpacked.push(cloned);
            }
        }

        let created_ids: Vec<ElementId> = unpacked.iter().map(|e| e.id()).collect();

        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&kf_start)
            .ok_or(ModelError::KeyframeNotFound(kf_start))?;
        let elements = kf.content.ensure_vector_mut()?;
        let original = elements.remove(inst_idx);
        for (offset, el) in unpacked.into_iter().enumerate() {
            elements.insert(inst_idx + offset, el);
        }

        self.created_ids = created_ids;
        self.saved_state = Some(BreakApartUndoState {
            keyframe_start: kf_start,
            index: inst_idx,
            original,
        });
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let state = self
            .saved_state
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let layer = find_layer_mut(project, self.scene_id, self.layer_id)?;
        let kf = layer
            .keyframes
            .get_mut(&state.keyframe_start)
            .ok_or(ModelError::KeyframeNotFound(state.keyframe_start))?;
        let elements = kf.content.ensure_vector_mut()?;
        elements.retain(|el| !self.created_ids.contains(&el.id()));
        let insert_idx = state.index.min(elements.len());
        elements.insert(insert_idx, state.original);
        Ok(())
    }
}

/// Renames an existing [`Symbol`] in the project library.
#[derive(Debug, Clone)]
pub struct RenameSymbolCommand {
    pub symbol_id: SymbolId,
    pub new_name: String,
    old_name: Option<String>,
}

impl RenameSymbolCommand {
    pub fn new(symbol_id: SymbolId, new_name: impl Into<String>) -> Self {
        Self {
            symbol_id,
            new_name: new_name.into(),
            old_name: None,
        }
    }
}

impl Command for RenameSymbolCommand {
    fn description(&self) -> &str {
        "Rename Symbol"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let sym = project
            .library
            .symbols
            .get_mut(&self.symbol_id)
            .ok_or_else(|| ModelError::SymbolNotFound(self.symbol_id.to_string()))?;
        self.old_name = Some(std::mem::replace(&mut sym.name, self.new_name.clone()));
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let prev = self
            .old_name
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let sym = project
            .library
            .symbols
            .get_mut(&self.symbol_id)
            .ok_or_else(|| ModelError::SymbolNotFound(self.symbol_id.to_string()))?;
        sym.name = prev;
        Ok(())
    }
}

/// Deletes a [`Symbol`] from the project library (undoable).
#[derive(Debug, Clone)]
pub struct DeleteSymbolCommand {
    pub symbol_id: SymbolId,
    removed: Option<Symbol>,
}

impl DeleteSymbolCommand {
    pub fn new(symbol_id: SymbolId) -> Self {
        Self {
            symbol_id,
            removed: None,
        }
    }
}

impl Command for DeleteSymbolCommand {
    fn description(&self) -> &str {
        "Delete Symbol"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let sym = project
            .library
            .symbols
            .remove(&self.symbol_id)
            .ok_or_else(|| ModelError::SymbolNotFound(self.symbol_id.to_string()))?;
        self.removed = Some(sym);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let sym = self
            .removed
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        project.library.symbols.insert(sym.id, sym);
        Ok(())
    }
}

fn clone_element_with_fresh_ids(el: &DisplayElement) -> DisplayElement {
    let mut cloned = el.clone();
    match &mut cloned {
        DisplayElement::VectorObject(g) => {
            g.id = ElementId::new();
            for s in &mut g.shapes {
                s.id = ElementId::new();
            }
        }
        DisplayElement::PlanarCanvas(p) => p.id = ElementId::new(),
        DisplayElement::SymbolInstance(s) => s.id = ElementId::new(),
        DisplayElement::BitmapInstance(b) => b.id = ElementId::new(),
        DisplayElement::Text(t) => t.id = ElementId::new(),
    }
    cloned
}

/// 9-point anchor grid controlling how existing stage artwork is repositioned
/// when the stage dimensions change without scaling content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StageResizeAnchor {
    #[default]
    TopLeft,
    TopCenter,
    TopRight,
    MiddleLeft,
    Center,
    MiddleRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl StageResizeAnchor {
    /// Returns `(fx, fy)` in `{0.0, 0.5, 1.0}` such that artwork shifts by
    /// `dx = (new_w - old_w) * fx`, `dy = (new_h - old_h) * fy`.
    pub const fn offset_factors(self) -> (f64, f64) {
        match self {
            Self::TopLeft => (0.0, 0.0),
            Self::TopCenter => (0.5, 0.0),
            Self::TopRight => (1.0, 0.0),
            Self::MiddleLeft => (0.0, 0.5),
            Self::Center => (0.5, 0.5),
            Self::MiddleRight => (1.0, 0.5),
            Self::BottomLeft => (0.0, 1.0),
            Self::BottomCenter => (0.5, 1.0),
            Self::BottomRight => (1.0, 1.0),
        }
    }
}

/// Undoable update of document-level stage settings (`width`, `height`, `fps`, `background_color`,
/// `audio_sample_rate`) and metadata (`title`, `author`, `description`), with Flash-compatible
/// 9-point anchor shifting or proportional content scaling across all scenes.
#[derive(Debug, Clone)]
pub struct UpdateDocumentSettingsCommand {
    pub new_settings: crate::project::StageSettings,
    pub new_metadata: crate::project::ProjectMetadata,
    pub anchor: StageResizeAnchor,
    pub scale_content: bool,
    old_settings: Option<crate::project::StageSettings>,
    old_metadata: Option<crate::project::ProjectMetadata>,
    old_scenes: Option<Vec<crate::project::Scene>>,
}

impl UpdateDocumentSettingsCommand {
    pub fn new(
        new_settings: crate::project::StageSettings,
        new_metadata: crate::project::ProjectMetadata,
        anchor: StageResizeAnchor,
        scale_content: bool,
    ) -> Self {
        Self {
            new_settings,
            new_metadata,
            anchor,
            scale_content,
            old_settings: None,
            old_metadata: None,
            old_scenes: None,
        }
    }
}

impl Command for UpdateDocumentSettingsCommand {
    fn description(&self) -> &str {
        "Update Document Settings"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        if self.new_settings.width == 0 || self.new_settings.height == 0 {
            return Err(ModelError::CommandError(
                "stage dimensions must be positive".to_string(),
            ));
        }
        if self.new_settings.fps.num == 0 || self.new_settings.fps.den == 0 {
            return Err(ModelError::InvalidFrameRate {
                num: self.new_settings.fps.num,
                den: self.new_settings.fps.den,
            });
        }

        let old_w = project.settings.width;
        let old_h = project.settings.height;
        let new_w = self.new_settings.width;
        let new_h = self.new_settings.height;

        self.old_settings = Some(project.settings.clone());
        self.old_metadata = Some(project.metadata.clone());

        let dims_changed = old_w != new_w || old_h != new_h;
        if dims_changed && old_w > 0 && old_h > 0 {
            let (fx, fy) = self.anchor.offset_factors();
            let needs_scene_mutation = self.scale_content || fx != 0.0 || fy != 0.0;
            if needs_scene_mutation {
                self.old_scenes = Some(project.scenes.clone());
                if self.scale_content {
                    let sx = f64::from(new_w) / f64::from(old_w);
                    let sy = f64::from(new_h) / f64::from(old_h);
                    for scene in &mut project.scenes {
                        for layer in &mut scene.timeline.layers {
                            for kf in layer.keyframes.values_mut() {
                                if let KeyframeContent::Vector(elements) = &mut kf.content {
                                    for el in elements {
                                        if let Some(tr) = el.transform_mut() {
                                            tr.x *= sx;
                                            tr.y *= sy;
                                            tr.scale_x *= sx;
                                            tr.scale_y *= sy;
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(cam) = &mut scene.camera {
                            for ck in cam.keyframes.values_mut() {
                                ck.position[0] *= sx;
                                ck.position[1] *= sy;
                            }
                        }
                    }
                } else {
                    let dx = (f64::from(new_w) - f64::from(old_w)) * fx;
                    let dy = (f64::from(new_h) - f64::from(old_h)) * fy;
                    for scene in &mut project.scenes {
                        for layer in &mut scene.timeline.layers {
                            for kf in layer.keyframes.values_mut() {
                                if let KeyframeContent::Vector(elements) = &mut kf.content {
                                    for el in elements {
                                        if let Some(tr) = el.transform_mut() {
                                            tr.x += dx;
                                            tr.y += dy;
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(cam) = &mut scene.camera {
                            for ck in cam.keyframes.values_mut() {
                                ck.position[0] += dx;
                                ck.position[1] += dy;
                            }
                        }
                    }
                }
            } else {
                self.old_scenes = None;
            }
        } else {
            self.old_scenes = None;
        }

        project.settings = self.new_settings.clone();
        project.metadata = self.new_metadata.clone();
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let old_settings = self
            .old_settings
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let old_metadata = self
            .old_metadata
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        project.settings = old_settings;
        project.metadata = old_metadata;
        if let Some(old_scenes) = self.old_scenes.take() {
            project.scenes = old_scenes;
        }
        Ok(())
    }
}

// ============================================================================
// Scene Management Commands (Flash Shift+F2 Scene Panel)
// ============================================================================

/// Adds a new [`Scene`] at `insert_index` (clamped to `project.scenes.len()`).
#[derive(Debug, Clone)]
pub struct AddSceneCommand {
    pub scene: crate::project::Scene,
    pub insert_index: usize,
    inserted_at: Option<usize>,
}

impl AddSceneCommand {
    pub fn new(name: impl Into<String>, insert_index: usize) -> Self {
        Self {
            scene: crate::project::Scene::new_default(name),
            insert_index,
            inserted_at: None,
        }
    }
}

impl Command for AddSceneCommand {
    fn description(&self) -> &str {
        "Add Scene"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let idx = self.insert_index.min(project.scenes.len());
        project.scenes.insert(idx, self.scene.clone());
        self.inserted_at = Some(idx);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let idx = self
            .inserted_at
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        if idx >= project.scenes.len() {
            return Err(ModelError::CommandError(
                "scene index out of bounds on undo".to_string(),
            ));
        }
        project.scenes.remove(idx);
        Ok(())
    }
}

/// Duplicates an existing [`Scene`] with fresh IDs and inserts it immediately after the source.
#[derive(Debug, Clone)]
pub struct DuplicateSceneCommand {
    pub source_index: usize,
    pub new_name: String,
    inserted_at: Option<usize>,
}

impl DuplicateSceneCommand {
    pub fn new(source_index: usize, new_name: impl Into<String>) -> Self {
        Self {
            source_index,
            new_name: new_name.into(),
            inserted_at: None,
        }
    }
}

impl Command for DuplicateSceneCommand {
    fn description(&self) -> &str {
        "Duplicate Scene"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let source = project
            .scenes
            .get(self.source_index)
            .ok_or_else(|| ModelError::CommandError("source scene index out of bounds".to_string()))?
            .clone();
        let mut dup = clone_scene_with_fresh_ids(&source);
        dup.name = self.new_name.clone();
        let idx = (self.source_index + 1).min(project.scenes.len());
        project.scenes.insert(idx, dup);
        self.inserted_at = Some(idx);
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let idx = self
            .inserted_at
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        if idx >= project.scenes.len() {
            return Err(ModelError::CommandError(
                "scene index out of bounds on undo".to_string(),
            ));
        }
        project.scenes.remove(idx);
        Ok(())
    }
}

/// Deletes a [`Scene`] by index (refusing to delete the last remaining scene).
#[derive(Debug, Clone)]
pub struct DeleteSceneCommand {
    pub scene_index: usize,
    removed: Option<crate::project::Scene>,
}

impl DeleteSceneCommand {
    pub fn new(scene_index: usize) -> Self {
        Self {
            scene_index,
            removed: None,
        }
    }
}

impl Command for DeleteSceneCommand {
    fn description(&self) -> &str {
        "Delete Scene"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        if project.scenes.len() <= 1 {
            return Err(ModelError::CommandError(
                "cannot delete the only remaining scene".to_string(),
            ));
        }
        if self.scene_index >= project.scenes.len() {
            return Err(ModelError::CommandError(
                "scene index out of bounds".to_string(),
            ));
        }
        self.removed = Some(project.scenes.remove(self.scene_index));
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let scene = self
            .removed
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let idx = self.scene_index.min(project.scenes.len());
        project.scenes.insert(idx, scene);
        Ok(())
    }
}

/// Renames a [`Scene`] by index.
#[derive(Debug, Clone)]
pub struct RenameSceneCommand {
    pub scene_index: usize,
    pub new_name: String,
    old_name: Option<String>,
}

impl RenameSceneCommand {
    pub fn new(scene_index: usize, new_name: impl Into<String>) -> Self {
        Self {
            scene_index,
            new_name: new_name.into(),
            old_name: None,
        }
    }
}

impl Command for RenameSceneCommand {
    fn description(&self) -> &str {
        "Rename Scene"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let scene = project
            .scenes
            .get_mut(self.scene_index)
            .ok_or_else(|| ModelError::CommandError("scene index out of bounds".to_string()))?;
        self.old_name = Some(std::mem::replace(&mut scene.name, self.new_name.clone()));
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let prev = self
            .old_name
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        let scene = project
            .scenes
            .get_mut(self.scene_index)
            .ok_or_else(|| ModelError::CommandError("scene index out of bounds".to_string()))?;
        scene.name = prev;
        Ok(())
    }
}

/// Reorders a [`Scene`] from `from_index` to `to_index`.
#[derive(Debug, Clone)]
pub struct ReorderSceneCommand {
    pub from_index: usize,
    pub to_index: usize,
    executed: bool,
}

impl ReorderSceneCommand {
    pub fn new(from_index: usize, to_index: usize) -> Self {
        Self {
            from_index,
            to_index,
            executed: false,
        }
    }
}

impl Command for ReorderSceneCommand {
    fn description(&self) -> &str {
        "Reorder Scene"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let len = project.scenes.len();
        if self.from_index >= len || self.to_index >= len {
            return Err(ModelError::CommandError(
                "scene index out of bounds".to_string(),
            ));
        }
        let scene = project.scenes.remove(self.from_index);
        project.scenes.insert(self.to_index, scene);
        self.executed = true;
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        if !self.executed {
            return Err(ModelError::CommandError("command not executed".to_string()));
        }
        let scene = project.scenes.remove(self.to_index);
        project.scenes.insert(self.from_index, scene);
        self.executed = false;
        Ok(())
    }
}

fn clone_scene_with_fresh_ids(src: &crate::project::Scene) -> crate::project::Scene {
    let mut cloned = src.clone();
    cloned.id = SceneId::new();
    for layer in &mut cloned.timeline.layers {
        layer.id = LayerId::new();
        for kf in layer.keyframes.values_mut() {
            match &mut kf.content {
                KeyframeContent::Vector(elements) => {
                    *elements = elements.iter().map(clone_element_with_fresh_ids).collect();
                }
                KeyframeContent::Audio(audio) => {
                    for clip in &mut audio.clips {
                        clip.id = crate::ids::ClipId::new();
                    }
                }
                KeyframeContent::Empty => {}
            }
        }
    }
    cloned
}

// ============================================================================
// External / Master Library Commands (Authortime Sharing)
// ============================================================================

/// Summary returned after importing or syncing from an external master library.
#[derive(Debug, Clone, Default)]
pub struct ExternalLibrarySyncReport {
    pub symbols_imported_or_updated: usize,
    pub swatches_imported_or_updated: usize,
    pub imported_bitmap_ids: Vec<crate::ids::BitmapAssetId>,
    pub resolved_root_symbol_id: Option<SymbolId>,
}

/// Removes the external master link from a local [`Symbol`], converting it to a standalone local symbol.
#[derive(Debug, Clone)]
pub struct UnlinkSymbolCommand {
    pub symbol_id: SymbolId,
    old_link: Option<crate::elements::SymbolSourceLink>,
}

impl UnlinkSymbolCommand {
    pub fn new(symbol_id: SymbolId) -> Self {
        Self {
            symbol_id,
            old_link: None,
        }
    }
}

impl Command for UnlinkSymbolCommand {
    fn description(&self) -> &str {
        "Unlink External Symbol"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let sym = project
            .library
            .symbols
            .get_mut(&self.symbol_id)
            .ok_or_else(|| ModelError::SymbolNotFound(self.symbol_id.to_string()))?;
        self.old_link = sym.source_link.take();
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let sym = project
            .library
            .symbols
            .get_mut(&self.symbol_id)
            .ok_or_else(|| ModelError::SymbolNotFound(self.symbol_id.to_string()))?;
        sym.source_link = self.old_link.take();
        Ok(())
    }
}

/// Imports a symbol (and recursively all nested sub-symbols, linked swatches, and bitmap metadata)
/// from a master [`Library`] into the current project, optionally keeping an Authortime Sharing link.
#[derive(Debug, Clone)]
pub struct ImportExternalSymbolCommand {
    pub library_ref: crate::project::ExternalLibraryRef,
    pub master_library: crate::project::Library,
    pub source_symbol_id: SymbolId,
    pub linked: bool,
    pub report: ExternalLibrarySyncReport,
    old_library: Option<crate::project::Library>,
}

impl ImportExternalSymbolCommand {
    pub fn new(
        library_ref: crate::project::ExternalLibraryRef,
        master_library: crate::project::Library,
        source_symbol_id: SymbolId,
        linked: bool,
    ) -> Self {
        Self {
            library_ref,
            master_library,
            source_symbol_id,
            linked,
            report: ExternalLibrarySyncReport::default(),
            old_library: None,
        }
    }
}

impl Command for ImportExternalSymbolCommand {
    fn description(&self) -> &str {
        "Import External Symbol"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        if !self.master_library.symbols.contains_key(&self.source_symbol_id) {
            return Err(ModelError::SymbolNotFound(self.source_symbol_id.to_string()));
        }
        self.old_library = Some(project.library.clone());
        let lib_id = if self.linked {
            Some(ensure_external_library_ref(&mut project.library, &self.library_ref))
        } else {
            None
        };

        let mut visited = std::collections::HashMap::new();
        let mut report = ExternalLibrarySyncReport::default();
        let forced_root = self.report.resolved_root_symbol_id;
        let root_id = import_symbol_recursive(
            &mut project.library,
            &self.master_library,
            self.source_symbol_id,
            lib_id,
            forced_root,
            &mut visited,
            &mut report,
        )?;
        report.resolved_root_symbol_id = Some(root_id);
        self.report = report;
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let old_lib = self
            .old_library
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        project.library = old_lib;
        Ok(())
    }
}

/// Imports or updates all color swatches from an external master [`Library`].
#[derive(Debug, Clone)]
pub struct ImportExternalPaletteCommand {
    pub library_ref: crate::project::ExternalLibraryRef,
    pub master_library: crate::project::Library,
    pub linked: bool,
    pub imported_count: usize,
    old_library: Option<crate::project::Library>,
}

impl ImportExternalPaletteCommand {
    pub fn new(
        library_ref: crate::project::ExternalLibraryRef,
        master_library: crate::project::Library,
        linked: bool,
    ) -> Self {
        Self {
            library_ref,
            master_library,
            linked,
            imported_count: 0,
            old_library: None,
        }
    }
}

impl Command for ImportExternalPaletteCommand {
    fn description(&self) -> &str {
        "Import External Palette"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        self.old_library = Some(project.library.clone());
        let lib_id = if self.linked {
            Some(ensure_external_library_ref(&mut project.library, &self.library_ref))
        } else {
            None
        };
        let mut count = 0usize;
        let mut swatch_ids: Vec<ColorSwatchId> =
            self.master_library.swatches.keys().copied().collect();
        swatch_ids.sort();
        for sw_id in swatch_ids {
            if let Some(src_sw) = self.master_library.swatches.get(&sw_id) {
                import_or_update_swatch(&mut project.library, src_sw, lib_id);
                count += 1;
            }
        }
        self.imported_count = count;
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let old_lib = self
            .old_library
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        project.library = old_lib;
        Ok(())
    }
}

/// Synchronizes linked symbols and swatches from a loaded master [`Library`] in place,
/// preserving local `SymbolId`s and `ColorSwatchId`s so every scene instance updates immediately.
#[derive(Debug, Clone)]
pub struct SyncExternalLibraryCommand {
    pub library_id: crate::ids::ExternalLibraryId,
    pub master_library: crate::project::Library,
    /// When `Some(id)`, syncs only that specific local symbol (and its dependencies);
    /// when `None`, syncs all symbols and swatches linked to `library_id`.
    pub only_symbol_id: Option<SymbolId>,
    pub report: ExternalLibrarySyncReport,
    old_library: Option<crate::project::Library>,
}

impl SyncExternalLibraryCommand {
    pub fn new(
        library_id: crate::ids::ExternalLibraryId,
        master_library: crate::project::Library,
        only_symbol_id: Option<SymbolId>,
    ) -> Self {
        Self {
            library_id,
            master_library,
            only_symbol_id,
            report: ExternalLibrarySyncReport::default(),
            old_library: None,
        }
    }
}

impl Command for SyncExternalLibraryCommand {
    fn description(&self) -> &str {
        "Sync Linked Library Assets"
    }

    fn execute(&mut self, project: &mut Project) -> Result<(), ModelError> {
        self.old_library = Some(project.library.clone());
        let mut report = ExternalLibrarySyncReport::default();

        // 1. Sync linked swatches first (unless targeting a single symbol only).
        if self.only_symbol_id.is_none() {
            let linked_swatches: Vec<(ColorSwatchId, ColorSwatchId)> = project
                .library
                .swatches
                .values()
                .filter_map(|sw| {
                    let link = sw.source_link.as_ref()?;
                    if link.library_id == self.library_id {
                        Some((sw.id, link.source_swatch_id))
                    } else {
                        None
                    }
                })
                .collect();
            for (local_id, src_id) in linked_swatches {
                if let Some(src_sw) = self.master_library.swatches.get(&src_id)
                    && let Some(local_sw) = project.library.swatches.get_mut(&local_id)
                {
                    local_sw.name = src_sw.name.clone();
                    local_sw.color = src_sw.color;
                    report.swatches_imported_or_updated += 1;
                }
            }
        }

        // 2. Collect target linked symbols to sync.
        let targets: Vec<(SymbolId, SymbolId)> = project
            .library
            .symbols
            .values()
            .filter_map(|sym| {
                if let Some(only) = self.only_symbol_id
                    && sym.id != only
                {
                    return None;
                }
                let link = sym.source_link.as_ref()?;
                if link.library_id == self.library_id {
                    Some((sym.id, link.source_symbol_id))
                } else {
                    None
                }
            })
            .collect();

        let mut visited = std::collections::HashMap::new();
        for (local_id, src_id) in targets {
            if self.master_library.symbols.contains_key(&src_id) {
                import_symbol_recursive(
                    &mut project.library,
                    &self.master_library,
                    src_id,
                    Some(self.library_id),
                    Some(local_id),
                    &mut visited,
                    &mut report,
                )?;
            }
        }

        self.report = report;
        Ok(())
    }

    fn undo(&mut self, project: &mut Project) -> Result<(), ModelError> {
        let old_lib = self
            .old_library
            .take()
            .ok_or_else(|| ModelError::CommandError("command not executed".to_string()))?;
        project.library = old_lib;
        Ok(())
    }
}

fn ensure_external_library_ref(
    target_lib: &mut crate::project::Library,
    lib_ref: &crate::project::ExternalLibraryRef,
) -> crate::ids::ExternalLibraryId {
    if let Some(existing) = target_lib
        .external_libraries
        .iter()
        .find(|e| e.id == lib_ref.id || e.path == lib_ref.path)
    {
        return existing.id;
    }
    target_lib.external_libraries.push(lib_ref.clone());
    lib_ref.id
}

fn import_or_update_swatch(
    target_lib: &mut crate::project::Library,
    src_sw: &ColorSwatch,
    library_id: Option<crate::ids::ExternalLibraryId>,
) -> ColorSwatchId {
    if let Some(lib_id) = library_id {
        if let Some(existing_id) = target_lib.find_linked_swatch(lib_id, src_sw.id) {
            if let Some(sw) = target_lib.swatches.get_mut(&existing_id) {
                sw.name = src_sw.name.clone();
                sw.color = src_sw.color;
            }
            return existing_id;
        }
    }
    let new_id = if target_lib.swatches.contains_key(&src_sw.id) {
        ColorSwatchId::new()
    } else {
        src_sw.id
    };
    target_lib.swatches.insert(
        new_id,
        ColorSwatch {
            id: new_id,
            name: src_sw.name.clone(),
            color: src_sw.color,
            source_link: library_id.map(|lib_id| crate::project::SwatchSourceLink {
                library_id: lib_id,
                source_swatch_id: src_sw.id,
            }),
        },
    );
    new_id
}

fn import_symbol_recursive(
    target_lib: &mut crate::project::Library,
    master_lib: &crate::project::Library,
    source_symbol_id: SymbolId,
    library_id: Option<crate::ids::ExternalLibraryId>,
    forced_local_id: Option<SymbolId>,
    visited: &mut std::collections::HashMap<SymbolId, SymbolId>,
    report: &mut ExternalLibrarySyncReport,
) -> Result<SymbolId, ModelError> {
    if let Some(&already) = visited.get(&source_symbol_id) {
        return Ok(already);
    }

    let src_sym = master_lib
        .symbols
        .get(&source_symbol_id)
        .ok_or_else(|| ModelError::SymbolNotFound(source_symbol_id.to_string()))?
        .clone();

    let local_id = if let Some(forced) = forced_local_id {
        forced
    } else if let Some(lib_id) = library_id {
        target_lib
            .find_linked_symbol(lib_id, source_symbol_id)
            .unwrap_or_else(SymbolId::new)
    } else {
        SymbolId::new()
    };

    visited.insert(source_symbol_id, local_id);

    let mut new_timeline = src_sym.timeline.clone();
    for layer in &mut new_timeline.layers {
        layer.id = LayerId::new();
        for kf in layer.keyframes.values_mut() {
            if let KeyframeContent::Vector(elements) = &mut kf.content {
                for el in elements {
                    remap_element_dependencies(
                        el,
                        target_lib,
                        master_lib,
                        library_id,
                        visited,
                        report,
                    )?;
                }
            }
        }
    }

    let existing_folder = target_lib
        .symbols
        .get(&local_id)
        .and_then(|s| s.folder_id);

    let imported = Symbol {
        id: local_id,
        name: src_sym.name,
        kind: src_sym.kind,
        timeline: new_timeline,
        pivot: src_sym.pivot,
        folder_id: existing_folder,
        source_link: library_id.map(|lib_id| crate::elements::SymbolSourceLink {
            library_id: lib_id,
            source_symbol_id,
        }),
    };

    target_lib.symbols.insert(local_id, imported);
    report.symbols_imported_or_updated += 1;
    Ok(local_id)
}

fn remap_color_ref(
    color_ref: &mut crate::project::ColorRef,
    target_lib: &mut crate::project::Library,
    master_lib: &crate::project::Library,
    library_id: Option<crate::ids::ExternalLibraryId>,
    report: &mut ExternalLibrarySyncReport,
) {
    if let crate::project::ColorRef::Swatch(src_sw_id) = *color_ref
        && let Some(src_sw) = master_lib.swatches.get(&src_sw_id)
    {
        let existed = library_id
            .and_then(|lid| target_lib.find_linked_swatch(lid, src_sw_id))
            .is_some();
        let local_sw_id = import_or_update_swatch(target_lib, src_sw, library_id);
        if !existed {
            report.swatches_imported_or_updated += 1;
        }
        *color_ref = crate::project::ColorRef::Swatch(local_sw_id);
    }
}

fn remap_element_dependencies(
    el: &mut DisplayElement,
    target_lib: &mut crate::project::Library,
    master_lib: &crate::project::Library,
    library_id: Option<crate::ids::ExternalLibraryId>,
    visited: &mut std::collections::HashMap<SymbolId, SymbolId>,
    report: &mut ExternalLibrarySyncReport,
) -> Result<(), ModelError> {
    match el {
        DisplayElement::VectorObject(g) => {
            g.id = ElementId::new();
            for s in &mut g.shapes {
                s.id = ElementId::new();
                if let Some(fill) = &mut s.fill {
                    match fill {
                        crate::elements::FillStyle::Solid(c) => {
                            remap_color_ref(c, target_lib, master_lib, library_id, report);
                        }
                        crate::elements::FillStyle::LinearGradient { stops, .. }
                        | crate::elements::FillStyle::RadialGradient { stops, .. } => {
                            for stop in stops {
                                remap_color_ref(
                                    &mut stop.color,
                                    target_lib,
                                    master_lib,
                                    library_id,
                                    report,
                                );
                            }
                        }
                    }
                }
                if let Some(stroke) = &mut s.stroke {
                    remap_color_ref(&mut stroke.color, target_lib, master_lib, library_id, report);
                }
            }
        }
        DisplayElement::PlanarCanvas(p) => {
            p.id = ElementId::new();
        }
        DisplayElement::SymbolInstance(si) => {
            si.id = ElementId::new();
            if let Some(tint) = &mut si.color_effect.tint_color {
                remap_color_ref(tint, target_lib, master_lib, library_id, report);
            }
            if master_lib.symbols.contains_key(&si.symbol_id) {
                let child_local_id = import_symbol_recursive(
                    target_lib,
                    master_lib,
                    si.symbol_id,
                    library_id,
                    None,
                    visited,
                    report,
                )?;
                si.symbol_id = child_local_id;
            }
        }
        DisplayElement::BitmapInstance(bi) => {
            bi.id = ElementId::new();
            if let Some(tint) = &mut bi.color_effect.tint_color {
                remap_color_ref(tint, target_lib, master_lib, library_id, report);
            }
            if let Some(meta) = master_lib.bitmap_assets.get(&bi.asset_id) {
                if !target_lib.bitmap_assets.contains_key(&bi.asset_id) {
                    target_lib.bitmap_assets.insert(bi.asset_id, meta.clone());
                }
                if !report.imported_bitmap_ids.contains(&bi.asset_id) {
                    report.imported_bitmap_ids.push(bi.asset_id);
                }
            }
        }
        DisplayElement::Text(t) => {
            t.id = ElementId::new();
            remap_color_ref(&mut t.color, target_lib, master_lib, library_id, report);
        }
    }
    Ok(())
}
