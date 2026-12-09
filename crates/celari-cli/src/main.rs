use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;

use celari_cli::{
    BatchRequest, CliError, CliResult, ContactSheetOptions, ExportFormatKind, ExportOptions,
    NewProjectOptions, RenderFrameOptions, SceneRef, apply_ops_to_file, build_schema,
    create_new_project, export_project, inspect_project, render_contact_sheet, render_frame_to_png,
    validate_project,
};
use celari_export::WavBitDepth;
use celari_model::io::load_project;
use celari_model::project::{ColorRgba8, FrameRate};
use serde_json::{Value, json};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("mcp") {
        return match celari_cli::mcp::run_stdio_server() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("{{\"error\":\"{}\"}}", err);
                ExitCode::FAILURE
            }
        };
    }
    match run(&args) {
        Ok(value) => {
            match serde_json::to_string_pretty(&value) {
                Ok(text) => println!("{text}"),
                Err(err) => {
                    eprintln!("{{\"error\":\"serialization failed: {err}\"}}");
                    return ExitCode::FAILURE;
                }
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            let payload = json!({
                "error": err.to_string(),
            });
            eprintln!("{}", serde_json::to_string_pretty(&payload).unwrap_or_else(|_| format!("{{\"error\":\"{err}\"}}")));
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> CliResult<Value> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(CliError::InvalidArgs(usage_text()));
    };

    match cmd {
        "-h" | "--help" | "help" => Ok(build_schema()),
        "schema" => Ok(build_schema()),
        "new" => cmd_new(&args[1..]),
        "inspect" => cmd_inspect(&args[1..]),
        "validate" => cmd_validate(&args[1..]),
        "apply" => cmd_apply(&args[1..]),
        "render" => cmd_render(&args[1..]),
        "export" => cmd_export(&args[1..]),
        "mcp" => cmd_mcp(&args[1..]),
        other => Err(CliError::InvalidArgs(format!(
            "unknown subcommand '{other}'. {}",
            usage_text()
        ))),
    }
}

fn usage_text() -> String {
    "Usage: celari-cli <schema|new|inspect|validate|apply|render|export|mcp> [options]. Run `celari-cli schema` for full catalog.".to_string()
}

fn next_val<'a>(args: &'a [String], i: &mut usize, flag: &str) -> CliResult<&'a str> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| CliError::InvalidArgs(format!("missing value for {flag}")))
}

fn parse_u32(val: &str, flag: &str) -> CliResult<u32> {
    val.parse::<u32>()
        .map_err(|_| CliError::InvalidArgs(format!("invalid integer for {flag}: '{val}'")))
}

fn parse_usize(val: &str, flag: &str) -> CliResult<usize> {
    val.parse::<usize>()
        .map_err(|_| CliError::InvalidArgs(format!("invalid integer for {flag}: '{val}'")))
}

fn parse_f32(val: &str, flag: &str) -> CliResult<f32> {
    val.parse::<f32>()
        .map_err(|_| CliError::InvalidArgs(format!("invalid float for {flag}: '{val}'")))
}

fn parse_u8(val: &str, flag: &str) -> CliResult<u8> {
    val.parse::<u8>()
        .map_err(|_| CliError::InvalidArgs(format!("invalid u8 for {flag}: '{val}'")))
}

fn cmd_new(args: &[String]) -> CliResult<Value> {
    let mut path: Option<PathBuf> = None;
    let mut opts = NewProjectOptions::default();
    let mut fps_num: Option<u32> = None;
    let mut fps_den: Option<u32> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--width" => opts.width = parse_u32(next_val(args, &mut i, "--width")?, "--width")?,
            "--height" => opts.height = parse_u32(next_val(args, &mut i, "--height")?, "--height")?,
            "--fps" => fps_num = Some(parse_u32(next_val(args, &mut i, "--fps")?, "--fps")?),
            "--fps-num" => {
                fps_num = Some(parse_u32(next_val(args, &mut i, "--fps-num")?, "--fps-num")?)
            }
            "--fps-den" => {
                fps_den = Some(parse_u32(next_val(args, &mut i, "--fps-den")?, "--fps-den")?)
            }
            "--bg" | "--background" => {
                let hex = next_val(args, &mut i, "--bg")?;
                opts.background_color = ColorRgba8::from_hex(hex)?;
            }
            "--title" | "--name" => opts.title = next_val(args, &mut i, "--title")?.to_string(),
            "--sample-rate" => {
                opts.audio_sample_rate =
                    parse_u32(next_val(args, &mut i, "--sample-rate")?, "--sample-rate")?;
            }
            arg if !arg.starts_with('-') && path.is_none() => {
                path = Some(PathBuf::from(arg));
            }
            other => {
                return Err(CliError::InvalidArgs(format!(
                    "unexpected argument in `new`: '{other}'"
                )));
            }
        }
        i += 1;
    }

    let path = path.ok_or_else(|| CliError::InvalidArgs("`new` requires <path.clr>".to_string()))?;
    if fps_num.is_some() || fps_den.is_some() {
        opts.fps = FrameRate::new(fps_num.unwrap_or(24), fps_den.unwrap_or(1))?;
    }

    let report = create_new_project(&path, &opts)?;
    Ok(serde_json::to_value(report)?)
}

fn cmd_inspect(args: &[String]) -> CliResult<Value> {
    let mut path: Option<PathBuf> = None;
    let mut scene: Option<SceneRef> = None;
    let mut frame: Option<u32> = None;
    let mut include_elements = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--scene" => {
                scene = Some(SceneRef::NameOrId(
                    next_val(args, &mut i, "--scene")?.to_string(),
                ));
            }
            "--frame" => frame = Some(parse_u32(next_val(args, &mut i, "--frame")?, "--frame")?),
            "--elements" => include_elements = true,
            arg if !arg.starts_with('-') && path.is_none() => {
                path = Some(PathBuf::from(arg));
            }
            other => {
                return Err(CliError::InvalidArgs(format!(
                    "unexpected argument in `inspect`: '{other}'"
                )));
            }
        }
        i += 1;
    }

    let path =
        path.ok_or_else(|| CliError::InvalidArgs("`inspect` requires <path.clr>".to_string()))?;
    let (project, assets) = load_project(&path)?;
    let report = inspect_project(&project, &assets, scene.as_ref(), frame, include_elements)?;
    Ok(serde_json::to_value(report)?)
}

fn cmd_validate(args: &[String]) -> CliResult<Value> {
    let path = args
        .first()
        .filter(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .ok_or_else(|| CliError::InvalidArgs("`validate` requires <path.clr>".to_string()))?;
    if args.len() > 1 {
        return Err(CliError::InvalidArgs(format!(
            "unexpected argument in `validate`: '{}'",
            args[1]
        )));
    }
    let (project, assets) = load_project(&path)?;
    let report = validate_project(&project, &assets);
    Ok(serde_json::to_value(report)?)
}

fn cmd_apply(args: &[String]) -> CliResult<Value> {
    let mut path: Option<PathBuf> = None;
    let mut ops_file: Option<PathBuf> = None;
    let mut from_stdin = false;
    let mut out_path: Option<PathBuf> = None;
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ops" | "--script" => {
                let val = next_val(args, &mut i, "--ops")?;
                if val == "-" {
                    from_stdin = true;
                } else {
                    ops_file = Some(PathBuf::from(val));
                }
            }
            "--stdin" => from_stdin = true,
            "--out" => out_path = Some(PathBuf::from(next_val(args, &mut i, "--out")?)),
            "--dry-run" => dry_run = true,
            arg if !arg.starts_with('-') && path.is_none() => {
                path = Some(PathBuf::from(arg));
            }
            other => {
                return Err(CliError::InvalidArgs(format!(
                    "unexpected argument in `apply`: '{other}'"
                )));
            }
        }
        i += 1;
    }

    let path =
        path.ok_or_else(|| CliError::InvalidArgs("`apply` requires <path.clr>".to_string()))?;

    let raw_json = if let Some(f) = ops_file {
        std::fs::read_to_string(&f)?
    } else if from_stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        buf
    } else {
        return Err(CliError::InvalidArgs(
            "`apply` requires either --ops <file.json> or --stdin".to_string(),
        ));
    };

    let request: BatchRequest = serde_json::from_str(&raw_json)?;
    let result = apply_ops_to_file(&path, out_path.as_deref(), &request, dry_run)?;
    Ok(serde_json::to_value(result)?)
}

fn cmd_render(args: &[String]) -> CliResult<Value> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliError::InvalidArgs(
            "`render` requires subcommand `frame` or `sheet`".to_string(),
        ));
    };
    match sub {
        "frame" => cmd_render_frame(&args[1..]),
        "sheet" | "contact-sheet" => cmd_render_sheet(&args[1..]),
        other => Err(CliError::InvalidArgs(format!(
            "unknown `render` subcommand '{other}' (expected `frame` or `sheet`)"
        ))),
    }
}

fn cmd_render_frame(args: &[String]) -> CliResult<Value> {
    let mut path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut opts = RenderFrameOptions::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => out_path = Some(PathBuf::from(next_val(args, &mut i, "--out")?)),
            "--scene" => {
                opts.scene = Some(SceneRef::NameOrId(
                    next_val(args, &mut i, "--scene")?.to_string(),
                ));
            }
            "--frame" => opts.frame = parse_u32(next_val(args, &mut i, "--frame")?, "--frame")?,
            "--scale" => opts.scale = parse_f32(next_val(args, &mut i, "--scale")?, "--scale")?,
            "--width" => {
                opts.width = Some(parse_u32(next_val(args, &mut i, "--width")?, "--width")?)
            }
            "--height" => {
                opts.height = Some(parse_u32(next_val(args, &mut i, "--height")?, "--height")?)
            }
            "--transparent" => opts.transparent = true,
            "--onion-skin" => opts.onion_skin = true,
            "--grid" => opts.grid = true,
            arg if !arg.starts_with('-') && path.is_none() => {
                path = Some(PathBuf::from(arg));
            }
            other => {
                return Err(CliError::InvalidArgs(format!(
                    "unexpected argument in `render frame`: '{other}'"
                )));
            }
        }
        i += 1;
    }

    let path = path
        .ok_or_else(|| CliError::InvalidArgs("`render frame` requires <path.clr>".to_string()))?;
    let out = out_path.ok_or_else(|| {
        CliError::InvalidArgs("`render frame` requires --out <output.png>".to_string())
    })?;

    let (project, assets) = load_project(&path)?;
    let report = render_frame_to_png(&project, &assets, &opts, &out)?;
    Ok(serde_json::to_value(report)?)
}

fn cmd_render_sheet(args: &[String]) -> CliResult<Value> {
    let mut path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut opts = ContactSheetOptions::default();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => out_path = Some(PathBuf::from(next_val(args, &mut i, "--out")?)),
            "--scene" => {
                opts.scene = Some(SceneRef::NameOrId(
                    next_val(args, &mut i, "--scene")?.to_string(),
                ));
            }
            "--frames" => {
                let raw = next_val(args, &mut i, "--frames")?;
                let parsed: Vec<u32> = raw
                    .split(',')
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| parse_u32(s.trim(), "--frames"))
                    .collect::<CliResult<_>>()?;
                opts.frames = Some(parsed);
            }
            "--count" => opts.count = parse_usize(next_val(args, &mut i, "--count")?, "--count")?,
            "--cols" => opts.cols = parse_usize(next_val(args, &mut i, "--cols")?, "--cols")?,
            "--thumb-width" => {
                opts.thumb_width =
                    parse_u32(next_val(args, &mut i, "--thumb-width")?, "--thumb-width")?;
            }
            "--transparent" => opts.transparent = true,
            "--grid" => opts.grid = true,
            arg if !arg.starts_with('-') && path.is_none() => {
                path = Some(PathBuf::from(arg));
            }
            other => {
                return Err(CliError::InvalidArgs(format!(
                    "unexpected argument in `render sheet`: '{other}'"
                )));
            }
        }
        i += 1;
    }

    let path = path
        .ok_or_else(|| CliError::InvalidArgs("`render sheet` requires <path.clr>".to_string()))?;
    let out = out_path.ok_or_else(|| {
        CliError::InvalidArgs("`render sheet` requires --out <sheet.png>".to_string())
    })?;

    let (project, assets) = load_project(&path)?;
    let report = render_contact_sheet(&project, &assets, &opts, &out)?;
    Ok(serde_json::to_value(report)?)
}

fn cmd_export(args: &[String]) -> CliResult<Value> {
    let mut path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut format: Option<ExportFormatKind> = None;
    let mut scene: Option<SceneRef> = None;
    let mut start: Option<u32> = None;
    let mut end: Option<u32> = None;
    let mut scale = 1.0_f32;
    let mut transparent = false;
    let mut prefix = "celari_export".to_string();
    let mut crf: Option<u8> = None;
    let mut wav_bit_depth = WavBitDepth::Int24;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--format" => {
                let raw = next_val(args, &mut i, "--format")?.to_ascii_lowercase();
                format = Some(match raw.as_str() {
                    "png-seq" | "png_seq" | "png" => ExportFormatKind::PngSeq,
                    "mp4" => ExportFormatKind::Mp4,
                    "webm" => ExportFormatKind::Webm,
                    other => {
                        return Err(CliError::InvalidArgs(format!(
                            "unknown --format '{other}' (expected png-seq|mp4|webm)"
                        )));
                    }
                });
            }
            "--out" => out_path = Some(PathBuf::from(next_val(args, &mut i, "--out")?)),
            "--scene" => {
                scene = Some(SceneRef::NameOrId(
                    next_val(args, &mut i, "--scene")?.to_string(),
                ));
            }
            "--start" => start = Some(parse_u32(next_val(args, &mut i, "--start")?, "--start")?),
            "--end" => end = Some(parse_u32(next_val(args, &mut i, "--end")?, "--end")?),
            "--scale" => scale = parse_f32(next_val(args, &mut i, "--scale")?, "--scale")?,
            "--transparent" => transparent = true,
            "--prefix" => prefix = next_val(args, &mut i, "--prefix")?.to_string(),
            "--crf" => crf = Some(parse_u8(next_val(args, &mut i, "--crf")?, "--crf")?),
            "--wav-bit-depth" => {
                let raw = next_val(args, &mut i, "--wav-bit-depth")?.to_ascii_lowercase();
                wav_bit_depth = match raw.as_str() {
                    "24" | "24bit" | "int24" => WavBitDepth::Int24,
                    "32f" | "float32" | "32" => WavBitDepth::Float32,
                    other => {
                        return Err(CliError::InvalidArgs(format!(
                            "unknown --wav-bit-depth '{other}' (expected 24|32f)"
                        )));
                    }
                };
            }
            arg if !arg.starts_with('-') && path.is_none() => {
                path = Some(PathBuf::from(arg));
            }
            other => {
                return Err(CliError::InvalidArgs(format!(
                    "unexpected argument in `export`: '{other}'"
                )));
            }
        }
        i += 1;
    }

    let path =
        path.ok_or_else(|| CliError::InvalidArgs("`export` requires <path.clr>".to_string()))?;
    let fmt = format.ok_or_else(|| {
        CliError::InvalidArgs("`export` requires --format <png-seq|mp4|webm>".to_string())
    })?;
    let out = out_path
        .ok_or_else(|| CliError::InvalidArgs("`export` requires --out <path>".to_string()))?;

    let frame_range = match (start, end) {
        (Some(s), Some(e)) => Some(s..e),
        (Some(_), None) | (None, Some(_)) => {
            return Err(CliError::InvalidArgs(
                "`export` requires both --start and --end when specifying a frame range".to_string(),
            ));
        }
        (None, None) => None,
    };

    let (project, assets) = load_project(&path)?;
    let mut opts = ExportOptions::new(fmt, out);
    opts.scene = scene;
    opts.frame_range = frame_range;
    opts.scale = scale;
    opts.transparent = transparent;
    opts.file_prefix = prefix;
    opts.crf = crf;
    opts.wav_bit_depth = wav_bit_depth;

    let summary = export_project(&project, &assets, &opts)?;
    Ok(serde_json::to_value(summary)?)
}

fn cmd_mcp(_args: &[String]) -> CliResult<Value> {
    celari_cli::mcp::run_stdio_server()?;
    Ok(json!({ "status": "ok" }))
}
