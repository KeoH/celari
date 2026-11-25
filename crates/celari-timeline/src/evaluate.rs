use std::collections::HashMap;

use celari_model::elements::{
    ColorEffect, DisplayElement, FillStyle, StrokeStyle, SymbolInstance, SymbolPlayback,
    Transform2D, TweenConfig, VectorShape,
};
use celari_model::eval_types::{
    EvaluatedDrawable, EvaluatedLayer, EvaluatedScene, ResolvedFill, ResolvedGradientStop,
    ResolvedStroke,
};
use celari_model::ids::{ColorSwatchId, ElementId, SymbolId};
use celari_model::project::{BlendMode, CameraTrack, ColorSwatch, Project};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer, LayerKind, Timeline};

use crate::easing::cubic_bezier_ease;
use crate::error::TimelineError;
use crate::tween::{
    camera_keyframe_to_affine, compose_color_effect, interpolate_camera_keyframe,
    interpolate_color_effect, interpolate_transform, resolve_color_ref,
};

/// Maximum symbol recursion depth before aborting as a safety guard.
pub const MAX_SYMBOL_NESTING_DEPTH: usize = 64;

/// Evaluates a scene at `frame` deterministically and statelessly.
///
/// - Layers are returned in fixed Z-order (`layers[0]` = bottom, `layers[len - 1]` = top).
/// - Uses $O(\log K)$ keyframe lookup via [`Layer::keyframe_at`], honoring timeline gaps.
/// - Evaluates optional [`CameraTrack`] into [`EvaluatedScene::camera_transform`].
/// - Recursively evaluates nested symbols with cycle detection via an active `SymbolId` stack.
pub fn evaluate_scene(
    project: &Project,
    scene_idx: usize,
    frame: u32,
) -> Result<EvaluatedScene, TimelineError> {
    let scene = project
        .scenes
        .get(scene_idx)
        .ok_or(TimelineError::SceneOutOfBounds {
            index: scene_idx,
            count: project.scenes.len(),
        })?;

    let camera_transform = evaluate_camera_track(
        scene.camera.as_ref(),
        frame,
        project.settings.width,
        project.settings.height,
    );

    let mut symbol_stack = Vec::new();
    let mut evaluated_layers = Vec::with_capacity(scene.timeline.layers.len());

    // Fixed Z-order: iterate layers[0..len] bottom-to-top.
    for layer in &scene.timeline.layers {
        let drawables = evaluate_layer_drawables(project, layer, frame, &mut symbol_stack)?;
        evaluated_layers.push(EvaluatedLayer {
            layer_id: layer.id,
            name: layer.name.clone(),
            kind: layer.kind,
            visible: layer.visible,
            outline_mode: layer.outline_mode,
            outline_color: layer.outline_color,
            blend_mode: layer.blend_mode,
            opacity: layer.opacity,
            drawables,
        });
    }

    Ok(EvaluatedScene {
        scene_id: scene.id,
        frame,
        width: project.settings.width,
        height: project.settings.height,
        background_color: project.settings.background_color,
        camera_transform,
        layers: evaluated_layers,
    })
}

/// Evaluates a [`CameraTrack`] at `frame`, returning `kurbo::Affine::IDENTITY` when
/// absent, disabled, or outside active camera keyframe spans.
pub fn evaluate_camera_track(
    camera: Option<&CameraTrack>,
    frame: u32,
    stage_width: u32,
    stage_height: u32,
) -> kurbo::Affine {
    let Some(track) = camera else {
        return kurbo::Affine::IDENTITY;
    };
    if !track.enabled || track.keyframes.is_empty() {
        return kurbo::Affine::IDENTITY;
    }

    let Some((&k0, kf0)) = track.keyframes.range(..=frame).next_back() else {
        return kurbo::Affine::IDENTITY;
    };

    if frame >= k0.saturating_add(kf0.duration) {
        return kurbo::Affine::IDENTITY;
    }

    let evaluated = if let Some(ref tween) = kf0.tween
        && let Some((&k1, kf1)) = track.keyframes.range((k0.saturating_add(1))..).next()
        && k1 > k0
    {
        let u = (frame - k0) as f64 / (k1 - k0) as f64;
        let w = cubic_bezier_ease(tween.p1, tween.p2, u);
        interpolate_camera_keyframe(kf0, kf1, w, tween.extra_rotations)
    } else {
        kf0.clone()
    };

    camera_keyframe_to_affine(&evaluated, stage_width, stage_height)
}

fn evaluate_layer_drawables(
    project: &Project,
    layer: &Layer,
    frame: u32,
    symbol_stack: &mut Vec<SymbolId>,
) -> Result<Vec<EvaluatedDrawable>, TimelineError> {
    // Structural Folder and Audio layers carry no visual geometry.
    if matches!(layer.kind, LayerKind::Folder | LayerKind::Audio) {
        return Ok(Vec::new());
    }

    let Some((k0, kf0)) = layer.keyframe_at(frame) else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    let ctx = EvalContext {
        parent_transform: kurbo::Affine::IDENTITY,
        parent_color_effect: ColorEffect::default(),
        parent_blend_mode: BlendMode::Normal,
    };

    evaluate_keyframe_content(
        project,
        layer,
        k0,
        kf0,
        frame,
        &ctx,
        symbol_stack,
        &mut out,
    )?;

    Ok(out)
}

#[derive(Clone, Copy)]
struct EvalContext {
    parent_transform: kurbo::Affine,
    parent_color_effect: ColorEffect,
    parent_blend_mode: BlendMode,
}

#[allow(clippy::too_many_arguments)]
fn evaluate_keyframe_content(
    project: &Project,
    layer: &Layer,
    k0: u32,
    kf0: &Keyframe,
    frame: u32,
    ctx: &EvalContext,
    symbol_stack: &mut Vec<SymbolId>,
    out: &mut Vec<EvaluatedDrawable>,
) -> Result<(), TimelineError> {
    let KeyframeContent::Vector(elements0) = &kf0.content else {
        return Ok(());
    };

    let tween_target = kf0.tween.as_ref().and_then(|tween| {
        let (&k1, kf1) = layer.keyframes.range((k0.saturating_add(1))..).next()?;
        if k1 <= k0 {
            return None;
        }
        let KeyframeContent::Vector(elements1) = &kf1.content else {
            return None;
        };
        let u = (frame - k0) as f64 / (k1 - k0) as f64;
        let w = cubic_bezier_ease(tween.p1, tween.p2, u);
        Some((elements1.as_slice(), tween, w))
    });

    for el0 in elements0 {
        if let Some((elements1, tween, w)) = tween_target
            && let Some(el1) = find_tween_target(el0, elements0, elements1)
        {
            evaluate_tweened_element(
                project,
                el0,
                el1,
                w,
                tween,
                k0,
                frame,
                ctx,
                symbol_stack,
                out,
            )?;
        } else {
            evaluate_static_element(project, el0, k0, frame, ctx, symbol_stack, out)?;
        }
    }

    Ok(())
}

fn find_tween_target<'a>(
    el0: &DisplayElement,
    elements0: &[DisplayElement],
    elements1: &'a [DisplayElement],
) -> Option<&'a DisplayElement> {
    let id0 = el0.id();
    if let Some(exact) = elements1
        .iter()
        .find(|el1| el1.id() == id0 && same_element_variant(el0, el1))
    {
        return Some(exact);
    }

    // Fallback: single-object classic tween convention when ElementIds differ.
    if elements0.len() == 1 && elements1.len() == 1 {
        let el1 = &elements1[0];
        if same_element_variant(el0, el1) {
            return Some(el1);
        }
    }

    None
}

fn same_element_variant(a: &DisplayElement, b: &DisplayElement) -> bool {
    match (a, b) {
        (DisplayElement::VectorObject(_), DisplayElement::VectorObject(_)) => true,
        (DisplayElement::PlanarCanvas(_), DisplayElement::PlanarCanvas(_)) => true,
        (DisplayElement::SymbolInstance(sa), DisplayElement::SymbolInstance(sb)) => {
            sa.symbol_id == sb.symbol_id
        }
        (DisplayElement::BitmapInstance(ba), DisplayElement::BitmapInstance(bb)) => {
            ba.asset_id == bb.asset_id
        }
        (DisplayElement::Text(_), DisplayElement::Text(_)) => true,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_tweened_element(
    project: &Project,
    el0: &DisplayElement,
    el1: &DisplayElement,
    w: f64,
    tween: &TweenConfig,
    k0: u32,
    frame: u32,
    ctx: &EvalContext,
    symbol_stack: &mut Vec<SymbolId>,
    out: &mut Vec<EvaluatedDrawable>,
) -> Result<(), TimelineError> {
    match (el0, el1) {
        (DisplayElement::VectorObject(g0), DisplayElement::VectorObject(g1)) => {
            let xform = interpolate_transform(&g0.transform, &g1.transform, w, tween.extra_rotations);
            emit_vector_group(
                &g0.shapes,
                &xform,
                &project.library.swatches,
                ctx,
                out,
            );
        }
        (DisplayElement::SymbolInstance(s0), DisplayElement::SymbolInstance(s1)) => {
            let xform = interpolate_transform(&s0.transform, &s1.transform, w, tween.extra_rotations);
            let color_effect = interpolate_color_effect(
                &s0.color_effect,
                &s1.color_effect,
                w,
                &project.library.swatches,
            );
            evaluate_symbol_instance(
                project,
                s0,
                &xform,
                &color_effect,
                k0,
                frame,
                ctx,
                symbol_stack,
                out,
            )?;
        }
        (DisplayElement::BitmapInstance(b0), DisplayElement::BitmapInstance(b1)) => {
            let xform = interpolate_transform(&b0.transform, &b1.transform, w, tween.extra_rotations);
            let local_effect = interpolate_color_effect(
                &b0.color_effect,
                &b1.color_effect,
                w,
                &project.library.swatches,
            );
            let combined_effect =
                compose_color_effect(&ctx.parent_color_effect, &local_effect, &project.library.swatches);
            let blend_mode = combine_blend_mode(ctx.parent_blend_mode, b0.blend_mode);
            out.push(EvaluatedDrawable::Bitmap {
                element_id: Some(b0.id),
                asset_id: b0.asset_id,
                transform: ctx.parent_transform * xform.to_affine(),
                color_effect: combined_effect,
                blend_mode,
            });
        }
        _ => {
            evaluate_static_element(project, el0, k0, frame, ctx, symbol_stack, out)?;
        }
    }
    Ok(())
}

fn evaluate_static_element(
    project: &Project,
    el: &DisplayElement,
    k0: u32,
    frame: u32,
    ctx: &EvalContext,
    symbol_stack: &mut Vec<SymbolId>,
    out: &mut Vec<EvaluatedDrawable>,
) -> Result<(), TimelineError> {
    match el {
        DisplayElement::VectorObject(group) => {
            emit_vector_group(
                &group.shapes,
                &group.transform,
                &project.library.swatches,
                ctx,
                out,
            );
        }
        DisplayElement::PlanarCanvas(planar) => {
            // Faces render underneath edges in painter's order.
            for shape in planar.faces.iter().chain(planar.edges.iter()) {
                out.push(build_vector_drawable(
                    Some(shape.id),
                    shape,
                    ctx.parent_transform,
                    &project.library.swatches,
                    ctx.parent_color_effect,
                    ctx.parent_blend_mode,
                ));
            }
        }
        DisplayElement::SymbolInstance(inst) => {
            evaluate_symbol_instance(
                project,
                inst,
                &inst.transform,
                &inst.color_effect,
                k0,
                frame,
                ctx,
                symbol_stack,
                out,
            )?;
        }
        DisplayElement::BitmapInstance(bmp) => {
            let combined_effect = compose_color_effect(
                &ctx.parent_color_effect,
                &bmp.color_effect,
                &project.library.swatches,
            );
            let blend_mode = combine_blend_mode(ctx.parent_blend_mode, bmp.blend_mode);
            out.push(EvaluatedDrawable::Bitmap {
                element_id: Some(bmp.id),
                asset_id: bmp.asset_id,
                transform: ctx.parent_transform * bmp.transform.to_affine(),
                color_effect: combined_effect,
                blend_mode,
            });
        }
        DisplayElement::Text(text_el) => {
            tracing::debug!(
                element_id = %text_el.id,
                "DisplayElement::Text skipped during vector evaluation (requires Break Apart or text shaper)"
            );
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn evaluate_symbol_instance(
    project: &Project,
    inst: &SymbolInstance,
    instance_transform: &Transform2D,
    instance_color_effect: &ColorEffect,
    keyframe_start: u32,
    parent_frame: u32,
    ctx: &EvalContext,
    symbol_stack: &mut Vec<SymbolId>,
    out: &mut Vec<EvaluatedDrawable>,
) -> Result<(), TimelineError> {
    if symbol_stack.contains(&inst.symbol_id) {
        return Err(TimelineError::SymbolCycle {
            symbol_id: inst.symbol_id,
            chain: symbol_stack.clone(),
        });
    }
    if symbol_stack.len() >= MAX_SYMBOL_NESTING_DEPTH {
        return Err(TimelineError::MaxNestingDepth {
            max_depth: MAX_SYMBOL_NESTING_DEPTH,
        });
    }

    let Some(symbol) = project.library.symbols.get(&inst.symbol_id) else {
        tracing::warn!(symbol_id = %inst.symbol_id, "missing symbol in library; skipping instance");
        return Ok(());
    };

    let Some(sym_frame) = resolve_symbol_frame(
        &symbol.timeline,
        inst.playback,
        inst.first_frame,
        parent_frame.saturating_sub(keyframe_start),
    ) else {
        return Ok(());
    };

    let pivot_offset = kurbo::Affine::translate((-symbol.pivot[0], -symbol.pivot[1]));
    let child_transform = ctx.parent_transform * instance_transform.to_affine() * pivot_offset;
    let instance_effect = compose_color_effect(
        &ctx.parent_color_effect,
        instance_color_effect,
        &project.library.swatches,
    );
    let instance_blend = combine_blend_mode(ctx.parent_blend_mode, inst.blend_mode);

    symbol_stack.push(inst.symbol_id);
    let result = (|| -> Result<(), TimelineError> {
        for sym_layer in &symbol.timeline.layers {
            if !sym_layer.visible
                || matches!(
                    sym_layer.kind,
                    LayerKind::Folder | LayerKind::Audio | LayerKind::Guide | LayerKind::Mask
                )
            {
                continue;
            }
            let Some((sym_k0, sym_kf0)) = sym_layer.keyframe_at(sym_frame) else {
                continue;
            };
            let mut layer_effect = instance_effect;
            layer_effect.alpha = (layer_effect.alpha * sym_layer.opacity).clamp(0.0, 1.0);
            let layer_ctx = EvalContext {
                parent_transform: child_transform,
                parent_color_effect: layer_effect,
                parent_blend_mode: combine_blend_mode(instance_blend, sym_layer.blend_mode),
            };
            evaluate_keyframe_content(
                project,
                sym_layer,
                sym_k0,
                sym_kf0,
                sym_frame,
                &layer_ctx,
                symbol_stack,
                out,
            )?;
        }
        Ok(())
    })();
    symbol_stack.pop();

    result
}

/// Computes the internal frame index of a symbol given its [`SymbolPlayback`] mode,
/// `first_frame` offset, and `elapsed` parent frames since the instance keyframe began.
pub fn resolve_symbol_frame(
    timeline: &Timeline,
    playback: SymbolPlayback,
    first_frame: u32,
    elapsed: u32,
) -> Option<u32> {
    let total = timeline.total_frames();
    if total == 0 {
        return None;
    }

    let frame = match playback {
        SymbolPlayback::SingleFrame { frame } => frame,
        SymbolPlayback::Loop => {
            ((first_frame as u64 + elapsed as u64) % (total as u64)) as u32
        }
        SymbolPlayback::PlayOnce => {
            (first_frame as u64 + elapsed as u64).min((total - 1) as u64) as u32
        }
    };
    Some(frame)
}

fn emit_vector_group(
    shapes: &[VectorShape],
    group_transform: &Transform2D,
    swatches: &HashMap<ColorSwatchId, ColorSwatch>,
    ctx: &EvalContext,
    out: &mut Vec<EvaluatedDrawable>,
) {
    let world_transform = ctx.parent_transform * group_transform.to_affine();
    for shape in shapes {
        out.push(build_vector_drawable(
            Some(shape.id),
            shape,
            world_transform,
            swatches,
            ctx.parent_color_effect,
            ctx.parent_blend_mode,
        ));
    }
}

fn build_vector_drawable(
    element_id: Option<ElementId>,
    shape: &VectorShape,
    transform: kurbo::Affine,
    swatches: &HashMap<ColorSwatchId, ColorSwatch>,
    color_effect: ColorEffect,
    blend_mode: BlendMode,
) -> EvaluatedDrawable {
    EvaluatedDrawable::Vector {
        element_id,
        path: shape.path.to_kurbo(),
        transform,
        fill: shape.fill.as_ref().map(|f| resolve_fill(f, swatches)),
        fill_rule: shape.fill_rule,
        stroke: shape.stroke.as_ref().map(|s| resolve_stroke(s, swatches)),
        color_effect,
        blend_mode,
    }
}

fn resolve_fill(
    fill: &FillStyle,
    swatches: &HashMap<ColorSwatchId, ColorSwatch>,
) -> ResolvedFill {
    match fill {
        FillStyle::Solid(color_ref) => ResolvedFill::Solid(resolve_color_ref(*color_ref, swatches)),
        FillStyle::LinearGradient {
            start,
            end,
            stops,
            extend,
        } => ResolvedFill::LinearGradient {
            start: *start,
            end: *end,
            stops: stops
                .iter()
                .map(|s| ResolvedGradientStop {
                    offset: s.offset,
                    color: resolve_color_ref(s.color, swatches),
                })
                .collect(),
            extend: *extend,
        },
        FillStyle::RadialGradient {
            center,
            radius,
            focal_point,
            stops,
            extend,
        } => ResolvedFill::RadialGradient {
            center: *center,
            radius: *radius,
            focal_point: *focal_point,
            stops: stops
                .iter()
                .map(|s| ResolvedGradientStop {
                    offset: s.offset,
                    color: resolve_color_ref(s.color, swatches),
                })
                .collect(),
            extend: *extend,
        },
    }
}

fn resolve_stroke(
    stroke: &StrokeStyle,
    swatches: &HashMap<ColorSwatchId, ColorSwatch>,
) -> ResolvedStroke {
    ResolvedStroke {
        color: resolve_color_ref(stroke.color, swatches),
        width: stroke.width,
        cap: stroke.cap,
        join: stroke.join,
        miter_limit: stroke.miter_limit,
    }
}

#[inline]
fn combine_blend_mode(parent: BlendMode, child: BlendMode) -> BlendMode {
    if child != BlendMode::Normal {
        child
    } else {
        parent
    }
}
