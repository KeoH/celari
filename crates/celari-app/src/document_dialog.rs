//! Flash-inspired Document Settings modal dialog (`Ctrl+J`).
//!
//! Covers both professional animation (HD/Full HD/4K/Cinema/Vertical, film/TV FPS, metadata)
//! and game character / sprite workflows (square power-of-two presets, transparent background,
//! sprite FPS, 9-point anchor resize, proportional content scaling, and Match Contents).

use celari_model::command::StageResizeAnchor;
use celari_model::project::{ColorRgba8, FrameRate, Project, ProjectMetadata, StageSettings};
use celari_timeline::evaluate_scene;
use egui::{Color32, CornerRadius, RichText, Stroke, Ui, vec2};

use crate::theme::{ThemeTokens, color32_to_rgba8, format_hex_rgb, rgba8_to_color32};

/// Preset category tabs inside the Document Settings modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DocumentPresetCategory {
    #[default]
    Animacion,
    Videojuegos,
}

/// A named stage preset for one-click document setup.
#[derive(Debug, Clone, Copy)]
pub struct DocumentPreset {
    pub name: &'static str,
    pub subtitle: &'static str,
    pub width: u32,
    pub height: u32,
    pub fps: FrameRate,
    pub transparent_bg: bool,
}

pub const ANIMATION_PRESETS: &[DocumentPreset] = &[
    DocumentPreset {
        name: "Full HD 1080p",
        subtitle: "1920×1080 · 16:9 · 24 fps",
        width: 1920,
        height: 1080,
        fps: FrameRate::FPS_24,
        transparent_bg: false,
    },
    DocumentPreset {
        name: "HD 720p",
        subtitle: "1280×720 · 16:9 · 24 fps",
        width: 1280,
        height: 720,
        fps: FrameRate::FPS_24,
        transparent_bg: false,
    },
    DocumentPreset {
        name: "4K UHD",
        subtitle: "3840×2160 · 16:9 · 24 fps",
        width: 3840,
        height: 2160,
        fps: FrameRate::FPS_24,
        transparent_bg: false,
    },
    DocumentPreset {
        name: "Cine Scope",
        subtitle: "1920×804 · 2.39:1 · 24 fps",
        width: 1920,
        height: 804,
        fps: FrameRate::FPS_24,
        transparent_bg: false,
    },
    DocumentPreset {
        name: "TV Clásico 4:3",
        subtitle: "1440×1080 · 4:3 · 24 fps",
        width: 1440,
        height: 1080,
        fps: FrameRate::FPS_24,
        transparent_bg: false,
    },
    DocumentPreset {
        name: "Vertical / Reels",
        subtitle: "1080×1920 · 9:16 · 30 fps",
        width: 1080,
        height: 1920,
        fps: FrameRate::FPS_30,
        transparent_bg: false,
    },
    DocumentPreset {
        name: "Cuadrado Social",
        subtitle: "1080×1080 · 1:1 · 30 fps",
        width: 1080,
        height: 1080,
        fps: FrameRate::FPS_30,
        transparent_bg: false,
    },
    DocumentPreset {
        name: "Flash Clásico",
        subtitle: "550×400 · 11:8 · 12 fps",
        width: 550,
        height: 400,
        fps: FrameRate::FPS_12,
        transparent_bg: false,
    },
];

pub const GAME_PRESETS: &[DocumentPreset] = &[
    DocumentPreset {
        name: "Sprite 64×64",
        subtitle: "1:1 · Transp. · 12 fps",
        width: 64,
        height: 64,
        fps: FrameRate::FPS_12,
        transparent_bg: true,
    },
    DocumentPreset {
        name: "Sprite 128×128",
        subtitle: "1:1 · Transp. · 12 fps",
        width: 128,
        height: 128,
        fps: FrameRate::FPS_12,
        transparent_bg: true,
    },
    DocumentPreset {
        name: "Sprite 256×256",
        subtitle: "1:1 · Transp. · 12 fps",
        width: 256,
        height: 256,
        fps: FrameRate::FPS_12,
        transparent_bg: true,
    },
    DocumentPreset {
        name: "Personaje 512×512",
        subtitle: "1:1 · Transp. · 24 fps",
        width: 512,
        height: 512,
        fps: FrameRate::FPS_24,
        transparent_bg: true,
    },
    DocumentPreset {
        name: "Personaje HD 1024",
        subtitle: "1024×1024 · Transp. · 30 fps",
        width: 1024,
        height: 1024,
        fps: FrameRate::FPS_30,
        transparent_bg: true,
    },
    DocumentPreset {
        name: "UI / HUD 1280×720",
        subtitle: "16:9 · Transp. · 60 fps",
        width: 1280,
        height: 720,
        fps: FrameRate::FPS_60,
        transparent_bg: true,
    },
];

/// Payload returned when the user clicks "Aplicar" in [`DocumentSettingsDialog`].
#[derive(Debug, Clone)]
pub struct DocumentSettingsApply {
    pub settings: StageSettings,
    pub metadata: ProjectMetadata,
    pub anchor: StageResizeAnchor,
    pub scale_content: bool,
    pub clip_to_stage: bool,
}

/// Interactive state for the `Propiedades del documento` (`Ctrl+J`) dialog.
#[derive(Debug, Clone)]
pub struct DocumentSettingsDialog {
    pub open: bool,
    pub preset_category: DocumentPresetCategory,
    pub width: u32,
    pub height: u32,
    pub lock_aspect: bool,
    locked_ratio: f64,
    pub fps_value: f64,
    pub background_color: ColorRgba8,
    pub transparent_bg: bool,
    last_opaque_bg: ColorRgba8,
    pub audio_sample_rate: u32,
    pub clip_to_stage: bool,
    pub anchor: StageResizeAnchor,
    pub scale_content: bool,
    pub title: String,
    pub author: String,
    pub description: String,
    orig_width: u32,
    orig_height: u32,
    orig_created_at: String,
    orig_modified_at: String,
}

impl Default for DocumentSettingsDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentSettingsDialog {
    pub fn new() -> Self {
        Self {
            open: false,
            preset_category: DocumentPresetCategory::Animacion,
            width: 1920,
            height: 1080,
            lock_aspect: true,
            locked_ratio: 1920.0 / 1080.0,
            fps_value: 24.0,
            background_color: ColorRgba8::WHITE,
            transparent_bg: false,
            last_opaque_bg: ColorRgba8::WHITE,
            audio_sample_rate: 48_000,
            clip_to_stage: false,
            anchor: StageResizeAnchor::Center,
            scale_content: false,
            title: "Untitled".to_string(),
            author: String::new(),
            description: String::new(),
            orig_width: 1920,
            orig_height: 1080,
            orig_created_at: String::new(),
            orig_modified_at: String::new(),
        }
    }

    /// Snapshots the current project settings and opens the dialog.
    pub fn open_for_project(&mut self, project: &Project, clip_to_stage: bool) {
        self.open = true;
        self.width = project.settings.width.max(16);
        self.height = project.settings.height.max(16);
        self.orig_width = self.width;
        self.orig_height = self.height;
        self.locked_ratio = f64::from(self.width) / f64::from(self.height.max(1));
        self.fps_value = project.settings.fps.as_f64();
        self.background_color = project.settings.background_color;
        self.transparent_bg = project.settings.background_color.a == 0;
        if project.settings.background_color.a > 0 {
            self.last_opaque_bg = project.settings.background_color;
        }
        self.audio_sample_rate = project.settings.audio_sample_rate;
        self.clip_to_stage = clip_to_stage;
        self.title = project.metadata.title.clone();
        self.author = project.metadata.author.clone();
        self.description = project.metadata.description.clone();
        self.orig_created_at = project.metadata.created_at.clone();
        self.orig_modified_at = project.metadata.modified_at.clone();

        // Auto-select the Game preset tab if the current canvas looks like a square/transparent sprite.
        if self.transparent_bg || (self.width == self.height && self.width <= 1024) {
            self.preset_category = DocumentPresetCategory::Videojuegos;
        } else {
            self.preset_category = DocumentPresetCategory::Animacion;
        }
    }

    /// Applies a preset directly to the dialog's draft state.
    pub fn apply_preset(&mut self, preset: &DocumentPreset) {
        self.width = preset.width;
        self.height = preset.height;
        self.locked_ratio = f64::from(self.width) / f64::from(self.height.max(1));
        self.fps_value = preset.fps.as_f64();
        self.transparent_bg = preset.transparent_bg;
        if preset.transparent_bg {
            self.background_color.a = 0;
        } else {
            self.background_color = ColorRgba8::new(
                self.last_opaque_bg.r,
                self.last_opaque_bg.g,
                self.last_opaque_bg.b,
                255,
            );
        }
    }

    /// Sets height from current width to match `ratio_w : ratio_h`.
    pub fn apply_aspect_ratio(&mut self, ratio_w: u32, ratio_h: u32) {
        if ratio_w == 0 || ratio_h == 0 {
            return;
        }
        let target_h = ((f64::from(self.width) * f64::from(ratio_h)) / f64::from(ratio_w))
            .round()
            .clamp(16.0, 4320.0) as u32;
        self.height = target_h;
        self.locked_ratio = f64::from(self.width) / f64::from(self.height.max(1));
    }

    /// Renders the modal window and returns `Some(DocumentSettingsApply)` if the user confirms.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        tokens: &ThemeTokens,
        project: &Project,
        scene_idx: usize,
        current_frame: u32,
    ) -> Option<DocumentSettingsApply> {
        if !self.open {
            return None;
        }

        let mut open = self.open;
        let mut applied: Option<DocumentSettingsApply> = None;

        egui::Window::new("Propiedades del documento")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(540.0)
            .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_width(520.0);

                egui::ScrollArea::vertical()
                    .max_height(560.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        // 1. Presets rápidos (Animación Profesional / Videojuegos)
                        self.show_presets_section(ui, tokens);

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(6.0);

                        // 2. Dimensiones y relación de aspecto
                        self.show_dimensions_section(ui, tokens, project, scene_idx, current_frame);

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(6.0);

                        // 3. Comportamiento al redimensionar (Anchor 3x3 + Escalar contenido)
                        self.show_resize_behavior_section(ui, tokens);

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(6.0);

                        // 4. Tiempo, Audio y Fondo
                        self.show_timing_and_background_section(ui, tokens);

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(6.0);

                        // 5. Metadatos e información del proyecto
                        self.show_metadata_section(ui, tokens, project);
                    });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

                // Bottom action bar
                ui.horizontal(|ui| {
                    if ui.button("Restablecer (1920×1080)").clicked() {
                        self.apply_preset(&ANIMATION_PRESETS[0]);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let apply_btn = egui::Button::new(
                            RichText::new("Aplicar").strong().color(Color32::WHITE),
                        )
                        .fill(tokens.accent);
                        if ui.add(apply_btn).clicked() {
                            let fps = FrameRate::from_f64(self.fps_value)
                                .unwrap_or(FrameRate::FPS_24);
                            let bg = if self.transparent_bg {
                                ColorRgba8::new(
                                    self.background_color.r,
                                    self.background_color.g,
                                    self.background_color.b,
                                    0,
                                )
                            } else {
                                self.background_color
                            };
                            applied = Some(DocumentSettingsApply {
                                settings: StageSettings {
                                    width: self.width.clamp(16, 7680),
                                    height: self.height.clamp(16, 4320),
                                    fps,
                                    background_color: bg,
                                    audio_sample_rate: self.audio_sample_rate,
                                },
                                metadata: ProjectMetadata {
                                    title: self.title.clone(),
                                    author: self.author.clone(),
                                    description: self.description.clone(),
                                    created_at: self.orig_created_at.clone(),
                                    modified_at: self.orig_modified_at.clone(),
                                },
                                anchor: self.anchor,
                                scale_content: self.scale_content,
                                clip_to_stage: self.clip_to_stage,
                            });
                            self.open = false;
                        }
                        if ui.button("Cancelar").clicked() {
                            self.open = false;
                        }
                    });
                });
            });

        self.open &= open;
        applied
    }

    fn show_presets_section(&mut self, ui: &mut Ui, tokens: &ThemeTokens) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Perfiles rápidos")
                    .strong()
                    .size(12.5)
                    .color(tokens.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.selectable_value(
                    &mut self.preset_category,
                    DocumentPresetCategory::Videojuegos,
                    "Videojuegos / Sprites",
                );
                ui.selectable_value(
                    &mut self.preset_category,
                    DocumentPresetCategory::Animacion,
                    "Animación / Video",
                );
            });
        });

        ui.add_space(4.0);
        let presets = match self.preset_category {
            DocumentPresetCategory::Animacion => ANIMATION_PRESETS,
            DocumentPresetCategory::Videojuegos => GAME_PRESETS,
        };

        egui::Grid::new("doc_presets_grid")
            .num_columns(2)
            .spacing(vec2(6.0, 5.0))
            .show(ui, |ui| {
                for (i, preset) in presets.iter().enumerate() {
                    let selected = self.width == preset.width
                        && self.height == preset.height
                        && self.transparent_bg == preset.transparent_bg;
                    let fill = if selected {
                        tokens.accent.linear_multiply(0.24)
                    } else {
                        tokens.bg_elevated
                    };
                    let stroke = if selected {
                        Stroke::new(1.0, tokens.accent)
                    } else {
                        Stroke::new(1.0, tokens.divider_color())
                    };
                    let btn = egui::Button::new(
                        RichText::new(format!("{}\n{}", preset.name, preset.subtitle))
                            .size(11.0)
                            .color(tokens.text_primary),
                    )
                    .min_size(vec2(250.0, 34.0))
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(CornerRadius::same(4));

                    if ui.add(btn).clicked() {
                        self.apply_preset(preset);
                    }
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
    }

    fn show_dimensions_section(
        &mut self,
        ui: &mut Ui,
        tokens: &ThemeTokens,
        project: &Project,
        scene_idx: usize,
        current_frame: u32,
    ) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Dimensiones y relación de aspecto")
                    .strong()
                    .size(12.5)
                    .color(tokens.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format_aspect_ratio(self.width, self.height))
                        .monospace()
                        .size(11.5)
                        .color(tokens.accent),
                );
            });
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let prev_w = self.width;
            let prev_h = self.height;

            ui.label("Ancho:");
            let w_resp = ui.add(
                egui::DragValue::new(&mut self.width)
                    .range(16..=7680)
                    .suffix(" px"),
            );
            ui.label("Alto:");
            let h_resp = ui.add(
                egui::DragValue::new(&mut self.height)
                    .range(16..=4320)
                    .suffix(" px"),
            );

            if w_resp.changed() && self.lock_aspect && prev_w > 0 {
                self.height = (f64::from(self.width) / self.locked_ratio.max(0.01))
                    .round()
                    .clamp(16.0, 4320.0) as u32;
            } else if h_resp.changed() && self.lock_aspect && prev_h > 0 {
                self.width = (f64::from(self.height) * self.locked_ratio.max(0.01))
                    .round()
                    .clamp(16.0, 7680.0) as u32;
            } else if w_resp.changed() || h_resp.changed() {
                self.locked_ratio = f64::from(self.width) / f64::from(self.height.max(1));
            }

            let lock_label = if self.lock_aspect {
                "Bloquear proporción"
            } else {
                "Proporción libre"
            };
            if ui
                .selectable_label(self.lock_aspect, lock_label)
                .on_hover_text("Mantiene la relación de aspecto al cambiar Ancho o Alto")
                .clicked()
            {
                self.lock_aspect = !self.lock_aspect;
                if self.lock_aspect {
                    self.locked_ratio = f64::from(self.width) / f64::from(self.height.max(1));
                }
            }

            if ui
                .button("↔")
                .on_hover_text("Intercambiar ancho y alto (horizontal / vertical)")
                .clicked()
            {
                std::mem::swap(&mut self.width, &mut self.height);
                self.locked_ratio = f64::from(self.width) / f64::from(self.height.max(1));
            }
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Relación:")
                    .size(11.5)
                    .color(tokens.text_secondary),
            );
            for (label, rw, rh) in [
                ("16:9", 16, 9),
                ("4:3", 4, 3),
                ("1:1", 1, 1),
                ("9:16", 9, 16),
                ("21:9", 21, 9),
            ] {
                if ui.small_button(label).clicked() {
                    self.apply_aspect_ratio(rw, rh);
                }
            }

            ui.separator();

            if ui
                .small_button("Ajustar a contenido")
                .on_hover_text(
                    "Calcula el tamaño mínimo para encajar el arte del fotograma actual (Match: Contents)",
                )
                .clicked()
            {
                if let Some((fit_w, fit_h)) = compute_scene_content_size(project, scene_idx, current_frame) {
                    self.width = fit_w.clamp(16, 7680);
                    self.height = fit_h.clamp(16, 4320);
                    self.locked_ratio = f64::from(self.width) / f64::from(self.height.max(1));
                }
            }
        });
    }

    fn show_resize_behavior_section(&mut self, ui: &mut Ui, tokens: &ThemeTokens) {
        let dims_changed = self.width != self.orig_width || self.height != self.orig_height;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Al redimensionar el lienzo")
                    .strong()
                    .size(12.5)
                    .color(tokens.text_primary),
            );
            if dims_changed {
                ui.label(
                    RichText::new(format!(
                        "{}×{} → {}×{}",
                        self.orig_width, self.orig_height, self.width, self.height
                    ))
                    .monospace()
                    .size(11.0)
                    .color(tokens.accent),
                );
            } else {
                ui.label(
                    RichText::new("(sin cambios de tamaño)")
                        .size(11.0)
                        .color(tokens.text_muted),
                );
            }
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            // 3x3 Anchor grid
            ui.add_enabled_ui(!self.scale_content, |ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Punto de anclaje:")
                            .size(11.0)
                            .color(tokens.text_secondary),
                    );
                    let rows = [
                        [
                            StageResizeAnchor::TopLeft,
                            StageResizeAnchor::TopCenter,
                            StageResizeAnchor::TopRight,
                        ],
                        [
                            StageResizeAnchor::MiddleLeft,
                            StageResizeAnchor::Center,
                            StageResizeAnchor::MiddleRight,
                        ],
                        [
                            StageResizeAnchor::BottomLeft,
                            StageResizeAnchor::BottomCenter,
                            StageResizeAnchor::BottomRight,
                        ],
                    ];
                    for row in rows {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
                            for cell in row {
                                let active = self.anchor == cell;
                                let glyph = if active { "●" } else { "·" };
                                let btn = egui::Button::new(RichText::new(glyph).size(11.0))
                                    .min_size(vec2(22.0, 20.0))
                                    .fill(if active {
                                        tokens.accent
                                    } else {
                                        tokens.bg_elevated
                                    });
                                if ui.add(btn).clicked() {
                                    self.anchor = cell;
                                }
                            }
                        });
                    }
                });
            });

            ui.add_space(12.0);

            ui.vertical(|ui| {
                ui.checkbox(&mut self.scale_content, "Escalar contenido con el escenario");
                ui.label(
                    RichText::new(if self.scale_content {
                        "Escala y reposiciona proporcionalmente todos los elementos y cámaras de todas las escenas."
                    } else {
                        "Mantiene el tamaño original del arte y expande o recorta el lienzo desde el punto de anclaje."
                    })
                    .size(11.0)
                    .color(tokens.text_secondary),
                );
            });
        });
    }

    fn show_timing_and_background_section(&mut self, ui: &mut Ui, tokens: &ThemeTokens) {
        ui.label(
            RichText::new("Tiempo, fondo y visualización")
                .strong()
                .size(12.5)
                .color(tokens.text_primary),
        );
        ui.add_space(4.0);

        // FPS row
        ui.horizontal(|ui| {
            ui.label("FPS:");
            ui.add(
                egui::DragValue::new(&mut self.fps_value)
                    .range(1.0..=240.0)
                    .speed(0.25)
                    .max_decimals(3),
            );
            for (label, val) in [
                ("8", 8.0),
                ("12", 12.0),
                ("15", 15.0),
                ("23.98", 24_000.0 / 1001.0),
                ("24", 24.0),
                ("25", 25.0),
                ("30", 30.0),
                ("60", 60.0),
            ] {
                let selected = (self.fps_value - val).abs() < 0.02;
                if ui.selectable_label(selected, label).clicked() {
                    self.fps_value = val;
                }
            }
        });

        ui.add_space(4.0);

        // Background + Transparency + Audio sample rate
        ui.horizontal(|ui| {
            ui.label("Color de fondo:");
            ui.add_enabled_ui(!self.transparent_bg, |ui| {
                let mut c32 = rgba8_to_color32(self.background_color);
                if ui.color_edit_button_srgba(&mut c32).changed() {
                    let rgba = color32_to_rgba8(c32);
                    self.background_color = rgba;
                    if rgba.a > 0 {
                        self.last_opaque_bg = rgba;
                    }
                }
                ui.label(
                    RichText::new(if self.transparent_bg {
                        "Transparente".to_string()
                    } else {
                        format_hex_rgb(c32)
                    })
                    .monospace()
                    .size(11.0)
                    .color(tokens.text_secondary),
                );
            });

            ui.add_space(6.0);
            if ui
                .checkbox(&mut self.transparent_bg, "Fondo transparente")
                .on_hover_text("Ideal para sprites de videojuegos y exportación con canal alfa")
                .changed()
            {
                if self.transparent_bg {
                    if self.background_color.a > 0 {
                        self.last_opaque_bg = self.background_color;
                    }
                    self.background_color.a = 0;
                } else {
                    self.background_color = ColorRgba8::new(
                        self.last_opaque_bg.r,
                        self.last_opaque_bg.g,
                        self.last_opaque_bg.b,
                        255,
                    );
                }
            }
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.checkbox(
                &mut self.clip_to_stage,
                "Recortar contenido fuera del escenario",
            )
            .on_hover_text(
                "Oculta en el editor el arte que sobresale al área gris exterior (pasteboard)",
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.selectable_value(&mut self.audio_sample_rate, 48_000, "48 kHz");
                ui.selectable_value(&mut self.audio_sample_rate, 44_100, "44.1 kHz");
                ui.label(
                    RichText::new("Audio:")
                        .size(11.5)
                        .color(tokens.text_secondary),
                );
            });
        });
    }

    fn show_metadata_section(&mut self, ui: &mut Ui, tokens: &ThemeTokens, project: &Project) {
        ui.label(
            RichText::new("Metadatos e información del proyecto")
                .strong()
                .size(12.5)
                .color(tokens.text_primary),
        );
        ui.add_space(4.0);

        egui::Grid::new("doc_metadata_grid")
            .num_columns(2)
            .spacing(vec2(8.0, 5.0))
            .show(ui, |ui| {
                ui.label("Título:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.title)
                        .desired_width(400.0)
                        .hint_text("Nombre del proyecto o episodio"),
                );
                ui.end_row();

                ui.label("Autor:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.author)
                        .desired_width(400.0)
                        .hint_text("Estudio o animador"),
                );
                ui.end_row();

                ui.label("Descripción:");
                ui.add(
                    egui::TextEdit::multiline(&mut self.description)
                        .desired_width(400.0)
                        .desired_rows(2)
                        .hint_text("Notas de producción, capítulo, personaje o exportación"),
                );
                ui.end_row();
            });

        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "Escenas: {}  ·  Símbolos: {}  ·  Muestras: {}  ·  Imágenes: {}  ·  Audio: {}",
                project.scenes.len(),
                project.library.symbols.len(),
                project.library.swatches.len(),
                project.library.bitmap_assets.len(),
                project.library.audio_assets.len(),
            ))
            .size(11.0)
            .color(tokens.text_muted),
        );
    }
}

/// Formats a human-readable aspect ratio label (e.g. `16:9`, `4:3`, `1:1`, `2.39:1`).
pub fn format_aspect_ratio(width: u32, height: u32) -> String {
    if width == 0 || height == 0 {
        return "—".to_string();
    }
    let g = gcd_u32(width, height);
    let rw = width / g;
    let rh = height / g;
    let dec = f64::from(width) / f64::from(height);
    if rw <= 32 && rh <= 32 {
        format!("{rw}:{rh} ({dec:.2}:1)")
    } else {
        format!("{dec:.2}:1")
    }
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

/// Computes the bounding-box size of all evaluated elements on `scene_idx` at `current_frame`,
/// implementing Flash's `Match: Contents`.
fn compute_scene_content_size(
    project: &Project,
    scene_idx: usize,
    current_frame: u32,
) -> Option<(u32, u32)> {
    use celari_model::eval_types::EvaluatedDrawable;
    use kurbo::{Point, Shape};

    let eval = evaluate_scene(project, scene_idx, current_frame).ok()?;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    let mut include_pt = |p: Point| {
        if p.x.is_finite() && p.y.is_finite() {
            min_x = min_x.min(p.x);
            min_y = min_y.min(p.y);
            max_x = max_x.max(p.x);
            max_y = max_y.max(p.y);
        }
    };

    for layer in &eval.layers {
        for drawable in &layer.drawables {
            match drawable {
                EvaluatedDrawable::Vector {
                    path,
                    transform,
                    stroke,
                    ..
                } => {
                    let mut world_path = path.clone();
                    world_path.apply_affine(*transform);
                    let bbox = world_path.bounding_box();
                    let pad = stroke.map(|s| s.width * 0.5).unwrap_or(0.0);
                    include_pt(Point::new(bbox.x0 - pad, bbox.y0 - pad));
                    include_pt(Point::new(bbox.x1 + pad, bbox.y1 + pad));
                }
                EvaluatedDrawable::Bitmap {
                    asset_id,
                    transform,
                    ..
                } => {
                    if let Some(meta) = project.library.bitmap_assets.get(asset_id) {
                        let w = f64::from(meta.width);
                        let h = f64::from(meta.height);
                        for pt in [
                            Point::new(0.0, 0.0),
                            Point::new(w, 0.0),
                            Point::new(w, h),
                            Point::new(0.0, h),
                        ] {
                            include_pt(*transform * pt);
                        }
                    }
                }
            }
        }
    }

    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return None;
    }

    let w = (max_x - min_x).ceil().max(16.0) as u32;
    let h = (max_y - min_y).ceil().max(16.0) as u32;
    Some((w, h))
}
