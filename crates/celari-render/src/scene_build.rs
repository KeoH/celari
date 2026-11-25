//! Scene translation from `celari_model::EvaluatedScene` to Vello GPU (`vello::Scene`)
//! and Vello CPU (`vello_cpu::RenderContext`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use celari_model::elements::{ColorEffect, FillRule, GradientExtend, StrokeCap, StrokeJoin};
use celari_model::eval_types::{
    EvaluatedDrawable, EvaluatedLayer, EvaluatedScene, OnionSkinGhost, ResolvedFill,
    ResolvedGradientStop, ResolvedStroke,
};
use celari_model::ids::{BitmapAssetId, ColorSwatchId, LayerId};
use celari_model::project::{BlendMode, ColorRef, ColorRgba8, ColorSwatch};
use celari_model::timeline::LayerKind;
use kurbo::{Affine, BezPath, Cap, Join, Point, Rect, Shape, Stroke};
use peniko::{
    BlendMode as PenikoBlendMode, Blob, Brush, Color, ColorStop, ColorStops, Compose, Extend, Fill,
    Gradient, ImageAlphaType, ImageBrush, ImageData, ImageFormat, ImageSampler, Mix,
};

/// Lookup provider for decoded bitmap assets referenced by [`EvaluatedDrawable::Bitmap`].
pub trait BitmapLookup {
    /// Returns the decoded [`peniko::ImageData`] for `id`, if loaded.
    fn get_bitmap(&self, id: BitmapAssetId) -> Option<&ImageData>;
}

impl BitmapLookup for () {
    fn get_bitmap(&self, _id: BitmapAssetId) -> Option<&ImageData> {
        None
    }
}

impl BitmapLookup for HashMap<BitmapAssetId, ImageData> {
    fn get_bitmap(&self, id: BitmapAssetId) -> Option<&ImageData> {
        self.get(&id)
    }
}

impl BitmapLookup for BTreeMap<BitmapAssetId, ImageData> {
    fn get_bitmap(&self, id: BitmapAssetId) -> Option<&ImageData> {
        self.get(&id)
    }
}

impl<T: BitmapLookup + ?Sized> BitmapLookup for &T {
    fn get_bitmap(&self, id: BitmapAssetId) -> Option<&ImageData> {
        (*self).get_bitmap(id)
    }
}

/// Helper to wrap straight-alpha RGBA8 pixels into a [`peniko::ImageData`] for `BitmapLookup`.
pub fn image_data_from_rgba8(width: u32, height: u32, straight_rgba8: Vec<u8>) -> ImageData {
    ImageData {
        data: Blob::new(Arc::new(straight_rgba8)),
        format: ImageFormat::Rgba8,
        alpha_type: ImageAlphaType::Alpha,
        width,
        height,
    }
}

/// Helper to convert an [`image::DynamicImage`] into a [`peniko::ImageData`].
pub fn image_data_from_dynamic_image(img: &image::DynamicImage) -> ImageData {
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    image_data_from_rgba8(width, height, rgba.into_raw())
}

/// Options controlling stage framing, pasteboard, border, clipping, and guide visibility.
#[derive(Debug, Clone, PartialEq)]
pub struct StageRenderOptions {
    /// Target surface width in pixels. When `None`, uses `scene.width`.
    pub target_width: Option<u32>,
    /// Target surface height in pixels. When `None`, uses `scene.height`.
    pub target_height: Option<u32>,
    /// Whether to paint `scene.background_color` over the stage rectangle.
    /// Set to `false` for transparent PNG export.
    pub draw_stage_background: bool,
    /// Optional pasteboard fill color behind the stage (used in the editor viewport).
    pub pasteboard_color: Option<ColorRgba8>,
    /// Optional border `(color, stroke_width)` stroked around the stage rectangle.
    pub stage_border: Option<(ColorRgba8, f64)>,
    /// Whether to clip scene contents (and onion skins) to the stage rectangle.
    pub clip_to_stage: bool,
    /// Whether to draw `LayerKind::Guide` layers (`true` in editor preview, `false` in export).
    pub include_guides: bool,
}

impl Default for StageRenderOptions {
    fn default() -> Self {
        Self {
            target_width: None,
            target_height: None,
            draw_stage_background: true,
            pasteboard_color: None,
            stage_border: None,
            clip_to_stage: true,
            include_guides: false,
        }
    }
}

impl StageRenderOptions {
    /// Editor viewport preset: pasteboard background, subtle stage border, unclipped pasteboard
    /// overflow, and visible guide layers.
    pub fn editor_default() -> Self {
        Self {
            target_width: None,
            target_height: None,
            draw_stage_background: true,
            pasteboard_color: Some(ColorRgba8::new(0x13, 0x15, 0x1A, 255)),
            stage_border: Some((ColorRgba8::new(0x40, 0x46, 0x54, 255), 1.0)),
            clip_to_stage: false,
            include_guides: true,
        }
    }

    /// Export preset: stage-clipped, no pasteboard or border, guides excluded.
    pub fn export(transparent_background: bool) -> Self {
        Self {
            target_width: None,
            target_height: None,
            draw_stage_background: !transparent_background,
            pasteboard_color: None,
            stage_border: None,
            clip_to_stage: true,
            include_guides: false,
        }
    }

    /// Effective target dimensions `(width, height)` for the given scene.
    pub fn resolved_dimensions(&self, scene: &EvaluatedScene) -> (u32, u32) {
        (
            self.target_width.unwrap_or(scene.width),
            self.target_height.unwrap_or(scene.height),
        )
    }
}

/// Maps a Celari [`BlendMode`] to a [`peniko::BlendMode`].
pub fn map_blend_mode(mode: BlendMode) -> PenikoBlendMode {
    match mode {
        BlendMode::Normal => PenikoBlendMode::new(Mix::Normal, Compose::SrcOver),
        BlendMode::Multiply => PenikoBlendMode::new(Mix::Multiply, Compose::SrcOver),
        BlendMode::Screen => PenikoBlendMode::new(Mix::Screen, Compose::SrcOver),
        BlendMode::Add => PenikoBlendMode::new(Mix::Normal, Compose::Plus),
        BlendMode::Overlay => PenikoBlendMode::new(Mix::Overlay, Compose::SrcOver),
        BlendMode::Darken => PenikoBlendMode::new(Mix::Darken, Compose::SrcOver),
        BlendMode::Lighten => PenikoBlendMode::new(Mix::Lighten, Compose::SrcOver),
    }
}

/// Applies a [`ColorEffect`] (brightness, tint, alpha) to a straight-alpha [`ColorRgba8`].
pub fn apply_color_effect(
    color: ColorRgba8,
    effect: &ColorEffect,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
) -> ColorRgba8 {
    let mut r = f32::from(color.r) / 255.0;
    let mut g = f32::from(color.g) / 255.0;
    let mut b = f32::from(color.b) / 255.0;
    let mut a = f32::from(color.a) / 255.0;

    let brightness = effect.brightness.clamp(-1.0, 1.0);
    if brightness > 0.0 {
        r += (1.0 - r) * brightness;
        g += (1.0 - g) * brightness;
        b += (1.0 - b) * brightness;
    } else if brightness < 0.0 {
        let factor = 1.0 + brightness;
        r *= factor;
        g *= factor;
        b *= factor;
    }

    if let Some(tint_ref) = effect.tint_color {
        let amount = effect.tint_amount.clamp(0.0, 1.0);
        if amount > 0.0 {
            let tint = match tint_ref {
                ColorRef::Literal(c) => c,
                ColorRef::Swatch(id) => swatches
                    .and_then(|map| map.get(&id))
                    .map(|s| s.color)
                    .unwrap_or(ColorRgba8::BLACK),
            };
            let tr = f32::from(tint.r) / 255.0;
            let tg = f32::from(tint.g) / 255.0;
            let tb = f32::from(tint.b) / 255.0;
            r = r * (1.0 - amount) + tr * amount;
            g = g * (1.0 - amount) + tg * amount;
            b = b * (1.0 - amount) + tb * amount;
        }
    }

    a *= effect.alpha.clamp(0.0, 1.0);

    ColorRgba8::from_f32_array([r, g, b, a])
}

/// Tints a color toward an onion-skin ghost hue while preserving its alpha channel.
pub fn tint_color_for_onion_skin(color: ColorRgba8, tint: ColorRgba8) -> ColorRgba8 {
    // Use an 85% hue shift so even black ink lines clearly take on the prev/next ghost color.
    const ONION_TINT_STRENGTH: f32 = 0.85;
    let inv = 1.0 - ONION_TINT_STRENGTH;
    let mix_channel = |c: u8, t: u8| -> u8 {
        ((f32::from(c) * inv + f32::from(t) * ONION_TINT_STRENGTH).round()).clamp(0.0, 255.0) as u8
    };
    ColorRgba8::new(
        mix_channel(color.r, tint.r),
        mix_channel(color.g, tint.g),
        mix_channel(color.b, tint.b),
        color.a,
    )
}

#[inline]
fn to_peniko_color(c: ColorRgba8) -> Color {
    Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn map_fill_rule(rule: FillRule) -> Fill {
    match rule {
        FillRule::NonZero => Fill::NonZero,
        FillRule::EvenOdd => Fill::EvenOdd,
    }
}

fn map_extend(extend: GradientExtend) -> Extend {
    match extend {
        GradientExtend::Pad => Extend::Pad,
        GradientExtend::Repeat => Extend::Repeat,
        GradientExtend::Reflect => Extend::Reflect,
    }
}

fn map_stroke(stroke: &ResolvedStroke) -> Stroke {
    let cap = match stroke.cap {
        StrokeCap::Butt => Cap::Butt,
        StrokeCap::Round => Cap::Round,
        StrokeCap::Square => Cap::Square,
    };
    let join = match stroke.join {
        StrokeJoin::Miter => Join::Miter,
        StrokeJoin::Round => Join::Round,
        StrokeJoin::Bevel => Join::Bevel,
    };
    Stroke::new(stroke.width)
        .with_caps(cap)
        .with_join(join)
        .with_miter_limit(stroke.miter_limit)
}

fn build_gradient_stops(
    stops: &[ResolvedGradientStop],
    effect: &ColorEffect,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
    onion_tint: Option<ColorRgba8>,
) -> ColorStops {
    let mut out = ColorStops::new();
    for stop in stops {
        let mut c = apply_color_effect(stop.color, effect, swatches);
        if let Some(tint) = onion_tint {
            c = tint_color_for_onion_skin(c, tint);
        }
        out.push(ColorStop::from((stop.offset, to_peniko_color(c))));
    }
    out
}

fn build_fill_brush(
    fill: &ResolvedFill,
    effect: &ColorEffect,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
    onion_tint: Option<ColorRgba8>,
) -> Option<Brush> {
    match fill {
        ResolvedFill::Solid(color) => {
            let mut c = apply_color_effect(*color, effect, swatches);
            if let Some(tint) = onion_tint {
                c = tint_color_for_onion_skin(c, tint);
            }
            Some(Brush::Solid(to_peniko_color(c)))
        }
        ResolvedFill::LinearGradient {
            start,
            end,
            stops,
            extend,
        } => {
            if stops.is_empty() {
                return None;
            }
            let peniko_stops = build_gradient_stops(stops, effect, swatches, onion_tint);
            Some(Brush::Gradient(
                Gradient::new_linear(Point::new(start[0], start[1]), Point::new(end[0], end[1]))
                    .with_extend(map_extend(*extend))
                    .with_stops(peniko_stops),
            ))
        }
        ResolvedFill::RadialGradient {
            center,
            radius,
            focal_point,
            stops,
            extend,
        } => {
            if stops.is_empty() {
                return None;
            }
            let peniko_stops = build_gradient_stops(stops, effect, swatches, onion_tint);
            let grad = match focal_point {
                Some(fp) => Gradient::new_two_point_radial(
                    Point::new(fp[0], fp[1]),
                    0.0,
                    Point::new(center[0], center[1]),
                    *radius as f32,
                ),
                None => Gradient::new_radial(Point::new(center[0], center[1]), *radius as f32),
            };
            Some(Brush::Gradient(
                grad.with_extend(map_extend(*extend))
                    .with_stops(peniko_stops),
            ))
        }
    }
}

fn apply_bitmap_color_effect(
    image: &ImageData,
    effect: &ColorEffect,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
    onion_tint: Option<ColorRgba8>,
) -> Option<ImageData> {
    let needs_rgb_xform = effect.brightness.abs() > 1e-6
        || (effect.tint_color.is_some() && effect.tint_amount > 0.0)
        || onion_tint.is_some();

    if !needs_rgb_xform {
        return None;
    }

    let mut pixels = image.data.data().to_vec();
    let rgb_effect = ColorEffect {
        alpha: 1.0, // Alpha is passed via ImageSampler::with_alpha to avoid double-multiplying.
        ..*effect
    };

    for px in pixels.chunks_exact_mut(4) {
        let base = if image.alpha_type == ImageAlphaType::AlphaPremultiplied && px[3] > 0 && px[3] < 255 {
            let a = u32::from(px[3]);
            let half = a / 2;
            ColorRgba8::new(
                ((u32::from(px[0]) * 255 + half) / a).min(255) as u8,
                ((u32::from(px[1]) * 255 + half) / a).min(255) as u8,
                ((u32::from(px[2]) * 255 + half) / a).min(255) as u8,
                px[3],
            )
        } else {
            ColorRgba8::new(px[0], px[1], px[2], px[3])
        };

        let mut adjusted = apply_color_effect(base, &rgb_effect, swatches);
        if let Some(tint) = onion_tint {
            adjusted = tint_color_for_onion_skin(adjusted, tint);
        }
        px[0] = adjusted.r;
        px[1] = adjusted.g;
        px[2] = adjusted.b;
        px[3] = adjusted.a;
    }

    Some(image_data_from_rgba8(image.width, image.height, pixels))
}

/// Internal unified rendering sink implemented for both `vello::Scene` and `vello_cpu::RenderContext`
/// so all scene traversal, layer isolation, color effects, and onion skinning share one code path.
trait RenderTargetBackend {
    fn push_layer(
        &mut self,
        clip: Option<&BezPath>,
        blend: PenikoBlendMode,
        alpha: f32,
        viewport: Rect,
    );
    fn pop_layer(&mut self);
    fn fill_path(
        &mut self,
        path: &BezPath,
        fill_rule: Fill,
        transform: Affine,
        brush: &Brush,
        blend: PenikoBlendMode,
        viewport: Rect,
    );
    fn stroke_path(
        &mut self,
        path: &BezPath,
        stroke: &Stroke,
        transform: Affine,
        brush: &Brush,
        blend: PenikoBlendMode,
        viewport: Rect,
    );
    fn draw_image(
        &mut self,
        image: &ImageData,
        alpha: f32,
        transform: Affine,
        blend: PenikoBlendMode,
        viewport: Rect,
    );
}

impl RenderTargetBackend for vello::Scene {
    fn push_layer(
        &mut self,
        clip: Option<&BezPath>,
        blend: PenikoBlendMode,
        alpha: f32,
        viewport: Rect,
    ) {
        match clip {
            Some(path) => self.push_layer(Fill::NonZero, blend, alpha, Affine::IDENTITY, path),
            None => self.push_layer(Fill::NonZero, blend, alpha, Affine::IDENTITY, &viewport),
        }
    }

    fn pop_layer(&mut self) {
        vello::Scene::pop_layer(self);
    }

    fn fill_path(
        &mut self,
        path: &BezPath,
        fill_rule: Fill,
        transform: Affine,
        brush: &Brush,
        blend: PenikoBlendMode,
        viewport: Rect,
    ) {
        let isolated = blend != PenikoBlendMode::default();
        if isolated {
            self.push_layer(Fill::NonZero, blend, 1.0, Affine::IDENTITY, &viewport);
        }
        self.fill(fill_rule, transform, brush, None, path);
        if isolated {
            vello::Scene::pop_layer(self);
        }
    }

    fn stroke_path(
        &mut self,
        path: &BezPath,
        stroke: &Stroke,
        transform: Affine,
        brush: &Brush,
        blend: PenikoBlendMode,
        viewport: Rect,
    ) {
        let isolated = blend != PenikoBlendMode::default();
        if isolated {
            self.push_layer(Fill::NonZero, blend, 1.0, Affine::IDENTITY, &viewport);
        }
        self.stroke(stroke, transform, brush, None, path);
        if isolated {
            vello::Scene::pop_layer(self);
        }
    }

    fn draw_image(
        &mut self,
        image: &ImageData,
        alpha: f32,
        transform: Affine,
        blend: PenikoBlendMode,
        viewport: Rect,
    ) {
        let isolated = blend != PenikoBlendMode::default();
        if isolated {
            self.push_layer(Fill::NonZero, blend, 1.0, Affine::IDENTITY, &viewport);
        }
        let brush = ImageBrush {
            image,
            sampler: ImageSampler::default().with_alpha(alpha.clamp(0.0, 1.0)),
        };
        vello::Scene::draw_image(self, brush, transform);
        if isolated {
            vello::Scene::pop_layer(self);
        }
    }
}

impl RenderTargetBackend for vello_cpu::RenderContext {
    fn push_layer(
        &mut self,
        clip: Option<&BezPath>,
        blend: PenikoBlendMode,
        alpha: f32,
        _viewport: Rect,
    ) {
        // Ensure leftover path transforms / fill rules do not distort the layer clip path.
        self.set_transform(Affine::IDENTITY);
        self.set_fill_rule(Fill::NonZero);
        self.push_layer(clip, Some(blend), Some(alpha.clamp(0.0, 1.0)), None, None);
    }

    fn pop_layer(&mut self) {
        vello_cpu::RenderContext::pop_layer(self);
    }

    fn fill_path(
        &mut self,
        path: &BezPath,
        fill_rule: Fill,
        transform: Affine,
        brush: &Brush,
        blend: PenikoBlendMode,
        _viewport: Rect,
    ) {
        self.set_transform(transform);
        self.set_fill_rule(fill_rule);
        self.set_blend_mode(blend);
        match brush {
            Brush::Solid(c) => self.set_paint(*c),
            Brush::Gradient(g) => self.set_paint(g.clone()),
            Brush::Image(img) => {
                if img.image.width > u32::from(u16::MAX) || img.image.height > u32::from(u16::MAX) {
                    tracing::warn!(
                        width = img.image.width,
                        height = img.image.height,
                        "skipping image exceeding vello_cpu u16 dimension limit"
                    );
                    self.set_blend_mode(PenikoBlendMode::default());
                    return;
                }
                self.set_paint(vello_cpu::Image {
                    image: vello_cpu::ImageSource::from_peniko_image_data(&img.image),
                    sampler: img.sampler,
                });
            }
        }
        vello_cpu::RenderContext::fill_path(self, path);
        self.set_blend_mode(PenikoBlendMode::default());
    }

    fn stroke_path(
        &mut self,
        path: &BezPath,
        stroke: &Stroke,
        transform: Affine,
        brush: &Brush,
        blend: PenikoBlendMode,
        _viewport: Rect,
    ) {
        self.set_transform(transform);
        self.set_stroke(stroke.clone());
        self.set_blend_mode(blend);
        match brush {
            Brush::Solid(c) => self.set_paint(*c),
            Brush::Gradient(g) => self.set_paint(g.clone()),
            Brush::Image(_) => {
                self.set_blend_mode(PenikoBlendMode::default());
                return;
            }
        }
        vello_cpu::RenderContext::stroke_path(self, path);
        self.set_blend_mode(PenikoBlendMode::default());
    }

    fn draw_image(
        &mut self,
        image: &ImageData,
        alpha: f32,
        transform: Affine,
        blend: PenikoBlendMode,
        _viewport: Rect,
    ) {
        if image.width > u32::from(u16::MAX) || image.height > u32::from(u16::MAX) {
            tracing::warn!(
                width = image.width,
                height = image.height,
                "skipping bitmap exceeding vello_cpu u16 dimension limit"
            );
            return;
        }
        self.set_transform(transform);
        self.set_fill_rule(Fill::NonZero);
        self.set_blend_mode(blend);
        self.set_paint(vello_cpu::Image {
            image: vello_cpu::ImageSource::from_peniko_image_data(image),
            sampler: ImageSampler::default().with_alpha(alpha.clamp(0.0, 1.0)),
        });
        let rect = Rect::new(0.0, 0.0, f64::from(image.width), f64::from(image.height));
        self.fill_rect(&rect);
        self.set_blend_mode(PenikoBlendMode::default());
    }
}

fn collect_mask_clip_path(
    mask_layer: &EvaluatedLayer,
    camera: Affine,
    bitmaps: Option<&dyn BitmapLookup>,
) -> BezPath {
    let mut combined = BezPath::new();
    for drawable in &mask_layer.drawables {
        match drawable {
            EvaluatedDrawable::Vector {
                path, transform, ..
            } => {
                let mut transformed = path.clone();
                transformed.apply_affine(camera * *transform);
                combined.extend(transformed.elements().iter().copied());
            }
            EvaluatedDrawable::Bitmap {
                asset_id,
                transform,
                ..
            } => {
                if let Some(img) = bitmaps.and_then(|lookup| lookup.get_bitmap(*asset_id)) {
                    let rect_path = Rect::new(0.0, 0.0, f64::from(img.width), f64::from(img.height))
                        .to_path(0.1);
                    let mut transformed = rect_path;
                    transformed.apply_affine(camera * *transform);
                    combined.extend(transformed.elements().iter().copied());
                }
            }
        }
    }
    combined
}

fn draw_drawable<T: RenderTargetBackend>(
    target: &mut T,
    drawable: &EvaluatedDrawable,
    camera: Affine,
    outline_color: Option<ColorRgba8>,
    onion_tint: Option<ColorRgba8>,
    bitmaps: Option<&dyn BitmapLookup>,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
    viewport: Rect,
) {
    match drawable {
        EvaluatedDrawable::Vector {
            path,
            transform,
            fill,
            fill_rule,
            stroke,
            color_effect,
            blend_mode,
            ..
        } => {
            let world_transform = camera * *transform;
            let peniko_blend = map_blend_mode(*blend_mode);

            if let Some(outline) = outline_color {
                let mut color = apply_color_effect(outline, color_effect, swatches);
                if let Some(tint) = onion_tint {
                    color = tint_color_for_onion_skin(color, tint);
                }
                let brush = Brush::Solid(to_peniko_color(color));
                let outline_stroke = Stroke::new(1.5)
                    .with_caps(Cap::Round)
                    .with_join(Join::Round);
                target.stroke_path(
                    path,
                    &outline_stroke,
                    world_transform,
                    &brush,
                    peniko_blend,
                    viewport,
                );
                return;
            }

            if let Some(resolved_fill) = fill
                && let Some(brush) =
                    build_fill_brush(resolved_fill, color_effect, swatches, onion_tint)
            {
                target.fill_path(
                    path,
                    map_fill_rule(*fill_rule),
                    world_transform,
                    &brush,
                    peniko_blend,
                    viewport,
                );
            }

            if let Some(resolved_stroke) = stroke
                && resolved_stroke.width > 0.0
            {
                let mut color = apply_color_effect(resolved_stroke.color, color_effect, swatches);
                if let Some(tint) = onion_tint {
                    color = tint_color_for_onion_skin(color, tint);
                }
                let brush = Brush::Solid(to_peniko_color(color));
                target.stroke_path(
                    path,
                    &map_stroke(resolved_stroke),
                    world_transform,
                    &brush,
                    peniko_blend,
                    viewport,
                );
            }
        }
        EvaluatedDrawable::Bitmap {
            asset_id,
            transform,
            color_effect,
            blend_mode,
            ..
        } => {
            let Some(img) = bitmaps.and_then(|lookup| lookup.get_bitmap(*asset_id)) else {
                return;
            };
            let world_transform = camera * *transform;
            let peniko_blend = map_blend_mode(*blend_mode);

            if let Some(outline) = outline_color {
                let mut color = apply_color_effect(outline, color_effect, swatches);
                if let Some(tint) = onion_tint {
                    color = tint_color_for_onion_skin(color, tint);
                }
                let brush = Brush::Solid(to_peniko_color(color));
                let rect_path =
                    Rect::new(0.0, 0.0, f64::from(img.width), f64::from(img.height)).to_path(0.1);
                target.stroke_path(
                    &rect_path,
                    &Stroke::new(1.5),
                    world_transform,
                    &brush,
                    peniko_blend,
                    viewport,
                );
                return;
            }

            let alpha = color_effect.alpha.clamp(0.0, 1.0);
            if alpha <= 0.0 {
                return;
            }
            let adjusted = apply_bitmap_color_effect(img, color_effect, swatches, onion_tint);
            let img_ref = adjusted.as_ref().unwrap_or(img);
            target.draw_image(img_ref, alpha, world_transform, peniko_blend, viewport);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_layers<T: RenderTargetBackend>(
    target: &mut T,
    layers: &[EvaluatedLayer],
    camera: Affine,
    onion_tint: Option<ColorRgba8>,
    bitmaps: Option<&dyn BitmapLookup>,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
    include_guides: bool,
    viewport: Rect,
) {
    let layer_map: HashMap<LayerId, &EvaluatedLayer> =
        layers.iter().map(|layer| (layer.layer_id, layer)).collect();

    for layer in layers {
        if !layer.visible {
            continue;
        }
        match layer.kind {
            LayerKind::Audio | LayerKind::Folder | LayerKind::Mask => continue,
            LayerKind::Guide if !include_guides => continue,
            _ => {}
        }

        let opacity = layer.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 || layer.drawables.is_empty() {
            continue;
        }

        let mask_clip = if let LayerKind::Masked { mask_id } = layer.kind {
            layer_map
                .get(&mask_id)
                .filter(|m| m.visible)
                .map(|m| collect_mask_clip_path(m, camera, bitmaps))
        } else {
            None
        };

        let peniko_blend = map_blend_mode(layer.blend_mode);
        let needs_layer = mask_clip.is_some()
            || peniko_blend != PenikoBlendMode::default()
            || (opacity - 1.0).abs() > 1e-6;

        if needs_layer {
            target.push_layer(mask_clip.as_ref(), peniko_blend, opacity, viewport);
        }

        let outline_color = layer.outline_mode.then_some(layer.outline_color);
        for drawable in &layer.drawables {
            draw_drawable(
                target,
                drawable,
                camera,
                outline_color,
                onion_tint,
                bitmaps,
                swatches,
                viewport,
            );
        }

        if needs_layer {
            target.pop_layer();
        }
    }
}

fn render_into_backend<T: RenderTargetBackend>(
    target: &mut T,
    scene: &EvaluatedScene,
    onion_skins: Option<&[OnionSkinGhost]>,
    bitmaps: Option<&dyn BitmapLookup>,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
    options: &StageRenderOptions,
) {
    let (target_w, target_h) = options.resolved_dimensions(scene);
    let viewport = Rect::new(0.0, 0.0, f64::from(target_w), f64::from(target_h));
    let stage_rect = Rect::new(0.0, 0.0, f64::from(scene.width), f64::from(scene.height));

    if let Some(pb) = options.pasteboard_color {
        let pb_brush = Brush::Solid(to_peniko_color(pb));
        target.fill_path(
            &viewport.to_path(0.1),
            Fill::NonZero,
            Affine::IDENTITY,
            &pb_brush,
            PenikoBlendMode::default(),
            viewport,
        );
    }

    if options.draw_stage_background {
        let bg_brush = Brush::Solid(to_peniko_color(scene.background_color));
        target.fill_path(
            &stage_rect.to_path(0.1),
            Fill::NonZero,
            scene.camera_transform,
            &bg_brush,
            PenikoBlendMode::default(),
            viewport,
        );
    }

    let stage_clip_path = if options.clip_to_stage {
        let mut path = stage_rect.to_path(0.1);
        path.apply_affine(scene.camera_transform);
        Some(path)
    } else {
        None
    };

    if let Some(ref clip_path) = stage_clip_path {
        target.push_layer(
            Some(clip_path),
            PenikoBlendMode::default(),
            1.0,
            viewport,
        );
    }

    if let Some(ghosts) = onion_skins {
        for ghost in ghosts {
            let ghost_opacity = ghost.opacity.clamp(0.0, 1.0);
            if ghost_opacity <= 0.0 || ghost.layers.is_empty() {
                continue;
            }
            target.push_layer(None, PenikoBlendMode::default(), ghost_opacity, viewport);
            draw_layers(
                target,
                &ghost.layers,
                scene.camera_transform,
                Some(ghost.tint),
                bitmaps,
                swatches,
                false,
                viewport,
            );
            target.pop_layer();
        }
    }

    draw_layers(
        target,
        &scene.layers,
        scene.camera_transform,
        None,
        bitmaps,
        swatches,
        options.include_guides,
        viewport,
    );

    if stage_clip_path.is_some() {
        target.pop_layer();
    }

    if let Some((border_color, border_width)) = options.stage_border
        && border_width > 0.0
    {
        let border_brush = Brush::Solid(to_peniko_color(border_color));
        let border_stroke = Stroke::new(border_width);
        target.stroke_path(
            &stage_rect.to_path(0.1),
            &border_stroke,
            scene.camera_transform,
            &border_brush,
            PenikoBlendMode::default(),
            viewport,
        );
    }
}

/// Resets `vello_scene` and populates it with rendering commands for `scene`.
pub fn build_vello_scene(
    vello_scene: &mut vello::Scene,
    scene: &EvaluatedScene,
    onion_skins: Option<&[OnionSkinGhost]>,
    bitmaps: Option<&dyn BitmapLookup>,
    options: &StageRenderOptions,
) {
    build_vello_scene_with_swatches(vello_scene, scene, onion_skins, bitmaps, None, options);
}

/// Resets `vello_scene` and populates it with rendering commands for `scene`, resolving any
/// `ColorRef::Swatch` inside `ColorEffect` against `swatches`.
pub fn build_vello_scene_with_swatches(
    vello_scene: &mut vello::Scene,
    scene: &EvaluatedScene,
    onion_skins: Option<&[OnionSkinGhost]>,
    bitmaps: Option<&dyn BitmapLookup>,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
    options: &StageRenderOptions,
) {
    vello_scene.reset();
    render_into_backend(vello_scene, scene, onion_skins, bitmaps, swatches, options);
}

/// Resets `cpu_ctx` and populates it with rendering commands for `scene`.
pub fn build_vello_cpu_context(
    cpu_ctx: &mut vello_cpu::RenderContext,
    scene: &EvaluatedScene,
    onion_skins: Option<&[OnionSkinGhost]>,
    bitmaps: Option<&dyn BitmapLookup>,
    options: &StageRenderOptions,
) {
    build_vello_cpu_context_with_swatches(cpu_ctx, scene, onion_skins, bitmaps, None, options);
}

/// Resets `cpu_ctx` and populates it with rendering commands for `scene`, resolving any
/// `ColorRef::Swatch` inside `ColorEffect` against `swatches`.
pub fn build_vello_cpu_context_with_swatches(
    cpu_ctx: &mut vello_cpu::RenderContext,
    scene: &EvaluatedScene,
    onion_skins: Option<&[OnionSkinGhost]>,
    bitmaps: Option<&dyn BitmapLookup>,
    swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
    options: &StageRenderOptions,
) {
    cpu_ctx.reset();
    render_into_backend(cpu_ctx, scene, onion_skins, bitmaps, swatches, options);
}
