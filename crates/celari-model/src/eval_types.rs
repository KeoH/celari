use serde::{Deserialize, Serialize};

use crate::elements::{ColorEffect, FillRule, GradientExtend, StrokeCap, StrokeJoin};
use crate::ids::{BitmapAssetId, ElementId, LayerId, SceneId};
use crate::project::{BlendMode, ColorRgba8};
use crate::timeline::LayerKind;

/// Color stop with its color already resolved against the project's swatch table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedGradientStop {
    pub offset: f32,
    pub color: ColorRgba8,
}

/// Resolved vector fill ready for rendering.
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedFill {
    Solid(ColorRgba8),
    LinearGradient {
        start: [f64; 2],
        end: [f64; 2],
        stops: Vec<ResolvedGradientStop>,
        extend: GradientExtend,
    },
    RadialGradient {
        center: [f64; 2],
        radius: f64,
        focal_point: Option<[f64; 2]>,
        stops: Vec<ResolvedGradientStop>,
        extend: GradientExtend,
    },
}

/// Resolved vector stroke ready for rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedStroke {
    pub color: ColorRgba8,
    pub width: f64,
    pub cap: StrokeCap,
    pub join: StrokeJoin,
    pub miter_limit: f64,
}

/// A flattened, world-ready drawable primitive produced by `celari-timeline`.
#[derive(Debug, Clone, PartialEq)]
pub enum EvaluatedDrawable {
    Vector {
        element_id: Option<ElementId>,
        path: kurbo::BezPath,
        transform: kurbo::Affine,
        fill: Option<ResolvedFill>,
        fill_rule: FillRule,
        stroke: Option<ResolvedStroke>,
        color_effect: ColorEffect,
        blend_mode: BlendMode,
    },
    Bitmap {
        element_id: Option<ElementId>,
        asset_id: BitmapAssetId,
        transform: kurbo::Affine,
        color_effect: ColorEffect,
        blend_mode: BlendMode,
    },
}

/// Evaluated layer slice at a single frame, ordered in Z-order (`0` = bottom, `len - 1` = top).
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedLayer {
    pub layer_id: LayerId,
    pub name: String,
    pub kind: LayerKind,
    pub visible: bool,
    pub outline_mode: bool,
    pub outline_color: ColorRgba8,
    pub blend_mode: BlendMode,
    pub opacity: f32,
    pub drawables: Vec<EvaluatedDrawable>,
}

/// Complete stateless evaluation of a scene at a specific frame.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluatedScene {
    pub scene_id: SceneId,
    pub frame: u32,
    pub width: u32,
    pub height: u32,
    pub background_color: ColorRgba8,
    pub camera_transform: kurbo::Affine,
    pub layers: Vec<EvaluatedLayer>,
}

/// Configuration for Onion Skinning ghost frames around the active playhead.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnionSkinConfig {
    pub enabled: bool,
    pub prev_frames: u32,
    pub next_frames: u32,
    pub prev_tint: ColorRgba8,
    pub next_tint: ColorRgba8,
    pub base_opacity: f32,
    pub outlines_only: bool,
}

impl Default for OnionSkinConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            prev_frames: 2,
            next_frames: 2,
            prev_tint: ColorRgba8::new(0xE0, 0x5A, 0x6D, 0x42),
            next_tint: ColorRgba8::new(0x34, 0xB3, 0x8A, 0x3D),
            base_opacity: 0.35,
            outlines_only: false,
        }
    }
}

/// A single evaluated ghost frame used when rendering Onion Skinning.
#[derive(Debug, Clone, PartialEq)]
pub struct OnionSkinGhost {
    pub frame: u32,
    pub relative_offset: i32,
    pub tint: ColorRgba8,
    pub opacity: f32,
    pub layers: Vec<EvaluatedLayer>,
}
