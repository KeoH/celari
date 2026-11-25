//! Direct curve deformation (RF-03: Flash black-arrow edge dragging) and
//! nearest-segment hit-testing.

use kurbo::{BezPath, CubicBez, Line, ParamCurve, PathEl, PathSeg, Point, QuadBez, Vec2};

use crate::error::VectorError;
use crate::geom::{closest_on_path, is_finite_point};

/// Hit-test result identifying the closest segment and parametric position on a [`kurbo::BezPath`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathHit {
    /// Zero-based index of the segment as yielded by `path.segments()`.
    pub segment_index: usize,
    /// Parameter `t in 0.0..=1.0` along the hit segment.
    pub t: f64,
    /// Closest point on the curve.
    pub closest_point: Point,
    /// Euclidean distance from the query point to `closest_point`.
    pub distance: f64,
}

/// Options controlling how [`deform_path_segment`] promotes and adjusts Bézier segments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveDragOptions {
    /// If `true`, dragging a `LineTo` segment promotes it to a cubic `CurveTo`
    /// (via degree elevation from the deformed quadratic) rather than a `QuadTo`.
    pub promote_line_to_cubic: bool,
    /// Minimum interior clamping bound for `t` so drags very close to an anchored endpoint
    /// do not send control points to infinity.
    pub endpoint_clamp: f64,
}

impl Default for CurveDragOptions {
    fn default() -> Self {
        Self {
            promote_line_to_cubic: false,
            endpoint_clamp: 0.1,
        }
    }
}

/// Finds the closest segment on `path` to `point`.
pub fn closest_segment_on_path(path: &BezPath, point: Point, accuracy: f64) -> Option<PathHit> {
    let (segment_index, t, closest_point, distance) = closest_on_path(path, point, accuracy)?;
    Some(PathHit {
        segment_index,
        t,
        closest_point,
        distance,
    })
}

/// Deforms segment `segment_index` of `path` at parameter `t in 0.0..=1.0` by `delta = (dx, dy)`
/// while keeping segment endpoints anchored.
///
/// - `LineTo` is automatically promoted to `QuadTo` (or `CurveTo` if
///   `options.promote_line_to_cubic` is `true`).
/// - `QuadTo` adjusts its single control point by `delta / (2 * t * (1 - t))`.
/// - `CurveTo` distributes the displacement smoothly between `p1` and `p2` proportional to
///   their Bernstein basis weights `3(1-t)^2 t` and `3(1-t) t^2` (minimum-norm shift).
/// - Closing `ClosePath` segments (when `current != subpath_start`) are promoted cleanly while
///   preserving path closure.
pub fn deform_path_segment(
    path: &BezPath,
    segment_index: usize,
    t: f64,
    delta: Vec2,
    options: CurveDragOptions,
) -> Result<BezPath, VectorError> {
    if !t.is_finite() || !(0.0..=1.0).contains(&t) {
        return Err(VectorError::InvalidParameter(t));
    }
    if !delta.x.is_finite() || !delta.y.is_finite() {
        return Err(VectorError::InvalidInput(
            "drag delta must have finite coordinates".into(),
        ));
    }

    let seg_count = path.segments().count();
    if segment_index >= seg_count {
        return Err(VectorError::InvalidSegmentIndex {
            index: segment_index,
            count: seg_count,
        });
    }

    let clamp = options.endpoint_clamp.clamp(0.01, 0.45);
    let t_eff = t.clamp(clamp, 1.0 - clamp);

    let elements = path.elements();
    let mut out = BezPath::new();
    let mut subpath_start = Point::ZERO;
    let mut cur = Point::ZERO;
    let mut current_seg_idx = 0usize;

    for &el in elements {
        match el {
            PathEl::MoveTo(p) => {
                if !is_finite_point(p) {
                    return Err(VectorError::InvalidInput(
                        "path contains non-finite MoveTo point".into(),
                    ));
                }
                subpath_start = p;
                cur = p;
                out.push(el);
            }
            PathEl::LineTo(p1) => {
                if current_seg_idx == segment_index {
                    let deformed = deform_line(
                        Line::new(cur, p1),
                        t_eff,
                        delta,
                        options.promote_line_to_cubic,
                    );
                    out.push(deformed);
                } else {
                    out.push(el);
                }
                cur = p1;
                current_seg_idx += 1;
            }
            PathEl::QuadTo(p1, p2) => {
                if current_seg_idx == segment_index {
                    let q = deform_quad(QuadBez::new(cur, p1, p2), t_eff, delta);
                    out.quad_to(q.p1, q.p2);
                } else {
                    out.push(el);
                }
                cur = p2;
                current_seg_idx += 1;
            }
            PathEl::CurveTo(p1, p2, p3) => {
                if current_seg_idx == segment_index {
                    let c = deform_cubic(CubicBez::new(cur, p1, p2, p3), t_eff, delta);
                    out.curve_to(c.p1, c.p2, c.p3);
                } else {
                    out.push(el);
                }
                cur = p3;
                current_seg_idx += 1;
            }
            PathEl::ClosePath => {
                if cur != subpath_start {
                    if current_seg_idx == segment_index {
                        let deformed = deform_line(
                            Line::new(cur, subpath_start),
                            t_eff,
                            delta,
                            options.promote_line_to_cubic,
                        );
                        out.push(deformed);
                    }
                    cur = subpath_start;
                    current_seg_idx += 1;
                }
                out.close_path();
            }
        }
    }

    Ok(out)
}

fn deform_line(line: Line, t: f64, delta: Vec2, to_cubic: bool) -> PathEl {
    let mid_ctrl = line.p0.lerp(line.p1, 0.5);
    let weight = 2.0 * (1.0 - t) * t;
    let q1 = mid_ctrl + delta / weight;
    if to_cubic {
        // Exact degree elevation of quadratic (p0, q1, p2) -> cubic (p0, c1, c2, p2).
        let c1 = line.p0.lerp(q1, 2.0 / 3.0);
        let c2 = line.p1.lerp(q1, 2.0 / 3.0);
        PathEl::CurveTo(c1, c2, line.p1)
    } else {
        PathEl::QuadTo(q1, line.p1)
    }
}

fn deform_quad(quad: QuadBez, t: f64, delta: Vec2) -> QuadBez {
    let weight = 2.0 * (1.0 - t) * t;
    let p1 = quad.p1 + delta / weight;
    QuadBez::new(quad.p0, p1, quad.p2)
}

fn deform_cubic(cubic: CubicBez, t: f64, delta: Vec2) -> CubicBez {
    let omt = 1.0 - t;
    let b1 = 3.0 * omt * omt * t;
    let b2 = 3.0 * omt * t * t;
    let denom = b1 * b1 + b2 * b2;
    if denom <= 1e-12 {
        return cubic;
    }
    let scale = delta / denom;
    let p1 = cubic.p1 + scale * b1;
    let p2 = cubic.p2 + scale * b2;
    CubicBez::new(cubic.p0, p1, p2, cubic.p3)
}

/// Evaluates the point at `t` on segment `segment_index` of `path`.
pub fn eval_segment_at(path: &BezPath, segment_index: usize, t: f64) -> Option<Point> {
    if !t.is_finite() || !(0.0..=1.0).contains(&t) {
        return None;
    }
    let seg: PathSeg = path.segments().nth(segment_index)?;
    Some(seg.eval(t))
}
