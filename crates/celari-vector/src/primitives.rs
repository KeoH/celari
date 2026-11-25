//! Clean `kurbo::BezPath` generators for vector drawing primitives.

use kurbo::{BezPath, Ellipse, Line, Point, Rect, RoundedRect, RoundedRectRadii, Shape, Vec2};

use crate::error::VectorError;
use crate::geom::is_finite_point;

/// Generates a closed [`kurbo::BezPath`] for a rectangle with an optional uniform corner radius.
///
/// When `corner_radius <= 0.0`, generates sharp 90-degree corners (`MoveTo` + 3 `LineTo` + `ClosePath`).
/// When `corner_radius > 0.0`, clamps the radius to half the shorter side and emits rounded corners.
pub fn rect_path(rect: Rect, corner_radius: f64) -> Result<BezPath, VectorError> {
    if !rect.x0.is_finite()
        || !rect.y0.is_finite()
        || !rect.x1.is_finite()
        || !rect.y1.is_finite()
        || !corner_radius.is_finite()
    {
        return Err(VectorError::InvalidInput(
            "rectangle coordinates and corner radius must be finite".into(),
        ));
    }

    let normalized = Rect::new(
        rect.x0.min(rect.x1),
        rect.y0.min(rect.y1),
        rect.x0.max(rect.x1),
        rect.y0.max(rect.y1),
    );
    let max_r = 0.5 * normalized.width().min(normalized.height());
    let r = corner_radius.max(0.0).min(max_r);

    if r <= 1e-9 {
        Ok(normalized.to_path(0.1))
    } else {
        Ok(RoundedRect::from_rect(normalized, r).to_path(0.1))
    }
}

/// Generates a closed [`kurbo::BezPath`] for a rectangle with independent per-corner radii.
pub fn rounded_rect_path(rect: Rect, radii: RoundedRectRadii) -> Result<BezPath, VectorError> {
    if !rect.x0.is_finite()
        || !rect.y0.is_finite()
        || !rect.x1.is_finite()
        || !rect.y1.is_finite()
        || !radii.top_left.is_finite()
        || !radii.top_right.is_finite()
        || !radii.bottom_right.is_finite()
        || !radii.bottom_left.is_finite()
    {
        return Err(VectorError::InvalidInput(
            "rounded rectangle coordinates and radii must be finite".into(),
        ));
    }

    let normalized = Rect::new(
        rect.x0.min(rect.x1),
        rect.y0.min(rect.y1),
        rect.x0.max(rect.x1),
        rect.y0.max(rect.y1),
    );
    Ok(RoundedRect::from_rect(normalized, radii).to_path(0.1))
}

/// Generates a closed [`kurbo::BezPath`] for an axis-aligned oval/ellipse centered at `center`
/// with semi-axes `radii` (`(rx, ry)`).
pub fn oval_path(center: Point, radii: Vec2) -> Result<BezPath, VectorError> {
    if !is_finite_point(center) || !radii.x.is_finite() || !radii.y.is_finite() {
        return Err(VectorError::InvalidInput(
            "oval center and radii must be finite".into(),
        ));
    }
    let rx = radii.x.abs();
    let ry = radii.y.abs();
    Ok(Ellipse::new(center, Vec2::new(rx, ry), 0.0).to_path(0.1))
}

/// Generates a closed [`kurbo::BezPath`] for an ellipse inscribed inside `rect`.
pub fn ellipse_in_rect(rect: Rect) -> Result<BezPath, VectorError> {
    if !rect.x0.is_finite()
        || !rect.y0.is_finite()
        || !rect.x1.is_finite()
        || !rect.y1.is_finite()
    {
        return Err(VectorError::InvalidInput(
            "ellipse bounding rect must have finite coordinates".into(),
        ));
    }
    let center = rect.center();
    let radii = Vec2::new(0.5 * rect.width().abs(), 0.5 * rect.height().abs());
    Ok(Ellipse::new(center, radii, 0.0).to_path(0.1))
}

/// Generates an open [`kurbo::BezPath`] for a straight line from `p0` to `p1`.
pub fn line_path(p0: Point, p1: Point) -> Result<BezPath, VectorError> {
    if !is_finite_point(p0) || !is_finite_point(p1) {
        return Err(VectorError::InvalidInput(
            "line endpoints must be finite".into(),
        ));
    }
    let mut path = BezPath::new();
    let line = Line::new(p0, p1);
    path.move_to(line.p0);
    path.line_to(line.p1);
    Ok(path)
}
