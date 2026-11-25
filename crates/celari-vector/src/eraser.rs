//! Vector Eraser tool (RF-05).
//!
//! Supports [`EraserMode::Normal`], [`EraserMode::FillsOnly`], and [`EraserMode::StrokesOnly`]
//! across [`VectorShape`]s and [`VectorGroup`]s, splitting stroked paths at exact intersection
//! parameters and clearing or removing intersected fills and strokes.

use celari_model::{ElementId, SerializableBezPath, VectorGroup, VectorShape};
use kurbo::{BezPath, Line, ParamCurve, ParamCurveArclen, ParamCurveNearest, PathSeg, Point, Rect, Shape};

use crate::geom::{affine_max_scale, is_finite_point, path_seg_bbox, point_in_closed_path};

/// Vector eraser mode matching Flash's eraser options (RF-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EraserMode {
    /// Erases both strokes (splitting paths) and fills (removing intersected filled shapes).
    #[default]
    Normal,
    /// Erases only fills; leaves strokes untouched.
    FillsOnly,
    /// Erases only strokes; leaves fills untouched.
    StrokesOnly,
}

/// Eraser geometry represented by a polyline stroke and circular tip radius.
#[derive(Debug, Clone, PartialEq)]
pub struct EraserStroke {
    /// Centerline points of the eraser brush in world coordinates.
    pub points: Vec<Point>,
    /// Radius of the circular eraser tip in world coordinates.
    pub radius: f64,
}

impl EraserStroke {
    /// Creates an eraser stroke from a sequence of world-space points and tip radius.
    pub fn new(points: Vec<Point>, radius: f64) -> Self {
        Self { points, radius }
    }

    /// Creates a single-circle eraser at `center` with `radius`.
    pub fn circle(center: Point, radius: f64) -> Self {
        Self {
            points: vec![center],
            radius,
        }
    }

    fn sanitized_points(&self) -> Vec<Point> {
        let mut out: Vec<Point> = Vec::with_capacity(self.points.len());
        for &p in &self.points {
            if is_finite_point(p) {
                if let Some(&last) = out.last() {
                    if last.distance_squared(p) <= 1e-10 {
                        continue;
                    }
                }
                out.push(p);
            }
        }
        out
    }

    fn effective_radius(&self) -> f64 {
        if self.radius.is_finite() {
            self.radius.max(0.0)
        } else {
            0.0
        }
    }
}

/// Summary of modifications applied by an erase operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EraseReport {
    /// Shapes completely removed.
    pub shapes_removed: usize,
    /// Shapes whose stroke path was split into multiple fragments.
    pub shapes_split: usize,
    /// Shapes whose fill was cleared while keeping their stroke.
    pub fills_cleared: usize,
    /// Shapes whose stroke was cleared or split off while keeping their fill.
    pub strokes_cleared: usize,
    /// Empty groups after erasing.
    pub groups_emptied: usize,
}

impl EraseReport {
    pub fn changed(&self) -> bool {
        self.shapes_removed > 0
            || self.shapes_split > 0
            || self.fills_cleared > 0
            || self.strokes_cleared > 0
    }
}

/// Erases with a single circular eraser tip across a slice of [`VectorGroup`]s, removing any
/// groups that become empty.
pub fn erase_circle_from_groups(
    groups: &mut Vec<VectorGroup>,
    center: Point,
    radius: f64,
    mode: EraserMode,
) -> EraseReport {
    erase_stroke_from_groups(groups, &EraserStroke::circle(center, radius), mode)
}

/// Erases along `eraser` across a slice of [`VectorGroup`]s in `mode`, removing any groups
/// that become empty.
pub fn erase_stroke_from_groups(
    groups: &mut Vec<VectorGroup>,
    eraser: &EraserStroke,
    mode: EraserMode,
) -> EraseReport {
    let mut total = EraseReport::default();
    let pts = eraser.sanitized_points();
    let radius = eraser.effective_radius();
    if pts.is_empty() || radius <= 0.0 {
        return total;
    }
    let query = PreparedEraser::new(&pts, radius);

    groups.retain_mut(|group| {
        let rep = erase_prepared_from_group(group, &query, mode);
        total.shapes_removed += rep.shapes_removed;
        total.shapes_split += rep.shapes_split;
        total.fills_cleared += rep.fills_cleared;
        total.strokes_cleared += rep.strokes_cleared;
        if group.shapes.is_empty() {
            total.groups_emptied += 1;
            false
        } else {
            true
        }
    });

    total
}

/// Erases along `eraser` inside a single [`VectorGroup`].
pub fn erase_stroke_from_group(
    group: &mut VectorGroup,
    eraser: &EraserStroke,
    mode: EraserMode,
) -> EraseReport {
    let pts = eraser.sanitized_points();
    let radius = eraser.effective_radius();
    if pts.is_empty() || radius <= 0.0 {
        return EraseReport::default();
    }
    let query = PreparedEraser::new(&pts, radius);
    erase_prepared_from_group(group, &query, mode)
}

struct PreparedEraser<'a> {
    points: &'a [Point],
    radius: f64,
    bbox: Rect,
}

impl<'a> PreparedEraser<'a> {
    fn new(points: &'a [Point], radius: f64) -> Self {
        let mut x0 = f64::INFINITY;
        let mut y0 = f64::INFINITY;
        let mut x1 = f64::NEG_INFINITY;
        let mut y1 = f64::NEG_INFINITY;
        for &p in points {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        let bbox = Rect::new(x0 - radius, y0 - radius, x1 + radius, y1 + radius);
        Self {
            points,
            radius,
            bbox,
        }
    }

    fn dist_to_point_sq(&self, p: Point) -> f64 {
        if self.points.len() == 1 {
            return self.points[0].distance_squared(p);
        }
        let mut best_sq = f64::INFINITY;
        for w in self.points.windows(2) {
            let line = Line::new(w[0], w[1]);
            let d_sq = line.nearest(p, 1e-4).distance_sq;
            if d_sq < best_sq {
                best_sq = d_sq;
            }
        }
        best_sq
    }

    fn hits_filled_shape(&self, world_path: &BezPath, fill_rule: celari_model::FillRule) -> bool {
        let path_bbox = world_path.bounding_box();
        if !rects_intersect(path_bbox, self.bbox) {
            return false;
        }

        // Check dense samples along the eraser centerline for interior containment.
        let step = (self.radius * 0.5).max(1.0);
        for &p in self.points {
            if point_in_closed_path(world_path, fill_rule, p) {
                return true;
            }
        }
        for w in self.points.windows(2) {
            let len = w[0].distance(w[1]);
            let steps = (len / step).ceil() as usize;
            if steps > 1 {
                for i in 1..steps {
                    let t = i as f64 / steps as f64;
                    let pt = w[0].lerp(w[1], t);
                    if point_in_closed_path(world_path, fill_rule, pt) {
                        return true;
                    }
                }
            }
        }

        // Also check whether the eraser disk overlaps the shape's boundary.
        let r_sq = self.radius * self.radius;
        for seg in world_path.segments() {
            let expanded = expand_rect(path_seg_bbox(seg), self.radius);
            if !rects_intersect(expanded, self.bbox) {
                continue;
            }
            for &p in self.points {
                if seg.nearest(p, 0.1).distance_sq <= r_sq {
                    return true;
                }
            }
            for w in self.points.windows(2) {
                if segment_intersects_eraser_seg(seg, Line::new(w[0], w[1]), self.radius) {
                    return true;
                }
            }
        }

        false
    }

    fn hits_stroke_path(&self, world_path: &BezPath, stroke_half_width: f64) -> bool {
        let pad = self.radius + stroke_half_width;
        let path_bbox = expand_rect(world_path.bounding_box(), stroke_half_width);
        if !rects_intersect(path_bbox, self.bbox) {
            return false;
        }
        let pad_sq = pad * pad;
        for seg in world_path.segments() {
            if self.points.len() == 1 {
                if seg.nearest(self.points[0], 0.1).distance_sq <= pad_sq {
                    return true;
                }
            } else {
                for w in self.points.windows(2) {
                    if segment_intersects_eraser_seg(seg, Line::new(w[0], w[1]), pad) {
                        return true;
                    }
                }
            }
        }
        false
    }
}

fn erase_prepared_from_group(
    group: &mut VectorGroup,
    eraser: &PreparedEraser<'_>,
    mode: EraserMode,
) -> EraseReport {
    let mut report = EraseReport::default();
    let affine = group.transform.to_affine();
    let scale = affine_max_scale(affine);
    let old_shapes = std::mem::take(&mut group.shapes);
    let mut new_shapes = Vec::with_capacity(old_shapes.len());

    for mut shape in old_shapes {
        let local_path = shape.path.to_kurbo();
        let mut world_path = local_path.clone();
        world_path.apply_affine(affine);
        let stroke_half_w = shape
            .stroke
            .as_ref()
            .map(|s| 0.5 * s.width.max(0.0) * scale)
            .unwrap_or(0.0);

        match mode {
            EraserMode::FillsOnly => {
                if shape.fill.is_some() && eraser.hits_filled_shape(&world_path, shape.fill_rule) {
                    if shape.stroke.is_some() {
                        shape.fill = None;
                        report.fills_cleared += 1;
                        new_shapes.push(shape);
                    } else {
                        report.shapes_removed += 1;
                    }
                } else {
                    new_shapes.push(shape);
                }
            }
            EraserMode::StrokesOnly => {
                if shape.stroke.is_none() || !eraser.hits_stroke_path(&world_path, stroke_half_w) {
                    new_shapes.push(shape);
                    continue;
                }
                let pieces = split_path_outside_eraser(
                    &local_path,
                    &world_path,
                    eraser,
                    eraser.radius + stroke_half_w,
                );
                if shape.fill.is_some() {
                    // Keep filled region intact without stroke, and emit remaining stroke pieces.
                    let stroke_style = shape.stroke.take();
                    report.strokes_cleared += 1;
                    new_shapes.push(shape);
                    for piece in pieces {
                        new_shapes.push(VectorShape {
                            id: ElementId::new(),
                            path: SerializableBezPath::from(piece),
                            fill: None,
                            stroke: stroke_style.clone(),
                            fill_rule: Default::default(),
                        });
                    }
                } else if pieces.is_empty() {
                    report.shapes_removed += 1;
                } else {
                    if pieces.len() > 1 {
                        report.shapes_split += 1;
                    } else {
                        report.strokes_cleared += 1;
                    }
                    push_split_shapes(&mut new_shapes, &shape, pieces);
                }
            }
            EraserMode::Normal => {
                if shape.fill.is_some() {
                    if eraser.hits_filled_shape(&world_path, shape.fill_rule)
                        || (shape.stroke.is_some()
                            && eraser.hits_stroke_path(&world_path, stroke_half_w))
                    {
                        report.shapes_removed += 1;
                    } else {
                        new_shapes.push(shape);
                    }
                } else if shape.stroke.is_some() {
                    if !eraser.hits_stroke_path(&world_path, stroke_half_w) {
                        new_shapes.push(shape);
                        continue;
                    }
                    let pieces = split_path_outside_eraser(
                        &local_path,
                        &world_path,
                        eraser,
                        eraser.radius + stroke_half_w,
                    );
                    if pieces.is_empty() {
                        report.shapes_removed += 1;
                    } else {
                        if pieces.len() > 1 {
                            report.shapes_split += 1;
                        } else {
                            report.strokes_cleared += 1;
                        }
                        push_split_shapes(&mut new_shapes, &shape, pieces);
                    }
                } else {
                    new_shapes.push(shape);
                }
            }
        }
    }

    group.shapes = new_shapes;
    report
}

fn push_split_shapes(out: &mut Vec<VectorShape>, template: &VectorShape, pieces: Vec<BezPath>) {
    for (idx, piece) in pieces.into_iter().enumerate() {
        let id = if idx == 0 {
            template.id
        } else {
            ElementId::new()
        };
        out.push(VectorShape {
            id,
            path: SerializableBezPath::from(piece),
            fill: None,
            stroke: template.stroke.clone(),
            fill_rule: template.fill_rule,
        });
    }
}

/// Splits `local_path` into continuous subpaths lying outside `eraser` (tested in world space).
fn split_path_outside_eraser(
    local_path: &BezPath,
    world_path: &BezPath,
    eraser: &PreparedEraser<'_>,
    eff_radius: f64,
) -> Vec<BezPath> {
    let eff_sq = eff_radius * eff_radius;
    let local_segs: Vec<PathSeg> = local_path.segments().collect();
    let world_segs: Vec<PathSeg> = world_path.segments().collect();
    let count = local_segs.len().min(world_segs.len());

    let mut pieces: Vec<BezPath> = Vec::new();
    let mut current_piece: Option<BezPath> = None;
    let mut current_end: Option<Point> = None;

    for i in 0..count {
        let lseg = local_segs[i];
        let wseg = world_segs[i];

        let intervals = outside_intervals_for_segment(wseg, eraser, eff_radius, eff_sq);
        for (t0, t1) in intervals {
            if t1 - t0 <= 1e-5 {
                continue;
            }
            let sub = if t0 <= 1e-6 && t1 >= 1.0 - 1e-6 {
                lseg
            } else {
                lseg.subsegment(t0..t1)
            };
            let start = sub.start();
            let end = sub.end();

            let contiguous = current_end
                .map(|prev| prev.distance_squared(start) <= 1e-6)
                .unwrap_or(false);

            if !contiguous {
                if let Some(done) = current_piece.take() {
                    pieces.push(done);
                }
                let mut fresh = BezPath::new();
                fresh.move_to(start);
                current_piece = Some(fresh);
            }

            if let Some(ref mut path) = current_piece {
                push_path_seg(path, sub);
                current_end = Some(end);
            }
        }
    }

    if let Some(done) = current_piece {
        pieces.push(done);
    }
    pieces
}

fn push_path_seg(path: &mut BezPath, seg: PathSeg) {
    match seg {
        PathSeg::Line(l) => path.line_to(l.p1),
        PathSeg::Quad(q) => path.quad_to(q.p1, q.p2),
        PathSeg::Cubic(c) => path.curve_to(c.p1, c.p2, c.p3),
    }
}

fn outside_intervals_for_segment(
    wseg: PathSeg,
    eraser: &PreparedEraser<'_>,
    eff_radius: f64,
    eff_sq: f64,
) -> Vec<(f64, f64)> {
    let seg_box = expand_rect(path_seg_bbox(wseg), eff_radius);
    if !rects_intersect(seg_box, eraser.bbox) {
        return vec![(0.0, 1.0)];
    }

    let len = wseg.arclen(0.5).max(1.0);
    let step_len = (eff_radius * 0.25).max(0.5);
    let n = ((len / step_len).ceil() as usize).clamp(16, 128);

    let mut samples_t = Vec::with_capacity(n + 1);
    let mut inside = Vec::with_capacity(n + 1);
    for j in 0..=n {
        let t = j as f64 / n as f64;
        let pt = wseg.eval(t);
        samples_t.push(t);
        inside.push(eraser.dist_to_point_sq(pt) <= eff_sq);
    }

    let mut intervals = Vec::new();
    let mut out_start: Option<f64> = if !inside[0] { Some(0.0) } else { None };

    for j in 0..n {
        let t0 = samples_t[j];
        let t1 = samples_t[j + 1];
        match (inside[j], inside[j + 1]) {
            (false, true) => {
                // Transition outside -> inside: bisect for exit of outside region.
                let edge = bisect_transition(wseg, eraser, eff_sq, t0, t1, false);
                if let Some(start) = out_start.take() {
                    if edge > start + 1e-5 {
                        intervals.push((start, edge));
                    }
                }
            }
            (true, false) => {
                // Transition inside -> outside: bisect for entry into outside region.
                let edge = bisect_transition(wseg, eraser, eff_sq, t0, t1, true);
                out_start = Some(edge);
            }
            _ => {}
        }
    }

    if let Some(start) = out_start {
        if 1.0 > start + 1e-5 {
            intervals.push((start, 1.0));
        }
    }

    intervals
}

fn bisect_transition(
    wseg: PathSeg,
    eraser: &PreparedEraser<'_>,
    eff_sq: f64,
    mut a: f64,
    mut b: f64,
    a_is_inside: bool,
) -> f64 {
    for _ in 0..12 {
        let mid = 0.5 * (a + b);
        let mid_inside = eraser.dist_to_point_sq(wseg.eval(mid)) <= eff_sq;
        if mid_inside == a_is_inside {
            a = mid;
        } else {
            b = mid;
        }
    }
    0.5 * (a + b)
}

fn segment_intersects_eraser_seg(seg: PathSeg, eraser_seg: Line, threshold: f64) -> bool {
    let seg_box = expand_rect(path_seg_bbox(seg), threshold);
    let e_box = expand_rect(eraser_seg.bounding_box(), threshold);
    if !rects_intersect(seg_box, e_box) {
        return false;
    }

    let thr_sq = threshold * threshold;
    // Check endpoints and sampled points along the shorter/both segments.
    let e_len = eraser_seg.p0.distance(eraser_seg.p1);
    let steps = ((e_len / (threshold * 0.5).max(0.5)).ceil() as usize).clamp(2, 64);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let pt = eraser_seg.eval(t);
        if seg.nearest(pt, 0.1).distance_sq <= thr_sq {
            return true;
        }
    }
    let s_len = seg.arclen(0.5);
    let s_steps = ((s_len / (threshold * 0.5).max(0.5)).ceil() as usize).clamp(2, 64);
    for i in 0..=s_steps {
        let t = i as f64 / s_steps as f64;
        let pt = seg.eval(t);
        if eraser_seg.nearest(pt, 0.1).distance_sq <= thr_sq {
            return true;
        }
    }
    false
}

#[inline]
fn rects_intersect(a: Rect, b: Rect) -> bool {
    a.x0 <= b.x1 && a.x1 >= b.x0 && a.y0 <= b.y1 && a.y1 >= b.y0
}

#[inline]
fn expand_rect(r: Rect, pad: f64) -> Rect {
    Rect::new(r.x0 - pad, r.y0 - pad, r.x1 + pad, r.y1 + pad)
}
