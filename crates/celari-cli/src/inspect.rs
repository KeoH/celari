//! Project inspection (with evaluated frame bounding boxes) and deep semantic validation.

use std::collections::{HashMap, HashSet};

use celari_model::elements::{
    ColorEffect, DisplayElement, FillStyle, PathElement, StrokeStyle, Transform2D, VectorShape,
};
use celari_model::eval_types::{EvaluatedDrawable, EvaluatedScene};
use celari_model::ids::{LayerId, SymbolId};
use celari_model::io::AssetStore;
use celari_model::project::{ColorRef, Project};
use celari_model::timeline::{KeyframeContent, LayerKind, Timeline};
use celari_timeline::{MAX_SYMBOL_NESTING_DEPTH, evaluate_scene};
use kurbo::{Rect, Shape};
use serde::{Deserialize, Serialize};

use crate::error::CliResult;
use crate::ops::{SceneRef, resolve_scene_index};

/// Full JSON inspection report of a Celari project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectInspection {
    pub format_version: u32,
    pub title: String,
    pub author: String,
    pub stage: StageInfo,
    pub library: LibraryInfo,
    pub scenes: Vec<SceneInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evaluated_frame: Option<EvaluatedFrameInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageInfo {
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub fps: f64,
    pub background_color: String,
    pub audio_sample_rate: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryInfo {
    pub swatches: Vec<SwatchInfo>,
    pub symbols: Vec<SymbolInfo>,
    pub bitmap_assets: Vec<BitmapAssetInfo>,
    pub audio_assets: Vec<AudioAssetInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwatchInfo {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub total_frames: u32,
    pub layer_count: usize,
    pub pivot: [f64; 2],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BitmapAssetInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub format: String,
    pub has_bytes: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioAssetInfo {
    pub id: String,
    pub name: String,
    pub format: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub total_samples: u64,
    pub duration_secs: f64,
    pub has_bytes: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SceneInfo {
    pub index: usize,
    pub id: String,
    pub name: String,
    pub total_frames: u32,
    pub camera_enabled: bool,
    pub camera_keyframe_frames: Vec<u32>,
    pub layers: Vec<LayerInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayerInfo {
    pub index: usize,
    pub id: String,
    pub name: String,
    pub kind: String,
    pub visible: bool,
    pub locked: bool,
    pub opacity: f32,
    pub blend_mode: String,
    pub total_frames: u32,
    pub keyframes: Vec<KeyframeInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyframeInfo {
    pub start_frame: u32,
    pub duration: u32,
    pub content_kind: String,
    pub item_count: usize,
    pub has_tween: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elements: Option<Vec<ElementSummary>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElementSummary {
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shape_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transform: Option<Transform2D>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluatedFrameInfo {
    pub scene_index: usize,
    pub scene_id: String,
    pub frame: u32,
    pub width: u32,
    pub height: u32,
    pub layers: Vec<EvaluatedLayerInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluatedLayerInfo {
    pub layer_id: String,
    pub name: String,
    pub kind: String,
    pub visible: bool,
    pub opacity: f32,
    pub blend_mode: String,
    pub drawable_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer_bbox: Option<[f64; 4]>,
    pub drawables: Vec<EvaluatedDrawableInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluatedDrawableInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element_id: Option<String>,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_bbox: Option<[f64; 4]>,
    pub has_fill: bool,
    pub has_stroke: bool,
    pub blend_mode: String,
    pub alpha: f32,
}

/// Inspects `project` and `assets`, optionally filtering to one scene and evaluating `frame_opt`
/// with world bounding boxes `[min_x, min_y, max_x, max_y]`.
pub fn inspect_project(
    project: &Project,
    assets: &AssetStore,
    scene_opt: Option<&SceneRef>,
    frame_opt: Option<u32>,
    include_elements: bool,
) -> CliResult<ProjectInspection> {
    let empty_aliases = HashMap::new();
    let selected_scene_idx = scene_opt
        .map(|s| resolve_scene_index(project, Some(s), &empty_aliases))
        .transpose()?;

    let mut swatches: Vec<SwatchInfo> = project
        .library
        .swatches
        .values()
        .map(|sw| SwatchInfo {
            id: sw.id.to_string(),
            name: sw.name.clone(),
            color: sw.color.to_hex(),
        })
        .collect();
    swatches.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));

    let mut symbols: Vec<SymbolInfo> = project
        .library
        .symbols
        .values()
        .map(|sym| SymbolInfo {
            id: sym.id.to_string(),
            name: sym.name.clone(),
            kind: format!("{:?}", sym.kind),
            total_frames: sym.timeline.total_frames(),
            layer_count: sym.timeline.layers.len(),
            pivot: sym.pivot,
        })
        .collect();
    symbols.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));

    let mut bitmap_assets: Vec<BitmapAssetInfo> = project
        .library
        .bitmap_assets
        .values()
        .map(|b| BitmapAssetInfo {
            id: b.id.to_string(),
            name: b.name.clone(),
            width: b.width,
            height: b.height,
            format: b.format.clone(),
            has_bytes: assets.images.contains_key(&b.id),
        })
        .collect();
    bitmap_assets.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));

    let mut audio_assets: Vec<AudioAssetInfo> = project
        .library
        .audio_assets
        .values()
        .map(|a| AudioAssetInfo {
            id: a.id.to_string(),
            name: a.name.clone(),
            format: a.format.clone(),
            sample_rate: a.sample_rate,
            channels: a.channels,
            total_samples: a.total_samples,
            duration_secs: a.duration_secs,
            has_bytes: assets.audio.contains_key(&a.id),
        })
        .collect();
    audio_assets.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));

    let mut scenes = Vec::new();
    for (idx, scene) in project.scenes.iter().enumerate() {
        if let Some(target) = selected_scene_idx
            && target != idx
        {
            continue;
        }
        let layers = scene
            .timeline
            .layers
            .iter()
            .enumerate()
            .map(|(l_idx, layer)| {
                let keyframes = layer
                    .keyframes
                    .iter()
                    .map(|(&start_frame, kf)| {
                        let (content_kind, item_count, elements) = match &kf.content {
                            KeyframeContent::Empty => ("empty".to_string(), 0, None),
                            KeyframeContent::Vector(els) => {
                                let summaries = if include_elements {
                                    Some(els.iter().map(summarize_element).collect())
                                } else {
                                    None
                                };
                                ("vector".to_string(), els.len(), summaries)
                            }
                            KeyframeContent::Audio(audio) => {
                                ("audio".to_string(), audio.clips.len(), None)
                            }
                        };
                        KeyframeInfo {
                            start_frame,
                            duration: kf.duration,
                            content_kind,
                            item_count,
                            has_tween: kf.tween.is_some(),
                            label: kf.label.clone(),
                            elements,
                        }
                    })
                    .collect();
                LayerInfo {
                    index: l_idx,
                    id: layer.id.to_string(),
                    name: layer.name.clone(),
                    kind: format!("{:?}", layer.kind),
                    visible: layer.visible,
                    locked: layer.locked,
                    opacity: layer.opacity,
                    blend_mode: format!("{:?}", layer.blend_mode),
                    total_frames: layer.total_frames(),
                    keyframes,
                }
            })
            .collect();

        let (camera_enabled, camera_keyframe_frames) = match &scene.camera {
            Some(cam) => (cam.enabled, cam.keyframes.keys().copied().collect()),
            None => (false, Vec::new()),
        };

        scenes.push(SceneInfo {
            index: idx,
            id: scene.id.to_string(),
            name: scene.name.clone(),
            total_frames: scene.timeline.total_frames(),
            camera_enabled,
            camera_keyframe_frames,
            layers,
        });
    }

    let evaluated_frame = if let Some(frame) = frame_opt {
        let scene_idx = selected_scene_idx.unwrap_or(0);
        let eval = evaluate_scene(project, scene_idx, frame)?;
        Some(build_evaluated_frame_info(project, scene_idx, &eval))
    } else {
        None
    };

    Ok(ProjectInspection {
        format_version: project.format_version,
        title: project.metadata.title.clone(),
        author: project.metadata.author.clone(),
        stage: StageInfo {
            width: project.settings.width,
            height: project.settings.height,
            fps_num: project.settings.fps.num,
            fps_den: project.settings.fps.den,
            fps: project.settings.fps.as_f64(),
            background_color: project.settings.background_color.to_hex(),
            audio_sample_rate: project.settings.audio_sample_rate,
        },
        library: LibraryInfo {
            swatches,
            symbols,
            bitmap_assets,
            audio_assets,
        },
        scenes,
        evaluated_frame,
    })
}

fn summarize_element(el: &DisplayElement) -> ElementSummary {
    match el {
        DisplayElement::VectorObject(g) => ElementSummary {
            id: g.id.to_string(),
            kind: "vector_object".to_string(),
            shape_count: Some(g.shapes.len()),
            symbol_id: None,
            asset_id: None,
            transform: Some(g.transform),
        },
        DisplayElement::PlanarCanvas(p) => ElementSummary {
            id: p.id.to_string(),
            kind: "planar_canvas".to_string(),
            shape_count: Some(p.faces.len() + p.edges.len()),
            symbol_id: None,
            asset_id: None,
            transform: None,
        },
        DisplayElement::SymbolInstance(s) => ElementSummary {
            id: s.id.to_string(),
            kind: "symbol_instance".to_string(),
            shape_count: None,
            symbol_id: Some(s.symbol_id.to_string()),
            asset_id: None,
            transform: Some(s.transform),
        },
        DisplayElement::BitmapInstance(b) => ElementSummary {
            id: b.id.to_string(),
            kind: "bitmap_instance".to_string(),
            shape_count: None,
            symbol_id: None,
            asset_id: Some(b.asset_id.to_string()),
            transform: Some(b.transform),
        },
        DisplayElement::Text(t) => ElementSummary {
            id: t.id.to_string(),
            kind: "text".to_string(),
            shape_count: None,
            symbol_id: None,
            asset_id: None,
            transform: Some(t.transform),
        },
    }
}

fn build_evaluated_frame_info(
    project: &Project,
    scene_index: usize,
    eval: &EvaluatedScene,
) -> EvaluatedFrameInfo {
    let camera = eval.camera_transform;
    let mut layers = Vec::with_capacity(eval.layers.len());

    for layer in &eval.layers {
        let mut layer_bbox: Option<Rect> = None;
        let mut drawables = Vec::with_capacity(layer.drawables.len());

        for drawable in &layer.drawables {
            let (element_id, kind, bbox, has_fill, has_stroke, blend_mode, alpha) = match drawable {
                EvaluatedDrawable::Vector {
                    element_id,
                    path,
                    transform,
                    fill,
                    stroke,
                    color_effect,
                    blend_mode,
                    ..
                } => {
                    let mut world_path = path.clone();
                    world_path.apply_affine(camera * *transform);
                    let r = world_path.bounding_box();
                    let bbox_opt = if path.elements().is_empty()
                        || !r.x0.is_finite()
                        || !r.y0.is_finite()
                        || !r.x1.is_finite()
                        || !r.y1.is_finite()
                    {
                        None
                    } else {
                        Some(r)
                    };
                    (
                        element_id.map(|id| id.to_string()),
                        "vector".to_string(),
                        bbox_opt,
                        fill.is_some(),
                        stroke.is_some(),
                        format!("{blend_mode:?}"),
                        color_effect.alpha,
                    )
                }
                EvaluatedDrawable::Bitmap {
                    element_id,
                    asset_id,
                    transform,
                    color_effect,
                    blend_mode,
                } => {
                    let bbox_opt = project.library.bitmap_assets.get(asset_id).map(|meta| {
                        let mut rect_path =
                            Rect::new(0.0, 0.0, f64::from(meta.width), f64::from(meta.height))
                                .to_path(0.1);
                        rect_path.apply_affine(camera * *transform);
                        rect_path.bounding_box()
                    });
                    (
                        element_id.map(|id| id.to_string()),
                        "bitmap".to_string(),
                        bbox_opt,
                        false,
                        false,
                        format!("{blend_mode:?}"),
                        color_effect.alpha,
                    )
                }
            };

            if let Some(r) = bbox {
                layer_bbox = Some(match layer_bbox {
                    Some(existing) => existing.union(r),
                    None => r,
                });
            }

            drawables.push(EvaluatedDrawableInfo {
                element_id,
                kind,
                world_bbox: bbox.map(|r| [r.x0, r.y0, r.x1, r.y1]),
                has_fill,
                has_stroke,
                blend_mode,
                alpha,
            });
        }

        layers.push(EvaluatedLayerInfo {
            layer_id: layer.layer_id.to_string(),
            name: layer.name.clone(),
            kind: format!("{:?}", layer.kind),
            visible: layer.visible,
            opacity: layer.opacity,
            blend_mode: format!("{:?}", layer.blend_mode),
            drawable_count: drawables.len(),
            layer_bbox: layer_bbox.map(|r| [r.x0, r.y0, r.x1, r.y1]),
            drawables,
        });
    }

    EvaluatedFrameInfo {
        scene_index,
        scene_id: eval.scene_id.to_string(),
        frame: eval.frame,
        width: eval.width,
        height: eval.height,
        layers,
    }
}

/// Severity of a validation finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationSeverity {
    Error,
    Warning,
}

/// Single diagnostic produced by [`validate_project`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub severity: ValidationSeverity,
    pub code: String,
    pub path: String,
    pub message: String,
}

/// Comprehensive semantic validation report for a Celari project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationReport {
    pub valid: bool,
    pub errors: Vec<ValidationIssue>,
    pub warnings: Vec<ValidationIssue>,
}

/// Validates model invariants, stage settings, dangling references, symbol cycles,
/// finite floats, and layer-kind vs keyframe-content consistency.
pub fn validate_project(project: &Project, assets: &AssetStore) -> ValidationReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if let Err(err) = project.validate_invariants() {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "invariant_violation".to_string(),
            path: "project".to_string(),
            message: err.to_string(),
        });
    }

    if project.settings.width == 0 || project.settings.height == 0 {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "invalid_stage_dimensions".to_string(),
            path: "settings".to_string(),
            message: format!(
                "stage dimensions must be > 0 (got {}x{})",
                project.settings.width, project.settings.height
            ),
        });
    }
    if project.settings.fps.num == 0 || project.settings.fps.den == 0 {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "invalid_fps".to_string(),
            path: "settings.fps".to_string(),
            message: format!(
                "frame rate must have non-zero num and den (got {}/{})",
                project.settings.fps.num, project.settings.fps.den
            ),
        });
    }
    if project.settings.audio_sample_rate == 0 {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "invalid_sample_rate".to_string(),
            path: "settings.audio_sample_rate".to_string(),
            message: "audio_sample_rate must be > 0".to_string(),
        });
    }
    if project.scenes.is_empty() {
        warnings.push(ValidationIssue {
            severity: ValidationSeverity::Warning,
            code: "no_scenes".to_string(),
            path: "scenes".to_string(),
            message: "project contains no scenes".to_string(),
        });
    }

    for &asset_id in project.library.bitmap_assets.keys() {
        if !assets.images.contains_key(&asset_id) {
            errors.push(ValidationIssue {
                severity: ValidationSeverity::Error,
                code: "missing_bitmap_bytes".to_string(),
                path: format!("library.bitmap_assets.{asset_id}"),
                message: format!("bitmap asset {asset_id} has metadata but no bytes in AssetStore"),
            });
        }
    }
    for &asset_id in project.library.audio_assets.keys() {
        if !assets.audio.contains_key(&asset_id) {
            errors.push(ValidationIssue {
                severity: ValidationSeverity::Error,
                code: "missing_audio_bytes".to_string(),
                path: format!("library.audio_assets.{asset_id}"),
                message: format!("audio asset {asset_id} has metadata but no bytes in AssetStore"),
            });
        }
    }

    // Validate scenes
    for (s_idx, scene) in project.scenes.iter().enumerate() {
        let spath = format!("scenes[{s_idx}]");
        if let Some(cam) = &scene.camera {
            for (&frame, kf) in &cam.keyframes {
                let cpath = format!("{spath}.camera.keyframes[{frame}]");
                if !kf.position[0].is_finite()
                    || !kf.position[1].is_finite()
                    || !kf.zoom.is_finite()
                    || !kf.rotation.is_finite()
                {
                    errors.push(ValidationIssue {
                        severity: ValidationSeverity::Error,
                        code: "non_finite_float".to_string(),
                        path: cpath.clone(),
                        message: "camera keyframe contains NaN or Inf".to_string(),
                    });
                }
                if kf.zoom <= 0.0 {
                    errors.push(ValidationIssue {
                        severity: ValidationSeverity::Error,
                        code: "invalid_camera_zoom".to_string(),
                        path: cpath,
                        message: format!("camera zoom must be > 0 (got {})", kf.zoom),
                    });
                }
            }
        }
        validate_timeline(project, &scene.timeline, &spath, &mut errors, &mut warnings);
    }

    // Validate symbols
    for (&sym_id, sym) in &project.library.symbols {
        let spath = format!("library.symbols.{sym_id}");
        if !sym.pivot[0].is_finite() || !sym.pivot[1].is_finite() {
            errors.push(ValidationIssue {
                severity: ValidationSeverity::Error,
                code: "non_finite_float".to_string(),
                path: format!("{spath}.pivot"),
                message: "symbol pivot contains NaN or Inf".to_string(),
            });
        }
        validate_timeline(project, &sym.timeline, &spath, &mut errors, &mut warnings);
    }

    // Detect symbol nesting cycles and excessive depth
    check_symbol_cycles(project, &mut errors);

    ValidationReport {
        valid: errors.is_empty(),
        errors,
        warnings,
    }
}

fn validate_timeline(
    project: &Project,
    timeline: &Timeline,
    base_path: &str,
    errors: &mut Vec<ValidationIssue>,
    warnings: &mut Vec<ValidationIssue>,
) {
    let layer_kinds: HashMap<LayerId, LayerKind> =
        timeline.layers.iter().map(|l| (l.id, l.kind)).collect();

    for (l_idx, layer) in timeline.layers.iter().enumerate() {
        let lpath = format!("{base_path}.layers[{l_idx}]");
        if !layer.opacity.is_finite() {
            errors.push(ValidationIssue {
                severity: ValidationSeverity::Error,
                code: "non_finite_float".to_string(),
                path: format!("{lpath}.opacity"),
                message: "layer opacity must be finite".to_string(),
            });
        }

        if let LayerKind::Masked { mask_id } = layer.kind {
            match layer_kinds.get(&mask_id) {
                Some(LayerKind::Mask) => {}
                Some(other) => errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "invalid_mask_target".to_string(),
                    path: format!("{lpath}.kind"),
                    message: format!("masked layer references {mask_id} which is {other:?}, not Mask"),
                }),
                None => errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "dangling_mask_id".to_string(),
                    path: format!("{lpath}.kind"),
                    message: format!("masked layer references missing mask_id {mask_id}"),
                }),
            }
        }

        if let Some(folder_id) = layer.parent_folder {
            match layer_kinds.get(&folder_id) {
                Some(LayerKind::Folder) => {}
                Some(other) => errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "invalid_parent_folder".to_string(),
                    path: format!("{lpath}.parent_folder"),
                    message: format!(
                        "parent_folder {folder_id} is {other:?}, not Folder"
                    ),
                }),
                None => errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "dangling_parent_folder".to_string(),
                    path: format!("{lpath}.parent_folder"),
                    message: format!("parent_folder references missing layer {folder_id}"),
                }),
            }
        }

        for (&frame, kf) in &layer.keyframes {
            let kpath = format!("{lpath}.keyframes[{frame}]");
            if let Some(tw) = &kf.tween
                && (!tw.p1[0].is_finite()
                    || !tw.p1[1].is_finite()
                    || !tw.p2[0].is_finite()
                    || !tw.p2[1].is_finite())
            {
                errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "non_finite_float".to_string(),
                    path: format!("{kpath}.tween"),
                    message: "tween control points contain NaN or Inf".to_string(),
                });
            }

            match &kf.content {
                KeyframeContent::Empty => {}
                KeyframeContent::Vector(elements) => {
                    if matches!(layer.kind, LayerKind::Audio | LayerKind::Folder) {
                        errors.push(ValidationIssue {
                            severity: ValidationSeverity::Error,
                            code: "layer_content_mismatch".to_string(),
                            path: kpath.clone(),
                            message: format!(
                                "vector content placed on {:?} layer '{}'",
                                layer.kind, layer.name
                            ),
                        });
                    }
                    for (e_idx, el) in elements.iter().enumerate() {
                        let epath = format!("{kpath}.elements[{e_idx}]");
                        validate_element(project, el, &epath, errors, warnings);
                    }
                }
                KeyframeContent::Audio(audio) => {
                    if layer.kind != LayerKind::Audio {
                        errors.push(ValidationIssue {
                            severity: ValidationSeverity::Error,
                            code: "layer_content_mismatch".to_string(),
                            path: kpath.clone(),
                            message: format!(
                                "audio content placed on {:?} layer '{}'",
                                layer.kind, layer.name
                            ),
                        });
                    }
                    for (c_idx, clip) in audio.clips.iter().enumerate() {
                        let cpath = format!("{kpath}.clips[{c_idx}]");
                        if !project.library.audio_assets.contains_key(&clip.asset_id) {
                            errors.push(ValidationIssue {
                                severity: ValidationSeverity::Error,
                                code: "dangling_audio_asset".to_string(),
                                path: cpath.clone(),
                                message: format!(
                                    "audio clip references missing AudioAssetId {}",
                                    clip.asset_id
                                ),
                            });
                        }
                        if !clip.volume_db.is_finite() || !clip.pan.is_finite() {
                            errors.push(ValidationIssue {
                                severity: ValidationSeverity::Error,
                                code: "non_finite_float".to_string(),
                                path: cpath,
                                message: "audio clip volume_db or pan is NaN/Inf".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }
}

fn validate_element(
    project: &Project,
    el: &DisplayElement,
    epath: &str,
    errors: &mut Vec<ValidationIssue>,
    warnings: &mut Vec<ValidationIssue>,
) {
    match el {
        DisplayElement::VectorObject(group) => {
            validate_transform(&group.transform, &format!("{epath}.transform"), errors);
            for (s_idx, shape) in group.shapes.iter().enumerate() {
                validate_shape(project, shape, &format!("{epath}.shapes[{s_idx}]"), errors);
            }
        }
        DisplayElement::PlanarCanvas(planar) => {
            for (i, shape) in planar.faces.iter().enumerate() {
                validate_shape(project, shape, &format!("{epath}.faces[{i}]"), errors);
            }
            for (i, shape) in planar.edges.iter().enumerate() {
                validate_shape(project, shape, &format!("{epath}.edges[{i}]"), errors);
            }
        }
        DisplayElement::SymbolInstance(inst) => {
            validate_transform(&inst.transform, &format!("{epath}.transform"), errors);
            validate_color_effect(project, &inst.color_effect, &format!("{epath}.color_effect"), errors);
            if !project.library.symbols.contains_key(&inst.symbol_id) {
                errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "dangling_symbol_id".to_string(),
                    path: epath.to_string(),
                    message: format!("SymbolInstance references missing SymbolId {}", inst.symbol_id),
                });
            }
        }
        DisplayElement::BitmapInstance(bmp) => {
            validate_transform(&bmp.transform, &format!("{epath}.transform"), errors);
            validate_color_effect(project, &bmp.color_effect, &format!("{epath}.color_effect"), errors);
            if !project.library.bitmap_assets.contains_key(&bmp.asset_id) {
                errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "dangling_bitmap_asset".to_string(),
                    path: epath.to_string(),
                    message: format!("BitmapInstance references missing BitmapAssetId {}", bmp.asset_id),
                });
            }
        }
        DisplayElement::Text(text) => {
            validate_transform(&text.transform, &format!("{epath}.transform"), errors);
            validate_color_ref(project, text.color, &format!("{epath}.color"), errors);
            warnings.push(ValidationIssue {
                severity: ValidationSeverity::Warning,
                code: "unrendered_text_element".to_string(),
                path: epath.to_string(),
                message: "DisplayElement::Text is currently skipped during rendering".to_string(),
            });
        }
    }
}

fn validate_shape(
    project: &Project,
    shape: &VectorShape,
    spath: &str,
    errors: &mut Vec<ValidationIssue>,
) {
    for el in &shape.path.elements {
        let finite = match *el {
            PathElement::MoveTo([x, y]) | PathElement::LineTo([x, y]) => x.is_finite() && y.is_finite(),
            PathElement::QuadTo([x1, y1], [x2, y2]) => {
                x1.is_finite() && y1.is_finite() && x2.is_finite() && y2.is_finite()
            }
            PathElement::CurveTo([x1, y1], [x2, y2], [x3, y3]) => {
                x1.is_finite()
                    && y1.is_finite()
                    && x2.is_finite()
                    && y2.is_finite()
                    && x3.is_finite()
                    && y3.is_finite()
            }
            PathElement::ClosePath => true,
        };
        if !finite {
            errors.push(ValidationIssue {
                severity: ValidationSeverity::Error,
                code: "non_finite_float".to_string(),
                path: format!("{spath}.path"),
                message: "vector path contains NaN or Inf coordinate".to_string(),
            });
            break;
        }
    }
    if let Some(fill) = &shape.fill {
        validate_fill(project, fill, &format!("{spath}.fill"), errors);
    }
    if let Some(stroke) = &shape.stroke {
        validate_stroke(project, stroke, &format!("{spath}.stroke"), errors);
    }
}

fn validate_fill(
    project: &Project,
    fill: &FillStyle,
    fpath: &str,
    errors: &mut Vec<ValidationIssue>,
) {
    match fill {
        FillStyle::Solid(c) => validate_color_ref(project, *c, fpath, errors),
        FillStyle::LinearGradient {
            start, end, stops, ..
        } => {
            if !start[0].is_finite() || !start[1].is_finite() || !end[0].is_finite() || !end[1].is_finite() {
                errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "non_finite_float".to_string(),
                    path: fpath.to_string(),
                    message: "linear gradient coordinates contain NaN or Inf".to_string(),
                });
            }
            for (i, stop) in stops.iter().enumerate() {
                if !stop.offset.is_finite() {
                    errors.push(ValidationIssue {
                        severity: ValidationSeverity::Error,
                        code: "non_finite_float".to_string(),
                        path: format!("{fpath}.stops[{i}]"),
                        message: "gradient stop offset is NaN/Inf".to_string(),
                    });
                }
                validate_color_ref(project, stop.color, &format!("{fpath}.stops[{i}]"), errors);
            }
        }
        FillStyle::RadialGradient {
            center,
            radius,
            focal_point,
            stops,
            ..
        } => {
            let fp_ok = focal_point
                .map(|fp| fp[0].is_finite() && fp[1].is_finite())
                .unwrap_or(true);
            if !center[0].is_finite() || !center[1].is_finite() || !radius.is_finite() || !fp_ok {
                errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "non_finite_float".to_string(),
                    path: fpath.to_string(),
                    message: "radial gradient geometry contains NaN or Inf".to_string(),
                });
            }
            for (i, stop) in stops.iter().enumerate() {
                validate_color_ref(project, stop.color, &format!("{fpath}.stops[{i}]"), errors);
            }
        }
    }
}

fn validate_stroke(
    project: &Project,
    stroke: &StrokeStyle,
    spath: &str,
    errors: &mut Vec<ValidationIssue>,
) {
    if !stroke.width.is_finite() || !stroke.miter_limit.is_finite() {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "non_finite_float".to_string(),
            path: spath.to_string(),
            message: "stroke width or miter_limit is NaN/Inf".to_string(),
        });
    }
    validate_color_ref(project, stroke.color, &format!("{spath}.color"), errors);
}

fn validate_color_effect(
    project: &Project,
    ce: &ColorEffect,
    path: &str,
    errors: &mut Vec<ValidationIssue>,
) {
    if !ce.alpha.is_finite() || !ce.brightness.is_finite() || !ce.tint_amount.is_finite() {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "non_finite_float".to_string(),
            path: path.to_string(),
            message: "color_effect contains NaN/Inf".to_string(),
        });
    }
    if let Some(tc) = ce.tint_color {
        validate_color_ref(project, tc, &format!("{path}.tint_color"), errors);
    }
}

fn validate_color_ref(
    project: &Project,
    color_ref: ColorRef,
    path: &str,
    errors: &mut Vec<ValidationIssue>,
) {
    if let ColorRef::Swatch(id) = color_ref
        && !project.library.swatches.contains_key(&id)
    {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "dangling_swatch_id".to_string(),
            path: path.to_string(),
            message: format!("ColorRef references missing ColorSwatchId {id}"),
        });
    }
}

fn validate_transform(t: &Transform2D, path: &str, errors: &mut Vec<ValidationIssue>) {
    let vals = [
        t.x, t.y, t.pivot_x, t.pivot_y, t.scale_x, t.scale_y, t.skew_x, t.skew_y, t.rotation,
    ];
    if vals.iter().any(|v| !v.is_finite()) {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "non_finite_float".to_string(),
            path: path.to_string(),
            message: "Transform2D contains NaN or Inf".to_string(),
        });
    }
}

fn check_symbol_cycles(project: &Project, errors: &mut Vec<ValidationIssue>) {
    let mut adj: HashMap<SymbolId, Vec<SymbolId>> = HashMap::new();
    for (&sym_id, sym) in &project.library.symbols {
        let mut children = Vec::new();
        for layer in &sym.timeline.layers {
            for kf in layer.keyframes.values() {
                if let KeyframeContent::Vector(els) = &kf.content {
                    for el in els {
                        if let DisplayElement::SymbolInstance(inst) = el {
                            children.push(inst.symbol_id);
                        }
                    }
                }
            }
        }
        adj.insert(sym_id, children);
    }

    let mut reported_cycles: HashSet<SymbolId> = HashSet::new();
    for &start in project.library.symbols.keys() {
        let mut stack = vec![start];
        dfs_symbol(start, &adj, &mut stack, &mut reported_cycles, errors);
    }
}

fn dfs_symbol(
    node: SymbolId,
    adj: &HashMap<SymbolId, Vec<SymbolId>>,
    stack: &mut Vec<SymbolId>,
    reported: &mut HashSet<SymbolId>,
    errors: &mut Vec<ValidationIssue>,
) {
    if stack.len() > MAX_SYMBOL_NESTING_DEPTH {
        errors.push(ValidationIssue {
            severity: ValidationSeverity::Error,
            code: "symbol_max_depth".to_string(),
            path: format!("library.symbols.{node}"),
            message: format!("symbol nesting exceeds max depth {MAX_SYMBOL_NESTING_DEPTH}"),
        });
        return;
    }
    let Some(children) = adj.get(&node) else {
        return;
    };
    for &child in children {
        if stack.contains(&child) {
            if reported.insert(child) {
                errors.push(ValidationIssue {
                    severity: ValidationSeverity::Error,
                    code: "symbol_cycle".to_string(),
                    path: format!("library.symbols.{child}"),
                    message: format!("cyclic symbol reference involving SymbolId {child}"),
                });
            }
            continue;
        }
        stack.push(child);
        dfs_symbol(child, adj, stack, reported, errors);
        stack.pop();
    }
}
