# Pyxross Workshop — Embedded MCP Server

Pyxross Workshop includes a built-in **Model Context Protocol (MCP)** server with zero external runtime dependencies. It allows AI assistants (Antigravity, Claude Code, Cursor, etc.) to inspect and edit your pixel-art projects live with full undo/redo safety, or run autonomous batch pipelines headlessly.

## 1. Enabling the Embedded Server (Live GUI Mode)

1. Open **Edit → Editor Options** inside Pyxross Workshop.
2. Check **Enable embedded MCP server (persists across restarts)**.
   - Once enabled, it automatically starts every time you launch Pyxross.
   - When unchecked, it immediately stops and stays off on future launches.
3. Default endpoint: `http://127.0.0.1:17842/mcp` (localhost-only, never exposed to external networks).
4. Click **Copy MCP Config JSON** to copy a ready-to-paste configuration snippet.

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

For MCP clients that prefer stdio transport, or for autonomous background workflows:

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

- **Auto-Attach:** If a Pyxross GUI window is already running with MCP enabled, `pyxross --mcp` automatically proxies requests to the live GUI so you can watch edits in real time and undo with `Ctrl+Z`.
- **Headless Mode:** If no GUI is running (or if you pass `--mcp --headless`), Pyxross runs directly against its pure-Rust headless engine without opening a window.

## 3. Available Tool Categories

- **Project & Workspace:** `project_list`, `project_get_info`, `project_new`, `project_open`, `project_save`, `project_switch`, `project_close`, `canvas_resize`
- **Visual Inspection (Vision):** `canvas_snapshot` (returns PNG image blocks with optional upscaling, checkerboard & grid), `canvas_read_pixels`, `anim_render_frame`
- **Drawing:** `draw_pixels`, `draw_blit` (2D color array or base64 PNG), `draw_line`, `draw_rect`, `draw_ellipse`, `draw_polygon`, `draw_stroke`, `draw_fill`, `draw_text`, `draw_replace_color`, `draw_clear_rect`
- **Layers & Groups:** `layer_list`, `layer_create`, `layer_create_group`, `layer_delete`, `layer_rename`, `layer_set_active`, `layer_set_props`, `layer_reorder`, `layer_duplicate`, `layer_merge_down`
- **Selection & Transforms:** `selection_rect`, `selection_magic_wand`, `selection_lasso`, `selection_all`, `selection_clear`, `selection_copy`, `selection_cut`, `selection_paste`, `selection_move`, `selection_flip`, `transform_rotate` (RotSprite / CleanEdge / Rotxel / PyxRot), `transform_scale`
- **Tilemap & Tile Palette:** `tile_palette_list`, `tile_create`, `tile_place`, `tile_edit_pixels` (live write-back to all instances), `tile_delete`
- **Animations:** `anim_list`, `anim_create`, `anim_delete`, `anim_set_active`, `anim_add_frames`, `anim_set_props`, `anim_playback`
- **Palette & Colors:** `palette_get`, `palette_set_colors`, `palette_add_color`, `palette_remove_color`, `palette_load_preset`, `color_set_active`
- **I/O & Img2Pixel:** `import_png`, `import_pyxel`, `import_aseprite`, `export_png`, `export_gif`, `export_spritesheet`, `export_pyxel`, `export_aseprite`, `img2pixel_convert`
- **History & Editor:** `undo`, `redo`, `history_info`, `camera_focus`, `tool_set`, `editor_set_options`
