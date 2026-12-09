//! Celari Model: core data structures, `.clr` serialization, timeline invariants,
//! evaluated scene contract, and Undo/Redo command history.

pub mod command;
pub mod elements;
pub mod error;
pub mod eval_types;
pub mod ids;
pub mod io;
pub mod project;
pub mod timeline;

#[cfg(test)]
mod tests;

pub use command::*;
pub use elements::*;
pub use error::ModelError;
pub use eval_types::*;
pub use ids::*;
pub use io::{
    AssetStore, load_project, make_relative_library_path, resolve_library_path,
    save_library_master, save_project, write_recovery_snapshot,
};
pub use project::*;
pub use timeline::*;
