//! Ephemeral per-frame R-Tree spatial index (Audit A-02).
//!
//! Uses `rstar 0.14` bulk-loaded R-Trees over object bounding boxes and world-space
//! Bézier segment bounding boxes for sub-millisecond hit-testing, nearest-edge
//! queries, and marquee selection at 10,000+ segments.

use celari_model::{ElementId, FillRule, VectorGroup};
use kurbo::{BezPath, ParamCurve, ParamCurveNearest, PathSeg, Point, Rect, Shape};
use rstar::{AABB, PointDistance, RTree, RTreeObject};

use crate::geom::{
    affine_max_scale, inverse_affine, is_finite_point, path_seg_bbox, point_in_closed_path,
};

/// Selection mode for marquee rectangle queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MarqueeMode {
    /// Selects any object whose bounding box (or geometry) intersects the marquee rectangle.
    #[default]
    Intersecting,
    /// Selects only objects whose bounding box is fully contained inside the marquee rectangle.
    Contained,
}

/// Result of a point hit-test against indexed vector objects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitObject {
    pub group_id: ElementId,
    pub shape_id: ElementId,
    pub group_index: usize,
    pub shape_index: usize,
    /// Painter Z-order key (`(group_index, shape_index)`), higher = frontmost.
    pub z_order: usize,
}

/// Result of a nearest-edge query against indexed Bézier segments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeHit {
    pub group_id: ElementId,
    pub shape_id: ElementId,
    pub group_index: usize,
    pub shape_index: usize,
    pub segment_index: usize,
    /// Parameter `t in 0.0..=1.0` on the segment.
    pub t: f64,
    /// Closest point in world coordinates.
    pub point: Point,
    /// Euclidean distance in world coordinates.
    pub distance: f64,
}

/// Object/shape entry indexed in the object R-Tree.
#[derive(Debug, Clone)]
pub struct IndexedObject {
    pub group_id: ElementId,
    pub shape_id: ElementId,
    pub group_index: usize,
    pub shape_index: usize,
    pub z_order: usize,
    pub bbox: Rect,
    pub has_fill: bool,
    pub fill_rule: FillRule,
    pub stroke_half_width: f64,
    pub world_path: BezPath,
}

impl RTreeObject for IndexedObject {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        let pad = self.stroke_half_width.max(0.0);
        AABB::from_corners(
            [self.bbox.x0 - pad, self.bbox.y0 - pad],
            [self.bbox.x1 + pad, self.bbox.y1 + pad],
        )
    }
}

/// Individual Bézier / line segment indexed in the segment R-Tree.
#[derive(Debug, Clone, Copy)]
pub struct IndexedSegment {
    pub group_id: ElementId,
    pub shape_id: ElementId,
    pub group_index: usize,
    pub shape_index: usize,
    pub segment_index: usize,
    pub segment: PathSeg,
    pub bbox: Rect,
}

impl RTreeObject for IndexedSegment {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners([self.bbox.x0, self.bbox.y0], [self.bbox.x1, self.bbox.y1])
    }
}

impl PointDistance for IndexedSegment {
    fn distance_2(&self, point: &[f64; 2]) -> f64 {
        let pt = Point::new(point[0], point[1]);
        let nearest = self.segment.nearest(pt, 1e-4);
        if nearest.distance_sq.is_finite() {
            nearest.distance_sq.max(0.0)
        } else {
            f64::MAX
        }
    }
}

/// Ephemeral per-frame R-Tree spatial index over objects and Bézier segments.
#[derive(Debug, Clone)]
pub struct SpatialIndex {
    object_tree: RTree<IndexedObject>,
    segment_tree: RTree<IndexedSegment>,
}

impl SpatialIndex {
    /// Builds a spatial index from a slice of [`VectorGroup`]s in Z-order (`0` = bottom).
    pub fn build(groups: &[VectorGroup]) -> Self {
        let mut objects = Vec::new();
        let mut segments = Vec::new();
        let mut z_order = 0usize;

        for (group_index, group) in groups.iter().enumerate() {
            let affine = group.transform.to_affine();
            let scale = affine_max_scale(affine);

            for (shape_index, shape) in group.shapes.iter().enumerate() {
                let mut world_path = shape.path.to_kurbo();
                world_path.apply_affine(affine);

                let bbox = world_path.bounding_box();
                if !bbox.x0.is_finite()
                    || !bbox.y0.is_finite()
                    || !bbox.x1.is_finite()
                    || !bbox.y1.is_finite()
                {
                    z_order += 1;
                    continue;
                }

                let stroke_half_width = shape
                    .stroke
                    .as_ref()
                    .map(|s| 0.5 * s.width.max(0.0) * scale)
                    .unwrap_or(0.0);

                for (segment_index, seg) in world_path.segments().enumerate() {
                    let seg_bbox = path_seg_bbox(seg);
                    if seg_bbox.x0.is_finite()
                        && seg_bbox.y0.is_finite()
                        && seg_bbox.x1.is_finite()
                        && seg_bbox.y1.is_finite()
                    {
                        segments.push(IndexedSegment {
                            group_id: group.id,
                            shape_id: shape.id,
                            group_index,
                            shape_index,
                            segment_index,
                            segment: seg,
                            bbox: seg_bbox,
                        });
                    }
                }

                objects.push(IndexedObject {
                    group_id: group.id,
                    shape_id: shape.id,
                    group_index,
                    shape_index,
                    z_order,
                    bbox,
                    has_fill: shape.fill.is_some(),
                    fill_rule: shape.fill_rule,
                    stroke_half_width,
                    world_path,
                });
                z_order += 1;
            }
        }

        Self {
            object_tree: RTree::bulk_load(objects),
            segment_tree: RTree::bulk_load(segments),
        }
    }

    /// Builds a spatial index directly from raw `(ElementId, BezPath)` entries (useful for
    /// tests or ungrouped path collections).
    pub fn from_paths<'a>(paths: impl IntoIterator<Item = (ElementId, &'a BezPath)>) -> Self {
        let mut objects = Vec::new();
        let mut segments = Vec::new();

        for (idx, (id, path)) in paths.into_iter().enumerate() {
            let bbox = path.bounding_box();
            if !bbox.x0.is_finite()
                || !bbox.y0.is_finite()
                || !bbox.x1.is_finite()
                || !bbox.y1.is_finite()
            {
                continue;
            }
            for (segment_index, seg) in path.segments().enumerate() {
                let seg_bbox = path_seg_bbox(seg);
                if seg_bbox.x0.is_finite()
                    && seg_bbox.y0.is_finite()
                    && seg_bbox.x1.is_finite()
                    && seg_bbox.y1.is_finite()
                {
                    segments.push(IndexedSegment {
                        group_id: id,
                        shape_id: id,
                        group_index: idx,
                        shape_index: 0,
                        segment_index,
                        segment: seg,
                        bbox: seg_bbox,
                    });
                }
            }
            objects.push(IndexedObject {
                group_id: id,
                shape_id: id,
                group_index: idx,
                shape_index: 0,
                z_order: idx,
                bbox,
                has_fill: false,
                fill_rule: FillRule::NonZero,
                stroke_half_width: 0.0,
                world_path: path.clone(),
            });
        }

        Self {
            object_tree: RTree::bulk_load(objects),
            segment_tree: RTree::bulk_load(segments),
        }
    }

    /// Returns the number of indexed objects.
    pub fn object_count(&self) -> usize {
        self.object_tree.size()
    }

    /// Returns the number of indexed Bézier segments.
    pub fn segment_count(&self) -> usize {
        self.segment_tree.size()
    }

    /// Performs a point hit-test against indexed shapes, returning hits sorted front-to-back
    /// (highest `z_order` first).
    pub fn hit_test_point(&self, point: Point, tolerance: f64) -> Vec<HitObject> {
        if !is_finite_point(point) {
            return Vec::new();
        }
        let tol = if tolerance.is_finite() {
            tolerance.max(0.0)
        } else {
            0.0
        };
        let query = AABB::from_corners([point.x - tol, point.y - tol], [point.x + tol, point.y + tol]);

        let mut hits = Vec::new();
        for obj in self.object_tree.locate_in_envelope_intersecting(query) {
            let filled_hit =
                obj.has_fill && point_in_closed_path(&obj.world_path, obj.fill_rule, point);

            let stroke_hit = if !filled_hit {
                let threshold = tol + obj.stroke_half_width;
                let threshold_sq = threshold * threshold;
                obj.world_path
                    .segments()
                    .any(|seg| seg.nearest(point, 0.1).distance_sq <= threshold_sq)
            } else {
                false
            };

            if filled_hit || stroke_hit {
                hits.push(HitObject {
                    group_id: obj.group_id,
                    shape_id: obj.shape_id,
                    group_index: obj.group_index,
                    shape_index: obj.shape_index,
                    z_order: obj.z_order,
                });
            }
        }

        hits.sort_by(|a, b| b.z_order.cmp(&a.z_order));
        hits
    }

    /// Finds the nearest Bézier or line segment to `point` within `max_distance` (pass
    /// `f64::INFINITY` for unbounded search).
    pub fn nearest_edge(&self, point: Point, max_distance: f64) -> Option<EdgeHit> {
        if !is_finite_point(point) {
            return None;
        }
        let seg = self.segment_tree.nearest_neighbor([point.x, point.y])?;
        let nearest = seg.segment.nearest(point, 1e-4);
        let dist = nearest.distance_sq.max(0.0).sqrt();
        if max_distance.is_finite() && dist > max_distance.max(0.0) {
            return None;
        }
        Some(EdgeHit {
            group_id: seg.group_id,
            shape_id: seg.shape_id,
            group_index: seg.group_index,
            shape_index: seg.shape_index,
            segment_index: seg.segment_index,
            t: nearest.t,
            point: seg.segment.eval(nearest.t),
            distance: dist,
        })
    }

    /// Selects shape IDs inside or intersecting `rect` according to `mode`, ordered front-to-back.
    pub fn marquee_select(&self, rect: Rect, mode: MarqueeMode) -> Vec<HitObject> {
        if !rect.x0.is_finite()
            || !rect.y0.is_finite()
            || !rect.x1.is_finite()
            || !rect.y1.is_finite()
        {
            return Vec::new();
        }
        let norm = Rect::new(
            rect.x0.min(rect.x1),
            rect.y0.min(rect.y1),
            rect.x0.max(rect.x1),
            rect.y0.max(rect.y1),
        );
        let env = AABB::from_corners([norm.x0, norm.y0], [norm.x1, norm.y1]);

        let mut selected: Vec<HitObject> = match mode {
            MarqueeMode::Intersecting => self
                .object_tree
                .locate_in_envelope_intersecting(env)
                .map(|obj| HitObject {
                    group_id: obj.group_id,
                    shape_id: obj.shape_id,
                    group_index: obj.group_index,
                    shape_index: obj.shape_index,
                    z_order: obj.z_order,
                })
                .collect(),
            MarqueeMode::Contained => self
                .object_tree
                .locate_in_envelope(env)
                .map(|obj| HitObject {
                    group_id: obj.group_id,
                    shape_id: obj.shape_id,
                    group_index: obj.group_index,
                    shape_index: obj.shape_index,
                    z_order: obj.z_order,
                })
                .collect(),
        };

        selected.sort_by(|a, b| b.z_order.cmp(&a.z_order));
        selected
    }

    /// Queries the segment R-Tree for all segments whose bounding box intersects `rect`.
    pub fn segments_in_rect(&self, rect: Rect) -> Vec<IndexedSegment> {
        if !rect.x0.is_finite()
            || !rect.y0.is_finite()
            || !rect.x1.is_finite()
            || !rect.y1.is_finite()
        {
            return Vec::new();
        }
        let norm = Rect::new(
            rect.x0.min(rect.x1),
            rect.y0.min(rect.y1),
            rect.x0.max(rect.x1),
            rect.y0.max(rect.y1),
        );
        let env = AABB::from_corners([norm.x0, norm.y0], [norm.x1, norm.y1]);
        self.segment_tree
            .locate_in_envelope_intersecting(env)
            .copied()
            .collect()
    }
}

/// Convenience helper checking whether `world_point` hits `group` (either fill or stroke).
pub fn hit_test_group(group: &VectorGroup, world_point: Point, tolerance: f64) -> Option<ElementId> {
    let inv = inverse_affine(&group.transform)?;
    let local_point = inv * world_point;
    let tol_sq = tolerance.max(0.0).powi(2);

    for shape in group.shapes.iter().rev() {
        let path = shape.path.to_kurbo();
        if shape.fill.is_some() && point_in_closed_path(&path, shape.fill_rule, local_point) {
            return Some(shape.id);
        }
        let stroke_pad = shape.stroke.as_ref().map(|s| 0.5 * s.width).unwrap_or(0.0);
        let threshold_sq = (tolerance.max(0.0) + stroke_pad).powi(2).max(tol_sq);
        if path
            .segments()
            .any(|seg| seg.nearest(local_point, 0.1).distance_sq <= threshold_sq)
        {
            return Some(shape.id);
        }
    }
    None
}
