# Changelog

All notable changes to **Pyxross Workshop** are documented in this file.

## [0.9.8] - 2026-12-22

### Added
- **Spaced & Ruled ASCII Grid Workflow & Sheet-Wide Palette Symbols:**
  - Extended `canvas_inspect_ascii` with `spaced`, `rulers`, `mode` (`"color"` | `"mask"`), `use_project_symbols`, and `auto_assign_symbols` while preserving legacy defaults.
  - Added `palette_symbols_get` and `palette_symbols_set` for persistent, digit-free sheet-wide symbol maps with optional semantic labels.
  - Upgraded `draw_ascii_grid` to parse spaced/ruled `grid` text, `use_project_symbols`, row-range `patch_rows`, and `strict_size` dimension/symbol validation.
- **Vision, Comparison & Single-Call Region Transforms:**
  - Added `canvas_silhouette_profile`, text onion-skin `canvas_overlay` (`A`/`B`/`*`/`.`), and `canvas_compare`.
  - Added single-step undoable `region_copy` (with flip, shift, RotSprite/CleanEdge/Rotxel/nearest rotation, `clear_dst`, constraints, `reject_on_clip`, and `dry_run`) and `region_mirror`.
- **Constrained Drawing & Dry-Run Preview Across All Draw Tools:**
  - Wired `EditConstraints` (`clip_layer_name`, `max_expand_px`, `forbid_layer_name`, `alpha_lock`, `palette_lock`), `reject_on_clip`, and `dry_run` preview across all `draw_*` tools.
- **Cross-Frame Validation, Ready Gate, Checkpoints, Landmarks & Voxel Guide:**
  - Added `anim_consistency_report` (bbox/centroid/area/palette consistency and exact/silhouette mirror-pair verification) and `region_ready_check` (Chebyshev clip-mask overhang, lint, palette, and progress gate).
  - Added `landmark_set/get/delete`, `style_guide_set/get`, in-memory named `checkpoint_save/list/restore`, and pure-core 8-direction orthographic `render_voxel_guide` (with optional atomic undoable guide-layer stamping).
  - Persisted optional `AssistMetadata` (`palette_symbols`, `landmarks`, `style_guide`, `progress`) inside `.pyxross` manifests with full backward compatibility (`FORMAT_VERSION = 8`, `#[serde(default)]`).
- **MCP `prompts` Capability & Live Workflow `resources`:**
  - Implemented `prompts/list` and `prompts/get` with `dress_all_directions` and `sprite_direction_loop` guided templates incorporating live project state.
  - Added read-only resources `pyxross://project/current/palette_symbols`, `pyxross://project/current/style_guide`, and `pyxross://project/current/progress`.

### Fixed
- **Full Layer Undo/Redo Coverage:** routed `layer_create`, `layer_delete`, `layer_rename`, `layer_set_props` (including `locked`), `layer_reorder`, and `layer_duplicate` through `UndoStack` / `LayerStackController`.
- **Memory & OOM Hardening Across Core, MCP, Importers, and UI:**
  - Bounded `UndoStack` by step count (256) and approximate byte budget (512 MiB), shrunk `StrokeSession::finish` and `DeltaRecorder::finish` to tight changed-pixel bounding boxes, and guarded `brush::bresenham_line` and `ChunkManager::mark_dirty` against overflow/aliasing.
  - Guarded MCP `draw_blit`, `draw_line`/`draw_polygon`/`draw_stroke`, `draw_text`/`core::text`, upscaled PNG previews/snapshots (16.7M px ceiling with automatic scale clamping), `canvas_read_pixels` (`non_transparent_only`), `canvas_silhouette_profile`, `anim_consistency_report` (512 frames), and `ProjectCheckpoint` total memory (256 MiB).
  - Bounded `assist` primitives/curves, `lint_region` `O(U²)` low-contrast pair search and defect arrays, `ClipMask::build`, and `TransformObject`/`CurveTransform`/`CleanEdge` upper dimensions.
  - Hardened PNG, Aseprite, Pyxel, ZIP archive, and GIF decoders against oversized headers, overlapping ZIP entries, and decompression bombs with cumulative byte budgets.
  - Bounded MCP HTTP request/header/chunk line reads, concurrent connections (32), JSON-RPC batch size (64), GUI bridge queue depth (64), and stdio line length (32 MiB).
  - Eliminated per-frame deep clones in Aseprite/Pyxel import panels, released heavy import/banner/onion buffers and GPU textures on close/completion, downscaled banner picker thumbnails, and serialized portable autosaves one dirty tab at a time.

## [0.9.7] - 2026-12-20

### Added
- **Pure-Rust Algorithmic Pixel-Art Engine (`src/core/assist/`) & 10 New MCP Tools:**
  - `palette_synthesize_ramp`: OKLab perceptual color matching, hue-shifted dark-to-light ramp synthesis, and canvas ramp extraction.
  - `canvas_perceive`: 4/8-connected component analysis with adjacency graph and `is_enclosed` interior detail detection, Zhang-Suen skeleton/constriction extraction, and layer-fit overhang/gap auditing.
  - `canvas_diagnostic_snapshot`: zoomed PNG snapshots with embedded 3×5 bitmap coordinate rulers, pixel grid, component bounding boxes, and lint defect overlays.
  - `canvas_lint` & `canvas_autofix`: detects exterior orphans, isolated interior detail pixels, pinholes, L-corner doubles, contour jaggies, banding runs, pillow-shading correlation, palette leaks, low-contrast pairs, and border clipping, with safe deterministic auto-fixing that preserves interior single-pixel details.
  - `draw_construct`: pixel-perfect Catmull-Rom curves/fills, tapered capsules and limb chains, 2D SDF booleans (`union`, `smooth_union`, `subtract`, `intersect`), inverse-trigonometric cylindrical surface wrapping, and foreshortened symmetry under `alpha_lock`, `palette_lock`, and clip masks.
  - `draw_auto_outline` & `draw_auto_shade`: outside/inside 1px outlines, directional selective outlining (`selout`), inter-layer articulation seams, non-pillow 2.5D normal profiles (`cylinder_v`, `cylinder_h`, `dome`, `flat_bevel`, `drape`), inter-layer ambient occlusion, material shaders (`matte`, `metal`, `cloth`, `rough_cluster`), and ordered dithering.
  - `edit_component_or_warp`: surgical single-component move/erase/recolor/RotSprite-rotation and palette-pure inverse-mapped piecewise anchor warping.
  - `compile_sprite`: declarative 5-pass multi-layer JSON sprite compiler executing in a single atomic Undo/Redo step (`CompositeCommand` + `LayerAddCommand` + `DeltaRecorder`).
- **Dedicated MCP Server Panel (`Options → MCP Server...`):** moved embedded MCP server controls out of **Editor Options** into a standalone resizable floating panel with status indicator dot, Start/Stop toggle, port selector, endpoint URL, client JSON snippet, one-click Copy JSON / Copy URL actions, and live tool/call counters.
- **5-Minute Portable Autosaves (`<program_dir>/autosaves/`):** automatically writes `.pyxross` archive backups for every modified open tab every 5 minutes into an `autosaves/` folder beside the executable (or AppImage), retaining the latest 10 backups per project without clearing `dirty`, altering the project path, or polluting Recent Projects.
- **Recent Projects Submenu (`File → Recent Projects ▸`):** tracks up to 8 recently opened or saved projects in a persistent MRU list with a right-opening cascade submenu, full-path hover tooltips, missing-file cleanup, and a Clear Recent Projects action.
- **Selection Undo/Redo History:** selection changes (`Select`, `Select All`, `Invert Selection`, `Deselect`) are now recorded as `SelectionCommand` entries on the Undo/Redo stack, so normal pixel or layer undo/redo steps preserve the active selection instead of clearing it.
- **Live Selection Dimension Badge:** displays a theme-linked `W:… H:…` readout (`panel_bg` fill, `panel_border` stroke) beside the bottom-right of the cursor while dragging a live marquee, lasso, or region-cell selection.

### Changed
- **Editor Options Panel:** streamlined to Transform Controls after moving MCP server management to its dedicated panel (keeping existing `editor_options.json` fields for backwards compatibility).
- **Documentation & Repository Hygiene:** refreshed `README.md` with a clean, emoji-free layout covering features through v0.9.7, updated `docs/MCP.md`, and ignored local `/autosaves` and `/.agents` directories in `.gitignore`.

## [0.9.6] - 2026-12-08

### Added
- **MCP Region-Aware & Pixel-Art Inspection/Drawing Tools:**
  - `project_set_tile_size`: dynamically updates a project's region/frame cell size (`tile_width × tile_height`), resizes layer tilemaps, clears caches, and reports `region_grid` plus alignment warnings.
  - `draw_ascii_grid`: draws a complete sprite or tile from a compact 2D character grid and palette legend (supports `x`/`y` or `region: {col, row}`) in a single undoable operation.
  - `canvas_inspect_ascii`: returns a compact 2D ASCII pixel map, exact hex color legend with counts, and tight non-transparent bounding box for a region or rectangle.
  - `canvas_analyze`: computes color histogram, opaque/transparent pixel counts, tight bounding box, and an `occupied_regions` map across the region grid.
  - `palette_extract_from_canvas`: extracts dominant non-transparent colors from a canvas, layer, rectangle, or region and optionally applies them to the project palette.
  - Added `region: {col, row}` addressing to `canvas_snapshot`, `canvas_read_pixels`, `draw_clear_rect`, and `anim_add_frames` (also supports `region_index`), plus `region_grid` metadata in `project_get_info` and all project summaries.

### Changed
- **Brush Selection Shortcut:** reassigned the default Brush Selection Tool shortcut from `B` to `Z` (right under the left hand in the WASD cluster, with Tile Tool `Z` vertical-flip conflict protection).
- **Selection Persistence Across Layers & Panels:** switching layers (`Select`, `Add`, `CreateGroup`, `Ungroup`, `ReorderDropped`) now preserves the active selection mask and recaptures its pixel snapshot on the newly active layer; clicking outside the canvas/workspace no longer auto-deselects.
- **Arrow-Key Selection Mask Movement:** pressing arrow keys with an active selection and no active transform now moves only the selection mask without lifting pixels into a transform (transform lift remains explicitly triggered by `Ctrl + Left-Click`).
- **MCP Region = Frame Guidance & Defaults:** expanded MCP `initialize` instructions and tool schemas to clearly document the `tile_width × tile_height` Region = Frame model; `project_new` no longer creates a phantom 4-frame empty `"Animation 1"` by default (`create_default_animation: false`); `import_png` and `img2pixel_convert` default `tile_size` to the image dimensions (with optional `tile_width`/`tile_height`, `cols`/`rows`, and `create_animation`).

### Fixed
- **Disjoint Multi-Selection Flip:** fixed `flip_selected_command` (and MCP `selection_flip` mask sync) so flipping multiple disjoint selected regions leaves unselected pixels between them completely untouched and clears vacated asymmetric cells.
- **Brush Selection Preview Outside Selection Mask:** `BrushSelector` brush cursor preview is no longer clipped to the active selection mask on either the main canvas or the Frame Edit canvas.
- **MCP Animation Controller Sync:** `import_pyxel` and `import_aseprite` now synchronize `AnimationController` after loading imported animations.

## [0.9.5] - 2026-12-04

### Added
- **Embedded MCP (Model Context Protocol) Server:** built-in, zero-extra-dependency MCP server bundled directly inside Pyxross Workshop for live GUI and headless automation:
  - **Streamable HTTP Transport (`127.0.0.1:<port>/mcp`):** runs on a lightweight localhost-only background thread and dispatches directly onto the live `winit` main thread via `EventLoopProxy`, so edits render in real time and integrate cleanly with `UndoStack` (`Ctrl+Z` / `Ctrl+Y`).
  - **CLI Stdio & Headless Mode (`pyxross --mcp`):** automatically proxies into a running GUI instance when available, or runs headlessly against `ProjectStore` when no GUI is open (or with `--headless`).
  - **Editor Options Persistence & Setup:** added an **Embedded MCP Server** enable toggle (persisted in `editor_options.json` across restarts), port selector (default `17842`), live status indicator, and one-click **Copy MCP Config JSON** button in **Edit → Editor Options**.
  - **Comprehensive Tool & Resource Catalog (45+ tools, 3 resources):** project tabs & canvas resize, PNG visual snapshots (`canvas_snapshot`, `anim_render_frame`) and pixel inspection, batch pixel/blit/brush/shape/fill/text/color-replace drawing, layer & group management, selection & RotSprite/CleanEdge/Rotxel/PyxRot transforms, tile palette & live tilemap write-back, animation sequences & playback, palettes & colors, PNG/GIF/Spritesheet/Pyxel/Aseprite import/export, and `img2pixel_convert` (with `preset_path` JSON preset loading).
- **MCP Integration Guide:** added `docs/MCP.md` covering Streamable HTTP and stdio client setup.

## [0.9.4] - 2026-11-26

### Added
- **Pencil & Eraser Canvas-Locked `Pattern` Mode:** added a `Pattern` selector (`Normal`, `Bayer Dither`, `Line`) in the Tool Property panel for both Pencil and Eraser (stored independently per tool), evaluated in absolute canvas coordinates `(x, y)` so symmetry and alignment remain unbroken across separate strokes, `Shift+Line` gestures, and Curve transforms:
  - **Bayer Dither:** 8×8 ordered Bayer matrix dithering with a configurable `Density` (`0..=100%`) slider (`50%` yields an exact 1×1 checkerboard).
  - **Line:** parallel stripes with configurable `Thickness` (`1..=32` px), `Angle` (`0..=180°`), and `Spacing` (`1..=64` px) sliders.
- **Scrollable Tool Property Panel:** wrapped Tool Property contents in a vertical scroll area so expanded pattern sliders remain accessible at any panel height.

### Fixed
- **Large Brush Line Performance:** eliminated lag when drawing lines with thick/large brushes (`32–64` px) in Pencil and Eraser by replacing per-stamp heap allocations and `BTreeSet` preview tracking with stack-allocated `BrushRowSpans`, delta leading-edge stepping along Bresenham lines, a word-level `FootprintMask` bitmask, merged horizontal-span `egui::Mesh` rendering (with cached nearest-neighbor texture fallback for dense pattern previews), and collinear-merged Eraser outlines.

## [0.9.3] - 2026-11-25

### Added
- **Brush Selector (`B`):** new selection child tool with configurable `Size` (`1..=64`, `Shift+Scroll`, `[`/`]`) and `Shape` (`Square` / `Circle`, `Ctrl+Scroll`); painting selects non-transparent (`alpha > 0`) pixels covered by the brush footprint, holding `Shift` adds to the selection, and right-clicking subtracts from the selection.
- **Categorized Toolbox:** reorganized the Toolbox into labeled **Draw** (Pencil, Eraser, Fill, Eyedropper), **Selection** (Rectangle, Wand, Lasso, Brush Selector), and **Misc** (Tile, Animation, Text) sections separated by subtle hairline dividers, exposing all selection tools directly and removing the parent Fieldier button.
- **File Manager Arrow Navigation:** navigate file/folder rows with `Up`/`Down` arrow keys (auto-scrolling the selected row into view), enter folders with `Right`/`Enter`, and go up a directory with `Left`/`Backspace`.
- **Layer Name Double-Click Settings:** double-clicking a layer's name in the Layers panel automatically opens (or focuses) its Layer Settings panel.
- **Onion Skin Behind & Layer Mode Controls:** added two new NerdFont toggle buttons flanking the Frame Editor's onion skin controls — **Onion Behind** (left) renders onion ghosts behind the current frame image, and **Layer Mode** (right) limits onion skinning to the active layer only.

### Fixed
- **Transform Commit Undo Pixel Loss:** masked transform cuts now record their undo delta from the live layer buffer via `DeltaRecorder`, preventing unselected pixels inside the transform bounding box from being erased on Undo.
- **Rectangle Double-Click & Shift-Select Ergonomics:** suppressed Rectangle double-click region selection when the first click commits a transform or dismisses a selection, added `Shift+Double-Click` to add regions to the current selection, and allowed `Shift`-selecting with any Fieldier tool when no selection exists to start a normal initial selection.
- **GIF Animation Export:** set `DisposalMethod::Background` on every exported GIF frame, added lossless exact local palettes for pixel-art frames (`<= 255` opaque colors with transparency), and applied each sequence's effective frame delays (`effective_delay_ms`) in Export Animation so frames no longer stack, ghost, or lose timing.
- **Tile Tool Layer Isolation:** right-click picking an empty cell now samples only the active layer's buffer instead of compositing all layers together into a single-layer stamp.
- **Tile Tool Placement Preview:** replaced per-pixel feathered rectangles with a cached nearest-neighbor preview texture quad so large tile previews render crisply without shattered grid seams.

## [0.9.2] - 2026-11-25

### Added
- **27 Layer Blend Modes:** expanded layer compositing with full W3C Compositing & Blending Level 1 math covering all 19 Aseprite blend modes (`0..=18`), Pyxel Edit blend modes, and standard digital art modes (`Darken`, `Multiply`, `Color Burn`, `Linear Burn`, `Darker Color`, `Lighten`, `Screen`, `Color Dodge`, `Add`, `Lighter Color`, `Overlay`, `Soft Light`, `Hard Light`, `Vivid Light`, `Linear Light`, `Pin Light`, `Hard Mix`, `Difference`, `Exclusion`, `Subtract`, `Divide`, `Invert`, `Hue`, `Saturation`, `Color`, `Luminosity`), including `.ase`/`.aseprite` and `.pyxel` import/export mappings.
- **Resize Canvas Undo/Redo:** canvas count and region resize operations now push a full reversible `ResizeCanvasCommand` onto the undo/redo stack, restoring layers, tilemaps, tile palette, tile size, and animation regions losslessly.
- **Image-to-Pixel Previous Settings & Aspect-Locked Presets:** automatically persists the last used Image-to-Pixel settings (`img2pixel_last_preset.json`) with a `Reload Previous` button in the `Size` tab; when `Lock` (aspect ratio) is enabled, both `Reload Previous` and saved presets preserve `target_width` and recalculate `target_height` to match the current image's aspect ratio.
- **Import Flow `Back` vs `Cancel`:** post-file-selection dialogs (`Import Image`, `Import GIF`, `Import Aseprite`, `Import Pyxel`, `Image-to-Pixel`, `Import Banner`) now provide a separate `Back` button to return to file selection and `Cancel` to close the dialog.
- **Workspace Custom Crosshair Cursor:** hides the OS pointer over the canvas workspace (when not over panels, popups, or transform gizmos) and draws a thin, subtle theme-tinted crosshair.
- **Tile Tool `Tab` Index Toggle:** pressing `Tab` while using the Tile tool toggles visibility of canvas tile ID overlays on and off.
- **Fill & Wand `Contiguous (Alt)` XOR Control:** both Fill and Fieldier Wand now provide a clickable `Contiguous (Alt)` checkbox whose active state is temporarily inverted while `Alt` is held and restored on release.

### Fixed
- **Tile Tool Left-Click Drag:** interpolated dragged cells along a Bresenham grid line so fast drags no longer leave gaps, preserved mid-hold `R`/`Q`/`X`/`Z` orientation changes, and eliminated 1-frame preview lag.
- **Large Selection Performance:** added an `O(W+H)` perimeter fast path for rectangular selections, switched marching-ants backing to `Shape::closed_line` with viewport-clipped screen-space dashes, removed per-frame overlay cloning, and replaced per-drag `capture_mask` copies with in-place segment translation.
- **Selection Preservation on UI Interaction:** clicking panels, dock chrome/splitters, floating borders, top-bar dropdowns, or popups outside the workspace no longer triggers selection deselect.
- **Image-to-Pixel Single-Piece Import:** importing as a new document now rebuilds the default animation set for the full image size instead of retaining stale `16×16` 4-frame regions.
- **Selected Animation Border & Parallel Selection View:** replaced yellow marching ants with a clean static grey outer area border plus red first-frame and green last-frame borders, and kept animation borders visible in parallel while a selection is active.
- **Resize Canvas Region–Pixel Binding:** `ResizeCounts` now shifts pixels, tilemap cells, and animation frame rects together by whole-region pivot multiples, and `ResizeRegions` resizes `TilePalette` entries in lockstep using ceiling region counts.

## [0.9.1] - 2026-11-22

### Added
- **File Manager:** sortable `Name`, `Size`, and `Modified` columns (ascending/descending), live autocomplete search in `File name` (including extension matching like `.png` with `Tab` completion), and a `File type` filter dropdown.
- **Image-to-Pixel:** smooth pointer-centered preview zoom & pan with `Fit` reset, plus `Save Preset` and `Load Preset` (`.json`) controls in the `Size` tab.
- **Import Banner Panel:** new two-column banner importer launched from `Select Banner` with `Banner Name` input, `Cut (8:1)` / `Full Image` modes, zoomable/pannable preview, draggable 8:1 crop frame with shaded exterior, and direct PNG export into `banners/`.
- **Top-Bar Banner Shortcut:** invisible clickable hotspot on the top-bar banner region with a subtle `"Click to change banner"` hover hint in the top-right corner.
- **Style Panel:** ergonomic `Save` (enabled when customized) and `Load` theme dialog workflow and a `Spacing` slider.
- **Key Bindings Panel:** redesigned with live search, category filter tabs (`Tools`, `Edit`, `Transform`, `File`, `Import / Export`, `View`), click-to-record monospace keycap badges, inline conflict indicators, manual key/modifier popover, and a pinned `Reset` / `Apply` footer.

### Fixed
- **Windows Input & Render Latency:** configured swapchain `desired_maximum_frame_latency = 1`, added `window.pre_present_notify()`, and flushed canvas texture uploads in the same frame after input handling to eliminate multi-frame cursor lag.
- **Overlapping Panel Z-Order:** clicking the front floating panel (or foreground popups) no longer raises occluded background panels or triggers background header drags.
- **Fast Canvas Edge Strokes:** rapid inward and outward brush swipes now interpolate cleanly across canvas borders without missing edge pixels while staying paused during off-canvas motion.
- **Panel Layout & Scrollbars:** fixed narrow-panel slider/button overlap in `Style`, pinned top action buttons in resizable `Select Banner`, eliminated resize scrollbar flicker and text overflow in `File Manager`, and kept `Key Bindings` footer buttons clear of scrollbars.
- **Pencil Default Shortcut:** guarded test keymap persistence so unit tests cannot overwrite user `keybindings.json` (keeping Pencil on `D`).

## [0.9.0] - 2026-11-20

### Added
- Dockable and floating panel workspace (`egui_dock`) with top bar, menus, and customizable pixel-art banners.
- Single-file `.pyxross` ZIP archive format (alongside directory projects) with autosave and crash recovery.
- **Aseprite** (`.ase` / `.aseprite`) and **Pyxel Edit** (`.pyxel`) import and export.
- Animation dock suite: multiple animations per project, live Playback panel, Frame Editor with onion skinning, and sprite sheet / GIF export.
- **Image-to-Pixel** converter (sampling, K-means palette extraction, dithering), inspired by `SLK_img2pixel`.
- Built-in cross-platform **File Manager** with OS standard folders, Windows drive enumeration, and Linux GTK2/3 + KDE Dolphin bookmarks.
- Pixel-perfect rotation and transform algorithms (**RotSprite**, **CleanEdge**, **Rotxel**) plus exact 90°/180°/270° and flip operations.
- Cross-platform Linux (`GLIBC 2.35` portable AppImage & `.tar.gz`) and Windows (`x86_64-msvc` portable `.zip`) automated release packaging.

### Improved
- GPU & swapchain resilience: `Outdated`/`Lost` surface reconfiguration, Windows minimize (`0x0`) guard, software adapter fallback (WARP / llvmpipe), native window icon, and Linux Wayland `app_id` / X11 `WM_CLASS`.
- Safe two-phase backup file replacement on Windows when saving `.pyxross` projects.
- Embedded **JetBrains Mono Nerd Font** with full SIL OFL 1.1 attribution.
