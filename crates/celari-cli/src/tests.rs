use std::path::PathBuf;

use celari_model::elements::{
    ColorEffect, DisplayElement, FillStyle, PathElement, SerializableBezPath, SymbolInstance,
    SymbolPlayback, Transform2D, VectorGroup, VectorShape,
};
use celari_model::ids::{ColorSwatchId, ElementId, LayerId, SymbolId};
use celari_model::io::AssetStore;
use celari_model::project::{BlendMode, ColorRef, Project};
use celari_model::timeline::{KeyframeContent, Layer, LayerKind};
use serde_json::json;

use crate::{
    BatchRequest, ContactSheetOptions, RenderFrameOptions, apply_batch, build_schema,
    inspect_project, parse_svg_path, polygon_path, render_contact_sheet_bytes,
    render_frame_to_png_bytes, star_path, validate_project,
};

#[test]
fn svg_path_parser_handles_all_commands_and_compact_syntax() {
    // M, H, V, L, C, S, Q, T, A (compact flags 01), Z + relative variants
    let d = "M10-20 h30 v40 L50,60 C60 60 70 80 80 80 S100 100 110 100 Q120 80 130 100 T150 100 A25 25 0 01175 125 a10 20 30 10-15 15 z";
    let path = parse_svg_path(d).expect("valid SVG path");
    assert!(matches!(path.elements.first(), Some(PathElement::MoveTo([x, y])) if (*x - 10.0).abs() < 1e-9 && (*y + 20.0).abs() < 1e-9));
    assert!(matches!(path.elements.last(), Some(PathElement::ClosePath)));
    // Must convert cleanly to kurbo::BezPath with finite coordinates
    let kurbo_path = path.to_kurbo();
    assert!(kurbo_path.elements().len() >= 10);

    // Compact decimals like .5.5
    let compact = parse_svg_path("M.5.5l.5-.5").expect("compact decimals");
    assert_eq!(compact.elements.len(), 2);
}

#[test]
fn polygon_and_star_generators_produce_closed_paths() {
    let hex = polygon_path(100.0, 100.0, 50.0, 6, 0.0).expect("hexagon");
    assert_eq!(hex.elements.len(), 7); // 1 MoveTo + 5 LineTo + 1 ClosePath
    assert!(matches!(hex.elements.last(), Some(PathElement::ClosePath)));

    let star = star_path(100.0, 100.0, 60.0, 25.0, 5, 0.0).expect("5-point star");
    assert_eq!(star.elements.len(), 11); // 1 MoveTo + 9 LineTo + 1 ClosePath
    assert!(matches!(star.elements.last(), Some(PathElement::ClosePath)));
}

#[test]
fn batch_ops_aliases_tweens_symbols_camera_and_dry_run() {
    let mut project = Project::new_default();
    let mut assets = AssetStore::new();

    let req: BatchRequest = serde_json::from_value(json!({
        "ops": [
            { "op": "set_stage", "width": 640, "height": 360, "fps": 24, "background_color": "#FFFFFF", "title": "TestAnim" },
            { "op": "add_swatch", "name": "BrandBlue", "color": "#2266CC", "as": "$blue" },
            { "op": "add_layer", "name": "Hero", "as": "$hero_layer" },
            { "op": "insert_frames", "layer": "$hero_layer", "frame": 0, "count": 11 },
            {
                "op": "add_rect",
                "layer": "$hero_layer",
                "frame": 0,
                "x": -25, "y": -25, "width": 50, "height": 50,
                "fill": "swatch:$blue",
                "transform": { "x": 100, "y": 180 },
                "as": "$box"
            },
            { "op": "insert_keyframe", "layer": "$hero_layer", "frame": 11 },
            {
                "op": "transform_element",
                "layer": "$hero_layer",
                "frame": 11,
                "element": "$box",
                "transform": { "x": 540, "y": 180, "rotation_deg": 90.0 }
            },
            { "op": "set_tween", "layer": "$hero_layer", "frame": 0, "preset": "ease_in_out" },
            { "op": "create_symbol", "name": "StarBadge", "as": "$star_sym" },
            {
                "op": "add_star",
                "symbol": "$star_sym",
                "layer": "Layer 1",
                "frame": 0,
                "cx": 0, "cy": 0, "outer_radius": 20, "inner_radius": 8, "points": 5,
                "fill": "#FFAA00"
            },
            {
                "op": "add_symbol_instance",
                "layer": "$hero_layer",
                "frame": 0,
                "symbol": "$star_sym",
                "transform": { "x": 320, "y": 90 }
            },
            {
                "op": "set_camera_keyframe",
                "frame": 0,
                "position": [0, 0],
                "zoom": 1.0,
                "duration": 12
            }
        ]
    }))
    .expect("valid batch JSON");

    // Dry-run leaves original project untouched
    let original_title = project.metadata.title.clone();
    let dry = apply_batch(&mut project, &mut assets, &req, true).expect("dry run succeeds");
    assert!(dry.dry_run);
    assert!(dry.aliases.contains_key("$box"));
    assert_eq!(project.metadata.title, original_title);

    // Real apply mutates project
    let res = apply_batch(&mut project, &mut assets, &req, false).expect("apply succeeds");
    assert!(!res.dry_run);
    assert_eq!(res.ops_applied, 12);
    assert_eq!(project.metadata.title, "TestAnim");
    assert_eq!(project.scenes[0].timeline.total_frames(), 12);

    // Inspect midpoint frame 5 and verify bounding boxes
    let insp = inspect_project(&project, &assets, None, Some(5), true).expect("inspect succeeds");
    let eval = insp.evaluated_frame.expect("evaluated frame present");
    let hero = eval.layers.iter().find(|l| l.name == "Hero").expect("Hero layer");
    assert!(hero.drawable_count >= 1);
    let bbox = hero.drawables[0].world_bbox.expect("box has world bbox");
    // Midpoint x should be between 100 and 540
    let mid_x = 0.5 * (bbox[0] + bbox[2]);
    assert!(mid_x > 200.0 && mid_x < 440.0, "unexpected tweened mid_x={mid_x}");

    // Validation should pass with zero errors
    let val = validate_project(&project, &assets);
    assert!(val.valid, "validation errors: {:?}", val.errors);
}

#[test]
fn examples_ai_bouncing_ball_runs_and_renders_valid_png_and_sheet() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let example_path = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .join("examples/ai_bouncing_ball.json");

    if !example_path.exists() {
        return;
    }

    let raw = std::fs::read_to_string(&example_path).expect("read example json");
    let req: BatchRequest = serde_json::from_str(&raw).expect("parse example json");

    let mut project = Project::new_default();
    let mut assets = AssetStore::new();
    let res = apply_batch(&mut project, &mut assets, &req, false).expect("apply bouncing ball");
    assert!(res.ops_applied > 0);
    assert_eq!(project.scenes[0].timeline.total_frames(), 24);

    let val = validate_project(&project, &assets);
    assert!(val.valid, "bouncing ball validation errors: {:?}", val.errors);

    // Render frame 12 with grid and onion skin
    let fopts = RenderFrameOptions {
        frame: 12,
        scale: 0.25,
        grid: true,
        onion_skin: true,
        ..RenderFrameOptions::default()
    };
    let (freport, png_bytes) =
        render_frame_to_png_bytes(&project, &assets, &fopts).expect("render frame");
    assert_eq!(freport.width, 320);
    assert_eq!(freport.height, 180);
    assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");

    // Render 4-frame contact sheet
    let sopts = ContactSheetOptions {
        frames: Some(vec![0, 6, 12, 18]),
        cols: 2,
        thumb_width: 160,
        ..ContactSheetOptions::default()
    };
    let (sreport, sheet_bytes) =
        render_contact_sheet_bytes(&project, &assets, &sopts).expect("render contact sheet");
    assert_eq!(sreport.cols, 2);
    assert_eq!(sreport.rows, 2);
    assert_eq!(&sheet_bytes[0..8], b"\x89PNG\r\n\x1a\n");
}

#[test]
fn validate_catches_dangling_refs_and_non_finite_floats() {
    let mut project = Project::new_default();
    let assets = AssetStore::new();

    // Add a masked layer with dangling mask_id
    let mut bad_layer = Layer::new_default("BadMask");
    bad_layer.kind = LayerKind::Masked {
        mask_id: LayerId::new(),
    };

    // Add an element with dangling swatch + NaN transform + dangling symbol
    if let Some(kf) = bad_layer.keyframes.get_mut(&0) {
        kf.content = KeyframeContent::Vector(vec![
            DisplayElement::VectorObject(VectorGroup {
                id: ElementId::new(),
                shapes: vec![VectorShape {
                    id: ElementId::new(),
                    path: SerializableBezPath::new(vec![PathElement::MoveTo([0.0, 0.0])]),
                    fill: Some(FillStyle::Solid(ColorRef::Swatch(ColorSwatchId::new()))),
                    stroke: None,
                    fill_rule: Default::default(),
                }],
                transform: Transform2D {
                    x: f64::NAN,
                    ..Transform2D::IDENTITY
                },
            }),
            DisplayElement::SymbolInstance(SymbolInstance {
                id: ElementId::new(),
                symbol_id: SymbolId::new(),
                transform: Transform2D::IDENTITY,
                color_effect: ColorEffect::default(),
                playback: SymbolPlayback::Loop,
                first_frame: 0,
                blend_mode: BlendMode::Normal,
            }),
        ]);
    }
    project.scenes[0].timeline.layers.push(bad_layer);

    let report = validate_project(&project, &assets);
    assert!(!report.valid);
    let codes: Vec<&str> = report.errors.iter().map(|e| e.code.as_str()).collect();
    assert!(codes.contains(&"dangling_mask_id"));
    assert!(codes.contains(&"dangling_swatch_id"));
    assert!(codes.contains(&"non_finite_float"));
    assert!(codes.contains(&"dangling_symbol_id"));
}

#[test]
fn schema_catalog_is_valid_json() {
    let schema = build_schema();
    assert_eq!(schema["name"], "celari-cli");
    assert!(schema["ops"].as_array().is_some_and(|a| a.len() >= 30));
}

#[test]
fn mcp_base64_matches_rfc4648_and_png_magic() {
    use crate::mcp::base64_encode;
    assert_eq!(base64_encode(b""), "");
    assert_eq!(base64_encode(b"f"), "Zg==");
    assert_eq!(base64_encode(b"fo"), "Zm8=");
    assert_eq!(base64_encode(b"foo"), "Zm9v");
    assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    assert_eq!(base64_encode(b"\x89PNG\r\n\x1a\n"), "iVBORw0KGgo=");
}

#[test]
fn mcp_stdio_end_to_end_session() {
    use std::io::Cursor;
    use crate::mcp::run_server_io;

    let tmp_clr = std::env::temp_dir().join(format!(
        "celari_mcp_test_{}.clr",
        uuid::Uuid::new_v4()
    ));
    let clr_str = tmp_clr.to_string_lossy().to_string();

    let messages = vec![
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2024-11-05" }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "ping"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "celari_new_project",
                "arguments": {
                    "path": clr_str,
                    "title": "MCP_Test",
                    "width": 320,
                    "height": 180,
                    "fps": 24,
                    "bg": "#10141C"
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "celari_apply_ops",
                "arguments": {
                    "path": clr_str,
                    "ops": [
                        { "op": "insert_frames", "layer": "Layer 1", "frame": 0, "count": 5 },
                        { "op": "add_oval", "layer": "Layer 1", "frame": 0, "cx": 0, "cy": 0, "rx": 30, "ry": 30, "fill": "#E5904D", "transform": { "x": 80, "y": 90 }, "as": "$dot" },
                        { "op": "insert_keyframe", "layer": "Layer 1", "frame": 5 },
                        { "op": "transform_element", "layer": "Layer 1", "frame": 5, "element": "$dot", "transform": { "x": 240, "y": 90 } },
                        { "op": "set_tween", "layer": "Layer 1", "frame": 0, "preset": "ease_in_out" }
                    ]
                }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "celari_validate",
                "arguments": { "path": clr_str }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "celari_render_frame",
                "arguments": { "path": clr_str, "frame": 3, "grid": true }
            }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "celari_render_contact_sheet",
                "arguments": { "path": clr_str, "frames": [0, 3, 5], "cols": 3, "thumb_width": 120 }
            }
        }),
    ];

    let input_ndjson: String = messages
        .iter()
        .map(|m| serde_json::to_string(m).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";

    let mut out_buf: Vec<u8> = Vec::new();
    run_server_io(Cursor::new(input_ndjson.as_bytes()), &mut out_buf).expect("mcp session");
    let _ = std::fs::remove_file(&tmp_clr);

    let out_str = String::from_utf8(out_buf).expect("utf8 output");
    let responses: Vec<serde_json::Value> = out_str
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json line"))
        .collect();

    // 9 messages sent, 1 notification -> 8 responses
    assert_eq!(responses.len(), 8);

    // 1. initialize
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "celari-cli");

    // 2. ping
    assert_eq!(responses[1]["id"], 2);

    // 3. tools/list
    let tools = responses[2]["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 8);
    let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in [
        "celari_schema",
        "celari_new_project",
        "celari_inspect",
        "celari_validate",
        "celari_apply_ops",
        "celari_render_frame",
        "celari_render_contact_sheet",
        "celari_export",
    ] {
        assert!(tool_names.contains(&expected), "missing tool {expected}");
    }

    // 4. new_project
    assert_eq!(responses[3]["id"], 4);
    assert!(responses[3]["result"]["isError"].is_null());

    // 5. apply_ops
    assert_eq!(responses[4]["id"], 5);
    assert!(responses[4]["result"]["isError"].is_null());

    // 6. validate
    let val_text = responses[5]["result"]["content"][0]["text"].as_str().unwrap();
    let val_json: serde_json::Value = serde_json::from_str(val_text).unwrap();
    assert_eq!(val_json["valid"], true);

    // 7. render_frame (text + base64 PNG image block)
    let rf_content = responses[6]["result"]["content"].as_array().unwrap();
    assert_eq!(rf_content.len(), 2);
    assert_eq!(rf_content[0]["type"], "text");
    assert_eq!(rf_content[1]["type"], "image");
    assert_eq!(rf_content[1]["mimeType"], "image/png");
    assert!(
        rf_content[1]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo"),
        "expected PNG base64 header"
    );

    // 8. render_contact_sheet (text + base64 PNG image block)
    let cs_content = responses[7]["result"]["content"].as_array().unwrap();
    assert_eq!(cs_content.len(), 2);
    assert_eq!(cs_content[0]["type"], "text");
    assert_eq!(cs_content[1]["type"], "image");
    assert_eq!(cs_content[1]["mimeType"], "image/png");
    assert!(
        cs_content[1]["data"]
            .as_str()
            .unwrap()
            .starts_with("iVBORw0KGgo"),
        "expected PNG base64 header"
    );
}
