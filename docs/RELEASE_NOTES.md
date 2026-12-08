# Pyxross Workshop v0.9.6 Release Notes

## Downloads

Prebuilt portable binaries for **v0.9.6**:

- **Linux AppImage (x86_64, GLIBC 2.35+):** `pyxross-0.9.6-linux-x86_64.AppImage`
- **Linux Portable Archive (x86_64, GLIBC 2.35+):** `pyxross-0.9.6-linux-x86_64.tar.gz`
- **Windows Portable ZIP (x86_64, Windows 10/11):** `pyxross-0.9.6-windows-x86_64-portable.zip`

## What's New in 0.9.6

- **Selection & Transform UX Overhaul:**
  - **Persistent Selection Across Layers & Panels:** Switching layers or clicking panels/outside-workspace areas preserves the active selection mask (automatically recapturing its snapshot for the newly active layer), making cross-layer mask workflows seamless.
  - **Mask-Only Arrow Key Nudge:** When no transform is active, arrow keys move only the selection mask without cutting pixels into a transform; transform mode is triggered explicitly via **Ctrl + Left-Click**.
  - **Ergonomic Brush Selection Shortcut (`Z`):** Moved the default Brush Selection Tool shortcut from `B` to `Z` (within easy reach under the WASD cluster, while preserving `Z` vertical-flip inside the Tile Tool).
- **Smarter MCP Server for Region-Based Pixel Art (5 New Tools):**
  - **Region = Frame Guidance & Clean Defaults:** Expanded MCP `instructions` and schemas to document the `tile_width × tile_height` region grid model; `project_new` no longer creates a 4-frame empty `"Animation 1"` by default, and `import_png` / `img2pixel_convert` default `tile_size` to the image dimensions (with optional `tile_width`/`tile_height`, `cols`/`rows`, and `create_animation`).
  - **`project_set_tile_size`:** Dynamically change a project's region/frame size without recreating the project, complete with `region_grid` metadata and alignment warnings.
  - **`draw_ascii_grid`:** Draw complete sprites or tiles in one undoable call using a palette legend and 2D character grid (with `region: {col, row}` support).
  - **`canvas_inspect_ascii` & `canvas_analyze`:** Inspect regions with pixel-exact ASCII maps + hex color legends, color histograms, tight bounding boxes, and an `occupied_regions` map.
  - **`palette_extract_from_canvas`:** Extract dominant colors from any layer, rectangle, or region and optionally load them into the active palette.
  - **Region Addressing Everywhere:** Added `region: {col, row}` support to `canvas_snapshot`, `canvas_read_pixels`, `draw_clear_rect`, and `anim_add_frames` (plus `region_index` and alignment/bounds warnings).

## Performance & Fixes

- **Disjoint Multi-Selection Flip Fix:** Flipping two or more separate selected regions now mirrors only selected pixels and leaves unselected pixels between them completely untouched (also synced selection masks after MCP `selection_flip`).
- **Brush Selection Preview Outside Mask:** The Brush Selection Tool cursor preview now remains visible outside the current selection mask on both the main canvas and Frame Edit canvas.
- **MCP Import Animation Sync:** `import_pyxel` and `import_aseprite` now synchronize the animation playback controller immediately on import.

## Package Contents

Each package contains:
- Release binary (`pyxross` or `pyxross.exe`)
- `README.md`, MIT `LICENSE`, and `LICENSE-FONT-OFL.txt` (SIL OFL 1.1 for embedded JetBrains Mono Nerd Font)
- External default theme at `themes/builtin/theme.json` and `themes/builtin/atlas.png`
- Built-in top-bar banners in `banners/`
- Linux AppImage additionally includes `AppRun`, `pyxross.desktop`, and `pyxross.png`

## Platform Notes

- Linux builds target `x86_64-unknown-linux-gnu` on an Ubuntu 22.04 (`GLIBC 2.35`) baseline; Windows builds target native `x86_64-pc-windows-msvc`.
- Windows builds are portable (unsigned, no installer).
- On GNOME Wayland, OS-level image clipboard interop with external apps is limited because GNOME Mutter does not implement `wlr-data-control`; in-app copy/paste works normally.
