//! Headless documentation screenshot generator for Celari Studio.
//!
//! Renders real `CelariApp` UI + `StageViewport` + `TimelinePanel` + `InspectorPanel` +
//! `ExportDialog` frames into an offscreen `wgpu` texture via `egui_wgpu::Renderer` and writes
//! crisp `1440x900` PNG screenshots into `apps/docs/src/assets/screenshots/` (or a CLI-provided path).

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use celari_app::app::CelariApp;
use celari_app::inspector::InspectorTab;
use celari_app::shortcuts::ToolKind;
use celari_app::theme::ThemeMode;
use celari_model::elements::{
    DisplayElement, FillRule, FillStyle, SerializableBezPath, StrokeCap, StrokeJoin, StrokeStyle,
    SymbolKind, Transform2D, TweenConfig, VectorGroup, VectorShape,
};
use celari_model::ids::{ColorSwatchId, ElementId};
use celari_model::project::{BlendMode, ColorRef, ColorRgba8, ColorSwatch};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer};
use celari_model::{
    AddElementCommand, AddLayerCommand, AddSwatchCommand, ConvertSelectionToSymbolCommand,
    LayerStateChange, SetTweenCommand, UpdateLayerStateCommand,
};
use celari_render::GpuRenderer;
use celari_vector::{
    BrushConfig, BrushSample, ellipse_in_rect, expand_brush_stroke, line_path, rect_path,
};
use egui::{FontData, FontDefinitions, FontFamily, Pos2, RawInput, Rect, vec2};
use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use kurbo::{BezPath, Point, Rect as KRect};

const WIDTH: u32 = 1440;
const HEIGHT: u32 = 900;

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("apps/docs/src/assets/screenshots"));
    std::fs::create_dir_all(&out_dir).expect("create screenshots output directory");

    let capturer = OffscreenEguiCapture::new(WIDTH, HEIGHT);

    let shots: Vec<(&str, Box<dyn FnOnce(&mut CelariApp)>)> = vec![
        ("01-interfaz-general.png", Box::new(build_01_interfaz_general)),
        ("02-modo-claro.png", Box::new(build_02_modo_claro)),
        ("03-modo-enfoque.png", Box::new(build_03_modo_enfoque)),
        (
            "04-dibujo-vectorial-curvas.png",
            Box::new(build_04_dibujo_vectorial),
        ),
        (
            "05-transformacion-libre.png",
            Box::new(build_05_transformacion_libre),
        ),
        (
            "06-subseleccion-nodos.png",
            Box::new(build_06_subseleccion_nodos),
        ),
        (
            "07-papel-cebolla-cuadro-a-cuadro.png",
            Box::new(build_07_papel_cebolla),
        ),
        (
            "08-classic-tween-curva-ease.png",
            Box::new(build_08_classic_tween),
        ),
        (
            "09-biblioteca-simbolos-swatches.png",
            Box::new(build_09_biblioteca_simbolos),
        ),
        (
            "10-audio-y-capas-timeline.png",
            Box::new(build_10_audio_y_capas),
        ),
        ("11-exportar-proyecto.png", Box::new(build_11_exportar)),
    ];

    for (filename, setup) in shots {
        let mut app = CelariApp::new_headless();
        setup(&mut app);
        let path = out_dir.join(filename);
        capturer.capture_app(&mut app, &path);
        println!("Captured {}", path.display());
    }
}

struct OffscreenEguiCapture {
    device: wgpu::Device,
    queue: wgpu::Queue,
    width: u32,
    height: u32,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    padded_bytes_per_row: u32,
}

impl OffscreenEguiCapture {
    fn new(width: u32, height: u32) -> Self {
        let (device, queue) = acquire_headless_wgpu();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("celari-docs-capture-tex"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let unpadded = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = unpadded.div_ceil(align) * align;

        Self {
            device,
            queue,
            width,
            height,
            texture,
            view,
            padded_bytes_per_row,
        }
    }

    fn capture_app(&self, app: &mut CelariApp, output_path: &Path) {
        let ctx = egui::Context::default();
        install_system_fallback_fonts(&ctx);

        let mut renderer = Renderer::new(
            &self.device,
            wgpu::TextureFormat::Rgba8Unorm,
            RendererOptions::PREDICTABLE,
        );

        let screen_rect = Rect::from_min_size(Pos2::ZERO, vec2(self.width as f32, self.height as f32));
        let screen_desc = ScreenDescriptor {
            size_in_pixels: [self.width, self.height],
            pixels_per_point: 1.0,
        };

        let mut last_primitives = Vec::new();
        // Run 4 frames so egui_dock, theme tokens, ScrollAreas, and Stage fit settle completely.
        for step in 0..4 {
            let raw_input = RawInput {
                screen_rect: Some(screen_rect),
                time: Some(step as f64 * 0.05),
                focused: true,
                ..Default::default()
            };
            let full_output = ctx.run_ui(raw_input, |ui| {
                app.show_ui(ui);
            });

            let mut textures_delta = full_output.textures_delta;
            for (id, deltas) in &textures_delta.set {
                for delta in deltas {
                    renderer.update_texture(&self.device, &self.queue, *id, delta);
                }
            }

            last_primitives =
                ctx.tessellate(full_output.shapes, full_output.pixels_per_point);

            if step < 3 {
                for id in &textures_delta.free {
                    renderer.free_texture(id);
                }
            }
            textures_delta.clear();
        }

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("celari-docs-capture-encoder"),
            });

        let extra_cmds = renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &last_primitives,
            &screen_desc,
        );

        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("celari-docs-capture-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            let mut pass = pass.forget_lifetime();
            renderer.render(&mut pass, &last_primitives, &screen_desc);
        }

        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("celari-docs-capture-staging"),
            size: u64::from(self.padded_bytes_per_row) * u64::from(self.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_bytes_per_row),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );

        let mut cmds = extra_cmds;
        cmds.push(encoder.finish());
        self.queue.submit(cmds);

        let (tx, rx) = mpsc::channel();
        staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
        loop {
            match rx.try_recv() {
                Ok(res) => {
                    res.expect("staging buffer map");
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
                }
                Err(mpsc::TryRecvError::Disconnected) => panic!("map_async channel closed"),
            }
        }

        let unpadded_row = (self.width * 4) as usize;
        let padded_row = self.padded_bytes_per_row as usize;
        let mut rgba = vec![0u8; unpadded_row * self.height as usize];
        {
            let mapped = staging
                .slice(..)
                .get_mapped_range()
                .expect("mapped staging range");
            for row in 0..self.height as usize {
                let src = row * padded_row;
                let dst = row * unpadded_row;
                rgba[dst..dst + unpadded_row].copy_from_slice(&mapped[src..src + unpadded_row]);
            }
        }
        staging.unmap();

        write_png(output_path, self.width, self.height, &rgba);
    }
}

fn acquire_headless_wgpu() -> (wgpu::Device, wgpu::Queue) {
    if let Ok(gpu) = GpuRenderer::new_headless_blocking(64, 64) {
        return (gpu.device().clone(), gpu.queue().clone());
    }

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = poll_block(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        force_fallback_adapter: true,
        compatible_surface: None,
        ..Default::default()
    }))
    .expect("fallback wgpu adapter");

    poll_block(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("celari-docs-fallback-device"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        ..Default::default()
    }))
    .expect("fallback wgpu device")
}

fn poll_block<F: std::future::Future>(fut: F) -> F::Output {
    use std::task::{Context, Poll, Waker};
    let mut fut = std::pin::pin!(fut);
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        if let Poll::Ready(out) = fut.as_mut().poll(&mut cx) {
            return out;
        }
        std::thread::yield_now();
    }
}

fn install_system_fallback_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let candidates = [
        ("noto_sans", "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf"),
        ("dejavu", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
        (
            "noto_symbols",
            "/usr/share/fonts/truetype/noto/NotoSansSymbols-Regular.ttf",
        ),
        (
            "noto_symbols2",
            "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf",
        ),
    ];

    for (name, path) in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.to_owned(), Arc::new(FontData::from_owned(bytes)));
            if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
                prop.push(name.to_owned());
            }
            if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
                mono.push(name.to_owned());
            }
        }
    }
    ctx.set_fonts(fonts);
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) {
    let file = std::fs::File::create(path).expect("create png file");
    let writer = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder.write_header().expect("write png header");
    png_writer.write_image_data(rgba).expect("write png data");
}

// ---------------------------------------------------------------------------
// Scene & Artwork Helpers
// ---------------------------------------------------------------------------

fn rgba(r: u8, g: u8, b: u8) -> ColorRgba8 {
    ColorRgba8::new(r, g, b, 255)
}

fn shape_group(
    path: BezPath,
    fill: Option<ColorRgba8>,
    stroke: Option<(ColorRgba8, f64)>,
    transform: Transform2D,
) -> VectorGroup {
    let shape = VectorShape {
        id: ElementId::new(),
        path: SerializableBezPath::from(&path),
        fill: fill.map(|c| FillStyle::Solid(ColorRef::Literal(c))),
        stroke: stroke.map(|(c, w)| StrokeStyle {
            color: ColorRef::Literal(c),
            width: w,
            cap: StrokeCap::Round,
            join: StrokeJoin::Round,
            miter_limit: 4.0,
        }),
        fill_rule: FillRule::NonZero,
    };
    VectorGroup {
        id: ElementId::new(),
        shapes: vec![shape],
        transform,
    }
}

fn make_modulated_wav(sample_rate: u32, duration_secs: f32) -> Vec<u8> {
    let num_frames = (sample_rate as f32 * duration_secs) as u32;
    let channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let data_bytes = num_frames * 2;
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..num_frames {
        let t = i as f32 / sample_rate as f32;
        let beat = ((t * 3.2).sin().abs().powf(1.6) * 0.85 + 0.15)
            * (1.0 - (t / duration_secs - 0.5).abs() * 0.4);
        let carrier = (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.65
            + (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.35;
        let s = (carrier * beat * 26000.0).clamp(-32767.0, 32767.0) as i16;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Populates a rich multi-layer landscape + animated character project (1920x1080 @ 24 fps).
fn populate_showcase_scene(app: &mut CelariApp) -> (ElementId, ElementId) {
    app.project.metadata.title = "Aventura_Celari".to_string();
    app.project.scenes[0].name = "Escena 1".to_string();
    app.project.settings.background_color = rgba(0xF3, 0xEC, 0xDF);

    let scene_id = app.project.scenes[0].id;
    let bg_layer_id = app.project.scenes[0].timeline.layers[0].id;
    let _ = app.history.execute(
        Box::new(UpdateLayerStateCommand::new(
            scene_id,
            bg_layer_id,
            LayerStateChange::Name("Fondo".to_string()),
        )),
        &mut app.project,
    );

    // Extend background across 36 frames.
    if let Some(kf) = app.project.scenes[0].timeline.layers[0].keyframes.get_mut(&0) {
        kf.duration = 36;
    }

    // Sky backdrop, distant hills, foreground hill, sun, and stylized clouds.
    let sky = shape_group(
        rect_path(KRect::new(0.0, 0.0, 1920.0, 1080.0), 0.0).expect("sky rect"),
        Some(rgba(0xDF, 0xEE, 0xF7)),
        None,
        Transform2D::IDENTITY,
    );
    let sun = shape_group(
        ellipse_in_rect(KRect::new(1420.0, 110.0, 1660.0, 350.0)).expect("sun ellipse"),
        Some(rgba(0xF6, 0xB8, 0x5B)),
        Some((rgba(0xE5, 0x90, 0x4D), 6.0)),
        Transform2D::IDENTITY,
    );

    let mut hill_back = BezPath::new();
    hill_back.move_to((0.0, 740.0));
    hill_back.curve_to((480.0, 560.0), (920.0, 620.0), (1440.0, 680.0));
    hill_back.curve_to((1680.0, 705.0), (1820.0, 650.0), (1920.0, 620.0));
    hill_back.line_to((1920.0, 1080.0));
    hill_back.line_to((0.0, 1080.0));
    hill_back.close_path();
    let hill_back_grp = shape_group(
        hill_back,
        Some(rgba(0x88, 0xC2, 0xB4)),
        None,
        Transform2D::IDENTITY,
    );

    let mut hill_front = BezPath::new();
    hill_front.move_to((0.0, 860.0));
    hill_front.curve_to((520.0, 790.0), (1240.0, 910.0), (1920.0, 820.0));
    hill_front.line_to((1920.0, 1080.0));
    hill_front.line_to((0.0, 1080.0));
    hill_front.close_path();
    let hill_front_grp = shape_group(
        hill_front,
        Some(rgba(0x34, 0x8F, 0x74)),
        Some((rgba(0x1E, 0x58, 0x47), 5.0)),
        Transform2D::IDENTITY,
    );

    let cloud = shape_group(
        rect_path(KRect::new(230.0, 170.0, 560.0, 265.0), 46.0).expect("cloud rect"),
        Some(rgba(0xFF, 0xFF, 0xFF)),
        Some((rgba(0xB8, 0xD2, 0xE3), 4.0)),
        Transform2D::IDENTITY,
    );

    for grp in [sky, sun, hill_back_grp, hill_front_grp, cloud] {
        let _ = app.history.execute(
            Box::new(AddElementCommand::new(
                scene_id,
                bg_layer_id,
                0,
                DisplayElement::VectorObject(grp),
            )),
            &mut app.project,
        );
    }

    // Layer 2: Personaje (with Classic Tween between 0 and 23)
    let mut char_layer = Layer::new_default("Personaje");
    let hero_body = shape_group(
        ellipse_in_rect(KRect::new(-95.0, -95.0, 95.0, 95.0)).expect("hero ellipse"),
        Some(rgba(0xE5, 0x90, 0x4D)),
        Some((rgba(0x18, 0x1B, 0x22), 7.0)),
        Transform2D {
            x: 420.0,
            y: 720.0,
            ..Transform2D::IDENTITY
        },
    );
    let hero_id = hero_body.id;

    let mut hero_end = hero_body.clone();
    hero_end.transform = Transform2D {
        x: 1360.0,
        y: 520.0,
        scale_x: 1.15,
        scale_y: 0.9,
        rotation: 0.35,
        ..Transform2D::IDENTITY
    };

    char_layer.keyframes.insert(
        0,
        Keyframe {
            duration: 24,
            content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(hero_body)]),
            tween: Some(TweenConfig::ease_in_out()),
            label: None,
        },
    );
    char_layer.keyframes.insert(
        24,
        Keyframe {
            duration: 12,
            content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(hero_end)]),
            tween: None,
            label: None,
        },
    );
    let _ = app.history.execute(
        Box::new(AddLayerCommand::new(scene_id, char_layer, None)),
        &mut app.project,
    );

    // Layer 3: Trazos (smooth calligraphic brush arc + accent lines)
    let mut strokes_layer = Layer::new_default("Trazos");
    if let Some(kf) = strokes_layer.keyframes.get_mut(&0) {
        kf.duration = 36;
    }
    let samples: Vec<BrushSample> = (0..=24)
        .map(|i| {
            let t = i as f64 / 24.0;
            let x = 420.0 + t * 940.0;
            let y = 700.0 - (std::f64::consts::PI * t).sin() * 340.0 - t * 180.0;
            let pressure = 0.25 + 0.75 * (std::f64::consts::PI * t).sin();
            BrushSample::new(x, y, pressure)
        })
        .collect();
    let brush_cfg = BrushConfig {
        min_width: 4.0,
        max_width: 18.0,
        ..BrushConfig::default()
    };
    let arc_contour = expand_brush_stroke(&samples, &brush_cfg);
    let arc_grp = shape_group(
        arc_contour,
        Some(rgba(0x4D, 0xB6, 0xAC)),
        None,
        Transform2D::IDENTITY,
    );
    let arc_id = arc_grp.id;
    let accent_line = shape_group(
        line_path(Point::new(260.0, 820.0), Point::new(520.0, 820.0)).expect("accent line"),
        None,
        Some((rgba(0x18, 0x1B, 0x22), 6.0)),
        Transform2D::IDENTITY,
    );
    if let Some(kf) = strokes_layer.keyframes.get_mut(&0) {
        kf.content = KeyframeContent::Vector(vec![
            DisplayElement::VectorObject(arc_grp),
            DisplayElement::VectorObject(accent_line),
        ]);
    }
    let _ = app.history.execute(
        Box::new(AddLayerCommand::new(scene_id, strokes_layer, None)),
        &mut app.project,
    );

    // Import modulated WAV audio (placed at layer index 0, bottom of stack).
    let wav = make_modulated_wav(48_000, 1.5);
    let _ = app.import_audio_bytes("Voz_Intro.wav", Some("wav"), wav);

    // Select Personaje layer (now index 2 because audio inserted at index 0) at frame 10.
    app.timeline_panel.active_layer_idx = 2;
    app.current_frame = 10;
    app.history.clear();

    (hero_id, arc_id)
}

fn build_01_interfaz_general(app: &mut CelariApp) {
    let (_hero_id, _arc_id) = populate_showcase_scene(app);
    app.tools.active_tool = ToolKind::Selection;
    app.tools.clear_selection();
}

fn build_02_modo_claro(app: &mut CelariApp) {
    let (_hero_id, _arc_id) = populate_showcase_scene(app);
    app.theme_mode = ThemeMode::ModoClaroNeutro;
    app.tools.active_tool = ToolKind::Selection;
    app.tools.clear_selection();
}

fn build_03_modo_enfoque(app: &mut CelariApp) {
    populate_showcase_scene(app);
    app.focus_mode = true;
    app.tools.active_tool = ToolKind::Brush;
}

fn build_04_dibujo_vectorial(app: &mut CelariApp) {
    app.project.metadata.title = "Arte_Vectorial".to_string();
    app.project.scenes[0].name = "Estudio".to_string();
    app.project.settings.background_color = rgba(0xFA, 0xFA, 0xFC);

    let scene_id = app.project.scenes[0].id;
    let layer_id = app.project.scenes[0].timeline.layers[0].id;

    // Rounded rectangle
    let card = shape_group(
        rect_path(KRect::new(240.0, 200.0, 740.0, 620.0), 42.0).expect("card rect"),
        Some(rgba(0x4D, 0xB6, 0xAC)),
        Some((rgba(0x18, 0x1B, 0x22), 6.0)),
        Transform2D::IDENTITY,
    );
    let card_id = card.id;

    // Oval
    let badge = shape_group(
        ellipse_in_rect(KRect::new(820.0, 220.0, 1220.0, 620.0)).expect("badge ellipse"),
        Some(rgba(0xE5, 0x90, 0x4D)),
        Some((rgba(0x18, 0x1B, 0x22), 6.0)),
        Transform2D::IDENTITY,
    );

    // Line
    let rule = shape_group(
        line_path(Point::new(240.0, 720.0), Point::new(1640.0, 720.0)).expect("rule line"),
        None,
        Some((rgba(0x52, 0x58, 0x66), 7.0)),
        Transform2D::IDENTITY,
    );

    // Pencil-like smooth curve
    let mut pencil_path = BezPath::new();
    pencil_path.move_to((260.0, 840.0));
    pencil_path.curve_to((540.0, 740.0), (880.0, 960.0), (1180.0, 810.0));
    pencil_path.curve_to((1380.0, 720.0), (1520.0, 850.0), (1640.0, 790.0));
    let pencil_grp = shape_group(
        pencil_path,
        None,
        Some((rgba(0x63, 0x66, 0xF1), 8.0)),
        Transform2D::IDENTITY,
    );

    // Brush calligraphic stroke
    let brush_samples = vec![
        BrushSample::new(1310.0, 250.0, 0.3),
        BrushSample::new(1420.0, 340.0, 0.9),
        BrushSample::new(1520.0, 270.0, 0.7),
        BrushSample::new(1620.0, 420.0, 1.0),
        BrushSample::new(1500.0, 560.0, 0.45),
    ];
    let brush_path = expand_brush_stroke(
        &brush_samples,
        &BrushConfig {
            min_width: 6.0,
            max_width: 28.0,
            ..BrushConfig::default()
        },
    );
    let brush_grp = shape_group(
        brush_path,
        Some(rgba(0xE0, 0x5A, 0x6D)),
        None,
        Transform2D::IDENTITY,
    );

    for grp in [card, badge, rule, pencil_grp, brush_grp] {
        let _ = app.history.execute(
            Box::new(AddElementCommand::new(
                scene_id,
                layer_id,
                0,
                DisplayElement::VectorObject(grp),
            )),
            &mut app.project,
        );
    }

    app.tools.active_tool = ToolKind::Selection;
    app.tools.select_only(card_id);
}

fn build_05_transformacion_libre(app: &mut CelariApp) {
    let (hero_id, _) = populate_showcase_scene(app);
    // Keep only keyframe 0 active so transform handles match the shape directly.
    app.current_frame = 0;
    app.timeline_panel.active_layer_idx = 2;
    app.tools.active_tool = ToolKind::FreeTransform;
    app.tools.select_only(hero_id);
}

fn build_06_subseleccion_nodos(app: &mut CelariApp) {
    app.project.metadata.title = "Edicion_Nodos".to_string();
    app.project.settings.background_color = rgba(0xF6, 0xF7, 0xFA);

    let scene_id = app.project.scenes[0].id;
    let layer_id = app.project.scenes[0].timeline.layers[0].id;

    let mut star_blob = BezPath::new();
    star_blob.move_to((960.0, 220.0));
    star_blob.curve_to((1220.0, 220.0), (1380.0, 360.0), (1360.0, 540.0));
    star_blob.curve_to((1340.0, 740.0), (1160.0, 860.0), (960.0, 840.0));
    star_blob.curve_to((720.0, 820.0), (540.0, 700.0), (560.0, 510.0));
    star_blob.curve_to((580.0, 320.0), (740.0, 220.0), (960.0, 220.0));
    star_blob.close_path();

    let grp = shape_group(
        star_blob,
        Some(rgba(0xFE, 0xE6, 0xCC)),
        Some((rgba(0xE5, 0x90, 0x4D), 8.0)),
        Transform2D::IDENTITY,
    );
    let grp_id = grp.id;

    let _ = app.history.execute(
        Box::new(AddElementCommand::new(
            scene_id,
            layer_id,
            0,
            DisplayElement::VectorObject(grp),
        )),
        &mut app.project,
    );

    app.tools.active_tool = ToolKind::Subselection;
    app.tools.select_only(grp_id);
}

fn build_07_papel_cebolla(app: &mut CelariApp) {
    app.project.metadata.title = "Rebote_Cuadro_a_Cuadro".to_string();
    app.project.scenes[0].name = "Salto".to_string();
    app.project.settings.background_color = rgba(0xF8, 0xF8, 0xFA);

    let scene_id = app.project.scenes[0].id;
    let ground_layer_id = app.project.scenes[0].timeline.layers[0].id;
    let _ = app.history.execute(
        Box::new(UpdateLayerStateCommand::new(
            scene_id,
            ground_layer_id,
            LayerStateChange::Name("Suelo".to_string()),
        )),
        &mut app.project,
    );
    if let Some(kf) = app.project.scenes[0].timeline.layers[0].keyframes.get_mut(&0) {
        kf.duration = 20;
    }
    let floor = shape_group(
        line_path(Point::new(160.0, 860.0), Point::new(1760.0, 860.0)).expect("floor line"),
        None,
        Some((rgba(0x66, 0x6E, 0x7F), 6.0)),
        Transform2D::IDENTITY,
    );
    let _ = app.history.execute(
        Box::new(AddElementCommand::new(
            scene_id,
            ground_layer_id,
            0,
            DisplayElement::VectorObject(floor),
        )),
        &mut app.project,
    );

    let mut ball_layer = Layer::new_default("Pelota");
    // 7 keyframes spaced every 2 frames so Onion Skin shows crisp red/green ghosts!
    let arc_points = [
        (0u32, 340.0, 260.0, 1.0, 1.0),
        (2, 520.0, 420.0, 0.96, 1.04),
        (4, 700.0, 650.0, 0.92, 1.08),
        (6, 920.0, 770.0, 1.22, 0.78),
        (8, 1140.0, 590.0, 0.94, 1.06),
        (10, 1340.0, 360.0, 0.98, 1.02),
        (12, 1520.0, 250.0, 1.0, 1.0),
    ];
    for &(frame, x, y, sx, sy) in &arc_points {
        let ball = shape_group(
            ellipse_in_rect(KRect::new(-75.0, -75.0, 75.0, 75.0)).expect("ball ellipse"),
            Some(rgba(0xE5, 0x90, 0x4D)),
            Some((rgba(0x18, 0x1B, 0x22), 6.0)),
            Transform2D {
                x,
                y,
                scale_x: sx,
                scale_y: sy,
                ..Transform2D::IDENTITY
            },
        );
        ball_layer.keyframes.insert(
            frame,
            Keyframe {
                duration: 2,
                content: KeyframeContent::Vector(vec![DisplayElement::VectorObject(ball)]),
                tween: None,
                label: None,
            },
        );
    }
    let _ = app.history.execute(
        Box::new(AddLayerCommand::new(scene_id, ball_layer, None)),
        &mut app.project,
    );

    app.timeline_panel.active_layer_idx = 1;
    app.current_frame = 6;
    app.onion_skin.enabled = true;
    app.onion_skin.prev_frames = 3;
    app.onion_skin.next_frames = 3;
    app.tools.active_tool = ToolKind::Selection;
}

fn build_08_classic_tween(app: &mut CelariApp) {
    let (_hero_id, _) = populate_showcase_scene(app);
    let scene_id = app.project.scenes[0].id;
    let layer_id = app.project.scenes[0].timeline.layers[2].id;
    let mut custom_tween = TweenConfig::ease_in_out();
    custom_tween.p1 = [0.22, 0.82];
    custom_tween.p2 = [0.76, 0.16];
    custom_tween.extra_rotations = 1;
    let _ = app.history.execute(
        Box::new(SetTweenCommand::new(
            scene_id,
            layer_id,
            0,
            Some(custom_tween),
        )),
        &mut app.project,
    );
    app.timeline_panel.active_layer_idx = 2;
    app.current_frame = 12;
    app.tools.active_tool = ToolKind::Selection;
    app.tools.clear_selection();
}

fn build_09_biblioteca_simbolos(app: &mut CelariApp) {
    let (hero_id, _) = populate_showcase_scene(app);
    let scene_id = app.project.scenes[0].id;
    let char_layer_id = app.project.scenes[0].timeline.layers[2].id;

    // Convert hero at frame 0 into a Graphic symbol via F8 command.
    let cmd = ConvertSelectionToSymbolCommand::new(
        scene_id,
        char_layer_id,
        0,
        vec![hero_id],
        "Esfera_Hero",
        SymbolKind::Graphic,
        [420.0, 720.0],
    );
    let inst_id = cmd.instance_id();
    let _ = app.history.execute(Box::new(cmd), &mut app.project);

    // Add a custom linked swatch.
    let _ = app.history.execute(
        Box::new(AddSwatchCommand::new(ColorSwatch {
            id: ColorSwatchId::new(),
            name: "Turquesa Celari".to_string(),
            color: rgba(0x4D, 0xB6, 0xAC),
            source_link: None,
        })),
        &mut app.project,
    );

    app.timeline_panel.active_layer_idx = 2;
    app.current_frame = 0;
    app.inspector_panel.active_tab = InspectorTab::Biblioteca;
    app.tools.select_only(inst_id);
}

fn build_10_audio_y_capas(app: &mut CelariApp) {
    populate_showcase_scene(app);
    let scene_id = app.project.scenes[0].id;
    let strokes_layer_id = app.project.scenes[0].timeline.layers[3].id;
    let _ = app.history.execute(
        Box::new(UpdateLayerStateCommand::new(
            scene_id,
            strokes_layer_id,
            LayerStateChange::BlendMode(BlendMode::Multiply),
        )),
        &mut app.project,
    );
    app.timeline_panel.active_layer_idx = 0;
    app.current_frame = 14;
}

fn build_11_exportar(app: &mut CelariApp) {
    populate_showcase_scene(app);
    app.export_dialog.open_for_project(&app.project, 0);
}
