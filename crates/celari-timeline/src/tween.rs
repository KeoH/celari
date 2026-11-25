use std::collections::HashMap;
use std::f64::consts::TAU;

use celari_model::elements::{ColorEffect, Transform2D};
use celari_model::ids::ColorSwatchId;
use celari_model::project::{CameraKeyframe, ColorRef, ColorRgba8, ColorSwatch};

/// Linearly interpolates between two `f64` values.
#[inline]
pub fn lerp_f64(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Linearly interpolates between two `f32` values.
#[inline]
pub fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Linearly interpolates two [`ColorRgba8`] values channel-wise.
pub fn interpolate_color_rgba8(from: ColorRgba8, to: ColorRgba8, t: f32) -> ColorRgba8 {
    let channel = |a: u8, b: u8| -> u8 {
        lerp_f32(a as f32, b as f32, t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    ColorRgba8::new(
        channel(from.r, to.r),
        channel(from.g, to.g),
        channel(from.b, to.b),
        channel(from.a, to.a),
    )
}

/// Interpolates two [`Transform2D`] values using decomposed parameters so that
/// rotations (including `extra_rotations * 2 * PI`) never suffer matrix scale collapse.
///
/// Positive `extra_rotations` adds clockwise full turns (`+N * 2π`); negative values
/// add counterclockwise full turns (`-N * 2π`).
pub fn interpolate_transform(
    from: &Transform2D,
    to: &Transform2D,
    t: f64,
    extra_rotations: i32,
) -> Transform2D {
    let target_rotation = to.rotation + (extra_rotations as f64) * TAU;
    Transform2D {
        x: lerp_f64(from.x, to.x, t),
        y: lerp_f64(from.y, to.y, t),
        pivot_x: lerp_f64(from.pivot_x, to.pivot_x, t),
        pivot_y: lerp_f64(from.pivot_y, to.pivot_y, t),
        scale_x: lerp_f64(from.scale_x, to.scale_x, t),
        scale_y: lerp_f64(from.scale_y, to.scale_y, t),
        skew_x: lerp_f64(from.skew_x, to.skew_x, t),
        skew_y: lerp_f64(from.skew_y, to.skew_y, t),
        rotation: lerp_f64(from.rotation, target_rotation, t),
    }
}

/// Resolves a [`ColorRef`] against `swatches`, logging a warning and falling back to
/// `ColorRgba8::BLACK` if the referenced swatch is missing.
pub fn resolve_color_ref(
    color_ref: ColorRef,
    swatches: &HashMap<ColorSwatchId, ColorSwatch>,
) -> ColorRgba8 {
    match color_ref.try_resolve(swatches) {
        Some(color) => color,
        None => {
            if let ColorRef::Swatch(id) = color_ref {
                tracing::warn!(swatch_id = %id, "missing color swatch; falling back to black");
            }
            ColorRgba8::BLACK
        }
    }
}

/// Interpolates two [`ColorEffect`] values (alpha, brightness, tint color & amount).
pub fn interpolate_color_effect(
    from: &ColorEffect,
    to: &ColorEffect,
    t: f64,
    swatches: &HashMap<ColorSwatchId, ColorSwatch>,
) -> ColorEffect {
    let tf = t as f32;
    let alpha = lerp_f32(from.alpha, to.alpha, tf).clamp(0.0, 1.0);
    let brightness = lerp_f32(from.brightness, to.brightness, tf).clamp(-1.0, 1.0);

    let (tint_color, tint_amount) = match (from.tint_color, to.tint_color) {
        (None, None) => (None, 0.0),
        (Some(ca), Some(cb)) if ca == cb => (
            Some(ca),
            lerp_f32(from.tint_amount, to.tint_amount, tf).clamp(0.0, 1.0),
        ),
        (Some(ca), Some(cb)) => {
            let resolved_a = resolve_color_ref(ca, swatches);
            let resolved_b = resolve_color_ref(cb, swatches);
            let blended = interpolate_color_rgba8(resolved_a, resolved_b, tf.clamp(0.0, 1.0));
            (
                Some(ColorRef::Literal(blended)),
                lerp_f32(from.tint_amount, to.tint_amount, tf).clamp(0.0, 1.0),
            )
        }
        (None, Some(cb)) => (
            Some(cb),
            lerp_f32(0.0, to.tint_amount, tf).clamp(0.0, 1.0),
        ),
        (Some(ca), None) => (
            Some(ca),
            lerp_f32(from.tint_amount, 0.0, tf).clamp(0.0, 1.0),
        ),
    };

    ColorEffect {
        alpha,
        brightness,
        tint_color,
        tint_amount,
    }
}

/// Composes a parent [`ColorEffect`] with a child [`ColorEffect`] for nested symbol
/// evaluation.
pub fn compose_color_effect(
    parent: &ColorEffect,
    child: &ColorEffect,
    swatches: &HashMap<ColorSwatchId, ColorSwatch>,
) -> ColorEffect {
    let alpha = (parent.alpha * child.alpha).clamp(0.0, 1.0);
    let brightness = (parent.brightness + child.brightness).clamp(-1.0, 1.0);

    let parent_amt = if parent.tint_color.is_some() {
        parent.tint_amount.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let child_amt = if child.tint_color.is_some() {
        child.tint_amount.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let (tint_color, tint_amount) = match (parent.tint_color, child.tint_color) {
        _ if parent_amt <= 0.0 && child_amt <= 0.0 => (None, 0.0),
        (_, Some(cc)) if parent_amt <= 0.0 => (Some(cc), child_amt),
        (Some(pc), _) if child_amt <= 0.0 => (Some(pc), parent_amt),
        (Some(pc), Some(cc)) => {
            let combined_amt = (parent_amt + child_amt - parent_amt * child_amt).clamp(0.0, 1.0);
            if combined_amt <= 1e-6 {
                (None, 0.0)
            } else {
                let p_rgba = resolve_color_ref(pc, swatches);
                let c_rgba = resolve_color_ref(cc, swatches);
                let w_c = ((1.0 - parent_amt) * child_amt) / combined_amt;
                let w_p = parent_amt / combined_amt;
                let mix = |a: u8, b: u8| -> u8 {
                    (a as f32 * w_c + b as f32 * w_p)
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                let combined_color = ColorRgba8::new(
                    mix(c_rgba.r, p_rgba.r),
                    mix(c_rgba.g, p_rgba.g),
                    mix(c_rgba.b, p_rgba.b),
                    mix(c_rgba.a, p_rgba.a),
                );
                (Some(ColorRef::Literal(combined_color)), combined_amt)
            }
        }
        _ => (None, 0.0),
    };

    ColorEffect {
        alpha,
        brightness,
        tint_color,
        tint_amount,
    }
}

/// Interpolates between two [`CameraKeyframe`] states at eased progress `t`.
pub fn interpolate_camera_keyframe(
    from: &CameraKeyframe,
    to: &CameraKeyframe,
    t: f64,
    extra_rotations: i32,
) -> CameraKeyframe {
    let target_rotation = to.rotation + (extra_rotations as f64) * TAU;
    CameraKeyframe {
        position: [
            lerp_f64(from.position[0], to.position[0], t),
            lerp_f64(from.position[1], to.position[1], t),
        ],
        zoom: lerp_f64(from.zoom, to.zoom, t),
        rotation: lerp_f64(from.rotation, target_rotation, t),
        duration: from.duration,
        tween: None,
    }
}

/// Converts a [`CameraKeyframe`] into a stage-space view [`kurbo::Affine`] transform
/// centered on `(stage_width / 2.0, stage_height / 2.0)`.
pub fn camera_keyframe_to_affine(
    cam: &CameraKeyframe,
    stage_width: u32,
    stage_height: u32,
) -> kurbo::Affine {
    let cx = stage_width as f64 * 0.5;
    let cy = stage_height as f64 * 0.5;
    kurbo::Affine::translate((cx, cy))
        * kurbo::Affine::scale(cam.zoom)
        * kurbo::Affine::rotate(-cam.rotation)
        * kurbo::Affine::translate((-cx - cam.position[0], -cy - cam.position[1]))
}
