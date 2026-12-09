use std::fs::File;
use std::io::BufWriter;
use std::ops::Range;
use std::path::Path;

use celari_audio::mix_timeline_offline;
use celari_model::elements::Transform2D;
use celari_model::eval_types::EvaluatedScene;
use celari_model::project::{ColorRgba8, FrameRate, Project, Scene};
use celari_render::{
    BitmapLookup, CpuRenderer, GpuRenderer, StageRenderOptions, composite_over_opaque,
    unpremultiply_rgba8,
};
use celari_timeline::{TimelineError, evaluate_scene};

use crate::config::{ExportCancel, ExportConfig, ExportInputs, WavBitDepth};
use crate::error::ExportError;

/// Resolved, validated export parameters shared across all backends.
pub(crate) struct ValidatedExportPlan<'a> {
    pub scene: &'a Scene,
    pub frame_range: Range<u32>,
    pub frame_count: u32,
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub sample_rate: u32,
    pub total_audio_samples: u64,
}

impl<'a> ValidatedExportPlan<'a> {
    pub fn from_inputs(
        inputs: &'a ExportInputs<'_>,
        config: &ExportConfig,
    ) -> Result<Self, ExportError> {
        let project = inputs.project;
        let scene = project
            .scenes
            .get(config.scene_index)
            .ok_or(TimelineError::SceneOutOfBounds {
                index: config.scene_index,
                count: project.scenes.len(),
            })?;

        if project.settings.audio_sample_rate == 0 {
            return Err(ExportError::InvalidConfig(
                "audio_sample_rate must be > 0".to_string(),
            ));
        }

        let frame_range = match &config.frame_range {
            Some(r) => r.clone(),
            None => 0..scene.timeline.total_frames(),
        };

        if frame_range.start >= frame_range.end {
            return Err(ExportError::InvalidConfig(format!(
                "frame_range must be non-empty (got {}..{})",
                frame_range.start, frame_range.end
            )));
        }

        let frame_count = frame_range.end - frame_range.start;
        let (width, height) = config
            .resolution
            .resolve(project.settings.width, project.settings.height)?;

        let fps = project.settings.fps;
        let sample_rate = project.settings.audio_sample_rate;
        let total_audio_samples = fps.frame_to_sample(frame_count, sample_rate);

        Ok(Self {
            scene,
            frame_range,
            frame_count,
            width,
            height,
            fps,
            sample_rate,
            total_audio_samples,
        })
    }
}

#[inline]
pub(crate) fn check_cancelled(cancel: Option<&ExportCancel>) -> Result<(), ExportError> {
    if cancel.is_some_and(ExportCancel::is_cancelled) {
        Err(ExportError::Cancelled)
    } else {
        Ok(())
    }
}

/// Evaluates `frame` and applies resolution scaling to `camera_transform` when target pixel
/// dimensions differ from the stage dimensions.
pub(crate) fn evaluate_scaled_scene(
    project: &Project,
    scene_index: usize,
    frame: u32,
    target_width: u32,
    target_height: u32,
) -> Result<EvaluatedScene, ExportError> {
    let mut evaluated = evaluate_scene(project, scene_index, frame)?;
    if target_width != evaluated.width || target_height != evaluated.height {
        let sx = f64::from(target_width) / f64::from(evaluated.width);
        let sy = f64::from(target_height) / f64::from(evaluated.height);
        let scale_affine = Transform2D {
            scale_x: sx,
            scale_y: sy,
            ..Transform2D::IDENTITY
        }
        .to_affine();
        evaluated.camera_transform = scale_affine * evaluated.camera_transform;
    }
    Ok(evaluated)
}

/// Mixes offline stereo `f32` PCM for `plan.frame_range`, returning an exact-length buffer of
/// `2 * plan.total_audio_samples` interleaved stereo floats.
pub(crate) fn mix_audio_for_plan(
    inputs: &ExportInputs<'_>,
    plan: &ValidatedExportPlan<'_>,
) -> Result<Vec<f32>, ExportError> {
    let project = inputs.project;
    let total_samples = plan.total_audio_samples as usize;
    let expected_floats = total_samples.saturating_mul(2);

    if plan.frame_range.start == 0 {
        let mixed = mix_timeline_offline(
            &project.settings,
            &plan.scene.timeline,
            plan.frame_count,
            inputs.audio_assets,
        )?;
        debug_assert_eq!(mixed.len(), expected_floats);
        return Ok(mixed);
    }

    let mixed_to_end = mix_timeline_offline(
        &project.settings,
        &plan.scene.timeline,
        plan.frame_range.end,
        inputs.audio_assets,
    )?;
    let start_sample = plan
        .fps
        .frame_to_sample(plan.frame_range.start, plan.sample_rate) as usize;
    let start_float = start_sample.saturating_mul(2);

    let mut out = vec![0.0_f32; expected_floats];
    if start_float < mixed_to_end.len() {
        let avail = mixed_to_end.len() - start_float;
        let copy_len = avail.min(expected_floats);
        out[..copy_len].copy_from_slice(&mixed_to_end[start_float..start_float + copy_len]);
    }
    Ok(out)
}

/// Writes stereo interleaved `f32` PCM samples to a WAV file using `hound`.
pub(crate) fn write_wav_file(
    path: &Path,
    sample_rate: u32,
    bit_depth: WavBitDepth,
    stereo_f32: &[f32],
) -> Result<(), ExportError> {
    let spec = match bit_depth {
        WavBitDepth::Int24 => hound::WavSpec {
            channels: 2,
            sample_rate,
            bits_per_sample: 24,
            sample_format: hound::SampleFormat::Int,
        },
        WavBitDepth::Float32 => hound::WavSpec {
            channels: 2,
            sample_rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    };

    let file = File::create(path)?;
    let buf_writer = BufWriter::with_capacity(64 * 1024, file);
    let mut writer = hound::WavWriter::new(buf_writer, spec)?;

    match bit_depth {
        WavBitDepth::Int24 => {
            const MAX_I24: f32 = 8_388_607.0;
            const MIN_I24_I32: i32 = -8_388_608;
            const MAX_I24_I32: i32 = 8_388_607;
            for &sample in stereo_f32 {
                let clamped = if sample.is_finite() {
                    sample.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                let quantized = (clamped * MAX_I24).round() as i32;
                writer.write_sample(quantized.clamp(MIN_I24_I32, MAX_I24_I32))?;
            }
        }
        WavBitDepth::Float32 => {
            for &sample in stereo_f32 {
                let clean = if sample.is_finite() { sample } else { 0.0 };
                writer.write_sample(clean)?;
            }
        }
    }

    writer.finalize()?;
    Ok(())
}

/// Applies either straight-alpha unpremultiplication or opaque stage background compositing to a
/// premultiplied RGBA8 framebuffer produced by Vello.
#[inline]
pub(crate) fn finalize_rgba8_pixels(
    buf: &mut [u8],
    transparent_background: bool,
    background_color: ColorRgba8,
) {
    if transparent_background {
        unpremultiply_rgba8(buf);
    } else {
        composite_over_opaque(buf, background_color);
    }
}

/// Builds `StageRenderOptions` configured for export at `width x height`.
pub(crate) fn export_render_options(
    width: u32,
    height: u32,
    transparent_background: bool,
) -> StageRenderOptions {
    let mut opts = StageRenderOptions::export(transparent_background);
    opts.target_width = Some(width);
    opts.target_height = Some(height);
    opts
}

/// Attempts to initialize headless `GpuRenderer` if `prefer_gpu` is enabled, returning `None`
/// when no compatible `wgpu` adapter exists so callers fall back cleanly to `CpuRenderer`.
pub(crate) fn try_init_gpu_renderer(prefer_gpu: bool, width: u32, height: u32) -> Option<GpuRenderer> {
    if !prefer_gpu {
        return None;
    }
    match GpuRenderer::new_headless_blocking(width, height) {
        Ok(gpu) => {
            tracing::debug!(width, height, "initialized headless GPU renderer for export");
            Some(gpu)
        }
        Err(err) => {
            tracing::debug!(
                error = %err,
                "GPU renderer unavailable for export; falling back to deterministic CPU renderer"
            );
            None
        }
    }
}

/// Renders a single frame via `CpuRenderer` and applies final alpha conversion.
pub(crate) fn render_cpu_frame(
    cpu: &mut CpuRenderer,
    scene: &EvaluatedScene,
    bitmaps: Option<&dyn BitmapLookup>,
    options: &StageRenderOptions,
    transparent_background: bool,
    background_color: ColorRgba8,
) -> Result<Vec<u8>, ExportError> {
    let mut buf = cpu.render_to_premul_rgba8(scene, None, bitmaps, options)?;
    finalize_rgba8_pixels(&mut buf, transparent_background, background_color);
    Ok(buf)
}

pub(crate) fn format_sample_rate_tag(sample_rate: u32) -> String {
    if sample_rate.is_multiple_of(1000) {
        format!("{}khz", sample_rate / 1000)
    } else {
        format!("{sample_rate}hz")
    }
}

/// Writes an 8-bit straight-alpha RGBA PNG image to `path`.
pub(crate) fn write_rgba8_png(
    path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), ExportError> {
    let file = File::create(path)?;
    let w = BufWriter::with_capacity(64 * 1024, file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    writer.finish()?;
    Ok(())
}
