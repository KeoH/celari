//! Shared internal geometry helpers used across `celari-vector` modules.

use celari_model::{FillRule, Transform2D};
use kurbo::{Affine, BezPath, ParamCurve, ParamCurveNearest, PathEl, PathSeg, Point, Rect, Shape};

/// Returns `true` if both coordinates of `p` are finite.
#[inline]
pub(crate) fn is_finite_point(p: Point) -> bool {
    p.x.is_finite() && p.y.is_finite()
}

/// Returns `true` if `path` contains at least one closed subpath (via `ClosePath` or closed loop).
pub(crate) fn is_path_closed(path: &BezPath) -> bool {
    let mut subpath_start: Option<Point> = None;
    let mut current: Option<Point> = None;
    let mut seg_count_in_subpath = 0usize;

    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                subpath_start = Some(p);
                current = Some(p);
                seg_count_in_subpath = 0;
            }
            PathEl::LineTo(p) => {
                current = Some(p);
                seg_count_in_subpath += 1;
            }
            PathEl::QuadTo(_, p) | PathEl::CurveTo(_, _, p) => {
                current = Some(p);
                seg_count_in_subpath += 1;
            }
            PathEl::ClosePath => {
                if seg_count_in_subpath > 0 {
                    return true;
                }
            }
        }
    }

    if let (Some(start), Some(end)) = (subpath_start, current) {
        if seg_count_in_subpath >= 2 && start.distance_squared(end) <= 1e-6 {
            return true;
        }
    }
    false
}

/// Evaluates whether `point` lies inside a closed `path` respecting `fill_rule`.
pub(crate) fn point_in_closed_path(path: &BezPath, fill_rule: FillRule, point: Point) -> bool {
    if !is_finite_point(point) || !is_path_closed(path) {
        return false;
    }
    let bbox = path.bounding_box();
    if !bbox.contains(point) {
        return false;
    }
    let winding = path.winding(point);
    match fill_rule {
        FillRule::NonZero => winding != 0,
        FillRule::EvenOdd => winding % 2 != 0,
    }
}

/// Computes the closest point and segment on `path` to `point`.
///
/// Returns `(segment_index, t, closest_point, distance)`.
pub(crate) fn closest_on_path(
    path: &BezPath,
    point: Point,
    accuracy: f64,
) -> Option<(usize, f64, Point, f64)> {
    if !is_finite_point(point) {
        return None;
    }
    let acc = accuracy.max(1e-4);
    let mut best: Option<(usize, f64, Point, f64)> = None;

    for (idx, seg) in path.segments().enumerate() {
        let nearest = seg.nearest(point, acc);
        let d_sq = nearest.distance_sq;
        if !d_sq.is_finite() {
            continue;
        }
        let replace = match best {
            Some((_, _, _, best_sq)) => d_sq < best_sq,
            None => true,
        };
        if replace {
            let pt = seg.eval(nearest.t);
            best = Some((idx, nearest.t, pt, d_sq));
        }
    }

    best.map(|(idx, t, pt, d_sq)| (idx, t, pt, d_sq.sqrt()))
}

/// Returns the inverse affine transform of `transform` if invertible (nonzero determinant).
pub(crate) fn inverse_affine(transform: &Transform2D) -> Option<Affine> {
    let affine = transform.to_affine();
    if affine.determinant().abs() > 1e-12 {
        Some(affine.inverse())
    } else {
        None
    }
}

/// Computes the approximate maximum uniform scale factor of an `Affine` matrix.
pub(crate) fn affine_max_scale(affine: Affine) -> f64 {
    let [a, b, c, d, _, _] = affine.as_coeffs();
    let sx = (a * a + b * b).sqrt();
    let sy = (c * c + d * d).sqrt();
    sx.max(sy)
}

/// Returns the tight axis-aligned bounding box of a single `PathSeg`.
pub(crate) fn path_seg_bbox(seg: PathSeg) -> Rect {
    match seg {
        PathSeg::Line(l) => l.bounding_box(),
        PathSeg::Quad(q) => q.bounding_box(),
        PathSeg::Cubic(c) => c.bounding_box(),
    }
}

/// Intersects two line segments `(a0, a1)` and `(b0, b1)`, returning the intersection point
/// if both parameters lie within `[0.0, 1.0]`.
pub(crate) fn segment_intersection(a0: Point, a1: Point, b0: Point, b1: Point) -> Option<Point> {
    let r = a1 - a0;
    let s = b1 - b0;
    let denom = r.cross(s);
    if denom.abs() <= 1e-9 {
        return None;
    }
    let qp = b0 - a0;
    let t = qp.cross(s) / denom;
    let u = qp.cross(r) / denom;
    if (0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u) {
        Some(a0 + r * t)
    } else {
        None
    }
}
