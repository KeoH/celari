use thiserror::Error;

/// Errors produced by `celari-audio`.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("audio decode error: {0}")]
    Decode(String),

    #[error("unsupported audio format or codec: {0}")]
    UnsupportedFormat(String),

    #[error("no audio track found in media stream")]
    NoAudioTrack,

    #[error("audio resample error: {0}")]
    Resample(String),

    #[error("audio I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("audio device error: {0}")]
    Device(String),

    #[error("no audio output device available")]
    NoOutputDevice,

    #[error("invalid audio parameter: {0}")]
    InvalidParameter(String),
}

pub type AudioResult<T> = std::result::Result<T, AudioError>;
