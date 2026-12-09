//! Machine-readable JSON catalog of all `celari-cli` subcommands and `apply` batch operations.

use serde_json::{Value, json};

/// Builds a self-describing JSON schema & command catalog for AI agents.
pub fn build_schema() -> Value {
    json!({
        "name": "celari-cli",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Headless CLI and programmatic automation layer for Celari 2D vector animation studio",
        "conventions": {
            "coordinate_system": "Top-left origin (0, 0), +x right, +y down, stage width x height in logical pixels",
            "layer_z_order": "layers[0] is bottom-most (background); layers[len-1] is top-most (foreground)",
            "frames": "0-indexed integer frames; keyframes cover [start_frame, start_frame + duration)",
            "aliases": "Any op that creates an entity accepts \"as\": \"$name\" and later ops can reference \"$name\" in place of a UUID",
            "by_name_resolution": "scene accepts 0-based index, UUID, $alias, or name; layer/symbol/swatch/asset accept UUID, $alias, or exact name",
            "color_syntax": "Hex \"#RGB\", \"#RGBA\", \"#RRGGBB\", \"#RRGGBBAA\", or linked swatch \"swatch:<name|uuid|$alias>\" or \"$swatch_alias\"",
            "fill_syntax": "Either a color string (solid fill) or { \"type\": \"solid|linear_gradient|radial_gradient\", ... }",
            "stroke_syntax": "{ \"color\": <color>, \"width\": <f64>, \"cap\"?: \"butt|round|square\", \"join\"?: \"miter|round|bevel\", \"miter_limit\"?: <f64> }",
            "transform_syntax": "{ \"x\"?, \"y\"?, \"pivot_x\"?, \"pivot_y\"?, \"scale_x\"?, \"scale_y\"?, \"skew_x\"?, \"skew_y\"?, \"rotation\"? (rad), \"rotation_deg\"? (deg) }"
        },
        "subcommands": [
            {
                "name": "schema",
                "usage": "celari-cli schema",
                "description": "Outputs this machine-readable JSON catalog"
            },
            {
                "name": "new",
                "usage": "celari-cli new <path.clr> [--width 1920] [--height 1080] [--fps 24 | --fps-num 24000 --fps-den 1001] [--bg #FFFFFF] [--title Untitled]",
                "description": "Creates a new .clr project archive"
            },
            {
                "name": "inspect",
                "usage": "celari-cli inspect <path.clr> [--scene <ref>] [--frame <N>] [--elements]",
                "description": "Returns JSON metadata, scenes, layers, keyframes, library, and (with --frame) evaluated drawables + world bounding boxes [min_x, min_y, max_x, max_y]"
            },
            {
                "name": "validate",
                "usage": "celari-cli validate <path.clr>",
                "description": "Validates timeline invariants, dangling IDs, symbol cycles, finite floats, and layer/content consistency"
            },
            {
                "name": "apply",
                "usage": "celari-cli apply <path.clr> (--ops <file.json> | --stdin) [--out <out.clr>] [--dry-run]",
                "description": "Applies a JSON BatchRequest { \"ops\": [...] } atomically to a .clr project"
            },
            {
                "name": "render frame",
                "usage": "celari-cli render frame <path.clr> --out <frame.png> [--scene <ref>] [--frame 0] [--scale 1.0 | --width W --height H] [--transparent] [--onion-skin] [--grid]",
                "description": "Deterministically renders a single frame on CPU to RGBA8 PNG"
            },
            {
                "name": "render sheet",
                "usage": "celari-cli render sheet <path.clr> --out <sheet.png> [--scene <ref>] [--frames 0,6,12 | --count 8] [--cols 4] [--thumb-width 480] [--transparent] [--grid]",
                "description": "Renders multiple sampled frames into a single contact-sheet PNG grid"
            },
            {
                "name": "export",
                "usage": "celari-cli export <path.clr> --format <png-seq|mp4|webm> --out <path> [--scene <ref>] [--start 0] [--end N] [--scale 1.0] [--transparent] [--prefix celari_export] [--crf 18] [--wav-bit-depth 24|32f]",
                "description": "Exports animation headlessly on CPU to PNG sequence + WAV or MP4/WebM via FFmpeg"
            },
            {
                "name": "mcp",
                "usage": "celari-cli mcp",
                "description": "Starts the stdio Model Context Protocol (MCP) server"
            }
        ],
        "ops": [
            { "op": "set_stage", "params": ["width?", "height?", "fps?", "fps_num?", "fps_den?", "background_color?", "audio_sample_rate?", "title?", "author?"] },
            { "op": "add_scene", "params": ["name", "as?"] },
            { "op": "rename_scene", "params": ["scene", "name"] },
            { "op": "remove_scene", "params": ["scene"] },
            { "op": "add_swatch", "params": ["name", "color", "as?"] },
            { "op": "update_swatch", "params": ["swatch", "name?", "color?"] },
            { "op": "add_layer", "params": ["scene?", "symbol?", "name", "kind? (normal|guide|mask|masked|folder|audio)", "mask_layer?", "parent_folder?", "index?", "visible?", "locked?", "opacity?", "blend_mode?", "as?"] },
            { "op": "remove_layer", "params": ["scene?", "symbol?", "layer"] },
            { "op": "reorder_layer", "params": ["scene?", "symbol?", "layer", "to_index"] },
            { "op": "set_layer_state", "params": ["scene?", "symbol?", "layer", "visible?", "locked?", "outline_mode?", "name?", "opacity?", "blend_mode?"] },
            { "op": "insert_keyframe", "params": ["scene?", "symbol?", "layer", "frame"] },
            { "op": "insert_blank_keyframe", "params": ["scene?", "symbol?", "layer", "frame"] },
            { "op": "insert_frames", "params": ["scene?", "symbol?", "layer", "frame (or at_frame)", "count?"] },
            { "op": "remove_frames", "params": ["scene?", "symbol?", "layer", "frame (or at_frame)", "count?"] },
            { "op": "move_keyframe", "params": ["scene?", "symbol?", "layer", "from", "to"] },
            { "op": "set_tween", "params": ["scene?", "symbol?", "layer", "frame", "preset? (linear|ease_in|ease_out|ease_in_out)", "p1?", "p2?", "extra_rotations?", "clear?"] },
            { "op": "set_keyframe_label", "params": ["scene?", "symbol?", "layer", "frame", "label?"] },
            { "op": "add_rect", "params": ["scene?", "symbol?", "layer", "frame?", "x", "y", "width", "height", "corner_radius?", "transform?", "fill?", "stroke?", "fill_rule?", "as?"] },
            { "op": "add_oval", "params": ["scene?", "symbol?", "layer", "frame?", "(cx, cy, rx, ry) OR (x, y, width, height)", "transform?", "fill?", "stroke?", "fill_rule?", "as?"] },
            { "op": "add_line", "params": ["scene?", "symbol?", "layer", "frame?", "x1", "y1", "x2", "y2", "transform?", "stroke?", "as?"] },
            { "op": "add_polygon", "params": ["scene?", "symbol?", "layer", "frame?", "cx", "cy", "radius", "sides", "rotation_deg?", "transform?", "fill?", "stroke?", "fill_rule?", "as?"] },
            { "op": "add_star", "params": ["scene?", "symbol?", "layer", "frame?", "cx", "cy", "outer_radius", "inner_radius", "points", "rotation_deg?", "transform?", "fill?", "stroke?", "fill_rule?", "as?"] },
            { "op": "add_path", "params": ["scene?", "symbol?", "layer", "frame?", "d (SVG path string)", "transform?", "fill?", "stroke?", "fill_rule?", "as?"] },
            { "op": "add_brush_stroke", "params": ["scene?", "symbol?", "layer", "frame?", "samples ([[x,y,p],...])", "min_width?", "max_width?", "transform?", "fill?", "stroke?", "as?"] },
            { "op": "add_polyline", "params": ["scene?", "symbol?", "layer", "frame?", "points ([[x,y],...])", "closed?", "smooth?", "tolerance?", "smoothing?", "transform?", "fill?", "stroke?", "as?"] },
            { "op": "transform_element", "params": ["scene?", "symbol?", "layer", "frame?", "element", "transform"] },
            { "op": "set_element_style", "params": ["scene?", "symbol?", "layer", "frame?", "element", "shape_index?", "fill?", "clear_fill?", "stroke?", "clear_stroke?"] },
            { "op": "remove_element", "params": ["scene?", "symbol?", "layer", "frame?", "element"] },
            { "op": "reorder_element", "params": ["scene?", "symbol?", "layer", "frame?", "element", "to_index"] },
            { "op": "create_symbol", "params": ["name", "kind? (graphic|movie_clip)", "pivot?", "from_elements?", "as?"] },
            { "op": "add_symbol_instance", "params": ["scene?", "target_symbol?", "layer", "frame?", "symbol", "transform?", "playback? (loop|play_once|single_frame)", "single_frame?", "first_frame?", "color_effect?", "blend_mode?", "as?"] },
            { "op": "set_camera_keyframe", "params": ["scene?", "frame", "position?", "zoom?", "rotation?", "rotation_deg?", "duration?", "tween?", "enabled?"] },
            { "op": "remove_camera_keyframe", "params": ["scene?", "frame"] },
            { "op": "import_bitmap", "params": ["path", "name?", "as?"] },
            { "op": "add_bitmap_instance", "params": ["scene?", "symbol?", "layer", "frame?", "asset", "transform?", "color_effect?", "blend_mode?", "as?"] },
            { "op": "import_audio", "params": ["path", "name?", "as?"] },
            { "op": "add_audio_clip", "params": ["scene?", "layer", "frame?", "asset", "sync_mode? (stream|event|stop)", "trim_start_samples?", "trim_end_samples?", "volume_db?", "pan?", "fade_in_samples?", "fade_out_samples?", "loop_count?", "as?"] }
        ],
        "example_batch": {
            "ops": [
                { "op": "set_stage", "width": 1280, "height": 720, "fps": 24, "background_color": "#EEF4FA" },
                { "op": "add_swatch", "name": "Accent", "color": "#E5904D", "as": "$accent" },
                { "op": "add_layer", "name": "Hero", "as": "$hero_layer" },
                { "op": "insert_frames", "layer": "$hero_layer", "frame": 0, "count": 23 },
                { "op": "add_oval", "layer": "$hero_layer", "frame": 0, "cx": 0, "cy": 0, "rx": 50, "ry": 50, "fill": "swatch:$accent", "transform": { "x": 200, "y": 360 }, "as": "$ball" },
                { "op": "insert_keyframe", "layer": "$hero_layer", "frame": 23 },
                { "op": "transform_element", "layer": "$hero_layer", "frame": 23, "element": "$ball", "transform": { "x": 1080, "y": 360 } },
                { "op": "set_tween", "layer": "$hero_layer", "frame": 0, "preset": "ease_in_out" }
            ]
        }
    })
}
