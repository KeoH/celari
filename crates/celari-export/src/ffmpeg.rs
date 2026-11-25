use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Instant;

use celari_render::CpuRenderer;
use rayon::prelude::*;

use crate::config::{
    ExportBackend, ExportCancel, ExportConfig, ExportInputs, ExportPhase, ExportProgress,
    ExportReport, VideoFormat, WavBitDepth,
};
use crate::error::ExportError;
use crate::pipeline::{
    ValidatedExportPlan, check_cancelled, evaluate_scaled_scene, export_render_options,
    finalize_rgba8_pixels, mix_audio_for_plan, render_cpu_frame, try_init_gpu_renderer,
    write_wav_file,
};

const CPU_STREAM_BATCH_SIZE: usize = 8;
static TEMP_WAV_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Closed-video export backend spawning `ffmpeg` as a sidecar subprocess (`RF-21`).
///
/// Streams raw RGBA8 frames composited over the stage background to `ffmpeg`'s `stdin`
/// alongside a temporary lossless WAV master, tagging output with explicit BT.709 colorimetry
/// (`-colorspace bt709 -color_primaries bt709 -color_trc iec61966-2-1`, audit A-08).
#[derive(Debug, Clone, Copy, Default)]
pub struct FfmpegSidecarBackend;

impl FfmpegSidecarBackend {
    pub fn new() -> Self {
        Self
    }

    /// Resolves and validates an `ffmpeg` executable from `override_path` or `PATH`.
    pub fn resolve_ffmpeg_binary(override_path: Option<&Path>) -> Result<PathBuf, ExportError> {
        if let Some(path) = override_path {
            if check_binary_works(path) {
                return Ok(path.to_path_buf());
            }
            return Err(ExportError::FfmpegNotFound {
                searched: path.display().to_string(),
            });
        }

        let candidates = ["ffmpeg", "/usr/bin/ffmpeg", "/usr/local/bin/ffmpeg"];
        for candidate in candidates {
            let p = Path::new(candidate);
            if check_binary_works(p) {
                return Ok(p.to_path_buf());
            }
        }

        Err(ExportError::FfmpegNotFound {
            searched: candidates.join(", "),
        })
    }
}

fn check_binary_works(bin: &Path) -> bool {
    Command::new(bin)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

struct TempWavGuard {
    path: PathBuf,
}

impl TempWavGuard {
    fn new(prefix: &str) -> Self {
        let id = TEMP_WAV_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let sanitized: String = prefix
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .collect();
        let stem = if sanitized.is_empty() { "celari" } else { sanitized.as_str() };
        Self {
            path: std::env::temp_dir().join(format!("{stem}-{pid}-{id}.wav")),
        }
    }
}

impl Drop for TempWavGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl ExportBackend for FfmpegSidecarBackend {
    fn name(&self) -> &'static str {
        "FfmpegSidecarBackend"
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

        let ffmpeg_bin = Self::resolve_ffmpeg_binary(config.ffmpeg_path.as_deref())?;
        let plan = ValidatedExportPlan::from_inputs(inputs, config)?;

        if !plan.width.is_multiple_of(2) || !plan.height.is_multiple_of(2) {
            return Err(ExportError::InvalidConfig(format!(
                "yuv420p video encoding requires even dimensions (got {}x{})",
                plan.width, plan.height
            )));
        }

        if let Some(parent) = config.output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        on_progress(ExportProgress {
            phase: ExportPhase::PreparingAudio,
            current_frame: 0,
            total_frames: plan.frame_count,
            fraction: 0.0,
            message: "Mixing offline audio master".to_string(),
        });

        let mixed_audio = mix_audio_for_plan(inputs, &plan)?;
        check_cancelled(cancel)?;

        let temp_wav_guard = TempWavGuard::new(&config.file_prefix);
        write_wav_file(&temp_wav_guard.path, plan.sample_rate, WavBitDepth::Float32, &mixed_audio)?;
        check_cancelled(cancel)?;

        let crf = config.crf.unwrap_or_else(|| config.video_format.default_crf());
        let mut cmd = Command::new(&ffmpeg_bin);
        cmd.arg("-y")
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .args(["-f", "rawvideo"])
            .args(["-pixel_format", "rgba"])
            .args(["-video_size", &format!("{}x{}", plan.width, plan.height)])
            .args(["-framerate", &format!("{}/{}", plan.fps.num, plan.fps.den)])
            .args(["-i", "pipe:0"])
            .arg("-i")
            .arg(&temp_wav_guard.path)
            .args([
                "-vf",
                "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,setparams=color_primaries=bt709:color_trc=iec61966-2-1:colorspace=bt709:range=tv",
            ]);

        match config.video_format {
            VideoFormat::Mp4H264 => {
                cmd.args(["-c:v", "libx264"])
                    .args(["-crf", &crf.to_string()])
                    .args(["-pix_fmt", "yuv420p"])
                    .args(["-colorspace", "bt709"])
                    .args(["-color_primaries", "bt709"])
                    .args(["-color_trc", "iec61966-2-1"])
                    .args(["-color_range", "tv"])
                    .args(["-c:a", "aac"])
                    .args(["-b:a", "192k"])
                    .args(["-movflags", "+faststart"]);
            }
            VideoFormat::WebmVp9 => {
                cmd.args(["-c:v", "libvpx-vp9"])
                    .args(["-crf", &crf.to_string()])
                    .args(["-b:v", "0"])
                    .args(["-pix_fmt", "yuv420p"])
                    .args(["-colorspace", "bt709"])
                    .args(["-color_primaries", "bt709"])
                    .args(["-color_trc", "iec61966-2-1"])
                    .args(["-color_range", "tv"])
                    .args(["-c:a", "libopus"])
                    .args(["-b:a", "192k"]);
            }
        }

        cmd.arg("-shortest")
            .arg(&config.output_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn()?;
        let stderr_pipe = child.stderr.take();
        let stderr_handle = thread::spawn(move || -> String {
            let mut buf = String::new();
            if let Some(mut err) = stderr_pipe {
                let _ = err.read_to_string(&mut buf);
            }
            buf
        });

        let stdin_pipe = child
            .stdin
            .take()
            .ok_or_else(|| ExportError::InvalidConfig("failed to open ffmpeg stdin".to_string()))?;

        let stream_res = stream_frames_to_ffmpeg(
            stdin_pipe,
            inputs,
            config,
            &plan,
            cancel,
            on_progress,
        );

        let used_gpu = match stream_res {
            Ok(used_gpu) => used_gpu,
            Err(err) => {
                abort_child(&mut child);
                let _ = stderr_handle.join();
                let _ = fs::remove_file(&config.output_path);
                return Err(err);
            }
        };

        on_progress(ExportProgress {
            phase: ExportPhase::Finalizing,
            current_frame: plan.frame_count,
            total_frames: plan.frame_count,
            fraction: 1.0,
            message: "Finalizing video container".to_string(),
        });

        let status = child.wait()?;
        let stderr_text = stderr_handle.join().unwrap_or_default();

        if check_cancelled(cancel).is_err() {
            let _ = fs::remove_file(&config.output_path);
            return Err(ExportError::Cancelled);
        }

        if !status.success() {
            let _ = fs::remove_file(&config.output_path);
            return Err(ExportError::FfmpegFailed {
                exit_code: status.code(),
                stderr: stderr_text.trim().to_string(),
            });
        }

        Ok(ExportReport {
            output_path: config.output_path.clone(),
            generated_files: vec![config.output_path.clone()],
            manifest_path: None,
            audio_path: None,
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

fn abort_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn stream_frames_to_ffmpeg(
    stdin: std::process::ChildStdin,
    inputs: &ExportInputs<'_>,
    config: &ExportConfig,
    plan: &ValidatedExportPlan<'_>,
    cancel: Option<&ExportCancel>,
    on_progress: &mut dyn FnMut(ExportProgress),
) -> Result<bool, ExportError> {
    let mut writer = BufWriter::with_capacity(1024 * 1024, stdin);
    // Video export is always opaque composited over the stage background color.
    let render_opts = export_render_options(plan.width, plan.height, false);
    let bg_color = inputs.project.settings.background_color;

    let mut gpu = try_init_gpu_renderer(config.prefer_gpu, plan.width, plan.height);
    let used_gpu = gpu.is_some();

    let mut streamed = 0_u32;

    if let Some(gpu_ref) = gpu.as_mut() {
        for frame_idx in plan.frame_range.clone() {
            check_cancelled(cancel)?;
            let evaluated = evaluate_scaled_scene(
                inputs.project,
                config.scene_index,
                frame_idx,
                plan.width,
                plan.height,
            )?;
            if let Some(mut rgba) = gpu_ref.begin_pipelined_render(
                &evaluated,
                None,
                inputs.bitmaps_lookup(),
                &render_opts,
            )? {
                finalize_rgba8_pixels(&mut rgba, false, bg_color);
                writer.write_all(&rgba)?;
                streamed += 1;
                on_progress(ExportProgress {
                    phase: ExportPhase::EncodingVideo,
                    current_frame: streamed,
                    total_frames: plan.frame_count,
                    fraction: streamed as f32 / plan.frame_count as f32,
                    message: format!("Encoding frame {streamed}/{}", plan.frame_count),
                });
            }
        }
        for mut rgba in gpu_ref.finish_pipelined_renders()? {
            check_cancelled(cancel)?;
            finalize_rgba8_pixels(&mut rgba, false, bg_color);
            writer.write_all(&rgba)?;
            streamed += 1;
            on_progress(ExportProgress {
                phase: ExportPhase::EncodingVideo,
                current_frame: streamed,
                total_frames: plan.frame_count,
                fraction: streamed as f32 / plan.frame_count as f32,
                message: format!("Encoding frame {streamed}/{}", plan.frame_count),
            });
        }
    } else {
        let all_frames: Vec<u32> = plan.frame_range.clone().collect();
        for chunk in all_frames.chunks(CPU_STREAM_BATCH_SIZE) {
            check_cancelled(cancel)?;
            let rendered: Vec<Vec<u8>> = chunk
                .par_iter()
                .map_init(
                    || CpuRenderer::new(plan.width, plan.height),
                    |cpu_res, &frame_idx| -> Result<Vec<u8>, ExportError> {
                        check_cancelled(cancel)?;
                        let cpu = match cpu_res {
                            Ok(c) => c,
                            Err(err) => return Err(ExportError::InvalidConfig(err.to_string())),
                        };
                        let evaluated = evaluate_scaled_scene(
                            inputs.project,
                            config.scene_index,
                            frame_idx,
                            plan.width,
                            plan.height,
                        )?;
                        render_cpu_frame(
                            cpu,
                            &evaluated,
                            inputs.bitmaps_lookup(),
                            &render_opts,
                            false,
                            bg_color,
                        )
                    },
                )
                .collect::<Result<Vec<_>, _>>()?;

            for rgba in rendered {
                check_cancelled(cancel)?;
                writer.write_all(&rgba)?;
                streamed += 1;
            }
            on_progress(ExportProgress {
                phase: ExportPhase::EncodingVideo,
                current_frame: streamed,
                total_frames: plan.frame_count,
                fraction: streamed as f32 / plan.frame_count as f32,
                message: format!("Encoding frame {streamed}/{}", plan.frame_count),
            });
        }
    }

    writer.flush()?;
    drop(writer);
    Ok(used_gpu)
}
