use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::elements::{AudioKeyframeContent, DisplayElement, TweenConfig};
use crate::error::ModelError;
use crate::ids::LayerId;
use crate::project::{BlendMode, ColorRgba8};

/// Functional role of a [`Layer`] in the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum LayerKind {
    #[default]
    Normal,
    Guide,
    Mask,
    Masked {
        mask_id: LayerId,
    },
    Folder,
    Audio,
}

/// Content stored inside a single [`Keyframe`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub enum KeyframeContent {
    #[default]
    Empty,
    Vector(Vec<DisplayElement>),
    Audio(AudioKeyframeContent),
}

impl KeyframeContent {
    /// Returns `true` if the keyframe contains no elements or audio clips.
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::Vector(elements) => elements.is_empty(),
            Self::Audio(audio) => audio.clips.is_empty(),
        }
    }

    /// Returns a slice of display elements if this is a vector keyframe.
    pub fn as_vector(&self) -> Option<&[DisplayElement]> {
        match self {
            Self::Vector(elements) => Some(elements),
            _ => None,
        }
    }

    /// Returns a mutable `Vec<DisplayElement>` if this is a vector keyframe.
    /// Converts `Empty` into `Vector(Vec::new())` if needed via `ensure_vector_mut`.
    pub fn as_vector_mut(&mut self) -> Option<&mut Vec<DisplayElement>> {
        match self {
            Self::Vector(elements) => Some(elements),
            _ => None,
        }
    }

    /// Ensures the content is `KeyframeContent::Vector`, upgrading `Empty` in place.
    pub fn ensure_vector_mut(&mut self) -> Result<&mut Vec<DisplayElement>, ModelError> {
        match self {
            Self::Empty => {
                *self = Self::Vector(Vec::new());
                match self {
                    Self::Vector(elements) => Ok(elements),
                    _ => unreachable!(),
                }
            }
            Self::Vector(elements) => Ok(elements),
            Self::Audio(_) => Err(ModelError::CommandError(
                "cannot add vector elements to an audio keyframe".to_string(),
            )),
        }
    }
}

/// A discrete keyframe span `[k, k + duration)` on a layer's timeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Keyframe {
    pub duration: u32,
    pub content: KeyframeContent,
    pub tween: Option<TweenConfig>,
    pub label: Option<String>,
}

impl Keyframe {
    /// Creates an empty keyframe of `duration` frames (clamped to `>= 1`).
    pub fn blank(duration: u32) -> Self {
        Self {
            duration: duration.max(1),
            content: KeyframeContent::Empty,
            tween: None,
            label: None,
        }
    }
}

/// A single layer within a [`Timeline`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: LayerId,
    pub name: String,
    pub kind: LayerKind,
    pub visible: bool,
    pub locked: bool,
    pub outline_mode: bool,
    pub outline_color: ColorRgba8,
    #[serde(default)]
    pub blend_mode: BlendMode,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub parent_folder: Option<LayerId>,
    pub keyframes: BTreeMap<u32, Keyframe>,
}

fn default_opacity() -> f32 {
    1.0
}

impl Layer {
    /// Creates a normal visible layer with one blank keyframe at frame 0.
    pub fn new_default(name: impl Into<String>) -> Self {
        let mut keyframes = BTreeMap::new();
        keyframes.insert(0, Keyframe::blank(1));
        Self {
            id: LayerId::new(),
            name: name.into(),
            kind: LayerKind::Normal,
            visible: true,
            locked: false,
            outline_mode: false,
            outline_color: ColorRgba8::new(0x4D, 0x8B, 0xE5, 255),
            blend_mode: BlendMode::Normal,
            opacity: 1.0,
            parent_folder: None,
            keyframes,
        }
    }

    /// Creates an empty layer (no keyframes yet) of the given [`LayerKind`].
    pub fn new_empty(name: impl Into<String>, kind: LayerKind) -> Self {
        Self {
            id: LayerId::new(),
            name: name.into(),
            kind,
            visible: true,
            locked: false,
            outline_mode: false,
            outline_color: ColorRgba8::new(0x4D, 0x8B, 0xE5, 255),
            blend_mode: BlendMode::Normal,
            opacity: 1.0,
            parent_folder: None,
            keyframes: BTreeMap::new(),
        }
    }

    /// Validates the strict timeline invariant:
    /// For every keyframe `(k_i, d_i)`, `d_i >= 1`, and for consecutive keys `(k_i, k_{i+1})`,
    /// `k_i + d_i <= k_{i+1}`.
    pub fn validate_invariants(&self) -> Result<(), ModelError> {
        let mut prev_end: Option<u32> = None;
        for (&start, kf) in &self.keyframes {
            if kf.duration == 0 {
                return Err(ModelError::TimelineInvariant {
                    layer_id: self.id.to_string(),
                    reason: format!("keyframe at frame {start} has duration 0"),
                });
            }
            if let Some(p_end) = prev_end
                && p_end > start
            {
                return Err(ModelError::TimelineInvariant {
                    layer_id: self.id.to_string(),
                    reason: format!(
                        "previous keyframe ends at {p_end}, overlapping keyframe at {start}"
                    ),
                });
            }
            prev_end = start.checked_add(kf.duration);
            if prev_end.is_none() {
                return Err(ModelError::TimelineInvariant {
                    layer_id: self.id.to_string(),
                    reason: format!("keyframe at frame {start} overflows u32 duration"),
                });
            }
        }
        Ok(())
    }

    /// Returns `(start_frame, &Keyframe)` active at `frame`, or `None` if `frame` is in a gap
    /// `[k_i + d_i, k_{i+1})` or past the end of the layer.
    pub fn keyframe_at(&self, frame: u32) -> Option<(u32, &Keyframe)> {
        let (&start, kf) = self.keyframes.range(..=frame).next_back()?;
        if frame < start.saturating_add(kf.duration) {
            Some((start, kf))
        } else {
            None
        }
    }

    /// Mutable counterpart of [`Layer::keyframe_at`].
    pub fn keyframe_at_mut(&mut self, frame: u32) -> Option<(u32, &mut Keyframe)> {
        let (&start, _) = self.keyframes.range(..=frame).next_back()?;
        let kf = self.keyframes.get_mut(&start)?;
        if frame < start.saturating_add(kf.duration) {
            Some((start, kf))
        } else {
            None
        }
    }

    /// Inserts 1 frame at `frame` (`F5`):
    /// - Inside an active keyframe: extends its duration by 1 and shifts later keyframes right by 1.
    /// - After the last keyframe: extends the last keyframe's duration to reach `frame`.
    /// - Inside an interior gap: shifts keyframes after `frame` right by 1.
    pub fn insert_frame(&mut self, frame: u32) -> Result<(), ModelError> {
        if let Some((start, _)) = self.keyframe_at(frame) {
            let kf = self.keyframes.get_mut(&start).expect("key exists");
            kf.duration = kf
                .duration
                .checked_add(1)
                .ok_or_else(|| ModelError::TimelineInvariant {
                    layer_id: self.id.to_string(),
                    reason: "duration overflow on insert_frame".to_string(),
                })?;
            self.shift_keys_after(start, 1)?;
        } else if let Some((&last_start, last_kf)) = self.keyframes.iter().next_back()
            && frame >= last_start.saturating_add(last_kf.duration)
        {
            let new_duration = frame - last_start + 1;
            self.keyframes
                .get_mut(&last_start)
                .expect("last key exists")
                .duration = new_duration;
        } else {
            self.shift_keys_after(frame, 1)?;
        }
        self.validate_invariants()
    }

    /// Removes 1 frame at `frame` (`Shift+F5`), preserving invariants.
    pub fn remove_frame(&mut self, frame: u32) -> Result<(), ModelError> {
        if let Some((start, _)) = self.keyframe_at(frame) {
            let duration = self.keyframes.get(&start).expect("key exists").duration;
            if duration > 1 {
                self.keyframes.get_mut(&start).expect("key exists").duration -= 1;
            } else {
                self.keyframes.remove(&start);
            }
            self.shift_keys_after(start, -1)?;
        } else {
            self.shift_keys_after(frame, -1)?;
        }
        self.validate_invariants()
    }

    /// Inserts a keyframe at `frame` (`F6`), cloning the active keyframe's content if `frame`
    /// falls inside an existing span, or creating an empty keyframe if `frame` is in a gap.
    pub fn insert_keyframe(&mut self, frame: u32) -> Result<(), ModelError> {
        if self.keyframes.contains_key(&frame) {
            return Ok(());
        }
        if let Some((start, kf)) = self.keyframe_at(frame) {
            let old_duration = kf.duration;
            let cloned_content = kf.content.clone();
            let cloned_tween = kf.tween.clone();

            let first_duration = frame - start;
            let second_duration = (start + old_duration) - frame;

            self.keyframes
                .get_mut(&start)
                .expect("key exists")
                .duration = first_duration;
            self.keyframes.insert(
                frame,
                Keyframe {
                    duration: second_duration,
                    content: cloned_content,
                    tween: cloned_tween,
                    label: None,
                },
            );
        } else {
            self.keyframes.insert(frame, Keyframe::blank(1));
        }
        self.validate_invariants()
    }

    /// Inserts a blank keyframe at `frame` (`F7`) with `KeyframeContent::Empty`.
    pub fn insert_blank_keyframe(&mut self, frame: u32) -> Result<(), ModelError> {
        if let Some(existing) = self.keyframes.get_mut(&frame) {
            existing.content = KeyframeContent::Empty;
            existing.tween = None;
        } else if let Some((start, kf)) = self.keyframe_at(frame) {
            let old_duration = kf.duration;
            let first_duration = frame - start;
            let second_duration = (start + old_duration) - frame;

            self.keyframes
                .get_mut(&start)
                .expect("key exists")
                .duration = first_duration;
            self.keyframes.insert(frame, Keyframe::blank(second_duration));
        } else {
            self.keyframes.insert(frame, Keyframe::blank(1));
        }
        self.validate_invariants()
    }

    /// Moves a keyframe starting at `from` to `to` if it does not overlap neighboring keyframes.
    pub fn move_keyframe(&mut self, from: u32, to: u32) -> Result<(), ModelError> {
        let kf = self
            .keyframes
            .get(&from)
            .ok_or(ModelError::KeyframeNotFound(from))?;
        if from == to {
            return Ok(());
        }
        let duration = kf.duration;
        let new_end = to.checked_add(duration).ok_or(ModelError::KeyframeOverlap {
            from,
            to,
            duration,
            conflict_at: u32::MAX,
        })?;

        for (&other_start, other_kf) in &self.keyframes {
            if other_start == from {
                continue;
            }
            let other_end = other_start.saturating_add(other_kf.duration);
            if to < other_end && new_end > other_start {
                return Err(ModelError::KeyframeOverlap {
                    from,
                    to,
                    duration,
                    conflict_at: other_start,
                });
            }
        }

        let moved = self.keyframes.remove(&from).expect("checked above");
        self.keyframes.insert(to, moved);
        self.validate_invariants()
    }

    /// Sets or clears the tween configuration on the keyframe active at `frame`.
    pub fn set_tween(&mut self, frame: u32, tween: Option<TweenConfig>) -> Result<(), ModelError> {
        let (_, kf) = self
            .keyframe_at_mut(frame)
            .ok_or(ModelError::KeyframeNotFound(frame))?;
        kf.tween = tween;
        Ok(())
    }

    /// Total frame count covered by this layer (`0` if the layer has no keyframes).
    pub fn total_frames(&self) -> u32 {
        self.keyframes
            .iter()
            .next_back()
            .map_or(0, |(&start, kf)| start.saturating_add(kf.duration))
    }

    fn shift_keys_after(&mut self, pivot_key: u32, delta: i32) -> Result<(), ModelError> {
        let to_shift: Vec<u32> = self
            .keyframes
            .range((pivot_key.saturating_add(1))..)
            .map(|(&k, _)| k)
            .collect();

        if pivot_key == u32::MAX && delta > 0 {
            return Ok(());
        }

        let mut moved = Vec::with_capacity(to_shift.len());
        for k in to_shift {
            if let Some(kf) = self.keyframes.remove(&k) {
                let new_k = if delta >= 0 {
                    k.checked_add(delta as u32)
                } else {
                    k.checked_sub((-delta) as u32)
                }
                .ok_or_else(|| ModelError::TimelineInvariant {
                    layer_id: self.id.to_string(),
                    reason: format!("keyframe index overflow shifting {k} by {delta}"),
                })?;
                moved.push((new_k, kf));
            }
        }
        for (new_k, kf) in moved {
            self.keyframes.insert(new_k, kf);
        }
        Ok(())
    }
}

/// Ordered stack of layers forming an animation timeline.
///
/// **Fixed Z-order convention (audit C-04):**
/// - `layers[0]` is the bottom-most layer (background),
/// - `layers[len - 1]` is the top-most layer (foreground).
/// Rendering draws from `0` to `len - 1` (painter's algorithm), while the UI displays
/// `layers.iter().rev()` so the foreground appears at the top of the layer stack.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Timeline {
    pub layers: Vec<Layer>,
}

impl Timeline {
    /// Validates invariants on all layers and ensures layer IDs are unique.
    pub fn validate_invariants(&self) -> Result<(), ModelError> {
        let mut seen_ids = HashSet::with_capacity(self.layers.len());
        for layer in &self.layers {
            if !seen_ids.insert(layer.id) {
                return Err(ModelError::TimelineInvariant {
                    layer_id: layer.id.to_string(),
                    reason: "duplicate layer id".to_string(),
                });
            }
            layer.validate_invariants()?;
        }
        Ok(())
    }

    /// Maximum `total_frames()` across all layers in this timeline.
    pub fn total_frames(&self) -> u32 {
        self.layers
            .iter()
            .map(Layer::total_frames)
            .max()
            .unwrap_or(0)
    }

    /// Finds a layer by [`LayerId`].
    pub fn layer(&self, id: LayerId) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    /// Finds a mutable layer by [`LayerId`].
    pub fn layer_mut(&mut self, id: LayerId) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|l| l.id == id)
    }

    /// Finds the index of a layer by [`LayerId`].
    pub fn layer_index(&self, id: LayerId) -> Option<usize> {
        self.layers.iter().position(|l| l.id == id)
    }
}
