//! Celari CLI library: headless project creation, JSON batch mutation engine,
//! SVG path parsing, deep inspection/validation, deterministic CPU rendering,
//! and headless media export.
//!
//! Designed with zero GUI/windowing dependencies so both `celari-cli` and a
//! follow-up `mcp` server module can wrap every operation directly.

pub mod error;
pub mod inspect;
pub mod mcp;
pub mod ops;
pub mod render;
pub mod schema;
pub mod svg_path;

#[cfg(test)]
mod tests;

use std::path::Path;

use celari_model::io::{AssetStore, load_project, save_project};
use celari_model::project::{ColorRgba8, FrameRate, Project};
use serde::{Deserialize, Serialize};

pub use error::{CliError, CliResult};
pub use inspect::{ProjectInspection, ValidationIssue, ValidationReport, inspect_project, validate_project};
pub use ops::{BatchRequest, BatchResult, Op, SceneRef, apply_batch};
pub use render::{
    ContactSheetOptions, ContactSheetReport, DecodedAssets, ExportFormatKind, ExportOptions,
    ExportSummary, RenderFrameOptions, RenderFrameReport, build_export_inputs, export_project,
    render_contact_sheet, render_contact_sheet_bytes, render_frame_to_png,
    render_frame_to_png_bytes, render_frame_to_rgba,
};
pub use schema::build_schema;
pub use svg_path::{parse_svg_path, polygon_path, star_path};

/// Parameters for creating a new `.clr` project via [`create_new_project`].
#[derive(Debug, Clone)]
pub struct NewProjectOptions {
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub background_color: ColorRgba8,
    pub title: String,
    pub audio_sample_rate: u32,
}

impl Default for NewProjectOptions {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: FrameRate::FPS_24,
            background_color: ColorRgba8::WHITE,
            title: "Untitled".to_string(),
            audio_sample_rate: 48_000,
        }
    }
}

/// Summary returned after creating a new `.clr` project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewProjectReport {
    pub path: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub background_color: String,
    pub default_scene_id: String,
    pub default_layer_id: String,
}

/// Creates a new `.clr` project file on disk with `options`.
pub fn create_new_project(path: &Path, options: &NewProjectOptions) -> CliResult<NewProjectReport> {
    if options.width == 0 || options.height == 0 {
        return Err(CliError::InvalidArgs(format!(
            "stage dimensions must be > 0 (got {}x{})",
            options.width, options.height
        )));
    }
    let mut project = Project::new_default();
    project.metadata.title = options.title.clone();
    project.settings.width = options.width;
    project.settings.height = options.height;
    project.settings.fps = FrameRate::new(options.fps.num, options.fps.den)?;
    project.settings.background_color = options.background_color;
    project.settings.audio_sample_rate = options.audio_sample_rate.max(1);

    let assets = AssetStore::new();
    save_project(path, &project, &assets)?;

    let default_scene_id = project.scenes[0].id.to_string();
    let default_layer_id = project.scenes[0].timeline.layers[0].id.to_string();

    Ok(NewProjectReport {
        path: path.display().to_string(),
        title: project.metadata.title,
        width: project.settings.width,
        height: project.settings.height,
        fps_num: project.settings.fps.num,
        fps_den: project.settings.fps.den,
        background_color: project.settings.background_color.to_hex(),
        default_scene_id,
        default_layer_id,
    })
}

/// Loads a `.clr` project, applies `request`, and saves to `out_path` (unless `dry_run` is true).
pub fn apply_ops_to_file(
    input_path: &Path,
    output_path: Option<&Path>,
    request: &BatchRequest,
    dry_run: bool,
) -> CliResult<BatchResult> {
    let (mut project, mut assets) = load_project(input_path)?;
    let result = apply_batch(&mut project, &mut assets, request, dry_run)?;
    if !dry_run {
        let dest = output_path.unwrap_or(input_path);
        save_project(dest, &project, &assets)?;
    }
    Ok(result)
}
