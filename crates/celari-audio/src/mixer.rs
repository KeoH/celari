use std::collections::HashMap;
use std::sync::Arc;

use celari_model::elements::{AudioClipPlacement, AudioSyncMode};
use celari_model::ids::AudioAssetId;
use celari_model::project::StageSettings;
use celari_model::timeline::{KeyframeContent, LayerKind, Timeline};

use crate::error::{AudioError, AudioResult};
use crate::storage::AudioSource;

/// Chunk size in frames used during offline mixing so streaming sources stay low-RAM.
const MIX_CHUNK_FRAMES: usize = 4096;

/// A flattened timeline audio clip placement paired with its timeline start frame and keyframe span.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineAudioClip {
    /// Timeline frame at which this clip begins (or where `Stop` takes effect).
    pub start_frame: u32,
    /// Duration of the owning keyframe span in frames (used by `Stream` sync mode).
    pub span_frames: Option<u32>,
    /// Clip placement parameters from `celari-model`.
    pub placement: AudioClipPlacement,
}

/// Converts decibels (`dB`) to linear amplitude gain.
///
/// Values `<= -100.0 dB` or non-finite values return `0.0`.
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() || db <= -100.0 {
        0.0
    } else {
        10.0_f32.powf(db / 20.0)
    }
}

/// Computes `(left_gain, right_gain)` stereo balance factors for `pan` in `[-1.0, 1.0]`.
///
/// Center (`0.0`) yields `(1.0, 1.0)` (exact unity gain). Hard left (`-1.0`) yields `(1.0, 0.0)`,
/// and hard right (`+1.0`) yields `(0.0, 1.0)`.
#[inline]
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let p = if pan.is_finite() {
        pan.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let left = if p <= 0.0 { 1.0 } else { 1.0 - p };
    let right = if p >= 0.0 { 1.0 } else { 1.0 + p };
    (left, right)
}

/// Computes the linear fade envelope gain at `rel_sample` within `[0, total_samples)`.
///
/// - Fade-in ramps linearly from `0.0` at `rel_sample == 0` to `1.0` at `rel_sample == fade_in_samples`.
/// - Fade-out ramps linearly down to `0.0` on the final active sample (`rel_sample == total_samples - 1`).
#[inline]
pub fn fade_envelope(
    rel_sample: u64,
    total_samples: u64,
    fade_in_samples: u64,
    fade_out_samples: u64,
) -> f32 {
    if total_samples == 0 || rel_sample >= total_samples {
        return 0.0;
    }

    let fade_in = if fade_in_samples > 0 && rel_sample < fade_in_samples {
        rel_sample as f32 / fade_in_samples as f32
    } else {
        1.0
    };

    let fade_out = if fade_out_samples > 0 {
        let fade_out_start = total_samples.saturating_sub(fade_out_samples);
        if rel_sample >= fade_out_start {
            let remaining_after = total_samples - 1 - rel_sample;
            remaining_after as f32 / fade_out_samples as f32
        } else {
            1.0
        }
    } else {
        1.0
    };

    fade_in * fade_out
}

/// Extracts all [`TimelineAudioClip`] entries from visible audio layers in `timeline`.
pub fn collect_timeline_audio_clips(timeline: &Timeline) -> Vec<TimelineAudioClip> {
    let mut clips = Vec::new();
    for layer in &timeline.layers {
        if layer.kind != LayerKind::Audio || !layer.visible {
            continue;
        }
        for (&start_frame, kf) in &layer.keyframes {
            if let KeyframeContent::Audio(audio_kf) = &kf.content {
                for placement in &audio_kf.clips {
                    clips.push(TimelineAudioClip {
                        start_frame,
                        span_frames: Some(kf.duration),
                        placement: placement.clone(),
                    });
                }
            }
        }
    }
    clips
}

/// Mixes all audio clips in a [`Timeline`] offline into an exact-length stereo `f32` PCM buffer.
pub fn mix_timeline_offline(
    settings: &StageSettings,
    timeline: &Timeline,
    total_frames: u32,
    assets: &HashMap<AudioAssetId, Arc<dyn AudioSource>>,
) -> AudioResult<Vec<f32>> {
    let clips = collect_timeline_audio_clips(timeline);
    mix_offline(settings, total_frames, &clips, assets)
}

/// Deterministic offline mixer producing exact `S_total` stereo frames (`2 * S_total` floats),
/// where `S_total = settings.fps.frame_to_sample(total_frames, settings.audio_sample_rate)`.
///
/// Supports:
/// - `AudioSyncMode::Stream` (bounded by keyframe `span_frames` if present),
/// - `AudioSyncMode::Event` (plays trimmed/looped duration independently of keyframe span),
/// - `AudioSyncMode::Stop` (cuts off earlier active placements of the same `asset_id`),
/// - `trim_start_samples`, `trim_end_samples`, `volume_db`, `pan`, `fade_in_samples`,
///   `fade_out_samples`, and `loop_count` (`0` = play once, `n` = repeat `n` times for `n + 1` plays).
pub fn mix_offline(
    settings: &StageSettings,
    total_frames: u32,
    clips: &[TimelineAudioClip],
    assets: &HashMap<AudioAssetId, Arc<dyn AudioSource>>,
) -> AudioResult<Vec<f32>> {
    let sample_rate = settings.audio_sample_rate;
    if sample_rate == 0 {
        return Err(AudioError::InvalidParameter(
            "audio_sample_rate must be > 0".to_string(),
        ));
    }

    let s_total = settings.fps.frame_to_sample(total_frames, sample_rate);
    let mut output = vec![0.0_f32; (s_total as usize).saturating_mul(2)];
    if s_total == 0 || clips.is_empty() {
        return Ok(output);
    }

    // Index Stop markers per asset_id sorted by sample position.
    let mut stop_samples: HashMap<AudioAssetId, Vec<u64>> = HashMap::new();
    for clip in clips {
        if clip.placement.sync_mode == AudioSyncMode::Stop {
            let stop_sample = settings.fps.frame_to_sample(clip.start_frame, sample_rate);
            stop_samples
                .entry(clip.placement.asset_id)
                .or_default()
                .push(stop_sample);
        }
    }
    for stops in stop_samples.values_mut() {
        stops.sort_unstable();
    }

    let mut scratch = vec![0.0_f32; MIX_CHUNK_FRAMES * 2];

    for clip in clips {
        if clip.placement.sync_mode == AudioSyncMode::Stop {
            continue;
        }
        let Some(source) = assets.get(&clip.placement.asset_id) else {
            continue;
        };
        if source.total_frames() == 0 {
            continue;
        }

        let start_sample = settings.fps.frame_to_sample(clip.start_frame, sample_rate);
        if start_sample >= s_total {
            continue;
        }

        let asset_frames = source.total_frames();
        let trim_start = clip.placement.trim_start_samples.min(asset_frames);
        let trim_end = clip
            .placement
            .trim_end_samples
            .unwrap_or(asset_frames)
            .min(asset_frames);
        if trim_end <= trim_start {
            continue;
        }
        let single_len = trim_end - trim_start;
        let total_plays = (clip.placement.loop_count as u64).saturating_add(1);
        let unclipped_play_len = single_len.saturating_mul(total_plays);

        // Determine timeline end sample based on Stream span, Stop markers, and S_total.
        let mut end_sample = s_total;
        if clip.placement.sync_mode == AudioSyncMode::Stream {
            if let Some(span) = clip.span_frames {
                let span_end_frame = clip.start_frame.saturating_add(span);
                let span_end_sample = settings.fps.frame_to_sample(span_end_frame, sample_rate);
                end_sample = end_sample.min(span_end_sample);
            }
        }
        if let Some(stops) = stop_samples.get(&clip.placement.asset_id) {
            if let Some(&first_stop) = stops.iter().find(|&&s| s > start_sample) {
                end_sample = end_sample.min(first_stop);
            }
        }
        if end_sample <= start_sample {
            continue;
        }

        let clip_play_len = unclipped_play_len.min(end_sample - start_sample);
        if clip_play_len == 0 {
            continue;
        }

        let gain = db_to_linear(clip.placement.volume_db);
        let (pan_l, pan_r) = pan_gains(clip.placement.pan);
        let gain_l = gain * pan_l;
        let gain_r = gain * pan_r;

        let fade_in = clip.placement.fade_in_samples;
        let fade_out = clip.placement.fade_out_samples;
        let ch = source.channels().max(1) as usize;

        let mut rel = 0_u64;
        while rel < clip_play_len {
            let offset_in_loop = rel % single_len;
            let src_frame = trim_start + offset_in_loop;
            let until_loop_end = single_len - offset_in_loop;
            let until_clip_end = clip_play_len - rel;
            let req_frames = (until_loop_end.min(until_clip_end) as usize).min(MIX_CHUNK_FRAMES);

            if scratch.len() < req_frames * ch {
                scratch.resize(req_frames * ch, 0.0);
            }
            let read_frames = source.read_frames(src_frame, &mut scratch[..req_frames * ch]);
            if read_frames == 0 {
                break;
            }

            let out_base_frame = (start_sample + rel) as usize;
            for i in 0..read_frames {
                let env = fade_envelope(rel + i as u64, clip_play_len, fade_in, fade_out);
                let (sl, sr) = if ch >= 2 {
                    (scratch[i * ch], scratch[i * ch + 1])
                } else {
                    (scratch[i], scratch[i])
                };
                let dst_idx = (out_base_frame + i) * 2;
                output[dst_idx] += sl * gain_l * env;
                output[dst_idx + 1] += sr * gain_r * env;
            }

            rel += read_frames as u64;
        }
    }

    Ok(output)
}
