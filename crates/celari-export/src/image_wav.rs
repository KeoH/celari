use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::time::Instant;

use celari_render::{CpuRenderer, GpuRenderer, StageRenderOptions};
use rayon::prelude::*;

use crate::config::{
    ExportBackend, ExportCancel, ExportConfig, ExportInputs, ExportPhase, ExportProgress,
    ExportReport,
};
use crate::error::ExportError;
use crate::pipeline::{
    ValidatedExportPlan, check_cancelled, evaluate_scaled_scene, export_render_options,
    finalize_rgba8_pixels, format_sample_rate_tag, mix_audio_for_plan, render_cpu_frame,
    try_init_gpu_renderer, write_wav_file,
};

/// Chunk size bounding in-flight memory while keeping rayon PNG encoding workers saturated.
const EXPORT_BATCH_SIZE: usize = 16;

/// Pure-Rust export backend producing a lossless PNG image sequence, a master WAV audio track,
/// and a `manifest_export.json` descriptor (`RF-22`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ImageSequenceAudioBackend;

impl ImageSequenceAudioBackend {
    pub fn new() -> Self {
        Self
    }
}

impl ExportBackend for ImageSequenceAudioBackend {
    fn name(&self) -> &'static str {
        "ImageSequenceAudioBackend"
    }

    fn export(
        &self,
        inputs: &ExportInputs<'_>,
        config: &ExportConfig,
        cancel: Option<&ExportCancel>,
        on_progress: &mut dyn FnMut(ExportProgress),
    ) -> Result<ExportReport, ExportError> {
        let start_time = Instant::now();
        check_cancelled(cancel)?;

        let plan = ValidatedExportPlan::from_inputs(inputs, config)?;
        if config.file_prefix.trim().is_empty() {
            return Err(ExportError::InvalidConfig(
                "file_prefix must not be empty".to_string(),
            ));
        }

        let output_dir = &config.output_path;
        let frames_dir = output_dir.join("frames");
        let audio_dir = output_dir.join("audio");
        fs::create_dir_all(&frames_dir)?;
        fs::create_dir_all(&audio_dir)?;

        on_progress(ExportProgress {
            phase: ExportPhase::PreparingAudio,
            current_frame: 0,
            total_frames: plan.frame_count,
            fraction: 0.0,
            message: "Mixing offline audio master".to_string(),
        });

        let mixed_audio = mix_audio_for_plan(inputs, &plan)?;
        check_cancelled(cancel)?;

        let rate_tag = format_sample_rate_tag(plan.sample_rate);
        let wav_filename = format!(
            "{}_master_{}_{}.wav",
            config.file_prefix,
            rate_tag,
            config.wav_bit_depth.file_tag()
        );
        let audio_rel_path = format!("audio/{wav_filename}");
        let audio_path = audio_dir.join(&wav_filename);
        write_wav_file(&audio_path, plan.sample_rate, config.wav_bit_depth, &mixed_audio)?;
        check_cancelled(cancel)?;

        let render_opts =
            export_render_options(plan.width, plan.height, config.transparent_background);
        let bg_color = inputs.project.settings.background_color;

        let mut gpu = try_init_gpu_renderer(config.prefer_gpu, plan.width, plan.height);
        let used_gpu = gpu.is_some();

        let mut frame_rel_paths = Vec::with_capacity(plan.frame_count as usize);
        let mut generated_files = Vec::with_capacity(plan.frame_count as usize + 2);

        let all_frames: Vec<u32> = plan.frame_range.clone().collect();
        let mut rendered_count = 0_u32;

        for chunk in all_frames.chunks(EXPORT_BATCH_SIZE) {
            check_cancelled(cancel)?;

            let batch_indices: Vec<(usize, u32, PathBuf, String)> = chunk
                .iter()
                .enumerate()
                .map(|(local_idx, &frame_idx)| {
                    let seq_num = rendered_count + local_idx as u32 + 1;
                    let filename = format!("{}_{:06}.png", config.file_prefix, seq_num);
                    let rel = format!("frames/{filename}");
                    let abs = frames_dir.join(&filename);
                    (local_idx, frame_idx, abs, rel)
                })
                .collect();

            if let Some(gpu_ref) = gpu.as_mut() {
                encode_batch_gpu(
                    gpu_ref,
                    inputs,
                    config,
                    &plan,
                    &render_opts,
                    bg_color,
                    &batch_indices,
                    cancel,
                )?;
            } else {
                encode_batch_cpu(
                    inputs,
                    config,
                    &plan,
                    &render_opts,
                    bg_color,
                    &batch_indices,
                    cancel,
                )?;
            }

            for (_, _, abs, rel) in batch_indices {
                frame_rel_paths.push(rel);
                generated_files.push(abs);
            }

            rendered_count += chunk.len() as u32;
            on_progress(ExportProgress {
                phase: ExportPhase::RenderingFrames,
                current_frame: rendered_count,
                total_frames: plan.frame_count,
                fraction: rendered_count as f32 / plan.frame_count as f32,
                message: format!("Exported frame {rendered_count}/{}", plan.frame_count),
            });
        }

        check_cancelled(cancel)?;
        on_progress(ExportProgress {
            phase: ExportPhase::Finalizing,
            current_frame: plan.frame_count,
            total_frames: plan.frame_count,
            fraction: 1.0,
            message: "Writing manifest_export.json".to_string(),
        });

        let manifest_path = output_dir.join("manifest_export.json");
        let manifest_json = serde_json::json!({
            "format_version": 1,
            "project_title": inputs.project.metadata.title,
            "scene_id": plan.scene.id.to_string(),
            "scene_name": plan.scene.name,
            "scene_index": config.scene_index,
            "fps": {
                "num": plan.fps.num,
                "den": plan.fps.den,
                "f64": plan.fps.as_f64(),
            },
            "resolution": {
                "width": plan.width,
                "height": plan.height,
            },
            "frame_range": {
                "start": plan.frame_range.start,
                "end": plan.frame_range.end,
                "count": plan.frame_count,
            },
            "transparent_background": config.transparent_background,
            "audio": {
                "path": audio_rel_path,
                "sample_rate": plan.sample_rate,
                "channels": 2,
                "bit_depth": config.wav_bit_depth.file_tag(),
                "total_samples": plan.total_audio_samples,
            },
            "frames": frame_rel_paths,
        });

        let manifest_file = File::create(&manifest_path)?;
        serde_json::to_writer_pretty(BufWriter::new(manifest_file), &manifest_json)?;

        generated_files.push(audio_path.clone());
        generated_files.push(manifest_path.clone());

        Ok(ExportReport {
            output_path: output_dir.clone(),
            generated_files,
            manifest_path: Some(manifest_path),
            audio_path: Some(audio_path),
            frames_exported: plan.frame_count,
            width: plan.width,
            height: plan.height,
            fps: plan.fps,
            audio_sample_rate: plan.sample_rate,
            audio_samples_written: plan.total_audio_samples,
            used_gpu,
            elapsed: start_time.elapsed(),
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_batch_gpu(
    gpu: &mut GpuRenderer,
    inputs: &ExportInputs<'_>,
    config: &ExportConfig,
    plan: &ValidatedExportPlan<'_>,
    render_opts: &StageRenderOptions,
    bg_color: celari_model::project::ColorRgba8,
    batch: &[(usize, u32, PathBuf, String)],
    cancel: Option<&ExportCancel>,
) -> Result<(), ExportError> {
    let mut raw_frames: Vec<(&PathBuf, Vec<u8>)> = Vec::with_capacity(batch.len());
    let mut out_idx = 0usize;

    for &(_, frame_idx, _, _) in batch {
        check_cancelled(cancel)?;
        let evaluated = evaluate_scaled_scene(
            inputs.project,
            config.scene_index,
            frame_idx,
            plan.width,
            plan.height,
        )?;
        if let Some(bytes) = gpu.begin_pipelined_render(
            &evaluated,
            None,
            inputs.bitmaps_lookup(),
            render_opts,
        )? {
            raw_frames.push((&batch[out_idx].2, bytes));
            out_idx += 1;
        }
    }

    for bytes in gpu.finish_pipelined_renders()? {
        raw_frames.push((&batch[out_idx].2, bytes));
        out_idx += 1;
    }

    raw_frames
        .into_par_iter()
        .try_for_each(|(path, mut rgba)| -> Result<(), ExportError> {
            check_cancelled(cancel)?;
            finalize_rgba8_pixels(&mut rgba, config.transparent_background, bg_color);
            write_rgba8_png(path, plan.width, plan.height, &rgba)
        })
}

#[allow(clippy::too_many_arguments)]
fn encode_batch_cpu(
    inputs: &ExportInputs<'_>,
    config: &ExportConfig,
    plan: &ValidatedExportPlan<'_>,
    render_opts: &StageRenderOptions,
    bg_color: celari_model::project::ColorRgba8,
    batch: &[(usize, u32, PathBuf, String)],
    cancel: Option<&ExportCancel>,
) -> Result<(), ExportError> {
    batch.par_iter().try_for_each_init(
        || CpuRenderer::new(plan.width, plan.height),
        |cpu_res, (_, frame_idx, path, _)| -> Result<(), ExportError> {
            check_cancelled(cancel)?;
            let cpu = match cpu_res {
                Ok(c) => c,
                Err(err) => return Err(ExportError::InvalidConfig(err.to_string())),
            };
            let evaluated = evaluate_scaled_scene(
                inputs.project,
                config.scene_index,
                *frame_idx,
                plan.width,
                plan.height,
            )?;
            let rgba = render_cpu_frame(
                cpu,
                &evaluated,
                inputs.bitmaps_lookup(),
                render_opts,
                config.transparent_background,
                bg_color,
            )?;
            check_cancelled(cancel)?;
            write_rgba8_png(path, plan.width, plan.height, &rgba)
        },
    )
}

fn write_rgba8_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), ExportError> {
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
