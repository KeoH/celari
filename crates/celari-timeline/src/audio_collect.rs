use celari_model::elements::AudioSyncMode;
use celari_model::ids::{AudioAssetId, ClipId, LayerId};
use celari_model::project::Project;
use celari_model::timeline::{KeyframeContent, LayerKind};

use crate::error::TimelineError;

/// An active audio clip placement resolved to exact frame and sample positions.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectedAudioPlacement {
    pub clip_id: ClipId,
    pub asset_id: AudioAssetId,
    pub layer_id: LayerId,
    pub layer_name: String,
    pub sync_mode: AudioSyncMode,
    pub start_frame: u32,
    pub duration_frames: u32,
    pub end_frame: u32,
    pub start_sample: u64,
    pub keyframe_end_sample: u64,
    pub trim_start_samples: u64,
    pub trim_end_samples: Option<u64>,
    pub volume_db: f32,
    pub pan: f32,
    pub fade_in_samples: u64,
    pub fade_out_samples: u64,
    pub loop_count: u32,
}

/// Collects all active `Stream`, `Event`, and `Stop` audio clip placements in `scene_idx`,
/// resolving exact sample start/end indices with [`FrameRate::frame_to_sample`].
///
/// Hidden audio layers (`!layer.visible`) are treated as muted and omitted.
/// Results are sorted deterministically by `(start_frame, layer_index, clip_index)`.
pub fn collect_audio_placements(
    project: &Project,
    scene_idx: usize,
) -> Result<Vec<CollectedAudioPlacement>, TimelineError> {
    let scene = project
        .scenes
        .get(scene_idx)
        .ok_or(TimelineError::SceneOutOfBounds {
            index: scene_idx,
            count: project.scenes.len(),
        })?;

    let fps = project.settings.fps;
    let sample_rate = project.settings.audio_sample_rate;
    let mut placements = Vec::new();

    for layer in &scene.timeline.layers {
        if layer.kind != LayerKind::Audio || !layer.visible {
            continue;
        }

        for (&start_frame, kf) in &layer.keyframes {
            let KeyframeContent::Audio(audio_content) = &kf.content else {
                continue;
            };
            let end_frame = start_frame.saturating_add(kf.duration);
            let start_sample = fps.frame_to_sample(start_frame, sample_rate);
            let keyframe_end_sample = fps.frame_to_sample(end_frame, sample_rate);

            for clip in &audio_content.clips {
                placements.push(CollectedAudioPlacement {
                    clip_id: clip.id,
                    asset_id: clip.asset_id,
                    layer_id: layer.id,
                    layer_name: layer.name.clone(),
                    sync_mode: clip.sync_mode,
                    start_frame,
                    duration_frames: kf.duration,
                    end_frame,
                    start_sample,
                    keyframe_end_sample,
                    trim_start_samples: clip.trim_start_samples,
                    trim_end_samples: clip.trim_end_samples,
                    volume_db: clip.volume_db,
                    pan: clip.pan,
                    fade_in_samples: clip.fade_in_samples,
                    fade_out_samples: clip.fade_out_samples,
                    loop_count: clip.loop_count,
                });
            }
        }
    }

    placements.sort_by_key(|p| p.start_frame);
    Ok(placements)
}

/// Collects audio placements active or triggered specifically at `frame`:
/// - `Stream` clips whose keyframe span `[start_frame, end_frame)` contains `frame`
/// - `Event` / `Stop` clips triggered on `start_frame == frame`
pub fn collect_audio_placements_at_frame(
    project: &Project,
    scene_idx: usize,
    frame: u32,
) -> Result<Vec<CollectedAudioPlacement>, TimelineError> {
    let all = collect_audio_placements(project, scene_idx)?;
    Ok(all
        .into_iter()
        .filter(|p| match p.sync_mode {
            AudioSyncMode::Stream => frame >= p.start_frame && frame < p.end_frame,
            AudioSyncMode::Event | AudioSyncMode::Stop => p.start_frame == frame,
        })
        .collect())
}

/// Returns the exact total audio sample count `S_total = frame_to_sample(total_frames)`
/// matching the scene's visual frame duration.
pub fn scene_total_audio_samples(
    project: &Project,
    scene_idx: usize,
) -> Result<u64, TimelineError> {
    let scene = project
        .scenes
        .get(scene_idx)
        .ok_or(TimelineError::SceneOutOfBounds {
            index: scene_idx,
            count: project.scenes.len(),
        })?;
    let total_frames = scene.timeline.total_frames();
    Ok(project
        .settings
        .fps
        .frame_to_sample(total_frames, project.settings.audio_sample_rate))
}
