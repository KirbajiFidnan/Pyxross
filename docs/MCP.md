# Pyxross Workshop — Embedded MCP Server

Pyxross Workshop includes a built-in **Model Context Protocol (MCP)** server with zero external runtime dependencies. MCP-compatible clients can inspect and edit projects live with full undo/redo safety, or run batch pipelines headlessly.

## 1. Enabling the Embedded Server (Live GUI Mode)

1. Open **Options → MCP Server...** inside Pyxross Workshop.
2. Click **Start Server** (the enabled state and port persist across restarts).
3. Default endpoint: `http://127.0.0.1:17842/mcp` (localhost-only, never exposed to external networks).
4. Use **Copy JSON** or **Copy URL** to copy the connection snippet into your MCP client configuration.

### Client Configuration (Streamable HTTP)

```json
{
  "mcpServers": {
    "pyxross": {
      "serverUrl": "http://127.0.0.1:17842/mcp",
      "url": "http://127.0.0.1:17842/mcp"
    }
  }
}
```

## 2. Stdio & Headless Mode (`pyxross --mcp`)

For MCP clients that use stdio transport, or for background workflows:

```json
{
  "mcpServers": {
    "pyxross": {
      "command": "/path/to/pyxross",
      "args": ["--mcp"]
    }
  }
}
```

- **Auto-Attach:** If a Pyxross GUI window is already running with the MCP server enabled, `pyxross --mcp` proxies requests to the live GUI so edits appear immediately and can be undone with `Ctrl+Z`.
- **Headless Mode:** If no GUI is running (or when passing `--mcp --headless`), Pyxross runs directly against its pure-Rust headless engine without opening a window.

## 3. Available Tool Categories

- **Project, Checkpoints & Workspace:** `project_list`, `project_get_info`, `project_new`, `project_set_tile_size`, `project_open`, `project_save`, `project_switch`, `project_close`, `canvas_resize`, `checkpoint_save`, `checkpoint_list`, `checkpoint_restore`
- **Inspection, Comparison & Perception:** `canvas_snapshot`, `canvas_read_pixels`, `canvas_inspect_ascii` (supports `spaced`, `rulers`, `mode=color|mask`, `use_project_symbols`), `canvas_analyze`, `canvas_silhouette_profile`, `canvas_overlay`, `canvas_compare`, `anim_render_frame`, `canvas_perceive`, `canvas_diagnostic_snapshot`
- **Linting, Consistency & Ready Checks:** `canvas_lint`, `canvas_autofix`, `anim_consistency_report`, `region_ready_check`
- **Drawing, Region Ops & Constructive Geometry:** `draw_pixels`, `draw_blit`, `draw_line`, `draw_rect`, `draw_ellipse`, `draw_polygon`, `draw_stroke`, `draw_fill`, `draw_text`, `draw_replace_color`, `draw_ascii_grid` (supports `grid`, `patch_rows`, `use_project_symbols`), `draw_clear_rect`, `draw_construct`, `region_copy`, `region_mirror`
  - *Constrained editing & preview:* `draw_*` tools support optional guardrails (`alpha_lock`, `palette_lock`, `clip_layer_name` + `max_expand_px`, `forbid_layer_name`) and `dry_run` preview mode.
- **Shading, Outlines, Voxel Guides & Compilation:** `draw_auto_outline`, `draw_auto_shade`, `render_voxel_guide`, `compile_sprite`
- **Workflow Metadata (Symbols, Landmarks & Style Guide):** `palette_symbols_get`, `palette_symbols_set`, `landmark_set`, `landmark_get`, `landmark_delete`, `style_guide_set`, `style_guide_get`
- **Layers & Selection / Warp:** `layer_list`, `layer_create`, `layer_delete`, `layer_rename`, `layer_set_active`, `layer_set_props`, `layer_reorder`, `layer_duplicate`, `layer_merge_down`, `layer_create_group`, `selection_rect`, `selection_magic_wand`, `selection_lasso`, `selection_all`, `selection_clear`, `selection_copy`, `selection_cut`, `selection_paste`, `selection_move`, `selection_flip`, `transform_rotate`, `transform_scale`, `edit_component_or_warp`
- **Tiles & Animation:** `tile_palette_list`, `tile_create`, `tile_place`, `tile_edit_pixels`, `tile_delete`, `anim_list`, `anim_create`, `anim_delete`, `anim_set_active`, `anim_add_frames`, `anim_set_props`, `anim_playback`
- **Palettes & Color Ramps:** `palette_get`, `palette_set_colors`, `palette_add_color`, `palette_remove_color`, `palette_load_preset`, `palette_extract_from_canvas`, `palette_synthesize_ramp`, `color_set_active`
- **I/O & Image-to-Pixel:** `import_png`, `import_pyxel`, `import_aseprite`, `export_png`, `export_gif`, `export_spritesheet`, `export_pyxel`, `export_aseprite`, `img2pixel_convert`
- **History & Editor:** `undo`, `redo`, `history_info`, `camera_focus`, `tool_set`, `editor_set_options`

## 4. Read-Only Resources (`resources/list`, `resources/read`)

- `pyxross://workspace/state` (`application/json`) — open project tabs and full active project summary.
- `pyxross://project/current/manifest` (`application/json`) — serialized `.pyxross` manifest metadata of the active project.
- `pyxross://project/current/preview.png` (`image/png`) — composite PNG preview of the active canvas.
- `pyxross://project/current/palette_symbols` (`application/json`) — active project's 1-character ASCII palette symbol map (`symbols`, `transparent`, `unknown`).
- `pyxross://project/current/style_guide` (`application/json`) — active project's style guide rules and `object_specs`.
- `pyxross://project/current/progress` (`application/json`) — per-region `progress` (`ready`, `status`, `blocking_issues`) and recorded `landmarks`.

## 5. Guided Workflow Prompts (`prompts/list`, `prompts/get`)

- **`dress_all_directions`** (`object`*, `source_region`*, `base_layer`, `target_layer`, `directions`): returns a live multi-direction sprite dressing workflow pre-populated with canvas/tile geometry, current `palette_symbols`, `style_guide` (including matching `object_specs[object]`), and `progress`, guiding `side -> front-side -> back-side -> front -> back` ordering, `region_mirror` reuse, per-direction `region_ready_check`, and final `anim_consistency_report`.
- **`sprite_direction_loop`** (`region`*, `reference_region`*, `base_layer`, `target_layer`): returns a focused single-direction step-by-step checklist covering spaced+ruled ASCII inspection, `canvas_silhouette_profile`, landmarks, `canvas_overlay`, constrained drafting (`region_copy` / `draw_ascii_grid` + `clip_layer_name`), `draw_auto_outline`, `dry_run` / `canvas_diagnostic_snapshot`, and `region_ready_check`.
