use std::collections::HashMap;
use std::time::Instant;

use celari_model::elements::{ColorEffect, FillRule, GradientExtend, StrokeCap, StrokeJoin};
use celari_model::eval_types::{
    EvaluatedDrawable, EvaluatedLayer, EvaluatedScene, OnionSkinGhost, ResolvedFill,
    ResolvedGradientStop, ResolvedStroke,
};
use celari_model::ids::{BitmapAssetId, ColorSwatchId, LayerId, SceneId};
use celari_model::project::{BlendMode, ColorRef, ColorRgba8, ColorSwatch};
use celari_model::timeline::LayerKind;
use kurbo::{Affine, BezPath, Rect, Shape};
use peniko::{Compose, ImageData, Mix};

use crate::{
    CpuRenderer, GpuRenderer, StageRenderOptions, apply_color_effect, composite_over_opaque,
    image_data_from_rgba8, map_blend_mode, unpremultiply_rgba8,
};

fn pixel_at(buf: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let idx = ((y * width + x) * 4) as usize;
    [buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]]
}

fn empty_scene(width: u32, height: u32, bg: ColorRgba8) -> EvaluatedScene {
    EvaluatedScene {
        scene_id: SceneId::new(),
        frame: 0,
        width,
        height,
        background_color: bg,
        camera_transform: Affine::IDENTITY,
        layers: Vec::new(),
    }
}

fn rect_drawable(
    rect: Rect,
    fill: Option<ResolvedFill>,
    stroke: Option<ResolvedStroke>,
    blend_mode: BlendMode,
) -> EvaluatedDrawable {
    EvaluatedDrawable::Vector {
        element_id: None,
        path: rect.to_path(0.1),
        transform: Affine::IDENTITY,
        fill,
        fill_rule: FillRule::NonZero,
        stroke,
        color_effect: ColorEffect::default(),
        blend_mode,
    }
}

#[test]
fn unpremultiply_rgba8_exact_pixel_math() {
    let mut buf = vec![
        0, 0, 0, 0, // fully transparent -> [0, 0, 0, 0]
        99, 88, 77, 0, // dirty transparent -> zeroed
        200, 100, 50, 255, // fully opaque -> unchanged
        128, 64, 0, 128, // ~50% alpha premul: (255, 128, 0)
    ];

    unpremultiply_rgba8(&mut buf);

    assert_eq!(&buf[0..4], &[0, 0, 0, 0]);
    assert_eq!(&buf[4..8], &[0, 0, 0, 0]);
    assert_eq!(&buf[8..12], &[200, 100, 50, 255]);
    // (128 * 255 + 64) / 128 = 255, (64 * 255 + 64) / 128 = 128, (0 * 255 + 64) / 128 = 0
    assert_eq!(&buf[12..16], &[255, 128, 0, 128]);
}

#[test]
fn composite_over_opaque_exact_pixel_math() {
    let mut buf = vec![
        0, 0, 0, 0, // transparent -> exact bg
        10, 20, 30, 255, // opaque -> unchanged
        128, 0, 0, 128, // 50% red premul over blue bg
    ];

    composite_over_opaque(&mut buf, ColorRgba8::new(0, 0, 255, 255));

    assert_eq!(&buf[0..4], &[0, 0, 255, 255]);
    assert_eq!(&buf[4..8], &[10, 20, 30, 255]);
    // inv_a = 127; out_b = (255 * 127 + 127) / 255 = 127
    assert_eq!(&buf[8..12], &[128, 0, 127, 255]);
}

#[test]
fn blend_mode_mapping_covers_all_variants() {
    assert_eq!(
        map_blend_mode(BlendMode::Normal),
        peniko::BlendMode::new(Mix::Normal, Compose::SrcOver)
    );
    assert_eq!(
        map_blend_mode(BlendMode::Multiply),
        peniko::BlendMode::new(Mix::Multiply, Compose::SrcOver)
    );
    assert_eq!(
        map_blend_mode(BlendMode::Screen),
        peniko::BlendMode::new(Mix::Screen, Compose::SrcOver)
    );
    assert_eq!(
        map_blend_mode(BlendMode::Add),
        peniko::BlendMode::new(Mix::Normal, Compose::Plus)
    );
    assert_eq!(
        map_blend_mode(BlendMode::Overlay),
        peniko::BlendMode::new(Mix::Overlay, Compose::SrcOver)
    );
    assert_eq!(
        map_blend_mode(BlendMode::Darken),
        peniko::BlendMode::new(Mix::Darken, Compose::SrcOver)
    );
    assert_eq!(
        map_blend_mode(BlendMode::Lighten),
        peniko::BlendMode::new(Mix::Lighten, Compose::SrcOver)
    );
}

#[test]
fn color_effect_brightness_tint_and_alpha() {
    let base = ColorRgba8::new(100, 100, 100, 200);

    let brightened = apply_color_effect(
        base,
        &ColorEffect {
            alpha: 0.5,
            brightness: 1.0,
            tint_color: None,
            tint_amount: 0.0,
        },
        None,
    );
    assert_eq!(brightened, ColorRgba8::new(255, 255, 255, 100));

    let darkened = apply_color_effect(
        base,
        &ColorEffect {
            alpha: 1.0,
            brightness: -1.0,
            tint_color: None,
            tint_amount: 0.0,
        },
        None,
    );
    assert_eq!(darkened, ColorRgba8::new(0, 0, 0, 200));

    let swatch_id = ColorSwatchId::new();
    let mut swatches = HashMap::new();
    swatches.insert(
        swatch_id,
        ColorSwatch {
            id: swatch_id,
            name: "Red".to_string(),
            color: ColorRgba8::new(255, 0, 0, 255),
            source_link: None,
        },
    );
    let tinted = apply_color_effect(
        ColorRgba8::new(0, 0, 255, 255),
        &ColorEffect {
            alpha: 1.0,
            brightness: 0.0,
            tint_color: Some(ColorRef::Swatch(swatch_id)),
            tint_amount: 1.0,
        },
        Some(&swatches),
    );
    assert_eq!(tinted, ColorRgba8::new(255, 0, 0, 255));
}

#[test]
fn cpu_renders_solid_fill_and_straight_alpha() {
    let mut scene = empty_scene(32, 32, ColorRgba8::WHITE);
    scene.layers.push(EvaluatedLayer {
        layer_id: LayerId::new(),
        name: "Layer 1".to_string(),
        kind: LayerKind::Normal,
        visible: true,
        outline_mode: false,
        outline_color: ColorRgba8::BLACK,
        blend_mode: BlendMode::Normal,
        opacity: 1.0,
        drawables: vec![rect_drawable(
            Rect::new(8.0, 8.0, 24.0, 24.0),
            Some(ResolvedFill::Solid(ColorRgba8::new(200, 100, 50, 128))),
            None,
            BlendMode::Normal,
        )],
    });

    let mut cpu = CpuRenderer::new(32, 32).unwrap();
    let straight = cpu
        .render_to_straight_rgba8(&scene, None, None, &StageRenderOptions::export(true))
        .unwrap();

    // Outside the rectangle should be transparent.
    assert_eq!(pixel_at(&straight, 32, 2, 2), [0, 0, 0, 0]);
    // Inside the rectangle should have straight RGB (zero dark halo).
    let inside = pixel_at(&straight, 32, 16, 16);
    assert!((inside[0] as i16 - 200).abs() <= 2, "got {inside:?}");
    assert!((inside[1] as i16 - 100).abs() <= 2, "got {inside:?}");
    assert!((inside[2] as i16 - 50).abs() <= 2, "got {inside:?}");
    assert!((inside[3] as i16 - 128).abs() <= 1, "got {inside:?}");
}

#[test]
fn cpu_renders_blend_modes() {
    let mut scene = empty_scene(16, 16, ColorRgba8::BLACK);
    let base_layer = EvaluatedLayer {
        layer_id: LayerId::new(),
        name: "Base".to_string(),
        kind: LayerKind::Normal,
        visible: true,
        outline_mode: false,
        outline_color: ColorRgba8::BLACK,
        blend_mode: BlendMode::Normal,
        opacity: 1.0,
        drawables: vec![rect_drawable(
            Rect::new(0.0, 0.0, 16.0, 16.0),
            Some(ResolvedFill::Solid(ColorRgba8::new(200, 100, 50, 255))),
            None,
            BlendMode::Normal,
        )],
    };
    let top_layer_add = EvaluatedLayer {
        layer_id: LayerId::new(),
        name: "Add".to_string(),
        kind: LayerKind::Normal,
        visible: true,
        outline_mode: false,
        outline_color: ColorRgba8::BLACK,
        blend_mode: BlendMode::Add,
        opacity: 1.0,
        drawables: vec![rect_drawable(
            Rect::new(0.0, 0.0, 16.0, 16.0),
            Some(ResolvedFill::Solid(ColorRgba8::new(0, 100, 150, 255))),
            None,
            BlendMode::Normal,
        )],
    };
    scene.layers = vec![base_layer.clone(), top_layer_add];

    let mut cpu = CpuRenderer::new(16, 16).unwrap();
    let out_add = cpu
        .render_to_premul_rgba8(&scene, None, None, &StageRenderOptions::export(false))
        .unwrap();
    let px_add = pixel_at(&out_add, 16, 8, 8);
    assert!((px_add[0] as i16 - 200).abs() <= 2, "add: {px_add:?}");
    assert!((px_add[1] as i16 - 200).abs() <= 2, "add: {px_add:?}");
    assert!((px_add[2] as i16 - 200).abs() <= 2, "add: {px_add:?}");

    // Now test Multiply: green (0, 255, 0) over (200, 100, 50) -> (0, 100, 0).
    let top_layer_mul = EvaluatedLayer {
        layer_id: LayerId::new(),
        name: "Multiply".to_string(),
        kind: LayerKind::Normal,
        visible: true,
        outline_mode: false,
        outline_color: ColorRgba8::BLACK,
        blend_mode: BlendMode::Multiply,
        opacity: 1.0,
        drawables: vec![rect_drawable(
            Rect::new(0.0, 0.0, 16.0, 16.0),
            Some(ResolvedFill::Solid(ColorRgba8::new(0, 255, 0, 255))),
            None,
            BlendMode::Normal,
        )],
    };
    scene.layers = vec![base_layer, top_layer_mul];
    let out_mul = cpu
        .render_to_premul_rgba8(&scene, None, None, &StageRenderOptions::export(false))
        .unwrap();
    let px_mul = pixel_at(&out_mul, 16, 8, 8);
    assert!(px_mul[0] <= 2, "mul: {px_mul:?}");
    assert!((px_mul[1] as i16 - 100).abs() <= 2, "mul: {px_mul:?}");
    assert!(px_mul[2] <= 2, "mul: {px_mul:?}");
}

#[test]
fn cpu_renders_outline_mode() {
    let mut scene = empty_scene(32, 32, ColorRgba8::WHITE);
    scene.layers.push(EvaluatedLayer {
        layer_id: LayerId::new(),
        name: "Outlined".to_string(),
        kind: LayerKind::Normal,
        visible: true,
        outline_mode: true,
        outline_color: ColorRgba8::new(255, 0, 0, 255),
        blend_mode: BlendMode::Normal,
        opacity: 1.0,
        drawables: vec![rect_drawable(
            Rect::new(6.0, 6.0, 26.0, 26.0),
            Some(ResolvedFill::Solid(ColorRgba8::new(0, 255, 0, 255))),
            None,
            BlendMode::Normal,
        )],
    });

    let mut cpu = CpuRenderer::new(32, 32).unwrap();
    let out = cpu
        .render_to_premul_rgba8(&scene, None, None, &StageRenderOptions::export(false))
        .unwrap();

    // Interior must stay white (not filled green).
    assert_eq!(pixel_at(&out, 32, 16, 16), [255, 255, 255, 255]);
    // Edge at x=6, y=16 must show red outline.
    let edge = pixel_at(&out, 32, 6, 16);
    assert!(edge[0] > 200 && edge[1] < 100 && edge[2] < 100, "edge={edge:?}");
}

#[test]
fn cpu_renders_onion_skin_ghosts_behind_active_frame() {
    let mut scene = empty_scene(32, 32, ColorRgba8::WHITE);
    scene.layers.push(EvaluatedLayer {
        layer_id: LayerId::new(),
        name: "Active".to_string(),
        kind: LayerKind::Normal,
        visible: true,
        outline_mode: false,
        outline_color: ColorRgba8::BLACK,
        blend_mode: BlendMode::Normal,
        opacity: 1.0,
        drawables: vec![rect_drawable(
            Rect::new(20.0, 4.0, 28.0, 28.0),
            Some(ResolvedFill::Solid(ColorRgba8::new(0, 0, 255, 255))),
            None,
            BlendMode::Normal,
        )],
    });

    let ghost = OnionSkinGhost {
        frame: 0,
        relative_offset: -1,
        tint: ColorRgba8::new(224, 90, 109, 255),
        opacity: 0.5,
        layers: vec![EvaluatedLayer {
            layer_id: LayerId::new(),
            name: "GhostLayer".to_string(),
            kind: LayerKind::Normal,
            visible: true,
            outline_mode: false,
            outline_color: ColorRgba8::BLACK,
            blend_mode: BlendMode::Normal,
            opacity: 1.0,
            drawables: vec![rect_drawable(
                Rect::new(4.0, 4.0, 14.0, 28.0),
                Some(ResolvedFill::Solid(ColorRgba8::BLACK)),
                None,
                BlendMode::Normal,
            )],
        }],
    };

    let mut cpu = CpuRenderer::new(32, 32).unwrap();
    let out = cpu
        .render_to_premul_rgba8(
            &scene,
            Some(&[ghost]),
            None,
            &StageRenderOptions::export(false),
        )
        .unwrap();

    // Ghost region at (8, 16) should be tinted red-ish over white (R > G, R > B).
    let ghost_px = pixel_at(&out, 32, 8, 16);
    assert!(
        ghost_px[0] > ghost_px[1] + 40 && ghost_px[0] > ghost_px[2] + 30,
        "expected reddish onion skin pixel, got {ghost_px:?}"
    );
    // Active blue square at (24, 16) should remain pure blue.
    assert_eq!(pixel_at(&out, 32, 24, 16), [0, 0, 255, 255]);
}

#[test]
fn cpu_renders_camera_gradients_bitmaps_and_masks() {
    let asset_id = BitmapAssetId::new();
    let mut bitmaps: HashMap<BitmapAssetId, ImageData> = HashMap::new();
    // 2x2 solid green straight-alpha bitmap.
    bitmaps.insert(
        asset_id,
        image_data_from_rgba8(
            2,
            2,
            vec![
                0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
            ],
        ),
    );

    let mask_id = LayerId::new();
    let mut scene = empty_scene(40, 40, ColorRgba8::BLACK);
    scene.camera_transform = Affine::translate((4.0, 4.0));

    scene.layers = vec![
        EvaluatedLayer {
            layer_id: mask_id,
            name: "Mask".to_string(),
            kind: LayerKind::Mask,
            visible: true,
            outline_mode: false,
            outline_color: ColorRgba8::BLACK,
            blend_mode: BlendMode::Normal,
            opacity: 1.0,
            drawables: vec![rect_drawable(
                Rect::new(0.0, 0.0, 12.0, 12.0),
                Some(ResolvedFill::Solid(ColorRgba8::WHITE)),
                None,
                BlendMode::Normal,
            )],
        },
        EvaluatedLayer {
            layer_id: LayerId::new(),
            name: "MaskedGradient".to_string(),
            kind: LayerKind::Masked { mask_id },
            visible: true,
            outline_mode: false,
            outline_color: ColorRgba8::BLACK,
            blend_mode: BlendMode::Normal,
            opacity: 1.0,
            drawables: vec![rect_drawable(
                Rect::new(0.0, 0.0, 24.0, 24.0),
                Some(ResolvedFill::LinearGradient {
                    start: [0.0, 0.0],
                    end: [24.0, 0.0],
                    stops: vec![
                        ResolvedGradientStop {
                            offset: 0.0,
                            color: ColorRgba8::new(255, 0, 0, 255),
                        },
                        ResolvedGradientStop {
                            offset: 1.0,
                            color: ColorRgba8::new(0, 0, 255, 255),
                        },
                    ],
                    extend: GradientExtend::Pad,
                }),
                None,
                BlendMode::Normal,
            )],
        },
        EvaluatedLayer {
            layer_id: LayerId::new(),
            name: "BitmapLayer".to_string(),
            kind: LayerKind::Normal,
            visible: true,
            outline_mode: false,
            outline_color: ColorRgba8::BLACK,
            blend_mode: BlendMode::Normal,
            opacity: 1.0,
            drawables: vec![EvaluatedDrawable::Bitmap {
                element_id: None,
                asset_id,
                transform: Affine::translate((20.0, 20.0)) * Affine::scale(4.0),
                color_effect: ColorEffect::default(),
                blend_mode: BlendMode::Normal,
            }],
        },
    ];

    let mut cpu = CpuRenderer::new(40, 40).unwrap();
    let out = cpu
        .render_to_premul_rgba8(
            &scene,
            None,
            Some(&bitmaps),
            &StageRenderOptions::export(false),
        )
        .unwrap();

    // Inside mask + camera offset (4..16, 4..16) should show gradient (reddish on left).
    let masked_in = pixel_at(&out, 40, 6, 8);
    assert!(masked_in[0] > 150, "expected gradient pixel inside mask, got {masked_in:?}");
    // Outside mask at (20, 8) should stay black.
    assert_eq!(pixel_at(&out, 40, 20, 8), [0, 0, 0, 255]);
    // Bitmap translated by (20, 20) + camera (4, 4) = (24..32, 24..32) should be green.
    assert_eq!(pixel_at(&out, 40, 28, 28), [0, 255, 0, 255]);
}

#[test]
fn cpu_renders_5000_bezier_curves_benchmark_correctness() {
    let width = 640u32;
    let height = 360u32;
    let mut drawables = Vec::with_capacity(5_000);
    for i in 0..5_000 {
        let row = (i / 100) as f64;
        let col = (i % 100) as f64;
        let x = 10.0 + col * 6.0;
        let y = 10.0 + row * 6.5;
        let mut path = BezPath::new();
        path.move_to((x, y));
        path.curve_to((x + 2.0, y - 4.0), (x + 4.0, y + 4.0), (x + 5.5, y));
        drawables.push(EvaluatedDrawable::Vector {
            element_id: None,
            path,
            transform: Affine::IDENTITY,
            fill: None,
            fill_rule: FillRule::NonZero,
            stroke: Some(ResolvedStroke {
                color: ColorRgba8::new(240, 180, 80, 255),
                width: 1.5,
                cap: StrokeCap::Round,
                join: StrokeJoin::Round,
                miter_limit: 4.0,
            }),
            color_effect: ColorEffect::default(),
            blend_mode: BlendMode::Normal,
        });
    }

    let scene = EvaluatedScene {
        scene_id: SceneId::new(),
        frame: 0,
        width,
        height,
        background_color: ColorRgba8::BLACK,
        camera_transform: Affine::IDENTITY,
        layers: vec![EvaluatedLayer {
            layer_id: LayerId::new(),
            name: "Curves".to_string(),
            kind: LayerKind::Normal,
            visible: true,
            outline_mode: false,
            outline_color: ColorRgba8::BLACK,
            blend_mode: BlendMode::Normal,
            opacity: 1.0,
            drawables,
        }],
    };

    let mut cpu = CpuRenderer::new(width, height).unwrap();
    let start = Instant::now();
    let out = cpu
        .render_to_premul_rgba8(&scene, None, None, &StageRenderOptions::export(false))
        .unwrap();
    let elapsed = start.elapsed();

    assert_eq!(out.len(), (width * height * 4) as usize);
    let lit_pixels = out
        .chunks_exact(4)
        .filter(|px| px[0] > 0 || px[1] > 0 || px[2] > 0)
        .count();
    assert!(lit_pixels > 1_000, "expected >1000 lit pixels, got {lit_pixels}");
    assert!(
        elapsed.as_secs_f64() < 5.0,
        "5,000 curves took too long on CPU: {elapsed:?}"
    );
}

#[test]
fn gpu_renderer_if_available_verifies_ring_readback_and_texture_view() {
    let Ok(mut gpu) = GpuRenderer::new_headless_blocking(64, 64) else {
        // Headless CI without Vulkan/Metal/DX12 adapter: skip GPU-only assertions gracefully.
        return;
    };

    assert_eq!(gpu.staging_ring_len(), 3);

    let mut scene = empty_scene(64, 64, ColorRgba8::BLACK);
    scene.layers.push(EvaluatedLayer {
        layer_id: LayerId::new(),
        name: "Layer 1".to_string(),
        kind: LayerKind::Normal,
        visible: true,
        outline_mode: false,
        outline_color: ColorRgba8::BLACK,
        blend_mode: BlendMode::Normal,
        opacity: 1.0,
        drawables: vec![rect_drawable(
            Rect::new(16.0, 16.0, 48.0, 48.0),
            Some(ResolvedFill::Solid(ColorRgba8::new(255, 0, 0, 255))),
            None,
            BlendMode::Normal,
        )],
    });

    // Single-frame readback (exercises non-256-aligned row padding at 64*4=256 and arbitrary sizes).
    let opts = StageRenderOptions::export(false);
    let out = gpu.render_to_rgba8(&scene, None, None, &opts).unwrap();
    assert_eq!(pixel_at(&out, 64, 4, 4), [0, 0, 0, 255]);
    assert_eq!(pixel_at(&out, 64, 32, 32), [255, 0, 0, 255]);

    // Pipelined ring readback across >3 frames (exercises ring wrap-around at non-256-aligned width=100).
    let mut scene_100 = empty_scene(100, 50, ColorRgba8::WHITE);
    scene_100.layers = scene.layers.clone();
    let mut collected = Vec::new();
    for _ in 0..5 {
        if let Some(frame) = gpu
            .begin_pipelined_render(&scene_100, None, None, &opts)
            .unwrap()
        {
            collected.push(frame);
        }
    }
    collected.extend(gpu.finish_pipelined_renders().unwrap());
    assert_eq!(collected.len(), 5);
    for frame in &collected {
        assert_eq!(frame.len(), 100 * 50 * 4);
        assert_eq!(pixel_at(frame, 100, 32, 32), [255, 0, 0, 255]);
        assert_eq!(pixel_at(frame, 100, 2, 2), [255, 255, 255, 255]);
    }

    // Direct TextureView rendering (for egui_wgpu viewport embedding).
    let ext_tex = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("ext-viewport-test"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let ext_view = ext_tex.create_view(&wgpu::TextureViewDescriptor::default());
    gpu.render_to_texture_view(&ext_view, 64, 64, &scene, None, None, &opts)
        .unwrap();
}
