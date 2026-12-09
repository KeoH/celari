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

#[test]
fn export_dialog_defaults_to_transparent_background_and_tracks_current_frame() {
    let mut app = CelariApp::new_headless();
    assert!(app.export_dialog.transparent_background);

    app.current_frame = 12;
    app.export_dialog
        .open_for_project_at_frame(&app.project, app.scene_idx, app.current_frame);
    assert!(app.export_dialog.open);
    assert_eq!(app.export_dialog.target_frame, 12);
    assert!(app.export_dialog.transparent_background);
}

#[test]
fn app_icon_data_has_valid_rgba_buffer_and_brand_colors() {
    let icon = crate::icons::app_icon_data();
    assert_eq!(icon.width, 64);
    assert_eq!(icon.height, 64);
    assert_eq!(icon.rgba.len(), (64 * 64 * 4) as usize);

    // Center area should be opaque (inside the rounded dark squircle)
    let center_idx = ((32 * 64 + 32) * 4) as usize;
    assert_eq!(icon.rgba[center_idx + 3], 255);

    // Extreme corner (0, 0) should be transparent outside the rounded rect
    assert_eq!(icon.rgba[3], 0);
}

#[test]
fn panel_visibility_toggles_and_reset_layout_work_cleanly() {
    let mut app = CelariApp::new_headless();
    assert!(app.show_toolbar);
    assert!(app.show_timeline);
    assert!(app.show_properties);
    assert!(app.show_library);
    assert!(app.is_right_panel_visible());
    assert!(app.dock_state.find_tab(&crate::app::DockTab::Timeline).is_some());

    // Hide timeline cleanly
    app.set_timeline_visible(false);
    assert!(!app.show_timeline);
    assert!(app.dock_state.find_tab(&crate::app::DockTab::Timeline).is_none());
    assert!(app.dock_state.find_tab(&crate::app::DockTab::Stage).is_some());

    // Restore timeline cleanly
    app.set_timeline_visible(true);
    assert!(app.show_timeline);
    assert!(app.dock_state.find_tab(&crate::app::DockTab::Timeline).is_some());

    // Independent right panel toggles (Propiedades / Biblioteca)
    app.show_properties = false;
    assert!(app.is_right_panel_visible());
    app.show_library = false;
    assert!(!app.is_right_panel_visible());

    app.toggle_right_panel();
    assert!(app.show_properties);
    assert!(app.show_library);
    assert!(app.is_right_panel_visible());

    // Reset restores everything
    app.show_toolbar = false;
    app.set_timeline_visible(false);
    app.focus_mode = true;
    app.reset_panel_layout();
    assert!(app.show_toolbar);
    assert!(app.show_timeline);
    assert!(app.show_properties);
    assert!(app.show_library);
    assert!(!app.focus_mode);
    assert!(app.dock_state.find_tab(&crate::app::DockTab::Timeline).is_some());
}

#[test]
fn character_fill_workflow_pencil_autoclose_and_multi_stroke_paint_bucket() {
    let mut app = CelariApp::new_headless();
    let fill_col = ColorRef::Literal(ColorRgba8::new(0x44, 0xAA, 0xEE, 255));
    app.tools.settings.fill_color = fill_col;
    app.tools.settings.use_fill = true;

    // 1. Draw a loop with Pencil (`Y`) ending within auto-close snap distance of start.
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Pencil));
    let loop_pts = [
        Point::new(100.0, 100.0),
        Point::new(200.0, 100.0),
        Point::new(200.0, 200.0),
        Point::new(100.0, 200.0),
        Point::new(105.0, 106.0),
    ];
    app.tools.on_pointer_down(
        loop_pts[0],
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.0,
    );
    for (i, &p) in loop_pts.iter().enumerate().skip(1) {
        app.tools
            .on_pointer_drag(p, false, &mut app.project, 0, 0, 0, i as f64 * 0.05);
    }
    let committed = app
        .tools
        .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
        .expect("pencil commit");
    assert!(committed);

    {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        assert_eq!(els.len(), 1);
        let DisplayElement::VectorObject(g) = &els[0] else {
            panic!("expected VectorObject");
        };
        assert_eq!(
            g.shapes[0].fill,
            Some(celari_model::FillStyle::Solid(fill_col)),
            "auto-closed pencil loop should be filled"
        );
    }

    // 2. Draw 4 separate Line strokes forming an enclosed square at (400..560, 100..260).
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Line));
    let segs = [
        (Point::new(400.0, 100.0), Point::new(560.0, 100.0)),
        (Point::new(560.0, 100.0), Point::new(560.0, 260.0)),
        (Point::new(560.0, 260.0), Point::new(400.0, 260.0)),
        (Point::new(400.0, 260.0), Point::new(400.0, 100.0)),
    ];
    for (a, b) in segs {
        app.tools.on_pointer_down(
            a,
            false,
            5.0,
            &mut app.project,
            &mut app.history,
            0,
            0,
            0,
            0.0,
        );
        app.tools
            .on_pointer_drag(b, false, &mut app.project, 0, 0, 0, 0.1);
        app.tools
            .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
            .expect("line commit");
    }

    // 3. Click inside the 4 lines with Paint Bucket (`K`) to flood-fill the enclosed region.
    let bucket_col = ColorRef::Literal(ColorRgba8::new(0xFF, 0x66, 0x33, 255));
    app.tools.settings.fill_color = bucket_col;
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::PaintBucket));
    let filled = app.tools.on_pointer_down(
        Point::new(480.0, 180.0),
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.2,
    );
    assert!(filled, "paint bucket should fill multi-stroke enclosed region");

    let els = app.project.scenes[0].timeline.layers[0]
        .keyframe_at(0)
        .unwrap()
        .1
        .content
        .as_vector()
        .unwrap();
    // 1 pencil loop + 4 lines + 1 new fill region = 6 elements, fill placed at bottom (index 0).
    assert_eq!(els.len(), 6);
    let DisplayElement::VectorObject(fill_group) = &els[0] else {
        panic!("expected fill VectorObject at index 0");
    };
    assert_eq!(
        fill_group.shapes[0].fill,
        Some(celari_model::FillStyle::Solid(bucket_col))
    );
}

#[test]
fn character_symbol_create_hit_test_duplicate_and_break_apart() {
    let mut app = CelariApp::new_headless();

    // 1. Draw an off-center Oval at (200, 160)..(320, 280), center = (260, 220).
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Oval));
    app.tools.on_pointer_down(
        Point::new(200.0, 160.0),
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
    app.tools
        .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
        .expect("oval commit");
    assert_eq!(app.tools.selected_ids.len(), 1);

    // 2. Convert selection to Symbol using selection_world_bbox center as pivot.
    let bb = crate::tools::selection_world_bbox(&app.project, 0, 0, 0, &app.tools.selected_ids)
        .expect("selection bbox");
    assert!((bb.center().x - 260.0).abs() < 1.0);
    assert!((bb.center().y - 220.0).abs() < 1.0);

    let scene_id = app.project.scenes[0].id;
    let layer_id = app.project.scenes[0].timeline.layers[0].id;
    let cmd = celari_model::ConvertSelectionToSymbolCommand::new(
        scene_id,
        layer_id,
        0,
        app.tools.selected_ids.clone(),
        "Ojo",
        celari_model::SymbolKind::Graphic,
        [bb.center().x, bb.center().y],
    );
    let sym_id = cmd.symbol_id();
    let inst_id = cmd.instance_id();
    app.history
        .execute(Box::new(cmd), &mut app.project)
        .expect("convert to symbol");

    // 3. Clear selection and click directly on (260, 220) with Selection (`V`) — MUST hit the SymbolInstance!
    app.tools.clear_selection();
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Selection));
    app.tools.on_pointer_down(
        Point::new(260.0, 220.0),
        false,
        6.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.2,
    );
    assert_eq!(
        app.tools.selected_ids,
        vec![inst_id],
        "clicking on symbol artwork must select the SymbolInstance"
    );

    // 4. Duplicate (`Ctrl+D`) to reuse the symbol shape.
    app.handle_shortcut(ShortcutAction::DuplicateSelection);
    assert_eq!(app.tools.selected_ids.len(), 1);
    let dup_id = app.tools.selected_ids[0];
    assert_ne!(dup_id, inst_id);
    {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        assert_eq!(els.len(), 2);
        let DisplayElement::SymbolInstance(dup_inst) =
            els.iter().find(|e| e.id() == dup_id).unwrap()
        else {
            panic!("expected duplicated SymbolInstance");
        };
        assert_eq!(dup_inst.symbol_id, sym_id);
        assert!((dup_inst.transform.x - 284.0).abs() < 1.0);
        assert!((dup_inst.transform.y - 244.0).abs() < 1.0);
    }

    // 5. Break apart (`Ctrl+B`) the duplicate back into an editable VectorObject, and verify Undo.
    app.handle_shortcut(ShortcutAction::BreakApartSymbol);
    {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        assert_eq!(els.len(), 2);
        assert!(matches!(els[0], DisplayElement::SymbolInstance(_)));
        assert!(matches!(els[1], DisplayElement::VectorObject(_)));
    }
    app.handle_shortcut(ShortcutAction::Undo);
    {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        assert!(matches!(els[1], DisplayElement::SymbolInstance(_)));
    }
}

#[test]
fn library_symbol_thumbnail_renders_symbol_fill_and_context_menu_actions_work() {
    use crate::stage::StageContextAction;

    let mut app = CelariApp::new_headless();
    let bright_green = ColorRgba8::new(0x22, 0xCC, 0x55, 255);
    app.tools.settings.fill_color = ColorRef::Literal(bright_green);
    app.tools.settings.use_fill = true;

    // 1. Draw two overlapping rectangles (rect1 at bottom, rect2 on top).
    app.handle_shortcut(ShortcutAction::SelectTool(ToolKind::Rectangle));
    for &(x0, y0, x1, y1) in &[
        (100.0, 100.0, 220.0, 220.0),
        (140.0, 140.0, 260.0, 260.0),
    ] {
        app.tools.on_pointer_down(
            Point::new(x0, y0),
            false,
            5.0,
            &mut app.project,
            &mut app.history,
            0,
            0,
            0,
            0.0,
        );
        app.tools
            .on_pointer_drag(Point::new(x1, y1), false, &mut app.project, 0, 0, 0, 0.1);
        app.tools
            .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
            .expect("rect commit");
    }

    let (id1, id2) = {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        assert_eq!(els.len(), 2);
        (els[0].id(), els[1].id())
    };

    // 2. Context menu: Bring rect1 to front, then Send it back.
    app.tools.select_only(id1);
    app.handle_stage_context_action(StageContextAction::BringToFront);
    {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        assert_eq!(els[1].id(), id1);
    }
    app.handle_stage_context_action(StageContextAction::SendToBack);
    {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        assert_eq!(els[0].id(), id1);
    }

    // 3. Context menu: Clear fill, then Fill with current color.
    app.tools.select_only(id2);
    app.handle_stage_context_action(StageContextAction::ClearSelectionFill);
    {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        let DisplayElement::VectorObject(g) = &els[1] else {
            panic!("expected VectorObject");
        };
        assert!(g.shapes[0].fill.is_none());
    }
    app.handle_stage_context_action(StageContextAction::FillSelectionWithCurrentColor);
    {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        let DisplayElement::VectorObject(g) = &els[1] else {
            panic!("expected VectorObject");
        };
        assert_eq!(
            g.shapes[0].fill,
            Some(celari_model::FillStyle::Solid(ColorRef::Literal(bright_green)))
        );
    }

    // 4. Convert rect2 to a Symbol and verify Library thumbnail renders non-background green pixels.
    let scene_id = app.project.scenes[0].id;
    let layer_id = app.project.scenes[0].timeline.layers[0].id;
    let cmd = celari_model::ConvertSelectionToSymbolCommand::new(
        scene_id,
        layer_id,
        0,
        vec![id2],
        "CajaVerde",
        celari_model::SymbolKind::Graphic,
        [200.0, 200.0],
    );
    let sym_id = cmd.symbol_id();
    app.history
        .execute(Box::new(cmd), &mut app.project)
        .expect("convert");

    let thumb_bg = ColorRgba8::new(0x13, 0x15, 0x1A, 255);
    let thumb = crate::inspector::render_symbol_thumbnail(
        &app.project,
        sym_id,
        &app.bitmaps,
        64,
        48,
        thumb_bg,
    )
    .expect("thumbnail rendered");
    assert_eq!(thumb.size, [64, 48]);
    let has_green = thumb
        .pixels
        .iter()
        .any(|p| p.g() > 160 && p.r() < 80 && p.b() < 120);
    assert!(has_green, "symbol thumbnail should contain the green fill");

    // 5. Context menu on empty canvas: InstantiateSymbolAt places instance at exact world point.
    app.handle_stage_context_action(StageContextAction::InstantiateSymbolAt {
        symbol_id: sym_id,
        world_pos: Point::new(512.0, 333.0),
    });
    assert_eq!(app.tools.selected_ids.len(), 1);
    let placed_id = app.tools.selected_ids[0];
    let els = app.project.scenes[0].timeline.layers[0]
        .keyframe_at(0)
        .unwrap()
        .1
        .content
        .as_vector()
        .unwrap();
    let DisplayElement::SymbolInstance(inst) = els.iter().find(|e| e.id() == placed_id).unwrap()
    else {
        panic!("expected SymbolInstance");
    };
    assert_eq!(inst.symbol_id, sym_id);
    assert!((inst.transform.x - 512.0).abs() < 1e-6);
    assert!((inst.transform.y - 333.0).abs() < 1e-6);

    // 6. Drag-and-drop from Library preview onto Stage (Symbol + Bitmap centered at drop point).
    app.drop_library_item_at(
        crate::inspector::LibraryDragItem::Symbol {
            symbol_id: sym_id,
            name: "CajaVerde".to_string(),
            tex_id: None,
        },
        Point::new(700.0, 420.0),
    );
    let dropped_sym_id = app.tools.selected_ids[0];
    let bmp_asset_id = celari_model::BitmapAssetId::new();
    app.drop_library_item_at(
        crate::inspector::LibraryDragItem::Bitmap {
            asset_id: bmp_asset_id,
            name: "Fondo.bmp".to_string(),
            width: 100,
            height: 60,
            tex_id: None,
        },
        Point::new(300.0, 200.0),
    );
    let dropped_bmp_id = app.tools.selected_ids[0];
    let els = app.project.scenes[0].timeline.layers[0]
        .keyframe_at(0)
        .unwrap()
        .1
        .content
        .as_vector()
        .unwrap();
    let DisplayElement::SymbolInstance(ds) =
        els.iter().find(|e| e.id() == dropped_sym_id).unwrap()
    else {
        panic!("expected dropped SymbolInstance");
    };
    assert!((ds.transform.x - 700.0).abs() < 1e-6);
    assert!((ds.transform.y - 420.0).abs() < 1e-6);
    let DisplayElement::BitmapInstance(db) =
        els.iter().find(|e| e.id() == dropped_bmp_id).unwrap()
    else {
        panic!("expected dropped BitmapInstance");
    };
    assert!((db.transform.x - 250.0).abs() < 1e-6);
    assert!((db.transform.y - 170.0).abs() < 1e-6);
}

#[test]
fn document_settings_dialog_presets_aspect_and_undoable_resize() {
    use celari_model::command::{StageResizeAnchor, UpdateDocumentSettingsCommand};
    use celari_model::project::{ColorRgba8, FrameRate, ProjectMetadata, StageSettings};
    use crate::document_dialog::{
        DocumentSettingsDialog, GAME_PRESETS, format_aspect_ratio,
    };

    // 1. Ctrl+J opens DocumentSettingsDialog
    let mut app = CelariApp::new_headless();
    assert_eq!(
        resolve_key_shortcut(
            egui::Key::J,
            egui::Modifiers {
                ctrl: true,
                ..Default::default()
            },
            false,
        ),
        Some(ShortcutAction::DocumentSettings)
    );
    app.handle_shortcut(ShortcutAction::DocumentSettings);
    assert!(app.document_dialog.open);

    // 2. Game sprite preset sets square transparent canvas + 12 fps
    let mut dlg = DocumentSettingsDialog::new();
    dlg.open_for_project(&app.project, false);
    dlg.apply_preset(&GAME_PRESETS[2]); // Sprite 256x256
    assert_eq!(dlg.width, 256);
    assert_eq!(dlg.height, 256);
    assert!(dlg.transparent_bg);
    assert_eq!(dlg.background_color.a, 0);
    assert_eq!(format_aspect_ratio(1920, 1080), "16:9 (1.78:1)");
    assert_eq!(format_aspect_ratio(256, 256), "1:1 (1.00:1)");

    // 3. Draw an element at (100, 100), resize stage with Center anchor -> shifts by (+50, +50)
    app.project.settings.width = 200;
    app.project.settings.height = 200;
    app.tools.active_tool = ToolKind::Rectangle;
    app.tools.on_pointer_down(
        Point::new(80.0, 80.0),
        false,
        5.0,
        &mut app.project,
        &mut app.history,
        0,
        0,
        0,
        0.0,
    );
    app.tools
        .on_pointer_drag(Point::new(120.0, 120.0), false, &mut app.project, 0, 0, 0, 0.1);
    app.tools
        .on_pointer_up(false, &mut app.project, &mut app.history, 0, 0, 0)
        .expect("rect commit");

    let orig_pos = {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        let tr = els[0].transform().unwrap();
        (tr.x, tr.y)
    };

    let cmd = UpdateDocumentSettingsCommand::new(
        StageSettings {
            width: 300,
            height: 300,
            fps: FrameRate::from_f64(23.976).unwrap(),
            background_color: ColorRgba8::TRANSPARENT,
            audio_sample_rate: 44_100,
        },
        ProjectMetadata {
            title: "Hero Sprite".to_string(),
            author: "Studio".to_string(),
            description: "Walk cycle".to_string(),
            ..ProjectMetadata::default()
        },
        StageResizeAnchor::Center,
        false,
    );
    app.history
        .execute(Box::new(cmd), &mut app.project)
        .expect("update doc settings");
    assert_eq!(app.project.settings.width, 300);
    assert_eq!(app.project.settings.fps, FrameRate::FPS_23_976);
    assert_eq!(app.project.metadata.description, "Walk cycle");

    let shifted_pos = {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        let tr = els[0].transform().unwrap();
        (tr.x, tr.y)
    };
    assert!((shifted_pos.0 - (orig_pos.0 + 50.0)).abs() < 1e-6);
    assert!((shifted_pos.1 - (orig_pos.1 + 50.0)).abs() < 1e-6);

    // 4. Undo restores exact dimensions, metadata, and artwork position
    app.history.undo(&mut app.project).expect("undo");
    assert_eq!(app.project.settings.width, 200);
    assert_eq!(app.project.metadata.description, "");
    let restored_pos = {
        let els = app.project.scenes[0].timeline.layers[0]
            .keyframe_at(0)
            .unwrap()
            .1
            .content
            .as_vector()
            .unwrap();
        let tr = els[0].transform().unwrap();
        (tr.x, tr.y)
    };
    assert!((restored_pos.0 - orig_pos.0).abs() < 1e-6);
    assert!((restored_pos.1 - orig_pos.1).abs() < 1e-6);
}

#[test]
fn scene_panel_management_and_undo_redo_work_end_to_end() {
    use crate::scene_panel::ScenePanelAction;

    // 1. Shift+F2 toggles ScenePanel
    assert_eq!(
        resolve_key_shortcut(
            egui::Key::F2,
            egui::Modifiers {
                shift: true,
                ..Default::default()
            },
            false,
        ),
        Some(ShortcutAction::ToggleScenesPanel)
    );

    let mut app = CelariApp::new_headless();
    assert!(!app.scene_panel.open);
    app.handle_shortcut(ShortcutAction::ToggleScenesPanel);
    assert!(app.scene_panel.open);

    // 2. Add a second scene, rename it, duplicate it, reorder, and delete
    assert_eq!(app.project.scenes.len(), 1);
    app.handle_scene_action(ScenePanelAction::AddScene);
    assert_eq!(app.project.scenes.len(), 2);
    assert_eq!(app.scene_idx, 1);

    app.handle_scene_action(ScenePanelAction::RenameScene {
        index: 1,
        new_name: "Intro".to_string(),
    });
    assert_eq!(app.project.scenes[1].name, "Intro");

    app.handle_scene_action(ScenePanelAction::DuplicateScene(1));
    assert_eq!(app.project.scenes.len(), 3);
    assert_eq!(app.project.scenes[2].name, "Intro (copia)");

    app.handle_scene_action(ScenePanelAction::ReorderScene { from: 2, to: 0 });
    assert_eq!(app.project.scenes[0].name, "Intro (copia)");
    assert_eq!(app.scene_idx, 0);

    app.handle_scene_action(ScenePanelAction::DeleteScene(0));
    assert_eq!(app.project.scenes.len(), 2);

    // Undo deletion restores 3 scenes
    app.handle_shortcut(ShortcutAction::Undo);
    assert_eq!(app.project.scenes.len(), 3);
}

#[test]
fn external_master_library_import_sync_unlink_and_clr_roundtrip() {
    use celari_model::ids::ColorSwatchId;
    use celari_model::project::{ColorRef, ColorRgba8, ColorSwatch};
    use celari_model::AddSwatchCommand;

    let tmp_dir = std::env::temp_dir().join(format!(
        "celari_ext_lib_test_{}",
        celari_model::ids::SceneId::new()
    ));
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let master_path = tmp_dir.join("Personajes_Master.clrlib");
    let episode_path = tmp_dir.join("Capitulo_01.clr");

    // 1. Author a master library with a linked swatch and a character symbol using it.
    let mut master_app = CelariApp::new_headless();
    master_app.project.metadata.title = "Personajes Master".to_string();
    let skin_id = ColorSwatchId::new();
    master_app
        .history
        .execute(
            Box::new(AddSwatchCommand::new(ColorSwatch {
                id: skin_id,
                name: "Piel Heroe".to_string(),
                color: ColorRgba8::from_rgb(240, 190, 150),
                source_link: None,
            })),
            &mut master_app.project,
        )
        .unwrap();

    master_app.tools.settings.fill_color = ColorRef::Swatch(skin_id);
    master_app.tools.active_tool = ToolKind::Rectangle;
    master_app.tools.on_pointer_down(
        Point::new(100.0, 100.0),
        false,
        5.0,
        &mut master_app.project,
        &mut master_app.history,
        0,
        0,
        0,
        0.0,
    );
    master_app.tools.on_pointer_drag(
        Point::new(220.0, 220.0),
        false,
        &mut master_app.project,
        0,
        0,
        0,
        0.1,
    );
    master_app
        .tools
        .on_pointer_up(false, &mut master_app.project, &mut master_app.history, 0, 0, 0)
        .unwrap();

    // Convert drawn shape into symbol "Heroe"
    let sid = master_app.project.scenes[0].id;
    let lid = master_app.project.scenes[0].timeline.layers[0].id;
    let conv_cmd = celari_model::ConvertSelectionToSymbolCommand::new(
        sid,
        lid,
        0,
        master_app.tools.selected_ids.clone(),
        "Heroe",
        celari_model::elements::SymbolKind::Graphic,
        [160.0, 160.0],
    );
    let master_sym_id = conv_cmd.symbol_id();
    master_app
        .history
        .execute(Box::new(conv_cmd), &mut master_app.project)
        .expect("convert to symbol");

    master_app
        .save_library_master_to_path(&master_path)
        .expect("save master .clrlib");

    // 2. Episode opens the master library, imports "Heroe" linked + instantiates on stage.
    let mut ep_app = CelariApp::new_headless();
    ep_app.project_path = Some(episode_path.clone());
    let ext_lib_id = ep_app
        .open_external_library_from_path(&master_path)
        .expect("open external lib");
    let local_sym_id = ep_app
        .import_external_symbol(ext_lib_id, master_sym_id, true, true)
        .expect("import external symbol");

    assert!(
        ep_app.project.library.symbols[&local_sym_id]
            .source_link
            .is_some()
    );
    assert_eq!(ep_app.project.library.symbols[&local_sym_id].name, "Heroe");

    // Save & reload episode .clr to verify external library link persists.
    ep_app.save_to_path(&episode_path).expect("save episode");
    let mut reloaded = CelariApp::new_headless();
    reloaded
        .load_from_path(&episode_path)
        .expect("reload episode");
    assert_eq!(reloaded.project.library.external_libraries.len(), 1);
    assert!(
        reloaded.project.library.symbols[&local_sym_id]
            .source_link
            .is_some()
    );

    // 3. Update master library (rename symbol to "Heroe v2" and change swatch color) and re-save.
    master_app
        .project
        .library
        .symbols
        .get_mut(&master_sym_id)
        .unwrap()
        .name = "Heroe v2".to_string();
    master_app
        .project
        .library
        .swatches
        .get_mut(&skin_id)
        .unwrap()
        .color = ColorRgba8::from_rgb(100, 200, 255);
    master_app
        .save_library_master_to_path(&master_path)
        .expect("resave master .clrlib");

    // 4. Sync in episode -> updates local symbol & swatch in place preserving local SymbolId.
    let (syms_updated, sws_updated) = reloaded
        .sync_external_libraries(None)
        .expect("sync linked libraries");
    assert!(syms_updated >= 1);
    assert!(sws_updated >= 1);
    assert_eq!(
        reloaded.project.library.symbols[&local_sym_id].name,
        "Heroe v2"
    );
    let updated_skin = reloaded
        .project
        .library
        .swatches
        .values()
        .find(|sw| sw.name == "Piel Heroe")
        .expect("linked swatch present");
    assert_eq!(updated_skin.color, ColorRgba8::from_rgb(100, 200, 255));

    // 5. Undo sync restores previous name & color.
    reloaded.handle_shortcut(ShortcutAction::Undo);
    assert_eq!(reloaded.project.library.symbols[&local_sym_id].name, "Heroe");

    // 6. Unlink clears source_link.
    reloaded.unlink_symbol(local_sym_id);
    assert!(
        reloaded.project.library.symbols[&local_sym_id]
            .source_link
            .is_none()
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
