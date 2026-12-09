//! Deterministic CPU rendering (single frame, contact sheet, optional coordinate grid/onion-skin)
//! and headless media export (`png-seq`, `mp4`, `webm`).

use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use celari_audio::{AudioSource, load_audio_source_from_bytes};
use celari_export::{
    ExportBackend, ExportConfig, ExportInputs, ExportResolution, FfmpegSidecarBackend,
    ImageSequenceAudioBackend, VideoFormat, WavBitDepth,
};
use celari_model::elements::Transform2D;
use celari_model::eval_types::{EvaluatedScene, OnionSkinConfig};
use celari_model::ids::{AudioAssetId, BitmapAssetId};
use celari_model::io::AssetStore;
use celari_model::project::{ColorRgba8, Project};
use celari_render::{
    CpuRenderer, StageRenderOptions, composite_over_opaque, image_data_from_dynamic_image,
    unpremultiply_rgba8,
};
use celari_timeline::{evaluate_onion_skin, evaluate_scene};
use peniko::ImageData;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{CliError, CliResult};
use crate::ops::{SceneRef, resolve_scene_index};

/// Decoded in-memory audio and bitmap assets ready to feed into [`ExportInputs`] or [`CpuRenderer`].
pub struct DecodedAssets {
    pub audio: HashMap<AudioAssetId, Arc<dyn AudioSource>>,
    pub bitmaps: HashMap<BitmapAssetId, ImageData>,
}

impl DecodedAssets {
    /// Decodes all embedded audio and bitmap assets in `assets` referenced by `project`.
    pub fn from_asset_store(project: &Project, assets: &AssetStore) -> CliResult<Self> {
        let mut audio = HashMap::with_capacity(assets.audio.len());
        for (&id, bytes) in &assets.audio {
            let ext = project
                .library
                .audio_assets
                .get(&id)
                .map(|m| m.format.as_str());
            let source = load_audio_source_from_bytes(bytes, ext)?;
            audio.insert(id, source);
        }

        let mut bitmaps = HashMap::with_capacity(assets.images.len());
        for (&id, bytes) in &assets.images {
            let img = image::load_from_memory(bytes)?;
            bitmaps.insert(id, image_data_from_dynamic_image(&img));
        }

        Ok(Self { audio, bitmaps })
    }

    /// Creates [`ExportInputs`] borrowing `project` and these decoded assets.
    pub fn as_export_inputs<'a>(&'a self, project: &'a Project) -> ExportInputs<'a> {
        ExportInputs::new(project, &self.audio).with_bitmaps(&self.bitmaps)
    }
}

/// Convenience helper matching `build_export_inputs` for bridging [`AssetStore`] to `celari-export`.
pub fn build_export_inputs(project: &Project, assets: &AssetStore) -> CliResult<DecodedAssets> {
    DecodedAssets::from_asset_store(project, assets)
}

/// Options for rendering a single frame via deterministic [`CpuRenderer`].
#[derive(Debug, Clone)]
pub struct RenderFrameOptions {
    pub scene: Option<SceneRef>,
    pub frame: u32,
    pub scale: f32,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub transparent: bool,
    pub onion_skin: bool,
    pub grid: bool,
}

impl Default for RenderFrameOptions {
    fn default() -> Self {
        Self {
            scene: None,
            frame: 0,
            scale: 1.0,
            width: None,
            height: None,
            transparent: false,
            onion_skin: false,
            grid: false,
        }
    }
}

/// JSON report returned after rendering a single frame PNG.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderFrameReport {
    pub output_path: String,
    pub scene_index: usize,
    pub frame: u32,
    pub width: u32,
    pub height: u32,
    pub transparent: bool,
    pub onion_skin: bool,
    pub grid: bool,
}

/// Options for rendering a multi-frame contact sheet PNG.
#[derive(Debug, Clone)]
pub struct ContactSheetOptions {
    pub scene: Option<SceneRef>,
    pub frames: Option<Vec<u32>>,
    pub count: usize,
    pub cols: usize,
    pub thumb_width: u32,
    pub transparent: bool,
    pub grid: bool,
}

impl Default for ContactSheetOptions {
    fn default() -> Self {
        Self {
            scene: None,
            frames: None,
            count: 8,
            cols: 4,
            thumb_width: 480,
            transparent: false,
            grid: false,
        }
    }
}

/// JSON report returned after rendering a contact sheet PNG.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContactSheetReport {
    pub output_path: String,
    pub scene_index: usize,
    pub frames: Vec<u32>,
    pub cols: usize,
    pub rows: usize,
    pub thumb_width: u32,
    pub thumb_height: u32,
    pub sheet_width: u32,
    pub sheet_height: u32,
}

/// Export format selector for [`export_project`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormatKind {
    PngSeq,
    Mp4,
    Webm,
}

/// Options for headless project export (`png-seq`, `mp4`, `webm`).
#[derive(Debug, Clone)]
pub struct ExportOptions {
    pub format: ExportFormatKind,
    pub output_path: PathBuf,
    pub scene: Option<SceneRef>,
    pub frame_range: Option<Range<u32>>,
    pub scale: f32,
    pub transparent: bool,
    pub file_prefix: String,
    pub crf: Option<u8>,
    pub wav_bit_depth: WavBitDepth,
}

impl ExportOptions {
    pub fn new(format: ExportFormatKind, output_path: impl Into<PathBuf>) -> Self {
        Self {
            format,
            output_path: output_path.into(),
            scene: None,
            frame_range: None,
            scale: 1.0,
            transparent: false,
            file_prefix: "celari_export".to_string(),
            crf: None,
            wav_bit_depth: WavBitDepth::Int24,
        }
    }
}

/// JSON summary returned after exporting a project.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportSummary {
    pub format: String,
    pub output_path: String,
    pub generated_files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manifest_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_path: Option<String>,
    pub frames_exported: u32,
    pub width: u32,
    pub height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub audio_sample_rate: u32,
    pub audio_samples_written: u64,
    pub used_gpu: bool,
    pub elapsed_ms: u128,
}

/// Renders a single frame deterministically on CPU into straight-alpha RGBA8 pixels.
pub fn render_frame_to_rgba(
    project: &Project,
    decoded: &DecodedAssets,
    options: &RenderFrameOptions,
) -> CliResult<(usize, u32, u32, Vec<u8>)> {
    let empty_aliases = HashMap::new();
    let scene_idx = resolve_scene_index(project, options.scene.as_ref(), &empty_aliases)?;

    let (width, height) = resolve_render_dimensions(
        project.settings.width,
        project.settings.height,
        options.scale,
        options.width,
        options.height,
    )?;

    let mut evaluated = evaluate_scene(project, scene_idx, options.frame)?;
    apply_resolution_scale(&mut evaluated, width, height);

    let onion_skins = if options.onion_skin {
        let cfg = OnionSkinConfig {
            enabled: true,
            ..OnionSkinConfig::default()
        };
        Some(evaluate_onion_skin(project, scene_idx, options.frame, &cfg)?)
    } else {
        None
    };

    let mut render_opts = StageRenderOptions::export(options.transparent);
    render_opts.target_width = Some(width);
    render_opts.target_height = Some(height);

    let mut cpu = CpuRenderer::new(width, height)?;
    let mut rgba = cpu.render_to_premul_rgba8_with_swatches(
        &evaluated,
        onion_skins.as_deref(),
        Some(&decoded.bitmaps),
        Some(&project.library.swatches),
        &render_opts,
    )?;

    if options.transparent {
        unpremultiply_rgba8(&mut rgba);
    } else {
        composite_over_opaque(&mut rgba, project.settings.background_color);
    }

    if options.grid {
        draw_coordinate_grid(
            &mut rgba,
            width,
            height,
            project.settings.width,
            project.settings.height,
        );
    }

    Ok((scene_idx, width, height, rgba))
}

/// Renders a single frame and writes it to `output_path` as an RGBA8 sRGB PNG.
pub fn render_frame_to_png(
    project: &Project,
    assets: &AssetStore,
    options: &RenderFrameOptions,
    output_path: &Path,
) -> CliResult<RenderFrameReport> {
    let decoded = DecodedAssets::from_asset_store(project, assets)?;
    let (scene_idx, width, height, rgba) = render_frame_to_rgba(project, &decoded, options)?;
    write_rgba8_png(output_path, width, height, &rgba)?;

    Ok(RenderFrameReport {
        output_path: output_path.display().to_string(),
        scene_index: scene_idx,
        frame: options.frame,
        width,
        height,
        transparent: options.transparent,
        onion_skin: options.onion_skin,
        grid: options.grid,
    })
}

/// Renders a single frame into an in-memory PNG byte buffer (convenient for MCP image responses).
pub fn render_frame_to_png_bytes(
    project: &Project,
    assets: &AssetStore,
    options: &RenderFrameOptions,
) -> CliResult<(RenderFrameReport, Vec<u8>)> {
    let decoded = DecodedAssets::from_asset_store(project, assets)?;
    let (scene_idx, width, height, rgba) = render_frame_to_rgba(project, &decoded, options)?;
    let bytes = encode_rgba8_png_bytes(width, height, &rgba)?;
    let report = RenderFrameReport {
        output_path: String::new(),
        scene_index: scene_idx,
        frame: options.frame,
        width,
        height,
        transparent: options.transparent,
        onion_skin: options.onion_skin,
        grid: options.grid,
    };
    Ok((report, bytes))
}

/// Renders a multi-frame contact sheet into an in-memory PNG byte buffer.
pub fn render_contact_sheet_bytes(
    project: &Project,
    assets: &AssetStore,
    options: &ContactSheetOptions,
) -> CliResult<(ContactSheetReport, Vec<u8>)> {
    let empty_aliases = HashMap::new();
    let scene_idx = resolve_scene_index(project, options.scene.as_ref(), &empty_aliases)?;
    let total_frames = project.scenes[scene_idx].timeline.total_frames().max(1);

    let frames = if let Some(ref explicit) = options.frames {
        if explicit.is_empty() {
            return Err(CliError::InvalidArgs(
                "contact sheet --frames list must not be empty".to_string(),
            ));
        }
        explicit.clone()
    } else {
        sample_frames(total_frames, options.count.max(1))
    };

    let cols = options.cols.max(1).min(frames.len());
    let rows = frames.len().div_ceil(cols);

    let thumb_w = options.thumb_width.max(16);
    let stage_w = project.settings.width.max(1);
    let stage_h = project.settings.height.max(1);
    let thumb_h = ((u64::from(thumb_w) * u64::from(stage_h)) / u64::from(stage_w)).max(16) as u32;

    let decoded = DecodedAssets::from_asset_store(project, assets)?;

    let rendered_cells: Vec<Vec<u8>> = frames
        .par_iter()
        .map(|&frame| -> CliResult<Vec<u8>> {
            let fopts = RenderFrameOptions {
                scene: Some(SceneRef::Index(scene_idx)),
                frame,
                scale: 1.0,
                width: Some(thumb_w),
                height: Some(thumb_h),
                transparent: options.transparent,
                onion_skin: false,
                grid: options.grid,
            };
            let (_, _, _, rgba) = render_frame_to_rgba(project, &decoded, &fopts)?;
            Ok(rgba)
        })
        .collect::<CliResult<Vec<_>>>()?;

    let pad = 4u32;
    let sheet_w = cols as u32 * thumb_w + (cols as u32 + 1) * pad;
    let sheet_h = rows as u32 * thumb_h + (rows as u32 + 1) * pad;

    let mut sheet = vec![0u8; (sheet_w as usize) * (sheet_h as usize) * 4];
    // Dark neutral gutter background
    for px in sheet.chunks_exact_mut(4) {
        px[0] = 0x1E;
        px[1] = 0x20;
        px[2] = 0x26;
        px[3] = 0xFF;
    }

    for (idx, cell) in rendered_cells.iter().enumerate() {
        let col = (idx % cols) as u32;
        let row = (idx / cols) as u32;
        let ox = pad + col * (thumb_w + pad);
        let oy = pad + row * (thumb_h + pad);

        for y in 0..thumb_h {
            let src_start = (y as usize) * (thumb_w as usize) * 4;
            let dst_start = (((oy + y) as usize) * (sheet_w as usize) + ox as usize) * 4;
            let row_bytes = (thumb_w as usize) * 4;
            sheet[dst_start..dst_start + row_bytes]
                .copy_from_slice(&cell[src_start..src_start + row_bytes]);
        }
    }

    let bytes = encode_rgba8_png_bytes(sheet_w, sheet_h, &sheet)?;
    let report = ContactSheetReport {
        output_path: String::new(),
        scene_index: scene_idx,
        frames,
        cols,
        rows,
        thumb_width: thumb_w,
        thumb_height: thumb_h,
        sheet_width: sheet_w,
        sheet_height: sheet_h,
    };
    Ok((report, bytes))
}

/// Renders a multi-frame contact sheet and writes it to `output_path`.
pub fn render_contact_sheet(
    project: &Project,
    assets: &AssetStore,
    options: &ContactSheetOptions,
    output_path: &Path,
) -> CliResult<ContactSheetReport> {
    let (mut report, bytes) = render_contact_sheet_bytes(project, assets, options)?;
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output_path, &bytes)?;
    report.output_path = output_path.display().to_string();
    Ok(report)
}

/// Exports a project headlessly using `celari-export` with `prefer_gpu: false` for determinism.
pub fn export_project(
    project: &Project,
    assets: &AssetStore,
    options: &ExportOptions,
) -> CliResult<ExportSummary> {
    let empty_aliases = HashMap::new();
    let scene_idx = resolve_scene_index(project, options.scene.as_ref(), &empty_aliases)?;
    let decoded = DecodedAssets::from_asset_store(project, assets)?;
    let inputs = decoded.as_export_inputs(project);

    let mut cfg = ExportConfig::new(options.output_path.clone());
    cfg.scene_index = scene_idx;
    cfg.frame_range = options.frame_range.clone();
    cfg.resolution = ExportResolution::Scale(options.scale);
    cfg.transparent_background = options.transparent;
    cfg.file_prefix = options.file_prefix.clone();
    cfg.wav_bit_depth = options.wav_bit_depth;
    cfg.crf = options.crf;
    cfg.prefer_gpu = false;

    let report = match options.format {
        ExportFormatKind::PngSeq => {
            let backend = ImageSequenceAudioBackend::new();
            backend.export(&inputs, &cfg, None, &mut |_| {})?
        }
        ExportFormatKind::Mp4 => {
            cfg.video_format = VideoFormat::Mp4H264;
            let backend = FfmpegSidecarBackend::new();
            backend.export(&inputs, &cfg, None, &mut |_| {})?
        }
        ExportFormatKind::Webm => {
            cfg.video_format = VideoFormat::WebmVp9;
            let backend = FfmpegSidecarBackend::new();
            backend.export(&inputs, &cfg, None, &mut |_| {})?
        }
    };

    let format_name = match options.format {
        ExportFormatKind::PngSeq => "png-seq",
        ExportFormatKind::Mp4 => "mp4",
        ExportFormatKind::Webm => "webm",
    };

    Ok(ExportSummary {
        format: format_name.to_string(),
        output_path: report.output_path.display().to_string(),
        generated_files: report
            .generated_files
            .iter()
            .map(|p| p.display().to_string())
            .collect(),
        manifest_path: report.manifest_path.map(|p| p.display().to_string()),
        audio_path: report.audio_path.map(|p| p.display().to_string()),
        frames_exported: report.frames_exported,
        width: report.width,
        height: report.height,
        fps_num: report.fps.num,
        fps_den: report.fps.den,
        audio_sample_rate: report.audio_sample_rate,
        audio_samples_written: report.audio_samples_written,
        used_gpu: report.used_gpu,
        elapsed_ms: report.elapsed.as_millis(),
    })
}

fn resolve_render_dimensions(
    stage_w: u32,
    stage_h: u32,
    scale: f32,
    width_override: Option<u32>,
    height_override: Option<u32>,
) -> CliResult<(u32, u32)> {
    if stage_w == 0 || stage_h == 0 {
        return Err(CliError::InvalidArgs(format!(
            "stage dimensions must be > 0 (got {stage_w}x{stage_h})"
        )));
    }
    match (width_override, height_override) {
        (Some(w), Some(h)) => {
            if w == 0 || h == 0 {
                return Err(CliError::InvalidArgs("render width/height must be > 0".to_string()));
            }
            Ok((w, h))
        }
        (Some(w), None) => {
            if w == 0 {
                return Err(CliError::InvalidArgs("render width must be > 0".to_string()));
            }
            let h = ((u64::from(w) * u64::from(stage_h)) / u64::from(stage_w)).max(1) as u32;
            Ok((w, h))
        }
        (None, Some(h)) => {
            if h == 0 {
                return Err(CliError::InvalidArgs("render height must be > 0".to_string()));
            }
            let w = ((u64::from(h) * u64::from(stage_w)) / u64::from(stage_h)).max(1) as u32;
            Ok((w, h))
        }
        (None, None) => {
            if !scale.is_finite() || scale <= 0.0 {
                return Err(CliError::InvalidArgs(format!(
                    "render scale must be finite and > 0 (got {scale})"
                )));
            }
            let w = ((f64::from(stage_w) * f64::from(scale)).round() as u32).max(1);
            let h = ((f64::from(stage_h) * f64::from(scale)).round() as u32).max(1);
            Ok((w, h))
        }
    }
}

fn apply_resolution_scale(evaluated: &mut EvaluatedScene, target_w: u32, target_h: u32) {
    if target_w != evaluated.width || target_h != evaluated.height {
        let sx = f64::from(target_w) / f64::from(evaluated.width);
        let sy = f64::from(target_h) / f64::from(evaluated.height);
        let scale_affine = Transform2D {
            scale_x: sx,
            scale_y: sy,
            ..Transform2D::IDENTITY
        }
        .to_affine();
        evaluated.camera_transform = scale_affine * evaluated.camera_transform;
    }
}

fn sample_frames(total_frames: u32, count: usize) -> Vec<u32> {
    if total_frames <= 1 || count <= 1 {
        return vec![0];
    }
    let n = count.min(total_frames as usize);
    let last = (total_frames - 1) as f64;
    let mut frames = Vec::with_capacity(n);
    for i in 0..n {
        let f = ((i as f64 / (n - 1) as f64) * last).round() as u32;
        if frames.last().copied() != Some(f) {
            frames.push(f);
        }
    }
    frames
}

/// Draws a subtle stage border, coordinate grid lines (every 100 stage units), center crosshair,
/// and border tick marks directly onto the RGBA8 buffer for AI spatial verification.
fn draw_coordinate_grid(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    stage_w: u32,
    stage_h: u32,
) {
    let w = width as usize;
    let h = height as usize;
    if w < 4 || h < 4 {
        return;
    }

    let blend_px = |buf: &mut [u8], x: usize, y: usize, color: ColorRgba8| {
        if x >= w || y >= h {
            return;
        }
        let idx = (y * w + x) * 4;
        let a = f32::from(color.a) / 255.0;
        let inv = 1.0 - a;
        buf[idx] = (f32::from(buf[idx]) * inv + f32::from(color.r) * a).round() as u8;
        buf[idx + 1] = (f32::from(buf[idx + 1]) * inv + f32::from(color.g) * a).round() as u8;
        buf[idx + 2] = (f32::from(buf[idx + 2]) * inv + f32::from(color.b) * a).round() as u8;
        buf[idx + 3] = buf[idx + 3].max(color.a);
    };

    let minor = ColorRgba8::new(0x4D, 0x8B, 0xE5, 48);
    let major = ColorRgba8::new(0x4D, 0x8B, 0xE5, 96);
    let center_c = ColorRgba8::new(0xE0, 0x5A, 0x6D, 110);
    let border = ColorRgba8::new(0x23, 0x27, 0x30, 140);

    let step = if stage_w.max(stage_h) >= 1000 { 100u32 } else { 50u32 };

    // Vertical grid lines
    let mut sx = step;
    while sx < stage_w {
        let px = ((f64::from(sx) / f64::from(stage_w)) * f64::from(width)).round() as usize;
        let col = if sx % (step * 5) == 0 { major } else { minor };
        for y in 0..h {
            blend_px(rgba, px, y, col);
        }
        // Top & bottom tick marks
        for t in 0..6.min(h) {
            blend_px(rgba, px, t, major);
            blend_px(rgba, px, h - 1 - t, major);
        }
        sx += step;
    }

    // Horizontal grid lines
    let mut sy = step;
    while sy < stage_h {
        let py = ((f64::from(sy) / f64::from(stage_h)) * f64::from(height)).round() as usize;
        let col = if sy % (step * 5) == 0 { major } else { minor };
        for x in 0..w {
            blend_px(rgba, x, py, col);
        }
        for t in 0..6.min(w) {
            blend_px(rgba, t, py, major);
            blend_px(rgba, w - 1 - t, py, major);
        }
        sy += step;
    }

    // Center crosshair
    let cx = w / 2;
    let cy = h / 2;
    for d in 0..16 {
        if cx + d < w {
            blend_px(rgba, cx + d, cy, center_c);
        }
        if cx >= d {
            blend_px(rgba, cx - d, cy, center_c);
        }
        if cy + d < h {
            blend_px(rgba, cx, cy + d, center_c);
        }
        if cy >= d {
            blend_px(rgba, cx, cy - d, center_c);
        }
    }

    // 1px stage border
    for x in 0..w {
        blend_px(rgba, x, 0, border);
        blend_px(rgba, x, h - 1, border);
    }
    for y in 0..h {
        blend_px(rgba, 0, y, border);
        blend_px(rgba, w - 1, y, border);
    }
}

pub fn encode_rgba8_png_bytes(width: u32, height: u32, rgba: &[u8]) -> CliResult<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgba)?;
        writer.finish()?;
    }
    Ok(out)
}

pub fn write_rgba8_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> CliResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(path)?;
    let w = BufWriter::with_capacity(64 * 1024, file);
    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    writer.finish()?;
    Ok(())
}
