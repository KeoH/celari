//! Batch operation engine for headless AI control of Celari projects.
//!
//! Supports `$alias` registration (`"as": "$hero"`), by-name/UUID/index resolution,
//! SVG path & primitive builders, timeline/tween ops, symbol authoring, camera tracks,
//! and bitmap/audio imports.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use celari_audio::decode_bytes_to_rate;
use celari_model::elements::{
    AudioClipPlacement, AudioKeyframeContent, AudioSyncMode, BitmapInstance, ColorEffect,
    DisplayElement, FillRule, FillStyle, GradientExtend, GradientStop, PathElement,
    SerializableBezPath, StrokeCap, StrokeJoin, StrokeStyle, Symbol, SymbolInstance, SymbolKind,
    SymbolPlayback, Transform2D, TweenConfig, VectorGroup, VectorShape,
};
use celari_model::ids::{
    AudioAssetId, BitmapAssetId, ClipId, ColorSwatchId, ElementId, LayerId, SceneId, SymbolId,
};
use celari_model::io::AssetStore;
use celari_model::project::{
    AudioAssetMeta, BitmapAssetMeta, BlendMode, CameraTrack, ColorRef, ColorRgba8, ColorSwatch,
    FrameRate, Project, Scene,
};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer, LayerKind, Timeline};
use celari_vector::{
    BrushConfig, BrushSample, StabilizerConfig, expand_brush_stroke, fit_polyline_to_bezpath,
    line_path, oval_path, rect_path, stabilize_and_fit,
};
use kurbo::{Point, Rect, Vec2};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{CliError, CliResult};
use crate::svg_path::{parse_svg_path, polygon_path, star_path};

/// Batch of sequential operations executed atomically against a [`Project`] and [`AssetStore`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchRequest {
    pub ops: Vec<Op>,
}

/// Summary returned after executing a [`BatchRequest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchResult {
    pub ops_applied: usize,
    pub aliases: BTreeMap<String, String>,
    pub dry_run: bool,
    pub warnings: Vec<String>,
}

/// Flexible scene selector: integer index (`0`), numeric string (`"0"`), `$alias`, UUID, or scene name.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SceneRef {
    Index(usize),
    NameOrId(String),
}

/// Flexible color value: `"#RRGGBB"`, `"#RRGGBBAA"`, `"#RGB"`, `"swatch:<name|uuid|$alias>"`, or `"$swatch_alias"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ColorSpec(pub String);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GradientStopSpec {
    pub offset: f32,
    pub color: ColorSpec,
}

/// Flexible fill specification: either a shorthand color string (solid fill) or a structured object.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FillSpec {
    Shorthand(String),
    Structured(StructuredFillSpec),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StructuredFillSpec {
    Solid {
        color: ColorSpec,
    },
    LinearGradient {
        start: [f64; 2],
        end: [f64; 2],
        stops: Vec<GradientStopSpec>,
        #[serde(default)]
        extend: Option<String>,
    },
    RadialGradient {
        center: [f64; 2],
        radius: f64,
        #[serde(default)]
        focal_point: Option<[f64; 2]>,
        stops: Vec<GradientStopSpec>,
        #[serde(default)]
        extend: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StrokeSpec {
    pub color: ColorSpec,
    pub width: f64,
    #[serde(default)]
    pub cap: Option<String>,
    #[serde(default)]
    pub join: Option<String>,
    #[serde(default)]
    pub miter_limit: Option<f64>,
}

/// Partial or full 2D transform specification. Omitted fields default to identity on creation
/// or preserve existing values on `transform_element`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TransformSpec {
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub pivot_x: Option<f64>,
    #[serde(default)]
    pub pivot_y: Option<f64>,
    #[serde(default)]
    pub scale_x: Option<f64>,
    #[serde(default)]
    pub scale_y: Option<f64>,
    #[serde(default)]
    pub skew_x: Option<f64>,
    #[serde(default)]
    pub skew_y: Option<f64>,
    /// Rotation in radians.
    #[serde(default)]
    pub rotation: Option<f64>,
    /// Convenience rotation in degrees (converted to radians if `rotation` is not set).
    #[serde(default)]
    pub rotation_deg: Option<f64>,
}

impl TransformSpec {
    pub fn to_transform_2d(&self) -> CliResult<Transform2D> {
        let mut t = Transform2D::IDENTITY;
        self.apply_to(&mut t)?;
        Ok(t)
    }

    pub fn apply_to(&self, t: &mut Transform2D) -> CliResult<()> {
        if let Some(v) = self.x {
            check_finite("transform.x", v)?;
            t.x = v;
        }
        if let Some(v) = self.y {
            check_finite("transform.y", v)?;
            t.y = v;
        }
        if let Some(v) = self.pivot_x {
            check_finite("transform.pivot_x", v)?;
            t.pivot_x = v;
        }
        if let Some(v) = self.pivot_y {
            check_finite("transform.pivot_y", v)?;
            t.pivot_y = v;
        }
        if let Some(v) = self.scale_x {
            check_finite("transform.scale_x", v)?;
            t.scale_x = v;
        }
        if let Some(v) = self.scale_y {
            check_finite("transform.scale_y", v)?;
            t.scale_y = v;
        }
        if let Some(v) = self.skew_x {
            check_finite("transform.skew_x", v)?;
            t.skew_x = v;
        }
        if let Some(v) = self.skew_y {
            check_finite("transform.skew_y", v)?;
            t.skew_y = v;
        }
        if let Some(v) = self.rotation {
            check_finite("transform.rotation", v)?;
            t.rotation = v;
        } else if let Some(deg) = self.rotation_deg {
            check_finite("transform.rotation_deg", deg)?;
            t.rotation = deg.to_radians();
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColorEffectSpec {
    #[serde(default)]
    pub alpha: Option<f32>,
    #[serde(default)]
    pub brightness: Option<f32>,
    #[serde(default)]
    pub tint_color: Option<ColorSpec>,
    #[serde(default)]
    pub tint_amount: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TweenSpec {
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub p1: Option<[f64; 2]>,
    #[serde(default)]
    pub p2: Option<[f64; 2]>,
    #[serde(default)]
    pub extra_rotations: Option<i32>,
}

/// Brush sample accepted as `[x, y, pressure]` or `{ "x": ..., "y": ..., "pressure": ... }`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BrushSampleSpec {
    Tuple([f64; 3]),
    Object { x: f64, y: f64, pressure: f64 },
}

impl BrushSampleSpec {
    fn to_sample(&self) -> BrushSample {
        match *self {
            Self::Tuple([x, y, pressure]) => BrushSample::new(x, y, pressure),
            Self::Object { x, y, pressure } => BrushSample::new(x, y, pressure),
        }
    }
}

/// Optional source elements for `create_symbol` (converts existing elements into a symbol).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolSourceSpec {
    #[serde(default)]
    pub scene: Option<SceneRef>,
    pub layer: String,
    #[serde(default)]
    pub frame: u32,
    pub elements: Vec<String>,
}

/// Common targeting & styling fields for vector shape creation ops.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShapeTarget {
    #[serde(default)]
    pub scene: Option<SceneRef>,
    #[serde(default)]
    pub symbol: Option<String>,
    pub layer: String,
    #[serde(default)]
    pub frame: u32,
    #[serde(default)]
    pub transform: Option<TransformSpec>,
    #[serde(default)]
    pub fill: Option<FillSpec>,
    #[serde(default)]
    pub stroke: Option<StrokeSpec>,
    #[serde(default)]
    pub fill_rule: Option<String>,
    #[serde(rename = "as", default)]
    pub alias: Option<String>,
}

/// All supported headless operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    SetStage {
        #[serde(default)]
        width: Option<u32>,
        #[serde(default)]
        height: Option<u32>,
        #[serde(default)]
        fps: Option<u32>,
        #[serde(default)]
        fps_num: Option<u32>,
        #[serde(default)]
        fps_den: Option<u32>,
        #[serde(default)]
        background_color: Option<String>,
        #[serde(default)]
        audio_sample_rate: Option<u32>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        author: Option<String>,
    },
    AddScene {
        name: String,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
    RenameScene {
        scene: SceneRef,
        name: String,
    },
    RemoveScene {
        scene: SceneRef,
    },
    AddSwatch {
        name: String,
        color: String,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
    UpdateSwatch {
        swatch: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        color: Option<String>,
    },
    AddLayer {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        name: String,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        mask_layer: Option<String>,
        #[serde(default)]
        parent_folder: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        visible: Option<bool>,
        #[serde(default)]
        locked: Option<bool>,
        #[serde(default)]
        opacity: Option<f32>,
        #[serde(default)]
        blend_mode: Option<String>,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
    RemoveLayer {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
    },
    ReorderLayer {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        to_index: usize,
    },
    SetLayerState {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        #[serde(default)]
        visible: Option<bool>,
        #[serde(default)]
        locked: Option<bool>,
        #[serde(default)]
        outline_mode: Option<bool>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        opacity: Option<f32>,
        #[serde(default)]
        blend_mode: Option<String>,
    },
    InsertKeyframe {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        frame: u32,
    },
    InsertBlankKeyframe {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        frame: u32,
    },
    InsertFrames {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        #[serde(alias = "at_frame")]
        frame: u32,
        #[serde(default = "default_one")]
        count: u32,
    },
    RemoveFrames {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        #[serde(alias = "at_frame")]
        frame: u32,
        #[serde(default = "default_one")]
        count: u32,
    },
    MoveKeyframe {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        from: u32,
        to: u32,
    },
    SetTween {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        frame: u32,
        #[serde(default)]
        preset: Option<String>,
        #[serde(default)]
        p1: Option<[f64; 2]>,
        #[serde(default)]
        p2: Option<[f64; 2]>,
        #[serde(default)]
        extra_rotations: Option<i32>,
        #[serde(default)]
        clear: bool,
    },
    SetKeyframeLabel {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        frame: u32,
        #[serde(default)]
        label: Option<String>,
    },
    AddRect {
        #[serde(flatten)]
        target: ShapeTarget,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default)]
        corner_radius: f64,
    },
    AddOval {
        #[serde(flatten)]
        target: ShapeTarget,
        #[serde(default)]
        cx: Option<f64>,
        #[serde(default)]
        cy: Option<f64>,
        #[serde(default)]
        rx: Option<f64>,
        #[serde(default)]
        ry: Option<f64>,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        width: Option<f64>,
        #[serde(default)]
        height: Option<f64>,
    },
    AddLine {
        #[serde(flatten)]
        target: ShapeTarget,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
    AddPolygon {
        #[serde(flatten)]
        target: ShapeTarget,
        cx: f64,
        cy: f64,
        radius: f64,
        sides: u32,
        #[serde(default)]
        rotation_deg: f64,
    },
    AddStar {
        #[serde(flatten)]
        target: ShapeTarget,
        cx: f64,
        cy: f64,
        outer_radius: f64,
        inner_radius: f64,
        points: u32,
        #[serde(default)]
        rotation_deg: f64,
    },
    AddPath {
        #[serde(flatten)]
        target: ShapeTarget,
        d: String,
    },
    AddBrushStroke {
        #[serde(flatten)]
        target: ShapeTarget,
        samples: Vec<BrushSampleSpec>,
        #[serde(default)]
        min_width: Option<f64>,
        #[serde(default)]
        max_width: Option<f64>,
    },
    AddPolyline {
        #[serde(flatten)]
        target: ShapeTarget,
        points: Vec<[f64; 2]>,
        #[serde(default)]
        closed: bool,
        #[serde(default)]
        smooth: bool,
        #[serde(default)]
        tolerance: Option<f64>,
        #[serde(default)]
        smoothing: Option<f64>,
    },
    TransformElement {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        #[serde(default)]
        frame: u32,
        element: String,
        transform: TransformSpec,
    },
    SetElementStyle {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        #[serde(default)]
        frame: u32,
        element: String,
        #[serde(default)]
        shape_index: Option<usize>,
        #[serde(default)]
        fill: Option<FillSpec>,
        #[serde(default)]
        clear_fill: bool,
        #[serde(default)]
        stroke: Option<StrokeSpec>,
        #[serde(default)]
        clear_stroke: bool,
    },
    RemoveElement {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        #[serde(default)]
        frame: u32,
        element: String,
    },
    ReorderElement {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        #[serde(default)]
        frame: u32,
        element: String,
        to_index: usize,
    },
    CreateSymbol {
        name: String,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        pivot: Option<[f64; 2]>,
        #[serde(default)]
        from_elements: Option<SymbolSourceSpec>,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
    AddSymbolInstance {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        target_symbol: Option<String>,
        layer: String,
        #[serde(default)]
        frame: u32,
        symbol: String,
        #[serde(default)]
        transform: Option<TransformSpec>,
        #[serde(default)]
        playback: Option<String>,
        #[serde(default)]
        single_frame: Option<u32>,
        #[serde(default)]
        first_frame: Option<u32>,
        #[serde(default)]
        color_effect: Option<ColorEffectSpec>,
        #[serde(default)]
        blend_mode: Option<String>,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
    SetCameraKeyframe {
        #[serde(default)]
        scene: Option<SceneRef>,
        frame: u32,
        #[serde(default)]
        position: Option<[f64; 2]>,
        #[serde(default)]
        zoom: Option<f64>,
        #[serde(default)]
        rotation: Option<f64>,
        #[serde(default)]
        rotation_deg: Option<f64>,
        #[serde(default)]
        duration: Option<u32>,
        #[serde(default)]
        tween: Option<TweenSpec>,
        #[serde(default)]
        enabled: Option<bool>,
    },
    RemoveCameraKeyframe {
        #[serde(default)]
        scene: Option<SceneRef>,
        frame: u32,
    },
    ImportBitmap {
        path: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
    AddBitmapInstance {
        #[serde(default)]
        scene: Option<SceneRef>,
        #[serde(default)]
        symbol: Option<String>,
        layer: String,
        #[serde(default)]
        frame: u32,
        asset: String,
        #[serde(default)]
        transform: Option<TransformSpec>,
        #[serde(default)]
        color_effect: Option<ColorEffectSpec>,
        #[serde(default)]
        blend_mode: Option<String>,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
    ImportAudio {
        path: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
    AddAudioClip {
        #[serde(default)]
        scene: Option<SceneRef>,
        layer: String,
        #[serde(default)]
        frame: u32,
        asset: String,
        #[serde(default)]
        sync_mode: Option<String>,
        #[serde(default)]
        trim_start_samples: Option<u64>,
        #[serde(default)]
        trim_end_samples: Option<u64>,
        #[serde(default)]
        volume_db: Option<f32>,
        #[serde(default)]
        pan: Option<f32>,
        #[serde(default)]
        fade_in_samples: Option<u64>,
        #[serde(default)]
        fade_out_samples: Option<u64>,
        #[serde(default)]
        loop_count: Option<u32>,
        #[serde(rename = "as", default)]
        alias: Option<String>,
    },
}

fn default_one() -> u32 {
    1
}

/// Applies `request` atomically to `project` and `assets`.
///
/// When `dry_run` is `true`, executes against cloned state and returns the alias map without
/// mutating the caller's `project` or `assets`. If any op fails, the caller's state is left
/// untouched.
pub fn apply_batch(
    project: &mut Project,
    assets: &mut AssetStore,
    request: &BatchRequest,
    dry_run: bool,
) -> CliResult<BatchResult> {
    let mut working_project = project.clone();
    let mut working_assets = assets.clone();
    let mut aliases: HashMap<String, Uuid> = HashMap::new();
    let mut warnings: Vec<String> = Vec::new();

    for (idx, op) in request.ops.iter().enumerate() {
        apply_single_op(
            &mut working_project,
            &mut working_assets,
            op,
            &mut aliases,
            &mut warnings,
        )
        .map_err(|err| match err {
            CliError::InvalidOp { .. } => err,
            other => CliError::InvalidOp {
                index: idx,
                message: other.to_string(),
            },
        })?;
    }

    working_project.validate_invariants()?;

    if !dry_run {
        *project = working_project;
        *assets = working_assets;
    }

    let alias_map: BTreeMap<String, String> = aliases
        .into_iter()
        .map(|(k, v)| (k, v.to_string()))
        .collect();

    Ok(BatchResult {
        ops_applied: request.ops.len(),
        aliases: alias_map,
        dry_run,
        warnings,
    })
}

fn register_alias(aliases: &mut HashMap<String, Uuid>, alias: &Option<String>, id: Uuid) -> CliResult<()> {
    let Some(raw) = alias else {
        return Ok(());
    };
    let key = raw.trim();
    if key.is_empty() {
        return Err(CliError::InvalidArgs("alias must not be empty".to_string()));
    }
    aliases.insert(key.to_string(), id);
    if !key.starts_with('$') {
        aliases.insert(format!("${key}"), id);
    }
    Ok(())
}

fn lookup_alias(aliases: &HashMap<String, Uuid>, reference: &str) -> Option<Uuid> {
    aliases.get(reference).copied().or_else(|| {
        reference
            .strip_prefix('$')
            .and_then(|stripped| aliases.get(stripped).copied())
    })
}

/// Resolves a scene index from an optional [`SceneRef`] (defaulting to scene `0`).
pub fn resolve_scene_index(
    project: &Project,
    scene_ref: Option<&SceneRef>,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<usize> {
    let Some(sref) = scene_ref else {
        if project.scenes.is_empty() {
            return Err(CliError::NotFound {
                kind: "scene",
                reference: "0".to_string(),
            });
        }
        return Ok(0);
    };

    match sref {
        SceneRef::Index(idx) => {
            if *idx < project.scenes.len() {
                Ok(*idx)
            } else {
                Err(CliError::NotFound {
                    kind: "scene",
                    reference: idx.to_string(),
                })
            }
        }
        SceneRef::NameOrId(s) => {
            if let Some(uuid) = lookup_alias(aliases, s) {
                let id = SceneId::from_uuid(uuid);
                return project
                    .scenes
                    .iter()
                    .position(|sc| sc.id == id)
                    .ok_or_else(|| CliError::NotFound {
                        kind: "scene",
                        reference: s.clone(),
                    });
            }
            if let Ok(uuid) = Uuid::parse_str(s) {
                let id = SceneId::from_uuid(uuid);
                return project
                    .scenes
                    .iter()
                    .position(|sc| sc.id == id)
                    .ok_or_else(|| CliError::NotFound {
                        kind: "scene",
                        reference: s.clone(),
                    });
            }
            if let Ok(idx) = s.parse::<usize>()
                && idx < project.scenes.len()
            {
                return Ok(idx);
            }
            let matches: Vec<usize> = project
                .scenes
                .iter()
                .enumerate()
                .filter(|(_, sc)| sc.name == *s)
                .map(|(i, _)| i)
                .collect();
            match matches.len() {
                0 => Err(CliError::NotFound {
                    kind: "scene",
                    reference: s.clone(),
                }),
                1 => Ok(matches[0]),
                count => Err(CliError::AmbiguousRef {
                    kind: "scene",
                    reference: s.clone(),
                    count,
                }),
            }
        }
    }
}

fn resolve_symbol_id(
    project: &Project,
    reference: &str,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<SymbolId> {
    if let Some(uuid) = lookup_alias(aliases, reference) {
        let id = SymbolId::from_uuid(uuid);
        if project.library.symbols.contains_key(&id) {
            return Ok(id);
        }
        return Err(CliError::NotFound {
            kind: "symbol",
            reference: reference.to_string(),
        });
    }
    if let Ok(uuid) = Uuid::parse_str(reference) {
        let id = SymbolId::from_uuid(uuid);
        if project.library.symbols.contains_key(&id) {
            return Ok(id);
        }
        return Err(CliError::NotFound {
            kind: "symbol",
            reference: reference.to_string(),
        });
    }
    let matches: Vec<SymbolId> = project
        .library
        .symbols
        .values()
        .filter(|sym| sym.name == reference)
        .map(|sym| sym.id)
        .collect();
    match matches.len() {
        0 => Err(CliError::NotFound {
            kind: "symbol",
            reference: reference.to_string(),
        }),
        1 => Ok(matches[0]),
        count => Err(CliError::AmbiguousRef {
            kind: "symbol",
            reference: reference.to_string(),
            count,
        }),
    }
}

fn resolve_swatch_id(
    project: &Project,
    reference: &str,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<ColorSwatchId> {
    if let Some(uuid) = lookup_alias(aliases, reference) {
        let id = ColorSwatchId::from_uuid(uuid);
        if project.library.swatches.contains_key(&id) {
            return Ok(id);
        }
        return Err(CliError::NotFound {
            kind: "swatch",
            reference: reference.to_string(),
        });
    }
    if let Ok(uuid) = Uuid::parse_str(reference) {
        let id = ColorSwatchId::from_uuid(uuid);
        if project.library.swatches.contains_key(&id) {
            return Ok(id);
        }
        return Err(CliError::NotFound {
            kind: "swatch",
            reference: reference.to_string(),
        });
    }
    let matches: Vec<ColorSwatchId> = project
        .library
        .swatches
        .values()
        .filter(|sw| sw.name == reference)
        .map(|sw| sw.id)
        .collect();
    match matches.len() {
        0 => Err(CliError::NotFound {
            kind: "swatch",
            reference: reference.to_string(),
        }),
        1 => Ok(matches[0]),
        count => Err(CliError::AmbiguousRef {
            kind: "swatch",
            reference: reference.to_string(),
            count,
        }),
    }
}

fn resolve_layer_index(
    timeline: &Timeline,
    reference: &str,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<usize> {
    if let Some(uuid) = lookup_alias(aliases, reference) {
        let id = LayerId::from_uuid(uuid);
        return timeline
            .layer_index(id)
            .ok_or_else(|| CliError::NotFound {
                kind: "layer",
                reference: reference.to_string(),
            });
    }
    if let Ok(uuid) = Uuid::parse_str(reference) {
        let id = LayerId::from_uuid(uuid);
        return timeline
            .layer_index(id)
            .ok_or_else(|| CliError::NotFound {
                kind: "layer",
                reference: reference.to_string(),
            });
    }
    let matches: Vec<usize> = timeline
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| l.name == reference)
        .map(|(i, _)| i)
        .collect();
    match matches.len() {
        0 => Err(CliError::NotFound {
            kind: "layer",
            reference: reference.to_string(),
        }),
        1 => Ok(matches[0]),
        count => Err(CliError::AmbiguousRef {
            kind: "layer",
            reference: reference.to_string(),
            count,
        }),
    }
}

fn resolve_element_id(
    reference: &str,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<ElementId> {
    if let Some(uuid) = lookup_alias(aliases, reference) {
        return Ok(ElementId::from_uuid(uuid));
    }
    if let Ok(uuid) = Uuid::parse_str(reference) {
        return Ok(ElementId::from_uuid(uuid));
    }
    Err(CliError::NotFound {
        kind: "element",
        reference: reference.to_string(),
    })
}

fn resolve_bitmap_asset_id(
    project: &Project,
    reference: &str,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<BitmapAssetId> {
    if let Some(uuid) = lookup_alias(aliases, reference) {
        let id = BitmapAssetId::from_uuid(uuid);
        if project.library.bitmap_assets.contains_key(&id) {
            return Ok(id);
        }
        return Err(CliError::NotFound {
            kind: "bitmap_asset",
            reference: reference.to_string(),
        });
    }
    if let Ok(uuid) = Uuid::parse_str(reference) {
        let id = BitmapAssetId::from_uuid(uuid);
        if project.library.bitmap_assets.contains_key(&id) {
            return Ok(id);
        }
        return Err(CliError::NotFound {
            kind: "bitmap_asset",
            reference: reference.to_string(),
        });
    }
    let matches: Vec<BitmapAssetId> = project
        .library
        .bitmap_assets
        .values()
        .filter(|b| b.name == reference)
        .map(|b| b.id)
        .collect();
    match matches.len() {
        0 => Err(CliError::NotFound {
            kind: "bitmap_asset",
            reference: reference.to_string(),
        }),
        1 => Ok(matches[0]),
        count => Err(CliError::AmbiguousRef {
            kind: "bitmap_asset",
            reference: reference.to_string(),
            count,
        }),
    }
}

fn resolve_audio_asset_id(
    project: &Project,
    reference: &str,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<AudioAssetId> {
    if let Some(uuid) = lookup_alias(aliases, reference) {
        let id = AudioAssetId::from_uuid(uuid);
        if project.library.audio_assets.contains_key(&id) {
            return Ok(id);
        }
        return Err(CliError::NotFound {
            kind: "audio_asset",
            reference: reference.to_string(),
        });
    }
    if let Ok(uuid) = Uuid::parse_str(reference) {
        let id = AudioAssetId::from_uuid(uuid);
        if project.library.audio_assets.contains_key(&id) {
            return Ok(id);
        }
        return Err(CliError::NotFound {
            kind: "audio_asset",
            reference: reference.to_string(),
        });
    }
    let matches: Vec<AudioAssetId> = project
        .library
        .audio_assets
        .values()
        .filter(|a| a.name == reference)
        .map(|a| a.id)
        .collect();
    match matches.len() {
        0 => Err(CliError::NotFound {
            kind: "audio_asset",
            reference: reference.to_string(),
        }),
        1 => Ok(matches[0]),
        count => Err(CliError::AmbiguousRef {
            kind: "audio_asset",
            reference: reference.to_string(),
            count,
        }),
    }
}

fn resolve_color_spec(
    project: &Project,
    spec: &ColorSpec,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<ColorRef> {
    let raw = spec.0.trim();
    if let Some(sw_ref) = raw.strip_prefix("swatch:") {
        let id = resolve_swatch_id(project, sw_ref.trim(), aliases)?;
        return Ok(ColorRef::Swatch(id));
    }
    if raw.starts_with('$')
        && let Some(uuid) = lookup_alias(aliases, raw)
    {
        let id = ColorSwatchId::from_uuid(uuid);
        if project.library.swatches.contains_key(&id) {
            return Ok(ColorRef::Swatch(id));
        }
    }
    let color = ColorRgba8::from_hex(raw)?;
    Ok(ColorRef::Literal(color))
}

fn resolve_fill_spec(
    project: &Project,
    spec: &FillSpec,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<FillStyle> {
    match spec {
        FillSpec::Shorthand(s) => {
            let color = resolve_color_spec(project, &ColorSpec(s.clone()), aliases)?;
            Ok(FillStyle::Solid(color))
        }
        FillSpec::Structured(StructuredFillSpec::Solid { color }) => {
            Ok(FillStyle::Solid(resolve_color_spec(project, color, aliases)?))
        }
        FillSpec::Structured(StructuredFillSpec::LinearGradient {
            start,
            end,
            stops,
            extend,
        }) => {
            check_finite("linear_gradient.start[0]", start[0])?;
            check_finite("linear_gradient.start[1]", start[1])?;
            check_finite("linear_gradient.end[0]", end[0])?;
            check_finite("linear_gradient.end[1]", end[1])?;
            let resolved_stops = resolve_gradient_stops(project, stops, aliases)?;
            Ok(FillStyle::LinearGradient {
                start: *start,
                end: *end,
                stops: resolved_stops,
                extend: parse_gradient_extend(extend.as_deref())?,
            })
        }
        FillSpec::Structured(StructuredFillSpec::RadialGradient {
            center,
            radius,
            focal_point,
            stops,
            extend,
        }) => {
            check_finite("radial_gradient.center[0]", center[0])?;
            check_finite("radial_gradient.center[1]", center[1])?;
            check_finite("radial_gradient.radius", *radius)?;
            if *radius <= 0.0 {
                return Err(CliError::InvalidArgs(
                    "radial_gradient.radius must be > 0".to_string(),
                ));
            }
            if let Some(fp) = focal_point {
                check_finite("radial_gradient.focal_point[0]", fp[0])?;
                check_finite("radial_gradient.focal_point[1]", fp[1])?;
            }
            let resolved_stops = resolve_gradient_stops(project, stops, aliases)?;
            Ok(FillStyle::RadialGradient {
                center: *center,
                radius: *radius,
                focal_point: *focal_point,
                stops: resolved_stops,
                extend: parse_gradient_extend(extend.as_deref())?,
            })
        }
    }
}

fn resolve_gradient_stops(
    project: &Project,
    stops: &[GradientStopSpec],
    aliases: &HashMap<String, Uuid>,
) -> CliResult<Vec<GradientStop>> {
    if stops.is_empty() {
        return Err(CliError::InvalidArgs(
            "gradient must have at least one stop".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(stops.len());
    for stop in stops {
        if !stop.offset.is_finite() {
            return Err(CliError::InvalidArgs(
                "gradient stop offset must be finite".to_string(),
            ));
        }
        out.push(GradientStop {
            offset: stop.offset.clamp(0.0, 1.0),
            color: resolve_color_spec(project, &stop.color, aliases)?,
        });
    }
    Ok(out)
}

fn resolve_stroke_spec(
    project: &Project,
    spec: &StrokeSpec,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<StrokeStyle> {
    check_finite("stroke.width", spec.width)?;
    if spec.width < 0.0 {
        return Err(CliError::InvalidArgs("stroke.width must be >= 0".to_string()));
    }
    let miter_limit = spec.miter_limit.unwrap_or(4.0);
    check_finite("stroke.miter_limit", miter_limit)?;
    Ok(StrokeStyle {
        color: resolve_color_spec(project, &spec.color, aliases)?,
        width: spec.width,
        cap: parse_stroke_cap(spec.cap.as_deref())?,
        join: parse_stroke_join(spec.join.as_deref())?,
        miter_limit,
    })
}

fn resolve_color_effect(
    project: &Project,
    spec: Option<&ColorEffectSpec>,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<ColorEffect> {
    let Some(spec) = spec else {
        return Ok(ColorEffect::default());
    };
    let mut eff = ColorEffect::default();
    if let Some(a) = spec.alpha {
        if !a.is_finite() {
            return Err(CliError::InvalidArgs("color_effect.alpha must be finite".to_string()));
        }
        eff.alpha = a.clamp(0.0, 1.0);
    }
    if let Some(b) = spec.brightness {
        if !b.is_finite() {
            return Err(CliError::InvalidArgs(
                "color_effect.brightness must be finite".to_string(),
            ));
        }
        eff.brightness = b.clamp(-1.0, 1.0);
    }
    if let Some(ref tc) = spec.tint_color {
        eff.tint_color = Some(resolve_color_spec(project, tc, aliases)?);
    }
    if let Some(amt) = spec.tint_amount {
        if !amt.is_finite() {
            return Err(CliError::InvalidArgs(
                "color_effect.tint_amount must be finite".to_string(),
            ));
        }
        eff.tint_amount = amt.clamp(0.0, 1.0);
    }
    Ok(eff)
}

fn parse_blend_mode(s: Option<&str>) -> CliResult<BlendMode> {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("normal") => Ok(BlendMode::Normal),
        Some("multiply") => Ok(BlendMode::Multiply),
        Some("screen") => Ok(BlendMode::Screen),
        Some("add") => Ok(BlendMode::Add),
        Some("overlay") => Ok(BlendMode::Overlay),
        Some("darken") => Ok(BlendMode::Darken),
        Some("lighten") => Ok(BlendMode::Lighten),
        Some(other) => Err(CliError::InvalidArgs(format!(
            "unknown blend_mode '{other}' (expected normal|multiply|screen|add|overlay|darken|lighten)"
        ))),
    }
}

fn parse_fill_rule(s: Option<&str>) -> CliResult<FillRule> {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("non_zero" | "nonzero") => Ok(FillRule::NonZero),
        Some("even_odd" | "evenodd") => Ok(FillRule::EvenOdd),
        Some(other) => Err(CliError::InvalidArgs(format!(
            "unknown fill_rule '{other}' (expected non_zero|even_odd)"
        ))),
    }
}

fn parse_gradient_extend(s: Option<&str>) -> CliResult<GradientExtend> {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("pad") => Ok(GradientExtend::Pad),
        Some("repeat") => Ok(GradientExtend::Repeat),
        Some("reflect") => Ok(GradientExtend::Reflect),
        Some(other) => Err(CliError::InvalidArgs(format!(
            "unknown gradient extend '{other}' (expected pad|repeat|reflect)"
        ))),
    }
}

fn parse_stroke_cap(s: Option<&str>) -> CliResult<StrokeCap> {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("round") => Ok(StrokeCap::Round),
        Some("butt") => Ok(StrokeCap::Butt),
        Some("square") => Ok(StrokeCap::Square),
        Some(other) => Err(CliError::InvalidArgs(format!(
            "unknown stroke cap '{other}' (expected butt|round|square)"
        ))),
    }
}

fn parse_stroke_join(s: Option<&str>) -> CliResult<StrokeJoin> {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("round") => Ok(StrokeJoin::Round),
        Some("miter") => Ok(StrokeJoin::Miter),
        Some("bevel") => Ok(StrokeJoin::Bevel),
        Some(other) => Err(CliError::InvalidArgs(format!(
            "unknown stroke join '{other}' (expected miter|round|bevel)"
        ))),
    }
}

fn parse_symbol_kind(s: Option<&str>) -> CliResult<SymbolKind> {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("graphic") => Ok(SymbolKind::Graphic),
        Some("movie_clip" | "movieclip") => Ok(SymbolKind::MovieClip),
        Some(other) => Err(CliError::InvalidArgs(format!(
            "unknown symbol kind '{other}' (expected graphic|movie_clip)"
        ))),
    }
}

fn parse_symbol_playback(s: Option<&str>, single_frame: Option<u32>) -> CliResult<SymbolPlayback> {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("loop") => Ok(SymbolPlayback::Loop),
        Some("play_once" | "playonce") => Ok(SymbolPlayback::PlayOnce),
        Some("single_frame" | "singleframe") => Ok(SymbolPlayback::SingleFrame {
            frame: single_frame.unwrap_or(0),
        }),
        Some(other) => Err(CliError::InvalidArgs(format!(
            "unknown symbol playback '{other}' (expected loop|play_once|single_frame)"
        ))),
    }
}

fn parse_audio_sync_mode(s: Option<&str>) -> CliResult<AudioSyncMode> {
    match s.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("stream") => Ok(AudioSyncMode::Stream),
        Some("event") => Ok(AudioSyncMode::Event),
        Some("stop") => Ok(AudioSyncMode::Stop),
        Some(other) => Err(CliError::InvalidArgs(format!(
            "unknown audio sync_mode '{other}' (expected stream|event|stop)"
        ))),
    }
}

fn parse_tween_config(
    preset: Option<&str>,
    p1: Option<[f64; 2]>,
    p2: Option<[f64; 2]>,
    extra_rotations: Option<i32>,
) -> CliResult<TweenConfig> {
    let mut cfg = match preset.map(|v| v.to_ascii_lowercase()).as_deref() {
        None | Some("linear") => TweenConfig::linear(),
        Some("ease_in" | "ease-in") => TweenConfig::ease_in(),
        Some("ease_out" | "ease-out") => TweenConfig::ease_out(),
        Some("ease_in_out" | "ease-in-out") => TweenConfig::ease_in_out(),
        Some(other) => {
            return Err(CliError::InvalidArgs(format!(
                "unknown tween preset '{other}' (expected linear|ease_in|ease_out|ease_in_out)"
            )));
        }
    };
    if let Some(pt) = p1 {
        check_finite("tween.p1[0]", pt[0])?;
        check_finite("tween.p1[1]", pt[1])?;
        cfg.p1 = pt;
    }
    if let Some(pt) = p2 {
        check_finite("tween.p2[0]", pt[0])?;
        check_finite("tween.p2[1]", pt[1])?;
        cfg.p2 = pt;
    }
    if let Some(rot) = extra_rotations {
        cfg.extra_rotations = rot;
    }
    Ok(cfg)
}

fn check_finite(field: &str, v: f64) -> CliResult<()> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(CliError::InvalidArgs(format!("{field} must be finite")))
    }
}

enum TimelineOwner {
    Scene(usize),
    Symbol(SymbolId),
}

fn resolve_timeline_owner(
    project: &Project,
    scene: Option<&SceneRef>,
    symbol: Option<&str>,
    aliases: &HashMap<String, Uuid>,
) -> CliResult<TimelineOwner> {
    if let Some(sym_ref) = symbol {
        let sym_id = resolve_symbol_id(project, sym_ref, aliases)?;
        Ok(TimelineOwner::Symbol(sym_id))
    } else {
        let scene_idx = resolve_scene_index(project, scene, aliases)?;
        Ok(TimelineOwner::Scene(scene_idx))
    }
}

fn timeline_mut<'a>(project: &'a mut Project, owner: &TimelineOwner) -> CliResult<&'a mut Timeline> {
    match *owner {
        TimelineOwner::Scene(idx) => project
            .scenes
            .get_mut(idx)
            .map(|s| &mut s.timeline)
            .ok_or_else(|| CliError::NotFound {
                kind: "scene",
                reference: idx.to_string(),
            }),
        TimelineOwner::Symbol(id) => project
            .library
            .symbols
            .get_mut(&id)
            .map(|s| &mut s.timeline)
            .ok_or_else(|| CliError::NotFound {
                kind: "symbol",
                reference: id.to_string(),
            }),
    }
}

fn insert_shape_element(
    project: &mut Project,
    target: &ShapeTarget,
    path: SerializableBezPath,
    aliases: &mut HashMap<String, Uuid>,
) -> CliResult<()> {
    let fill = target
        .fill
        .as_ref()
        .map(|f| resolve_fill_spec(project, f, aliases))
        .transpose()?;
    let stroke = target
        .stroke
        .as_ref()
        .map(|s| resolve_stroke_spec(project, s, aliases))
        .transpose()?;
    let fill_rule = parse_fill_rule(target.fill_rule.as_deref())?;
    let transform = match target.transform.as_ref() {
        Some(spec) => spec.to_transform_2d()?,
        None => Transform2D::IDENTITY,
    };

    let owner = resolve_timeline_owner(
        project,
        target.scene.as_ref(),
        target.symbol.as_deref(),
        aliases,
    )?;
    let tl = timeline_mut(project, &owner)?;
    let layer_idx = resolve_layer_index(tl, &target.layer, aliases)?;
    let layer = &mut tl.layers[layer_idx];
    let (_, kf) = layer
        .keyframe_at_mut(target.frame)
        .ok_or(celari_model::ModelError::KeyframeNotFound(target.frame))?;
    let elements = kf.content.ensure_vector_mut()?;

    let group_id = ElementId::new();
    let shape = VectorShape {
        id: ElementId::new(),
        path,
        fill,
        stroke,
        fill_rule,
    };
    elements.push(DisplayElement::VectorObject(VectorGroup {
        id: group_id,
        shapes: vec![shape],
        transform,
    }));

    register_alias(aliases, &target.alias, group_id.as_uuid())?;
    Ok(())
}

fn apply_single_op(
    project: &mut Project,
    assets: &mut AssetStore,
    op: &Op,
    aliases: &mut HashMap<String, Uuid>,
    _warnings: &mut Vec<String>,
) -> CliResult<()> {
    match op {
        Op::SetStage {
            width,
            height,
            fps,
            fps_num,
            fps_den,
            background_color,
            audio_sample_rate,
            title,
            author,
        } => {
            if let Some(w) = width {
                if *w == 0 {
                    return Err(CliError::InvalidArgs("stage width must be > 0".to_string()));
                }
                project.settings.width = *w;
            }
            if let Some(h) = height {
                if *h == 0 {
                    return Err(CliError::InvalidArgs("stage height must be > 0".to_string()));
                }
                project.settings.height = *h;
            }
            if let (Some(num), Some(den)) = (fps_num, fps_den) {
                project.settings.fps = FrameRate::new(*num, *den)?;
            } else if let Some(num) = fps_num {
                project.settings.fps = FrameRate::new(*num, project.settings.fps.den)?;
            } else if let Some(den) = fps_den {
                project.settings.fps = FrameRate::new(project.settings.fps.num, *den)?;
            } else if let Some(f) = fps {
                project.settings.fps = FrameRate::new(*f, 1)?;
            }
            if let Some(hex) = background_color {
                project.settings.background_color = ColorRgba8::from_hex(hex)?;
            }
            if let Some(sr) = audio_sample_rate {
                if *sr == 0 {
                    return Err(CliError::InvalidArgs(
                        "audio_sample_rate must be > 0".to_string(),
                    ));
                }
                project.settings.audio_sample_rate = *sr;
            }
            if let Some(t) = title {
                project.metadata.title = t.clone();
            }
            if let Some(a) = author {
                project.metadata.author = a.clone();
            }
            Ok(())
        }
        Op::AddScene { name, alias } => {
            let scene = Scene::new_default(name.clone());
            let id = scene.id;
            project.scenes.push(scene);
            register_alias(aliases, alias, id.as_uuid())?;
            Ok(())
        }
        Op::RenameScene { scene, name } => {
            let idx = resolve_scene_index(project, Some(scene), aliases)?;
            project.scenes[idx].name = name.clone();
            Ok(())
        }
        Op::RemoveScene { scene } => {
            if project.scenes.len() <= 1 {
                return Err(CliError::InvalidArgs(
                    "cannot remove the last remaining scene".to_string(),
                ));
            }
            let idx = resolve_scene_index(project, Some(scene), aliases)?;
            project.scenes.remove(idx);
            Ok(())
        }
        Op::AddSwatch { name, color, alias } => {
            let rgba = ColorRgba8::from_hex(color)?;
            let id = ColorSwatchId::new();
            project.library.swatches.insert(
                id,
                ColorSwatch {
                    id,
                    name: name.clone(),
                    color: rgba,
                    source_link: None,
                },
            );
            register_alias(aliases, alias, id.as_uuid())?;
            Ok(())
        }
        Op::UpdateSwatch {
            swatch,
            name,
            color,
        } => {
            let id = resolve_swatch_id(project, swatch, aliases)?;
            let entry = project
                .library
                .swatches
                .get_mut(&id)
                .ok_or_else(|| CliError::NotFound {
                    kind: "swatch",
                    reference: swatch.clone(),
                })?;
            if let Some(n) = name {
                entry.name = n.clone();
            }
            if let Some(hex) = color {
                entry.color = ColorRgba8::from_hex(hex)?;
            }
            Ok(())
        }
        Op::AddLayer {
            scene,
            symbol,
            name,
            kind,
            mask_layer,
            parent_folder,
            index,
            visible,
            locked,
            opacity,
            blend_mode,
            alias,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;

            let layer_kind = match kind.as_deref().map(|k| k.to_ascii_lowercase()).as_deref() {
                None | Some("normal") => LayerKind::Normal,
                Some("guide") => LayerKind::Guide,
                Some("mask") => LayerKind::Mask,
                Some("masked") => {
                    let mask_ref = mask_layer.as_deref().ok_or_else(|| {
                        CliError::InvalidArgs(
                            "add_layer with kind='masked' requires 'mask_layer'".to_string(),
                        )
                    })?;
                    let mask_idx = resolve_layer_index(tl, mask_ref, aliases)?;
                    LayerKind::Masked {
                        mask_id: tl.layers[mask_idx].id,
                    }
                }
                Some("folder") => LayerKind::Folder,
                Some("audio") => LayerKind::Audio,
                Some(other) => {
                    return Err(CliError::InvalidArgs(format!(
                        "unknown layer kind '{other}' (expected normal|guide|mask|masked|folder|audio)"
                    )));
                }
            };

            let parent_folder_id = if let Some(pf) = parent_folder {
                let pf_idx = resolve_layer_index(tl, pf, aliases)?;
                Some(tl.layers[pf_idx].id)
            } else {
                None
            };

            let mut layer = Layer::new_empty(name.clone(), layer_kind);
            if !matches!(layer_kind, LayerKind::Folder) {
                layer.keyframes.insert(0, Keyframe::blank(1));
            }
            if let Some(v) = visible {
                layer.visible = *v;
            }
            if let Some(l) = locked {
                layer.locked = *l;
            }
            if let Some(op_val) = opacity {
                if !op_val.is_finite() {
                    return Err(CliError::InvalidArgs("layer opacity must be finite".to_string()));
                }
                layer.opacity = op_val.clamp(0.0, 1.0);
            }
            layer.blend_mode = parse_blend_mode(blend_mode.as_deref())?;
            layer.parent_folder = parent_folder_id;

            let id = layer.id;
            let insert_idx = index.unwrap_or(tl.layers.len());
            if insert_idx > tl.layers.len() {
                return Err(celari_model::ModelError::InvalidLayerIndex {
                    index: insert_idx,
                    len: tl.layers.len(),
                }
                .into());
            }
            tl.layers.insert(insert_idx, layer);
            register_alias(aliases, alias, id.as_uuid())?;
            Ok(())
        }
        Op::RemoveLayer {
            scene,
            symbol,
            layer,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            tl.layers.remove(idx);
            Ok(())
        }
        Op::ReorderLayer {
            scene,
            symbol,
            layer,
            to_index,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let from_idx = resolve_layer_index(tl, layer, aliases)?;
            if *to_index >= tl.layers.len() {
                return Err(celari_model::ModelError::InvalidLayerIndex {
                    index: *to_index,
                    len: tl.layers.len(),
                }
                .into());
            }
            let item = tl.layers.remove(from_idx);
            tl.layers.insert(*to_index, item);
            Ok(())
        }
        Op::SetLayerState {
            scene,
            symbol,
            layer,
            visible,
            locked,
            outline_mode,
            name,
            opacity,
            blend_mode,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            let l = &mut tl.layers[idx];
            if let Some(v) = visible {
                l.visible = *v;
            }
            if let Some(v) = locked {
                l.locked = *v;
            }
            if let Some(v) = outline_mode {
                l.outline_mode = *v;
            }
            if let Some(n) = name {
                l.name = n.clone();
            }
            if let Some(v) = opacity {
                if !v.is_finite() {
                    return Err(CliError::InvalidArgs("layer opacity must be finite".to_string()));
                }
                l.opacity = v.clamp(0.0, 1.0);
            }
            if let Some(bm) = blend_mode {
                l.blend_mode = parse_blend_mode(Some(bm.as_str()))?;
            }
            Ok(())
        }
        Op::InsertKeyframe {
            scene,
            symbol,
            layer,
            frame,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            tl.layers[idx].insert_keyframe(*frame)?;
            Ok(())
        }
        Op::InsertBlankKeyframe {
            scene,
            symbol,
            layer,
            frame,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            tl.layers[idx].insert_blank_keyframe(*frame)?;
            Ok(())
        }
        Op::InsertFrames {
            scene,
            symbol,
            layer,
            frame,
            count,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            for _ in 0..*count {
                tl.layers[idx].insert_frame(*frame)?;
            }
            Ok(())
        }
        Op::RemoveFrames {
            scene,
            symbol,
            layer,
            frame,
            count,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            for _ in 0..*count {
                tl.layers[idx].remove_frame(*frame)?;
            }
            Ok(())
        }
        Op::MoveKeyframe {
            scene,
            symbol,
            layer,
            from,
            to,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            tl.layers[idx].move_keyframe(*from, *to)?;
            Ok(())
        }
        Op::SetTween {
            scene,
            symbol,
            layer,
            frame,
            preset,
            p1,
            p2,
            extra_rotations,
            clear,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            let tween = if *clear {
                None
            } else {
                Some(parse_tween_config(
                    preset.as_deref(),
                    *p1,
                    *p2,
                    *extra_rotations,
                )?)
            };
            tl.layers[idx].set_tween(*frame, tween)?;
            Ok(())
        }
        Op::SetKeyframeLabel {
            scene,
            symbol,
            layer,
            frame,
            label,
        } => {
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let idx = resolve_layer_index(tl, layer, aliases)?;
            let (_, kf) = tl.layers[idx]
                .keyframe_at_mut(*frame)
                .ok_or(celari_model::ModelError::KeyframeNotFound(*frame))?;
            kf.label = label.clone();
            Ok(())
        }
        Op::AddRect {
            target,
            x,
            y,
            width,
            height,
            corner_radius,
        } => {
            let rect = Rect::new(*x, *y, x + width, y + height);
            let bez = rect_path(rect, *corner_radius)?;
            insert_shape_element(project, target, SerializableBezPath::from(bez), aliases)
        }
        Op::AddOval {
            target,
            cx,
            cy,
            rx,
            ry,
            x,
            y,
            width,
            height,
        } => {
            let bez = if let (Some(cx), Some(cy), Some(rx), Some(ry)) = (cx, cy, rx, ry) {
                oval_path(Point::new(*cx, *cy), Vec2::new(*rx, *ry))?
            } else if let (Some(x), Some(y), Some(w), Some(h)) = (x, y, width, height) {
                let rect = Rect::new(*x, *y, x + w, y + h);
                celari_vector::ellipse_in_rect(rect)?
            } else {
                return Err(CliError::InvalidArgs(
                    "add_oval requires either (cx, cy, rx, ry) or (x, y, width, height)".to_string(),
                ));
            };
            insert_shape_element(project, target, SerializableBezPath::from(bez), aliases)
        }
        Op::AddLine {
            target,
            x1,
            y1,
            x2,
            y2,
        } => {
            let bez = line_path(Point::new(*x1, *y1), Point::new(*x2, *y2))?;
            insert_shape_element(project, target, SerializableBezPath::from(bez), aliases)
        }
        Op::AddPolygon {
            target,
            cx,
            cy,
            radius,
            sides,
            rotation_deg,
        } => {
            let path = polygon_path(*cx, *cy, *radius, *sides, *rotation_deg)?;
            insert_shape_element(project, target, path, aliases)
        }
        Op::AddStar {
            target,
            cx,
            cy,
            outer_radius,
            inner_radius,
            points,
            rotation_deg,
        } => {
            let path = star_path(*cx, *cy, *outer_radius, *inner_radius, *points, *rotation_deg)?;
            insert_shape_element(project, target, path, aliases)
        }
        Op::AddPath { target, d } => {
            let path = parse_svg_path(d)?;
            insert_shape_element(project, target, path, aliases)
        }
        Op::AddBrushStroke {
            target,
            samples,
            min_width,
            max_width,
        } => {
            let mut cfg = BrushConfig::default();
            if let Some(min_w) = min_width {
                cfg.min_width = *min_w;
            }
            if let Some(max_w) = max_width {
                cfg.max_width = *max_w;
            }
            let raw: Vec<BrushSample> = samples.iter().map(BrushSampleSpec::to_sample).collect();
            let bez = expand_brush_stroke(&raw, &cfg);
            insert_shape_element(project, target, SerializableBezPath::from(bez), aliases)
        }
        Op::AddPolyline {
            target,
            points,
            closed,
            smooth,
            tolerance,
            smoothing,
        } => {
            if points.is_empty() {
                return Err(CliError::InvalidArgs(
                    "add_polyline requires at least 1 point".to_string(),
                ));
            }
            for (i, pt) in points.iter().enumerate() {
                if !pt[0].is_finite() || !pt[1].is_finite() {
                    return Err(CliError::InvalidArgs(format!(
                        "add_polyline point[{i}] must be finite"
                    )));
                }
            }
            let path = if *smooth {
                if let Some(sm) = smoothing {
                    let cfg = StabilizerConfig {
                        smoothing: *sm,
                        fit_accuracy: tolerance.unwrap_or(1.0),
                        ..StabilizerConfig::default()
                    };
                    let pairs: Vec<(f64, f64)> = points.iter().map(|p| (p[0], p[1])).collect();
                    let mut bez = stabilize_and_fit(&pairs, &cfg);
                    if *closed {
                        bez.close_path();
                    }
                    SerializableBezPath::from(bez)
                } else {
                    let pts: Vec<Point> = points.iter().map(|p| Point::new(p[0], p[1])).collect();
                    let mut bez = fit_polyline_to_bezpath(&pts, tolerance.unwrap_or(1.0), true);
                    if *closed {
                        bez.close_path();
                    }
                    SerializableBezPath::from(bez)
                }
            } else {
                let mut els = Vec::with_capacity(points.len() + usize::from(*closed));
                for (i, &pt) in points.iter().enumerate() {
                    if i == 0 {
                        els.push(PathElement::MoveTo(pt));
                    } else {
                        els.push(PathElement::LineTo(pt));
                    }
                }
                if *closed {
                    els.push(PathElement::ClosePath);
                }
                SerializableBezPath::new(els)
            };
            insert_shape_element(project, target, path, aliases)
        }
        Op::TransformElement {
            scene,
            symbol,
            layer,
            frame,
            element,
            transform,
        } => {
            let el_id = resolve_element_id(element, aliases)?;
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let layer_idx = resolve_layer_index(tl, layer, aliases)?;
            let (_, kf) = tl.layers[layer_idx]
                .keyframe_at_mut(*frame)
                .ok_or(celari_model::ModelError::KeyframeNotFound(*frame))?;
            let elements = kf
                .content
                .as_vector_mut()
                .ok_or_else(|| CliError::NotFound {
                    kind: "element",
                    reference: element.clone(),
                })?;
            let el = elements
                .iter_mut()
                .find(|e| e.id() == el_id)
                .ok_or_else(|| CliError::NotFound {
                    kind: "element",
                    reference: element.clone(),
                })?;
            let xform = el.transform_mut().ok_or_else(|| {
                CliError::InvalidArgs("target element does not have a Transform2D".to_string())
            })?;
            transform.apply_to(xform)?;
            Ok(())
        }
        Op::SetElementStyle {
            scene,
            symbol,
            layer,
            frame,
            element,
            shape_index,
            fill,
            clear_fill,
            stroke,
            clear_stroke,
        } => {
            let resolved_fill = fill
                .as_ref()
                .map(|f| resolve_fill_spec(project, f, aliases))
                .transpose()?;
            let resolved_stroke = stroke
                .as_ref()
                .map(|s| resolve_stroke_spec(project, s, aliases))
                .transpose()?;
            let el_id = resolve_element_id(element, aliases)?;
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let layer_idx = resolve_layer_index(tl, layer, aliases)?;
            let (_, kf) = tl.layers[layer_idx]
                .keyframe_at_mut(*frame)
                .ok_or(celari_model::ModelError::KeyframeNotFound(*frame))?;
            let elements = kf
                .content
                .as_vector_mut()
                .ok_or_else(|| CliError::NotFound {
                    kind: "element",
                    reference: element.clone(),
                })?;
            let el = elements
                .iter_mut()
                .find(|e| e.id() == el_id)
                .ok_or_else(|| CliError::NotFound {
                    kind: "element",
                    reference: element.clone(),
                })?;
            let DisplayElement::VectorObject(group) = el else {
                return Err(CliError::InvalidArgs(
                    "set_element_style only applies to VectorObject elements".to_string(),
                ));
            };
            let s_idx = shape_index.unwrap_or(0);
            let shape = group.shapes.get_mut(s_idx).ok_or_else(|| CliError::NotFound {
                kind: "shape",
                reference: format!("{element}[{s_idx}]"),
            })?;
            if *clear_fill {
                shape.fill = None;
            } else if let Some(f) = resolved_fill {
                shape.fill = Some(f);
            }
            if *clear_stroke {
                shape.stroke = None;
            } else if let Some(s) = resolved_stroke {
                shape.stroke = Some(s);
            }
            Ok(())
        }
        Op::RemoveElement {
            scene,
            symbol,
            layer,
            frame,
            element,
        } => {
            let el_id = resolve_element_id(element, aliases)?;
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let layer_idx = resolve_layer_index(tl, layer, aliases)?;
            let (_, kf) = tl.layers[layer_idx]
                .keyframe_at_mut(*frame)
                .ok_or(celari_model::ModelError::KeyframeNotFound(*frame))?;
            let elements = kf
                .content
                .as_vector_mut()
                .ok_or_else(|| CliError::NotFound {
                    kind: "element",
                    reference: element.clone(),
                })?;
            let pos = elements
                .iter()
                .position(|e| e.id() == el_id)
                .ok_or_else(|| CliError::NotFound {
                    kind: "element",
                    reference: element.clone(),
                })?;
            elements.remove(pos);
            Ok(())
        }
        Op::ReorderElement {
            scene,
            symbol,
            layer,
            frame,
            element,
            to_index,
        } => {
            let el_id = resolve_element_id(element, aliases)?;
            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let layer_idx = resolve_layer_index(tl, layer, aliases)?;
            let (_, kf) = tl.layers[layer_idx]
                .keyframe_at_mut(*frame)
                .ok_or(celari_model::ModelError::KeyframeNotFound(*frame))?;
            let elements = kf
                .content
                .as_vector_mut()
                .ok_or_else(|| CliError::NotFound {
                    kind: "element",
                    reference: element.clone(),
                })?;
            let pos = elements
                .iter()
                .position(|e| e.id() == el_id)
                .ok_or_else(|| CliError::NotFound {
                    kind: "element",
                    reference: element.clone(),
                })?;
            if *to_index >= elements.len() {
                return Err(CliError::InvalidArgs(format!(
                    "reorder_element to_index {to_index} out of bounds (len {})",
                    elements.len()
                )));
            }
            let item = elements.remove(pos);
            elements.insert(*to_index, item);
            Ok(())
        }
        Op::CreateSymbol {
            name,
            kind,
            pivot,
            from_elements,
            alias,
        } => {
            let sym_kind = parse_symbol_kind(kind.as_deref())?;
            let pivot_pt = pivot.unwrap_or([0.0, 0.0]);
            check_finite("symbol.pivot[0]", pivot_pt[0])?;
            check_finite("symbol.pivot[1]", pivot_pt[1])?;

            let sym_id = SymbolId::new();
            let mut sym_layer = Layer::new_default("Layer 1");

            if let Some(src) = from_elements {
                let scene_idx = resolve_scene_index(project, src.scene.as_ref(), aliases)?;
                let target_ids: Vec<ElementId> = src
                    .elements
                    .iter()
                    .map(|r| resolve_element_id(r, aliases))
                    .collect::<CliResult<_>>()?;
                let layer_idx =
                    resolve_layer_index(&project.scenes[scene_idx].timeline, &src.layer, aliases)?;
                let (_, kf) = project.scenes[scene_idx].timeline.layers[layer_idx]
                    .keyframe_at_mut(src.frame)
                    .ok_or(celari_model::ModelError::KeyframeNotFound(src.frame))?;
                let elements = kf.content.as_vector_mut().ok_or_else(|| {
                    CliError::InvalidArgs("source keyframe has no vector elements".to_string())
                })?;

                let mut extracted = Vec::new();
                for el in elements.iter() {
                    if target_ids.contains(&el.id()) {
                        let mut cloned = el.clone();
                        if let Some(t) = cloned.transform_mut() {
                            t.x -= pivot_pt[0];
                            t.y -= pivot_pt[1];
                        }
                        extracted.push(cloned);
                    }
                }
                if extracted.len() != target_ids.len() {
                    return Err(CliError::NotFound {
                        kind: "element",
                        reference: "one or more from_elements not found".to_string(),
                    });
                }
                if let Some(kf0) = sym_layer.keyframes.get_mut(&0) {
                    kf0.content = KeyframeContent::Vector(extracted);
                }
            }

            let symbol = Symbol {
                id: sym_id,
                name: name.clone(),
                kind: sym_kind,
                timeline: Timeline {
                    layers: vec![sym_layer],
                },
                pivot: pivot_pt,
                folder_id: None,
                source_link: None,
            };
            project.library.symbols.insert(sym_id, symbol);
            register_alias(aliases, alias, sym_id.as_uuid())?;
            Ok(())
        }
        Op::AddSymbolInstance {
            scene,
            target_symbol,
            layer,
            frame,
            symbol,
            transform,
            playback,
            single_frame,
            first_frame,
            color_effect,
            blend_mode,
            alias,
        } => {
            let sym_id = resolve_symbol_id(project, symbol, aliases)?;
            let xform = match transform.as_ref() {
                Some(spec) => spec.to_transform_2d()?,
                None => Transform2D::IDENTITY,
            };
            let pb = parse_symbol_playback(playback.as_deref(), *single_frame)?;
            let ce = resolve_color_effect(project, color_effect.as_ref(), aliases)?;
            let bm = parse_blend_mode(blend_mode.as_deref())?;

            let owner = resolve_timeline_owner(
                project,
                scene.as_ref(),
                target_symbol.as_deref(),
                aliases,
            )?;
            let tl = timeline_mut(project, &owner)?;
            let layer_idx = resolve_layer_index(tl, layer, aliases)?;
            let (_, kf) = tl.layers[layer_idx]
                .keyframe_at_mut(*frame)
                .ok_or(celari_model::ModelError::KeyframeNotFound(*frame))?;
            let elements = kf.content.ensure_vector_mut()?;

            let inst_id = ElementId::new();
            elements.push(DisplayElement::SymbolInstance(SymbolInstance {
                id: inst_id,
                symbol_id: sym_id,
                transform: xform,
                color_effect: ce,
                playback: pb,
                first_frame: first_frame.unwrap_or(0),
                blend_mode: bm,
            }));
            register_alias(aliases, alias, inst_id.as_uuid())?;
            Ok(())
        }
        Op::SetCameraKeyframe {
            scene,
            frame,
            position,
            zoom,
            rotation,
            rotation_deg,
            duration,
            tween,
            enabled,
        } => {
            let scene_idx = resolve_scene_index(project, scene.as_ref(), aliases)?;
            let track = project.scenes[scene_idx]
                .camera
                .get_or_insert_with(|| CameraTrack {
                    enabled: true,
                    keyframes: BTreeMap::new(),
                });
            if let Some(en) = enabled {
                track.enabled = *en;
            }
            let mut kf = track.keyframes.get(frame).cloned().unwrap_or_default();
            if let Some(pos) = position {
                check_finite("camera.position[0]", pos[0])?;
                check_finite("camera.position[1]", pos[1])?;
                kf.position = *pos;
            }
            if let Some(z) = zoom {
                check_finite("camera.zoom", *z)?;
                if *z <= 0.0 {
                    return Err(CliError::InvalidArgs("camera.zoom must be > 0".to_string()));
                }
                kf.zoom = *z;
            }
            if let Some(r) = rotation {
                check_finite("camera.rotation", *r)?;
                kf.rotation = *r;
            } else if let Some(deg) = rotation_deg {
                check_finite("camera.rotation_deg", *deg)?;
                kf.rotation = deg.to_radians();
            }
            if let Some(dur) = duration {
                kf.duration = (*dur).max(1);
            }
            if let Some(tw) = tween {
                kf.tween = Some(parse_tween_config(
                    tw.preset.as_deref(),
                    tw.p1,
                    tw.p2,
                    tw.extra_rotations,
                )?);
            }
            track.keyframes.insert(*frame, kf);
            Ok(())
        }
        Op::RemoveCameraKeyframe { scene, frame } => {
            let scene_idx = resolve_scene_index(project, scene.as_ref(), aliases)?;
            if let Some(track) = project.scenes[scene_idx].camera.as_mut() {
                track.keyframes.remove(frame);
            }
            Ok(())
        }
        Op::ImportBitmap { path, name, alias } => {
            let file_path = Path::new(path);
            let bytes = std::fs::read(file_path)?;
            let decoded = image::load_from_memory(&bytes)?;
            let width = decoded.width();
            let height = decoded.height();
            let ext = file_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png")
                .to_ascii_lowercase();
            let asset_name = name.clone().unwrap_or_else(|| {
                file_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("bitmap")
                    .to_string()
            });
            let id = BitmapAssetId::new();
            let archive_path = format!("assets/images/{id}.{ext}");
            project.library.bitmap_assets.insert(
                id,
                BitmapAssetMeta {
                    id,
                    name: asset_name,
                    archive_path,
                    format: ext,
                    width,
                    height,
                    folder_id: None,
                },
            );
            assets.images.insert(id, bytes);
            register_alias(aliases, alias, id.as_uuid())?;
            Ok(())
        }
        Op::AddBitmapInstance {
            scene,
            symbol,
            layer,
            frame,
            asset,
            transform,
            color_effect,
            blend_mode,
            alias,
        } => {
            let asset_id = resolve_bitmap_asset_id(project, asset, aliases)?;
            let xform = match transform.as_ref() {
                Some(spec) => spec.to_transform_2d()?,
                None => Transform2D::IDENTITY,
            };
            let ce = resolve_color_effect(project, color_effect.as_ref(), aliases)?;
            let bm = parse_blend_mode(blend_mode.as_deref())?;

            let owner = resolve_timeline_owner(project, scene.as_ref(), symbol.as_deref(), aliases)?;
            let tl = timeline_mut(project, &owner)?;
            let layer_idx = resolve_layer_index(tl, layer, aliases)?;
            let (_, kf) = tl.layers[layer_idx]
                .keyframe_at_mut(*frame)
                .ok_or(celari_model::ModelError::KeyframeNotFound(*frame))?;
            let elements = kf.content.ensure_vector_mut()?;

            let inst_id = ElementId::new();
            elements.push(DisplayElement::BitmapInstance(BitmapInstance {
                id: inst_id,
                asset_id,
                transform: xform,
                color_effect: ce,
                blend_mode: bm,
            }));
            register_alias(aliases, alias, inst_id.as_uuid())?;
            Ok(())
        }
        Op::ImportAudio { path, name, alias } => {
            let file_path = Path::new(path);
            let bytes = std::fs::read(file_path)?;
            let ext = file_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase());
            let decoded =
                decode_bytes_to_rate(&bytes, ext.as_deref(), project.settings.audio_sample_rate)?;
            let asset_name = name.clone().unwrap_or_else(|| {
                file_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("audio")
                    .to_string()
            });
            let format = ext.unwrap_or_else(|| "wav".to_string());
            let id = AudioAssetId::new();
            let archive_path = format!("assets/audio/{id}.{format}");
            let duration_secs = if decoded.sample_rate > 0 {
                decoded.total_frames as f64 / f64::from(decoded.sample_rate)
            } else {
                0.0
            };
            project.library.audio_assets.insert(
                id,
                AudioAssetMeta {
                    id,
                    name: asset_name,
                    archive_path,
                    format,
                    sample_rate: decoded.sample_rate,
                    channels: decoded.channels,
                    total_samples: decoded.total_frames,
                    duration_secs,
                    folder_id: None,
                },
            );
            assets.audio.insert(id, bytes);
            register_alias(aliases, alias, id.as_uuid())?;
            Ok(())
        }
        Op::AddAudioClip {
            scene,
            layer,
            frame,
            asset,
            sync_mode,
            trim_start_samples,
            trim_end_samples,
            volume_db,
            pan,
            fade_in_samples,
            fade_out_samples,
            loop_count,
            alias,
        } => {
            let asset_id = resolve_audio_asset_id(project, asset, aliases)?;
            let sync = parse_audio_sync_mode(sync_mode.as_deref())?;
            let vol = volume_db.unwrap_or(0.0);
            let pan_val = pan.unwrap_or(0.0);
            if !vol.is_finite() || !pan_val.is_finite() {
                return Err(CliError::InvalidArgs(
                    "audio volume_db and pan must be finite".to_string(),
                ));
            }
            let scene_idx = resolve_scene_index(project, scene.as_ref(), aliases)?;
            let tl = &mut project.scenes[scene_idx].timeline;
            let layer_idx = resolve_layer_index(tl, layer, aliases)?;
            let target_layer = &mut tl.layers[layer_idx];
            if target_layer.kind != LayerKind::Audio {
                return Err(CliError::InvalidArgs(format!(
                    "layer '{}' is {:?}, not Audio",
                    target_layer.name, target_layer.kind
                )));
            }
            let (_, kf) = target_layer
                .keyframe_at_mut(*frame)
                .ok_or(celari_model::ModelError::KeyframeNotFound(*frame))?;

            let clip_id = ClipId::new();
            let placement = AudioClipPlacement {
                id: clip_id,
                asset_id,
                sync_mode: sync,
                trim_start_samples: trim_start_samples.unwrap_or(0),
                trim_end_samples: *trim_end_samples,
                volume_db: vol,
                pan: pan_val.clamp(-1.0, 1.0),
                fade_in_samples: fade_in_samples.unwrap_or(0),
                fade_out_samples: fade_out_samples.unwrap_or(0),
                loop_count: loop_count.unwrap_or(0),
            };
            match &mut kf.content {
                KeyframeContent::Empty => {
                    kf.content = KeyframeContent::Audio(AudioKeyframeContent {
                        clips: vec![placement],
                    });
                }
                KeyframeContent::Audio(content) => {
                    content.clips.push(placement);
                }
                KeyframeContent::Vector(_) => {
                    return Err(CliError::InvalidArgs(
                        "cannot add audio clip to a vector keyframe".to_string(),
                    ));
                }
            }
            register_alias(aliases, alias, clip_id.as_uuid())?;
            Ok(())
        }
    }
}
