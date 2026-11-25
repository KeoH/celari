use thiserror::Error;

/// Errors produced by `celari-model` operations and `.clr` I/O.
#[derive(Debug, Error)]
pub enum ModelError {
    #[error("invalid frame rate: {num}/{den}")]
    InvalidFrameRate { num: u32, den: u32 },

    #[error("invalid color hex string: {0}")]
    InvalidHexColor(String),

    #[error("timeline invariant violation on layer {layer_id}: {reason}")]
    TimelineInvariant { layer_id: String, reason: String },

    #[error("keyframe not found at frame {0}")]
    KeyframeNotFound(u32),

    #[error("keyframe move from {from} to {to} (duration {duration}) overlaps existing keyframe at {conflict_at}")]
    KeyframeOverlap {
        from: u32,
        to: u32,
        duration: u32,
        conflict_at: u32,
    },

    #[error("scene not found: {0}")]
    SceneNotFound(String),

    #[error("layer not found: {0}")]
    LayerNotFound(String),

    #[error("element not found: {0}")]
    ElementNotFound(String),

    #[error("symbol not found: {0}")]
    SymbolNotFound(String),

    #[error("color swatch not found: {0}")]
    SwatchNotFound(String),

    #[error("invalid layer index {index} (len {len})")]
    InvalidLayerIndex { index: usize, len: usize },

    #[error("unsupported .clr format version {found} (max supported: {max_supported})")]
    UnsupportedFormatVersion { found: u32, max_supported: u32 },

    #[error("missing required archive entry: {0}")]
    MissingArchiveEntry(String),

    #[error("invalid command state: {0}")]
    CommandError(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
}
