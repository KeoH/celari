//! Spike A: 5,000 animated cubic Bézier curves benchmark across frames.
//!
//! Tests `GpuRenderer` (with its 3-buffer staging ring) if a `wgpu` GPU adapter is available,
//! automatically falling back to `CpuRenderer` (`vello_cpu`) when running headless without GPU.

use std::time::Instant;

use celari_model::elements::{ColorEffect, FillRule, StrokeCap, StrokeJoin};
use celari_model::eval_types::{
    EvaluatedDrawable, EvaluatedLayer, EvaluatedScene, ResolvedStroke,
};
use celari_model::ids::{LayerId, SceneId};
use celari_model::project::{BlendMode, ColorRgba8};
use celari_model::timeline::LayerKind;
use celari_render::{CpuRenderer, GpuRenderer, StageRenderOptions};
use kurbo::{Affine, BezPath};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const CURVE_COUNT: usize = 5_000;
const FRAME_COUNT: usize = 30;

fn build_animated_bezier_scene(frame: usize) -> EvaluatedScene {
    let phase = (frame as f64) * 0.15;
    let mut drawables = Vec::with_capacity(CURVE_COUNT);

    for i in 0..CURVE_COUNT {
        let row = (i / 100) as f64;
        let col = (i % 100) as f64;
        let x0 = 20.0 + col * 12.2;
        let y0 = 20.0 + row * 13.5;
        let wave = (phase + i as f64 * 0.03).sin() * 18.0;
        let wave2 = (phase * 1.3 + i as f64 * 0.05).cos() * 18.0;

        let mut path = BezPath::new();
        path.move_to((x0, y0));
        path.curve_to(
            (x0 + 4.0, y0 + wave),
            (x0 + 8.0, y0 - wave2),
            (x0 + 11.0, y0 + 6.0),
        );

        let r = ((i * 37) % 200 + 40) as u8;
        let g = ((i * 73) % 200 + 40) as u8;
        let b = ((i * 113) % 200 + 40) as u8;

        drawables.push(EvaluatedDrawable::Vector {
            element_id: None,
            path,
            transform: Affine::IDENTITY,
            fill: None,
            fill_rule: FillRule::NonZero,
            stroke: Some(ResolvedStroke {
                color: ColorRgba8::new(r, g, b, 220),
                width: 1.5,
                cap: StrokeCap::Round,
                join: StrokeJoin::Round,
                miter_limit: 4.0,
            }),
            color_effect: ColorEffect::default(),
            blend_mode: BlendMode::Normal,
        });
    }

    EvaluatedScene {
        scene_id: SceneId::new(),
        frame: frame as u32,
        width: WIDTH,
        height: HEIGHT,
        background_color: ColorRgba8::new(0x13, 0x15, 0x1A, 255),
        camera_transform: Affine::IDENTITY,
        layers: vec![EvaluatedLayer {
            layer_id: LayerId::new(),
            name: "Spike A Curves".to_string(),
            kind: LayerKind::Normal,
            visible: true,
            outline_mode: false,
            outline_color: ColorRgba8::BLACK,
            blend_mode: BlendMode::Normal,
            opacity: 1.0,
            drawables,
        }],
    }
}

fn main() {
    let options = StageRenderOptions::export(false);
    let scenes: Vec<EvaluatedScene> = (0..FRAME_COUNT).map(build_animated_bezier_scene).collect();

    match GpuRenderer::new_headless_blocking(WIDTH, HEIGHT) {
        Ok(mut gpu) => {
            println!(
                "Spike A: using GPU backend ({WIDTH}x{HEIGHT}, {CURVE_COUNT} cubic Beziers/frame, {FRAME_COUNT} frames, {}-buffer staging ring)",
                gpu.staging_ring_len()
            );
            let start = Instant::now();
            let mut total_bytes = 0usize;
            for scene in &scenes {
                if let Some(frame_bytes) = gpu
                    .begin_pipelined_render(scene, None, None, &options)
                    .expect("GPU pipelined render failed")
                {
                    total_bytes += frame_bytes.len();
                }
            }
            for frame_bytes in gpu
                .finish_pipelined_renders()
                .expect("GPU finish pipelined failed")
            {
                total_bytes += frame_bytes.len();
            }
            let elapsed = start.elapsed();
            let avg_ms = elapsed.as_secs_f64() * 1000.0 / FRAME_COUNT as f64;
            let fps = FRAME_COUNT as f64 / elapsed.as_secs_f64();
            println!(
                "GPU completed {FRAME_COUNT} frames ({total_bytes} bytes) in {:.2} ms ({avg_ms:.2} ms/frame, {fps:.1} FPS)",
                elapsed.as_secs_f64() * 1000.0
            );
        }
        Err(err) => {
            println!(
                "Spike A: GPU unavailable ({err}), falling back to CPU backend ({WIDTH}x{HEIGHT}, {CURVE_COUNT} cubic Beziers/frame, {FRAME_COUNT} frames)"
            );
            let mut cpu = CpuRenderer::new(WIDTH, HEIGHT).expect("CpuRenderer init failed");
            let start = Instant::now();
            let mut total_bytes = 0usize;
            for scene in &scenes {
                let frame_bytes = cpu
                    .render_to_premul_rgba8(scene, None, None, &options)
                    .expect("CPU render failed");
                total_bytes += frame_bytes.len();
            }
            let elapsed = start.elapsed();
            let avg_ms = elapsed.as_secs_f64() * 1000.0 / FRAME_COUNT as f64;
            let fps = FRAME_COUNT as f64 / elapsed.as_secs_f64();
            println!(
                "CPU completed {FRAME_COUNT} frames ({total_bytes} bytes) in {:.2} ms ({avg_ms:.2} ms/frame, {fps:.1} FPS)",
                elapsed.as_secs_f64() * 1000.0
            );
        }
    }
}
