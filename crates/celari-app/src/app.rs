//! Root `CelariApp` desktop editor state, `eframe::App` loop, `egui_dock` workspace,
//! audio-driven master clock playback sync, atomic `.clr` save/open, and asset import.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use celari_audio::{
    AudioEngine, AudioSource, TimelineAudioClip, WaveformPeaks, build_audio_source,
    collect_timeline_audio_clips, decode_bytes,
};
use celari_model::elements::{AudioClipPlacement, AudioSyncMode};
use celari_model::eval_types::OnionSkinConfig;
use celari_model::ids::{AudioAssetId, BitmapAssetId};
use celari_model::project::{AudioAssetMeta, BitmapAssetMeta, Project};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer, LayerKind};
use celari_model::{
    AddLayerCommand, AssetStore, CommandHistory, InsertBlankKeyframeCommand, InsertFrameCommand,
    InsertKeyframeCommand, RemoveElementCommand, RemoveFrameCommand, load_project, save_project,
};
use celari_render::image_data_from_rgba8;
use egui::{Color32, CornerRadius, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer};
use peniko::ImageData;

use crate::export_dialog::ExportDialog;
use crate::inspector::InspectorPanel;
use crate::shortcuts::{ShortcutAction, ToolKind, collect_frame_shortcuts};
use crate::stage::StageViewport;
use crate::theme::{ThemeMode, ThemeTokens};
use crate::timeline_ui::TimelinePanel;
use crate::tools::ToolController;

/// Shared snapshot updated for crash-recovery saving inside the panic hook.
pub type RecoverySlot = Arc<Mutex<Option<(Project, AssetStore)>>>;

/// Dockable workspace tabs managed by `egui_dock 0.22`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DockTab {
    Stage,
    Timeline,
}

/// Complete Alpha 1 Celari desktop application state.
pub struct CelariApp {
    pub project: Project,
    pub assets: AssetStore,
    pub history: CommandHistory,
    pub project_path: Option<PathBuf>,
    pub scene_idx: usize,
    pub current_frame: u32,
    pub is_playing: bool,
    pub onion_skin: OnionSkinConfig,
    pub theme_mode: ThemeMode,
    pub focus_mode: bool,
    pub tools: ToolController,
    pub stage: StageViewport,
    pub timeline_panel: TimelinePanel,
    pub inspector_panel: InspectorPanel,
    pub export_dialog: ExportDialog,
    pub audio_engine: AudioEngine,
    pub audio_sources: HashMap<AudioAssetId, Arc<dyn AudioSource>>,
    pub waveforms: HashMap<AudioAssetId, WaveformPeaks>,
    pub bitmaps: HashMap<BitmapAssetId, ImageData>,
    pub dock_state: DockState<DockTab>,
    pub status_message: Option<String>,
    recovery_slot: Option<RecoverySlot>,
    playback_wall_start: Option<(Instant, u32)>,
    theme_applied: Option<ThemeMode>,
}

impl CelariApp {
    /// Initializes `CelariApp` inside `eframe`, attaching GPU viewport rendering if available.
    pub fn new(cc: &eframe::CreationContext<'_>, recovery_slot: Option<RecoverySlot>) -> Self {
        let project = Project::new_default();
        let wgpu_state = cc.wgpu_render_state.as_ref();
        let stage = StageViewport::new(wgpu_state, project.settings.width, project.settings.height);
        let audio_engine = AudioEngine::start_or_headless(&project.settings);

        let mut app = Self::from_parts(project, AssetStore::new(), stage, audio_engine, recovery_slot);
        app.theme_mode.tokens().apply(&cc.egui_ctx);
        app.theme_applied = Some(app.theme_mode);
        app
    }

    /// Creates a completely headless `CelariApp` without a display server or GPU window
    /// (used for `--smoke-test` and unit/integration tests).
    pub fn new_headless() -> Self {
        let project = Project::new_default();
        let stage = StageViewport::new(None, project.settings.width, project.settings.height);
        let audio_engine = AudioEngine::headless(&project.settings);
        Self::from_parts(project, AssetStore::new(), stage, audio_engine, None)
    }

    fn from_parts(
        project: Project,
        assets: AssetStore,
        stage: StageViewport,
        audio_engine: AudioEngine,
        recovery_slot: Option<RecoverySlot>,
    ) -> Self {
        let mut dock_state = DockState::new(vec![DockTab::Stage]);
        dock_state
            .main_surface_mut()
            .split_below(NodeIndex::root(), 0.72, vec![DockTab::Timeline]);

        let app = Self {
            project,
            assets,
            history: CommandHistory::new(),
            project_path: None,
            scene_idx: 0,
            current_frame: 0,
            is_playing: false,
            onion_skin: OnionSkinConfig::default(),
            theme_mode: ThemeMode::GrafitoSuave,
            focus_mode: false,
            tools: ToolController::new(),
            stage,
            timeline_panel: TimelinePanel::new(),
            inspector_panel: InspectorPanel::new(),
            export_dialog: ExportDialog::new(),
            audio_engine,
            audio_sources: HashMap::new(),
            waveforms: HashMap::new(),
            bitmaps: HashMap::new(),
            dock_state,
            status_message: None,
            recovery_slot,
            playback_wall_start: None,
            theme_applied: None,
        };
        app.sync_recovery_snapshot();
        app
    }

    /// Toggles Play/Pause and synchronizes the `AudioEngine` master sample clock.
    pub fn toggle_play(&mut self) {
        if self.is_playing {
            self.pause_playback();
        } else {
            self.start_playback();
        }
    }

    pub fn start_playback(&mut self) {
        let total = self.scene_total_frames().max(1);
        if self.current_frame >= total {
            self.current_frame = 0;
        }
        let _ = self.audio_engine.seek_frame(self.current_frame);
        let _ = self.audio_engine.play();
        self.playback_wall_start = Some((Instant::now(), self.current_frame));
        self.is_playing = true;
    }

    pub fn pause_playback(&mut self) {
        self.is_playing = false;
        self.playback_wall_start = None;
        let _ = self.audio_engine.pause();
    }

    /// Steps to `frame`, triggers click-free `celari-audio` scrubbing, and clamps cleanly.
    pub fn seek_and_scrub(&mut self, frame: u32) {
        self.current_frame = frame;
        let _ = self.audio_engine.scrub_frame(frame);
        if self.is_playing {
            self.playback_wall_start = Some((Instant::now(), frame));
        }
    }

    /// Advances `current_frame` during playback from the audio master clock (`sample_to_frame`),
    /// with wall-clock fallback when running without an audio output hardware device.
    pub fn advance_playback_clock(&mut self) {
        if !self.is_playing {
            return;
        }
        let total = self.scene_total_frames().max(1);

        let next_frame = if self.audio_engine.has_audio_device() {
            let sample = self.audio_engine.current_sample();
            self.project
                .settings
                .fps
                .sample_to_frame(sample, self.project.settings.audio_sample_rate)
        } else if let Some((started_at, start_frame)) = self.playback_wall_start {
            let elapsed = started_at.elapsed().as_secs_f64();
            let delta = (elapsed * self.project.settings.fps.as_f64()).floor() as u32;
            let f = start_frame.saturating_add(delta);
            let _ = self.audio_engine.seek_frame(f);
            f
        } else {
            self.current_frame
        };

        if next_frame >= total {
            if self.timeline_panel.loop_playback {
                self.current_frame = 0;
                let _ = self.audio_engine.seek_frame(0);
                self.playback_wall_start = Some((Instant::now(), 0));
            } else {
                self.current_frame = total - 1;
                self.pause_playback();
            }
        } else {
            self.current_frame = next_frame;
        }
    }

    pub fn scene_total_frames(&self) -> u32 {
        self.project
            .scenes
            .get(self.scene_idx)
            .map(|s| s.timeline.total_frames().max(1))
            .unwrap_or(1)
    }

    /// Dispatches a keyboard `ShortcutAction` cleanly (callable both in UI and headless tests).
    pub fn handle_shortcut(&mut self, action: ShortcutAction) {
        match action {
            ShortcutAction::SelectTool(tool) => {
                if self.tools.is_dragging() {
                    self.tools.cancel_drag(
                        &mut self.project,
                        self.scene_idx,
                        self.timeline_panel.active_layer_idx,
                        self.current_frame,
                    );
                }
                self.tools.active_tool = tool;
            }
            ShortcutAction::PlayPause => self.toggle_play(),
            ShortcutAction::PrevFrame => {
                if self.is_playing {
                    self.pause_playback();
                }
                let prev = self.current_frame.saturating_sub(1);
                self.seek_and_scrub(prev);
            }
            ShortcutAction::NextFrame => {
                if self.is_playing {
                    self.pause_playback();
                }
                let next = self.current_frame.saturating_add(1);
                self.seek_and_scrub(next);
            }
            ShortcutAction::InsertFrame => {
                if let Some((sid, lid)) = self.active_scene_layer_ids() {
                    let _ = self.history.execute(
                        Box::new(InsertFrameCommand::new(sid, lid, self.current_frame)),
                        &mut self.project,
                    );
                }
            }
            ShortcutAction::RemoveFrame => {
                if let Some((sid, lid)) = self.active_scene_layer_ids() {
                    let _ = self.history.execute(
                        Box::new(RemoveFrameCommand::new(sid, lid, self.current_frame)),
                        &mut self.project,
                    );
                }
            }
            ShortcutAction::InsertKeyframe => {
                if let Some((sid, lid)) = self.active_scene_layer_ids() {
                    let _ = self.history.execute(
                        Box::new(InsertKeyframeCommand::new(sid, lid, self.current_frame)),
                        &mut self.project,
                    );
                }
            }
            ShortcutAction::InsertBlankKeyframe => {
                if let Some((sid, lid)) = self.active_scene_layer_ids() {
                    let _ = self.history.execute(
                        Box::new(InsertBlankKeyframeCommand::new(
                            sid,
                            lid,
                            self.current_frame,
                        )),
                        &mut self.project,
                    );
                }
            }
            ShortcutAction::ConvertToSymbol => {
                if !self.tools.selected_ids.is_empty() {
                    let count = self.project.library.symbols.len() + 1;
                    self.inspector_panel.symbol_name_buf = format!("Simbolo_{count}");
                    self.inspector_panel.symbol_modal_open = true;
                }
            }
            ShortcutAction::ToggleOnionSkin => {
                self.onion_skin.enabled = !self.onion_skin.enabled;
            }
            ShortcutAction::ToggleFocusMode => {
                self.focus_mode = !self.focus_mode;
            }
            ShortcutAction::Undo => {
                if self.history.undo(&mut self.project).is_ok() {
                    self.sync_audio_tracks();
                }
            }
            ShortcutAction::Redo => {
                if self.history.redo(&mut self.project).is_ok() {
                    self.sync_audio_tracks();
                }
            }
            ShortcutAction::SaveProject => {
                self.save_dialog_or_current();
            }
            ShortcutAction::OpenProject => {
                self.open_project_dialog();
            }
            ShortcutAction::NewProject => {
                self.new_project();
            }
            ShortcutAction::DeleteSelection => {
                if let Some((sid, lid)) = self.active_scene_layer_ids() {
                    let ids = std::mem::take(&mut self.tools.selected_ids);
                    for id in ids {
                        let _ = self.history.execute(
                            Box::new(RemoveElementCommand::new(
                                sid,
                                lid,
                                self.current_frame,
                                id,
                            )),
                            &mut self.project,
                        );
                    }
                }
            }
        }
        self.sync_recovery_snapshot();
    }

    pub fn new_project(&mut self) {
        self.pause_playback();
        self.project = Project::new_default();
        self.assets = AssetStore::new();
        self.history.clear();
        self.project_path = None;
        self.scene_idx = 0;
        self.current_frame = 0;
        self.timeline_panel.active_layer_idx = 0;
        self.tools.clear_selection();
        self.audio_sources.clear();
        self.waveforms.clear();
        self.bitmaps.clear();
        self.stage.has_fitted_initially = false;
        self.sync_audio_tracks();
        self.sync_recovery_snapshot();
        self.status_message = Some("Nuevo proyecto creado".to_string());
    }

    pub fn save_to_path(&mut self, path: &Path) -> Result<(), String> {
        save_project(path, &self.project, &self.assets).map_err(|e| e.to_string())?;
        self.history.mark_saved();
        self.project_path = Some(path.to_path_buf());
        self.sync_recovery_snapshot();
        self.status_message = Some(format!("Guardado en {}", path.display()));
        Ok(())
    }

    pub fn load_from_path(&mut self, path: &Path) -> Result<(), String> {
        self.pause_playback();
        let (project, assets) = load_project(path).map_err(|e| e.to_string())?;
        self.project = project;
        self.assets = assets;
        self.history.clear();
        self.project_path = Some(path.to_path_buf());
        self.scene_idx = 0;
        self.current_frame = 0;
        self.timeline_panel.active_layer_idx = 0;
        self.tools.clear_selection();
        self.stage.has_fitted_initially = false;
        self.rebuild_runtime_caches();
        self.sync_audio_tracks();
        self.sync_recovery_snapshot();
        self.status_message = Some(format!("Abierto {}", path.display()));
        Ok(())
    }

    pub fn save_dialog_or_current(&mut self) {
        if let Some(path) = self.project_path.clone() {
            if let Err(err) = self.save_to_path(&path) {
                self.status_message = Some(format!("Error al guardar: {err}"));
            }
        } else {
            self.save_as_dialog();
        }
    }

    pub fn save_as_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Guardar proyecto Celari")
            .add_filter("Proyecto Celari", &["clr"])
            .set_file_name("proyecto.clr")
            .save_file()
        {
            let target = if path.extension().is_none() {
                path.with_extension("clr")
            } else {
                path
            };
            if let Err(err) = self.save_to_path(&target) {
                self.status_message = Some(format!("Error al guardar: {err}"));
            }
        }
    }

    pub fn open_project_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Abrir proyecto Celari")
            .add_filter("Proyecto Celari", &["clr"])
            .pick_file()
            && let Err(err) = self.load_from_path(&path)
        {
            self.status_message = Some(format!("Error al abrir: {err}"));
        }
    }

    /// Decodes an audio file (WAV/MP3/OGG/FLAC) via `celari-audio`, adds it to `Library`,
    /// creates/updates an `Audio` layer at `current_frame`, and loads tracks into `AudioEngine`.
    pub fn import_audio_bytes(
        &mut self,
        name: impl Into<String>,
        ext_hint: Option<&str>,
        raw_bytes: Vec<u8>,
    ) -> Result<AudioAssetId, String> {
        let name = name.into();
        let target_rate = self.project.settings.audio_sample_rate;
        let decoded = celari_audio::decode_bytes_to_rate(&raw_bytes, ext_hint, target_rate)
            .map_err(|e| e.to_string())?;
        let duration_secs = if target_rate > 0 {
            decoded.total_frames as f64 / f64::from(target_rate)
        } else {
            0.0
        };
        let total_samples = decoded.total_frames;
        let channels = decoded.channels;
        let source = build_audio_source(decoded).map_err(|e| e.to_string())?;
        let peaks = WaveformPeaks::from_source(source.as_ref());

        let asset_id = AudioAssetId::new();
        let ext = ext_hint.unwrap_or("bin");
        let meta = AudioAssetMeta {
            id: asset_id,
            name: name.clone(),
            archive_path: format!("assets/audio/{asset_id}.{ext}"),
            format: ext.to_string(),
            sample_rate: target_rate,
            channels,
            total_samples,
            duration_secs,
            folder_id: None,
        };

        self.project.library.audio_assets.insert(asset_id, meta);
        self.assets.audio.insert(asset_id, raw_bytes);
        self.audio_sources.insert(asset_id, source);
        self.waveforms.insert(asset_id, peaks);

        // Place onto a dedicated Audio layer starting at `current_frame`.
        if let Some(scene) = self.project.scenes.get(self.scene_idx) {
            let scene_id = scene.id;
            let frame_span = ((duration_secs * self.project.settings.fps.as_f64()).ceil() as u32)
                .max(1);
            let mut audio_layer = Layer::new_empty(name, LayerKind::Audio);
            let placement = AudioClipPlacement {
                id: celari_model::ClipId::new(),
                asset_id,
                sync_mode: AudioSyncMode::Stream,
                trim_start_samples: 0,
                trim_end_samples: None,
                volume_db: 0.0,
                pan: 0.0,
                fade_in_samples: 0,
                fade_out_samples: 0,
                loop_count: 0,
            };
            audio_layer.keyframes.insert(
                self.current_frame,
                Keyframe {
                    duration: frame_span,
                    content: KeyframeContent::Audio(celari_model::elements::AudioKeyframeContent {
                        clips: vec![placement],
                    }),
                    tween: None,
                    label: None,
                },
            );
            let cmd = AddLayerCommand::new(scene_id, audio_layer, Some(0));
            let _ = self.history.execute(Box::new(cmd), &mut self.project);
        }

        self.sync_audio_tracks();
        self.sync_recovery_snapshot();
        Ok(asset_id)
    }

    pub fn import_audio_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Importar pista de audio")
            .add_filter("Audio", &["wav", "mp3", "ogg", "flac"])
            .pick_file()
        {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "audio".to_string());
            let ext = path
                .extension()
                .map(|s| s.to_string_lossy().to_lowercase());
            match std::fs::read(&path) {
                Ok(bytes) => match self.import_audio_bytes(name.clone(), ext.as_deref(), bytes) {
                    Ok(_) => {
                        self.status_message = Some(format!("Audio importado: {name}"));
                    }
                    Err(err) => {
                        self.status_message = Some(format!("Error decodificando audio: {err}"));
                    }
                },
                Err(err) => {
                    self.status_message = Some(format!("Error leyendo archivo: {err}"));
                }
            }
        }
    }

    pub fn import_bitmap_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Importar imagen (BMP/PPM RGBA)")
            .add_filter("Imágenes sin comprimir", &["bmp", "ppm"])
            .pick_file()
        {
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "bitmap".to_string());
            match std::fs::read(&path) {
                Ok(bytes) => match decode_uncompressed_raster(&bytes) {
                    Ok((w, h, rgba)) => {
                        let id = BitmapAssetId::new();
                        let meta = BitmapAssetMeta {
                            id,
                            name: name.clone(),
                            archive_path: format!("assets/images/{id}.rgba"),
                            format: "rgba8".to_string(),
                            width: w,
                            height: h,
                            folder_id: None,
                        };
                        self.project.library.bitmap_assets.insert(id, meta);
                        self.assets.images.insert(id, bytes);
                        self.bitmaps.insert(id, image_data_from_rgba8(w, h, rgba));
                        self.status_message = Some(format!("Imagen importada: {name} ({w}x{h})"));
                    }
                    Err(err) => {
                        self.status_message = Some(format!("Formato de imagen no soportado: {err}"));
                    }
                },
                Err(err) => {
                    self.status_message = Some(format!("Error leyendo imagen: {err}"));
                }
            }
        }
    }

    /// Rebuilds decoded audio sources, waveform caches, and bitmap textures after loading `.clr`.
    pub fn rebuild_runtime_caches(&mut self) {
        self.audio_sources.clear();
        self.waveforms.clear();
        self.bitmaps.clear();

        let target_rate = self.project.settings.audio_sample_rate;
        for (id, meta) in &self.project.library.audio_assets {
            if let Some(raw) = self.assets.audio.get(id)
                && let Ok(decoded) =
                    decode_bytes(raw, Some(meta.format.as_str())).or_else(|_| {
                        celari_audio::decode_bytes_to_rate(raw, Some(&meta.format), target_rate)
                    })
                && let Ok(source) = build_audio_source(decoded)
            {
                let peaks = WaveformPeaks::from_source(source.as_ref());
                self.audio_sources.insert(*id, source);
                self.waveforms.insert(*id, peaks);
            }
        }

        for (id, _meta) in &self.project.library.bitmap_assets {
            if let Some(raw) = self.assets.images.get(id)
                && let Ok((w, h, rgba)) = decode_uncompressed_raster(raw)
            {
                self.bitmaps.insert(*id, image_data_from_rgba8(w, h, rgba));
            }
        }
    }

    /// Pushes current scene audio placements into the lock-free `AudioEngine`.
    pub fn sync_audio_tracks(&mut self) {
        let Some(scene) = self.project.scenes.get(self.scene_idx) else {
            return;
        };
        let clips = collect_timeline_audio_clips(&scene.timeline);
        let mut pairs: Vec<(TimelineAudioClip, Arc<dyn AudioSource>)> = Vec::new();
        for clip in clips {
            if let Some(src) = self.audio_sources.get(&clip.placement.asset_id) {
                pairs.push((clip, Arc::clone(src)));
            }
        }
        let _ = self.audio_engine.set_clips(&pairs);
    }

    fn active_scene_layer_ids(&self) -> Option<(celari_model::SceneId, celari_model::LayerId)> {
        let scene = self.project.scenes.get(self.scene_idx)?;
        let layer = scene
            .timeline
            .layers
            .get(self.timeline_panel.active_layer_idx)?;
        Some((scene.id, layer.id))
    }

    fn sync_recovery_snapshot(&self) {
        if let Some(slot) = &self.recovery_slot
            && let Ok(mut guard) = slot.try_lock()
        {
            *guard = Some((self.project.clone(), self.assets.clone()));
        }
    }

    fn show_top_bar(&mut self, ui: &mut Ui, tokens: &ThemeTokens) {
        egui::Panel::top("celari_top_bar")
            .exact_size(44.0)
            .frame(
                egui::Frame::NONE
                    .fill(tokens.bg_panel)
                    .stroke(Stroke::new(1.0, tokens.divider_color()))
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    // Brand badge + Project / Scene title
                    egui::Frame::NONE
                        .fill(tokens.bg_elevated)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Celari")
                                    .strong()
                                    .size(13.0)
                                    .color(tokens.accent),
                            );
                        });

                    let dirty_mark = if self.history.is_dirty() { " *" } else { "" };
                    let scene_name = self
                        .project
                        .scenes
                        .get(self.scene_idx)
                        .map(|s| s.name.as_str())
                        .unwrap_or("Escena");
                    ui.label(
                        RichText::new(format!(
                            "{}{} / {scene_name}",
                            self.project.metadata.title, dirty_mark
                        ))
                        .size(13.0)
                        .color(tokens.text_primary),
                    );

                    ui.separator();
                    if ui.button("Nuevo").on_hover_text("Ctrl+N").clicked() {
                        self.new_project();
                    }
                    if ui.button("Abrir").on_hover_text("Ctrl+O").clicked() {
                        self.open_project_dialog();
                    }
                    if ui.button("Guardar").on_hover_text("Ctrl+S").clicked() {
                        self.save_dialog_or_current();
                    }

                    ui.separator();
                    if ui
                        .add_enabled(self.history.can_undo(), egui::Button::new("↶"))
                        .on_hover_text("Deshacer (Ctrl+Z)")
                        .clicked()
                    {
                        self.handle_shortcut(ShortcutAction::Undo);
                    }
                    if ui
                        .add_enabled(self.history.can_redo(), egui::Button::new("↷"))
                        .on_hover_text("Rehacer (Ctrl+Y)")
                        .clicked()
                    {
                        self.handle_shortcut(ShortcutAction::Redo);
                    }

                    if let Some(msg) = &self.status_message {
                        ui.separator();
                        ui.label(
                            RichText::new(msg)
                                .size(11.0)
                                .color(tokens.text_secondary),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let export_btn = egui::Button::new(
                            RichText::new("Exportar")
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(tokens.accent)
                        .corner_radius(CornerRadius::same(6));
                        if ui.add(export_btn).clicked() {
                            self.export_dialog
                                .open_for_project(&self.project, self.scene_idx);
                        }

                        if ui
                            .button(if self.theme_mode == ThemeMode::GrafitoSuave {
                                "☀ Claro"
                            } else {
                                "☾ Grafito"
                            })
                            .on_hover_text(format!(
                                "Tema actual: {} (clic para alternar)",
                                self.theme_mode.label()
                            ))
                            .clicked()
                        {
                            self.theme_mode = self.theme_mode.toggle();
                        }

                        ui.label(
                            RichText::new(if self.stage.is_gpu_active() {
                                "GPU"
                            } else {
                                "CPU"
                            })
                            .monospace()
                            .size(10.5)
                            .color(tokens.text_muted),
                        );

                        if ui
                            .selectable_label(self.focus_mode, "Enfoque")
                            .on_hover_text("Modo Enfoque (Tab)")
                            .clicked()
                        {
                            self.focus_mode = !self.focus_mode;
                        }

                        if ui
                            .selectable_label(self.onion_skin.enabled, "Cebolla")
                            .on_hover_text("Papel Cebolla (Alt+O)")
                            .clicked()
                        {
                            self.onion_skin.enabled = !self.onion_skin.enabled;
                        }

                        ui.separator();
                        if ui.button("Ajustar").clicked() {
                            self.stage.coords.fit_stage(28.0);
                        }
                        if ui.button("+").clicked() {
                            self.stage.coords.set_zoom(self.stage.coords.zoom * 1.25);
                        }
                        let zoom_pct = format!("{:.0}%", self.stage.coords.zoom * 100.0);
                        if ui
                            .button(RichText::new(zoom_pct).monospace().size(11.5))
                            .on_hover_text("Restablecer zoom al 100%")
                            .clicked()
                        {
                            self.stage.coords.reset_100();
                        }
                        if ui.button("-").clicked() {
                            self.stage.coords.set_zoom(self.stage.coords.zoom / 1.25);
                        }
                    });
                });
            });
    }

    fn show_left_toolbar(&mut self, ui: &mut Ui, tokens: &ThemeTokens) {
        egui::Panel::left("celari_left_toolbar")
            .exact_size(52.0)
            .resizable(false)
            .frame(
                egui::Frame::NONE
                    .fill(tokens.bg_panel)
                    .stroke(Stroke::new(1.0, tokens.divider_color()))
                    .inner_margin(egui::Margin::symmetric(6, 8)),
            )
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    for tool in ToolKind::SELECTION_GROUP {
                        self.tool_icon_button(ui, tokens, tool);
                        ui.add_space(4.0);
                    }
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                    for tool in ToolKind::CREATION_GROUP {
                        self.tool_icon_button(ui, tokens, tool);
                        ui.add_space(4.0);
                    }
                });
            });
    }

    fn tool_icon_button(&mut self, ui: &mut Ui, tokens: &ThemeTokens, tool: ToolKind) {
        let active = self.tools.active_tool == tool;
        let size = vec2(36.0, 34.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());

        let bg = if active {
            Color32::from_rgba_unmultiplied(tokens.accent.r(), tokens.accent.g(), tokens.accent.b(), 36)
        } else if response.hovered() {
            tokens.bg_hover
        } else {
            Color32::TRANSPARENT
        };
        let fg = if active {
            tokens.accent
        } else {
            tokens.text_primary
        };

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(6), bg);
        if active {
            painter.rect_stroke(
                rect,
                CornerRadius::same(6),
                Stroke::new(1.0, tokens.accent),
                egui::epaint::StrokeKind::Inside,
            );
        }

        paint_tool_vector_icon(&painter, rect.center(), tool, fg);

        if response.on_hover_text(tool.tooltip()).clicked() {
            self.handle_shortcut(ShortcutAction::SelectTool(tool));
        }
    }
}

impl eframe::App for CelariApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.theme_applied != Some(self.theme_mode) {
            self.theme_mode.tokens().apply(&ctx);
            self.theme_applied = Some(self.theme_mode);
        }

        let tokens = self.theme_mode.tokens();
        let (actions, space_pan_held) = collect_frame_shortcuts(&ctx);
        for action in actions {
            self.handle_shortcut(action);
        }

        self.advance_playback_clock();
        if self.is_playing {
            ctx.request_repaint_after(Duration::from_millis(8));
        }

        // Top bar
        self.show_top_bar(ui, &tokens);

        // Left fixed 52 px toolbar & Right unified 264 px Inspector (hidden in Focus Mode `Tab`)
        if !self.focus_mode {
            self.show_left_toolbar(ui, &tokens);

            egui::Panel::right("celari_right_inspector")
                .default_size(264.0)
                .min_size(220.0)
                .max_size(380.0)
                .frame(
                    egui::Frame::NONE
                        .fill(tokens.bg_panel)
                        .stroke(Stroke::new(1.0, tokens.divider_color()))
                        .inner_margin(egui::Margin::same(8)),
                )
                .show(ui, |ui| {
                    let insp_actions = self.inspector_panel.show(
                        ui,
                        &tokens,
                        &mut self.project,
                        &mut self.history,
                        &mut self.tools,
                        self.scene_idx,
                        self.timeline_panel.active_layer_idx,
                        self.current_frame,
                    );
                    if insp_actions.import_audio {
                        self.import_audio_dialog();
                    }
                    if insp_actions.import_bitmap {
                        self.import_bitmap_dialog();
                    }
                });
        }

        // Central dock area hosting Stage + dockable Timeline (egui_dock 0.22)
        let mut dock_state = std::mem::replace(&mut self.dock_state, DockState::new(Vec::new()));
        let dock_style = tokens.dock_style(ui.style().as_ref());

        let mut timeline_actions = crate::timeline_ui::TimelineUiActions::default();
        let mut stage_modified = false;

        egui::CentralPanel::no_frame().show(ui, |ui| {
            let mut viewer = CelariTabViewer {
                app: self,
                tokens: &tokens,
                space_pan_held,
                timeline_actions: &mut timeline_actions,
                stage_modified: &mut stage_modified,
            };
            DockArea::new(&mut dock_state)
                .style(dock_style)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .show_inside(ui, &mut viewer);
        });

        self.dock_state = dock_state;

        if stage_modified {
            self.sync_recovery_snapshot();
        }
        if timeline_actions.toggle_play {
            self.toggle_play();
        }
        if let Some(frame) = timeline_actions.scrub_to_frame {
            if self.is_playing {
                self.pause_playback();
            }
            self.seek_and_scrub(frame);
        }
        if timeline_actions.request_import_audio {
            self.import_audio_dialog();
        }

        // Background export modal
        self.export_dialog.show(
            &ctx,
            &tokens,
            &self.project,
            self.scene_idx,
            &self.audio_sources,
            &self.bitmaps,
        );
    }
}

struct CelariTabViewer<'a> {
    app: &'a mut CelariApp,
    tokens: &'a ThemeTokens,
    space_pan_held: bool,
    timeline_actions: &'a mut crate::timeline_ui::TimelineUiActions,
    stage_modified: &'a mut bool,
}

impl TabViewer for CelariTabViewer<'_> {
    type Tab = DockTab;

    fn id(&mut self, tab: &mut Self::Tab) -> egui::Id {
        match tab {
            DockTab::Stage => egui::Id::NULL.with("celari_tab_stage"),
            DockTab::Timeline => egui::Id::NULL.with("celari_tab_timeline"),
        }
    }

    fn title(&mut self, tab: &mut Self::Tab) -> egui::WidgetText {
        match tab {
            DockTab::Stage => "Escenario".into(),
            DockTab::Timeline => "Línea de Tiempo".into(),
        }
    }

    fn is_closeable(&self, _tab: &Self::Tab) -> bool {
        false
    }

    fn scroll_bars(&self, _tab: &Self::Tab) -> [bool; 2] {
        [false, false]
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        match tab {
            DockTab::Stage => {
                let changed = self.app.stage.show(
                    ui,
                    self.tokens,
                    &mut self.app.project,
                    &mut self.app.history,
                    &mut self.app.tools,
                    &self.app.bitmaps,
                    self.app.scene_idx,
                    self.app.timeline_panel.active_layer_idx,
                    self.app.current_frame,
                    &self.app.onion_skin,
                    self.space_pan_held,
                    self.app.is_playing,
                );
                *self.stage_modified |= changed;
            }
            DockTab::Timeline => {
                let act = self.app.timeline_panel.show(
                    ui,
                    self.tokens,
                    &mut self.app.project,
                    &mut self.app.history,
                    self.app.scene_idx,
                    &mut self.app.current_frame,
                    self.app.is_playing,
                    &mut self.app.onion_skin,
                    &self.app.waveforms,
                );
                if act.toggle_play {
                    self.timeline_actions.toggle_play = true;
                }
                if act.scrub_to_frame.is_some() {
                    self.timeline_actions.scrub_to_frame = act.scrub_to_frame;
                }
                if act.request_import_audio {
                    self.timeline_actions.request_import_audio = true;
                }
            }
        }
    }
}

/// Draws clean `1.8 px` thin vector icons for the 52 px left toolbar.
fn paint_tool_vector_icon(painter: &egui::Painter, c: egui::Pos2, tool: ToolKind, color: Color32) {
    let s = Stroke::new(1.8, color);
    match tool {
        ToolKind::Selection => {
            let pts = vec![
                pos2(c.x - 5.0, c.y - 7.0),
                pos2(c.x + 6.0, c.y + 1.0),
                pos2(c.x + 1.0, c.y + 2.0),
                pos2(c.x - 2.0, c.y + 7.0),
                pos2(c.x - 5.0, c.y - 7.0),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        ToolKind::Subselection => {
            let pts = vec![
                pos2(c.x - 5.0, c.y - 7.0),
                pos2(c.x + 6.0, c.y + 1.0),
                pos2(c.x + 1.0, c.y + 2.0),
                pos2(c.x - 2.0, c.y + 7.0),
                pos2(c.x - 5.0, c.y - 7.0),
            ];
            painter.add(egui::Shape::line(pts, s));
        }
        ToolKind::FreeTransform => {
            let r = Rect::from_center_size(c, vec2(12.0, 12.0));
            painter.rect_stroke(r, CornerRadius::ZERO, s, egui::epaint::StrokeKind::Middle);
            for pt in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()] {
                painter.circle_filled(pt, 2.0, color);
            }
        }
        ToolKind::Pencil => {
            painter.line_segment([pos2(c.x - 6.0, c.y + 6.0), pos2(c.x + 5.0, c.y - 5.0)], s);
            painter.line_segment([pos2(c.x - 6.0, c.y + 6.0), pos2(c.x - 7.0, c.y + 7.0)], s);
        }
        ToolKind::Brush => {
            let pts = vec![
                pos2(c.x - 6.0, c.y + 4.0),
                pos2(c.x - 1.0, c.y - 4.0),
                pos2(c.x + 5.0, c.y + 3.0),
                pos2(c.x + 7.0, c.y - 3.0),
            ];
            painter.add(egui::Shape::line(pts, Stroke::new(2.4, color)));
        }
        ToolKind::Line => {
            painter.line_segment([pos2(c.x - 7.0, c.y + 6.0), pos2(c.x + 7.0, c.y - 6.0)], s);
        }
        ToolKind::Oval => {
            painter.circle_stroke(c, 6.5, s);
        }
        ToolKind::Rectangle => {
            painter.rect_stroke(
                Rect::from_center_size(c, vec2(13.0, 10.0)),
                CornerRadius::same(1),
                s,
                egui::epaint::StrokeKind::Middle,
            );
        }
        ToolKind::PaintBucket => {
            painter.rect_stroke(
                Rect::from_center_size(pos2(c.x - 1.0, c.y), vec2(9.0, 9.0)),
                CornerRadius::same(1),
                s,
                egui::epaint::StrokeKind::Middle,
            );
            painter.circle_filled(pos2(c.x + 6.0, c.y + 4.0), 2.5, color);
        }
        ToolKind::Eraser => {
            painter.rect_stroke(
                Rect::from_center_size(c, vec2(12.0, 8.0)),
                CornerRadius::same(2),
                s,
                egui::epaint::StrokeKind::Middle,
            );
            painter.line_segment([pos2(c.x, c.y - 4.0), pos2(c.x, c.y + 4.0)], s);
        }
    }
}

/// Minimal pure-Rust decoder for uncompressed PPM (`P6`) and 24/32-bit BMP bitmaps.
fn decode_uncompressed_raster(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if bytes.starts_with(b"BM") && bytes.len() >= 54 {
        let data_offset = u32::from_le_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as usize;
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        let bpp = u16::from_le_bytes([bytes[28], bytes[29]]);
        let compression = u32::from_le_bytes([bytes[30], bytes[31], bytes[32], bytes[33]]);
        if compression != 0 || w <= 0 || h == 0 || (bpp != 24 && bpp != 32) {
            return Err("solo BMP sin comprimir de 24 o 32 bits".to_string());
        }
        let width = w as u32;
        let height = h.unsigned_abs();
        let top_down = h < 0;
        let bytes_per_px = (bpp / 8) as usize;
        let row_stride = ((width as usize * bytes_per_px) + 3) & !3;
        if data_offset + row_stride * height as usize > bytes.len() {
            return Err("archivo BMP truncado".to_string());
        }
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        for row in 0..height as usize {
            let src_row = if top_down {
                row
            } else {
                height as usize - 1 - row
            };
            let row_start = data_offset + src_row * row_stride;
            for col in 0..width as usize {
                let p = row_start + col * bytes_per_px;
                let dst = (row * width as usize + col) * 4;
                rgba[dst] = bytes[p + 2];
                rgba[dst + 1] = bytes[p + 1];
                rgba[dst + 2] = bytes[p];
                rgba[dst + 3] = if bpp == 32 { bytes[p + 3] } else { 255 };
            }
        }
        return Ok((width, height, rgba));
    }

    if bytes.starts_with(b"P6") {
        let mut idx = 2usize;
        let mut tokens_parsed = Vec::new();
        while tokens_parsed.len() < 3 && idx < bytes.len() {
            while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if idx < bytes.len() && bytes[idx] == b'#' {
                while idx < bytes.len() && bytes[idx] != b'\n' {
                    idx += 1;
                }
                continue;
            }
            let start = idx;
            while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if start < idx {
                let s = std::str::from_utf8(&bytes[start..idx]).map_err(|e| e.to_string())?;
                tokens_parsed.push(s.parse::<u32>().map_err(|e| e.to_string())?);
            }
        }
        if tokens_parsed.len() != 3 || idx >= bytes.len() {
            return Err("cabecera PPM inválida".to_string());
        }
        idx += 1; // single whitespace separator
        let (w, h, maxval) = (tokens_parsed[0], tokens_parsed[1], tokens_parsed[2]);
        if maxval != 255 || w == 0 || h == 0 {
            return Err("solo PPM P6 8-bit".to_string());
        }
        let needed = (w * h * 3) as usize;
        if idx + needed > bytes.len() {
            return Err("archivo PPM truncado".to_string());
        }
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for rgb in bytes[idx..idx + needed].chunks_exact(3) {
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        return Ok((w, h, rgba));
    }

    Err("usa archivos BMP (24/32-bit) o PPM (P6)".to_string())
}
