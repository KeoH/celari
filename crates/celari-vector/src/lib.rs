//! Celari Vector: Bézier geometry, stroke stabilization, variable-width brush expansion,
//! primitives, direct curve deformation, vector eraser, paint bucket, and spatial indexing.

pub mod brush;
pub mod curve_edit;
pub mod eraser;
pub mod error;
pub(crate) mod geom;
pub mod paint_bucket;
pub mod pencil;
pub mod primitives;
pub mod spatial;

pub use brush::{BrushConfig, BrushSample, expand_brush_stroke};
pub use celari_model;
pub use curve_edit::{
    CurveDragOptions, PathHit, closest_segment_on_path, deform_path_segment, eval_segment_at,
};
pub use eraser::{
    EraseReport, EraserMode, EraserStroke, erase_circle_from_groups, erase_stroke_from_group,
    erase_stroke_from_groups,
};
pub use error::VectorError;
pub use paint_bucket::{
    GapCloseSize, PaintBucketAction, PaintBucketHit, Phase3BPlanarFloodFillStub, PlanarFloodFill,
    apply_paint_bucket, find_fill_target, resolve_paint_bucket,
};
pub use pencil::{
    RawSample, StabilizerConfig, StrokeStabilizer, fit_polyline_to_bezpath, stabilize_and_fit,
};
pub use primitives::{ellipse_in_rect, line_path, oval_path, rect_path, rounded_rect_path};
pub use spatial::{
    EdgeHit, HitObject, IndexedObject, IndexedSegment, MarqueeMode, SpatialIndex, hit_test_group,
};
