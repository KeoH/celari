//! GPU renderer wrapping `vello::Renderer` + `wgpu` with a 3-slot staging buffer ring (audit A-08).

use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::mpsc;
use std::task::{Context, Poll, Waker};

use celari_model::eval_types::{EvaluatedScene, OnionSkinGhost};
use celari_model::ids::ColorSwatchId;
use celari_model::project::ColorSwatch;
use vello::{AaConfig, AaSupport, RenderParams, Renderer, RendererOptions, Scene};

use crate::error::RenderError;
use crate::pixel_ops;
use crate::scene_build::{BitmapLookup, StageRenderOptions, build_vello_scene_with_swatches};

/// Number of `wgpu::Buffer` staging buffers in the GPU->CPU readback ring (audit A-08).
pub const DEFAULT_STAGING_RING_LEN: usize = 3;

struct StagingSlot {
    buffer: wgpu::Buffer,
    pending_map: Option<mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
}

/// GPU-accelerated 2D renderer backed by `vello::Renderer` and `wgpu`.
///
/// Supports both:
/// - Direct rendering into an external `wgpu::TextureView` (e.g., for `egui_wgpu` viewport embedding).
/// - Offscreen rendering to an internal `Rgba8Unorm` texture + a ring of 2–3 `wgpu::Buffer`
///   staging buffers for efficient, overlapping GPU->CPU readback during export.
pub struct GpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
    scene: Scene,
    target_texture: wgpu::Texture,
    target_view: wgpu::TextureView,
    width: u32,
    height: u32,
    bytes_per_row: u32,
    staging_ring: Vec<StagingSlot>,
    write_cursor: usize,
    read_cursor: usize,
    in_flight_count: usize,
    aa_config: AaConfig,
}

impl GpuRenderer {
    /// Creates a `GpuRenderer` from an existing `wgpu::Device` and `wgpu::Queue` (e.g., from `eframe` / `egui_wgpu`).
    pub fn new_from_wgpu(
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
    ) -> Result<Self, RenderError> {
        Self::with_ring_len(device, queue, width, height, DEFAULT_STAGING_RING_LEN)
    }

    /// Creates a `GpuRenderer` with a configurable staging ring size (clamped to `2..=3` per audit A-08).
    pub fn with_ring_len(
        device: wgpu::Device,
        queue: wgpu::Queue,
        width: u32,
        height: u32,
        ring_len: usize,
    ) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidDimensions { width, height });
        }
        let ring_len = ring_len.clamp(2, 3);

        let renderer = Renderer::new(
            &device,
            RendererOptions {
                use_cpu: false,
                antialiasing_support: AaSupport::area_only(),
                num_init_threads: NonZeroUsize::new(1),
                pipeline_cache: None,
            },
        )?;

        let (target_texture, target_view) = create_target_texture(&device, width, height);
        let (staging_ring, bytes_per_row) = create_staging_ring(&device, width, height, ring_len);

        Ok(Self {
            device,
            queue,
            renderer,
            scene: Scene::new(),
            target_texture,
            target_view,
            width,
            height,
            bytes_per_row,
            staging_ring,
            write_cursor: 0,
            read_cursor: 0,
            in_flight_count: 0,
            aa_config: AaConfig::Area,
        })
    }

    /// Discovers a headless `wgpu` adapter and creates a standalone `GpuRenderer` for export or tests.
    pub async fn new_headless(width: u32, height: u32) -> Result<Self, RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidDimensions { width, height });
        }

        let backends = wgpu::Backends::from_env().unwrap_or_default();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
                ..Default::default()
            })
            .await
            .map_err(|_| RenderError::NoGpuAdapter)?;

        let maybe_features = wgpu::Features::CLEAR_TEXTURE | wgpu::Features::PIPELINE_CACHE;
        let required_features = adapter.features() & maybe_features;

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("celari-render-headless"),
                required_features,
                required_limits: wgpu::Limits::default(),
                ..Default::default()
            })
            .await?;

        Self::new_from_wgpu(device, queue, width, height)
    }

    /// Blocking wrapper around [`Self::new_headless`] for synchronous CLI/export/test contexts.
    pub fn new_headless_blocking(width: u32, height: u32) -> Result<Self, RenderError> {
        poll_future_blocking(Self::new_headless(width, height))
    }

    /// Returns the underlying `wgpu::Device`.
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Returns the underlying `wgpu::Queue`.
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Returns the internal offscreen `Rgba8Unorm` texture.
    pub fn target_texture(&self) -> &wgpu::Texture {
        &self.target_texture
    }

    /// Returns the `TextureView` for the internal offscreen `Rgba8Unorm` texture.
    pub fn target_view(&self) -> &wgpu::TextureView {
        &self.target_view
    }

    /// Returns the number of staging buffers in the readback ring.
    pub fn staging_ring_len(&self) -> usize {
        self.staging_ring.len()
    }

    /// Returns the current offscreen target dimensions `(width, height)`.
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Resizes the internal offscreen texture and staging buffer ring if dimensions changed.
    ///
    /// Note: drains any in-flight readbacks before reallocating buffers.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidDimensions { width, height });
        }
        if self.width == width && self.height == height {
            return Ok(());
        }

        // Ensure no staging buffers are actively mapped or in use before dropping them.
        let _ = self.finish_pipelined_renders()?;

        let (target_texture, target_view) = create_target_texture(&self.device, width, height);
        let (staging_ring, bytes_per_row) =
            create_staging_ring(&self.device, width, height, self.staging_ring.len());

        self.target_texture = target_texture;
        self.target_view = target_view;
        self.staging_ring = staging_ring;
        self.width = width;
        self.height = height;
        self.bytes_per_row = bytes_per_row;
        self.write_cursor = 0;
        self.read_cursor = 0;
        self.in_flight_count = 0;
        Ok(())
    }

    /// Renders `scene` directly into an externally owned `wgpu::TextureView`
    /// (format `Rgba8Unorm`, `STORAGE_BINDING` usage) for live `egui_wgpu` viewport embedding.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_texture_view(
        &mut self,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        options: &StageRenderOptions,
    ) -> Result<(), RenderError> {
        self.render_to_texture_view_with_swatches(
            view,
            width,
            height,
            scene,
            onion_skins,
            bitmaps,
            None,
            options,
        )
    }

    /// Same as [`Self::render_to_texture_view`] with explicit swatch resolution.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_texture_view_with_swatches(
        &mut self,
        view: &wgpu::TextureView,
        width: u32,
        height: u32,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        swatches: Option<&HashMap<ColorSwatchId, ColorSwatch>>,
        options: &StageRenderOptions,
    ) -> Result<(), RenderError> {
        if width == 0 || height == 0 {
            return Err(RenderError::InvalidDimensions { width, height });
        }

        let mut view_options = options.clone();
        view_options.target_width = Some(width);
        view_options.target_height = Some(height);

        build_vello_scene_with_swatches(
            &mut self.scene,
            scene,
            onion_skins,
            bitmaps,
            swatches,
            &view_options,
        );

        let params = RenderParams {
            base_color: vello::peniko::Color::TRANSPARENT,
            width,
            height,
            antialiasing_method: self.aa_config,
        };

        self.renderer
            .render_to_texture(&self.device, &self.queue, &self.scene, view, &params)?;

        Ok(())
    }

    /// Submits a frame render to the internal texture and enqueues a copy into the next staging
    /// buffer in the ring.
    ///
    /// If the ring is full (`in_flight_count == staging_ring.len()`), waits for and returns the
    /// oldest completed premultiplied RGBA8 frame before reusing its staging slot, enabling
    /// overlapped GPU->CPU readback (audit A-08).
    pub fn begin_pipelined_render(
        &mut self,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        options: &StageRenderOptions,
    ) -> Result<Option<Vec<u8>>, RenderError> {
        let (w, h) = options.resolved_dimensions(scene);
        self.resize(w, h)?;

        let completed = if self.in_flight_count >= self.staging_ring.len() {
            Some(self.collect_oldest_slot()?)
        } else {
            None
        };

        build_vello_scene_with_swatches(
            &mut self.scene,
            scene,
            onion_skins,
            bitmaps,
            None,
            options,
        );

        let params = RenderParams {
            base_color: vello::peniko::Color::TRANSPARENT,
            width: self.width,
            height: self.height,
            antialiasing_method: self.aa_config,
        };

        self.renderer.render_to_texture(
            &self.device,
            &self.queue,
            &self.scene,
            &self.target_view,
            &params,
        )?;

        let slot_idx = self.write_cursor;
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("celari-render-readback-copy"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.target_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging_ring[slot_idx].buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.bytes_per_row),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(Some(encoder.finish()));

        // Initiate async map immediately so the driver can prepare mapping while later frames run.
        let (tx, rx) = mpsc::channel();
        self.staging_ring[slot_idx]
            .buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
        self.staging_ring[slot_idx].pending_map = Some(rx);

        self.write_cursor = (self.write_cursor + 1) % self.staging_ring.len();
        self.in_flight_count += 1;

        Ok(completed)
    }

    /// Drains and returns all remaining in-flight pipelined frames in submission order.
    pub fn finish_pipelined_renders(&mut self) -> Result<Vec<Vec<u8>>, RenderError> {
        let mut frames = Vec::with_capacity(self.in_flight_count);
        while self.in_flight_count > 0 {
            frames.push(self.collect_oldest_slot()?);
        }
        Ok(frames)
    }

    /// Renders a single frame synchronously to premultiplied RGBA8 bytes (`width * height * 4`).
    ///
    /// Uses the staging buffer ring internally and flushes any prior pipelined frame first so the
    /// returned buffer strictly corresponds to `scene`.
    pub fn render_to_rgba8(
        &mut self,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        options: &StageRenderOptions,
    ) -> Result<Vec<u8>, RenderError> {
        let _ = self.finish_pipelined_renders()?;
        let _ = self.begin_pipelined_render(scene, onion_skins, bitmaps, options)?;
        self.collect_oldest_slot()
    }

    /// Renders a single frame and converts the readback buffer to straight-alpha RGBA8.
    pub fn render_to_straight_rgba8(
        &mut self,
        scene: &EvaluatedScene,
        onion_skins: Option<&[OnionSkinGhost]>,
        bitmaps: Option<&dyn BitmapLookup>,
        options: &StageRenderOptions,
    ) -> Result<Vec<u8>, RenderError> {
        let mut buf = self.render_to_rgba8(scene, onion_skins, bitmaps, options)?;
        pixel_ops::unpremultiply_rgba8(&mut buf);
        Ok(buf)
    }

    fn collect_oldest_slot(&mut self) -> Result<Vec<u8>, RenderError> {
        let slot_idx = self.read_cursor;
        let rx = self.staging_ring[slot_idx]
            .pending_map
            .take()
            .expect("in_flight_count > 0 implies pending_map exists");

        loop {
            match rx.try_recv() {
                Ok(res) => {
                    res?;
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.device.poll(wgpu::PollType::wait_indefinitely())?;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(RenderError::ChannelClosed);
                }
            }
        }

        let unpadded_row = (self.width * 4) as usize;
        let padded_row = self.bytes_per_row as usize;
        let total_len = unpadded_row * self.height as usize;
        let mut out = vec![0u8; total_len];

        {
            let slice = self.staging_ring[slot_idx].buffer.slice(..);
            let mapped = slice.get_mapped_range()?;
            if padded_row == unpadded_row {
                out.copy_from_slice(&mapped[..total_len]);
            } else {
                for row in 0..self.height as usize {
                    let src_start = row * padded_row;
                    let dst_start = row * unpadded_row;
                    out[dst_start..dst_start + unpadded_row]
                        .copy_from_slice(&mapped[src_start..src_start + unpadded_row]);
                }
            }
        }
        self.staging_ring[slot_idx].buffer.unmap();

        self.read_cursor = (self.read_cursor + 1) % self.staging_ring.len();
        self.in_flight_count -= 1;

        Ok(out)
    }
}

fn create_target_texture(device: &wgpu::Device, width: u32, height: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("celari-render-target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn create_staging_ring(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    ring_len: usize,
) -> (Vec<StagingSlot>, u32) {
    let unpadded = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let bytes_per_row = unpadded.div_ceil(align) * align;
    let buffer_size = u64::from(bytes_per_row) * u64::from(height);

    let ring = (0..ring_len)
        .map(|idx| StagingSlot {
            buffer: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("celari-render-staging-{idx}")),
                size: buffer_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            pending_map: None,
        })
        .collect();

    (ring, bytes_per_row)
}

fn poll_future_blocking<F: Future>(fut: F) -> F::Output {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut fut = pin!(fut);
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}
