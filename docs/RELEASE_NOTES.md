# Pyxross Workshop v0.9.5 Release Notes

## Downloads

Prebuilt portable binaries for **v0.9.5**:

- **Linux AppImage (x86_64, GLIBC 2.35+):** `pyxross-0.9.5-linux-x86_64.AppImage`
- **Linux Portable Archive (x86_64, GLIBC 2.35+):** `pyxross-0.9.5-linux-x86_64.tar.gz`
- **Windows Portable ZIP (x86_64, Windows 10/11):** `pyxross-0.9.5-windows-x86_64-portable.zip`

## What's New in 0.9.5

- **Embedded MCP (Model Context Protocol) Server:** Pyxross Workshop now ships with a built-in, zero-extra-dependency MCP server so external AI clients and automation tools can inspect and edit projects directly inside the live editor or headlessly:
  - **Live GUI Streamable HTTP (`127.0.0.1:17842/mcp`):** Dispatches commands straight onto the active `winit` event loop with instant wakeup; every canvas mutation renders live in real time and records a full undo step on `UndoStack` (`Ctrl+Z`).
  - **CLI Stdio & Headless Mode (`pyxross --mcp` / `--headless`):** Connects stdio-based MCP clients transparently to a running GUI window, or runs completely windowless batch workflows against Pyxross's pure-Rust core.
  - **Editor Options Controls:** Enable or disable the embedded MCP server under **Edit → Editor Options** (persisted automatically in `editor_options.json` across restarts), configure the localhost port, monitor served calls, and copy a ready-to-paste MCP JSON snippet in one click.
  - **Full Tool Coverage (45+ Tools & 3 Resources):** Project tabs & canvas resize, PNG canvas/frame visual snapshots (`canvas_snapshot`, `anim_render_frame`), batch pixel/blit/brush/shape/fill/text/color-replace drawing, layers & groups, selection & pixel-art transforms (**RotSprite / CleanEdge / Rotxel / PyxRot**), tile palette & live tilemap write-back, animation sequences & playback, palettes, PNG/GIF/Spritesheet/Pyxel/Aseprite import/export, and `img2pixel_convert` with `.json` preset support (`preset_path`).
- **MCP Documentation:** Added `docs/MCP.md` with client configuration examples and tool reference.

## Performance & Fixes

- **Zero Async-Runtime Bloat:** Implemented the Streamable HTTP and stdio JSON-RPC 2.0 layers directly on `std::net` and existing crates (`serde_json`, `png`), keeping release binary size, startup latency, and cross-platform portability (Linux + Windows) unchanged.
- **Empty-Workspace Safety:** `img2pixel_convert` handles an empty workspace (zero open project tabs) cleanly without requiring a pre-existing active tab.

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
