use std::fs;
use std::time::Instant;

use celari_render::CpuRenderer;
use celari_timeline::TimelineError;

use crate::config::{
    ExportBackend, ExportCancel, ExportConfig, ExportInputs, ExportPhase, ExportProgress,
    ExportReport,
};
use crate::error::ExportError;
use crate::pipeline::{
    check_cancelled, evaluate_scaled_scene, export_render_options, finalize_rgba8_pixels,
    render_cpu_frame, try_init_gpu_renderer, write_rgba8_png,
};

/// Pure-Rust export backend producing a single lossless RGBA8 PNG image for one frame
/// (with optional transparent background).
#[derive(Debug, Clone, Copy, Default)]
pub struct SinglePngBackend;

impl SinglePngBackend {
    pub fn new() -> Self {
        Self
    }
}

impl ExportBackend for SinglePngBackend {
    fn name(&self) -> &'static str {
        "SinglePngBackend"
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

        let project = inputs.project;
        if config.scene_index >= project.scenes.len() {
            return Err(TimelineError::SceneOutOfBounds {
                index: config.scene_index,
                count: project.scenes.len(),
            }
            .into());
        }

        let frame_idx = match &config.frame_range {
            Some(r) => {
                if r.start >= r.end {
                    return Err(ExportError::InvalidConfig(format!(
                        "frame_range must be non-empty (got {}..{})",
                        r.start, r.end
                    )));
                }
                r.start
            }
            None => 0,
        };

        let (width, height) = config
            .resolution
            .resolve(project.settings.width, project.settings.height)?;

        if let Some(parent) = config.output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        on_progress(ExportProgress {
            phase: ExportPhase::RenderingFrames,
            current_frame: 0,
            total_frames: 1,
            fraction: 0.0,
            message: format!("Rendering PNG frame {}", frame_idx + 1),
        });

        let evaluated =
            evaluate_scaled_scene(project, config.scene_index, frame_idx, width, height)?;
        check_cancelled(cancel)?;

        let render_opts = export_render_options(width, height, config.transparent_background);
        let bg_color = project.settings.background_color;

        let mut gpu = try_init_gpu_renderer(config.prefer_gpu, width, height);
        let used_gpu = gpu.is_some();

        let rgba = if let Some(gpu_ref) = gpu.as_mut() {
            let mut buf = gpu_ref.render_to_rgba8(
                &evaluated,
                None,
                inputs.bitmaps_lookup(),
                &render_opts,
            )?;
            finalize_rgba8_pixels(&mut buf, config.transparent_background, bg_color);
            buf
        } else {
            let mut cpu = CpuRenderer::new(width, height)
                .map_err(|err| ExportError::InvalidConfig(err.to_string()))?;
            render_cpu_frame(
                &mut cpu,
                &evaluated,
                inputs.bitmaps_lookup(),
                &render_opts,
                config.transparent_background,
                bg_color,
            )?
        };

        check_cancelled(cancel)?;
        on_progress(ExportProgress {
            phase: ExportPhase::Finalizing,
            current_frame: 1,
            total_frames: 1,
            fraction: 0.9,
            message: "Writing PNG image".to_string(),
        });

        write_rgba8_png(&config.output_path, width, height, &rgba)?;

        on_progress(ExportProgress {
            phase: ExportPhase::Finalizing,
            current_frame: 1,
            total_frames: 1,
            fraction: 1.0,
            message: "PNG export complete".to_string(),
        });

        Ok(ExportReport {
            output_path: config.output_path.clone(),
            generated_files: vec![config.output_path.clone()],
            manifest_path: None,
            audio_path: None,
            frames_exported: 1,
            width,
            height,
            fps: project.settings.fps,
            audio_sample_rate: project.settings.audio_sample_rate,
            audio_samples_written: 0,
            used_gpu,
            elapsed: start_time.elapsed(),
        })
    }
}
