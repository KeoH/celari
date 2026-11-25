use thiserror::Error;

/// Errors returned by vector geometry, editing, and spatial operations.
#[derive(Debug, Error, Clone, PartialEq)]
pub enum VectorError {
    /// Input contains non-finite coordinates or invalid dimensions.
    #[error("invalid geometry input: {0}")]
    InvalidInput(String),

    /// Segment index is out of bounds for the given path.
    #[error("segment index {index} out of bounds (segment count: {count})")]
    InvalidSegmentIndex { index: usize, count: usize },

    /// Parametric coordinate `t` is invalid (non-finite or outside `[0, 1]`).
    #[error("invalid curve parameter t={0}")]
    InvalidParameter(f64),

    /// Operation is reserved for Phase 3B planar subdivision (Merge Drawing).
    #[error("planar operation not yet implemented (Phase 3B): {0}")]
    UnsupportedPlanarOperation(&'static str),
}
