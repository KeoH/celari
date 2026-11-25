//! Celari Timeline: stateless frame evaluation, nested symbol playback, and tween interpolation.

pub use celari_model;

pub mod audio_collect;
pub mod easing;
pub mod error;
pub mod evaluate;
pub mod onion_skin;
pub mod tween;

#[cfg(test)]
mod tests;

pub use audio_collect::{
    CollectedAudioPlacement, collect_audio_placements, collect_audio_placements_at_frame,
    scene_total_audio_samples,
};
pub use easing::{CubicBezierEasing, cubic_bezier_ease};
pub use error::TimelineError;
pub use evaluate::{MAX_SYMBOL_NESTING_DEPTH, evaluate_camera_track, evaluate_scene, resolve_symbol_frame};
pub use onion_skin::evaluate_onion_skin;
pub use tween::{
    camera_keyframe_to_affine, compose_color_effect, interpolate_camera_keyframe,
    interpolate_color_effect, interpolate_color_rgba8, interpolate_transform, lerp_f32, lerp_f64,
    resolve_color_ref,
};
