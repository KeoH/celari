//! Pencil stroke stabilization and cubic Bézier curve fitting.

use std::ops::Range;

use kurbo::{
    BezPath, CurveFitSample, ParamCurveFit, Point, Vec2, fit_to_bezpath, fit_to_bezpath_opt,
};

/// A raw pointer sample emitted during freehand Pencil drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawSample {
    pub x: f64,
    pub y: f64,
    pub time: f64,
}

impl RawSample {
    pub const fn new(x: f64, y: f64, time: f64) -> Self {
        Self { x, y, time }
    }
}

/// Configuration for [`StrokeStabilizer`] and [`stabilize_and_fit`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StabilizerConfig {
    /// Exponential smoothing factor in `0.0..=1.0` (`0.0` = no smoothing, `0.95` = heavy smoothing).
    pub smoothing: f64,
    /// Optional lazy-brush string radius in stage units (`0.0` disables deadzone pulling).
    pub lazy_radius: f64,
    /// Minimum distance between retained stabilized points.
    pub min_distance: f64,
    /// Target Fréchet accuracy passed to `kurbo` curve fitting.
    pub fit_accuracy: f64,
    /// Whether to use `kurbo::fit_to_bezpath_opt` (higher quality, slower on very long paths)
    /// instead of `kurbo::fit_to_bezpath`.
    pub use_optimal_fit: bool,
}

impl Default for StabilizerConfig {
    fn default() -> Self {
        Self {
            smoothing: 0.55,
            lazy_radius: 0.0,
            min_distance: 1.5,
            fit_accuracy: 1.0,
            use_optimal_fit: true,
        }
    }
}

/// Online exponential + lazy-brush stroke stabilizer over raw pointer coordinates.
#[derive(Debug, Clone)]
pub struct StrokeStabilizer {
    config: StabilizerConfig,
    current_pos: Option<Point>,
    last_raw: Option<Point>,
    points: Vec<Point>,
}

impl StrokeStabilizer {
    /// Creates a new stabilizer with the given configuration.
    pub fn new(config: StabilizerConfig) -> Self {
        Self {
            config,
            current_pos: None,
            last_raw: None,
            points: Vec::new(),
        }
    }

    /// Resets all accumulated samples so the stabilizer can be reused for a new stroke.
    pub fn reset(&mut self) {
        self.current_pos = None;
        self.last_raw = None;
        self.points.clear();
    }

    /// Returns the stabilized polyline points collected so far.
    pub fn points(&self) -> &[Point] {
        &self.points
    }

    /// Feeds a raw pointer sample `(x, y)` and returns a new stabilized point if emitted.
    ///
    /// Non-finite coordinates (`NaN` or `Inf`) are ignored safely.
    pub fn push(&mut self, x: f64, y: f64) -> Option<Point> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let raw = Point::new(x, y);
        self.last_raw = Some(raw);

        let Some(prev) = self.current_pos else {
            self.current_pos = Some(raw);
            self.points.push(raw);
            return Some(raw);
        };

        let lazy_radius = if self.config.lazy_radius.is_finite() {
            self.config.lazy_radius.max(0.0)
        } else {
            0.0
        };

        // Lazy-brush string constraint: only pull when cursor leaves the radius around `prev`.
        let target = if lazy_radius > 0.0 {
            let delta = raw - prev;
            let dist = delta.hypot();
            if dist <= lazy_radius {
                return None;
            }
            raw - (delta / dist) * lazy_radius
        } else {
            raw
        };

        let smoothing = if self.config.smoothing.is_finite() {
            self.config.smoothing.clamp(0.0, 0.99)
        } else {
            0.0
        };
        let alpha = 1.0 - smoothing;
        let next = prev + (target - prev) * alpha;
        self.current_pos = Some(next);

        let min_dist = if self.config.min_distance.is_finite() {
            self.config.min_distance.max(0.0)
        } else {
            0.0
        };

        if let Some(&last_emitted) = self.points.last() {
            if last_emitted.distance(next) < min_dist {
                return None;
            }
        }
        self.points.push(next);
        Some(next)
    }

    /// Finalizes the stroke, pulling up toward the final raw pointer position when appropriate,
    /// and returns the stabilized polyline points.
    pub fn finish(&mut self) -> Vec<Point> {
        if self.config.lazy_radius <= 0.0 {
            if let (Some(raw), Some(&last)) = (self.last_raw, self.points.last()) {
                if raw.distance(last) > 1e-4 {
                    self.points.push(raw);
                }
            }
        }
        self.points.clone()
    }

    /// Finalizes the stroke and fits it into a cubic Bézier `kurbo::BezPath`.
    pub fn finish_to_bezpath(&mut self) -> BezPath {
        let pts = self.finish();
        fit_polyline_to_bezpath(&pts, self.config.fit_accuracy, self.config.use_optimal_fit)
    }
}

/// Stabilizes a batch of raw `(x, y)` samples and fits a smooth cubic [`kurbo::BezPath`].
pub fn stabilize_and_fit(samples: &[(f64, f64)], config: &StabilizerConfig) -> BezPath {
    let mut stabilizer = StrokeStabilizer::new(*config);
    for &(x, y) in samples {
        stabilizer.push(x, y);
    }
    stabilizer.finish_to_bezpath()
}

/// Fits a polyline of points into a clean [`kurbo::BezPath`] using `kurbo::fit_to_bezpath_opt`
/// (or `kurbo::fit_to_bezpath` when `optimal` is `false` or the polyline is very long).
pub fn fit_polyline_to_bezpath(points: &[Point], accuracy: f64, optimal: bool) -> BezPath {
    let clean = deduplicate_finite_points(points, 1e-5);
    match clean.len() {
        0 => BezPath::new(),
        1 => {
            let mut p = BezPath::new();
            p.move_to(clean[0]);
            p
        }
        2 => {
            let mut p = BezPath::new();
            p.move_to(clean[0]);
            p.line_to(clean[1]);
            p
        }
        _ => {
            let Some(polyline) = PolylineCurve::new(clean.clone()) else {
                let mut p = BezPath::new();
                p.move_to(clean[0]);
                return p;
            };
            let acc = if accuracy.is_finite() {
                accuracy.clamp(0.05, 100.0)
            } else {
                1.0
            };
            // `fit_to_bezpath_opt` has superlinear cost on huge point counts; fall back above 400 pts.
            if optimal && clean.len() <= 400 {
                fit_to_bezpath_opt(&polyline, acc)
            } else {
                fit_to_bezpath(&polyline, acc)
            }
        }
    }
}

fn deduplicate_finite_points(points: &[Point], min_sep: f64) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    let min_sep_sq = min_sep * min_sep;
    for &p in points {
        if !p.x.is_finite() || !p.y.is_finite() {
            continue;
        }
        if let Some(&prev) = out.last() {
            if prev.distance_squared(p) <= min_sep_sq {
                continue;
            }
        }
        out.push(p);
    }
    out
}

/// Arc-length parameterized polyline implementing [`kurbo::ParamCurveFit`].
struct PolylineCurve {
    points: Vec<Point>,
    params: Vec<f64>,
    tangents: Vec<Vec2>,
}

impl PolylineCurve {
    fn new(points: Vec<Point>) -> Option<Self> {
        if points.len() < 2 {
            return None;
        }
        let mut cum = Vec::with_capacity(points.len());
        cum.push(0.0);
        let mut total_len = 0.0;
        for w in points.windows(2) {
            let d = w[0].distance(w[1]);
            total_len += d;
            cum.push(total_len);
        }
        if !total_len.is_finite() || total_len <= 1e-9 {
            return None;
        }

        let params: Vec<f64> = cum.into_iter().map(|s| (s / total_len).clamp(0.0, 1.0)).collect();
        let mut tangents = Vec::with_capacity(points.len() - 1);
        for i in 0..points.len() - 1 {
            let dt = (params[i + 1] - params[i]).max(1e-12);
            tangents.push((points[i + 1] - points[i]) / dt);
        }

        Some(Self {
            points,
            params,
            tangents,
        })
    }

    fn segment_for_t(&self, t: f64) -> (usize, f64) {
        let t = t.clamp(0.0, 1.0);
        let last_seg = self.points.len() - 2;
        let idx = match self.params.binary_search_by(|u| u.total_cmp(&t)) {
            Ok(i) => i.min(last_seg),
            Err(i) => i.saturating_sub(1).min(last_seg),
        };
        let u0 = self.params[idx];
        let u1 = self.params[idx + 1];
        let denom = (u1 - u0).max(1e-12);
        let local = ((t - u0) / denom).clamp(0.0, 1.0);
        (idx, local)
    }
}

impl ParamCurveFit for PolylineCurve {
    fn sample_pt_tangent(&self, t: f64, sign: f64) -> CurveFitSample {
        let t = t.clamp(0.0, 1.0);
        let last_seg = self.points.len() - 2;

        // Check if `t` lands directly on an interior vertex so we respect `sign`.
        for i in 1..self.points.len() - 1 {
            if (t - self.params[i]).abs() <= 1e-11 {
                let tangent = if sign < 0.0 {
                    self.tangents[i - 1]
                } else {
                    self.tangents[i]
                };
                return CurveFitSample {
                    p: self.points[i],
                    tangent,
                };
            }
        }

        let (idx, local) = self.segment_for_t(t);
        let idx = idx.min(last_seg);
        let p = self.points[idx].lerp(self.points[idx + 1], local);
        CurveFitSample {
            p,
            tangent: self.tangents[idx],
        }
    }

    fn sample_pt_deriv(&self, t: f64) -> (Point, Vec2) {
        let (idx, local) = self.segment_for_t(t);
        let p = self.points[idx].lerp(self.points[idx + 1], local);
        (p, self.tangents[idx])
    }

    fn break_cusp(&self, range: Range<f64>) -> Option<f64> {
        // Only report strictly interior corners to prevent infinite subdivision.
        let eps = 1e-7 * (range.end - range.start).max(1.0);
        let lo = range.start + eps;
        let hi = range.end - eps;
        if lo >= hi {
            return None;
        }

        for i in 1..self.points.len() - 1 {
            let u = self.params[i];
            if u <= lo || u >= hi {
                continue;
            }
            let d0 = self.tangents[i - 1];
            let d1 = self.tangents[i];
            let l0 = d0.hypot();
            let l1 = d1.hypot();
            if l0 > 1e-12 && l1 > 1e-12 {
                let cos_theta = (d0.dot(d1) / (l0 * l1)).clamp(-1.0, 1.0);
                // Break corners sharper than ~45 degrees.
                if cos_theta < 0.707 {
                    return Some(u);
                }
            }
        }
        None
    }
}
