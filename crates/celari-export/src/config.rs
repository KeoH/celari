use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use celari_audio::AudioSource;
use celari_model::ids::AudioAssetId;
use celari_model::project::{FrameRate, Project};
use celari_render::BitmapLookup;

use crate::error::ExportError;

/// Target output resolution strategy for vector rasterization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ExportResolution {
    /// Uniform scale multiplier relative to `Project::settings` (`1.0`, `2.0`, `4.0`, etc.).
    Scale(f32),
    /// Explicit pixel dimensions.
    Custom { width: u32, height: u32 },
}

impl Default for ExportResolution {
    fn default() -> Self {
        Self::Scale(1.0)
    }
}

impl ExportResolution {
    /// Resolves output `(width, height)` in pixels from the project's stage dimensions.
    pub fn resolve(self, stage_width: u32, stage_height: u32) -> Result<(u32, u32), ExportError> {
        if stage_width == 0 || stage_height == 0 {
            return Err(ExportError::InvalidConfig(format!(
                "stage dimensions must be non-zero (got {stage_width}x{stage_height})"
            )));
        }

        let (w, h) = match self {
            Self::Scale(factor) => {
                if !factor.is_finite() || factor <= 0.0 {
                    return Err(ExportError::InvalidConfig(format!(
                        "scale factor must be finite and > 0 (got {factor})"
                    )));
                }
                let w = (f64::from(stage_width) * f64::from(factor)).round();
                let h = (f64::from(stage_height) * f64::from(factor)).round();
                if w < 1.0 || h < 1.0 || w > f64::from(u32::MAX) || h > f64::from(u32::MAX) {
                    return Err(ExportError::InvalidConfig(format!(
                        "scaled dimensions {w}x{h} out of range"
                    )));
                }
                (w as u32, h as u32)
            }
            Self::Custom { width, height } => {
                if width == 0 || height == 0 {
                    return Err(ExportError::InvalidConfig(format!(
                        "custom export dimensions must be non-zero (got {width}x{height})"
                    )));
                }
                (width, height)
            }
        };

        Ok((w, h))
    }
}

/// Bit depth / sample format for exported master WAV audio (`RF-22`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WavBitDepth {
    /// 24-bit signed integer PCM (`_24bit.wav`).
    #[default]
    Int24,
    /// 32-bit IEEE floating-point PCM (`_32f.wav`).
    Float32,
}

impl WavBitDepth {
    /// Filename suffix token (`"24bit"` or `"32f"`).
    pub fn file_tag(self) -> &'static str {
        match self {
            Self::Int24 => "24bit",
            Self::Float32 => "32f",
        }
    }
}

/// Container and codec profile for closed video export (`RF-21`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum VideoFormat {
    /// MP4 container with H.264 (`libx264`, `yuv420p`) + AAC (`aac`).
    #[default]
    Mp4H264,
    /// WebM container with VP9 (`libvpx-vp9`, `yuv420p`) + Opus (`libopus`).
    WebmVp9,
}

impl VideoFormat {
    /// Recommended default CRF when `ExportConfig::crf` is `None`.
    pub fn default_crf(self) -> u8 {
        match self {
            Self::Mp4H264 => 18,
            Self::WebmVp9 => 24,
        }
    }

    /// Standard file extension (`"mp4"` or `"webm"`).
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mp4H264 => "mp4",
            Self::WebmVp9 => "webm",
        }
    }
}

/// Configuration shared across export backends.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportConfig {
    /// Destination directory (for `ImageSequenceAudioBackend`) or video file path (for `FfmpegSidecarBackend`).
    pub output_path: PathBuf,
    /// Index into `Project::scenes` to export.
    pub scene_index: usize,
    /// Optional 0-based half-open frame range `start..end`. When `None`, exports `0..scene.timeline.total_frames()`.
    pub frame_range: Option<Range<u32>>,
    /// Scale multiplier or explicit custom target resolution.
    pub resolution: ExportResolution,
    /// When `true` (PNG image or PNG sequence), writes straight-alpha RGBA PNGs without stage background.
    pub transparent_background: bool,
    /// Filename prefix for generated PNG frames and master WAV file.
    pub file_prefix: String,
    /// Master WAV sample format (`Int24` or `Float32`).
    pub wav_bit_depth: WavBitDepth,
    /// Video container/codec preset for `FfmpegSidecarBackend`.
    pub video_format: VideoFormat,
    /// Optional CRF quality override (lower = higher quality).
    pub crf: Option<u8>,
    /// Optional explicit path to the `ffmpeg` executable.
    pub ffmpeg_path: Option<PathBuf>,
    /// Prefer GPU headless rendering via `wgpu` when available, falling back to `CpuRenderer`.
    pub prefer_gpu: bool,
}

impl Default for ExportConfig {
    fn default() -> Self {
        Self {
            output_path: PathBuf::from("export"),
            scene_index: 0,
            frame_range: None,
            resolution: ExportResolution::Scale(1.0),
            transparent_background: false,
            file_prefix: "celari_export".to_string(),
            wav_bit_depth: WavBitDepth::Int24,
            video_format: VideoFormat::Mp4H264,
            crf: None,
            ffmpeg_path: None,
            prefer_gpu: true,
        }
    }
}

impl ExportConfig {
    /// Creates a new configuration writing to `output_path`.
    pub fn new(output_path: impl Into<PathBuf>) -> Self {
        Self {
            output_path: output_path.into(),
            ..Self::default()
        }
    }
}

/// Coarse pipeline stage reported via [`ExportProgress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportPhase {
    PreparingAudio,
    RenderingFrames,
    EncodingVideo,
    Finalizing,
}

/// Progress update emitted during an export run.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportProgress {
    pub phase: ExportPhase,
    pub current_frame: u32,
    pub total_frames: u32,
    pub fraction: f32,
    pub message: String,
}

/// Cooperative cancellation token backed by `Arc<AtomicBool>`.
#[derive(Debug, Clone, Default)]
pub struct ExportCancel {
    flag: Arc<AtomicBool>,
}

impl ExportCancel {
    /// Creates an active, uncancelled token.
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Wraps an existing `Arc<AtomicBool>` flag.
    pub fn from_arc(flag: Arc<AtomicBool>) -> Self {
        Self { flag }
    }

    /// Signals cancellation to any running export observing this token.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    /// Returns `true` if cancellation was requested.
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Returns the underlying `Arc<AtomicBool>`.
    pub fn as_arc(&self) -> &Arc<AtomicBool> {
        &self.flag
    }
}

/// Summary returned upon successful export completion.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportReport {
    pub output_path: PathBuf,
    pub generated_files: Vec<PathBuf>,
    pub manifest_path: Option<PathBuf>,
    pub audio_path: Option<PathBuf>,
    pub frames_exported: u32,
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub audio_sample_rate: u32,
    pub audio_samples_written: u64,
    pub used_gpu: bool,
    pub elapsed: Duration,
}

/// Immutable inputs passed to an [`ExportBackend`].
pub struct ExportInputs<'a> {
    pub project: &'a Project,
    pub audio_assets: &'a HashMap<AudioAssetId, Arc<dyn AudioSource>>,
    pub bitmaps: Option<&'a (dyn BitmapLookup + Sync)>,
}

impl<'a> ExportInputs<'a> {
    /// Creates export inputs for `project` and decoded `audio_assets`.
    pub fn new(
        project: &'a Project,
        audio_assets: &'a HashMap<AudioAssetId, Arc<dyn AudioSource>>,
    ) -> Self {
        Self {
            project,
            audio_assets,
            bitmaps: None,
        }
    }

    /// Attaches decoded bitmap textures for `DisplayElement::BitmapInstance` rendering.
    pub fn with_bitmaps(mut self, bitmaps: &'a (dyn BitmapLookup + Sync)) -> Self {
        self.bitmaps = Some(bitmaps);
        self
    }

    pub(crate) fn bitmaps_lookup(&self) -> Option<&dyn BitmapLookup> {
        self.bitmaps.map(|b| b as &dyn BitmapLookup)
    }
}

/// Pluggable media export backend (`ImageSequenceAudioBackend`, `FfmpegSidecarBackend`, etc.).
pub trait ExportBackend {
    /// Human-readable backend identifier.
    fn name(&self) -> &'static str;

    /// Executes the export synchronously, reporting progress and honoring `cancel`.
    fn export(
        &self,
        inputs: &ExportInputs<'_>,
        config: &ExportConfig,
        cancel: Option<&ExportCancel>,
        on_progress: &mut dyn FnMut(ExportProgress),
    ) -> Result<ExportReport, ExportError>;
}
