# Celari Headless AI Reference & Cookbook

This document is the complete reference for driving Celari headlessly via `celari-cli` and its built-in MCP server (`celari-cli mcp`).

---

## 1. CLI Subcommands & Flags

All subcommands emit JSON to `stdout`. On failure, a structured JSON error is written to `stderr` and the process exits with a non-zero code.

### `celari-cli schema`
Prints the machine-readable JSON catalog of all CLI subcommands, `apply` batch operations, parameters, and examples.

### `celari-cli new <path.clr>`
Creates a new `.clr` project archive.
- `--title <string>` — Project title (default: `"Untitled"`).
- `--width <u32>` — Stage width in pixels (default: `1920`).
- `--height <u32>` — Stage height in pixels (default: `1080`).
- `--fps <u32>` — Integer frame rate (default: `24`). For rational frame rates (e.g. `24000/1001`), use `--fps-num <u32> --fps-den <u32>`.
- `--bg <hex>` (alias `--background`) — Stage background color, e.g. `"#13151A"` (default: `"#FFFFFF"`).
- `--sample-rate <u32>` — Audio sample rate in Hz (default: `48000`).

### `celari-cli inspect <path.clr>`
Inspects project metadata, stage settings, palette swatches, library symbols/assets, scenes, layers, and keyframes.
- `--scene <index|uuid|name>` — Restrict output to a specific scene.
- `--frame <u32>` — Evaluate the scene at `frame` and include evaluated draw items with computed world bounding boxes `[min_x, min_y, max_x, max_y]`.
- `--elements` — Include full element lists per keyframe / evaluated frame.

### `celari-cli validate <path.clr>`
Runs full structural and semantic validation:
- `Project::validate_invariants()` (non-zero FPS, unique `LayerId`s, non-overlapping keyframe spans with `duration >= 1`).
- Dangling reference checks (`SymbolId`, `AudioAssetId`, `BitmapAssetId`, `ColorSwatchId`, `mask_id`, `parent_folder`).
- Symbol nesting cycle detection.
- Non-zero stage dimensions and audio sample rate.
- Finite float checks (rejects `NaN` / `Inf` in paths, transforms, opacity, camera, etc.).
- Layer kind vs. keyframe content consistency (e.g., `Audio` layers contain `Audio` or `Empty` keyframes).

### `celari-cli apply <path.clr>`
Executes a `BatchRequest` JSON payload (`{ "ops": [ ... ] }`) atomically against a project and returns `{ "ops_applied": N, "aliases": { "$name": "<uuid>", ... }, "dry_run": false, "warnings": [] }`.
- `--ops <file.json>` — Path to JSON batch file.
- `--stdin` — Read the JSON batch payload from `stdin` (mutually exclusive with `--ops`).
- `--out <out.clr>` — Write modified project to a different path (defaults to overwriting `<path.clr>` atomically).
- `--dry-run` — Execute and validate all operations in memory and return the created `$alias -> UUID` map without writing to disk.

### `celari-cli render frame <path.clr>`
Renders a single frame deterministically via `CpuRenderer` to a PNG image.
- `--scene <index|uuid|name>` — Target scene (default: `0`).
- `--frame <u32>` — 0-indexed frame number (default: `0`).
- `--out <frame.png>` — Output PNG path.
- `--scale <f32>` — Resolution multiplier (default: `1.0`).
- `--width <u32>` / `--height <u32>` — Explicit output pixel dimensions (overrides `--scale`).
- `--transparent` — Omit stage background and write straight-alpha RGBA PNG.
- `--onion-skin` — Overlay previous (red) and next (green) frame ghosts.
- `--grid` — Draw subtle stage border, coordinate grid, and pixel ticks for spatial verification.

### `celari-cli render sheet <path.clr>`
Renders multiple frames into a single contact-sheet PNG grid for fast motion-arc review (`render contact-sheet` is also accepted as an alias).
- `--scene <index|uuid|name>` — Target scene (default: `0`).
- `--frames <csv>` — Explicit comma-separated frame indices, e.g. `"0,6,12,18"`.
- `--count <usize>` — Evenly sample `N` frames across the scene timeline (alternative to `--frames`).
- `--cols <usize>` — Number of columns in the grid (default: `4`).
- `--thumb-width <u32>` — Width of each thumbnail cell in pixels (default: `480`).
- `--transparent` — Transparent stage background.
- `--grid` — Draw coordinate grid overlay on each thumbnail.
- `--out <sheet.png>` — Output PNG path.

### `celari-cli export <path.clr>`
Exports the full timeline (or a frame range) using `celari-export` with deterministic CPU rendering (`prefer_gpu: false`).
- `--scene <index|uuid|name>` — Target scene (default: `0`).
- `--format <png-seq|mp4|webm>` — Output format.
- `--out <path>` — Output directory (for `png-seq`) or video file path (for `mp4`/`webm`).
- `--scale <f32>` — Resolution scale multiplier (default: `1.0`).
- `--start <u32>` / `--end <u32>` — Optional exclusive frame range `[start, end)` (must provide both).
- `--transparent` — Transparent background (for `png-seq`).
- `--prefix <string>` — Filename prefix for `png-seq` frames and WAV master (default: `"celari_export"`).
- `--crf <u8>` — Video quality factor for `mp4`/`webm` (default: `18`).
- `--wav-bit-depth <24|32f>` — Master WAV bit depth for `png-seq` (default: `24`).

### `celari-cli mcp`
Starts a stdio JSON-RPC Model Context Protocol (MCP) server exposing Celari tools directly to MCP-capable AI agents.

---

## 2. Addressing, `$alias` Variables, and Shared Types

### Symbolic `$alias` & By-Name Resolution
To avoid manual UUID tracking across multi-step edits, `apply` supports symbolic aliases and by-name lookup:
- **Creating an alias:** Any creation op accepts `"as": "$my_name"` (leading `$` recommended). Subsequent ops in the same batch can reference `"$my_name"`, and the final JSON response includes `"aliases": { "$my_name": "<uuid>" }`.
- **Scene resolution:** Accepts a 0-based integer index (`0`), UUID string, `$alias`, or exact scene name (`"Escena 1"`). Defaults to scene `0` when omitted.
- **Layer resolution:** Accepts UUID string, `$alias`, or exact layer name (`"Background"`).
- **Swatch resolution:** Accepts UUID string, `$alias`, exact swatch name, or `"swatch:<name|alias|uuid>"` inside fill/stroke color fields.
- **Symbol resolution:** Accepts UUID string, `$alias`, or exact symbol name.
- **Element resolution:** Accepts UUID string or `$alias`.

### Shared JSON Shapes
- **Color:** Hex string `"#RGB"`, `"#RGBA"`, `"#RRGGBB"`, or `"#RRGGBBAA"`, or swatch reference `"swatch:<name|uuid|$alias>"` or `"$swatch_alias"`.
- **Fill:**
  - Solid: `"#E5904D"` or `"swatch:$ball_color"` (or `{ "type": "solid", "color": "..." }`)
  - Linear gradient: `{ "type": "linear_gradient", "start": [x0, y0], "end": [x1, y1], "stops": [{ "offset": 0.0, "color": "#..." }, ...], "extend"?: "pad|repeat|reflect" }`
  - Radial gradient: `{ "type": "radial_gradient", "center": [cx, cy], "radius": r, "focal_point"?: [fx, fy], "stops": [...], "extend"?: "pad|repeat|reflect" }`
- **Stroke:** `{ "color": "#181B22", "width": 4.0, "cap"?: "round|butt|square", "join"?: "round|miter|bevel", "miter_limit"?: 4.0 }`
- **Transform2D:** `{ "x"?, "y"?, "pivot_x"?, "pivot_y"?, "scale_x"?, "scale_y"?, "skew_x"?, "skew_y"?, "rotation"? (rad), "rotation_deg"? (deg) }` (all fields optional; omitted fields default to identity on creation or preserve existing values on `transform_element`).
- **SVG Path `d`:** Supports full SVG path syntax (`M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `T/t`, `A/a`, `Z/z`).

---

## 3. Complete `apply` Batch Operation Reference

A batch request has the shape `{ "ops": [ { "op": "<name>", ... }, ... ] }`.

### Stage & Scenes
| Op | Key Parameters | Description |
| :--- | :--- | :--- |
| `set_stage` | `width?`, `height?`, `fps?`, `fps_num?`, `fps_den?`, `background_color?`, `audio_sample_rate?`, `title?`, `author?` | Updates project metadata and `StageSettings`. |
| `add_scene` | `name`, `as?` | Appends a new scene with a default layer. |
| `rename_scene` | `scene`, `name` | Renames an existing scene. |
| `remove_scene` | `scene` | Removes a scene (project must keep at least 1 scene). |

### Palette Swatches
| Op | Key Parameters | Description |
| :--- | :--- | :--- |
| `add_swatch` | `name`, `color`, `as?` | Adds a linked `ColorSwatch` to `Library.swatches`. |
| `update_swatch` | `swatch`, `name?`, `color?` | Updates a swatch's name and/or RGBA color (updates all referencing shapes). |

### Layers
| Op | Key Parameters | Description |
| :--- | :--- | :--- |
| `add_layer` | `scene?`, `symbol?`, `name`, `kind?` (`normal\|guide\|mask\|masked\|folder\|audio`), `mask_layer?`, `parent_folder?`, `index?`, `visible?`, `locked?`, `opacity?`, `blend_mode?`, `as?` | Inserts a layer in a scene or symbol timeline (bottom-to-top Z-order). |
| `remove_layer` | `scene?`, `symbol?`, `layer` | Deletes a layer from the timeline. |
| `reorder_layer` | `scene?`, `symbol?`, `layer`, `to_index` | Moves a layer to a new Z-order index. |
| `set_layer_state` | `scene?`, `symbol?`, `layer`, `visible?`, `locked?`, `outline_mode?`, `name?`, `opacity?`, `blend_mode?` | Updates layer properties and compositing state. |

### Timeline & Keyframes
| Op | Key Parameters | Description |
| :--- | :--- | :--- |
| `insert_keyframe` | `scene?`, `symbol?`, `layer`, `frame` | Inserts a keyframe at `frame`, duplicating the active keyframe's content (Flash `F6`). |
| `insert_blank_keyframe` | `scene?`, `symbol?`, `layer`, `frame` | Inserts an empty keyframe at `frame` (Flash `F7`). |
| `insert_frames` | `scene?`, `symbol?`, `layer`, `frame` (or `at_frame`), `count?` | Extends the span covering `frame` by `count` frames (Flash `F5`). |
| `remove_frames` | `scene?`, `symbol?`, `layer`, `frame` (or `at_frame`), `count?` | Shortens/removes `count` frames starting at `frame` (Flash `Shift+F5`). |
| `move_keyframe` | `scene?`, `symbol?`, `layer`, `from`, `to` | Moves a keyframe to a new start frame. |
| `set_tween` | `scene?`, `symbol?`, `layer`, `frame`, `preset?` (`linear\|ease_in\|ease_out\|ease_in_out`), `p1?` `[x,y]`, `p2?` `[x,y]`, `extra_rotations?`, `clear?` | Configures or clears a Classic Tween on the keyframe at `frame`. |
| `set_keyframe_label` | `scene?`, `symbol?`, `layer`, `frame`, `label?` (`string \| null`) | Sets or clears a descriptive frame label. |

### Vector Drawing & Primitives
All drawing ops accept `scene?` or `symbol?` (to draw inside a symbol's timeline), `layer`, `frame?` (default `0`), `fill?`, `stroke?`, `fill_rule?` (`non_zero\|even_odd`), `transform?`, and `as?`.

| Op | Geometry Parameters | Description |
| :--- | :--- | :--- |
| `add_rect` | `x`, `y`, `width`, `height`, `corner_radius?` | Adds a rectangle (or rounded rectangle). |
| `add_oval` | `(cx, cy, rx, ry)` OR `(x, y, width, height)` | Adds an ellipse/circle. |
| `add_line` | `x1`, `y1`, `x2`, `y2` | Adds a straight line segment. |
| `add_polygon` | `cx`, `cy`, `radius`, `sides`, `rotation_deg?` | Adds a regular N-sided polygon. |
| `add_star` | `cx`, `cy`, `outer_radius`, `inner_radius`, `points`, `rotation_deg?` | Adds a star polygon. |
| `add_path` | `d` | Parses an SVG path `d` string into a `VectorShape`. |
| `add_brush_stroke` | `samples` (`[[x, y, pressure], ...]` or `[{x,y,pressure}, ...]`), `min_width?`, `max_width?` | Expands pressure-sampled points into a filled calligraphic contour. |
| `add_polyline` | `points` (`[[x, y], ...]`), `closed?`, `smooth?`, `tolerance?`, `smoothing?` | Adds a polyline with optional Bézier curve fitting/smoothing. |

### Element Editing
| Op | Key Parameters | Description |
| :--- | :--- | :--- |
| `transform_element` | `scene?`, `symbol?`, `layer`, `frame?`, `element`, `transform` | Updates an element's `Transform2D` (omitted fields preserve existing values). |
| `set_element_style` | `scene?`, `symbol?`, `layer`, `frame?`, `element`, `shape_index?`, `fill?`, `clear_fill?`, `stroke?`, `clear_stroke?` | Updates or clears fill/stroke styling on a vector element. |
| `remove_element` | `scene?`, `symbol?`, `layer`, `frame?`, `element` | Removes an element from a keyframe. |
| `reorder_element` | `scene?`, `symbol?`, `layer`, `frame?`, `element`, `to_index` | Changes an element's draw order within its keyframe. |

### Symbols & Library
| Op | Key Parameters | Description |
| :--- | :--- | :--- |
| `create_symbol` | `name`, `kind?` (`graphic\|movie_clip`), `pivot?` `[x, y]`, `from_elements?` (`{ scene?, layer, frame, elements }`), `as?` | Creates an empty symbol or converts existing elements into a reusable symbol (`F8`). |
| `add_symbol_instance` | `scene?`, `target_symbol?`, `layer`, `frame?`, `symbol`, `transform?`, `playback?` (`loop\|play_once\|single_frame`), `single_frame?`, `first_frame?`, `color_effect?`, `blend_mode?`, `as?` | Places an instance of a library symbol onto a keyframe. |

### Camera
| Op | Key Parameters | Description |
| :--- | :--- | :--- |
| `set_camera_keyframe` | `scene?`, `frame`, `position?` `[x, y]`, `zoom?`, `rotation?`, `rotation_deg?`, `duration?`, `tween?`, `enabled?` | Inserts or updates a camera keyframe on `Scene.camera`. |
| `remove_camera_keyframe` | `scene?`, `frame` | Removes a camera keyframe from `Scene.camera`. |

### Bitmaps & Audio
| Op | Key Parameters | Description |
| :--- | :--- | :--- |
| `import_bitmap` | `path`, `name?`, `as?` | Embeds an image file (PNG/JPEG/etc.) into `AssetStore` + `Library.bitmap_assets`. |
| `add_bitmap_instance` | `scene?`, `symbol?`, `layer`, `frame?`, `asset`, `transform?`, `color_effect?`, `blend_mode?`, `as?` | Places an embedded bitmap onto a keyframe. |
| `import_audio` | `path`, `name?`, `as?` | Embeds an audio file (WAV/MP3/OGG/FLAC) into `AssetStore` + `Library.audio_assets`. |
| `add_audio_clip` | `scene?`, `layer`, `frame?`, `asset`, `sync_mode?` (`stream\|event\|stop`), `trim_start_samples?`, `trim_end_samples?`, `volume_db?`, `pan?`, `fade_in_samples?`, `fade_out_samples?`, `loop_count?`, `as?` | Places an audio clip on an audio layer keyframe. |

---

## 4. MCP Server Tools (`celari-cli mcp`)

When connected over stdio, `celari-cli mcp` exposes the following tools:

| Tool | Purpose |
| :--- | :--- |
| `celari_schema` | Returns the full JSON schema and op catalog for self-discovery. |
| `celari_new_project` | Creates a new `.clr` project with stage size, FPS, title, and background color. |
| `celari_inspect` | Inspects project structure, layers, keyframes, and evaluated world bounding boxes at a given frame. |
| `celari_validate` | Runs full invariant, reference, cycle, and float-finiteness validation. |
| `celari_apply_ops` | Executes a `BatchRequest` (`ops` array) with `$alias` resolution and optional `dry_run`. |
| `celari_render_frame` | Renders a single frame to PNG (with optional `scale`, `transparent`, `onion_skin`, `grid`) and returns the PNG as an MCP image content block. |
| `celari_render_contact_sheet` | Renders a multi-frame contact sheet PNG grid and returns it as an MCP image content block. |
| `celari_export` | Exports the project to `png-seq` (+ WAV), `mp4`, or `webm`. |

---

## 5. Cookbook: Building & Verifying an Animation

Using the included [examples/ai_bouncing_ball.json](../examples/ai_bouncing_ball.json):

```bash
# 1. Create a blank project
celari-cli new /tmp/bouncing_ball.clr --title "Bouncing_Ball" --width 1280 --height 720 --fps 24

# 2. Apply the 24-frame bouncing ball batch script
celari-cli apply /tmp/bouncing_ball.clr --ops examples/ai_bouncing_ball.json

# 3. Validate invariants & references
celari-cli validate /tmp/bouncing_ball.clr

# 4. Inspect bounding boxes at ground impact (frame 12)
celari-cli inspect /tmp/bouncing_ball.clr --frame 12 --elements

# 5. Render a contact sheet to visually review the full bounce arc & squash-and-stretch
celari-cli render sheet /tmp/bouncing_ball.clr --frames "0,4,8,10,12,14,18,23" --cols 4 --thumb-width 320 --out /tmp/bouncing_ball_sheet.png

# 6. Render the impact frame with coordinate grid overlay
celari-cli render frame /tmp/bouncing_ball.clr --frame 12 --grid --out /tmp/bouncing_ball_f12.png

# 7. Export final MP4
celari-cli export /tmp/bouncing_ball.clr --format mp4 --out /tmp/bouncing_ball.mp4
```
