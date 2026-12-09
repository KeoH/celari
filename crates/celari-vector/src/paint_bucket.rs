//! Paint Bucket fill tool (Audit C-02).
//!
//! Supports three tiers of deterministic CPU fill resolution:
//! 1. **Exact Closed Object Recolor**: point-in-closed-shape hit-testing returning the topmost
//!    closed [`VectorShape`] / [`VectorGroup`] under the cursor.
//! 2. **Nearly-Closed Single Shape**: closes an open shape whose endpoints lie within the active
//!    [`GapCloseSize`] threshold and fills it in place.
//! 3. **Multi-Stroke Enclosed Region Flood Fill**: rasterizes visible strokes (with optional
//!    gap-closing bridges) onto a compact deterministic grid, flood-fills the enclosed interior,
//!    traces exact boundary loops, simplifies them with Ramer-Douglas-Peucker, and returns a
//!    closed vector [`BezPath`] ready to insert beneath the enclosing strokes.

use std::collections::{HashMap, VecDeque};

use celari_model::{ElementId, FillStyle, PlanarShapeGraph, VectorGroup};
use kurbo::{BezPath, PathEl, Point, Rect};

use crate::error::VectorError;
use crate::geom::{affine_max_scale, inverse_affine, is_finite_point, is_path_closed, point_in_closed_path};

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

/// Gap-closing threshold preset for Paint Bucket flood-fill and nearly-closed path detection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GapCloseSize {
    None,
    #[default]
    Small,
    Medium,
    Large,
}

impl GapCloseSize {
    /// Maximum gap distance in Stage pixels that will be bridged when filling.
    pub fn max_gap_px(self) -> f64 {
        match self {
            Self::None => 2.5,
            Self::Small => 18.0,
            Self::Medium => 42.0,
            Self::Large => 90.0,
        }
    }

    /// Human-readable Spanish label for UI controls.
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Sin cierre",
            Self::Small => "Pequeño",
            Self::Medium => "Mediano",
            Self::Large => "Grande",
        }
    }
}

/// Resolved action returned by [`resolve_paint_bucket`].
#[derive(Debug, Clone)]
pub enum PaintBucketAction {
    /// Recolor an existing closed shape in place.
    RecolorShape(PaintBucketHit),
    /// Close a nearly-closed open shape and apply the fill in place.
    CloseAndFillShape {
        hit: PaintBucketHit,
        closed_local_path: BezPath,
    },
    /// Create a new filled shape tracing a multi-stroke enclosed region in world space.
    CreateFillRegion {
        world_path: BezPath,
        /// Recommended group index to insert the fill beneath the enclosing strokes.
        insert_index: usize,
    },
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

/// Resolves a Paint Bucket click at `world_point` across `groups` using all three tiers:
/// 1. Existing closed shape recolor
/// 2. Nearly-closed single open shape (within `gap_close`)
/// 3. Multi-stroke enclosed region flood-fill (with optional gap bridging)
pub fn resolve_paint_bucket(
    groups: &[VectorGroup],
    world_point: Point,
    gap_close: GapCloseSize,
) -> Option<PaintBucketAction> {
    if !is_finite_point(world_point) || groups.is_empty() {
        return None;
    }

    // Tier 1: Exact closed shape under cursor.
    if let Some(hit) = find_fill_target(groups, world_point) {
        return Some(PaintBucketAction::RecolorShape(hit));
    }

    // Tier 2: Single open shape whose start/end are within `gap_close` and encloses `world_point`.
    let gap_px = gap_close.max_gap_px();
    for (group_index, group) in groups.iter().enumerate().rev() {
        let Some(inv) = inverse_affine(&group.transform) else {
            continue;
        };
        let scale = affine_max_scale(group.transform.to_affine()).max(1e-4);
        let local_gap = gap_px / scale;
        let local_point = inv * world_point;

        for (shape_index, shape) in group.shapes.iter().enumerate().rev() {
            let path = shape.path.to_kurbo();
            if is_path_closed(&path) {
                continue;
            }
            if let Some((start, end, segs)) = single_open_subpath_endpoints(&path)
                && segs >= 2
                && start.distance(end) <= local_gap
            {
                let mut closed = path;
                closed.close_path();
                if point_in_closed_path(&closed, shape.fill_rule, local_point) {
                    return Some(PaintBucketAction::CloseAndFillShape {
                        hit: PaintBucketHit {
                            group_id: group.id,
                            shape_id: shape.id,
                            group_index,
                            shape_index,
                        },
                        closed_local_path: closed,
                    });
                }
            }
        }
    }

    // Tier 3: Multi-stroke enclosed region flood fill in world space.
    flood_fill_enclosed_region(groups, world_point, gap_close)
}

fn single_open_subpath_endpoints(path: &BezPath) -> Option<(Point, Point, usize)> {
    let mut start: Option<Point> = None;
    let mut current: Option<Point> = None;
    let mut segs = 0usize;
    let mut move_count = 0usize;

    for el in path.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                move_count += 1;
                if move_count > 1 {
                    return None;
                }
                start = Some(p);
                current = Some(p);
            }
            PathEl::LineTo(p) | PathEl::QuadTo(_, p) | PathEl::CurveTo(_, _, p) => {
                current = Some(p);
                segs += 1;
            }
            PathEl::ClosePath => return None,
        }
    }

    Some((start?, current?, segs))
}

struct WorldPolyline {
    points: Vec<Point>,
    closed: bool,
}

fn flatten_groups_to_polylines(groups: &[VectorGroup]) -> (Vec<WorldPolyline>, Option<Rect>) {
    let mut polylines = Vec::new();
    let mut bbox: Option<Rect> = None;

    for group in groups {
        let affine = group.transform.to_affine();
        for shape in &group.shapes {
            let mut world_path = shape.path.to_kurbo();
            world_path.apply_affine(affine);

            let mut cur: Vec<Point> = Vec::new();
            let mut closed = false;
            kurbo::flatten(&world_path, 0.5, |el| match el {
                PathEl::MoveTo(p) => {
                    if cur.len() >= 2 {
                        polylines.push(WorldPolyline {
                            points: std::mem::take(&mut cur),
                            closed,
                        });
                    } else {
                        cur.clear();
                    }
                    closed = false;
                    cur.push(p);
                }
                PathEl::LineTo(p) => {
                    cur.push(p);
                }
                PathEl::ClosePath => {
                    if let Some(&first) = cur.first()
                        && cur.last().is_some_and(|&last| last.distance_squared(first) > 1e-6)
                    {
                        cur.push(first);
                    }
                    closed = true;
                }
                _ => {}
            });
            if cur.len() >= 2 {
                polylines.push(WorldPolyline {
                    points: cur,
                    closed,
                });
            }
        }
    }

    for poly in &polylines {
        for &p in &poly.points {
            if !is_finite_point(p) {
                continue;
            }
            bbox = Some(match bbox {
                Some(r) => r.union_pt(p),
                None => Rect::from_points(p, p),
            });
        }
    }

    (polylines, bbox)
}

fn flood_fill_enclosed_region(
    groups: &[VectorGroup],
    world_point: Point,
    gap_close: GapCloseSize,
) -> Option<PaintBucketAction> {
    let (polylines, Some(bbox)) = flatten_groups_to_polylines(groups) else {
        return None;
    };
    if polylines.is_empty() || !bbox.contains(world_point) {
        return None;
    }

    let max_dim = bbox.width().max(bbox.height()).max(1.0);
    const MAX_GRID: usize = 384;
    const MARGIN: usize = 3;
    let cell_size = (max_dim / (MAX_GRID - MARGIN * 2) as f64).max(0.5);
    let grid_w = ((bbox.width() / cell_size).ceil() as usize + MARGIN * 2 + 1).min(512);
    let grid_h = ((bbox.height() / cell_size).ceil() as usize + MARGIN * 2 + 1).min(512);
    if grid_w < 5 || grid_h < 5 {
        return None;
    }

    let ox = bbox.x0 - MARGIN as f64 * cell_size;
    let oy = bbox.y0 - MARGIN as f64 * cell_size;

    let to_cell = |p: Point| -> (i32, i32) {
        (
            ((p.x - ox) / cell_size).floor() as i32,
            ((p.y - oy) / cell_size).floor() as i32,
        )
    };

    let mut barrier = vec![false; grid_w * grid_h];

    // 1. Rasterize all stroke polylines with supercover lines so 4-connected BFS never leaks.
    for poly in &polylines {
        for seg in poly.points.windows(2) {
            let (x0, y0) = to_cell(seg[0]);
            let (x1, y1) = to_cell(seg[1]);
            rasterize_supercover(&mut barrier, grid_w, grid_h, x0, y0, x1, y1);
        }
    }

    // 2. Bridge small gaps from open endpoints to nearest other stroke/endpoint within threshold.
    if gap_close != GapCloseSize::None {
        let max_gap = gap_close.max_gap_px();
        let max_gap_sq = max_gap * max_gap;
        let mut bridges: Vec<(Point, Point)> = Vec::new();

        for (i, poly) in polylines.iter().enumerate() {
            if poly.closed || poly.points.len() < 2 {
                continue;
            }
            let endpoints = [poly.points[0], *poly.points.last().unwrap()];
            for ep in endpoints {
                let mut best: Option<(f64, Point)> = None;
                for (j, other) in polylines.iter().enumerate() {
                    if i == j {
                        // Allow bridging the two ends of the same open stroke if it has enough length.
                        if other.points.len() >= 4 {
                            let opposite = if ep == poly.points[0] {
                                *poly.points.last().unwrap()
                            } else {
                                poly.points[0]
                            };
                            let d2 = ep.distance_squared(opposite);
                            if d2 <= max_gap_sq && d2 > 1e-6 && best.is_none_or(|(b, _)| d2 < b) {
                                best = Some((d2, opposite));
                            }
                        }
                        continue;
                    }
                    for seg in other.points.windows(2) {
                        let (q, d2) = nearest_point_on_segment(ep, seg[0], seg[1]);
                        if d2 <= max_gap_sq && best.is_none_or(|(b, _)| d2 < b) {
                            best = Some((d2, q));
                        }
                    }
                }
                if let Some((_, target)) = best {
                    bridges.push((ep, target));
                }
            }
        }

        for (a, b) in bridges {
            let (x0, y0) = to_cell(a);
            let (x1, y1) = to_cell(b);
            rasterize_supercover(&mut barrier, grid_w, grid_h, x0, y0, x1, y1);
        }
    }

    // 3. 4-connected BFS flood fill from `world_point`.
    let (sx, sy) = to_cell(world_point);
    if sx <= 0 || sy <= 0 || sx >= (grid_w as i32 - 1) || sy >= (grid_h as i32 - 1) {
        return None;
    }
    let start_idx = sy as usize * grid_w + sx as usize;
    if barrier[start_idx] {
        return None;
    }

    let mut filled = vec![false; grid_w * grid_h];
    let mut queue = VecDeque::new();
    filled[start_idx] = true;
    queue.push_back((sx as usize, sy as usize));
    let mut filled_count = 0usize;

    while let Some((x, y)) = queue.pop_front() {
        filled_count += 1;
        if x == 0 || y == 0 || x == grid_w - 1 || y == grid_h - 1 {
            // Reached the exterior boundary => region is NOT enclosed.
            return None;
        }
        let neighbors = [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)];
        for (nx, ny) in neighbors {
            let nidx = ny * grid_w + nx;
            if !barrier[nidx] && !filled[nidx] {
                filled[nidx] = true;
                queue.push_back((nx, ny));
            }
        }
    }

    if filled_count < 4 {
        return None;
    }

    // 4. Extract exact closed boundary loops on the dual vertex grid, simplify, and build BezPath.
    let loops = extract_boundary_loops(&filled, grid_w, grid_h);
    if loops.is_empty() {
        return None;
    }

    let rdp_epsilon = cell_size * 1.15;
    let mut world_path = BezPath::new();
    for raw_loop in loops {
        let world_pts: Vec<Point> = raw_loop
            .into_iter()
            .map(|(vx, vy)| Point::new(ox + vx as f64 * cell_size, oy + vy as f64 * cell_size))
            .collect();
        let simplified = simplify_closed_ring(&world_pts, rdp_epsilon);
        if simplified.len() < 3 {
            continue;
        }
        world_path.move_to(simplified[0]);
        for &p in &simplified[1..] {
            world_path.line_to(p);
        }
        world_path.close_path();
    }

    if world_path.elements().is_empty() {
        return None;
    }

    Some(PaintBucketAction::CreateFillRegion {
        world_path,
        insert_index: 0,
    })
}

fn nearest_point_on_segment(p: Point, a: Point, b: Point) -> (Point, f64) {
    let ab = b - a;
    let len_sq = ab.hypot2();
    if len_sq <= 1e-12 {
        return (a, p.distance_squared(a));
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    let proj = a + ab * t;
    (proj, p.distance_squared(proj))
}

/// Supercover Bresenham line rasterization: guarantees 4-connected barrier continuity.
fn rasterize_supercover(
    grid: &mut [bool],
    w: usize,
    h: usize,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
) {
    let mut set = |x: i32, y: i32| {
        if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
            grid[y as usize * w + x as usize] = true;
        }
    };

    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut x = x0;
    let mut y = y0;
    let mut err = dx - dy;

    set(x, y);
    while x != x1 || y != y1 {
        let e2 = 2 * err;
        let step_x = e2 > -dy;
        let step_y = e2 < dx;
        if step_x && step_y {
            // Mark one orthogonal neighbor before taking the diagonal step to prevent 4-connected leaks.
            set(x + sx, y);
            err -= dy;
            err += dx;
            x += sx;
            y += sy;
        } else if step_x {
            err -= dy;
            x += sx;
        } else if step_y {
            err += dx;
            y += sy;
        }
        set(x, y);
    }
}

/// Extracts all closed boundary loops of a 4-connected filled pixel mask via directed edge walking.
fn extract_boundary_loops(filled: &[bool], w: usize, h: usize) -> Vec<Vec<(usize, usize)>> {
    let is_filled = |x: i32, y: i32| -> bool {
        if x < 0 || y < 0 || (x as usize) >= w || (y as usize) >= h {
            return false;
        }
        filled[y as usize * w + x as usize]
    };

    let mut outgoing: HashMap<(usize, usize), Vec<(usize, usize)>> = HashMap::new();
    for y in 0..h {
        for x in 0..w {
            if !filled[y * w + x] {
                continue;
            }
            let xi = x as i32;
            let yi = y as i32;
            if !is_filled(xi, yi - 1) {
                outgoing.entry((x, y)).or_default().push((x + 1, y));
            }
            if !is_filled(xi + 1, yi) {
                outgoing.entry((x + 1, y)).or_default().push((x + 1, y + 1));
            }
            if !is_filled(xi, yi + 1) {
                outgoing.entry((x + 1, y + 1)).or_default().push((x, y + 1));
            }
            if !is_filled(xi - 1, yi) {
                outgoing.entry((x, y + 1)).or_default().push((x, y));
            }
        }
    }

    let mut loops = Vec::new();
    let mut keys: Vec<(usize, usize)> = outgoing.keys().copied().collect();
    keys.sort_unstable();

    for start in keys {
        while let Some(next_first) = outgoing.get_mut(&start).and_then(|v| v.pop()) {
            let mut ring = vec![start];
            let mut prev = start;
            let mut cur = next_first;

            while cur != start {
                ring.push(cur);
                let dx = cur.0 as i32 - prev.0 as i32;
                let dy = cur.1 as i32 - prev.1 as i32;
                let Some(cands) = outgoing.get_mut(&cur) else {
                    break;
                };
                if cands.is_empty() {
                    break;
                }
                let pick_idx = if cands.len() == 1 {
                    0
                } else {
                    // Prefer right turn in Y-down coordinates: (-dy, dx).
                    let right_dir = (-dy, dx);
                    cands
                        .iter()
                        .position(|&cand| {
                            (cand.0 as i32 - cur.0 as i32, cand.1 as i32 - cur.1 as i32)
                                == right_dir
                        })
                        .unwrap_or(0)
                };
                let next = cands.swap_remove(pick_idx);
                prev = cur;
                cur = next;
            }

            if ring.len() >= 3 {
                loops.push(ring);
            }
        }
    }

    loops
}

fn simplify_closed_ring(pts: &[Point], epsilon: f64) -> Vec<Point> {
    if pts.len() <= 4 {
        return pts.to_vec();
    }
    // Split ring at two farthest points so Ramer-Douglas-Peucker simplifies both halves cleanly.
    let mut farthest_idx = 1usize;
    let mut best_d2 = -1.0;
    for (i, &p) in pts.iter().enumerate().skip(1) {
        let d2 = pts[0].distance_squared(p);
        if d2 > best_d2 {
            best_d2 = d2;
            farthest_idx = i;
        }
    }
    let mut half1 = rdp(&pts[0..=farthest_idx], epsilon);
    let mut second_slice = Vec::with_capacity(pts.len() - farthest_idx + 1);
    second_slice.extend_from_slice(&pts[farthest_idx..]);
    second_slice.push(pts[0]);
    let half2 = rdp(&second_slice, epsilon);

    // Combine without duplicating the seam endpoints.
    half1.pop();
    half1.extend_from_slice(&half2[..half2.len().saturating_sub(1)]);
    half1
}

fn rdp(pts: &[Point], epsilon: f64) -> Vec<Point> {
    if pts.len() <= 2 {
        return pts.to_vec();
    }
    let first = pts[0];
    let last = *pts.last().unwrap();
    let eps_sq = epsilon * epsilon;

    let mut max_d2 = -1.0;
    let mut split_idx = 0usize;
    for (i, &p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let (_, d2) = nearest_point_on_segment(p, first, last);
        if d2 > max_d2 {
            max_d2 = d2;
            split_idx = i;
        }
    }

    if max_d2 > eps_sq {
        let mut left = rdp(&pts[..=split_idx], epsilon);
        let right = rdp(&pts[split_idx..], epsilon);
        left.pop();
        left.extend(right);
        left
    } else {
        vec![first, last]
    }
}
