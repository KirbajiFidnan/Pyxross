# Pyxross Workshop v0.9.7 Release Notes

## Downloads

Prebuilt portable binaries for **v0.9.7**:

- **Linux AppImage (x86_64, GLIBC 2.35+):** `pyxross-0.9.7-linux-x86_64.AppImage`
- **Linux Portable Archive (x86_64, GLIBC 2.35+):** `pyxross-0.9.7-linux-x86_64.tar.gz`
- **Windows Portable ZIP (x86_64, Windows 10/11):** `pyxross-0.9.7-windows-x86_64-portable.zip`

## What's New in 0.9.7

- **Pure-Rust Algorithmic Pixel-Art MCP Engine (10 New Tools):**
  - **`compile_sprite`:** Declaratively compiles multi-layer JSON recipes (geometry, symmetry, 2.5D shading, inter-layer AO, sel-out outlines, details, autofix, lint) into real Pyxross layers in one atomic undoable step.
  - **`draw_construct`:** Pixel-perfect Catmull-Rom curves, tapered capsules and limb chains, 2D SDF booleans, cylindrical surface wrap, and foreshortened symmetry under `alpha_lock`, `palette_lock`, and clip masks.
  - **`draw_auto_shade` & `draw_auto_outline`:** Per-span 2.5D surface shading (`cylinder_v`, `cylinder_h`, `dome`, `flat_bevel`, `drape`), inter-layer ambient occlusion, material shaders (`matte`, `metal`, `cloth`, `rough_cluster`), ordered dithering, directional sel-out outlines, and articulation seams.
  - **`canvas_perceive` & `canvas_diagnostic_snapshot`:** Connected-component adjacency graphs, Zhang-Suen skeleton/constriction extraction, layer-fit overhang/gap auditing, and coordinate-ruler diagnostic PNG overlays.
  - **`canvas_lint` & `canvas_autofix`:** Detects and safely fixes pinholes, exterior orphans, L-corner doubles, jaggies, banding, pillow-shading, and palette leaks while preserving intentional interior details.
  - **`palette_synthesize_ramp` & `edit_component_or_warp`:** Hue-shifted OKLab palette ramp synthesis, isolated component move/erase/recolor/RotSprite-rotation, and palette-pure piecewise anchor warping.
- **Dedicated MCP Server Panel (`Options → MCP Server...`):**
  - Standalone resizable floating panel with status indicator dot, Start/Stop toggle, port selector, endpoint URL, client JSON snippet, one-click Copy JSON / Copy URL buttons, and live call counter.
- **5-Minute Portable Autosaves:**
  - Automatically backs up unsaved open tabs as single-file `.pyxross` archives inside an `autosaves/` directory next to the executable or AppImage every 5 minutes (keeping up to 10 recent backups per project without clearing the dirty flag).
- **Recent Projects (`File → Recent Projects ▸`):**
  - Persistent MRU submenu listing up to 8 recently opened or saved projects with hover paths, missing-file cleanup, and Clear Recent Projects.
- **Selection Undo/Redo & Live Size Badge:**
  - Selection transitions are now tracked in Undo/Redo history (`SelectionCommand`) so normal pixel/layer undos no longer drop the active selection.
  - Added a theme-linked `W:… H:…` dimension readout beside the bottom-right of the cursor during live marquee, lasso, and region-cell selection drags.

## Documentation & Hygiene

- Overhauled `README.md` with an emoji-free layout showcasing features through v0.9.7 and updated `docs/MCP.md` with the new panel location and tool catalog.
- Added `/autosaves` and `/.agents` to `.gitignore`.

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
