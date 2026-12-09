//! Full SVG path `d="..."` parser (`M/m, L/l, H/h, V/v, C/c, S/s, Q/q, T/t, A/a, Z/z`)
//! converting into [`celari_model::SerializableBezPath`], plus polygon and star generators.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use celari_model::{PathElement, SerializableBezPath};

use crate::error::{CliError, CliResult};

/// Parses an SVG path `d` attribute string into a [`SerializableBezPath`].
///
/// Supports all SVG 1.1 / 2.0 path commands:
/// `M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `T/t`, `A/a`, `Z/z`,
/// including implicit repeated commands, compact number notation (e.g. `10-20`, `.5.5`, `1e-3`),
/// and compact arc flag notation (e.g. `a10 10 0 0120 20`).
pub fn parse_svg_path(d: &str) -> CliResult<SerializableBezPath> {
    let mut parser = SvgPathParser::new(d);
    parser.parse()
}

/// Generates a closed regular polygon [`SerializableBezPath`] centered at `(cx, cy)`.
///
/// `rotation_deg` rotates clockwise in stage coordinates (0° starts at the top vertex `(0, -r)`).
pub fn polygon_path(
    cx: f64,
    cy: f64,
    radius: f64,
    sides: u32,
    rotation_deg: f64,
) -> CliResult<SerializableBezPath> {
    if !cx.is_finite() || !cy.is_finite() || !radius.is_finite() || !rotation_deg.is_finite() {
        return Err(CliError::SvgPath(
            "polygon parameters must be finite".to_string(),
        ));
    }
    if sides < 3 {
        return Err(CliError::SvgPath(format!(
            "polygon requires at least 3 sides (got {sides})"
        )));
    }
    if radius <= 0.0 {
        return Err(CliError::SvgPath(format!(
            "polygon radius must be > 0 (got {radius})"
        )));
    }

    let base_angle = rotation_deg.to_radians() - FRAC_PI_2;
    let step = TAU / f64::from(sides);
    let mut elements = Vec::with_capacity(sides as usize + 1);
    for i in 0..sides {
        let angle = base_angle + f64::from(i) * step;
        let pt = [cx + radius * angle.cos(), cy + radius * angle.sin()];
        if i == 0 {
            elements.push(PathElement::MoveTo(pt));
        } else {
            elements.push(PathElement::LineTo(pt));
        }
    }
    elements.push(PathElement::ClosePath);
    Ok(SerializableBezPath::new(elements))
}

/// Generates a closed star [`SerializableBezPath`] centered at `(cx, cy)` alternating between
/// `outer_radius` and `inner_radius` for `points` star tips.
///
/// `rotation_deg` rotates clockwise in stage coordinates (0° points the first tip straight up).
pub fn star_path(
    cx: f64,
    cy: f64,
    outer_radius: f64,
    inner_radius: f64,
    points: u32,
    rotation_deg: f64,
) -> CliResult<SerializableBezPath> {
    if !cx.is_finite()
        || !cy.is_finite()
        || !outer_radius.is_finite()
        || !inner_radius.is_finite()
        || !rotation_deg.is_finite()
    {
        return Err(CliError::SvgPath(
            "star parameters must be finite".to_string(),
        ));
    }
    if points < 2 {
        return Err(CliError::SvgPath(format!(
            "star requires at least 2 points (got {points})"
        )));
    }
    if outer_radius <= 0.0 || inner_radius <= 0.0 {
        return Err(CliError::SvgPath(
            "star radii must be > 0".to_string(),
        ));
    }

    let base_angle = rotation_deg.to_radians() - FRAC_PI_2;
    let total_verts = points * 2;
    let step = PI / f64::from(points);
    let mut elements = Vec::with_capacity(total_verts as usize + 1);
    for i in 0..total_verts {
        let r = if i % 2 == 0 {
            outer_radius
        } else {
            inner_radius
        };
        let angle = base_angle + f64::from(i) * step;
        let pt = [cx + r * angle.cos(), cy + r * angle.sin()];
        if i == 0 {
            elements.push(PathElement::MoveTo(pt));
        } else {
            elements.push(PathElement::LineTo(pt));
        }
    }
    elements.push(PathElement::ClosePath);
    Ok(SerializableBezPath::new(elements))
}

struct SvgPathParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SvgPathParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn parse(&mut self) -> CliResult<SerializableBezPath> {
        let mut elements: Vec<PathElement> = Vec::new();
        let mut cur = [0.0_f64, 0.0_f64];
        let mut subpath_start = [0.0_f64, 0.0_f64];
        let mut last_cubic_ctrl: Option<[f64; 2]> = None;
        let mut last_quad_ctrl: Option<[f64; 2]> = None;
        let mut prev_cmd: Option<u8> = None;

        loop {
            self.skip_ws_and_commas();
            let Some(&b) = self.bytes.get(self.pos) else {
                break;
            };

            let cmd = if b.is_ascii_alphabetic() {
                self.pos += 1;
                b
            } else if let Some(prev) = prev_cmd {
                match prev {
                    b'M' => b'L',
                    b'm' => b'l',
                    b'Z' | b'z' => {
                        return Err(CliError::SvgPath(format!(
                            "unexpected number after closepath at byte {}",
                            self.pos
                        )));
                    }
                    other => other,
                }
            } else {
                return Err(CliError::SvgPath(format!(
                    "expected path command at byte {}, found '{}'",
                    self.pos, b as char
                )));
            };

            match cmd {
                b'M' | b'm' => {
                    let x = self.parse_number()?;
                    let y = self.parse_number()?;
                    let target = if cmd == b'm' {
                        [cur[0] + x, cur[1] + y]
                    } else {
                        [x, y]
                    };
                    elements.push(PathElement::MoveTo(target));
                    cur = target;
                    subpath_start = target;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'L' | b'l' => {
                    let x = self.parse_number()?;
                    let y = self.parse_number()?;
                    let target = if cmd == b'l' {
                        [cur[0] + x, cur[1] + y]
                    } else {
                        [x, y]
                    };
                    elements.push(PathElement::LineTo(target));
                    cur = target;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'H' | b'h' => {
                    let x = self.parse_number()?;
                    let target = if cmd == b'h' {
                        [cur[0] + x, cur[1]]
                    } else {
                        [x, cur[1]]
                    };
                    elements.push(PathElement::LineTo(target));
                    cur = target;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'V' | b'v' => {
                    let y = self.parse_number()?;
                    let target = if cmd == b'v' {
                        [cur[0], cur[1] + y]
                    } else {
                        [cur[0], y]
                    };
                    elements.push(PathElement::LineTo(target));
                    cur = target;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'C' | b'c' => {
                    let x1 = self.parse_number()?;
                    let y1 = self.parse_number()?;
                    let x2 = self.parse_number()?;
                    let y2 = self.parse_number()?;
                    let x = self.parse_number()?;
                    let y = self.parse_number()?;
                    let (p1, p2, p3) = if cmd == b'c' {
                        (
                            [cur[0] + x1, cur[1] + y1],
                            [cur[0] + x2, cur[1] + y2],
                            [cur[0] + x, cur[1] + y],
                        )
                    } else {
                        ([x1, y1], [x2, y2], [x, y])
                    };
                    elements.push(PathElement::CurveTo(p1, p2, p3));
                    cur = p3;
                    last_cubic_ctrl = Some(p2);
                    last_quad_ctrl = None;
                }
                b'S' | b's' => {
                    let p1 = match last_cubic_ctrl {
                        Some(prev_c2) => [2.0 * cur[0] - prev_c2[0], 2.0 * cur[1] - prev_c2[1]],
                        None => cur,
                    };
                    let x2 = self.parse_number()?;
                    let y2 = self.parse_number()?;
                    let x = self.parse_number()?;
                    let y = self.parse_number()?;
                    let (p2, p3) = if cmd == b's' {
                        ([cur[0] + x2, cur[1] + y2], [cur[0] + x, cur[1] + y])
                    } else {
                        ([x2, y2], [x, y])
                    };
                    elements.push(PathElement::CurveTo(p1, p2, p3));
                    cur = p3;
                    last_cubic_ctrl = Some(p2);
                    last_quad_ctrl = None;
                }
                b'Q' | b'q' => {
                    let x1 = self.parse_number()?;
                    let y1 = self.parse_number()?;
                    let x = self.parse_number()?;
                    let y = self.parse_number()?;
                    let (p1, p2) = if cmd == b'q' {
                        ([cur[0] + x1, cur[1] + y1], [cur[0] + x, cur[1] + y])
                    } else {
                        ([x1, y1], [x, y])
                    };
                    elements.push(PathElement::QuadTo(p1, p2));
                    cur = p2;
                    last_quad_ctrl = Some(p1);
                    last_cubic_ctrl = None;
                }
                b'T' | b't' => {
                    let p1 = match last_quad_ctrl {
                        Some(prev_q) => [2.0 * cur[0] - prev_q[0], 2.0 * cur[1] - prev_q[1]],
                        None => cur,
                    };
                    let x = self.parse_number()?;
                    let y = self.parse_number()?;
                    let p2 = if cmd == b't' {
                        [cur[0] + x, cur[1] + y]
                    } else {
                        [x, y]
                    };
                    elements.push(PathElement::QuadTo(p1, p2));
                    cur = p2;
                    last_quad_ctrl = Some(p1);
                    last_cubic_ctrl = None;
                }
                b'A' | b'a' => {
                    let rx = self.parse_number()?;
                    let ry = self.parse_number()?;
                    let x_axis_rotation = self.parse_number()?;
                    let large_arc = self.parse_flag()?;
                    let sweep = self.parse_flag()?;
                    let x = self.parse_number()?;
                    let y = self.parse_number()?;
                    let target = if cmd == b'a' {
                        [cur[0] + x, cur[1] + y]
                    } else {
                        [x, y]
                    };
                    append_svg_arc(
                        &mut elements,
                        cur,
                        target,
                        rx,
                        ry,
                        x_axis_rotation,
                        large_arc,
                        sweep,
                    );
                    cur = target;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'Z' | b'z' => {
                    elements.push(PathElement::ClosePath);
                    cur = subpath_start;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                other => {
                    return Err(CliError::SvgPath(format!(
                        "unsupported SVG path command '{}' at byte {}",
                        other as char,
                        self.pos.saturating_sub(1)
                    )));
                }
            }

            prev_cmd = Some(cmd);
        }

        Ok(SerializableBezPath::new(elements))
    }

    fn skip_ws_and_commas(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_whitespace() || b == b',' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_flag(&mut self) -> CliResult<bool> {
        self.skip_ws_and_commas();
        let Some(&b) = self.bytes.get(self.pos) else {
            return Err(CliError::SvgPath(format!(
                "unexpected end of path while reading arc flag at byte {}",
                self.pos
            )));
        };
        match b {
            b'0' => {
                self.pos += 1;
                Ok(false)
            }
            b'1' => {
                self.pos += 1;
                Ok(true)
            }
            other => Err(CliError::SvgPath(format!(
                "expected arc flag '0' or '1' at byte {}, found '{}'",
                self.pos, other as char
            ))),
        }
    }

    fn parse_number(&mut self) -> CliResult<f64> {
        self.skip_ws_and_commas();
        let start = self.pos;
        if start >= self.bytes.len() {
            return Err(CliError::SvgPath(format!(
                "unexpected end of path while reading number at byte {start}"
            )));
        }

        if matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }

        let mut has_digits = false;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_digit() {
                has_digits = true;
                self.pos += 1;
            } else {
                break;
            }
        }

        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while let Some(&b) = self.bytes.get(self.pos) {
                if b.is_ascii_digit() {
                    has_digits = true;
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }

        if !has_digits {
            return Err(CliError::SvgPath(format!(
                "expected number at byte {start}"
            )));
        }

        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            let exp_start = self.pos;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while let Some(&b) = self.bytes.get(self.pos) {
                if b.is_ascii_digit() {
                    exp_digits = true;
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if !exp_digits {
                self.pos = exp_start;
            }
        }

        let token = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| CliError::SvgPath(format!("invalid UTF-8 number at byte {start}")))?;
        let val: f64 = token.parse().map_err(|_| {
            CliError::SvgPath(format!("invalid number '{token}' at byte {start}"))
        })?;
        if !val.is_finite() {
            return Err(CliError::SvgPath(format!(
                "non-finite number '{token}' at byte {start}"
            )));
        }
        Ok(val)
    }
}

/// Converts an SVG elliptical arc from `p0` to `p1` into cubic Bézier curves
/// following W3C SVG 1.1 Implementation Notes F.6.5 / F.6.6.
#[allow(clippy::too_many_arguments)]
fn append_svg_arc(
    out: &mut Vec<PathElement>,
    p0: [f64; 2],
    p1: [f64; 2],
    rx_in: f64,
    ry_in: f64,
    x_axis_rotation_deg: f64,
    large_arc: bool,
    sweep: bool,
) {
    if (p0[0] - p1[0]).abs() <= 1e-12 && (p0[1] - p1[1]).abs() <= 1e-12 {
        return;
    }

    let mut rx = rx_in.abs();
    let mut ry = ry_in.abs();
    if rx <= 1e-12 || ry <= 1e-12 {
        out.push(PathElement::LineTo(p1));
        return;
    }

    let phi = x_axis_rotation_deg.to_radians();
    let cos_phi = phi.cos();
    let sin_phi = phi.sin();

    // Step 1: Compute (x1', y1')
    let dx2 = (p0[0] - p1[0]) * 0.5;
    let dy2 = (p0[1] - p1[1]) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    // Ensure radii are large enough
    let x1p_sq = x1p * x1p;
    let y1p_sq = y1p * y1p;
    let lambda = x1p_sq / (rx * rx) + y1p_sq / (ry * ry);
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
    }

    // Step 2: Compute (cx', cy')
    let rx_sq = rx * rx;
    let ry_sq = ry * ry;
    let num = (rx_sq * ry_sq - rx_sq * y1p_sq - ry_sq * x1p_sq).max(0.0);
    let den = rx_sq * y1p_sq + ry_sq * x1p_sq;
    let coef = if den > 1e-18 { (num / den).sqrt() } else { 0.0 };
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let cxp = sign * coef * (rx * y1p / ry);
    let cyp = sign * coef * -(ry * x1p / rx);

    // Step 3: Compute (cx, cy) from (cx', cy')
    let mid_x = (p0[0] + p1[0]) * 0.5;
    let mid_y = (p0[1] + p1[1]) * 0.5;
    let cx = cos_phi * cxp - sin_phi * cyp + mid_x;
    let cy = sin_phi * cxp + cos_phi * cyp + mid_y;

    // Step 4: Compute theta1 and dtheta
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let theta1 = vec_angle(1.0, 0.0, ux, uy);
    let mut dtheta = vec_angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += TAU;
    }

    // Split into <= 90-degree segments and approximate each with a cubic Bézier.
    let seg_count = (dtheta.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
    let delta = dtheta / seg_count as f64;
    let alpha = (4.0 / 3.0) * (delta * 0.25).tan();

    let map_pt = |x: f64, y: f64| -> [f64; 2] {
        [
            cx + cos_phi * (rx * x) - sin_phi * (ry * y),
            cy + sin_phi * (rx * x) + cos_phi * (ry * y),
        ]
    };

    for i in 0..seg_count {
        let t1 = theta1 + (i as f64) * delta;
        let t2 = t1 + delta;
        let (sin1, cos1) = t1.sin_cos();
        let (sin2, cos2) = t2.sin_cos();

        let cp1 = map_pt(cos1 - alpha * sin1, sin1 + alpha * cos1);
        let cp2 = map_pt(cos2 + alpha * sin2, sin2 - alpha * cos2);
        let end = if i + 1 == seg_count {
            p1
        } else {
            map_pt(cos2, sin2)
        };
        out.push(PathElement::CurveTo(cp1, cp2, end));
    }
}

fn vec_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
    let dot = ux * vx + uy * vy;
    let cross = ux * vy - uy * vx;
    cross.atan2(dot)
}
