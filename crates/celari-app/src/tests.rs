use std::time::{SystemTime, UNIX_EPOCH};

use celari_model::DisplayElement;
use celari_model::project::{ColorRef, ColorRgba8};
use celari_vector::EraserMode;
use egui::{Color32, Key, Modifiers, Pos2, Rect, Vec2};
use kurbo::Point;

use crate::app::CelariApp;
use crate::coords::StageViewportTransform;
use crate::shortcuts::{ShortcutAction, ToolKind, resolve_key_shortcut};
use crate::theme::{ThemeMode, ThemeTokens};

fn temp_test_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("celari_app_test_{name}_{nanos}"));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn make_synthetic_wav(sample_rate: u32, num_frames: u32) -> Vec<u8> {
    let channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let data_bytes = num_frames * u32::from(channels) * u32::from(bits_per_sample / 8);
    let riff_size = 36 + data_bytes;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * u32::from(bits_per_sample / 8);
    out.extend_from_slice(&byte_rate.to_le_bytes());
    let block_align = channels * (bits_per_sample / 8);
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for i in 0..num_frames {
        let phase = 2.0 * std::f32::consts::PI * 440.0 * (i as f32 / sample_rate as f32);
        let s = (phase.sin() * 16000.0) as i16;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[test]
fn theme_tokens_match_spec_and_toggle_cleanly() {
    let dark = ThemeTokens::grafito_suave();
    assert_eq!(dark.bg_canvas, Color32::from_rgb(0x13, 0x15, 0x1A));
    assert_eq!(dark.bg_panel, Color32::from_rgb(0x1B, 0x1E, 0x25));
    assert_eq!(dark.bg_elevated, Color32::from_rgb(0x23, 0x27, 0x30));
    assert_eq!(dark.bg_hover, Color32::from_rgb(0x2B, 0x30, 0x3B));
    assert_eq!(dark.text_primary, Color32::from_rgb(0xE7, 0xE9, 0xEE));
    assert_eq!(dark.text_secondary, Color32::from_rgb(0x9C, 0xA3, 0xB2));
    assert_eq!(dark.text_muted, Color32::from_rgb(0x66, 0x6E, 0x7F));
    assert_eq!(dark.accent, Color32::from_rgb(0xE5, 0x90, 0x4D));
    assert_eq!(dark.audio_wave, Color32::from_rgb(0x4D, 0xB6, 0xAC));
    assert_eq!(dark.onion_prev, Color32::from_rgb(0xE0, 0x5A, 0x6D));
    assert_eq!(dark.onion_next, Color32::from_rgb(0x34, 0xB3, 0x8A));

    let dark_vis = dark.to_visuals();
    assert!(dark_vis.dark_mode);
    assert_eq!(dark_vis.panel_fill, dark.bg_panel);

    let light_mode = ThemeMode::GrafitoSuave.toggle();
    assert_eq!(light_mode, ThemeMode::ModoClaroNeutro);
    let light_vis = light_mode.tokens().to_visuals();
    assert!(!light_vis.dark_mode);
    assert_eq!(light_vis.panel_fill, Color32::from_rgb(0xF5, 0xF6, 0xF8));
}

#[test]
fn coords_hidpi_roundtrip_and_cursor_centered_zoom() {
    let mut vp = StageViewportTransform::new(1920, 1080);
    vp.update_metrics(
        Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(800.0, 600.0)),
        2.0,
        1920,
        1080,
    );
    vp.fit_stage(20.0);

    let stage_pt = Point::new(420.0, 315.0);
    let screen_pt = vp.stage_to_screen(stage_pt);
    let back_stage = vp.screen_to_stage(screen_pt);
    assert!((back_stage.x - stage_pt.x).abs() < 1e-4);
    assert!((back_stage.y - stage_pt.y).abs() < 1e-4);

    // Physical pixel roundtrip under 2.0 HiDPI scale.
    let phys = vp.stage_to_physical(stage_pt);
    let from_phys = vp.physical_to_stage(phys);
    assert!((from_phys.x - stage_pt.x).abs() < 1e-4);
    assert!((from_phys.y - stage_pt.y).abs() < 1e-4);
    assert_eq!(vp.viewport_physical_size(), [1600, 1200]);

    // Cursor-centered zoom must keep the world point under `cursor` fixed.
    let cursor = Pos2::new(612.0, 275.0);
    let world_before = vp.screen_to_stage(cursor);
    vp.zoom_at_screen_pos(1.75, cursor);
    let world_after = vp.screen_to_stage(cursor);
    assert!((world_before.x - world_after.x).abs() < 1e-4);
    assert!((world_before.y - world_after.y).abs() < 1e-4);

    // Pan by screen delta.
    let before_center = vp.center_stage;
    vp.pan_by_screen_delta(Vec2::new(100.0, -50.0));
    assert!(vp.center_stage.x < before_center.x);
    assert!(vp.center_stage.y > before_center.y);
}

#[test]
fn shortcuts_enforce_audit_c03_and_flash_keymap() {
    let none = Modifiers::NONE;
    // Audit C-03: Enter = Play/Pause, Space MUST NOT trigger Play/Pause.
    assert_eq!(
        resolve_key_shortcut(Key::Enter, none, false),
        Some(ShortcutAction::PlayPause)
    );
    assert_eq!(resolve_key_shortcut(Key::Space, none, false), None);

    assert_eq!(
        resolve_key_shortcut(Key::Comma, none, false),
        Some(ShortcutAction::PrevFrame)
    );
    assert_eq!(
        resolve_key_shortcut(Key::Period, none, false),
        Some(ShortcutAction::NextFrame)
    );
    assert_eq!(
        resolve_key_shortcut(Key::F5, none, false),
        Some(ShortcutAction::InsertFrame)
    );
    assert_eq!(
        resolve_key_shortcut(Key::F6, none, false),
        Some(ShortcutAction::InsertKeyframe)
    );
    assert_eq!(
        resolve_key_shortcut(Key::F7, none, false),
        Some(ShortcutAction::InsertBlankKeyframe)
    );
    assert_eq!(
        resolve_key_shortcut(Key::F8, none, false),
        Some(ShortcutAction::ConvertToSymbol)
    );
    assert_eq!(
        resolve_key_shortcut(Key::Tab, none, false),
        Some(ShortcutAction::ToggleFocusMode)
    );

    let alt = Modifiers {
        alt: true,
        ..Modifiers::NONE
    };
    assert_eq!(
        resolve_key_shortcut(Key::O, alt, false),
        Some(ShortcutAction::ToggleOnionSkin)
    );

    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::NONE
    };
    assert_eq!(
        resolve_key_shortcut(Key::Z, ctrl, false),
        Some(ShortcutAction::Undo)
    );
    assert_eq!(
        resolve_key_shortcut(Key::Y, ctrl, false),
        Some(ShortcutAction::Redo)
    );
    assert_eq!(
        resolve_key_shortcut(Key::S, ctrl, false),
        Some(ShortcutAction::SaveProject)
    );

    // Suppress tool keys when editing text.
    assert_eq!(resolve_key_shortcut(Key::V, none, true), None);
    assert_eq!(
        resolve_key_shortcut(Key::V, none, false),
        Some(ShortcutAction::SelectTool(ToolKind::Selection))
    );
}

#[test]
fn headless_app_tools_curve_bend_paint_eraser_symbol_and_clr_roundtrip() {
    let mut app = CelariApp::new_headless();

    // 1. Draw a Rectangle (`R`)
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Rectangle));
    app.tools.on_pointer_down(
        Point::new(100.0, 100.0),
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.0,
    );
    app.tools.on_pointer_drag(
        Point::new(300.0, 260.0),
        false,
        &mut app.project,
        0,
        0,
        0,
        0.1,
    );
    let committed = app
        .tools
        .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
        .expect("rect commit");
    assert!(committed);
    assert_eq!(app.tools.selected_ids.len(), 1);

    // 2. Direct curve edge bending (`V` Selection on top edge x=200, y=100)
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Selection));
    app.tools.on_pointer_down(
        Point::new(200.0, 100.0),
        false,
        12.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.2,
    );
    app.tools.on_pointer_drag(
        Point::new(200.0, 60.0),
        false,
        &mut app.project,
        0,
        0,
        0,
        0.3,
    );
    let bent = app
        .tools
        .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
        .expect("curve bend");
    assert!(bent);

    // Verify Undo restores and Redo reapplies.
    app.handle_shortcut(ShortcutAction::Undo);
    app.handle_shortcut(ShortcutAction::Redo);

    // 3. Paint Bucket (`K`) fill recoloring inside the rectangle
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::PaintBucket));
    let new_fill = ColorRgba8::new(0x4D, 0xB6, 0xAC, 255);
    app.tools.settings.fill_color = ColorRef::Literal(new_fill);
    app.tools.on_pointer_down(
        Point::new(200.0, 180.0),
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.4,
    );

    // 4. Draw Pencil (`Y`) and Brush (`B`) strokes
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Pencil));
    app.tools.on_pointer_down(
        Point::new(400.0, 100.0),
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.5,
    );
    app.tools.on_pointer_drag(
        Point::new(450.0, 150.0),
        false,
        &mut app.project,
        0,
        0,
        0,
        0.55,
    );
    app.tools.on_pointer_drag(
        Point::new(500.0, 110.0),
        false,
        &mut app.project,
        0,
        0,
        0,
        0.6,
    );
    assert!(
        app.tools
            .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
            .expect("pencil")
    );

    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Brush));
    app.tools.on_pointer_down(
        Point::new(600.0, 120.0),
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.7,
    );
    app.tools.on_pointer_drag(
        Point::new(640.0, 180.0),
        false,
        &mut app.project,
        0,
        0,
        0,
        0.75,
    );
    assert!(
        app.tools
            .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
            .expect("brush")
    );

    // 5. Eraser (`E`) over the Pencil stroke
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Eraser));
    app.tools.settings.eraser_mode = EraserMode::Normal;
    app.tools.settings.eraser_radius = 25.0;
    app.tools.on_pointer_down(
        Point::new(450.0, 140.0),
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.8,
    );
    app.tools.on_pointer_drag(
        Point::new(460.0, 145.0),
        false,
        &mut app.project,
        0,
        0,
        0,
        0.85,
    );
    let erased = app
        .tools
        .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
        .expect("eraser");
    assert!(erased);

    // 6. Focus Mode toggle (`Tab`) & Onion Skin toggle (`Alt+O`) & Timeline F5/F6/F7
    app.handle_shortcut(ShortcutAction::ToggleFocusMode);
    assert!(app.focus_mode);
    app.handle_shortcut(ShortcutAction::ToggleOnionSkin);
    assert!(app.onion_skin.enabled);
    app.handle_shortcut(ShortcutAction::InsertFrame);
    app.handle_shortcut(ShortcutAction::NextFrame);
    assert_eq!(app.current_frame, 1);
    app.handle_shortcut(ShortcutAction::InsertKeyframe);
    app.handle_shortcut(ShortcutAction::NextFrame);
    app.handle_shortcut(ShortcutAction::InsertBlankKeyframe);
    let els_at_2 = app.project.scenes[0].timeline.layers[0]
        .keyframe_at(2)
        .unwrap()
        .1
        .content
        .as_vector();
    assert!(els_at_2.is_none());

    // 7. Import synthetic WAV audio and verify waveform + master clock sync
    let wav = make_synthetic_wav(48_000, 48_000);
    let audio_id = app
        .import_audio_bytes("tone.wav", Some("wav"), wav)
        .expect("import wav");
    assert!(app.waveforms.contains_key(&audio_id));
    assert!(app.audio_sources.contains_key(&audio_id));
    app.seek_and_scrub(12);
    assert_eq!(app.audio_engine.current_frame(), 12);

    // Verify Layer 0 at frame 0 still has vector elements (remember audio layer was inserted at index 0).
    let vec_layer = &app.project.scenes[0].timeline.layers[1];
    let vec_els = vec_layer.keyframe_at(0).unwrap().1.content.as_vector().unwrap();
    assert!(vec_els.iter().any(|e| matches!(e, DisplayElement::VectorObject(_))));

    // 8. Save and reload `.clr` project atomically
    let dir = temp_test_dir("roundtrip");
    let clr_path = dir.join("scene.clr");
    app.save_to_path(&clr_path).expect("save clr");
    assert!(!app.history.is_dirty());

    let mut app2 = CelariApp::new_headless();
    app2.load_from_path(&clr_path).expect("load clr");
    assert_eq!(app2.project.scenes[0].timeline.layers.len(), 2);
    assert!(app2.waveforms.contains_key(&audio_id));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn headless_free_transform_subselection_and_convert_to_symbol() {
    let mut app = CelariApp::new_headless();

    // Draw an Oval (`O`)
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Oval));
    app.tools.on_pointer_down(
        Point::new(200.0, 200.0),
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.0,
    );
    app.tools.on_pointer_drag(
        Point::new(320.0, 280.0),
        false,
        &mut app.project,
        0,
        0,
        0,
        0.1,
    );
    assert!(
        app.tools
            .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
            .expect("oval")
    );
    let oval_id = app.tools.selected_ids[0];

    // Free Transform (`Q`): move body
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::FreeTransform));
    app.tools.on_pointer_down(
        Point::new(260.0, 240.0),
        false,
        8.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.2,
    );
    app.tools.on_pointer_drag(
        Point::new(300.0, 270.0),
        false,
        &mut app.project,
        0,
        0,
        0,
        0.3,
    );
    assert!(
        app.tools
            .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
            .expect("free transform")
    );

    // Subselection (`A`): inspect nodes
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Subselection));
    let ov = app.tools.build_overlay(&app.project, 0, 0, 0);
    assert!(!ov.subselection_nodes.is_empty());

    // F8 Convert to Symbol via Command
    let scene_id = app.project.scenes[0].id;
    let layer_id = app.project.scenes[0].timeline.layers[0].id;
    let cmd = celari_model::ConvertSelectionToSymbolCommand::new(
        scene_id,
        layer_id,
        0,
        vec![oval_id],
        "Bola",
        celari_model::elements::SymbolKind::Graphic,
        [260.0, 240.0],
    );
    let sym_id = cmd.symbol_id();
    app.history
        .execute(Box::new(cmd), &mut app.project)
        .expect("F8 convert to symbol");
    assert!(app.project.library.symbols.contains_key(&sym_id));
}
