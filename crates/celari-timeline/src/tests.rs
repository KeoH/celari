use std::collections::BTreeMap;
use std::f64::consts::PI;

use celari_model::elements::{
    AudioClipPlacement, AudioKeyframeContent, AudioSyncMode, BitmapInstance, ColorEffect,
    DisplayElement, FillRule, FillStyle, GradientExtend, GradientStop, PathElement,
    SerializableBezPath, StrokeCap, StrokeJoin, StrokeStyle, Symbol, SymbolInstance, SymbolKind,
    SymbolPlayback, Transform2D, TweenConfig, VectorGroup, VectorShape,
};
use celari_model::eval_types::{EvaluatedDrawable, OnionSkinConfig, ResolvedFill};
use celari_model::ids::{
    AudioAssetId, BitmapAssetId, ClipId, ColorSwatchId, ElementId, SymbolId,
};
use celari_model::project::{
    BlendMode, CameraKeyframe, CameraTrack, ColorRef, ColorRgba8, ColorSwatch, FrameRate, Project,
};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer, LayerKind};

use crate::{
    CubicBezierEasing, TimelineError, collect_audio_placements, collect_audio_placements_at_frame,
    compose_color_effect, cubic_bezier_ease, evaluate_onion_skin, evaluate_scene,
    interpolate_color_effect, interpolate_transform, scene_total_audio_samples,
};

fn rect_shape(id: ElementId, fill: FillStyle) -> VectorShape {
    VectorShape {
        id,
        path: SerializableBezPath::new(vec![
            PathElement::MoveTo([0.0, 0.0]),
            PathElement::LineTo([10.0, 0.0]),
            PathElement::LineTo([10.0, 10.0]),
            PathElement::LineTo([0.0, 10.0]),
            PathElement::ClosePath,
        ]),
        fill: Some(fill),
        stroke: Some(StrokeStyle {
            color: ColorRef::Literal(ColorRgba8::BLACK),
            width: 2.0,
            cap: StrokeCap::Round,
            join: StrokeJoin::Round,
            miter_limit: 4.0,
        }),
        fill_rule: FillRule::NonZero,
    }
}

fn eval_cubic_1d(p1: f64, p2: f64, t: f64) -> f64 {
    let omt = 1.0 - t;
    3.0 * omt * omt * t * p1 + 3.0 * omt * t * t * p2 + t * t * t
}

#[test]
fn easing_linear_and_endpoints() {
    for &u in &[0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
        let val = CubicBezierEasing::LINEAR.evaluate(u);
        assert!((val - u).abs() < 1e-12, "linear({u}) = {val}");
    }
    assert_eq!(cubic_bezier_ease([0.42, 0.0], [0.58, 1.0], -0.5), 0.0);
    assert_eq!(cubic_bezier_ease([0.42, 0.0], [0.58, 1.0], 1.5), 1.0);
    assert_eq!(cubic_bezier_ease([0.42, 0.0], [0.58, 1.0], f64::NAN), 0.0);
}

#[test]
fn easing_presets_and_numerical_accuracy() {
    let cases = [
        CubicBezierEasing::EASE_IN,
        CubicBezierEasing::EASE_OUT,
        CubicBezierEasing::EASE_IN_OUT,
        // Zero initial/final dx requiring bisection fallback.
        CubicBezierEasing::new([0.0, 0.0], [0.0, 1.0]),
        CubicBezierEasing::new([1.0, 0.0], [1.0, 1.0]),
        // Spring / overshoot curve (y1 > 1.0).
        CubicBezierEasing::new([0.34, 1.56], [0.64, 1.0]),
    ];

    for curve in cases {
        for step in 1..20 {
            let u = step as f64 / 20.0;
            let y = curve.evaluate(u);

            // Independently binary-search t such that B_x(t) == u and check B_y(t) == y.
            let mut lo = 0.0_f64;
            let mut hi = 1.0_f64;
            for _ in 0..64 {
                let mid = 0.5 * (lo + hi);
                if eval_cubic_1d(curve.p1[0], curve.p2[0], mid) < u {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let expected_y = eval_cubic_1d(curve.p1[1], curve.p2[1], 0.5 * (lo + hi));
            assert!(
                (y - expected_y).abs() < 1e-7,
                "curve {:?} at u={u}: got {y}, expected {expected_y}",
                curve
            );
        }
    }

    // Ease-in-out symmetry at midpoint.
    assert!((CubicBezierEasing::EASE_IN_OUT.evaluate(0.5) - 0.5).abs() < 1e-9);
    // Ease-in starts slower than linear.
    assert!(CubicBezierEasing::EASE_IN.evaluate(0.25) < 0.25);
    // Ease-out starts faster than linear.
    assert!(CubicBezierEasing::EASE_OUT.evaluate(0.25) > 0.25);
    // Overshoot curve exceeds 1.0 before settling at 1.0.
    let overshoot = CubicBezierEasing::new([0.34, 1.56], [0.64, 1.0]).evaluate(0.6);
    assert!(overshoot > 1.0, "expected overshoot > 1.0, got {overshoot}");
}

#[test]
fn transform_180_deg_and_multiturn_rotation_no_scale_collapse() {
    let from = Transform2D {
        x: 10.0,
        y: 20.0,
        pivot_x: 5.0,
        pivot_y: 5.0,
        scale_x: 1.0,
        scale_y: 1.0,
        skew_x: 0.0,
        skew_y: 0.0,
        rotation: 0.0,
    };
    let to = Transform2D {
        x: 110.0,
        y: 220.0,
        pivot_x: 5.0,
        pivot_y: 5.0,
        scale_x: 1.0,
        scale_y: 1.0,
        skew_x: 0.0,
        skew_y: 0.0,
        rotation: PI,
    };

    // 180-degree rotation at midpoint t=0.5 must keep scale = (1, 1) and rotation = PI/2.
    let mid = interpolate_transform(&from, &to, 0.5, 0);
    assert!((mid.x - 60.0).abs() < 1e-9);
    assert!((mid.y - 120.0).abs() < 1e-9);
    assert!((mid.scale_x - 1.0).abs() < 1e-9);
    assert!((mid.scale_y - 1.0).abs() < 1e-9);
    assert!((mid.rotation - PI * 0.5).abs() < 1e-9);
    assert!((mid.to_affine().determinant() - 1.0).abs() < 1e-9);

    // Multi-turn clockwise (+2 extra rotations => PI + 2 * TAU = 5*PI).
    let cw_mid = interpolate_transform(&from, &to, 0.5, 2);
    assert!((cw_mid.rotation - 2.5 * PI).abs() < 1e-9);
    assert!((cw_mid.scale_x - 1.0).abs() < 1e-9);
    assert!((cw_mid.to_affine().determinant() - 1.0).abs() < 1e-9);

    // Multi-turn counterclockwise (-1 extra rotation => PI - TAU = -PI).
    let ccw_end = interpolate_transform(&from, &to, 1.0, -1);
    assert!((ccw_end.rotation - (-PI)).abs() < 1e-9);
    let ccw_mid = interpolate_transform(&from, &to, 0.5, -1);
    assert!((ccw_mid.rotation - (-PI * 0.5)).abs() < 1e-9);
}

#[test]
fn color_effect_interpolation_and_composition() {
    let mut project = Project::new_default();
    let swatch_id = ColorSwatchId::new();
    project.library.swatches.insert(
        swatch_id,
        ColorSwatch {
            id: swatch_id,
            name: "Red".to_string(),
            color: ColorRgba8::new(200, 0, 0, 255),
            source_link: None,
        },
    );

    let a = ColorEffect {
        alpha: 1.0,
        brightness: 0.0,
        tint_color: None,
        tint_amount: 0.0,
    };
    let b = ColorEffect {
        alpha: 0.2,
        brightness: 0.5,
        tint_color: Some(ColorRef::Swatch(swatch_id)),
        tint_amount: 0.8,
    };

    let mid = interpolate_color_effect(&a, &b, 0.5, &project.library.swatches);
    assert!((mid.alpha - 0.6).abs() < 1e-5);
    assert!((mid.brightness - 0.25).abs() < 1e-5);
    assert_eq!(mid.tint_color, Some(ColorRef::Swatch(swatch_id)));
    assert!((mid.tint_amount - 0.4).abs() < 1e-5);

    let parent = ColorEffect {
        alpha: 0.5,
        brightness: 0.1,
        tint_color: Some(ColorRef::Literal(ColorRgba8::new(0, 0, 200, 255))),
        tint_amount: 0.5,
    };
    let composed = compose_color_effect(&parent, &b, &project.library.swatches);
    assert!((composed.alpha - 0.1).abs() < 1e-5);
    assert!((composed.brightness - 0.6).abs() < 1e-5);
    // 1 - (1 - 0.5)*(1 - 0.8) = 0.9
    assert!((composed.tint_amount - 0.9).abs() < 1e-5);
}

#[test]
fn timeline_gaps_z_order_and_swatch_resolution() {
    let mut project = Project::new_default();
    let swatch_id = ColorSwatchId::new();
    let missing_swatch_id = ColorSwatchId::new();
    project.library.swatches.insert(
        swatch_id,
        ColorSwatch {
            id: swatch_id,
            name: "Sky".to_string(),
            color: ColorRgba8::new(100, 150, 250, 255),
            source_link: None,
        },
    );

    // Bottom layer (index 0): frame 0..3 with swatch fill, gap at 3..5, keyframe at 5..7.
    let bottom_id = ElementId::new();
    let mut bottom = Layer::new_empty("Bottom", LayerKind::Normal);
    bottom.keyframes.insert(
        0,
        Keyframe {
            duration: 3,
            content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
                id: ElementId::new(),
                shapes: vec![rect_shape(
                    bottom_id,
                    FillStyle::LinearGradient {
                        start: [0.0, 0.0],
                        end: [10.0, 0.0],
                        stops: vec![
                            GradientStop {
                                offset: 0.0,
                                color: ColorRef::Swatch(swatch_id),
                            },
                            GradientStop {
                                offset: 1.0,
                                color: ColorRef::Swatch(missing_swatch_id),
                            },
                        ],
                        extend: GradientExtend::Pad,
                    },
                )],
                transform: Transform2D::IDENTITY,
            })]),
            tween: None,
            label: None,
        },
    );
    bottom.keyframes.insert(
        5,
        Keyframe {
            duration: 2,
            content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
                id: ElementId::new(),
                shapes: vec![rect_shape(
                    bottom_id,
                    FillStyle::Solid(ColorRef::Swatch(swatch_id)),
                )],
                transform: Transform2D::IDENTITY,
            })]),
            tween: None,
            label: None,
        },
    );

    // Top layer (index 1): frame 0..6.
    let top_id = ElementId::new();
    let mut top = Layer::new_empty("Top", LayerKind::Normal);
    top.keyframes.insert(
        0,
        Keyframe {
            duration: 6,
            content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
                id: ElementId::new(),
                shapes: vec![rect_shape(
                    top_id,
                    FillStyle::Solid(ColorRef::Literal(ColorRgba8::WHITE)),
                )],
                transform: Transform2D::IDENTITY,
            })]),
            tween: None,
            label: None,
        },
    );

    project.scenes[0].timeline.layers = vec![bottom, top];

    // Frame 2: inside bottom keyframe 0..3; verify Z-order 0=Bottom, 1=Top and swatch resolution.
    let eval2 = evaluate_scene(&project, 0, 2).unwrap();
    assert_eq!(eval2.layers.len(), 2);
    assert_eq!(eval2.layers[0].name, "Bottom");
    assert_eq!(eval2.layers[1].name, "Top");
    assert_eq!(eval2.layers[0].drawables.len(), 1);
    assert_eq!(eval2.layers[1].drawables.len(), 1);

    match &eval2.layers[0].drawables[0] {
        EvaluatedDrawable::Vector { fill, .. } => match fill.as_ref().unwrap() {
            ResolvedFill::LinearGradient { stops, .. } => {
                assert_eq!(stops[0].color, ColorRgba8::new(100, 150, 250, 255));
                // Missing swatch falls back safely to BLACK.
                assert_eq!(stops[1].color, ColorRgba8::BLACK);
            }
            other => panic!("unexpected fill {other:?}"),
        },
        other => panic!("unexpected drawable {other:?}"),
    }

    // Frame 3 and 4: inside gap [0+3, 5) => Bottom layer has 0 drawables.
    let eval3 = evaluate_scene(&project, 0, 3).unwrap();
    assert!(eval3.layers[0].drawables.is_empty());
    assert_eq!(eval3.layers[1].drawables.len(), 1);

    let eval4 = evaluate_scene(&project, 0, 4).unwrap();
    assert!(eval4.layers[0].drawables.is_empty());

    // Frame 5: Bottom layer active again.
    let eval5 = evaluate_scene(&project, 0, 5).unwrap();
    assert_eq!(eval5.layers[0].drawables.len(), 1);

    // Out-of-bounds scene index returns SceneOutOfBounds.
    assert!(matches!(
        evaluate_scene(&project, 99, 0),
        Err(TimelineError::SceneOutOfBounds { index: 99, count: 1 })
    ));
}

#[test]
fn classic_tween_scene_evaluation_with_easing() {
    let mut project = Project::new_default();
    let elem_id = ElementId::new();
    let shape = rect_shape(elem_id, FillStyle::Solid(ColorRef::Literal(ColorRgba8::BLACK)));

    let mut layer = Layer::new_empty("TweenLayer", LayerKind::Normal);
    layer.keyframes.insert(
        0,
        Keyframe {
            duration: 10,
            content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
                id: elem_id,
                shapes: vec![shape.clone()],
                transform: Transform2D {
                    x: 0.0,
                    rotation: 0.0,
                    ..Transform2D::IDENTITY
                },
            })]),
            tween: Some(TweenConfig {
                extra_rotations: 1,
                ..TweenConfig::linear()
            }),
            label: None,
        },
    );
    layer.keyframes.insert(
        10,
        Keyframe {
            duration: 1,
            content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
                id: elem_id,
                shapes: vec![shape],
                transform: Transform2D {
                    x: 100.0,
                    rotation: PI,
                    ..Transform2D::IDENTITY
                },
            })]),
            tween: None,
            label: None,
        },
    );
    project.scenes[0].timeline.layers = vec![layer];

    let eval5 = evaluate_scene(&project, 0, 5).unwrap();
    match &eval5.layers[0].drawables[0] {
        EvaluatedDrawable::Vector { transform, .. } => {
            // x=50.0, rotation = 0.5 * (PI + TAU) = 1.5 * PI
            let coeffs = transform.as_coeffs();
            assert!((coeffs[4] - 50.0).abs() < 1e-9);
            assert!((transform.determinant() - 1.0).abs() < 1e-9);
        }
        other => panic!("expected vector drawable, got {other:?}"),
    }
}

#[test]
fn symbol_playback_modes_nesting_and_diamond_reuse() {
    let mut project = Project::new_default();

    // Leaf symbol with 3 distinct keyframes at frames 0, 1, 2 (shifting x = 0, 10, 20).
    let leaf_id = SymbolId::new();
    let mut leaf_layer = Layer::new_empty("Leaf", LayerKind::Normal);
    for f in 0..3_u32 {
        let shape_id = ElementId::new();
        leaf_layer.keyframes.insert(
            f,
            Keyframe {
                duration: 1,
                content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
                    id: ElementId::new(),
                    shapes: vec![rect_shape(
                        shape_id,
                        FillStyle::Solid(ColorRef::Literal(ColorRgba8::BLACK)),
                    )],
                    transform: Transform2D {
                        x: f as f64 * 10.0,
                        ..Transform2D::IDENTITY
                    },
                })]),
                tween: None,
                label: None,
            },
        );
    }
    project.library.symbols.insert(
        leaf_id,
        Symbol {
            id: leaf_id,
            name: "Leaf".to_string(),
            kind: SymbolKind::Graphic,
            timeline: celari_model::timeline::Timeline {
                layers: vec![leaf_layer],
            },
            pivot: [2.0, 0.0],
            folder_id: None,
            source_link: None,
        },
    );

    // Parent symbol instantiates `leaf_id` twice (diamond DAG test) at offset x = 100 and x = 200.
    let parent_id = SymbolId::new();
    let mut parent_layer = Layer::new_empty("Parent", LayerKind::Normal);
    parent_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 10,
            content: KeyframeContent::Vector(vec![
                DisplayElement::SymbolInstance(SymbolInstance {
                    id: ElementId::new(),
                    symbol_id: leaf_id,
                    transform: Transform2D {
                        x: 100.0,
                        ..Transform2D::IDENTITY
                    },
                    color_effect: ColorEffect {
                        alpha: 0.5,
                        ..ColorEffect::default()
                    },
                    playback: SymbolPlayback::Loop,
                    first_frame: 1,
                    blend_mode: BlendMode::Normal,
                }),
                DisplayElement::SymbolInstance(SymbolInstance {
                    id: ElementId::new(),
                    symbol_id: leaf_id,
                    transform: Transform2D {
                        x: 200.0,
                        ..Transform2D::IDENTITY
                    },
                    color_effect: ColorEffect::default(),
                    playback: SymbolPlayback::PlayOnce,
                    first_frame: 0,
                    blend_mode: BlendMode::Normal,
                }),
            ]),
            tween: None,
            label: None,
        },
    );
    project.library.symbols.insert(
        parent_id,
        Symbol {
            id: parent_id,
            name: "Parent".to_string(),
            kind: SymbolKind::Graphic,
            timeline: celari_model::timeline::Timeline {
                layers: vec![parent_layer],
            },
            pivot: [0.0, 0.0],
            folder_id: None,
            source_link: None,
        },
    );

    // Scene layer places Parent symbol in Loop and a direct Leaf symbol in SingleFrame { frame: 2 }.
    let mut scene_layer = Layer::new_empty("Main", LayerKind::Normal);
    scene_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 10,
            content: KeyframeContent::Vector(vec![
                DisplayElement::SymbolInstance(SymbolInstance {
                    id: ElementId::new(),
                    symbol_id: parent_id,
                    transform: Transform2D {
                        x: 5.0,
                        ..Transform2D::IDENTITY
                    },
                    color_effect: ColorEffect {
                        alpha: 0.8,
                        ..ColorEffect::default()
                    },
                    playback: SymbolPlayback::Loop,
                    first_frame: 0,
                    blend_mode: BlendMode::Multiply,
                }),
                DisplayElement::SymbolInstance(SymbolInstance {
                    id: ElementId::new(),
                    symbol_id: leaf_id,
                    transform: Transform2D::IDENTITY,
                    color_effect: ColorEffect::default(),
                    playback: SymbolPlayback::SingleFrame { frame: 2 },
                    first_frame: 0,
                    blend_mode: BlendMode::Normal,
                }),
            ]),
            tween: None,
            label: None,
        },
    );
    project.scenes[0].timeline.layers = vec![scene_layer];

    // Evaluate at frame 4 (elapsed = 4):
    // - Loop(first=1, total=3, elapsed=4) => (1 + 4) % 3 = 2 => leaf x = 20, pivot -2 => 5 + 100 - 2 + 20 = 123
    // - PlayOnce(first=0, total=3, elapsed=4) => min(4, 2) = 2 => leaf x = 20, pivot -2 => 5 + 200 - 2 + 20 = 223
    // - SingleFrame{frame: 2} => leaf x = 20, pivot -2 => -2 + 20 = 18
    let eval4 = evaluate_scene(&project, 0, 4).unwrap();
    let drawables = &eval4.layers[0].drawables;
    assert_eq!(drawables.len(), 3);

    let x_of = |d: &EvaluatedDrawable| match d {
        EvaluatedDrawable::Vector { transform, .. } => transform.as_coeffs()[4],
        _ => panic!("expected vector"),
    };
    assert!((x_of(&drawables[0]) - 123.0).abs() < 1e-9);
    assert!((x_of(&drawables[1]) - 223.0).abs() < 1e-9);
    assert!((x_of(&drawables[2]) - 18.0).abs() < 1e-9);

    // Check nested ColorEffect alpha composition (0.8 * 0.5 = 0.4) and BlendMode inheritance.
    match &drawables[0] {
        EvaluatedDrawable::Vector {
            color_effect,
            blend_mode,
            ..
        } => {
            assert!((color_effect.alpha - 0.4).abs() < 1e-5);
            assert_eq!(*blend_mode, BlendMode::Multiply);
        }
        _ => unreachable!(),
    }
}

#[test]
fn symbol_cycle_detection_returns_error_without_overflow() {
    let mut project = Project::new_default();
    let sym_a = SymbolId::new();
    let sym_b = SymbolId::new();

    let make_ref_layer = |target: SymbolId| {
        let mut l = Layer::new_empty("Ref", LayerKind::Normal);
        l.keyframes.insert(
            0,
            Keyframe {
                duration: 5,
                content: KeyframeContent::Vector(vec![DisplayElement::SymbolInstance(
                    SymbolInstance {
                        id: ElementId::new(),
                        symbol_id: target,
                        transform: Transform2D::IDENTITY,
                        color_effect: ColorEffect::default(),
                        playback: SymbolPlayback::Loop,
                        first_frame: 0,
                        blend_mode: BlendMode::Normal,
                    },
                )]),
                tween: None,
                label: None,
            },
        );
        l
    };

    project.library.symbols.insert(
        sym_a,
        Symbol {
            id: sym_a,
            name: "A".to_string(),
            kind: SymbolKind::Graphic,
            timeline: celari_model::timeline::Timeline {
                layers: vec![make_ref_layer(sym_b)],
            },
            pivot: [0.0, 0.0],
            folder_id: None,
            source_link: None,
        },
    );
    project.library.symbols.insert(
        sym_b,
        Symbol {
            id: sym_b,
            name: "B".to_string(),
            kind: SymbolKind::Graphic,
            timeline: celari_model::timeline::Timeline {
                layers: vec![make_ref_layer(sym_a)],
            },
            pivot: [0.0, 0.0],
            folder_id: None,
            source_link: None,
        },
    );

    project.scenes[0].timeline.layers = vec![make_ref_layer(sym_a)];

    let err = evaluate_scene(&project, 0, 0).unwrap_err();
    match err {
        TimelineError::SymbolCycle { symbol_id, chain } => {
            assert_eq!(symbol_id, sym_a);
            assert_eq!(chain, vec![sym_a, sym_b]);
        }
        other => panic!("expected SymbolCycle error, got {other:?}"),
    }
}

#[test]
fn camera_track_and_layer_kinds_metadata() {
    let mut project = Project::new_default();
    let mask_layer = Layer::new_empty("Mask", LayerKind::Mask);
    let mask_id = mask_layer.id;
    let masked_layer = Layer::new_empty("Masked", LayerKind::Masked { mask_id });
    let guide_layer = Layer::new_empty("Guide", LayerKind::Guide);
    let folder_layer = Layer::new_empty("Folder", LayerKind::Folder);

    let mut bmp_layer = Layer::new_empty("BG", LayerKind::Normal);
    bmp_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 5,
            content: KeyframeContent::Vector(vec![DisplayElement::BitmapInstance(
                BitmapInstance {
                    id: ElementId::new(),
                    asset_id: BitmapAssetId::new(),
                    transform: Transform2D::IDENTITY,
                    color_effect: ColorEffect::default(),
                    blend_mode: BlendMode::Screen,
                },
            )]),
            tween: None,
            label: None,
        },
    );

    project.scenes[0].timeline.layers =
        vec![folder_layer, guide_layer, mask_layer, masked_layer, bmp_layer];

    project.scenes[0].camera = Some(CameraTrack {
        enabled: true,
        keyframes: BTreeMap::from([
            (
                0,
                CameraKeyframe {
                    position: [0.0, 0.0],
                    zoom: 1.0,
                    rotation: 0.0,
                    duration: 10,
                    tween: Some(TweenConfig::linear()),
                },
            ),
            (
                10,
                CameraKeyframe {
                    position: [100.0, 0.0],
                    zoom: 2.0,
                    rotation: 0.0,
                    duration: 1,
                    tween: None,
                },
            ),
        ]),
    });

    let eval0 = evaluate_scene(&project, 0, 0).unwrap();
    assert_eq!(eval0.camera_transform, kurbo::Affine::IDENTITY);
    assert_eq!(eval0.layers[0].kind, LayerKind::Folder);
    assert!(eval0.layers[0].drawables.is_empty());
    assert_eq!(eval0.layers[1].kind, LayerKind::Guide);
    assert_eq!(eval0.layers[2].kind, LayerKind::Mask);
    assert_eq!(eval0.layers[3].kind, LayerKind::Masked { mask_id });
    assert_eq!(eval0.layers[4].drawables.len(), 1);

    // At frame 5: interpolated camera zoom = 1.5, position = [50, 0].
    let eval5 = evaluate_scene(&project, 0, 5).unwrap();
    let stage_center = kurbo::Point::new(960.0 + 50.0, 540.0);
    let mapped = eval5.camera_transform * stage_center;
    assert!((mapped.x - 960.0).abs() < 1e-9);
    assert!((mapped.y - 540.0).abs() < 1e-9);
    assert!((eval5.camera_transform.determinant() - 2.25).abs() < 1e-9);
}

#[test]
fn onion_skin_ghosts_colors_and_falling_opacity() {
    let mut project = Project::new_default();
    let mut layer = Layer::new_empty("Anim", LayerKind::Normal);
    for f in 0..8_u32 {
        layer.keyframes.insert(
            f,
            Keyframe {
                duration: 1,
                content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(VectorGroup {
                    id: ElementId::new(),
                    shapes: vec![rect_shape(
                        ElementId::new(),
                        FillStyle::Solid(ColorRef::Literal(ColorRgba8::BLACK)),
                    )],
                    transform: Transform2D {
                        x: f as f64 * 5.0,
                        ..Transform2D::IDENTITY
                    },
                })]),
                tween: None,
                label: None,
            },
        );
    }
    project.scenes[0].timeline.layers = vec![layer];

    // Disabled config yields no ghosts.
    let disabled = OnionSkinConfig::default();
    assert!(evaluate_onion_skin(&project, 0, 4, &disabled).unwrap().is_empty());

    let cfg = OnionSkinConfig {
        enabled: true,
        prev_frames: 3,
        next_frames: 2,
        outlines_only: true,
        ..OnionSkinConfig::default()
    };

    let ghosts = evaluate_onion_skin(&project, 0, 4, &cfg).unwrap();
    assert_eq!(ghosts.len(), 5);

    // Order: frames 1, 2, 3 (prev), then 5, 6 (next).
    let offsets: Vec<i32> = ghosts.iter().map(|g| g.relative_offset).collect();
    assert_eq!(offsets, vec![-3, -2, -1, 1, 2]);
    let frames: Vec<u32> = ghosts.iter().map(|g| g.frame).collect();
    assert_eq!(frames, vec![1, 2, 3, 5, 6]);

    // Default tints #E05A6D (prev) and #34B38A (next).
    assert_eq!(ghosts[0].tint.to_hex_rgb(), "#E05A6D");
    assert_eq!(ghosts[3].tint.to_hex_rgb(), "#34B38A");

    // Falling opacity by distance from playhead.
    assert!(ghosts[2].opacity > ghosts[1].opacity);
    assert!(ghosts[1].opacity > ghosts[0].opacity);
    assert!(ghosts[0].opacity > 0.0);
    assert!(ghosts[3].opacity > ghosts[4].opacity);
    assert!(ghosts[4].opacity > 0.0);

    // `outlines_only` sets outline_mode on ghost layers.
    assert!(ghosts[0].layers[0].outline_mode);

    // Frame 0 skips negative previous frames.
    let ghosts_at_0 = evaluate_onion_skin(&project, 0, 0, &cfg).unwrap();
    assert_eq!(
        ghosts_at_0
            .iter()
            .map(|g| g.relative_offset)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[test]
fn audio_collection_stream_event_stop_and_exact_samples() {
    let mut project = Project::new_default();
    project.settings.fps = FrameRate::FPS_23_976; // 24000 / 1001
    project.settings.audio_sample_rate = 48_000;

    let voice_id = AudioAssetId::new();
    let sfx_id = AudioAssetId::new();

    let mut audio_layer = Layer::new_empty("Audio 1", LayerKind::Audio);
    audio_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 24,
            content: KeyframeContent::Audio(AudioKeyframeContent {
                clips: vec![AudioClipPlacement {
                    id: ClipId::new(),
                    asset_id: voice_id,
                    sync_mode: AudioSyncMode::Stream,
                    trim_start_samples: 100,
                    trim_end_samples: None,
                    volume_db: -1.5,
                    pan: -0.25,
                    fade_in_samples: 64,
                    fade_out_samples: 128,
                    loop_count: 0,
                }],
            }),
            tween: None,
            label: None,
        },
    );
    audio_layer.keyframes.insert(
        24,
        Keyframe {
            duration: 12,
            content: KeyframeContent::Audio(AudioKeyframeContent {
                clips: vec![
                    AudioClipPlacement {
                        id: ClipId::new(),
                        asset_id: sfx_id,
                        sync_mode: AudioSyncMode::Event,
                        trim_start_samples: 0,
                        trim_end_samples: Some(24_000),
                        volume_db: 0.0,
                        pan: 0.5,
                        fade_in_samples: 0,
                        fade_out_samples: 0,
                        loop_count: 1,
                    },
                    AudioClipPlacement {
                        id: ClipId::new(),
                        asset_id: voice_id,
                        sync_mode: AudioSyncMode::Stop,
                        trim_start_samples: 0,
                        trim_end_samples: None,
                        volume_db: 0.0,
                        pan: 0.0,
                        fade_in_samples: 0,
                        fade_out_samples: 0,
                        loop_count: 0,
                    },
                ],
            }),
            tween: None,
            label: None,
        },
    );

    let mut muted_layer = Layer::new_empty("Muted Audio", LayerKind::Audio);
    muted_layer.visible = false;
    muted_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 10,
            content: KeyframeContent::Audio(AudioKeyframeContent {
                clips: vec![AudioClipPlacement {
                    id: ClipId::new(),
                    asset_id: sfx_id,
                    sync_mode: AudioSyncMode::Stream,
                    trim_start_samples: 0,
                    trim_end_samples: None,
                    volume_db: 0.0,
                    pan: 0.0,
                    fade_in_samples: 0,
                    fade_out_samples: 0,
                    loop_count: 0,
                }],
            }),
            tween: None,
            label: None,
        },
    );

    project.scenes[0].timeline.layers.push(audio_layer);
    project.scenes[0].timeline.layers.push(muted_layer);

    let placements = collect_audio_placements(&project, 0).unwrap();
    assert_eq!(placements.len(), 3);

    // Frame 0 at 23.976 FPS, 48 kHz => start_sample = 0, end at frame 24 => 48048.
    assert_eq!(placements[0].sync_mode, AudioSyncMode::Stream);
    assert_eq!(placements[0].start_frame, 0);
    assert_eq!(placements[0].start_sample, 0);
    assert_eq!(placements[0].keyframe_end_sample, 48_048);

    // Frame 24 => start_sample = 48048.
    assert_eq!(placements[1].sync_mode, AudioSyncMode::Event);
    assert_eq!(placements[1].start_frame, 24);
    assert_eq!(placements[1].start_sample, 48_048);
    assert_eq!(placements[2].sync_mode, AudioSyncMode::Stop);
    assert_eq!(placements[2].start_sample, 48_048);

    // Active placements at frame 10: only the Stream clip.
    let at_10 = collect_audio_placements_at_frame(&project, 0, 10).unwrap();
    assert_eq!(at_10.len(), 1);
    assert_eq!(at_10[0].sync_mode, AudioSyncMode::Stream);

    // Active placements at frame 24: Event and Stop triggered on frame 24.
    let at_24 = collect_audio_placements_at_frame(&project, 0, 24).unwrap();
    assert_eq!(at_24.len(), 2);

    // Total scene samples for 36 frames at 23.976 FPS, 48 kHz:
    // round(36 * 48000 * 1001 / 24000) = 72072.
    assert_eq!(scene_total_audio_samples(&project, 0).unwrap(), 72_072);
}
