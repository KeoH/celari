//! Celari Export: media export pipeline (single PNG, PNG sequence + WAV master, MP4/WebM sidecar).

pub use celari_model;

pub mod config;
pub mod error;
pub mod ffmpeg;
pub mod image_wav;
pub(crate) mod pipeline;
pub mod single_png;

pub use config::{
    ExportBackend, ExportCancel, ExportConfig, ExportInputs, ExportPhase, ExportProgress,
    ExportReport, ExportResolution, VideoFormat, WavBitDepth,
};
pub use error::ExportError;
pub use ffmpeg::FfmpegSidecarBackend;
pub use image_wav::ImageSequenceAudioBackend;
pub use single_png::SinglePngBackend;
