# Celari — AI Agent Guide

Celari is a 2D vector animation studio written in Rust with a strictly decoupled, headless-first core. AI agents can create, inspect, validate, visually verify, and export `.clr` animation projects without a display server, GPU, or GUI window.

---

## 1. Headless Architecture

The Cargo workspace separates deterministic animation logic from the desktop GUI:

- **Headless Core Crates (zero GUI/windowing dependencies):**
  - `celari-model`: Document tree (`Project`, `Scene`, `Timeline`, `Layer`, `Keyframe`, `DisplayElement`, `Library`, `ColorSwatch`), `.clr` atomic ZIP I/O, and `CommandHistory` undo/redo.
  - `celari-vector`: Bézier primitives, stroke stabilization/fitting, brush contour expansion, path deformation, eraser, and spatial indexing.
  - `celari-timeline`: Pure, stateless scene evaluation (`evaluate_scene`, `evaluate_onion_skin`), Classic Tween interpolation, nested symbols, and camera tracks.
  - `celari-audio`: Audio decoding, resampling, and offline stereo PCM mixing.
  - `celari-render`: Unified 2D renderer with deterministic `vello_cpu` (`CpuRenderer`) and optional `wgpu` (`GpuRenderer`).
  - `celari-export`: Headless export backends (`SinglePngBackend`, `ImageSequenceAudioBackend`, `FfmpegSidecarBackend`).
- **Headless Agent Interface:**
  - `celari-cli`: Dedicated CLI binary + stdio MCP server (`celari-cli mcp`) built exclusively on the 6 core crates.
- **Desktop GUI (do not use for headless automation):**
  - `celari-app`: `eframe`/`egui`/`wgpu` desktop application.

---

## 2. Coordinate System & Model Conventions

- **Stage coordinates:** Origin `(0, 0)` is **top-left**; `+X` points right, `+Y` points down. Default stage size is `1920 × 1080`.
- **Layer Z-order:** Bottom-to-top painter's order (`layers[0]` is the background; higher indices render on top).
- **Frames:** **0-indexed** (`frame 0` is the first frame). Each keyframe occupies `[start, start + duration)` with `duration >= 1` and non-overlapping spans.
- **Frame rate:** Exact rational `num/den` (e.g., `24/1`, `30000/1001`) for zero-drift audio/video sync.
- **Transforms (`Transform2D`):** Decomposed into `x`, `y`, `pivot_x`, `pivot_y`, `scale_x`, `scale_y`, `skew_x`, `skew_y`, and `rotation` (radians) so Classic Tweens interpolate cleanly without matrix collapse. When animating an object with scale/rotation, author its geometry centered around `(0, 0)` and place it via `transform.x` / `transform.y`.
- **Colors & Swatches:** Hex strings (`"#RRGGBB"` or `"#RRGGBBAA"`) or linked palette references (`"swatch:<name|alias|uuid>"`). Updating a swatch updates every referencing shape automatically.
- **Text limitation:** `DisplayElement::Text` is currently a model placeholder and is not yet rendered by `celari-timeline`. Use `add_path` with SVG `d` paths for rendered lettering/shapes.

---

## 3. Quickstart (`celari-cli`)

Build once (fast, no GUI crates):

```bash
cargo build -p celari-cli
```

Core commands (all emit JSON to `stdout`, structured errors to `stderr`, and non-zero exit codes on failure):

```bash
# 1. Self-discover exact CLI & batch op JSON schema
celari-cli schema

# 2. Create a new .clr project
celari-cli new project.clr --title "Demo" --width 1280 --height 720 --fps 24 --bg "#13151A"

# 3. Apply a JSON batch of operations (file or stdin with `--stdin`)
celari-cli apply project.clr --ops examples/ai_bouncing_ball.json
celari-cli apply project.clr --ops ops.json --dry-run
celari-cli apply project.clr --stdin < ops.json

# 4. Validate invariants, references, cycles, and numeric sanity
celari-cli validate project.clr

# 5. Inspect project tree and evaluated element world bounding boxes at frame N
celari-cli inspect project.clr --scene 0 --frame 12 --elements

# 6. Render a single frame (deterministic CPU) with optional coordinate grid / onion skin
celari-cli render frame project.clr --frame 12 --out frame_12.png --grid
celari-cli render frame project.clr --frame 12 --out frame_12_onion.png --onion-skin

# 7. Render a multi-frame contact sheet to review an entire motion arc in one image
celari-cli render sheet project.clr --frames "0,4,8,10,12,14,18,23" --cols 4 --thumb-width 480 --out sheet.png

# 8. Export final media (PNG sequence + WAV, MP4, or WebM)
celari-cli export project.clr --format png-seq --out ./out_frames
celari-cli export project.clr --format mp4 --out animation.mp4
celari-cli export project.clr --format webm --out animation.webm

# 9. Run as a stdio MCP server
celari-cli mcp
```

---

## 4. Recommended Iterative AI Workflow

1. **Discover:** Run `celari-cli schema` if you need exact parameter names or op shapes.
2. **Author:** Build or edit the scene using `celari-cli apply` with `$alias` handles (e.g., `"as": "$hero"`), linked swatches, SVG `d` paths, and Classic Tweens.
3. **Validate:** Run `celari-cli validate project.clr` to catch dangling IDs, overlapping keyframes, invalid spans, or `NaN`/`Inf` values.
4. **Measure:** Run `celari-cli inspect project.clr --frame N --elements` to verify element world bounding boxes `[min_x, min_y, max_x, max_y]` numerically.
5. **Visually Inspect:** Render key frames with `celari-cli render frame --grid` (adds subtle stage border and coordinate ticks) and motion overviews with `celari-cli render sheet`. Inspect the resulting PNGs to verify framing, overlap, squash-and-stretch, and timing.
6. **Refine:** Apply targeted `transform_element`, `set_element_style`, `set_tween`, or keyframe adjustments and re-render.
7. **Export:** Export to `png-seq`, `mp4`, or `webm` once visual verification passes.

---

## 5. Step-by-Step: Connecting an AI Agent to Celari

AI agents can drive Celari through either the **MCP Server** (recommended for interactive multimodal agents) or the **Headless CLI** (for terminal coding agents and shell automation).

### Option A: Connect via MCP Server (`celari-cli mcp`)

1. **Build or install `celari-cli`:**
   ```bash
   cargo install --path crates/celari-cli
   # or build locally without installing:
   cargo build --release -p celari-cli
   ```
2. **Add Celari to your MCP client config** (Claude Desktop `claude_desktop_config.json`, Cursor `.cursor/mcp.json`, Antigravity `mcp_config.json`, or Codex `mcpServers`):
   ```json
   {
     "mcpServers": {
       "celari": {
         "command": "celari-cli",
         "args": ["mcp"]
       }
     }
   }
   ```
   Or run directly from a source checkout without installing:
   ```json
   {
     "mcpServers": {
       "celari": {
         "command": "cargo",
         "args": ["run", "-q", "--release", "-p", "celari-cli", "--", "mcp"],
         "cwd": "/absolute/path/to/celari"
       }
     }
   }
   ```
3. **Create & verify animations via MCP tools:**
   - Call `celari_schema` to inspect exact op parameters.
   - Call `celari_new_project` to create a `.clr` file.
   - Call `celari_apply_ops` with a JSON `ops` array using `$alias` handles, SVG `d` paths, swatches, keyframes, and tweens.
   - Call `celari_validate` and `celari_inspect` (with `frame` + `elements: true`) to verify structure and bounding boxes.
   - Call `celari_render_frame` (`grid: true`) or `celari_render_contact_sheet` — both return PNGs directly as MCP image content blocks for visual verification.
   - Call `celari_export` to produce `png-seq` (+ WAV), `mp4`, or `webm`.

### Option B: Connect via Headless CLI (`celari-cli`)

1. **Build `celari-cli`:** `cargo build --release -p celari-cli`
2. **Create a project:** `celari-cli new demo.clr --title "Demo" --width 1280 --height 720 --fps 24`
3. **Author via JSON batch ops:** `celari-cli apply demo.clr --ops examples/ai_bouncing_ball.json` (or pipe JSON via `--stdin`)
4. **Validate & measure:** `celari-cli validate demo.clr` and `celari-cli inspect demo.clr --frame 12 --elements`
5. **Visually inspect:** `celari-cli render frame demo.clr --frame 12 --grid --out f12.png` and `celari-cli render sheet demo.clr --frames "0,6,12,18,23" --cols 5 --out sheet.png`
6. **Export:** `celari-cli export demo.clr --format mp4 --out demo.mp4`

---

## 6. Workspace Hygiene for Agents

- **Always use deterministic CPU rendering** (`celari-cli` forces `CpuRenderer` / `prefer_gpu: false`) so results are identical across CI, containers, and local machines without GPU driver variance.
- **Do not launch `celari-app` for automation** unless explicitly testing desktop UI behavior.
- **Full reference:** See [docs/headless-ai.md](docs/headless-ai.md) for the complete `celari-cli` command, batch op, and MCP tool reference, and [examples/ai_bouncing_ball.json](examples/ai_bouncing_ball.json) for a complete runnable animation script.
