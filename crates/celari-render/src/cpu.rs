//! Deterministic CPU renderer wrapping `vello_cpu::RenderContext`.

use std::collections::HashMap;

use celari_model::eval_types::{EvaluatedScene, OnionSkinGhost};
use celari_model::ids::ColorSwatchId;
use celari_model::project::{ColorRgba8, ColorSwatch};
use vello_cpu::color::AlphaColor;
use vello_cpu::{PixelFormat, Pixmap, RasterizerSettings, RenderContext, RenderMode, Resources, TargetInit};

use crate::error::RenderError;
use crate::pixel_ops;
use crate::scene_build::{BitmapLookup, StageRenderOptions, build_vello_cpu_context_with_swatches};

/// Deterministic CPU-only renderer backed by `vello_cpu::RenderContext`.
///
/// Works in headless environments without a GPU and serves both as the fallback viewport renderer
/// and the deterministic golden-test / export rasterizer.
pub struct CpuRenderer {
    width: u16,
    height: u16,
    ctx: RenderContext,
    resources: Resources,
    pixmap: Pixmap,
    render_mode: RenderMode,
}

impl CpuRenderer {
    /// Creates a new CPU renderer sized to `width` x `height` pixels.
    pub fn new(width: u32, height: u32) -> Result<Self, RenderError> {
        let (w, h) = validate_cpu_dimensions(width, height)?;
        Ok(Self {
            width: w,
            height: h,
            ctx: RenderContext::new(w, h),
            resources: Resources::new(),
            pixmap: Pixmap::new(w, h),
            render_mode: RenderMode::OptimizeSpeed,
        })
    }

    /// Returns the current render target width in pixels.
    pub fn width(&self) -> u32 {
        u32::from(self.width)
    }

    /// Returns the current render target height in pixels.
    pub fn height(&self) -> u32 {
        u32::from(self.height)
    }

    /// Selects `RenderMode::OptimizeSpeed` (default u8 pipeline) or `RenderMode::OptimizeQuality`.
    pub fn set_render_mode(&mut self, mode: RenderMode) {
        self.render_mode = mode;
    }

    /// Resizes the internal CPU render context and pixmap if dimensions changed.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        let (w, h) = validate_cpu_dimensions(width, height)?;
        if self.width != w || self.height != h {
            self.width = w;
            self.height = h;
            self.ctx.reset_and_resize(w, h);
            self.pixmap.resize(w, h);
        }
        Ok(())
    }

    /// Renders `scene` into premultiplied RGBA8 bytes (`width * height * 4`).
    pub fn render_to_premul_rgba8(
        &mut self,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        options: &StageRenderOptions,
    ) -> Result<Vec<u8>, RenderError> {
        self.render_to_premul_rgba8_with_swatches(scene, onion_skins, bitmaps, None, options)
    }

    /// Renders `scene` with explicit swatch resolution into premultiplied RGBA8 bytes.
    pub fn render_to_premul_rgba8_with_swatches(
        &mut self,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
        options: &StageRenderOptions,
    ) -> Result<Vec<u8>, RenderError> {
        let (w, h) = options.resolved_dimensions(scene);
        self.resize(w, h)?;

        build_vello_cpu_context_with_swatches(
            &mut self.ctx,
            scene,
            onion_skins,
            bitmaps,
            swatches,
            options,
        );
        self.ctx.flush();

        let settings = RasterizerSettings {
            render_mode: self.render_mode,
            target_init: TargetInit::Clear(AlphaColor::TRANSPARENT),
            pixel_format: PixelFormat::Rgba8,
            offset: (0, 0),
        };
        self.ctx
            .render_with(&mut self.pixmap, &mut self.resources, settings);

        Ok(self.pixmap.data_as_u8_slice().to_vec())
    }

    /// Renders `scene` and converts the result to straight-alpha RGBA8 (suitable for transparent PNG).
    pub fn render_to_straight_rgba8(
        &mut self,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        options: &StageRenderOptions,
    ) -> Result<Vec<u8>, RenderError> {
        let mut buf = self.render_to_premul_rgba8(scene, onion_skins, bitmaps, options)?;
        pixel_ops::unpremultiply_rgba8(&mut buf);
        Ok(buf)
    }

    /// Renders `scene` and composites premultiplied output onto an opaque `bg` color
    /// (suitable for MP4/WebM export).
    pub fn render_to_opaque_rgba8(
        &mut self,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        options: &StageRenderOptions,
        bg: ColorRgba8,
    ) -> Result<Vec<u8>, RenderError> {
        let mut buf = self.render_to_premul_rgba8(scene, onion_skins, bitmaps, options)?;
        pixel_ops::composite_over_opaque(&mut buf, bg);
        Ok(buf)
    }
}

fn validate_cpu_dimensions(width: u32, height: u32) -> Result<(u16, u16), RenderError> {
    if width == 0 || height == 0 {
        return Err(RenderError::InvalidDimensions { width, height });
    }
    let w = u16::try_from(width)
        .map_err(|_| RenderError::CpuDimensionsTooLarge { width, height })?;
    let h = u16::try_from(height)
        .map_err(|_| RenderError::CpuDimensionsTooLarge { width, height })?;
    Ok((w, h))
}
