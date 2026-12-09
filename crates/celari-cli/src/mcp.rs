//! Built-in stdio Model Context Protocol (MCP) server for `celari-cli mcp`.
//!
//! Speaks JSON-RPC 2.0 line-delimited over stdin/stdout with zero external MCP/base64 dependencies.
//! All 8 tools wrap `celari_cli`'s deterministic headless library API directly, and visual tools
//! (`celari_render_frame`, `celari_render_contact_sheet`) return inline base64 PNG image blocks.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use celari_export::WavBitDepth;
use celari_model::io::{AssetStore, load_project, save_project};
use celari_model::project::{ColorRgba8, FrameRate, Project};
use serde_json::{Value, json};

use crate::error::{CliError, CliResult};
use crate::inspect::{inspect_project, validate_project};
use crate::ops::{BatchRequest, SceneRef, apply_batch};
use crate::render::{
    ContactSheetOptions, ExportFormatKind, ExportOptions, RenderFrameOptions, export_project,
    render_contact_sheet_bytes, render_frame_to_png_bytes,
};
use crate::schema::build_schema;
use crate::{NewProjectOptions, create_new_project};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";

/// Runs the MCP server over `stdin`/`stdout` until EOF.
pub fn run_stdio_server() -> CliResult<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_server_io(stdin.lock(), stdout.lock())
}

/// Runs the MCP server over arbitrary reader/writer streams (useful for unit tests).
pub fn run_server_io<R: BufRead, W: Write>(reader: R, mut writer: W) -> CliResult<()> {
    for line_res in reader.lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(trimmed) {
            Ok(msg) => handle_jsonrpc_message(&msg),
            Err(err) => Some(jsonrpc_error(
                Value::Null,
                -32700,
                format!("parse error: {err}"),
            )),
        };

        if let Some(resp) = response {
            let serialized = serde_json::to_string(&resp)?;
            writeln!(writer, "{serialized}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// Processes a single JSON-RPC 2.0 request/notification and returns an optional JSON-RPC response.
/// Notifications (messages without an `id`) return `None`.
pub fn handle_jsonrpc_message(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        return id.map(|req_id| jsonrpc_error(req_id, -32600, "missing 'method' field".to_string()));
    };

    // Notifications (no `id`) receive no response per JSON-RPC 2.0 / MCP spec.
    if id.is_none() {
        return None;
    }
    let req_id = id.unwrap();
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => {
            let protocol_version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            Some(jsonrpc_result(
                req_id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "celari-cli",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ))
        }
        "ping" => Some(jsonrpc_result(req_id, json!({}))),
        "tools/list" => Some(jsonrpc_result(req_id, json!({ "tools": list_tools() }))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(jsonrpc_error(
                    req_id,
                    -32602,
                    "tools/call missing 'name'".to_string(),
                ));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            match dispatch_tool_call(name, &arguments) {
                Ok(result) => Some(jsonrpc_result(req_id, result)),
                Err(err) => Some(jsonrpc_result(
                    req_id,
                    json!({
                        "content": [
                            {
                                "type": "text",
                                "text": serde_json::to_string_pretty(&json!({ "error": err.to_string() }))
                                    .unwrap_or_else(|_| err.to_string())
                            }
                        ],
                        "isError": true
                    }),
                )),
            }
        }
        other => Some(jsonrpc_error(
            req_id,
            -32601,
            format!("method not found: {other}"),
        )),
    }
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    })
}

fn jsonrpc_error(id: Value, code: i32, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    })
}

/// Returns the MCP `tools/list` catalog with JSON Schema `inputSchema` for all 8 Celari tools.
pub fn list_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "celari_schema",
            "description": "Returns the machine-readable JSON schema and operation catalog for Celari headless authoring.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        }),
        json!({
            "name": "celari_new_project",
            "description": "Creates a new .clr Celari vector animation project archive on disk.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Destination .clr file path" },
                    "title": { "type": "string", "description": "Project title (alias: name)" },
                    "name": { "type": "string", "description": "Alias for title" },
                    "width": { "type": "integer", "minimum": 1, "default": 1920 },
                    "height": { "type": "integer", "minimum": 1, "default": 1080 },
                    "fps": { "type": "integer", "minimum": 1, "default": 24 },
                    "fps_num": { "type": "integer", "minimum": 1 },
                    "fps_den": { "type": "integer", "minimum": 1 },
                    "bg": { "type": "string", "description": "Stage background hex color (e.g. #FFFFFF)", "default": "#FFFFFF" },
                    "sample_rate": { "type": "integer", "minimum": 1, "default": 48000 }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "celari_inspect",
            "description": "Inspects a .clr project's metadata, scenes, layers, keyframes, library, and (with frame) evaluated drawables with world bounding boxes [min_x, min_y, max_x, max_y].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to .clr project" },
                    "scene": { "description": "Scene index, UUID, or name (defaults to 0)" },
                    "frame": { "type": "integer", "minimum": 0, "description": "Optional 0-indexed frame to evaluate with world bounding boxes" },
                    "elements": { "type": "boolean", "default": false, "description": "Include per-keyframe element summaries" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "celari_validate",
            "description": "Validates a .clr project's timeline invariants, dangling IDs, symbol cycles, finite floats, and layer/content consistency.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to .clr project" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "celari_apply_ops",
            "description": "Applies a batch of authoring operations (with $alias handles, SVG paths, shapes, tweens, symbols, camera, media) atomically to a .clr project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to .clr project" },
                    "ops": {
                        "description": "Array of operation objects (or BatchRequest object { \"ops\": [...] })",
                        "oneOf": [
                            { "type": "array", "items": { "type": "object" } },
                            { "type": "object", "properties": { "ops": { "type": "array", "items": { "type": "object" } } }, "required": ["ops"] }
                        ]
                    },
                    "out": { "type": "string", "description": "Optional output .clr path (defaults to overwriting path)" },
                    "create": { "type": "boolean", "default": false, "description": "Create a default project if path does not exist yet" },
                    "dry_run": { "type": "boolean", "default": false, "description": "Validate and return alias map without writing to disk" }
                },
                "required": ["path", "ops"]
            }
        }),
        json!({
            "name": "celari_render_frame",
            "description": "Deterministically renders a single frame on CPU to PNG and returns both metadata JSON and an inline base64 PNG image block for visual inspection.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to .clr project" },
                    "out": { "type": "string", "description": "Optional PNG path to also save on disk" },
                    "scene": { "description": "Scene index, UUID, or name (defaults to 0)" },
                    "frame": { "type": "integer", "minimum": 0, "default": 0 },
                    "scale": { "type": "number", "exclusiveMinimum": 0, "default": 1.0 },
                    "width": { "type": "integer", "minimum": 1 },
                    "height": { "type": "integer", "minimum": 1 },
                    "transparent": { "type": "boolean", "default": false },
                    "onion_skin": { "type": "boolean", "default": false },
                    "grid": { "type": "boolean", "default": false, "description": "Overlay subtle stage border and coordinate grid for spatial verification" }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "celari_render_contact_sheet",
            "description": "Renders multiple sampled frames into a single contact-sheet PNG grid and returns both metadata JSON and an inline base64 PNG image block.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to .clr project" },
                    "out": { "type": "string", "description": "Optional PNG path to also save on disk" },
                    "scene": { "description": "Scene index, UUID, or name (defaults to 0)" },
                    "frames": {
                        "type": "array",
                        "items": { "type": "integer", "minimum": 0 },
                        "description": "Explicit list of 0-indexed frames to render"
                    },
                    "count": { "type": "integer", "minimum": 1, "default": 8, "description": "Number of evenly sampled frames when frames is omitted" },
                    "cols": { "type": "integer", "minimum": 1, "default": 4 },
                    "thumb_width": { "type": "integer", "minimum": 16, "default": 480 },
                    "transparent": { "type": "boolean", "default": false },
                    "grid": { "type": "boolean", "default": false }
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "celari_export",
            "description": "Exports a .clr animation headlessly on CPU to png-seq (+ master WAV), mp4, or webm.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path to .clr project" },
                    "format": { "type": "string", "enum": ["png-seq", "mp4", "webm"] },
                    "out": { "type": "string", "description": "Destination directory (png-seq) or video file path (mp4/webm)" },
                    "scene": { "description": "Scene index, UUID, or name (defaults to 0)" },
                    "start": { "type": "integer", "minimum": 0 },
                    "end": { "type": "integer", "minimum": 1 },
                    "scale": { "type": "number", "exclusiveMinimum": 0, "default": 1.0 },
                    "transparent": { "type": "boolean", "default": false },
                    "prefix": { "type": "string", "default": "celari_export" },
                    "crf": { "type": "integer", "minimum": 0, "maximum": 51 },
                    "wav_bit_depth": { "type": "string", "enum": ["24", "32f"], "default": "24" }
                },
                "required": ["path", "format", "out"]
            }
        }),
    ]
}

fn dispatch_tool_call(name: &str, args: &Value) -> CliResult<Value> {
    match name {
        "celari_schema" => text_tool_result(&build_schema()),
        "celari_new_project" => tool_new_project(args),
        "celari_inspect" => tool_inspect(args),
        "celari_validate" => tool_validate(args),
        "celari_apply_ops" => tool_apply_ops(args),
        "celari_render_frame" => tool_render_frame(args),
        "celari_render_contact_sheet" => tool_render_contact_sheet(args),
        "celari_export" => tool_export(args),
        other => Err(CliError::InvalidArgs(format!("unknown MCP tool '{other}'"))),
    }
}

fn text_tool_result<T: serde::Serialize>(val: &T) -> CliResult<Value> {
    let text = serde_json::to_string_pretty(val)?;
    Ok(json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ]
    }))
}

fn req_str<'a>(args: &'a Value, key: &str) -> CliResult<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| CliError::InvalidArgs(format!("missing required string argument '{key}'")))
}

fn opt_u32(args: &Value, key: &str) -> CliResult<Option<u32>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| CliError::InvalidArgs(format!("invalid u32 for '{key}'"))),
    }
}

fn opt_usize(args: &Value, key: &str) -> CliResult<Option<usize>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| CliError::InvalidArgs(format!("invalid integer for '{key}'"))),
    }
}

fn opt_f32(args: &Value, key: &str) -> CliResult<Option<f32>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .map(|n| Some(n as f32))
            .ok_or_else(|| CliError::InvalidArgs(format!("invalid number for '{key}'"))),
    }
}

fn opt_bool(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn opt_scene(args: &Value) -> CliResult<Option<SceneRef>> {
    match args.get("scene") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let sref: SceneRef = serde_json::from_value(v.clone())?;
            Ok(Some(sref))
        }
    }
}

fn tool_new_project(args: &Value) -> CliResult<Value> {
    let path = PathBuf::from(req_str(args, "path")?);
    let mut opts = NewProjectOptions::default();

    if let Some(title) = args
        .get("title")
        .or_else(|| args.get("name"))
        .and_then(Value::as_str)
    {
        opts.title = title.to_string();
    }
    if let Some(w) = opt_u32(args, "width")? {
        opts.width = w;
    }
    if let Some(h) = opt_u32(args, "height")? {
        opts.height = h;
    }
    let fps_num = opt_u32(args, "fps_num")?.or(opt_u32(args, "fps")?);
    let fps_den = opt_u32(args, "fps_den")?;
    if fps_num.is_some() || fps_den.is_some() {
        opts.fps = FrameRate::new(fps_num.unwrap_or(24), fps_den.unwrap_or(1))?;
    }
    if let Some(bg) = args.get("bg").and_then(Value::as_str) {
        opts.background_color = ColorRgba8::from_hex(bg)?;
    }
    if let Some(sr) = opt_u32(args, "sample_rate")? {
        opts.audio_sample_rate = sr;
    }

    let report = create_new_project(&path, &opts)?;
    text_tool_result(&report)
}

fn tool_inspect(args: &Value) -> CliResult<Value> {
    let path = Path::new(req_str(args, "path")?);
    let scene = opt_scene(args)?;
    let frame = opt_u32(args, "frame")?;
    let include_elements = opt_bool(args, "elements");

    let (project, assets) = load_project(path)?;
    let report = inspect_project(&project, &assets, scene.as_ref(), frame, include_elements)?;
    text_tool_result(&report)
}

fn tool_validate(args: &Value) -> CliResult<Value> {
    let path = Path::new(req_str(args, "path")?);
    let (project, assets) = load_project(path)?;
    let report = validate_project(&project, &assets);
    text_tool_result(&report)
}

fn tool_apply_ops(args: &Value) -> CliResult<Value> {
    let path = PathBuf::from(req_str(args, "path")?);
    let out_path = args.get("out").and_then(Value::as_str).map(PathBuf::from);
    let create = opt_bool(args, "create");
    let dry_run = opt_bool(args, "dry_run");

    let Some(ops_val) = args.get("ops") else {
        return Err(CliError::InvalidArgs(
            "missing required argument 'ops'".to_string(),
        ));
    };

    let request: BatchRequest = if ops_val.is_array() {
        serde_json::from_value(json!({ "ops": ops_val }))?
    } else {
        serde_json::from_value(ops_val.clone())?
    };

    let (mut project, mut assets) = if path.exists() {
        load_project(&path)?
    } else if create {
        (Project::new_default(), AssetStore::new())
    } else {
        return Err(CliError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "project file '{}' does not exist (pass create: true or call celari_new_project first)",
                path.display()
            ),
        )));
    };

    let result = apply_batch(&mut project, &mut assets, &request, dry_run)?;
    if !dry_run {
        let dest = out_path.as_deref().unwrap_or(&path);
        save_project(dest, &project, &assets)?;
    }

    text_tool_result(&result)
}

fn tool_render_frame(args: &Value) -> CliResult<Value> {
    let path = Path::new(req_str(args, "path")?);
    let out_path = args.get("out").and_then(Value::as_str).map(PathBuf::from);
    let mut opts = RenderFrameOptions::default();
    opts.scene = opt_scene(args)?;
    if let Some(f) = opt_u32(args, "frame")? {
        opts.frame = f;
    }
    if let Some(s) = opt_f32(args, "scale")? {
        opts.scale = s;
    }
    opts.width = opt_u32(args, "width")?;
    opts.height = opt_u32(args, "height")?;
    opts.transparent = opt_bool(args, "transparent");
    opts.onion_skin = opt_bool(args, "onion_skin");
    opts.grid = opt_bool(args, "grid");

    let (project, assets) = load_project(path)?;
    let (mut report, png_bytes) = render_frame_to_png_bytes(&project, &assets, &opts)?;

    if let Some(out) = out_path {
        if let Some(parent) = out.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&out, &png_bytes)?;
        report.output_path = out.display().to_string();
    }

    let text = serde_json::to_string_pretty(&report)?;
    let b64 = base64_encode(&png_bytes);
    Ok(json!({
        "content": [
            {
                "type": "text",
                "text": text
            },
            {
                "type": "image",
                "data": b64,
                "mimeType": "image/png"
            }
        ]
    }))
}

fn tool_render_contact_sheet(args: &Value) -> CliResult<Value> {
    let path = Path::new(req_str(args, "path")?);
    let out_path = args.get("out").and_then(Value::as_str).map(PathBuf::from);
    let mut opts = ContactSheetOptions::default();
    opts.scene = opt_scene(args)?;
    if let Some(frames_val) = args.get("frames")
        && !frames_val.is_null()
    {
        if let Some(arr) = frames_val.as_array() {
            let parsed: Vec<u32> = arr
                .iter()
                .map(|v| {
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| CliError::InvalidArgs("invalid frame index in 'frames'".to_string()))
                })
                .collect::<CliResult<_>>()?;
            opts.frames = Some(parsed);
        } else if let Some(csv) = frames_val.as_str() {
            let parsed: Vec<u32> = csv
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .map(|s| {
                    s.trim()
                        .parse::<u32>()
                        .map_err(|_| CliError::InvalidArgs(format!("invalid frame '{s}' in 'frames'")))
                })
                .collect::<CliResult<_>>()?;
            opts.frames = Some(parsed);
        } else {
            return Err(CliError::InvalidArgs(
                "'frames' must be an array of integers or comma-separated string".to_string(),
            ));
        }
    }
    if let Some(c) = opt_usize(args, "count")? {
        opts.count = c;
    }
    if let Some(cols) = opt_usize(args, "cols")? {
        opts.cols = cols;
    }
    if let Some(tw) = opt_u32(args, "thumb_width")? {
        opts.thumb_width = tw;
    }
    opts.transparent = opt_bool(args, "transparent");
    opts.grid = opt_bool(args, "grid");

    let (project, assets) = load_project(path)?;
    let (mut report, png_bytes) = render_contact_sheet_bytes(&project, &assets, &opts)?;

    if let Some(out) = out_path {
        if let Some(parent) = out.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&out, &png_bytes)?;
        report.output_path = out.display().to_string();
    }

    let text = serde_json::to_string_pretty(&report)?;
    let b64 = base64_encode(&png_bytes);
    Ok(json!({
        "content": [
            {
                "type": "text",
                "text": text
            },
            {
                "type": "image",
                "data": b64,
                "mimeType": "image/png"
            }
        ]
    }))
}

fn tool_export(args: &Value) -> CliResult<Value> {
    let path = Path::new(req_str(args, "path")?);
    let format_raw = req_str(args, "format")?.to_ascii_lowercase();
    let format = match format_raw.as_str() {
        "png-seq" | "png_seq" | "png" => ExportFormatKind::PngSeq,
        "mp4" => ExportFormatKind::Mp4,
        "webm" => ExportFormatKind::Webm,
        other => {
            return Err(CliError::InvalidArgs(format!(
                "unknown format '{other}' (expected png-seq|mp4|webm)"
            )));
        }
    };
    let out_path = PathBuf::from(req_str(args, "out")?);

    let mut opts = ExportOptions::new(format, out_path);
    opts.scene = opt_scene(args)?;
    let start = opt_u32(args, "start")?;
    let end = opt_u32(args, "end")?;
    opts.frame_range = match (start, end) {
        (Some(s), Some(e)) => Some(s..e),
        (Some(_), None) | (None, Some(_)) => {
            return Err(CliError::InvalidArgs(
                "celari_export requires both 'start' and 'end' when specifying a frame range"
                    .to_string(),
            ));
        }
        (None, None) => None,
    };
    if let Some(s) = opt_f32(args, "scale")? {
        opts.scale = s;
    }
    opts.transparent = opt_bool(args, "transparent");
    if let Some(prefix) = args.get("prefix").and_then(Value::as_str) {
        opts.file_prefix = prefix.to_string();
    }
    if let Some(crf) = opt_u32(args, "crf")? {
        opts.crf = Some(u8::try_from(crf).map_err(|_| CliError::InvalidArgs("crf out of range".to_string()))?);
    }
    if let Some(bd) = args.get("wav_bit_depth").and_then(Value::as_str) {
        opts.wav_bit_depth = match bd.to_ascii_lowercase().as_str() {
            "24" | "24bit" | "int24" => WavBitDepth::Int24,
            "32f" | "float32" | "32" => WavBitDepth::Float32,
            other => {
                return Err(CliError::InvalidArgs(format!(
                    "unknown wav_bit_depth '{other}' (expected 24|32f)"
                )));
            }
        };
    }

    let (project, assets) = load_project(path)?;
    let summary = export_project(&project, &assets, &opts)?;
    text_tool_result(&summary)
}

/// Standard RFC 4648 base64 encoder with `=` padding (zero external dependencies).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
