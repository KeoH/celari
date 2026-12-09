//! Background export modal dialog (Single PNG, PNG Sequence + WAV, and MP4 / WebM).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;

use celari_audio::AudioSource;
use celari_export::{
    ExportBackend, ExportCancel, ExportConfig, ExportInputs, ExportPhase, ExportProgress,
    ExportReport, ExportResolution, FfmpegSidecarBackend, ImageSequenceAudioBackend,
    SinglePngBackend, VideoFormat, WavBitDepth,
};
use celari_model::ids::{AudioAssetId, BitmapAssetId};
use celari_model::project::Project;
use egui::{Color32, RichText};
use peniko::ImageData;

use crate::theme::ThemeTokens;

/// Target export format chosen in the modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportModeChoice {
    PngImage,
    PngSequenceWav,
    VideoMp4,
    VideoWebm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportResolutionPreset {
    Scale1x,
    Scale2x,
    Scale4x,
}

#[derive(Debug)]
enum ExportWorkerMessage {
    Progress(ExportProgress),
    Finished(Result<ExportReport, String>),
}

/// State & UI controller for the non-blocking background export modal.
#[derive(Debug)]
pub struct ExportDialog {
    pub open: bool,
    pub mode: ExportModeChoice,
    pub resolution_preset: ExportResolutionPreset,
    pub transparent_background: bool,
    pub wav_bit_depth: WavBitDepth,
    pub file_prefix: String,
    pub output_path: PathBuf,
    pub custom_range: bool,
    pub target_frame: u32,
    pub range_start: u32,
    pub range_end: u32,
    pub crf: u8,
    running: bool,
    cancel: Option<ExportCancel>,
    rx: Option<Receiver<ExportWorkerMessage>>,
    last_progress: Option<ExportProgress>,
    last_report: Option<ExportReport>,
    last_error: Option<String>,
}

impl Default for ExportDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl ExportDialog {
    pub fn new() -> Self {
        Self {
            open: false,
            mode: ExportModeChoice::PngSequenceWav,
            resolution_preset: ExportResolutionPreset::Scale1x,
            transparent_background: true,
            wav_bit_depth: WavBitDepth::Int24,
            file_prefix: "celari_clip".to_string(),
            output_path: PathBuf::from("celari_export"),
            custom_range: false,
            target_frame: 0,
            range_start: 0,
            range_end: 48,
            crf: 18,
            running: false,
            cancel: None,
            rx: None,
            last_progress: None,
            last_report: None,
            last_error: None,
        }
    }

    pub fn open_for_project(&mut self, project: &Project, scene_idx: usize) {
        self.open_for_project_at_frame(project, scene_idx, 0);
    }

    pub fn open_for_project_at_frame(
        &mut self,
        project: &Project,
        scene_idx: usize,
        current_frame: u32,
    ) {
        self.open = true;
        self.last_error = None;
        self.last_report = None;
        let total = project
            .scenes
            .get(scene_idx)
            .map(|s| s.timeline.total_frames().max(1))
            .unwrap_or(1);
        self.target_frame = current_frame;
        self.range_start = 0;
        self.range_end = total;
        if !project.metadata.title.trim().is_empty() {
            let safe: String = project
                .metadata
                .title
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            if !safe.is_empty() {
                self.file_prefix = safe;
            }
        }
    }

    #[allow(dead_code)]
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Polls background export thread progress messages without blocking the UI.
    pub fn poll_worker(&mut self, ctx: &egui::Context) {
        if !self.running {
            return;
        }
        let mut finished = false;
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    ExportWorkerMessage::Progress(p) => {
                        self.last_progress = Some(p);
                    }
                    ExportWorkerMessage::Finished(res) => {
                        finished = true;
                        match res {
                            Ok(report) => {
                                self.last_report = Some(report);
                                self.last_error = None;
                            }
                            Err(err) => {
                                self.last_error = Some(err);
                            }
                        }
                    }
                }
            }
        }
        if finished {
            self.running = false;
            self.rx = None;
            self.cancel = None;
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
        }
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        tokens: &ThemeTokens,
        project: &Project,
        scene_idx: usize,
        audio_assets: &HashMap<AudioAssetId, Arc<dyn AudioSource>>,
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
    ) {
        self.poll_worker(ctx);
        if !self.open {
            return;
        }

        let mut still_open = self.open;
        let mut close_clicked = false;
        egui::Window::new("Exportar Proyecto")
            .open(&mut still_open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .default_width(480.0)
            .max_width(480.0)
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.running, |ui| {
                    ui.label(
                        RichText::new("FORMATO DE SALIDA")
                            .size(11.0)
                            .color(tokens.text_muted),
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(
                            &mut self.mode,
                            ExportModeChoice::PngImage,
                            "Imagen PNG",
                        );
                        ui.selectable_value(
                            &mut self.mode,
                            ExportModeChoice::PngSequenceWav,
                            "Secuencia PNG + WAV",
                        );
                        ui.selectable_value(
                            &mut self.mode,
                            ExportModeChoice::VideoMp4,
                            "Video MP4 (H.264)",
                        );
                        ui.selectable_value(
                            &mut self.mode,
                            ExportModeChoice::VideoWebm,
                            "Video WebM (VP9)",
                        );
                    });

                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("RESOLUCIÓN Y RANGO")
                            .size(11.0)
                            .color(tokens.text_muted),
                    );
                    ui.horizontal(|ui| {
                        ui.selectable_value(
                            &mut self.resolution_preset,
                            ExportResolutionPreset::Scale1x,
                            "1x (Nativa)",
                        );
                        ui.selectable_value(
                            &mut self.resolution_preset,
                            ExportResolutionPreset::Scale2x,
                            "2x (HiDPI)",
                        );
                        ui.selectable_value(
                            &mut self.resolution_preset,
                            ExportResolutionPreset::Scale4x,
                            "4x (Ultra)",
                        );
                    });

                    if self.mode == ExportModeChoice::PngImage {
                        ui.horizontal(|ui| {
                            ui.label("Fotograma:");
                            ui.add(
                                egui::DragValue::new(&mut self.target_frame)
                                    .range(0..=100_000),
                            );
                            ui.label(
                                RichText::new(format!("(#{} en línea de tiempo)", self.target_frame + 1))
                                    .size(11.0)
                                    .color(tokens.text_muted),
                            );
                        });
                    } else {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut self.custom_range, "Rango personalizado");
                            if self.custom_range {
                                ui.add(
                                    egui::DragValue::new(&mut self.range_start).prefix("Inicio: "),
                                );
                                ui.add(
                                    egui::DragValue::new(&mut self.range_end)
                                        .range(self.range_start.saturating_add(1)..=100_000)
                                        .prefix("Fin: "),
                                );
                            }
                        });
                    }

                    ui.add_space(6.0);
                    match self.mode {
                        ExportModeChoice::PngImage => {
                            ui.checkbox(
                                &mut self.transparent_background,
                                "Fondo transparente (PNG RGBA recto)",
                            );
                        }
                        ExportModeChoice::PngSequenceWav => {
                            ui.checkbox(
                                &mut self.transparent_background,
                                "Fondo transparente (PNG RGBA recto)",
                            );
                            ui.horizontal(|ui| {
                                ui.label("Audio WAV:");
                                ui.selectable_value(
                                    &mut self.wav_bit_depth,
                                    WavBitDepth::Int24,
                                    "24-bit PCM",
                                );
                                ui.selectable_value(
                                    &mut self.wav_bit_depth,
                                    WavBitDepth::Float32,
                                    "32-bit Float",
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Prefijo:");
                                ui.text_edit_singleline(&mut self.file_prefix);
                            });
                        }
                        ExportModeChoice::VideoMp4 | ExportModeChoice::VideoWebm => {
                            ui.horizontal(|ui| {
                                ui.label("Calidad CRF:");
                                ui.add(egui::Slider::new(&mut self.crf, 10..=35));
                            });
                        }
                    }

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Destino:");
                        let path_text = self.output_path.display().to_string();
                        ui.label(
                            RichText::new(path_text)
                                .monospace()
                                .color(tokens.text_secondary),
                        );
                        if ui.button("Elegir...").clicked() {
                            self.pick_destination();
                        }
                    });
                });

                ui.separator();

                if let Some(progress) = &self.last_progress {
                    let phase_label = match progress.phase {
                        ExportPhase::PreparingAudio => "Mezclando audio",
                        ExportPhase::RenderingFrames => "Renderizando fotogramas",
                        ExportPhase::EncodingVideo => "Codificando video",
                        ExportPhase::Finalizing => "Finalizando",
                    };
                    ui.label(format!(
                        "{phase_label} ({}/{}) — {}",
                        progress.current_frame, progress.total_frames, progress.message
                    ));
                    ui.add(
                        egui::ProgressBar::new(progress.fraction.clamp(0.0, 1.0))
                            .show_percentage()
                            .animate(self.running),
                    );
                }

                if let Some(report) = &self.last_report {
                    ui.colored_label(
                        tokens.onion_next,
                        format!(
                            "Exportación completada: {} fotogramas ({}x{}) en {:.2}s -> {}",
                            report.frames_exported,
                            report.width,
                            report.height,
                            report.elapsed.as_secs_f32(),
                            report.output_path.display()
                        ),
                    );
                }

                if let Some(err) = &self.last_error {
                    ui.colored_label(Color32::from_rgb(0xE0, 0x5A, 0x6D), format!("Error: {err}"));
                }

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if self.running {
                        if ui.button("Cancelar exportación").clicked()
                            && let Some(cancel) = &self.cancel
                        {
                            cancel.cancel();
                        }
                    } else {
                        let start_btn = egui::Button::new(
                            RichText::new("Iniciar Exportación").color(Color32::WHITE),
                        )
                        .fill(tokens.accent);
                        if ui.add(start_btn).clicked() {
                            self.start_export(ctx, project, scene_idx, audio_assets, bitmaps);
                        }
                        if ui.button("Cerrar").clicked() {
                            close_clicked = true;
                        }
                    }
                });
            });

        if close_clicked {
            still_open = false;
        }
        if !self.running {
            self.open = still_open;
        }
    }

    fn pick_destination(&mut self) {
        match self.mode {
            ExportModeChoice::PngImage => {
                let default_name = if self.file_prefix.trim().is_empty() {
                    "celari_export.png".to_string()
                } else {
                    format!("{}.png", self.file_prefix.trim())
                };
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Guardar imagen PNG")
                    .add_filter("Imagen PNG", &["png"])
                    .set_file_name(&default_name)
                    .save_file()
                {
                    self.output_path = file;
                }
            }
            ExportModeChoice::PngSequenceWav => {
                if let Some(dir) = rfd::FileDialog::new()
                    .set_title("Carpeta de exportación PNG + WAV")
                    .pick_folder()
                {
                    self.output_path = dir;
                }
            }
            ExportModeChoice::VideoMp4 => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Guardar video MP4")
                    .add_filter("Video MP4", &["mp4"])
                    .set_file_name("celari_export.mp4")
                    .save_file()
                {
                    self.output_path = file;
                }
            }
            ExportModeChoice::VideoWebm => {
                if let Some(file) = rfd::FileDialog::new()
                    .set_title("Guardar video WebM")
                    .add_filter("Video WebM", &["webm"])
                    .set_file_name("celari_export.webm")
                    .save_file()
                {
                    self.output_path = file;
                }
            }
        }
    }

    fn start_export(
        &mut self,
        ctx: &egui::Context,
        project: &Project,
        scene_idx: usize,
        audio_assets: &HashMap<AudioAssetId, Arc<dyn AudioSource>>,
        bitmaps: &HashMap<BitmapAssetId, ImageData>,
    ) {
        let resolution = match self.resolution_preset {
            ExportResolutionPreset::Scale1x => ExportResolution::Scale(1.0),
            ExportResolutionPreset::Scale2x => ExportResolution::Scale(2.0),
            ExportResolutionPreset::Scale4x => ExportResolution::Scale(4.0),
        };

        let mut output_path = self.output_path.clone();
        match self.mode {
            ExportModeChoice::PngImage => {
                let is_png = output_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("png"));
                if !is_png {
                    output_path.set_extension("png");
                }
            }
            ExportModeChoice::VideoMp4 if output_path.extension().is_none() => {
                output_path.set_extension("mp4");
            }
            ExportModeChoice::VideoWebm if output_path.extension().is_none() => {
                output_path.set_extension("webm");
            }
            _ => {}
        }

        let video_format = match self.mode {
            ExportModeChoice::VideoWebm => VideoFormat::WebmVp9,
            _ => VideoFormat::Mp4H264,
        };

        let frame_range = match self.mode {
            ExportModeChoice::PngImage => Some(self.target_frame..self.target_frame.saturating_add(1)),
            _ => self
                .custom_range
                .then_some(self.range_start..self.range_end.max(self.range_start + 1)),
        };

        let config = ExportConfig {
            output_path,
            scene_index: scene_idx,
            frame_range,
            resolution,
            transparent_background: self.transparent_background,
            file_prefix: self.file_prefix.clone(),
            wav_bit_depth: self.wav_bit_depth,
            video_format,
            crf: Some(self.crf),
            ffmpeg_path: None,
            prefer_gpu: true,
        };

        let mode = self.mode;
        let project_clone = project.clone();
        let audio_clone = audio_assets.clone();
        let bitmaps_clone = bitmaps.clone();

        let cancel = ExportCancel::new();
        let cancel_worker = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let ctx_clone = ctx.clone();

        self.running = true;
        self.cancel = Some(cancel);
        self.rx = Some(rx);
        self.last_report = None;
        self.last_error = None;
        self.last_progress = Some(ExportProgress {
            phase: if mode == ExportModeChoice::PngImage {
                ExportPhase::RenderingFrames
            } else {
                ExportPhase::PreparingAudio
            },
            current_frame: 0,
            total_frames: 1,
            fraction: 0.0,
            message: "Iniciando exportación...".to_string(),
        });

        thread::spawn(move || {
            let inputs = ExportInputs::new(&project_clone, &audio_clone).with_bitmaps(&bitmaps_clone);
            let mut on_progress = |progress: ExportProgress| {
                let _ = tx.send(ExportWorkerMessage::Progress(progress));
                ctx_clone.request_repaint();
            };
            let result = match mode {
                ExportModeChoice::PngImage => SinglePngBackend::new()
                    .export(&inputs, &config, Some(&cancel_worker), &mut on_progress)
                    .map_err(|e| e.to_string()),
                ExportModeChoice::PngSequenceWav => ImageSequenceAudioBackend::new()
                    .export(&inputs, &config, Some(&cancel_worker), &mut on_progress)
                    .map_err(|e| e.to_string()),
                ExportModeChoice::VideoMp4 | ExportModeChoice::VideoWebm => {
                    FfmpegSidecarBackend::new()
                        .export(&inputs, &config, Some(&cancel_worker), &mut on_progress)
                        .map_err(|e| e.to_string())
                }
            };
            let _ = tx.send(ExportWorkerMessage::Finished(result));
            ctx_clone.request_repaint();
        });
    }
}
