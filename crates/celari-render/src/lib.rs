//! Celari Render: 2D scene translation to Vello GPU/CPU rendering commands.

pub use celari_model;

pub mod cpu;
pub mod error;
pub mod gpu;
pub mod pixel_ops;
pub mod scene_build;

#[cfg(test)]
mod tests;

pub use cpu::CpuRenderer;
pub use error::RenderError;
pub use gpu::{DEFAULT_STAGING_RING_LEN, GpuRenderer};
pub use pixel_ops::{composite_over_opaque, unpremultiply_rgba8};
pub use scene_build::{
    BitmapLookup, StageRenderOptions, apply_color_effect, build_vello_cpu_context,
    build_vello_cpu_context_with_swatches, build_vello_scene, build_vello_scene_with_swatches,
    image_data_from_dynamic_image, image_data_from_rgba8, map_blend_mode,
    tint_color_for_onion_skin,
};
