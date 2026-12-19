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

- **Project & Workspace:** `project_list`, `project_get_info`, `project_new`, `project_set_tile_size`, `project_open`, `project_save`, `project_switch`, `project_close`, `canvas_resize`
- **Inspection & Perception:** `canvas_snapshot`, `canvas_read_pixels`, `canvas_inspect_ascii`, `canvas_analyze`, `anim_render_frame`, `canvas_perceive`, `canvas_diagnostic_snapshot`
- **Linting & Auto-Fix:** `canvas_lint`, `canvas_autofix`
- **Drawing & Constructive Geometry:** `draw_pixels`, `draw_blit`, `draw_line`, `draw_rect`, `draw_ellipse`, `draw_polygon`, `draw_stroke`, `draw_fill`, `draw_text`, `draw_replace_color`, `draw_ascii_grid`, `draw_clear_rect`, `draw_construct`
- **Shading, Outlines & Compilation:** `draw_auto_outline`, `draw_auto_shade`, `compile_sprite`
- **Layers & Selection / Warp:** `layer_list`, `layer_create`, `layer_delete`, `layer_rename`, `layer_set_active`, `layer_set_props`, `layer_reorder`, `layer_duplicate`, `layer_merge_down`, `layer_create_group`, `selection_rect`, `selection_magic_wand`, `selection_lasso`, `selection_all`, `selection_clear`, `selection_copy`, `selection_cut`, `selection_paste`, `selection_move`, `selection_flip`, `transform_rotate`, `transform_scale`, `edit_component_or_warp`
- **Tiles & Animation:** `tile_palette_list`, `tile_create`, `tile_place`, `tile_edit_pixels`, `tile_delete`, `anim_list`, `anim_create`, `anim_delete`, `anim_set_active`, `anim_add_frames`, `anim_set_props`, `anim_playback`
- **Palettes & Color Ramps:** `palette_get`, `palette_set_colors`, `palette_add_color`, `palette_remove_color`, `palette_load_preset`, `palette_extract_from_canvas`, `palette_synthesize_ramp`, `color_set_active`
- **I/O & Image-to-Pixel:** `import_png`, `import_pyxel`, `import_aseprite`, `export_png`, `export_gif`, `export_spritesheet`, `export_pyxel`, `export_aseprite`, `img2pixel_convert`
- **History & Editor:** `undo`, `redo`, `history_info`, `camera_focus`, `tool_set`, `editor_set_options`
