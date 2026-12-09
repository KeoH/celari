//! Flash-compatible keyboard shortcuts with Audit C-03 collision resolution.
//!
//! `Enter` is strictly assigned to Play/Pause while `Space` is reserved exclusively
//! for temporary Pan/Hand tool activation (`Space` + drag).

use egui::{Context, Key, Modifiers};

/// Active interactive tool in the left toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ToolKind {
    #[default]
    Selection,
    Subselection,
    FreeTransform,
    Pencil,
    Brush,
    Line,
    Oval,
    Rectangle,
    PaintBucket,
    Eraser,
}

impl ToolKind {
    pub const SELECTION_GROUP: [Self; 3] =
        [Self::Selection, Self::Subselection, Self::FreeTransform];

    pub const CREATION_GROUP: [Self; 7] = [
        Self::Pencil,
        Self::Brush,
        Self::Line,
        Self::Oval,
        Self::Rectangle,
        Self::PaintBucket,
        Self::Eraser,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Selection => "Selección",
            Self::Subselection => "Subselección",
            Self::FreeTransform => "Transformación Libre",
            Self::Pencil => "Lápiz",
            Self::Brush => "Pincel",
            Self::Line => "Línea",
            Self::Oval => "Óvalo",
            Self::Rectangle => "Rectángulo",
            Self::PaintBucket => "Bote de Pintura",
            Self::Eraser => "Borrador",
        }
    }

    pub fn shortcut_key(self) -> &'static str {
        match self {
            Self::Selection => "V",
            Self::Subselection => "A",
            Self::FreeTransform => "Q",
            Self::Pencil => "Y",
            Self::Brush => "B",
            Self::Line => "N",
            Self::Oval => "O",
            Self::Rectangle => "R",
            Self::PaintBucket => "K",
            Self::Eraser => "E",
        }
    }

    pub fn tooltip(self) -> String {
        format!("{} ({})", self.label(), self.shortcut_key())
    }
}

/// High-level editor action dispatched by keyboard shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    SelectTool(ToolKind),
    PlayPause,
    PrevFrame,
    NextFrame,
    InsertFrame,
    RemoveFrame,
    InsertKeyframe,
    InsertBlankKeyframe,
    ConvertToSymbol,
    DuplicateSelection,
    BreakApartSymbol,
    ToggleOnionSkin,
    ToggleFocusMode,
    Undo,
    Redo,
    SaveProject,
    OpenProject,
    NewProject,
    DocumentSettings,
    ToggleScenesPanel,
    DeleteSelection,
}

/// Pure key-to-action resolver following Audit C-03 (never binds `Space` to Play/Pause).
pub fn resolve_key_shortcut(
    key: Key,
    modifiers: Modifiers,
    text_editing: bool,
) -> Option<ShortcutAction> {
    let cmd = modifiers.command || modifiers.ctrl;

    // File & history shortcuts work even while a text field isn't focused (and Ctrl+Z etc. when not editing text).
    if cmd && !modifiers.alt {
        match key {
            Key::Z if modifiers.shift => return Some(ShortcutAction::Redo),
            Key::Z => return Some(ShortcutAction::Undo),
            Key::Y => return Some(ShortcutAction::Redo),
            Key::S => return Some(ShortcutAction::SaveProject),
            Key::O => return Some(ShortcutAction::OpenProject),
            Key::N => return Some(ShortcutAction::NewProject),
            Key::J => return Some(ShortcutAction::DocumentSettings),
            Key::D if !text_editing => return Some(ShortcutAction::DuplicateSelection),
            Key::B if !text_editing => return Some(ShortcutAction::BreakApartSymbol),
            _ => {}
        }
    }

    if text_editing {
        return None;
    }

    if modifiers.alt && !cmd && key == Key::O {
        return Some(ShortcutAction::ToggleOnionSkin);
    }

    if !cmd && !modifiers.alt {
        match key {
            Key::F2 if modifiers.shift => return Some(ShortcutAction::ToggleScenesPanel),
            Key::F5 if modifiers.shift => return Some(ShortcutAction::RemoveFrame),
            Key::F5 => return Some(ShortcutAction::InsertFrame),
            Key::F6 => return Some(ShortcutAction::InsertKeyframe),
            Key::F7 => return Some(ShortcutAction::InsertBlankKeyframe),
            Key::F8 => return Some(ShortcutAction::ConvertToSymbol),
            Key::Enter => return Some(ShortcutAction::PlayPause),
            Key::Comma => return Some(ShortcutAction::PrevFrame),
            Key::Period => return Some(ShortcutAction::NextFrame),
            Key::Tab => return Some(ShortcutAction::ToggleFocusMode),
            Key::Delete | Key::Backspace => return Some(ShortcutAction::DeleteSelection),
            Key::V => return Some(ShortcutAction::SelectTool(ToolKind::Selection)),
            Key::A => return Some(ShortcutAction::SelectTool(ToolKind::Subselection)),
            Key::Q => return Some(ShortcutAction::SelectTool(ToolKind::FreeTransform)),
            Key::Y => return Some(ShortcutAction::SelectTool(ToolKind::Pencil)),
            Key::B => return Some(ShortcutAction::SelectTool(ToolKind::Brush)),
            Key::N => return Some(ShortcutAction::SelectTool(ToolKind::Line)),
            Key::O => return Some(ShortcutAction::SelectTool(ToolKind::Oval)),
            Key::R => return Some(ShortcutAction::SelectTool(ToolKind::Rectangle)),
            Key::K => return Some(ShortcutAction::SelectTool(ToolKind::PaintBucket)),
            Key::E => return Some(ShortcutAction::SelectTool(ToolKind::Eraser)),
            // Audit C-03: Space is strictly reserved for Pan/Hand, NEVER Play/Pause.
            Key::Space => return None,
            _ => {}
        }
    }

    None
}

/// Collects triggered shortcut actions for the current frame and reports whether `Space` Pan is held.
pub fn collect_frame_shortcuts(ctx: &Context) -> (Vec<ShortcutAction>, bool) {
    let text_editing = ctx.egui_wants_keyboard_input();
    ctx.input(|input| {
        let space_pan = !text_editing && input.key_down(Key::Space);
        let mut actions = Vec::new();
        for event in &input.events {
            if let egui::Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            {
                // Allow key repeat for frame stepping (, / .) and undo/redo, skip repeat for toggles/tools.
                let allow_repeat = matches!(key, Key::Comma | Key::Period | Key::Z | Key::Y);
                if *repeat && !allow_repeat {
                    continue;
                }
                if let Some(action) = resolve_key_shortcut(*key, *modifiers, text_editing) {
                    actions.push(action);
                }
            }
        }
        (actions, space_pan)
    })
}
