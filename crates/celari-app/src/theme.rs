//! Visual design system for Celari: Grafito Suave (default dark) & Modo Claro Neutro.

use celari_model::ColorRgba8;
use egui::epaint::{CornerRadius, Shadow};
use egui::{Color32, Context, Stroke, Visuals};

/// Available UI theme modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    GrafitoSuave,
    ModoClaroNeutro,
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::GrafitoSuave => Self::ModoClaroNeutro,
            Self::ModoClaroNeutro => Self::GrafitoSuave,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::GrafitoSuave => "Grafito Suave",
            Self::ModoClaroNeutro => "Modo Claro Neutro",
        }
    }

    pub fn tokens(self) -> ThemeTokens {
        match self {
            Self::GrafitoSuave => ThemeTokens::grafito_suave(),
            Self::ModoClaroNeutro => ThemeTokens::claro_neutro(),
        }
    }
}

/// Exact semantic color tokens from the Celari UI/UX Design Specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    pub mode: ThemeMode,
    pub bg_canvas: Color32,
    pub bg_panel: Color32,
    pub bg_elevated: Color32,
    pub bg_hover: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub border_subtle: Color32,
    pub accent: Color32,
    pub tween_band: Color32,
    pub tween_accent: Color32,
    pub audio_wave: Color32,
    pub onion_prev: Color32,
    pub onion_next: Color32,
}

impl ThemeTokens {
    /// Default low-fatigue dark theme: Grafito Suave.
    pub const fn grafito_suave() -> Self {
        Self {
            mode: ThemeMode::GrafitoSuave,
            bg_canvas: Color32::from_rgb(0x13, 0x15, 0x1A),
            bg_panel: Color32::from_rgb(0x1B, 0x1E, 0x25),
            bg_elevated: Color32::from_rgb(0x23, 0x27, 0x30),
            bg_hover: Color32::from_rgb(0x2B, 0x30, 0x3B),
            text_primary: Color32::from_rgb(0xE7, 0xE9, 0xEE),
            text_secondary: Color32::from_rgb(0x9C, 0xA3, 0xB2),
            text_muted: Color32::from_rgb(0x66, 0x6E, 0x7F),
            border_subtle: Color32::from_rgba_premultiplied(15, 15, 15, 15),
            accent: Color32::from_rgb(0xE5, 0x90, 0x4D),
            tween_band: Color32::from_rgba_premultiplied(21, 22, 40, 41),
            tween_accent: Color32::from_rgb(0x81, 0x8C, 0xF8),
            audio_wave: Color32::from_rgb(0x4D, 0xB6, 0xAC),
            onion_prev: Color32::from_rgb(0xE0, 0x5A, 0x6D),
            onion_next: Color32::from_rgb(0x34, 0xB3, 0x8A),
        }
    }

    /// High-daylight neutral light theme: Modo Claro Neutro.
    pub const fn claro_neutro() -> Self {
        Self {
            mode: ThemeMode::ModoClaroNeutro,
            bg_canvas: Color32::from_rgb(0xE6, 0xE8, 0xEC),
            bg_panel: Color32::from_rgb(0xF5, 0xF6, 0xF8),
            bg_elevated: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            bg_hover: Color32::from_rgb(0xEB, 0xEE, 0xF2),
            text_primary: Color32::from_rgb(0x18, 0x1B, 0x22),
            text_secondary: Color32::from_rgb(0x52, 0x58, 0x66),
            text_muted: Color32::from_rgb(0x8B, 0x92, 0xA2),
            border_subtle: Color32::from_rgba_premultiplied(2, 2, 3, 20),
            accent: Color32::from_rgb(0xD9, 0x77, 0x36),
            tween_band: Color32::from_rgba_premultiplied(16, 16, 39, 41),
            tween_accent: Color32::from_rgb(0x63, 0x66, 0xF1),
            audio_wave: Color32::from_rgb(0x0D, 0x94, 0x88),
            onion_prev: Color32::from_rgb(0xE0, 0x5A, 0x6D),
            onion_next: Color32::from_rgb(0x34, 0xB3, 0x8A),
        }
    }

    /// Converts `border_subtle` to unmultiplied subtle divider color.
    pub fn divider_color(&self) -> Color32 {
        match self.mode {
            ThemeMode::GrafitoSuave => Color32::from_rgba_unmultiplied(255, 255, 255, 16),
            ThemeMode::ModoClaroNeutro => Color32::from_rgba_unmultiplied(24, 27, 34, 21),
        }
    }

    /// Translucent classic tween band fill (`#818CF8` / `#6366F1` at 16% alpha).
    pub fn tween_band_fill(&self) -> Color32 {
        match self.mode {
            ThemeMode::GrafitoSuave => Color32::from_rgba_unmultiplied(129, 140, 248, 41),
            ThemeMode::ModoClaroNeutro => Color32::from_rgba_unmultiplied(99, 102, 241, 41),
        }
    }

    /// Converts semantic tokens into `egui::Visuals`.
    pub fn to_visuals(&self) -> Visuals {
        let is_dark = self.mode == ThemeMode::GrafitoSuave;
        let mut visuals = if is_dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };

        let divider = self.divider_color();
        let radius_sm = CornerRadius::same(6);
        let radius_md = CornerRadius::same(8);

        visuals.dark_mode = is_dark;
        visuals.override_text_color = Some(self.text_primary);
        visuals.weak_text_color = Some(self.text_secondary);

        visuals.panel_fill = self.bg_panel;
        visuals.window_fill = self.bg_panel;
        visuals.extreme_bg_color = self.bg_canvas;
        visuals.faint_bg_color = self.bg_elevated;
        visuals.code_bg_color = self.bg_elevated;
        visuals.text_edit_bg_color = Some(self.bg_elevated);
        visuals.window_stroke = Stroke::new(1.0, divider);
        visuals.window_corner_radius = radius_md;
        visuals.menu_corner_radius = radius_md;
        visuals.window_shadow = Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(if is_dark { 90 } else { 32 }),
        };
        visuals.popup_shadow = visuals.window_shadow;

        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(
            self.accent.r(),
            self.accent.g(),
            self.accent.b(),
            64,
        );
        visuals.selection.stroke = Stroke::new(1.0, self.accent);
        visuals.hyperlink_color = self.accent;
        visuals.warn_fg_color = self.accent;
        visuals.error_fg_color = self.onion_prev;

        visuals.widgets.noninteractive.bg_fill = self.bg_panel;
        visuals.widgets.noninteractive.weak_bg_fill = self.bg_elevated;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, divider);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text_secondary);
        visuals.widgets.noninteractive.corner_radius = radius_sm;

        visuals.widgets.inactive.bg_fill = self.bg_elevated;
        visuals.widgets.inactive.weak_bg_fill = self.bg_elevated;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, divider);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.2, self.text_primary);
        visuals.widgets.inactive.corner_radius = radius_sm;

        visuals.widgets.hovered.bg_fill = self.bg_hover;
        visuals.widgets.hovered.weak_bg_fill = self.bg_hover;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, self.accent);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, self.text_primary);
        visuals.widgets.hovered.corner_radius = radius_sm;

        visuals.widgets.active.bg_fill = self.bg_hover;
        visuals.widgets.active.weak_bg_fill = self.bg_hover;
        visuals.widgets.active.bg_stroke = Stroke::new(1.5, self.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.5, self.accent);
        visuals.widgets.active.corner_radius = radius_sm;

        visuals.widgets.open.bg_fill = self.bg_elevated;
        visuals.widgets.open.weak_bg_fill = self.bg_elevated;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0, self.accent);
        visuals.widgets.open.fg_stroke = Stroke::new(1.5, self.text_primary);
        visuals.widgets.open.corner_radius = radius_sm;

        visuals.striped = false;
        visuals.indent_has_left_vline = true;
        visuals
    }

    /// Applies the theme visuals and clean 4px-grid spacing to an `egui::Context`.
    pub fn apply(&self, ctx: &Context) {
        let egui_theme = match self.mode {
            ThemeMode::GrafitoSuave => egui::Theme::Dark,
            ThemeMode::ModoClaroNeutro => egui::Theme::Light,
        };
        ctx.set_theme(egui_theme);
        let mut style = (*ctx.style_of(egui_theme)).clone();
        style.visuals = self.to_visuals();
        style.spacing.item_spacing = egui::vec2(6.0, 6.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.window_margin = egui::Margin::same(10);
        ctx.set_style_of(egui_theme, style);
    }

    /// Builds a matching `egui_dock::Style` using the Celari design tokens.
    pub fn dock_style(&self, egui_style: &egui::Style) -> egui_dock::Style {
        let mut style = egui_dock::Style::from_egui(egui_style);
        let divider = self.divider_color();
        style.main_surface_border_stroke = Stroke::new(1.0, divider);
        style.separator.width = 1.0;
        style.separator.color_idle = divider;
        style.separator.color_hovered = self.accent;
        style.separator.color_dragged = self.accent;
        style.tab_bar.bg_fill = self.bg_panel;
        style.tab_bar.hline_color = divider;
        style.tab_bar.height = 24.0;
        style.tab.tab_body.bg_fill = self.bg_canvas;
        style.tab.tab_body.stroke = Stroke::NONE;
        style.tab.tab_body.inner_margin = egui::Margin::same(0);
        style.tab.active.bg_fill = self.bg_elevated;
        style.tab.active.text_color = self.text_primary;
        style.tab.active.outline_color = divider;
        style.tab.inactive.bg_fill = self.bg_panel;
        style.tab.inactive.text_color = self.text_secondary;
        style.tab.hovered.bg_fill = self.bg_hover;
        style.tab.hovered.text_color = self.text_primary;
        style.tab.focused.bg_fill = self.bg_elevated;
        style.tab.focused.text_color = self.text_primary;
        style.tab.focused.outline_color = self.accent;
        style
    }

    /// Returns the pasteboard color as `ColorRgba8` for `celari-render`.
    pub fn pasteboard_rgba8(&self) -> ColorRgba8 {
        color32_to_rgba8(self.bg_canvas)
    }
}

/// Converts a `ColorRgba8` to `egui::Color32`.
#[inline]
pub fn rgba8_to_color32(c: ColorRgba8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

/// Converts an `egui::Color32` to `ColorRgba8` (straight alpha).
#[inline]
pub fn color32_to_rgba8(c: Color32) -> ColorRgba8 {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    ColorRgba8::new(r, g, b, a)
}

/// Formats a `Color32` as `#RRGGBB`.
pub fn format_hex_rgb(c: Color32) -> String {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    format!("#{r:02X}{g:02X}{b:02X}")
}
