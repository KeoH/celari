use celari_model::eval_types::{OnionSkinConfig, OnionSkinGhost};
use celari_model::project::Project;

use crate::error::TimelineError;
use crate::evaluate::evaluate_scene;

/// Computes previous (`#E05A6D` default) and next (`#34B38A` default) Onion Skinning
/// ghost frames around `current_frame`, with opacity decaying linearly by distance.
pub fn evaluate_onion_skin(
    project: &Project,
    scene_idx: usize,
    current_frame: u32,
    config: &OnionSkinConfig,
) -> Result<Vec<OnionSkinGhost>, TimelineError> {
    if scene_idx >= project.scenes.len() {
        return Err(TimelineError::SceneOutOfBounds {
            index: scene_idx,
            count: project.scenes.len(),
        });
    }

    if !config.enabled {
        return Ok(Vec::new());
    }

    let mut ghosts = Vec::new();
    let base_opacity = config.base_opacity.clamp(0.0, 1.0);

    // Previous frames (farthest to nearest: e.g. -prev_frames .. -1).
    if config.prev_frames > 0 {
        for dist in (1..=config.prev_frames).rev() {
            let Some(target_frame) = current_frame.checked_sub(dist) else {
                continue;
            };
            let opacity = distance_falloff(base_opacity, dist, config.prev_frames);
            let mut eval = evaluate_scene(project, scene_idx, target_frame)?;
            if config.outlines_only {
                apply_outline_override(&mut eval.layers, config.prev_tint);
            }
            ghosts.push(OnionSkinGhost {
                frame: target_frame,
                relative_offset: -(dist as i32),
                tint: config.prev_tint,
                opacity,
                layers: eval.layers,
            });
        }
    }

    // Next frames (nearest to farthest: +1 .. +next_frames).
    if config.next_frames > 0 {
        for dist in 1..=config.next_frames {
            let Some(target_frame) = current_frame.checked_add(dist) else {
                continue;
            };
            let opacity = distance_falloff(base_opacity, dist, config.next_frames);
            let mut eval = evaluate_scene(project, scene_idx, target_frame)?;
            if config.outlines_only {
                apply_outline_override(&mut eval.layers, config.next_tint);
            }
            ghosts.push(OnionSkinGhost {
                frame: target_frame,
                relative_offset: dist as i32,
                tint: config.next_tint,
                opacity,
                layers: eval.layers,
            });
        }
    }

    Ok(ghosts)
}

#[inline]
fn distance_falloff(base_opacity: f32, dist: u32, max_dist: u32) -> f32 {
    if max_dist == 0 {
        return 0.0;
    }
    let factor = (max_dist + 1 - dist) as f32 / max_dist as f32;
    (base_opacity * factor).clamp(0.0, 1.0)
}

fn apply_outline_override(
    layers: &mut [celari_model::eval_types::EvaluatedLayer],
    tint: celari_model::project::ColorRgba8,
) {
    for layer in layers {
        layer.outline_mode = true;
        layer.outline_color = tint;
    }
}
