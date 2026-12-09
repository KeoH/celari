use std::time::Instant;

use celari_model::{
    ColorRgba8, ColorRef, ElementId, FillRule, FillStyle, PlanarShapeGraph, SerializableBezPath,
    StrokeStyle, Transform2D, VectorGroup, VectorShape,
};
use kurbo::{BezPath, PathEl, Point, Rect, Shape, Vec2};
use proptest::prelude::*;

use celari_vector::{
    BrushConfig, BrushSample, CurveDragOptions, EraserMode, EraserStroke, GapCloseSize,
    MarqueeMode, Phase3BPlanarFloodFillStub, PlanarFloodFill, SpatialIndex, StabilizerConfig,
    StrokeStabilizer, VectorError, apply_paint_bucket, closest_segment_on_path,
    deform_path_segment, ellipse_in_rect, erase_circle_from_groups, erase_stroke_from_groups,
    eval_segment_at, expand_brush_stroke, find_fill_target, fit_polyline_to_bezpath, line_path,
    oval_path, rect_path, rounded_rect_path, stabilize_and_fit,
};

fn assert_all_finite(path: &BezPath) {
    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => {
                assert!(p.x.is_finite() && p.y.is_finite(), "non-finite point: {p:?}");
            }
            PathEl::QuadTo(p1, p2) => {
                assert!(
                    p1.x.is_finite() && p1.y.is_finite() && p2.x.is_finite() && p2.y.is_finite(),
                    "non-finite quad: {p1:?}, {p2:?}"
                );
            }
            PathEl::CurveTo(p1, p2, p3) => {
                assert!(
                    p1.x.is_finite()
                        && p1.y.is_finite()
                        && p2.x.is_finite()
                        && p2.y.is_finite()
                        && p3.x.is_finite()
                        && p3.y.is_finite(),
                    "non-finite cubic: {p1:?}, {p2:?}, {p3:?}"
                );
            }
            PathEl::ClosePath => {}
        }
    }
}

fn make_shape(path: BezPath, fill: Option<FillStyle>, stroke: Option<StrokeStyle>) -> VectorShape {
    VectorShape {
        id: ElementId::new(),
        path: SerializableBezPath::from(path),
        fill,
        stroke,
        fill_rule: FillRule::NonZero,
    }
}

fn solid_red() -> FillStyle {
    FillStyle::Solid(ColorRef::Literal(ColorRgba8::new(220, 40, 40, 255)))
}

fn solid_blue() -> FillStyle {
    FillStyle::Solid(ColorRef::Literal(ColorRgba8::new(40, 80, 220, 255)))
}

fn black_stroke(width: f64) -> StrokeStyle {
    StrokeStyle::new(ColorRef::Literal(ColorRgba8::BLACK), width)
}

#[test]
fn pencil_stabilizer_and_curve_fit() {
    let mut stab = StrokeStabilizer::new(StabilizerConfig {
        smoothing: 0.6,
        lazy_radius: 0.0,
        min_distance: 1.0,
        fit_accuracy: 0.75,
        use_optimal_fit: true,
    });

    // Feed noisy sine wave + NaN poison sample
    for i in 0..40 {
        let x = i as f64 * 4.0;
        let jitter = if i % 2 == 0 { 2.0 } else { -2.0 };
        let y = (x * 0.05).sin() * 30.0 + jitter;
        stab.push(x, y);
        if i == 15 {
            assert!(stab.push(f64::NAN, 10.0).is_none());
            assert!(stab.push(10.0, f64::INFINITY).is_none());
        }
    }
    let path = stab.finish_to_bezpath();
    assert!(!path.elements().is_empty());
    assert_all_finite(&path);

    // Lazy brush radius holds until pointer leaves the radius
    let mut lazy = StrokeStabilizer::new(StabilizerConfig {
        smoothing: 0.0,
        lazy_radius: 10.0,
        min_distance: 0.5,
        fit_accuracy: 1.0,
        use_optimal_fit: false,
    });
    assert!(lazy.push(0.0, 0.0).is_some());
    assert!(lazy.push(3.0, 4.0).is_none()); // dist 5 <= 10
    assert!(lazy.push(20.0, 0.0).is_some()); // dist 20 > 10
    let pts = lazy.finish();
    assert_eq!(pts.len(), 2);
    assert!((pts[1].x - 10.0).abs() < 1e-6);

    // Edge cases for fit_polyline_to_bezpath
    assert!(fit_polyline_to_bezpath(&[], 1.0, true).is_empty());
    assert_eq!(
        fit_polyline_to_bezpath(&[Point::new(5.0, 6.0)], 1.0, true)
            .elements()
            .len(),
        1
    );
    let sharp = vec![
        Point::new(0.0, 0.0),
        Point::new(50.0, 0.0),
        Point::new(50.0, 50.0),
        Point::new(100.0, 50.0),
    ];
    let fitted = fit_polyline_to_bezpath(&sharp, 0.5, true);
    assert_all_finite(&fitted);
    assert!(fitted.segments().count() >= 2);
}

#[test]
fn brush_expansion_covers_variable_pressure_and_degenerates() {
    let cfg = BrushConfig {
        min_width: 2.0,
        max_width: 20.0,
        arc_tolerance: 0.1,
        min_sample_distance: 0.5,
    };

    // Empty / zero-width / NaN
    assert!(expand_brush_stroke(&[], &cfg).is_empty());
    assert!(
        expand_brush_stroke(
            &[BrushSample::new(f64::NAN, 0.0, 0.5)],
            &cfg
        )
        .is_empty()
    );
    assert!(
        expand_brush_stroke(
            &[BrushSample::new(0.0, 0.0, 0.5), BrushSample::new(10.0, 0.0, 0.5)],
            &BrushConfig {
                min_width: 0.0,
                max_width: 0.0,
                ..cfg
            }
        )
        .is_empty()
    );

    // Single tap produces closed circle
    let dot = expand_brush_stroke(&[BrushSample::new(50.0, 50.0, 1.0)], &cfg);
    assert_all_finite(&dot);
    assert!(matches!(dot.elements().last(), Some(PathEl::ClosePath)));
    assert_ne!(dot.winding(Point::new(50.0, 50.0)), 0);

    // Variable pressure curved stroke
    let samples = vec![
        BrushSample::new(0.0, 0.0, 0.1),
        BrushSample::new(20.0, 5.0, 0.5),
        BrushSample::new(45.0, 20.0, 1.0),
        BrushSample::new(70.0, 15.0, 0.7),
        BrushSample::new(100.0, 0.0, 0.15),
    ];
    let outline = expand_brush_stroke(&samples, &cfg);
    assert_all_finite(&outline);
    assert!(matches!(outline.elements().last(), Some(PathEl::ClosePath)));
    assert!(outline.area().abs() > 100.0);
    // Center of thick sample should be inside the expanded contour
    assert_ne!(outline.winding(Point::new(45.0, 20.0)), 0);
    assert_eq!(outline.winding(Point::new(45.0, 200.0)), 0);

    // Engulfed disk case: large disk followed by smaller disk inside it
    let engulfed = vec![
        BrushSample::new(0.0, 0.0, 1.0),  // r = 10
        BrushSample::new(2.0, 0.0, 0.0),  // r = 1 (inside r=10)
        BrushSample::new(30.0, 0.0, 0.5), // r = 5.5
    ];
    let engulfed_out = expand_brush_stroke(&engulfed, &cfg);
    assert_all_finite(&engulfed_out);
    assert_ne!(engulfed_out.winding(Point::new(0.0, 0.0)), 0);
}

#[test]
fn primitives_generate_clean_paths() {
    let r = rect_path(Rect::new(10.0, 20.0, 110.0, 70.0), 0.0).unwrap();
    assert_all_finite(&r);
    assert_eq!(r.segments().count(), 4);
    assert_ne!(r.winding(Point::new(50.0, 40.0)), 0);

    let rr = rect_path(Rect::new(0.0, 0.0, 100.0, 80.0), 12.0).unwrap();
    assert_all_finite(&rr);
    assert!(rr.segments().count() >= 4);
    assert_ne!(rr.winding(Point::new(50.0, 40.0)), 0);
    // Corner at (1, 1) should be outside rounded corner of radius 12
    assert_eq!(rr.winding(Point::new(1.0, 1.0)), 0);

    let rrr = rounded_rect_path(
        Rect::new(0.0, 0.0, 50.0, 50.0),
        kurbo::RoundedRectRadii::new(5.0, 10.0, 15.0, 0.0),
    )
    .unwrap();
    assert_all_finite(&rrr);

    let oval = oval_path(Point::new(50.0, 50.0), Vec2::new(30.0, 20.0)).unwrap();
    assert_all_finite(&oval);
    assert_ne!(oval.winding(Point::new(50.0, 50.0)), 0);
    assert_eq!(oval.winding(Point::new(85.0, 50.0)), 0);

    let ein = ellipse_in_rect(Rect::new(0.0, 0.0, 40.0, 20.0)).unwrap();
    assert_all_finite(&ein);
    assert_ne!(ein.winding(Point::new(20.0, 10.0)), 0);

    let line = line_path(Point::new(0.0, 0.0), Point::new(100.0, 50.0)).unwrap();
    assert_all_finite(&line);
    assert_eq!(line.segments().count(), 1);

    assert!(rect_path(Rect::new(f64::NAN, 0.0, 10.0, 10.0), 0.0).is_err());
    assert!(line_path(Point::new(f64::INFINITY, 0.0), Point::ZERO).is_err());
}

#[test]
fn curve_edit_promotes_and_deforms_with_anchored_endpoints() {
    // 1. LineTo promoted to QuadTo
    let line = line_path(Point::new(0.0, 0.0), Point::new(100.0, 0.0)).unwrap();
    let hit = closest_segment_on_path(&line, Point::new(50.0, 4.0), 0.1).unwrap();
    assert_eq!(hit.segment_index, 0);
    assert!((hit.t - 0.5).abs() < 1e-3);

    let delta = Vec2::new(0.0, 25.0);
    let curved = deform_path_segment(&line, 0, 0.5, delta, CurveDragOptions::default()).unwrap();
    assert_all_finite(&curved);
    assert!(matches!(curved.elements()[1], PathEl::QuadTo(_, _)));
    let moved_pt = eval_segment_at(&curved, 0, 0.5).unwrap();
    assert!(moved_pt.distance(Point::new(50.0, 25.0)) < 1e-6);
    assert!(eval_segment_at(&curved, 0, 0.0).unwrap().distance(Point::ZERO) < 1e-9);
    assert!(eval_segment_at(&curved, 0, 1.0).unwrap().distance(Point::new(100.0, 0.0)) < 1e-9);

    // 2. LineTo promoted to CurveTo
    let cubic = deform_path_segment(
        &line,
        0,
        0.5,
        delta,
        CurveDragOptions {
            promote_line_to_cubic: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(matches!(cubic.elements()[1], PathEl::CurveTo(_, _, _)));
    assert!(eval_segment_at(&cubic, 0, 0.5).unwrap().distance(Point::new(50.0, 25.0)) < 1e-6);

    // 3. Deform existing CubicBez at t = 0.35
    let t = 0.35;
    let before = eval_segment_at(&cubic, 0, t).unwrap();
    let drag2 = Vec2::new(12.0, -18.0);
    let deformed2 = deform_path_segment(&cubic, 0, t, drag2, CurveDragOptions::default()).unwrap();
    let after = eval_segment_at(&deformed2, 0, t).unwrap();
    assert!((after - before - drag2).hypot() < 1e-6);
    assert!(eval_segment_at(&deformed2, 0, 0.0).unwrap().distance(Point::ZERO) < 1e-9);
    assert!(eval_segment_at(&deformed2, 0, 1.0).unwrap().distance(Point::new(100.0, 0.0)) < 1e-9);

    // 4. Deforming closing segment preserves closure
    let mut tri = BezPath::new();
    tri.move_to((0.0, 0.0));
    tri.line_to((100.0, 0.0));
    tri.line_to((50.0, 80.0));
    tri.close_path();
    let bent_tri = deform_path_segment(&tri, 2, 0.5, Vec2::new(-15.0, 0.0), Default::default()).unwrap();
    assert!(matches!(bent_tri.elements().last(), Some(PathEl::ClosePath)));
    assert_eq!(bent_tri.segments().count(), 3);

    // 5. Error handling
    assert!(matches!(
        deform_path_segment(&line, 5, 0.5, delta, Default::default()),
        Err(VectorError::InvalidSegmentIndex { .. })
    ));
    assert!(matches!(
        deform_path_segment(&line, 0, 1.5, delta, Default::default()),
        Err(VectorError::InvalidParameter(_))
    ));
}

#[test]
fn eraser_modes_split_strokes_and_clear_fills() {
    // Normal mode splits an open stroked line
    let line = line_path(Point::new(0.0, 0.0), Point::new(100.0, 0.0)).unwrap();
    let mut groups = vec![VectorGroup {
        id: ElementId::new(),
        shapes: vec![make_shape(line, None, Some(black_stroke(4.0)))],
        transform: Transform2D::IDENTITY,
    }];
    let rep = erase_circle_from_groups(&mut groups, Point::new(50.0, 0.0), 10.0, EraserMode::Normal);
    assert_eq!(rep.shapes_split, 1);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].shapes.len(), 2);
    for s in &groups[0].shapes {
        assert_all_finite(&s.path.to_kurbo());
    }

    // StrokesOnly vs FillsOnly on a shape with both fill and stroke
    let box_path = rect_path(Rect::new(0.0, 0.0, 100.0, 100.0), 0.0).unwrap();
    let mut g_fill_only = vec![VectorGroup {
        id: ElementId::new(),
        shapes: vec![make_shape(
            box_path.clone(),
            Some(solid_red()),
            Some(black_stroke(4.0)),
        )],
        transform: Transform2D::IDENTITY,
    }];
    let rep_fill = erase_circle_from_groups(
        &mut g_fill_only,
        Point::new(50.0, 50.0),
        10.0,
        EraserMode::FillsOnly,
    );
    assert_eq!(rep_fill.fills_cleared, 1);
    assert!(g_fill_only[0].shapes[0].fill.is_none());
    assert!(g_fill_only[0].shapes[0].stroke.is_some());

    let mut g_stroke_only = vec![VectorGroup {
        id: ElementId::new(),
        shapes: vec![make_shape(
            box_path,
            Some(solid_red()),
            Some(black_stroke(4.0)),
        )],
        transform: Transform2D::IDENTITY,
    }];
    let rep_stroke = erase_stroke_from_groups(
        &mut g_stroke_only,
        &EraserStroke::new(vec![Point::new(50.0, -5.0), Point::new(50.0, 15.0)], 8.0),
        EraserMode::StrokesOnly,
    );
    assert_eq!(rep_stroke.strokes_cleared, 1);
    // Original filled shape retained without stroke + remaining stroke contour kept
    assert!(g_stroke_only[0].shapes[0].fill.is_some());
    assert!(g_stroke_only[0].shapes[0].stroke.is_none());
    assert!(g_stroke_only[0].shapes.len() >= 2);
}

#[test]
fn paint_bucket_hits_topmost_closed_shape_and_stub_errors() {
    let bottom = make_shape(
        rect_path(Rect::new(0.0, 0.0, 100.0, 100.0), 0.0).unwrap(),
        Some(solid_red()),
        None,
    );
    let top = make_shape(
        rect_path(Rect::new(25.0, 25.0, 75.0, 75.0), 0.0).unwrap(),
        None,
        Some(black_stroke(2.0)),
    );
    let open = make_shape(
        line_path(Point::new(0.0, 0.0), Point::new(100.0, 100.0)).unwrap(),
        None,
        Some(black_stroke(2.0)),
    );

    let bottom_id = bottom.id;
    let top_id = top.id;

    let mut groups = vec![VectorGroup {
        id: ElementId::new(),
        shapes: vec![bottom, top, open],
        transform: Transform2D {
            x: 10.0,
            y: 20.0,
            ..Transform2D::IDENTITY
        },
    }];

    // Inside both -> hits `top` (respecting translation (10, 20))
    let hit = find_fill_target(&groups, Point::new(60.0, 70.0)).unwrap();
    assert_eq!(hit.shape_id, top_id);

    // Only inside `bottom`
    let hit2 = apply_paint_bucket(&mut groups, Point::new(20.0, 30.0), solid_blue()).unwrap();
    assert_eq!(hit2.shape_id, bottom_id);
    assert_eq!(groups[0].shapes[0].fill, Some(solid_blue()));

    // Outside everything
    assert!(find_fill_target(&groups, Point::new(500.0, 500.0)).is_none());

    // Phase 3B stub returns explicit UnsupportedPlanarOperation
    let mut planar = PlanarShapeGraph::default();
    let stub = Phase3BPlanarFloodFillStub;
    let err = stub
        .flood_fill(&mut planar, Point::ZERO, solid_red(), GapCloseSize::Medium)
        .unwrap_err();
    assert!(matches!(err, VectorError::UnsupportedPlanarOperation(_)));
}

#[test]
fn spatial_index_handles_10000_segments_quickly() {
    // 2,500 rectangles * 4 segments each = 10,000 segments
    let mut shapes = Vec::with_capacity(2_500);
    for row in 0..50 {
        for col in 0..50 {
            let x = col as f64 * 20.0;
            let y = row as f64 * 20.0;
            let r = rect_path(Rect::new(x, y, x + 12.0, y + 12.0), 0.0).unwrap();
            shapes.push(make_shape(r, Some(solid_red()), Some(black_stroke(1.0))));
        }
    }
    let groups = vec![VectorGroup {
        id: ElementId::new(),
        shapes,
        transform: Transform2D::IDENTITY,
    }];

    let index = SpatialIndex::build(&groups);
    assert_eq!(index.object_count(), 2_500);
    assert_eq!(index.segment_count(), 10_000);

    // Point hit test
    let hits = index.hit_test_point(Point::new(206.0, 306.0), 2.0);
    assert_eq!(hits.len(), 1);

    // Nearest edge query
    let edge = index.nearest_edge(Point::new(200.5, 306.0), 5.0).unwrap();
    assert!(edge.distance < 1.0);

    // Marquee selection (rect starts at -1.0 to account for 0.5px stroke padding on row/col 0)
    let marquee = index.marquee_select(Rect::new(-1.0, -1.0, 35.0, 35.0), MarqueeMode::Contained);
    assert_eq!(marquee.len(), 4); // (0,0), (20,0), (0,20), (20,20)
    let marquee_cross =
        index.marquee_select(Rect::new(5.0, 5.0, 25.0, 25.0), MarqueeMode::Intersecting);
    assert_eq!(marquee_cross.len(), 4);

    // Measure average query latency across 200 queries
    let start = Instant::now();
    for i in 0..200 {
        let p = Point::new((i % 50) as f64 * 20.0 + 6.0, (i / 50) as f64 * 20.0 + 6.0);
        let _ = index.hit_test_point(p, 2.0);
        let _ = index.nearest_edge(p, 10.0);
    }
    let per_query = start.elapsed() / 400;
    // Sanity check: even in debug mode, R-Tree queries on 10k segments are sub-millisecond.
    assert!(
        per_query.as_millis() < 5,
        "spatial query took too long: {per_query:?}"
    );
}

proptest! {
    #[test]
    fn prop_brush_never_panics_or_emits_nan(
        pts in prop::collection::vec(
            (-1000.0f64..1000.0, -1000.0f64..1000.0, -0.5f64..1.5),
            0..40
        ),
        min_w in 0.0f64..10.0,
        max_w in 0.0f64..40.0,
    ) {
        let samples: Vec<BrushSample> = pts
            .into_iter()
            .map(|(x, y, p)| BrushSample::new(x, y, p))
            .collect();
        let cfg = BrushConfig {
            min_width: min_w,
            max_width: max_w,
            ..Default::default()
        };
        let path = expand_brush_stroke(&samples, &cfg);
        assert_all_finite(&path);
        if !path.is_empty() {
            prop_assert!(matches!(path.elements().last(), Some(PathEl::ClosePath)));
        }
    }

    #[test]
    fn prop_pencil_stabilize_and_fit_finite(
        pts in prop::collection::vec((-500.0f64..500.0, -500.0f64..500.0), 0..50),
        smoothing in 0.0f64..1.0,
    ) {
        let cfg = StabilizerConfig {
            smoothing,
            lazy_radius: 0.0,
            min_distance: 1.0,
            fit_accuracy: 1.0,
            use_optimal_fit: false,
        };
        let path = stabilize_and_fit(&pts, &cfg);
        assert_all_finite(&path);
    }

    #[test]
    fn prop_curve_edit_anchors_endpoints_and_stays_finite(
        x0 in -200.0f64..200.0,
        y0 in -200.0f64..200.0,
        x1 in -200.0f64..200.0,
        y1 in -200.0f64..200.0,
        dx in -100.0f64..100.0,
        dy in -100.0f64..100.0,
        t in 0.15f64..0.85,
        to_cubic in any::<bool>(),
    ) {
        let p0 = Point::new(x0, y0);
        let p1 = Point::new(x1, y1);
        let line = line_path(p0, p1).unwrap();
        let deformed = deform_path_segment(
            &line,
            0,
            t,
            Vec2::new(dx, dy),
            CurveDragOptions {
                promote_line_to_cubic: to_cubic,
                ..Default::default()
            },
        ).unwrap();
        assert_all_finite(&deformed);

        let before = eval_segment_at(&line, 0, t).unwrap();
        let after = eval_segment_at(&deformed, 0, t).unwrap();
        prop_assert!((after - before - Vec2::new(dx, dy)).hypot() < 1e-5);
        prop_assert!(eval_segment_at(&deformed, 0, 0.0).unwrap().distance(p0) < 1e-7);
        prop_assert!(eval_segment_at(&deformed, 0, 1.0).unwrap().distance(p1) < 1e-7);
    }

    #[test]
    fn prop_eraser_never_panics_or_emits_nan(
        x0 in -100.0f64..100.0,
        y0 in -100.0f64..100.0,
        x1 in -100.0f64..100.0,
        y1 in -100.0f64..100.0,
        ex in -100.0f64..100.0,
        ey in -100.0f64..100.0,
        radius in 0.5f64..40.0,
        mode_idx in 0usize..3,
    ) {
        let mode = [EraserMode::Normal, EraserMode::FillsOnly, EraserMode::StrokesOnly][mode_idx];
        let mut path = BezPath::new();
        path.move_to((x0, y0));
        path.quad_to(((x0 + x1) * 0.5, y0 + 25.0), (x1, y1));
        let mut groups = vec![VectorGroup {
            id: ElementId::new(),
            shapes: vec![make_shape(path, None, Some(black_stroke(3.0)))],
            transform: Transform2D::IDENTITY,
        }];
        let _ = erase_circle_from_groups(&mut groups, Point::new(ex, ey), radius, mode);
        for g in &groups {
            for s in &g.shapes {
                assert_all_finite(&s.path.to_kurbo());
            }
        }
    }
}

#[test]
fn paint_bucket_resolves_nearly_closed_pencil_loop() {
    use celari_vector::{GapCloseSize, PaintBucketAction, resolve_paint_bucket};

    // Open loop drawn with a 10px gap between start (100,100) and end (100,110).
    let mut path = BezPath::new();
    path.move_to((100.0, 100.0));
    path.line_to((220.0, 100.0));
    path.line_to((220.0, 220.0));
    path.line_to((100.0, 220.0));
    path.line_to((100.0, 110.0));

    let shape = make_shape(path, None, Some(black_stroke(3.0)));
    let shape_id = shape.id;
    let groups = vec![VectorGroup {
        id: ElementId::new(),
        shapes: vec![shape],
        transform: Transform2D::IDENTITY,
    }];

    // With GapCloseSize::None (2.5px) the 10px gap stays open.
    assert!(resolve_paint_bucket(&groups, Point::new(160.0, 160.0), GapCloseSize::None).is_none());

    // With GapCloseSize::Small (18px) it closes and fills the shape in place.
    match resolve_paint_bucket(&groups, Point::new(160.0, 160.0), GapCloseSize::Small) {
        Some(PaintBucketAction::CloseAndFillShape {
            hit,
            closed_local_path,
        }) => {
            assert_eq!(hit.shape_id, shape_id);
            assert!(closed_local_path.elements().iter().any(|e| matches!(e, kurbo::PathEl::ClosePath)));
        }
        other => panic!("expected CloseAndFillShape, got {other:?}"),
    }
}

#[test]
fn paint_bucket_flood_fills_multi_stroke_enclosed_region_and_bridges_gaps() {
    use celari_vector::{GapCloseSize, PaintBucketAction, resolve_paint_bucket};
    use kurbo::Shape;

    // Four separate line strokes forming a 200x200 box with a 12px gap at the top-right corner.
    let lines = [
        line_path(Point::new(100.0, 100.0), Point::new(288.0, 100.0)).unwrap(),
        line_path(Point::new(300.0, 100.0), Point::new(300.0, 300.0)).unwrap(),
        line_path(Point::new(300.0, 300.0), Point::new(100.0, 300.0)).unwrap(),
        line_path(Point::new(100.0, 300.0), Point::new(100.0, 100.0)).unwrap(),
    ];
    let groups: Vec<VectorGroup> = lines
        .into_iter()
        .map(|p| VectorGroup {
            id: ElementId::new(),
            shapes: vec![make_shape(p, None, Some(black_stroke(3.0)))],
            transform: Transform2D::IDENTITY,
        })
        .collect();

    // Without gap closing, flood fill leaks through the 12px corner gap -> None.
    assert!(resolve_paint_bucket(&groups, Point::new(200.0, 200.0), GapCloseSize::None).is_none());

    // With Small gap closing, it bridges the 12px gap and returns a closed region covering ~200x200.
    match resolve_paint_bucket(&groups, Point::new(200.0, 200.0), GapCloseSize::Small) {
        Some(PaintBucketAction::CreateFillRegion {
            world_path,
            insert_index,
        }) => {
            assert_eq!(insert_index, 0);
            let bb = world_path.bounding_box();
            assert!(bb.contains(Point::new(200.0, 200.0)));
            assert!(bb.width() > 180.0 && bb.width() < 210.0, "width={}", bb.width());
            assert!(bb.height() > 180.0 && bb.height() < 210.0, "height={}", bb.height());
        }
        other => panic!("expected CreateFillRegion, got {other:?}"),
    }

    // Clicking outside the box returns None.
    assert!(resolve_paint_bucket(&groups, Point::new(50.0, 50.0), GapCloseSize::Large).is_none());
}
