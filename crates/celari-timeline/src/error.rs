use celari_model::ids::SymbolId;
use thiserror::Error;

/// Errors returned by `celari-timeline` evaluation routines.
#[derive(Debug, Error)]
pub enum TimelineError {
    /// Requested scene index does not exist in `Project::scenes`.
    #[error("scene index {index} out of bounds (project has {count} scenes)")]
    SceneOutOfBounds { index: usize, count: usize },

    /// A symbol directly or indirectly instantiates itself.
    #[error("infinite symbol cycle detected at symbol {symbol_id}")]
    SymbolCycle {
        symbol_id: SymbolId,
        chain: Vec<SymbolId>,
    },

    /// Symbol nesting depth exceeded the safety limit.
    #[error("symbol nesting exceeded maximum depth ({max_depth})")]
    MaxNestingDepth { max_depth: usize },

    /// Propagated data-model error.
    #[error("model error: {0}")]
    Model(#[from] celari_model::ModelError),
}
