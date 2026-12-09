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
use celari_model::elements::{
    AudioClipPlacement, AudioSyncMode, BitmapInstance, ColorEffect, DisplayElement, FillStyle,
    PathElement, SymbolInstance, SymbolPlayback, Transform2D,
};
use celari_model::eval_types::OnionSkinConfig;
use celari_model::ids::{AudioAssetId, BitmapAssetId, ExternalLibraryId, SymbolId};
use celari_model::project::{
    AudioAssetMeta, BitmapAssetMeta, BlendMode, ExternalLibraryRef, Project,
};
use celari_model::timeline::{Keyframe, KeyframeContent, Layer, LayerKind};
use celari_model::{
    AddElementCommand, AddLayerCommand, AddSceneCommand, AssetStore,
    BreakApartSymbolInstanceCommand, Command, CommandHistory, DeleteSceneCommand,
    DuplicateElementsCommand,
    DuplicateSceneCommand, ImportExternalPaletteCommand, ImportExternalSymbolCommand,
    InsertBlankKeyframeCommand, InsertFrameCommand, InsertKeyframeCommand, RemoveElementCommand,
    RemoveFrameCommand, RenameSceneCommand, ReorderSceneCommand, ReplaceKeyframeElementsCommand,
    SyncExternalLibraryCommand, UnlinkSymbolCommand, UpdateDocumentSettingsCommand,
    UpdateShapeStyleCommand, load_project, make_relative_library_path, resolve_library_path,
    save_library_master, save_project,
};
use celari_render::image_data_from_rgba8;
use egui::{
    Color32, CornerRadius, CursorIcon, Rect, ResizeDirection, RichText, Sense, Stroke, Ui,
    ViewportCommand, pos2, vec2,
};
use egui_dock::{DockArea, DockState, NodeIndex, TabViewer};
use peniko::ImageData;

use crate::document_dialog::DocumentSettingsDialog;
use crate::export_dialog::ExportDialog;
use crate::icons::{
    paint_celari_brand_mark, paint_panel_bottom_icon, paint_panel_left_icon,
    paint_panel_right_icon, paint_redo_icon, paint_settings_icon, paint_tool_vector_icon,
    paint_undo_icon, paint_window_close_icon, paint_window_maximize_icon,
    paint_window_minimize_icon, paint_window_restore_icon,
};
use crate::inspector::{
    InspectorPanel, LibraryDragItem, LibraryViewSource, LoadedExternalLibrary,
};
use crate::scene_panel::{ScenePanel, ScenePanelAction};
use crate::shortcuts::{ShortcutAction, ToolKind, collect_frame_shortcuts};
use crate::stage::{StageContextAction, StageViewport};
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
    pub show_toolbar: bool,
    pub show_timeline: bool,
    pub show_properties: bool,
    pub show_library: bool,
    pub settings_open: bool,
    pub tools: ToolController,
    pub stage: StageViewport,
    pub timeline_panel: TimelinePanel,
    pub inspector_panel: InspectorPanel,
    pub scene_panel: ScenePanel,
    pub document_dialog: DocumentSettingsDialog,
    pub export_dialog: ExportDialog,
    pub external_libraries: Vec<LoadedExternalLibrary>,
    pub audio_engine: AudioEngine,
    pub audio_sources: HashMap<AudioAssetId, Arc<dyn AudioSource>>,
    pub waveforms: HashMap<AudioAssetId, WaveformPeaks>,
    pub bitmaps: HashMap<BitmapAssetId, ImageData>,
    pub dock_state: DockState<DockTab>,
    pub status_message: Option<String>,
    pub active_library_drag: Option<LibraryDragItem>,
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
            show_toolbar: true,
            show_timeline: true,
            show_properties: true,
            show_library: true,
            settings_open: false,
            tools: ToolController::new(),
            stage,
            timeline_panel: TimelinePanel::new(),
            inspector_panel: InspectorPanel::new(),
            scene_panel: ScenePanel::new(),
            document_dialog: DocumentSettingsDialog::new(),
            export_dialog: ExportDialog::new(),
            external_libraries: Vec::new(),
            audio_engine,
            audio_sources: HashMap::new(),
            waveforms: HashMap::new(),
            bitmaps: HashMap::new(),
            dock_state,
            status_message: None,
            active_library_drag: None,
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
            ShortcutAction::DuplicateSelection => {
                if !self.tools.selected_ids.is_empty()
                    && let Some((sid, lid)) = self.active_scene_layer_ids()
                {
                    let layer_idx = self.timeline_panel.active_layer_idx;
                    let before_len = self
                        .project
                        .scenes
                        .get(self.scene_idx)
                        .and_then(|s| s.timeline.layers.get(layer_idx))
                        .and_then(|l| l.keyframe_at(self.current_frame))
                        .and_then(|(_, kf)| kf.content.as_vector())
                        .map(|els| els.len())
                        .unwrap_or(0);
                    let cmd = DuplicateElementsCommand::new(
                        sid,
                        lid,
                        self.current_frame,
                        self.tools.selected_ids.clone(),
                        [24.0, 24.0],
                    );
                    if self.history.execute(Box::new(cmd), &mut self.project).is_ok()
                        && let Some(els) = self
                            .project
                            .scenes
                            .get(self.scene_idx)
                            .and_then(|s| s.timeline.layers.get(layer_idx))
                            .and_then(|l| l.keyframe_at(self.current_frame))
                            .and_then(|(_, kf)| kf.content.as_vector())
                        && els.len() > before_len
                    {
                        self.tools.selected_ids =
                            els[before_len..].iter().map(|e| e.id()).collect();
                        self.status_message = Some("Selección duplicada".to_string());
                    }
                }
            }
            ShortcutAction::BreakApartSymbol => {
                if let Some(primary_id) = self.tools.selected_ids.first().copied()
                    && let Some((sid, lid)) = self.active_scene_layer_ids()
                {
                    let cmd = BreakApartSymbolInstanceCommand::new(
                        sid,
                        lid,
                        self.current_frame,
                        primary_id,
                    );
                    if self.history.execute(Box::new(cmd), &mut self.project).is_ok() {
                        self.tools.clear_selection();
                        self.status_message =
                            Some("Símbolo descompuesto en formas editables".to_string());
                    }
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
                    self.clamp_active_scene_and_layer();
                    self.stage.coords.set_stage_size(
                        self.project.settings.width,
                        self.project.settings.height,
                    );
                    self.sync_audio_tracks();
                }
            }
            ShortcutAction::Redo => {
                if self.history.redo(&mut self.project).is_ok() {
                    self.clamp_active_scene_and_layer();
                    self.stage.coords.set_stage_size(
                        self.project.settings.width,
                        self.project.settings.height,
                    );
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
            ShortcutAction::DocumentSettings => {
                self.document_dialog
                    .open_for_project(&self.project, self.stage.clip_to_stage);
            }
            ShortcutAction::ToggleScenesPanel => {
                self.scene_panel.toggle();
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

    /// Executes an action chosen from the Stage right-click context menu.
    pub fn handle_stage_context_action(&mut self, action: StageContextAction) {
        match action {
            StageContextAction::ConvertToSymbol => {
                self.handle_shortcut(ShortcutAction::ConvertToSymbol);
            }
            StageContextAction::DuplicateSelection => {
                self.handle_shortcut(ShortcutAction::DuplicateSelection);
            }
            StageContextAction::BreakApartSymbol => {
                self.handle_shortcut(ShortcutAction::BreakApartSymbol);
            }
            StageContextAction::DeleteSelection => {
                self.handle_shortcut(ShortcutAction::DeleteSelection);
            }
            StageContextAction::SelectTool(tool) => {
                self.handle_shortcut(ShortcutAction::SelectTool(tool));
            }
            StageContextAction::InsertKeyframe => {
                self.handle_shortcut(ShortcutAction::InsertKeyframe);
            }
            StageContextAction::InsertBlankKeyframe => {
                self.handle_shortcut(ShortcutAction::InsertBlankKeyframe);
            }
            StageContextAction::ToggleOnionSkin => {
                self.handle_shortcut(ShortcutAction::ToggleOnionSkin);
            }
            StageContextAction::OpenDocumentSettings => {
                self.document_dialog
                    .open_for_project(&self.project, self.stage.clip_to_stage);
            }
            StageContextAction::FillSelectionWithCurrentColor
            | StageContextAction::ClearSelectionFill => {
                let is_fill = matches!(action, StageContextAction::FillSelectionWithCurrentColor);
                let Some((sid, lid)) = self.active_scene_layer_ids() else {
                    return;
                };
                let layer_idx = self.timeline_panel.active_layer_idx;
                let targets: Vec<(
                    celari_model::ElementId,
                    celari_model::ElementId,
                    Option<celari_model::StrokeStyle>,
                )> = self
                    .project
                    .scenes
                    .get(self.scene_idx)
                    .and_then(|s| s.timeline.layers.get(layer_idx))
                    .and_then(|l| l.keyframe_at(self.current_frame))
                    .and_then(|(_, kf)| kf.content.as_vector())
                    .map(|els| {
                        els.iter()
                            .filter(|e| self.tools.selected_ids.contains(&e.id()))
                            .filter_map(|e| match e {
                                DisplayElement::VectorObject(g) => {
                                    let s = g.shapes.first()?;
                                    Some((g.id, s.id, s.stroke.clone()))
                                }
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let next_fill = is_fill.then_some(FillStyle::Solid(self.tools.settings.fill_color));
                for (gid, sh_id, cur_stroke) in targets {
                    let cmd = UpdateShapeStyleCommand::new(
                        sid,
                        lid,
                        self.current_frame,
                        gid,
                        sh_id,
                        next_fill.clone(),
                        cur_stroke,
                    );
                    let _ = self.history.execute(Box::new(cmd), &mut self.project);
                }
            }
            StageContextAction::CloseSelectedPaths => {
                let Some((sid, lid)) = self.active_scene_layer_ids() else {
                    return;
                };
                let layer_idx = self.timeline_panel.active_layer_idx;
                let Some(mut updated) = self
                    .project
                    .scenes
                    .get(self.scene_idx)
                    .and_then(|s| s.timeline.layers.get(layer_idx))
                    .and_then(|l| l.keyframe_at(self.current_frame))
                    .and_then(|(_, kf)| kf.content.as_vector())
                    .map(|els| els.to_vec())
                else {
                    return;
                };
                let mut changed = false;
                for el in &mut updated {
                    if !self.tools.selected_ids.contains(&el.id()) {
                        continue;
                    }
                    if let DisplayElement::VectorObject(g) = el {
                        for shape in &mut g.shapes {
                            let is_closed = shape
                                .path
                                .elements
                                .iter()
                                .any(|e| matches!(e, PathElement::ClosePath));
                            if !is_closed && shape.path.elements.len() >= 3 {
                                shape.path.elements.push(PathElement::ClosePath);
                                if shape.fill.is_none() && self.tools.settings.use_fill {
                                    shape.fill =
                                        Some(FillStyle::Solid(self.tools.settings.fill_color));
                                }
                                changed = true;
                            }
                        }
                    }
                }
                if changed {
                    let cmd = ReplaceKeyframeElementsCommand::new(
                        sid,
                        lid,
                        self.current_frame,
                        updated,
                    );
                    let _ = self.history.execute(Box::new(cmd), &mut self.project);
                }
            }
            StageContextAction::BringToFront | StageContextAction::SendToBack => {
                let to_front = matches!(action, StageContextAction::BringToFront);
                let Some((sid, lid)) = self.active_scene_layer_ids() else {
                    return;
                };
                let layer_idx = self.timeline_panel.active_layer_idx;
                let Some(els) = self
                    .project
                    .scenes
                    .get(self.scene_idx)
                    .and_then(|s| s.timeline.layers.get(layer_idx))
                    .and_then(|l| l.keyframe_at(self.current_frame))
                    .and_then(|(_, kf)| kf.content.as_vector())
                    .map(|els| els.to_vec())
                else {
                    return;
                };
                let (selected, rest): (Vec<_>, Vec<_>) = els
                    .into_iter()
                    .partition(|e| self.tools.selected_ids.contains(&e.id()));
                if selected.is_empty() || rest.is_empty() {
                    return;
                }
                let reordered = if to_front {
                    let mut v = rest;
                    v.extend(selected);
                    v
                } else {
                    let mut v = selected;
                    v.extend(rest);
                    v
                };
                let cmd =
                    ReplaceKeyframeElementsCommand::new(sid, lid, self.current_frame, reordered);
                let _ = self.history.execute(Box::new(cmd), &mut self.project);
            }
            StageContextAction::InstantiateSymbolAt {
                symbol_id,
                world_pos,
            } => {
                let Some((sid, lid)) = self.active_scene_layer_ids() else {
                    return;
                };
                let sym_name = self
                    .project
                    .library
                    .symbols
                    .get(&symbol_id)
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| "Símbolo".to_string());
                let inst = SymbolInstance {
                    id: celari_model::ElementId::new(),
                    symbol_id,
                    transform: Transform2D {
                        x: world_pos.x,
                        y: world_pos.y,
                        ..Transform2D::IDENTITY
                    },
                    color_effect: ColorEffect::default(),
                    playback: SymbolPlayback::Loop,
                    first_frame: 0,
                    blend_mode: BlendMode::Normal,
                };
                let inst_id = inst.id;
                let cmd = AddElementCommand::new(
                    sid,
                    lid,
                    self.current_frame,
                    DisplayElement::SymbolInstance(inst),
                );
                if self.history.execute(Box::new(cmd), &mut self.project).is_ok() {
                    self.tools.select_only(inst_id);
                    self.tools.active_tool = ToolKind::Selection;
                    self.status_message = Some(format!("Instancia de '{sym_name}' colocada"));
                }
            }
        }
        self.sync_recovery_snapshot();
    }

    /// Places a Library item (Symbol or Bitmap) dropped onto the Stage at `world_pos`.
    pub fn drop_library_item_at(&mut self, item: LibraryDragItem, world_pos: kurbo::Point) {
        match item {
            LibraryDragItem::Symbol { symbol_id, .. } => {
                self.handle_stage_context_action(StageContextAction::InstantiateSymbolAt {
                    symbol_id,
                    world_pos,
                });
            }
            LibraryDragItem::Bitmap {
                asset_id,
                name,
                width,
                height,
                ..
            } => {
                let Some((sid, lid)) = self.active_scene_layer_ids() else {
                    return;
                };
                let bmp = BitmapInstance {
                    id: celari_model::ElementId::new(),
                    asset_id,
                    transform: Transform2D {
                        x: world_pos.x - f64::from(width) * 0.5,
                        y: world_pos.y - f64::from(height) * 0.5,
                        ..Transform2D::IDENTITY
                    },
                    color_effect: ColorEffect::default(),
                    blend_mode: BlendMode::Normal,
                };
                let bmp_id = bmp.id;
                let cmd = AddElementCommand::new(
                    sid,
                    lid,
                    self.current_frame,
                    DisplayElement::BitmapInstance(bmp),
                );
                if self.history.execute(Box::new(cmd), &mut self.project).is_ok() {
                    self.tools.select_only(bmp_id);
                    self.tools.active_tool = ToolKind::Selection;
                    self.status_message = Some(format!("Imagen '{name}' colocada en el escenario"));
                }
                self.sync_recovery_snapshot();
            }
        }
    }

    fn clamp_active_scene_and_layer(&mut self) {
        let max_scene = self.project.scenes.len().saturating_sub(1);
        if self.scene_idx > max_scene {
            self.scene_idx = max_scene;
        }
        let max_layer = self
            .project
            .scenes
            .get(self.scene_idx)
            .map(|s| s.timeline.layers.len().saturating_sub(1))
            .unwrap_or(0);
        if self.timeline_panel.active_layer_idx > max_layer {
            self.timeline_panel.active_layer_idx = max_layer;
        }
    }

    /// Executes a Scene Manager / Edit Bar action (switch, add, duplicate, rename, reorder, delete).
    pub fn handle_scene_action(&mut self, action: ScenePanelAction) {
        self.pause_playback();
        self.tools.clear_selection();

        match action {
            ScenePanelAction::SelectScene(idx) => {
                if idx < self.project.scenes.len() {
                    self.scene_idx = idx;
                    self.current_frame = 0;
                    self.timeline_panel.active_layer_idx = 0;
                    self.sync_audio_tracks();
                    self.status_message = Some(format!(
                        "Escena activa: {}",
                        self.project.scenes[idx].name
                    ));
                }
            }
            ScenePanelAction::AddScene => {
                let mut n = self.project.scenes.len() + 1;
                let mut name = format!("Escena {n}");
                while self.project.scenes.iter().any(|s| s.name == name) {
                    n += 1;
                    name = format!("Escena {n}");
                }
                let insert_at = self.scene_idx + 1;
                let cmd = AddSceneCommand::new(name.clone(), insert_at);
                if self.history.execute(Box::new(cmd), &mut self.project).is_ok() {
                    self.scene_idx = insert_at.min(self.project.scenes.len().saturating_sub(1));
                    self.current_frame = 0;
                    self.timeline_panel.active_layer_idx = 0;
                    self.sync_audio_tracks();
                    self.sync_recovery_snapshot();
                    self.status_message = Some(format!("Escena '{name}' creada"));
                }
            }
            ScenePanelAction::DuplicateScene(src_idx) => {
                if let Some(src) = self.project.scenes.get(src_idx) {
                    let base = src.name.clone();
                    let mut copy_name = format!("{base} (copia)");
                    let mut k = 2usize;
                    while self.project.scenes.iter().any(|s| s.name == copy_name) {
                        copy_name = format!("{base} (copia {k})");
                        k += 1;
                    }
                    let cmd = DuplicateSceneCommand::new(src_idx, copy_name.clone());
                    if self.history.execute(Box::new(cmd), &mut self.project).is_ok() {
                        self.scene_idx = (src_idx + 1).min(self.project.scenes.len().saturating_sub(1));
                        self.current_frame = 0;
                        self.timeline_panel.active_layer_idx = 0;
                        self.sync_audio_tracks();
                        self.sync_recovery_snapshot();
                        self.status_message = Some(format!("Escena '{copy_name}' duplicada"));
                    }
                }
            }
            ScenePanelAction::DeleteScene(idx) => {
                if self.project.scenes.len() <= 1 {
                    self.status_message = Some("No se puede eliminar la única escena".to_string());
                    return;
                }
                let removed_name = self
                    .project
                    .scenes
                    .get(idx)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                let cmd = DeleteSceneCommand::new(idx);
                if self.history.execute(Box::new(cmd), &mut self.project).is_ok() {
                    if self.scene_idx >= self.project.scenes.len() {
                        self.scene_idx = self.project.scenes.len().saturating_sub(1);
                    }
                    self.current_frame = 0;
                    self.clamp_active_scene_and_layer();
                    self.sync_audio_tracks();
                    self.sync_recovery_snapshot();
                    self.status_message = Some(format!("Escena '{removed_name}' eliminada"));
                }
            }
            ScenePanelAction::RenameScene { index, new_name } => {
                let cmd = RenameSceneCommand::new(index, new_name.clone());
                if self.history.execute(Box::new(cmd), &mut self.project).is_ok() {
                    self.sync_recovery_snapshot();
                    self.status_message = Some(format!("Escena renombrada a '{new_name}'"));
                }
            }
            ScenePanelAction::ReorderScene { from, to } => {
                let cmd = ReorderSceneCommand::new(from, to);
                if self.history.execute(Box::new(cmd), &mut self.project).is_ok() {
                    if self.scene_idx == from {
                        self.scene_idx = to;
                    } else if from < self.scene_idx && to >= self.scene_idx {
                        self.scene_idx = self.scene_idx.saturating_sub(1);
                    } else if from > self.scene_idx && to <= self.scene_idx {
                        self.scene_idx = (self.scene_idx + 1).min(self.project.scenes.len() - 1);
                    }
                    self.sync_recovery_snapshot();
                }
            }
        }
    }

    pub fn open_external_library_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Biblioteca o Proyecto Celari", &["clrlib", "clr"])
            .pick_file()
        {
            if let Err(err) = self.open_external_library_from_path(&path) {
                self.status_message = Some(format!("Error al abrir biblioteca externa: {err}"));
            }
        }
    }

    /// Loads a `.clr` or `.clrlib` master library file for browsing and Authortime Sharing.
    pub fn open_external_library_from_path(
        &mut self,
        path: &Path,
    ) -> Result<ExternalLibraryId, String> {
        let (master_project, master_assets) =
            load_project(path).map_err(|e| e.to_string())?;

        let stored_path = make_relative_library_path(self.project_path.as_deref(), path);
        let name = if !master_project.metadata.title.trim().is_empty()
            && master_project.metadata.title != "Untitled"
        {
            master_project.metadata.title.clone()
        } else {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Biblioteca Maestra")
                .to_string()
        };

        // Reuse existing ExternalLibraryId if already registered in project or open list.
        let lib_id = self
            .project
            .library
            .external_libraries
            .iter()
            .find(|l| l.path == stored_path)
            .map(|l| l.id)
            .or_else(|| {
                self.external_libraries
                    .iter()
                    .find(|l| l.stored_path == stored_path || l.resolved_path == path)
                    .map(|l| l.id)
            })
            .unwrap_or_else(ExternalLibraryId::new);

        let mut bitmaps = HashMap::new();
        for (&bmp_id, raw) in &master_assets.images {
            if let Ok((w, h, rgba)) = decode_uncompressed_raster(raw) {
                bitmaps.insert(bmp_id, image_data_from_rgba8(w, h, rgba));
            }
        }

        let loaded = LoadedExternalLibrary {
            id: lib_id,
            name: name.clone(),
            resolved_path: path.to_path_buf(),
            stored_path,
            project: master_project,
            assets: master_assets,
            bitmaps,
        };

        if let Some(existing) = self.external_libraries.iter_mut().find(|l| l.id == lib_id) {
            *existing = loaded;
        } else {
            self.external_libraries.push(loaded);
        }

        self.inspector_panel.active_tab = crate::inspector::InspectorTab::Biblioteca;
        self.inspector_panel.library_source = LibraryViewSource::External(lib_id);
        self.status_message = Some(format!("Biblioteca externa '{name}' abierta"));
        Ok(lib_id)
    }

    pub fn save_library_master_dialog(&mut self) {
        if let Some(mut path) = rfd::FileDialog::new()
            .add_filter("Biblioteca Maestra Celari", &["clrlib"])
            .set_file_name("biblioteca_maestra.clrlib")
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("clrlib");
            }
            if let Err(err) = self.save_library_master_to_path(&path) {
                self.status_message = Some(format!("Error al guardar biblioteca maestra: {err}"));
            }
        }
    }

    pub fn save_library_master_to_path(&mut self, path: &Path) -> Result<(), String> {
        save_library_master(path, &self.project, &self.assets).map_err(|e| e.to_string())?;
        self.status_message = Some(format!("Biblioteca maestra guardada en {}", path.display()));
        Ok(())
    }

    /// Imports a symbol (and its nested dependencies) from an opened external master library.
    pub fn import_external_symbol(
        &mut self,
        lib_id: ExternalLibraryId,
        source_symbol_id: SymbolId,
        linked: bool,
        instantiate: bool,
    ) -> Result<SymbolId, String> {
        let ext = self
            .external_libraries
            .iter()
            .find(|l| l.id == lib_id)
            .ok_or_else(|| "Biblioteca externa no encontrada".to_string())?;
        let lib_ref = ExternalLibraryRef {
            id: ext.id,
            name: ext.name.clone(),
            path: ext.stored_path.clone(),
        };
        let master_library = ext.project.library.clone();
        let master_images = ext.assets.images.clone();

        let mut cmd = ImportExternalSymbolCommand::new(
            lib_ref,
            master_library,
            source_symbol_id,
            linked,
        );
        cmd.execute(&mut self.project)
            .map_err(|e| e.to_string())?;
        let report = cmd.report.clone();
        // Undo the temporary direct execute and run through CommandHistory so Ctrl+Z works cleanly.
        let _ = cmd.undo(&mut self.project);
        self.history
            .execute(Box::new(cmd), &mut self.project)
            .map_err(|e| e.to_string())?;

        // Copy raw bytes & decode any newly imported bitmap dependencies.
        for bmp_id in &report.imported_bitmap_ids {
            if let Some(raw) = master_images.get(bmp_id) {
                self.assets.images.insert(*bmp_id, raw.clone());
                if let Ok((w, h, rgba)) = decode_uncompressed_raster(raw) {
                    self.bitmaps
                        .insert(*bmp_id, image_data_from_rgba8(w, h, rgba));
                }
            }
        }

        let local_sym_id = report
            .resolved_root_symbol_id
            .ok_or_else(|| "No se pudo resolver el símbolo importado".to_string())?;
        let sym_name = self
            .project
            .library
            .symbols
            .get(&local_sym_id)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "Símbolo".to_string());

        if instantiate && let Some((sid, lid)) = self.active_scene_layer_ids() {
            let inst = SymbolInstance {
                id: celari_model::ElementId::new(),
                symbol_id: local_sym_id,
                transform: Transform2D {
                    x: f64::from(self.project.settings.width) * 0.5,
                    y: f64::from(self.project.settings.height) * 0.5,
                    ..Transform2D::IDENTITY
                },
                color_effect: ColorEffect::default(),
                playback: SymbolPlayback::Loop,
                first_frame: 0,
                blend_mode: BlendMode::Normal,
            };
            let inst_id = inst.id;
            let place_cmd = AddElementCommand::new(
                sid,
                lid,
                self.current_frame,
                DisplayElement::SymbolInstance(inst),
            );
            if self
                .history
                .execute(Box::new(place_cmd), &mut self.project)
                .is_ok()
            {
                self.tools.select_only(inst_id);
                self.tools.active_tool = ToolKind::Selection;
            }
        }

        self.sync_recovery_snapshot();
        self.status_message = Some(format!(
            "Símbolo '{sym_name}' importado ({} símbolos, {} colores)",
            report.symbols_imported_or_updated, report.swatches_imported_or_updated
        ));
        Ok(local_sym_id)
    }

    /// Imports all color swatches from an opened external master library.
    pub fn import_external_palette(
        &mut self,
        lib_id: ExternalLibraryId,
        linked: bool,
    ) -> Result<usize, String> {
        let ext = self
            .external_libraries
            .iter()
            .find(|l| l.id == lib_id)
            .ok_or_else(|| "Biblioteca externa no encontrada".to_string())?;
        let lib_ref = ExternalLibraryRef {
            id: ext.id,
            name: ext.name.clone(),
            path: ext.stored_path.clone(),
        };
        let count = ext.project.library.swatches.len();
        let cmd = ImportExternalPaletteCommand::new(lib_ref, ext.project.library.clone(), linked);
        self.history
            .execute(Box::new(cmd), &mut self.project)
            .map_err(|e| e.to_string())?;
        self.sync_recovery_snapshot();
        Ok(count)
    }

    /// Reloads referenced master library files from disk and syncs linked symbols & swatches in place.
    pub fn sync_external_libraries(
        &mut self,
        only_symbol_id: Option<SymbolId>,
    ) -> Result<(usize, usize), String> {
        let target_lib_ids: Vec<ExternalLibraryId> = if let Some(sym_id) = only_symbol_id {
            self.project
                .library
                .symbols
                .get(&sym_id)
                .and_then(|s| s.source_link.as_ref())
                .map(|l| vec![l.library_id])
                .unwrap_or_default()
        } else {
            self.project
                .library
                .external_libraries
                .iter()
                .map(|l| l.id)
                .collect()
        };

        let mut total_syms = 0usize;
        let mut total_swatches = 0usize;

        for lib_id in target_lib_ids {
            let Some(lib_ref) = self.project.library.external_library(lib_id).cloned() else {
                continue;
            };
            let resolved = resolve_library_path(self.project_path.as_deref(), &lib_ref.path);
            let (master_project, master_assets) = load_project(&resolved).map_err(|e| {
                format!(
                    "No se pudo leer la biblioteca maestra '{}' ({}): {e}",
                    lib_ref.name,
                    resolved.display()
                )
            })?;

            let mut cmd = SyncExternalLibraryCommand::new(
                lib_id,
                master_project.library.clone(),
                only_symbol_id,
            );
            cmd.execute(&mut self.project).map_err(|e| e.to_string())?;
            let report = cmd.report.clone();
            let _ = cmd.undo(&mut self.project);
            self.history
                .execute(Box::new(cmd), &mut self.project)
                .map_err(|e| e.to_string())?;

            for bmp_id in &report.imported_bitmap_ids {
                if let Some(raw) = master_assets.images.get(bmp_id) {
                    self.assets.images.insert(*bmp_id, raw.clone());
                    if let Ok((w, h, rgba)) = decode_uncompressed_raster(raw) {
                        self.bitmaps
                            .insert(*bmp_id, image_data_from_rgba8(w, h, rgba));
                    }
                }
            }

            // Refresh open external library cache if currently open.
            if let Some(open_lib) = self.external_libraries.iter_mut().find(|l| l.id == lib_id) {
                open_lib.project = master_project;
                open_lib.assets = master_assets;
            }

            total_syms += report.symbols_imported_or_updated;
            total_swatches += report.swatches_imported_or_updated;
        }

        self.sync_recovery_snapshot();
        Ok((total_syms, total_swatches))
    }

    /// Removes the external link on a symbol, making it an independent local copy.
    pub fn unlink_symbol(&mut self, sym_id: SymbolId) {
        let name = self
            .project
            .library
            .symbols
            .get(&sym_id)
            .map(|s| s.name.clone())
            .unwrap_or_default();
        if self
            .history
            .execute(Box::new(UnlinkSymbolCommand::new(sym_id)), &mut self.project)
            .is_ok()
        {
            self.sync_recovery_snapshot();
            self.status_message = Some(format!("Símbolo '{name}' desvinculado (ahora es local)"));
        }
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

    /// Shows or hides the Timeline dock tab cleanly without disturbing the Stage.
    pub fn set_timeline_visible(&mut self, visible: bool) {
        self.show_timeline = visible;
        if visible {
            if self.dock_state.find_tab(&DockTab::Timeline).is_none() {
                if let Some(tab_path) = self.dock_state.find_tab(&DockTab::Stage)
                    && let Some(surface) = self.dock_state.get_surface_mut(tab_path.surface)
                    && let Some(tree) = surface.node_tree_mut()
                {
                    tree.split_below(tab_path.node, 0.72, vec![DockTab::Timeline]);
                    return;
                }
                let mut dock_state = DockState::new(vec![DockTab::Stage]);
                dock_state
                    .main_surface_mut()
                    .split_below(NodeIndex::root(), 0.72, vec![DockTab::Timeline]);
                self.dock_state = dock_state;
            }
        } else if let Some(loc) = self.dock_state.find_tab(&DockTab::Timeline) {
            self.dock_state.remove_tab(loc);
        }
    }

    /// Returns true if either Propiedades or Biblioteca is currently enabled.
    pub fn is_right_panel_visible(&self) -> bool {
        self.show_properties || self.show_library
    }

    /// Toggles the right inspector panel (Propiedades + Biblioteca) as a whole.
    pub fn toggle_right_panel(&mut self) {
        if self.is_right_panel_visible() {
            self.show_properties = false;
            self.show_library = false;
        } else {
            self.show_properties = true;
            self.show_library = true;
        }
    }

    /// Restores all panels and the default Stage + Timeline layout.
    pub fn reset_panel_layout(&mut self) {
        self.focus_mode = false;
        self.show_toolbar = true;
        self.show_properties = true;
        self.show_library = true;
        self.show_timeline = true;
        let mut dock_state = DockState::new(vec![DockTab::Stage]);
        dock_state
            .main_surface_mut()
            .split_below(NodeIndex::root(), 0.72, vec![DockTab::Timeline]);
        self.dock_state = dock_state;
    }

    fn show_top_bar(&mut self, ui: &mut Ui, tokens: &ThemeTokens) {
        let ctx = ui.ctx().clone();
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

        egui::Panel::top("celari_top_bar")
            .exact_size(38.0)
            .frame(
                egui::Frame::NONE
                    .fill(tokens.bg_panel)
                    .stroke(Stroke::new(1.0, tokens.divider_color()))
                    .inner_margin(egui::Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;

                    // 1. Celari brand mark
                    let (brand_rect, brand_resp) =
                        ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                    paint_celari_brand_mark(
                        &ui.painter_at(brand_rect),
                        brand_rect.center(),
                        18.0,
                        tokens,
                    );
                    if brand_resp.on_hover_text("Celari Studio").clicked() {
                        self.settings_open = !self.settings_open;
                    }

                    ui.add_space(4.0);

                    // 2. Classic menu bar items (Archivo, Editar, Ver, Configuración)
                    self.show_menu_bar_items(ui, &ctx, tokens);

                    ui.add_space(4.0);
                    paint_subtle_divider(ui, tokens);
                    ui.add_space(4.0);

                    // 3. Sleek Undo / Redo icon buttons (Antigravity-style)
                    let undo_clicked = titlebar_icon_button(
                        ui,
                        tokens,
                        vec2(26.0, 26.0),
                        self.history.can_undo(),
                        false,
                        "Deshacer (Ctrl+Z)",
                        |painter, center, color| paint_undo_icon(painter, center, color),
                    );
                    if undo_clicked {
                        self.handle_shortcut(ShortcutAction::Undo);
                    }

                    let redo_clicked = titlebar_icon_button(
                        ui,
                        tokens,
                        vec2(26.0, 26.0),
                        self.history.can_redo(),
                        false,
                        "Rehacer (Ctrl+Y)",
                        |painter, center, color| paint_redo_icon(painter, center, color),
                    );
                    if redo_clicked {
                        self.handle_shortcut(ShortcutAction::Redo);
                    }

                    ui.add_space(4.0);
                    paint_subtle_divider(ui, tokens);
                    ui.add_space(4.0);

                    // 3b. Compact Scene Edit Bar (Flash-style quick scene switcher)
                    if let Some(scene_act) = self.scene_panel.show_compact_selector(
                        ui,
                        tokens,
                        &self.project,
                        self.scene_idx,
                    ) {
                        self.handle_scene_action(scene_act);
                    }

                    // 4. Right side controls + center draggable titlebar area
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;

                        // Window controls: Close, Maximize/Restore, Minimize
                        if window_control_button(
                            ui,
                            tokens,
                            true,
                            "Cerrar",
                            paint_window_close_icon,
                        ) {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }

                        if window_control_button(
                            ui,
                            tokens,
                            false,
                            if is_maximized {
                                "Restaurar"
                            } else {
                                "Maximizar"
                            },
                            if is_maximized {
                                paint_window_restore_icon
                            } else {
                                paint_window_maximize_icon
                            },
                        ) {
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                        }

                        if window_control_button(
                            ui,
                            tokens,
                            false,
                            "Minimizar",
                            paint_window_minimize_icon,
                        ) {
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                        }

                        ui.add_space(4.0);
                        paint_subtle_divider(ui, tokens);
                        ui.add_space(4.0);

                        // Settings gear/sliders icon
                        if titlebar_icon_button(
                            ui,
                            tokens,
                            vec2(26.0, 26.0),
                            true,
                            self.settings_open,
                            "Configuración",
                            |painter, center, color| paint_settings_icon(painter, center, color),
                        ) {
                            self.settings_open = !self.settings_open;
                        }

                        // Panel visibility toggles (Right / Bottom / Left — Antigravity-style monochrome)
                        let right_active = !self.focus_mode && self.is_right_panel_visible();
                        if titlebar_panel_toggle_button(
                            ui,
                            tokens,
                            right_active,
                            "Mostrar/ocultar panel derecho (Propiedades y Biblioteca)",
                            |painter, center, color| {
                                paint_panel_right_icon(painter, center, color, right_active);
                            },
                        ) {
                            if self.focus_mode {
                                self.focus_mode = false;
                                self.show_properties = true;
                                self.show_library = true;
                            } else {
                                self.toggle_right_panel();
                            }
                        }

                        let bottom_active = self.show_timeline;
                        if titlebar_panel_toggle_button(
                            ui,
                            tokens,
                            bottom_active,
                            "Mostrar/ocultar Línea de tiempo",
                            |painter, center, color| {
                                paint_panel_bottom_icon(painter, center, color, bottom_active);
                            },
                        ) {
                            self.set_timeline_visible(!self.show_timeline);
                        }

                        let left_active = !self.focus_mode && self.show_toolbar;
                        if titlebar_panel_toggle_button(
                            ui,
                            tokens,
                            left_active,
                            "Mostrar/ocultar barra de herramientas",
                            |painter, center, color| {
                                paint_panel_left_icon(painter, center, color, left_active);
                            },
                        ) {
                            if self.focus_mode {
                                self.focus_mode = false;
                                self.show_toolbar = true;
                            } else {
                                self.show_toolbar = !self.show_toolbar;
                            }
                        }

                        // 5. Center draggable title & status area (fills remaining space)
                        let drag_width = ui.available_width().max(24.0);
                        let (drag_rect, drag_resp) =
                            ui.allocate_exact_size(vec2(drag_width, 28.0), Sense::click_and_drag());

                        if drag_resp.double_clicked() {
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_maximized));
                        } else if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                        }

                        if drag_width >= 90.0 {
                            let scene_name = self
                                .project
                                .scenes
                                .get(self.scene_idx)
                                .map(|s| s.name.as_str())
                                .unwrap_or("Escena");
                            let title_text = if let Some(msg) = &self.status_message {
                                format!(
                                    "{} · {scene_name}  —  {msg}",
                                    self.project.metadata.title
                                )
                            } else {
                                format!("{} · {scene_name}", self.project.metadata.title)
                            };
                            let painter = ui.painter_at(drag_rect);
                            let font = egui::FontId::proportional(12.0);
                            let galley = painter.layout_no_wrap(
                                title_text,
                                font,
                                tokens.text_secondary,
                            );
                            let text_pos = pos2(
                                drag_rect.center().x - galley.size().x * 0.5,
                                drag_rect.center().y - galley.size().y * 0.5,
                            );
                            if self.history.is_dirty() {
                                painter.circle_filled(
                                    pos2(text_pos.x - 8.0, drag_rect.center().y),
                                    3.0,
                                    tokens.accent,
                                );
                            }
                            painter.galley(text_pos, galley, tokens.text_secondary);
                        }
                    });
                });
            });
    }

    fn show_menu_bar_items(&mut self, ui: &mut Ui, ctx: &egui::Context, tokens: &ThemeTokens) {
        ui.spacing_mut().button_padding = vec2(7.0, 3.0);

        // --- ARCHIVO ---
            ui.menu_button(
                RichText::new("Archivo")
                    .size(12.5)
                    .color(tokens.text_primary),
                |ui| {
                    ui.set_min_width(210.0);
                    if menu_row_button(ui, "Nuevo proyecto", "Ctrl+N") {
                        self.new_project();
                        ui.close();
                    }
                    if menu_row_button(ui, "Abrir proyecto...", "Ctrl+O") {
                        self.open_project_dialog();
                        ui.close();
                    }
                    if menu_row_button(ui, "Guardar", "Ctrl+S") {
                        self.save_dialog_or_current();
                        ui.close();
                    }
                    if menu_row_button(ui, "Guardar como...", "") {
                        self.save_as_dialog();
                        ui.close();
                    }
                    ui.separator();
                    if menu_row_button(ui, "Propiedades del documento...", "Ctrl+J") {
                        self.document_dialog
                            .open_for_project(&self.project, self.stage.clip_to_stage);
                        ui.close();
                    }
                    ui.separator();
                    if menu_row_button(ui, "Abrir biblioteca externa...", "") {
                        self.open_external_library_dialog();
                        ui.close();
                    }
                    if menu_row_button(ui, "Guardar biblioteca como maestra...", "") {
                        self.save_library_master_dialog();
                        ui.close();
                    }
                    ui.separator();
                    if menu_row_button(ui, "Importar audio...", "") {
                        self.import_audio_dialog();
                        ui.close();
                    }
                    if menu_row_button(ui, "Importar imagen...", "") {
                        self.import_bitmap_dialog();
                        ui.close();
                    }
                    ui.separator();
                    if menu_row_button(ui, "Exportar...", "") {
                        self.export_dialog.open_for_project_at_frame(
                            &self.project,
                            self.scene_idx,
                            self.current_frame,
                        );
                        ui.close();
                    }
                    ui.separator();
                    if menu_row_button(ui, "Salir", "Alt+F4") {
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                        ui.close();
                    }
                },
            );

            // --- EDITAR ---
            ui.menu_button(
                RichText::new("Editar")
                    .size(12.5)
                    .color(tokens.text_primary),
                |ui| {
                    ui.set_min_width(220.0);
                    if ui
                        .add_enabled(
                            self.history.can_undo(),
                            egui::Button::new("Deshacer").shortcut_text("Ctrl+Z"),
                        )
                        .clicked()
                    {
                        self.handle_shortcut(ShortcutAction::Undo);
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            self.history.can_redo(),
                            egui::Button::new("Rehacer").shortcut_text("Ctrl+Y"),
                        )
                        .clicked()
                    {
                        self.handle_shortcut(ShortcutAction::Redo);
                        ui.close();
                    }
                    ui.separator();
                    let has_sel = !self.tools.selected_ids.is_empty();
                    if ui
                        .add_enabled(
                            has_sel,
                            egui::Button::new("Eliminar selección").shortcut_text("Supr"),
                        )
                        .clicked()
                    {
                        self.handle_shortcut(ShortcutAction::DeleteSelection);
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            has_sel,
                            egui::Button::new("Duplicar selección").shortcut_text("Ctrl+D"),
                        )
                        .clicked()
                    {
                        self.handle_shortcut(ShortcutAction::DuplicateSelection);
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            has_sel,
                            egui::Button::new("Convertir en Símbolo...").shortcut_text("F8"),
                        )
                        .clicked()
                    {
                        self.handle_shortcut(ShortcutAction::ConvertToSymbol);
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            has_sel,
                            egui::Button::new("Romper símbolo").shortcut_text("Ctrl+B"),
                        )
                        .clicked()
                    {
                        self.handle_shortcut(ShortcutAction::BreakApartSymbol);
                        ui.close();
                    }
                    ui.separator();
                    if menu_row_button(ui, "Insertar fotograma", "F5") {
                        self.handle_shortcut(ShortcutAction::InsertFrame);
                        ui.close();
                    }
                    if menu_row_button(ui, "Quitar fotograma", "Shift+F5") {
                        self.handle_shortcut(ShortcutAction::RemoveFrame);
                        ui.close();
                    }
                    if menu_row_button(ui, "Insertar fotograma clave", "F6") {
                        self.handle_shortcut(ShortcutAction::InsertKeyframe);
                        ui.close();
                    }
                    if menu_row_button(ui, "Insertar fotograma clave vacío", "F7") {
                        self.handle_shortcut(ShortcutAction::InsertBlankKeyframe);
                        ui.close();
                    }
                },
            );

            // --- VER ---
            ui.menu_button(
                RichText::new("Ver").size(12.5).color(tokens.text_primary),
                |ui| {
                    ui.set_min_width(230.0);
                    ui.label(
                        RichText::new("Paneles y herramientas")
                            .size(11.0)
                            .color(tokens.text_muted),
                    );
                    if ui
                        .checkbox(&mut self.show_toolbar, "Barra de herramientas")
                        .clicked()
                    {
                        if self.show_toolbar {
                            self.focus_mode = false;
                        }
                    }
                    let mut timeline_vis = self.show_timeline;
                    if ui.checkbox(&mut timeline_vis, "Línea de tiempo").clicked() {
                        self.set_timeline_visible(timeline_vis);
                    }
                    if ui
                        .checkbox(&mut self.show_properties, "Propiedades")
                        .clicked()
                    {
                        if self.show_properties {
                            self.focus_mode = false;
                        }
                    }
                    if ui
                        .checkbox(&mut self.show_library, "Biblioteca")
                        .clicked()
                    {
                        if self.show_library {
                            self.focus_mode = false;
                        }
                    }
                    if ui.button("Restablecer diseño").clicked() {
                        self.reset_panel_layout();
                        ui.close();
                    }

                    ui.separator();
                    ui.checkbox(&mut self.focus_mode, "Modo Enfoque (Tab)");
                    ui.checkbox(&mut self.onion_skin.enabled, "Papel Cebolla (Alt+O)");
                    ui.checkbox(
                        &mut self.stage.clip_to_stage,
                        "Recortar fuera del escenario",
                    );
                    ui.checkbox(&mut self.scene_panel.open, "Escenas (Shift+F2)");
                    ui.menu_button("Ir a escena", |ui| {
                        let count = self.project.scenes.len();
                        if ui
                            .add_enabled(self.scene_idx > 0, egui::Button::new("Escena anterior"))
                            .clicked()
                        {
                            self.handle_scene_action(ScenePanelAction::SelectScene(
                                self.scene_idx - 1,
                            ));
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                self.scene_idx + 1 < count,
                                egui::Button::new("Escena siguiente"),
                            )
                            .clicked()
                        {
                            self.handle_scene_action(ScenePanelAction::SelectScene(
                                self.scene_idx + 1,
                            ));
                            ui.close();
                        }
                        ui.separator();
                        let names: Vec<String> =
                            self.project.scenes.iter().map(|s| s.name.clone()).collect();
                        for (idx, name) in names.into_iter().enumerate() {
                            if ui
                                .selectable_label(idx == self.scene_idx, format!("{}. {name}", idx + 1))
                                .clicked()
                            {
                                self.handle_scene_action(ScenePanelAction::SelectScene(idx));
                                ui.close();
                            }
                        }
                    });

                    ui.separator();
                    if menu_row_button(ui, "Acercar", "+") {
                        self.stage.coords.set_zoom(self.stage.coords.zoom * 1.25);
                        ui.close();
                    }
                    if menu_row_button(ui, "Alejar", "-") {
                        self.stage.coords.set_zoom(self.stage.coords.zoom / 1.25);
                        ui.close();
                    }
                    if menu_row_button(ui, "Zoom al 100%", "") {
                        self.stage.coords.reset_100();
                        ui.close();
                    }
                    if menu_row_button(ui, "Ajustar escenario", "") {
                        self.stage.coords.fit_stage(28.0);
                        ui.close();
                    }
                },
            );

            // --- CONFIGURACIÓN ---
            ui.menu_button(
                RichText::new("Configuración")
                    .size(12.5)
                    .color(tokens.text_primary),
                |ui| {
                    ui.set_min_width(220.0);
                    ui.label(
                        RichText::new("Tema de interfaz")
                            .size(11.0)
                            .color(tokens.text_muted),
                    );
                    if ui
                        .radio_value(
                            &mut self.theme_mode,
                            ThemeMode::GrafitoSuave,
                            "Grafito Suave (Oscuro)",
                        )
                        .clicked()
                    {
                        ui.close();
                    }
                    if ui
                        .radio_value(
                            &mut self.theme_mode,
                            ThemeMode::ModoClaroNeutro,
                            "Modo Claro Neutro (Claro)",
                        )
                        .clicked()
                    {
                        ui.close();
                    }
                    ui.separator();
                    if menu_row_button(ui, "Preferencias...", "") {
                        self.settings_open = true;
                        ui.close();
                    }
                },
            );
    }

    fn show_settings_dialog(&mut self, ctx: &egui::Context, tokens: &ThemeTokens) {
        if !self.settings_open {
            return;
        }
        let mut open = self.settings_open;
        egui::Window::new("Configuración")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .fixed_size(vec2(360.0, 250.0))
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("Apariencia")
                        .strong()
                        .size(13.0)
                        .color(tokens.text_primary),
                );
                ui.add_space(4.0);
                ui.radio_value(
                    &mut self.theme_mode,
                    ThemeMode::GrafitoSuave,
                    "Grafito Suave (Oscuro)",
                );
                ui.radio_value(
                    &mut self.theme_mode,
                    ThemeMode::ModoClaroNeutro,
                    "Modo Claro Neutro (Claro)",
                );

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                ui.label(
                    RichText::new("Paneles visibles")
                        .strong()
                        .size(13.0)
                        .color(tokens.text_primary),
                );
                ui.add_space(4.0);
                ui.checkbox(&mut self.show_toolbar, "Barra de herramientas");
                let mut timeline_vis = self.show_timeline;
                if ui.checkbox(&mut timeline_vis, "Línea de tiempo").clicked() {
                    self.set_timeline_visible(timeline_vis);
                }
                ui.checkbox(&mut self.show_properties, "Propiedades");
                ui.checkbox(&mut self.show_library, "Biblioteca");

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Motor de renderizado:")
                            .size(12.0)
                            .color(tokens.text_secondary),
                    );
                    ui.label(
                        RichText::new(if self.stage.is_gpu_active() {
                            "GPU (wgpu)"
                        } else {
                            "CPU (vello_cpu)"
                        })
                        .monospace()
                        .size(12.0)
                        .color(tokens.accent),
                    );
                });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button("Restablecer diseño").clicked() {
                        self.reset_panel_layout();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cerrar").clicked() {
                            self.settings_open = false;
                        }
                    });
                });
            });
        self.settings_open &= open;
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

    /// Renders one complete frame of the Celari Studio UI into `ui`.
    pub fn show_ui(&mut self, ui: &mut Ui) {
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

        // Handle client-side window edge resizing when using frameless decorations
        handle_window_resize(&ctx, ui.max_rect());

        // Top integrated Antigravity-style titlebar & classic menu bar
        self.show_top_bar(ui, &tokens);

        // Left fixed 52 px toolbar & Right unified 264 px Inspector (hidden in Focus Mode `Tab` or via Ver menu)
        if !self.focus_mode {
            if self.show_toolbar {
                self.show_left_toolbar(ui, &tokens);
            }

            if self.is_right_panel_visible() {
                let show_props = self.show_properties;
                let show_lib = self.show_library;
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
                        let insp_actions = self.inspector_panel.show_with_external_libraries(
                            ui,
                            &tokens,
                            &mut self.project,
                            &mut self.history,
                            &mut self.tools,
                            &self.bitmaps,
                            &self.waveforms,
                            &self.external_libraries,
                            self.scene_idx,
                            self.timeline_panel.active_layer_idx,
                            self.current_frame,
                            show_props,
                            show_lib,
                        );
                        if insp_actions.import_audio {
                            self.import_audio_dialog();
                        }
                        if insp_actions.import_bitmap {
                            self.import_bitmap_dialog();
                        }
                        if insp_actions.open_document_settings {
                            self.document_dialog
                                .open_for_project(&self.project, self.stage.clip_to_stage);
                        }
                        if insp_actions.stage_resized {
                            self.stage.coords.set_stage_size(
                                self.project.settings.width,
                                self.project.settings.height,
                            );
                            self.sync_recovery_snapshot();
                        }
                        if insp_actions.open_external_library {
                            self.open_external_library_dialog();
                        }
                        if insp_actions.save_library_master {
                            self.save_library_master_dialog();
                        }
                        if let Some((lib_id, src_sym_id, linked, instantiate)) =
                            insp_actions.import_external_symbol
                        {
                            match self.import_external_symbol(lib_id, src_sym_id, linked, instantiate)
                            {
                                Ok(_) => {}
                                Err(err) => self.status_message = Some(err),
                            }
                        }
                        if let Some((lib_id, linked)) = insp_actions.import_external_palette {
                            match self.import_external_palette(lib_id, linked) {
                                Ok(n) => {
                                    self.status_message = Some(format!(
                                        "{n} colores importados desde la biblioteca maestra"
                                    ));
                                }
                                Err(err) => self.status_message = Some(err),
                            }
                        }
                        if insp_actions.sync_all_external_libraries {
                            match self.sync_external_libraries(None) {
                                Ok((syms, sws)) => {
                                    self.status_message = Some(format!(
                                        "Sincronizados {syms} símbolos y {sws} colores desde bibliotecas maestras"
                                    ));
                                }
                                Err(err) => self.status_message = Some(err),
                            }
                        }
                        if let Some(sym_id) = insp_actions.sync_single_symbol {
                            match self.sync_external_libraries(Some(sym_id)) {
                                Ok((syms, _)) => {
                                    self.status_message = Some(format!(
                                        "Símbolo sincronizado ({syms} actualizados)"
                                    ));
                                }
                                Err(err) => self.status_message = Some(err),
                            }
                        }
                        if let Some(sym_id) = insp_actions.unlink_symbol {
                            self.unlink_symbol(sym_id);
                        }
                        if let Some(lib_id) = insp_actions.close_external_library {
                            self.external_libraries.retain(|l| l.id != lib_id);
                            self.inspector_panel.library_source = LibraryViewSource::Local;
                        }
                        if let Some(msg) = insp_actions.status_message {
                            self.status_message = Some(msg);
                        }
                        if let Some(drag_item) = insp_actions.start_drag {
                            self.active_library_drag = Some(drag_item);
                        }
                    });
            }
        }

        // Central dock area hosting Stage + dockable Timeline (egui_dock 0.22)
        let mut dock_state = std::mem::replace(&mut self.dock_state, DockState::new(Vec::new()));
        let dock_style = tokens.dock_style(ui.style().as_ref());

        let mut timeline_actions = crate::timeline_ui::TimelineUiActions::default();
        let mut stage_modified = false;
        let mut stage_context_action: Option<StageContextAction> = None;
        let mut dropped_library_at: Option<kurbo::Point> = None;

        egui::CentralPanel::no_frame().show(ui, |ui| {
            let mut viewer = CelariTabViewer {
                app: self,
                tokens: &tokens,
                space_pan_held,
                timeline_actions: &mut timeline_actions,
                stage_modified: &mut stage_modified,
                stage_context_action: &mut stage_context_action,
                dropped_library_at: &mut dropped_library_at,
            };
            DockArea::new(&mut dock_state)
                .style(dock_style)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .show_inside(ui, &mut viewer);
        });

        self.dock_state = dock_state;
        self.show_timeline = self.dock_state.find_tab(&DockTab::Timeline).is_some();

        // Handle Library drag-and-drop preview & completion.
        if let Some(world_pt) = dropped_library_at {
            if let Some(item) = self.active_library_drag.take() {
                self.drop_library_item_at(item, world_pt);
                stage_modified = true;
            }
        } else if let Some(ref drag_item) = self.active_library_drag {
            if ctx.input(|i| i.pointer.primary_released() || !i.pointer.primary_down()) {
                self.active_library_drag = None;
            } else {
                ctx.set_cursor_icon(CursorIcon::Grabbing);
                if let Some(ptr) = ctx.input(|i| i.pointer.latest_pos()) {
                    paint_library_drag_ghost(&ctx, &tokens, drag_item, ptr);
                }
            }
        }

        if let Some(ctx_act) = stage_context_action {
            self.handle_stage_context_action(ctx_act);
            stage_modified = true;
        }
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

        // Settings dialog
        self.show_settings_dialog(&ctx, &tokens);

        // Floating Flash-style Scene Manager panel (Shift+F2)
        if let Some(scene_act) = self.scene_panel.show(&ctx, &tokens, &self.project, self.scene_idx)
        {
            self.handle_scene_action(scene_act);
        }

        // Document properties dialog (Ctrl+J)
        if let Some(apply) = self.document_dialog.show(
            &ctx,
            &tokens,
            &self.project,
            self.scene_idx,
            self.current_frame,
        ) {
            let dims_changed = apply.settings.width != self.project.settings.width
                || apply.settings.height != self.project.settings.height;
            self.stage.clip_to_stage = apply.clip_to_stage;
            let cmd = UpdateDocumentSettingsCommand::new(
                apply.settings,
                apply.metadata,
                apply.anchor,
                apply.scale_content,
            );
            match self.history.execute(Box::new(cmd), &mut self.project) {
                Ok(()) => {
                    self.stage.coords.set_stage_size(
                        self.project.settings.width,
                        self.project.settings.height,
                    );
                    if dims_changed {
                        self.stage.coords.fit_stage(28.0);
                    }
                    self.sync_audio_tracks();
                    self.sync_recovery_snapshot();
                    self.status_message = Some(format!(
                        "Documento actualizado: {}×{} px · {:.2} FPS",
                        self.project.settings.width,
                        self.project.settings.height,
                        self.project.settings.fps.as_f64()
                    ));
                }
                Err(err) => {
                    self.status_message = Some(format!("Error al actualizar documento: {err}"));
                }
            }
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

impl eframe::App for CelariApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show_ui(ui);
    }
}

struct CelariTabViewer<'a> {
    app: &'a mut CelariApp,
    tokens: &'a ThemeTokens,
    space_pan_held: bool,
    timeline_actions: &'a mut crate::timeline_ui::TimelineUiActions,
    stage_modified: &'a mut bool,
    stage_context_action: &'a mut Option<StageContextAction>,
    dropped_library_at: &'a mut Option<kurbo::Point>,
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

    fn is_closeable(&self, tab: &Self::Tab) -> bool {
        matches!(tab, DockTab::Timeline)
    }

    fn scroll_bars(&self, _tab: &Self::Tab) -> [bool; 2] {
        [false, false]
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut Self::Tab) {
        match tab {
            DockTab::Stage => {
                let library_drag_active = self.app.active_library_drag.is_some();
                let res = self.app.stage.show(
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
                    library_drag_active,
                );
                *self.stage_modified |= res.modified;
                if res.context_action.is_some() {
                    *self.stage_context_action = res.context_action;
                }
                if res.dropped_library_at.is_some() {
                    *self.dropped_library_at = res.dropped_library_at;
                }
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

/// Paints a floating thumbnail ghost following the cursor while dragging from Library to Stage.
fn paint_library_drag_ghost(
    ctx: &egui::Context,
    tokens: &ThemeTokens,
    item: &LibraryDragItem,
    cursor: egui::Pos2,
) {
    let (name, tex_id) = match item {
        LibraryDragItem::Symbol { name, tex_id, .. } => (name.as_str(), *tex_id),
        LibraryDragItem::Bitmap { name, tex_id, .. } => (name.as_str(), *tex_id),
    };
    let layer_id = egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::NULL.with("celari_lib_drag_ghost"),
    );
    let painter = ctx.layer_painter(layer_id);
    let card_size = vec2(84.0, 74.0);
    let card_rect = Rect::from_min_size(pos2(cursor.x + 12.0, cursor.y + 12.0), card_size);

    let bg = Color32::from_rgba_unmultiplied(
        tokens.bg_elevated.r(),
        tokens.bg_elevated.g(),
        tokens.bg_elevated.b(),
        232,
    );
    painter.rect_filled(card_rect, CornerRadius::same(8), bg);
    painter.rect_stroke(
        card_rect,
        CornerRadius::same(8),
        Stroke::new(1.5, tokens.accent),
        egui::epaint::StrokeKind::Inside,
    );

    let thumb_rect = Rect::from_min_size(
        pos2(card_rect.left() + 10.0, card_rect.top() + 6.0),
        vec2(64.0, 46.0),
    );
    painter.rect_filled(thumb_rect, CornerRadius::same(4), tokens.bg_canvas);
    if let Some(tid) = tex_id {
        painter.image(
            tid,
            thumb_rect.shrink(1.0),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    }
    painter.text(
        pos2(card_rect.center().x, card_rect.bottom() - 10.0),
        egui::Align2::CENTER_CENTER,
        name,
        egui::FontId::proportional(10.5),
        tokens.text_primary,
    );
}

/// Menu item helper with optional right-aligned shortcut text.
fn menu_row_button(ui: &mut Ui, label: &str, shortcut: &str) -> bool {
    let btn = if shortcut.is_empty() {
        egui::Button::new(label)
    } else {
        egui::Button::new(label).shortcut_text(shortcut)
    };
    ui.add(btn).clicked()
}

/// Paints a subtle 14 px vertical hairline divider inside the integrated titlebar.
fn paint_subtle_divider(ui: &mut Ui, tokens: &ThemeTokens) {
    let (rect, _) = ui.allocate_exact_size(vec2(1.0, 14.0), Sense::hover());
    ui.painter_at(rect).line_segment(
        [rect.center_top(), rect.center_bottom()],
        Stroke::new(1.0, tokens.divider_color()),
    );
}

/// Monochrome Antigravity-style panel layout toggle button (no heavy orange background box).
fn titlebar_panel_toggle_button(
    ui: &mut Ui,
    tokens: &ThemeTokens,
    active: bool,
    tooltip: &str,
    paint: impl FnOnce(&egui::Painter, egui::Pos2, Color32),
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    let hovered = resp.hovered();

    let bg = if hovered {
        tokens.bg_hover
    } else {
        Color32::TRANSPARENT
    };
    let fg = if hovered || active {
        tokens.text_primary
    } else {
        tokens.text_muted
    };

    let painter = ui.painter_at(rect);
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(5), bg);
    }
    paint(&painter, rect.center(), fg);

    resp.on_hover_text(tooltip).clicked()
}

/// Sleek flat Antigravity-style icon button for the top bar.
fn titlebar_icon_button(
    ui: &mut Ui,
    tokens: &ThemeTokens,
    size: egui::Vec2,
    enabled: bool,
    active: bool,
    tooltip: &str,
    paint: impl FnOnce(&egui::Painter, egui::Pos2, Color32),
) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);

    let bg = if !enabled {
        Color32::TRANSPARENT
    } else if active {
        Color32::from_rgba_unmultiplied(tokens.accent.r(), tokens.accent.g(), tokens.accent.b(), 30)
    } else if resp.hovered() {
        tokens.bg_hover
    } else {
        Color32::TRANSPARENT
    };

    let fg = if !enabled {
        tokens.text_muted
    } else if active {
        tokens.accent
    } else if resp.hovered() {
        tokens.text_primary
    } else {
        tokens.text_secondary
    };

    let painter = ui.painter_at(rect);
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(5), bg);
    }
    paint(&painter, rect.center(), fg);

    let resp = resp.on_hover_text(tooltip);
    enabled && resp.clicked()
}

/// Minimalist frameless window control button (`—`, `□`, `×`).
fn window_control_button(
    ui: &mut Ui,
    tokens: &ThemeTokens,
    is_close: bool,
    tooltip: &str,
    paint: fn(&egui::Painter, egui::Pos2, Color32),
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 26.0), Sense::click());
    let hovered = resp.hovered();

    let bg = if hovered {
        if is_close {
            Color32::from_rgb(0xD9, 0x45, 0x55)
        } else {
            tokens.bg_hover
        }
    } else {
        Color32::TRANSPARENT
    };

    let fg = if hovered && is_close {
        Color32::WHITE
    } else if hovered {
        tokens.text_primary
    } else {
        tokens.text_secondary
    };

    let painter = ui.painter_at(rect);
    if bg != Color32::TRANSPARENT {
        painter.rect_filled(rect, CornerRadius::same(5), bg);
    }
    paint(&painter, rect.center(), fg);

    resp.on_hover_text(tooltip).clicked()
}

/// Enables smooth native edge/corner resizing when running with `with_decorations(false)`.
fn handle_window_resize(ctx: &egui::Context, viewport_rect: Rect) {
    let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if is_maximized {
        return;
    }

    let (hover_pos, primary_pressed, any_down) = ctx.input(|i| {
        (
            i.pointer.hover_pos(),
            i.pointer.primary_pressed(),
            i.pointer.any_down(),
        )
    });

    let Some(pos) = hover_pos else {
        return;
    };

    const EDGE: f32 = 5.0;
    let left = pos.x - viewport_rect.left() <= EDGE;
    let right = viewport_rect.right() - pos.x <= EDGE;
    let top = pos.y - viewport_rect.top() <= EDGE;
    let bottom = viewport_rect.bottom() - pos.y <= EDGE;

    let direction = match (left, right, top, bottom) {
        (true, _, true, _) => Some((ResizeDirection::NorthWest, CursorIcon::ResizeNwSe)),
        (_, true, true, _) => Some((ResizeDirection::NorthEast, CursorIcon::ResizeNeSw)),
        (true, _, _, true) => Some((ResizeDirection::SouthWest, CursorIcon::ResizeNeSw)),
        (_, true, _, true) => Some((ResizeDirection::SouthEast, CursorIcon::ResizeNwSe)),
        (true, _, _, _) => Some((ResizeDirection::West, CursorIcon::ResizeHorizontal)),
        (_, true, _, _) => Some((ResizeDirection::East, CursorIcon::ResizeHorizontal)),
        (_, _, true, _) => Some((ResizeDirection::North, CursorIcon::ResizeVertical)),
        (_, _, _, true) => Some((ResizeDirection::South, CursorIcon::ResizeVertical)),
        _ => None,
    };

    if let Some((dir, cursor)) = direction {
        if !any_down || primary_pressed {
            ctx.set_cursor_icon(cursor);
        }
        if primary_pressed {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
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
