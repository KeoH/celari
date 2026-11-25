//! Paint Bucket fill tool (Audit C-02).
//!
//! Phase 1 supports **Object Drawing** fill recoloring: point-in-closed-shape hit-testing
//! returning the topmost closed [`VectorShape`] / [`VectorGroup`] under the cursor.
//! Also defines the [`PlanarFloodFill`] trait and [`Phase3BPlanarFloodFillStub`] hook for
//! future Phase 3B planar subdivision flood-fill with gap closing.

use celari_model::{ElementId, FillStyle, PlanarShapeGraph, VectorGroup};
use kurbo::Point;

use crate::error::VectorError;
use crate::geom::{inverse_affine, is_finite_point, point_in_closed_path};

/// Result of a Paint Bucket hit-test against Object Drawing groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintBucketHit {
    /// ID of the containing [`VectorGroup`].
    pub group_id: ElementId,
    /// ID of the target [`VectorShape`] inside that group.
    pub shape_id: ElementId,
    /// Index of the group within the input slice.
    pub group_index: usize,
    /// Index of the shape within `group.shapes`.
    pub shape_index: usize,
}

/// Gap-closing threshold preset for future Phase 3B Merge Drawing flood-fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GapCloseSize {
    #[default]
    None,
    Small,
    Medium,
    Large,
}

/// Hook trait for Phase 3B Merge Drawing planar flood-fill on a [`PlanarShapeGraph`].
pub trait PlanarFloodFill {
    /// Attempts to flood-fill the planar face containing `point`, closing gaps up to `gap_close`.
    fn flood_fill(
        &self,
        graph: &mut PlanarShapeGraph,
        point: Point,
        fill: FillStyle,
        gap_close: GapCloseSize,
    ) -> Result<Option<ElementId>, VectorError>;
}

/// Phase 1 stub implementation of [`PlanarFloodFill`] documenting the Phase 3B extension point.
///
/// Phase 3B will replace this with a DCEL half-edge planar subdivision solver and
/// gap-closing ray bridge generator.
#[derive(Debug, Clone, Copy, Default)]
pub struct Phase3BPlanarFloodFillStub;

impl PlanarFloodFill for Phase3BPlanarFloodFillStub {
    fn flood_fill(
        &self,
        _graph: &mut PlanarShapeGraph,
        _point: Point,
        _fill: FillStyle,
        _gap_close: GapCloseSize,
    ) -> Result<Option<ElementId>, VectorError> {
        Err(VectorError::UnsupportedPlanarOperation(
            "PlanarFloodFill requires Phase 3B Merge Drawing DCEL subdivision",
        ))
    }
}

/// Finds the topmost closed [`VectorShape`] containing `world_point` across `groups`.
///
/// Follows Celari's Z-order convention where `0` is bottom and `len - 1` is top,
/// searching from top to bottom so the frontmost visible closed shape wins.
pub fn find_fill_target(groups: &[VectorGroup], world_point: Point) -> Option<PaintBucketHit> {
    if !is_finite_point(world_point) {
        return None;
    }

    for (group_index, group) in groups.iter().enumerate().rev() {
        let Some(inv) = inverse_affine(&group.transform) else {
            continue;
        };
        let local_point = inv * world_point;
        for (shape_index, shape) in group.shapes.iter().enumerate().rev() {
            let path = shape.path.to_kurbo();
            if point_in_closed_path(&path, shape.fill_rule, local_point) {
                return Some(PaintBucketHit {
                    group_id: group.id,
                    shape_id: shape.id,
                    group_index,
                    shape_index,
                });
            }
        }
    }

    None
}

/// Applies `new_fill` to the topmost closed shape under `world_point`, returning the hit metadata.
pub fn apply_paint_bucket(
    groups: &mut [VectorGroup],
    world_point: Point,
    new_fill: FillStyle,
) -> Option<PaintBucketHit> {
    let hit = find_fill_target(groups, world_point)?;
    groups[hit.group_index].shapes[hit.shape_index].fill = Some(new_fill);
    Some(hit)
}
