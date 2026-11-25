use celari_model::elements::TweenConfig;

const EPSILON: f64 = 1e-9;
const MAX_SOLVE_ITERATIONS: usize = 32;

/// Cubic Bézier easing curve `E(u)` with fixed endpoints `P0 = (0, 0)` and `P3 = (1, 1)`
/// and user-configurable control points `P1 = (x1, y1)` and `P2 = (x2, y2)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezierEasing {
    pub p1: [f64; 2],
    pub p2: [f64; 2],
}

impl CubicBezierEasing {
    /// Linear easing (`P1 = (0, 0)`, `P2 = (1, 1)`).
    pub const LINEAR: Self = Self {
        p1: [0.0, 0.0],
        p2: [1.0, 1.0],
    };

    /// Standard ease-in (`P1 = (0.42, 0.0)`, `P2 = (1.0, 1.0)`).
    pub const EASE_IN: Self = Self {
        p1: [0.42, 0.0],
        p2: [1.0, 1.0],
    };

    /// Standard ease-out (`P1 = (0.0, 0.0)`, `P2 = (0.58, 1.0)`).
    pub const EASE_OUT: Self = Self {
        p1: [0.0, 0.0],
        p2: [0.58, 1.0],
    };

    /// Standard ease-in-out (`P1 = (0.42, 0.0)`, `P2 = (0.58, 1.0)`).
    pub const EASE_IN_OUT: Self = Self {
        p1: [0.42, 0.0],
        p2: [0.58, 1.0],
    };

    /// Creates a new cubic Bézier easing curve from control points `p1` and `p2`.
    pub const fn new(p1: [f64; 2], p2: [f64; 2]) -> Self {
        Self { p1, p2 }
    }

    /// Creates an easing curve from a [`TweenConfig`].
    pub const fn from_tween_config(config: &TweenConfig) -> Self {
        Self {
            p1: config.p1,
            p2: config.p2,
        }
    }

    /// Evaluates `E(u)` for normalized progress `u in [0.0, 1.0]`.
    pub fn evaluate(self, u: f64) -> f64 {
        cubic_bezier_ease(self.p1, self.p2, u)
    }
}

impl Default for CubicBezierEasing {
    fn default() -> Self {
        Self::LINEAR
    }
}

/// Evaluates cubic Bézier easing `E(u)` with `P0 = (0, 0)`, `P3 = (1, 1)`,
/// `P1 = p1`, and `P2 = p2`.
///
/// Solves `B_x(t) = u` via safeguarded Newton-Raphson with bisection fallback
/// and returns `B_y(t)`. `y` values are not clamped so overshoot/spring curves
/// are preserved.
pub fn cubic_bezier_ease(p1: [f64; 2], p2: [f64; 2], u: f64) -> f64 {
    if !u.is_finite() || u <= 0.0 {
        return 0.0;
    }
    if u >= 1.0 {
        return 1.0;
    }

    let x1 = p1[0].clamp(0.0, 1.0);
    let y1 = p1[1];
    let x2 = p2[0].clamp(0.0, 1.0);
    let y2 = p2[1];

    // Linear fast-path when control points lie on the diagonal inside [0, 1].
    if (x1 - y1).abs() <= 1e-12 && (x2 - y2).abs() <= 1e-12 {
        return u;
    }

    // Polynomial form B(t) = ((a*t + b)*t + c)*t for P0 = (0,0), P3 = (1,1).
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;

    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;

    let sample_x = |t: f64| ((ax * t + bx) * t + cx) * t;
    let sample_dx = |t: f64| (3.0 * ax * t + 2.0 * bx) * t + cx;
    let sample_y = |t: f64| ((ay * t + by) * t + cy) * t;

    let mut lo = 0.0_f64;
    let mut hi = 1.0_f64;
    let mut t = u;

    for _ in 0..MAX_SOLVE_ITERATIONS {
        let err = sample_x(t) - u;
        if err.abs() <= EPSILON {
            break;
        }
        if err < 0.0 {
            lo = t;
        } else {
            hi = t;
        }

        let dx = sample_dx(t);
        if dx.abs() > 1e-12 {
            let next_t = t - err / dx;
            if next_t > lo && next_t < hi {
                t = next_t;
            } else {
                t = 0.5 * (lo + hi);
            }
        } else {
            t = 0.5 * (lo + hi);
        }

        if (hi - lo) <= EPSILON {
            break;
        }
    }

    sample_y(t)
}
