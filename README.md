<div align="center">
  <img src="assets/pyxross.png" alt="Pyxross Workshop Logo" width="96" height="96" style="image-rendering: pixelated;">

  <h1>Pyxross Workshop</h1>

  <p>
    <b>A free, open-source, region-based pixel art editor built for game assets.</b>
  </p>

  <p>
    <a href="https://github.com/KirbajiFidnan/Pyxross/releases"><img src="https://img.shields.io/github/v/release/KirbajiFidnan/Pyxross?include_prereleases&style=flat-square&color=b8333a" alt="Latest Release"></a>
    <a href="https://github.com/KirbajiFidnan/Pyxross/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/KirbajiFidnan/Pyxross/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-2ea44f?style=flat-square" alt="MIT License"></a>
    <img src="https://img.shields.io/badge/Platform-Linux_%7C_Windows-informational?style=flat-square" alt="Linux and Windows">
  </p>

  <p>
    <a href="https://github.com/KirbajiFidnan/Pyxross/releases">Download</a> &middot;
    <a href="docs/guide/README.md">User Manual</a> &middot;
    <a href="#why-pyxross">Why Pyxross</a> &middot;
    <a href="#features">Features</a> &middot;
    <a href="#embedded-mcp-server--algorithmic-engine">MCP Server</a> &middot;
    <a href="#building-from-source">Build from Source</a> &middot;
    <a href="#credits">Credits</a>
  </p>
</div>

<p align="center">
  <img src="docs/media/pyxross-demo.gif" alt="Pyxross Workshop workflow: creating a region grid, drawing animated game sprites, and playing them live" width="920">
</p>

> [!NOTE]
> **Early-Stage Notice:** Pyxross Workshop is under active development (**v0.9.7**). It has not yet been tested across every OS, Linux desktop environment, and GPU driver combination, so bugs or crashes can happen. Keep backups of important work, and please [open a bug report](https://github.com/KirbajiFidnan/Pyxross/issues/new?template=bug_report.yml) if you hit an issue.

---

## Why Pyxross

**Pyxross Workshop** is a free, MIT-licensed desktop pixel art editor written in native Rust (`winit` + `wgpu` + `egui`).

Instead of scattering tilesets, sprite sheets, and animation frames across separate files, Pyxross keeps everything on one unified canvas organized by **regions**:

- **One Canvas, Linked Assets:** Lay out tilesets, character sheets, and animation strips together on a single grid.
- **Regions as First-Class Units:** Define rectangular cells that double as linked tiles and animation frames — edit once, preview live, and export cleanly for your engine.
- **Lightweight and Local:** No accounts, no subscriptions, no telemetry, and portable single-folder packages for Linux and Windows.

---

## Features

### Region Grid, Tilemaps, and Animation
- **Region Grid & Linked Tiles:** Create custom tile grids (`16×16`, `32×32`, or arbitrary cell sizes), place flipped/rotated tile instances, toggle canvas tile ID overlays with `Tab`, and edit root tiles in place with instant propagation.
- **Multi-Animation Workspace:** Manage multiple named animation sequences per canvas with per-frame delays, delay multipliers, live **Playback** preview, and a dedicated **Frame Editor**.
- **Onion Skin Controls:** Frame Editor onion skinning supports **Onion Behind** (render ghosts behind the current frame) and **Active-Layer Mode** (isolate onion ghosts to the current layer).
- **Clean GIF Export:** Exports animated GIFs using per-frame background disposal, lossless exact local palettes (for frames with up to 255 opaque colors), and sequence-effective delays.

### Drawing, Patterns, and Selection
- **Categorized Toolbox:** Organized into **Draw** (Pencil, Eraser, Fill, Eyedropper), **Selection** (Rectangle, Magic Wand, Lasso, Brush Selector), and **Misc** (Tile, Animation, Text).
- **Canvas-Locked Brush Patterns:** Both Pencil and Eraser support independent `Normal`, **8×8 Bayer Dither** (configurable density), and **Line** (thickness, angle, spacing) patterns locked to canvas coordinates so separate strokes align seamlessly.
- **Brush Selector (`Z`):** Paint selection masks directly over opaque pixels with square or round brushes (`Shift` adds, right-click subtracts).
- **Contiguous XOR Toggle:** Fill and Magic Wand provide a `Contiguous (Alt)` checkbox whose state temporarily inverts while holding `Alt`.
- **Selection Undo/Redo & Live Size Readout:** Selection changes are tracked as real steps in the Undo/Redo stack, so undoing a brush stroke never drops your active selection. Dragging a live selection displays a theme-matched `W × H` size badge beside the cursor.
- **Persistent Cross-Layer Selection:** Switching layers or clicking outside the canvas preserves the active selection mask; arrow keys nudge the mask directly without lifting pixels, while `Ctrl + Left-Click` explicitly enters transform mode.

### Layers, Blend Modes, and Transforms
- **Hierarchical Layers & 27 Blend Modes:** Organize artwork with nested layer groups, opacity, visibility, locking, and 27 W3C / Aseprite / Pyxel Edit blend modes (`Darken`, `Multiply`, `Color Burn`, `Linear Burn`, `Screen`, `Color Dodge`, `Add`, `Overlay`, `Soft Light`, `Hard Light`, `Vivid Light`, `Linear Light`, `Pin Light`, `Hard Mix`, `Difference`, `Exclusion`, `Subtract`, `Divide`, `Invert`, `Hue`, `Saturation`, `Color`, `Luminosity`, and more).
- **Pixel-Art Rotation:** Free-angle rotation and scaling with **RotSprite**, **CleanEdge**, **Rotxel**, and **PyxRot**, plus exact 90°/180°/270° transforms and disjoint-safe multi-selection flips.
- **Lossless Resize Canvas Undo/Redo:** Resizing canvas counts or region sizes pushes a reversible command that restores pixels, tilemaps, tile palettes, and animation frames together.

### Image-to-Pixel Pipeline
- Convert reference images or photographs directly into crisp pixel art with sampling, K-means palette extraction, ordered dithering, pointer-centered zoom/pan preview, reusable `.json` presets, and aspect-locked `Reload Previous`.

<p align="center">
  <img src="docs/media/pyxross-img2pixel-demo.gif" alt="Pyxross Workshop Image-to-Pixel workflow converting a photo into 32-color Bayer-dithered pixel art" width="880">
</p>

### Safety, Workspace, and File Formats
- **5-Minute Portable Autosaves:** Every 5 minutes, unsaved open tabs are automatically backed up as single-file `.pyxross` archives inside an `autosaves/` folder right next to the executable (or AppImage), keeping up to 10 recent backups per project without clearing the dirty flag or altering your project path.
- **Recent Projects Menu:** Quickly reopen recently saved or opened files from `File -> Recent Projects`, persisted across restarts with a one-click clear action.
- **Formats & Interoperability:** Native `.pyxross` single-file archive and directory projects, **Aseprite** (`.ase` / `.aseprite`) import/export, **Pyxel Edit** (`.pyxel`) import/export, PNG sprite sheets with metadata, animated GIFs, and selected-region export.
- **Customizable UI:** Dockable/floating panels, theme editing with Save/Load and spacing controls, custom 8:1 top-bar banner importer with interactive crop frame, searchable keybindings with conflict detection, and a built-in keyboard-navigable file manager (sortable columns, live autocomplete, file filters, and Linux GTK/KDE bookmarks).

<p align="center">
  <img src="docs/media/pyxross-workspace.png" alt="Pyxross Workshop workspace with region grid, layers, palette, frame editor, and live playback" width="880">
</p>

---

## Embedded MCP Server & Algorithmic Engine

Pyxross Workshop includes a built-in, zero-dependency **Model Context Protocol (MCP)** server for live GUI and headless automation.

- **Dedicated MCP Server Panel:** Open `Options -> MCP Server...` to start or stop the localhost Streamable HTTP server (`127.0.0.1:17842/mcp`), configure the port, monitor live call counts, and copy the client JSON configuration or endpoint URL in one click.
- **Live & Headless Modes:** Connects directly to the running editor window (every mutation is recorded on the Undo stack and updates the canvas in real time), or runs headlessly via `pyxross --mcp --headless`.
- **Pure-Rust Algorithmic Pixel-Art Engine:** Alongside pixel-level and region-aware tools (`draw_ascii_grid`, `canvas_inspect_ascii`, `canvas_analyze`), v0.9.7 adds a constructive geometry, shading, perception, and linting pipeline:
  - **Multi-Layer Sprite Compiler (`compile_sprite`):** Compiles declarative JSON part recipes into real Pyxross layers in one atomic Undo step.
  - **Constructive Primitives (`draw_construct`):** Pixel-perfect splines, tapered capsules and limb chains, 2D SDF booleans (`union`, `smooth_union`, `subtract`, `intersect`), cylindrical surface wrap, and foreshortened symmetry under `alpha_lock`, `palette_lock`, and clip masks.
  - **2.5D Shading & Smart Outlines (`draw_auto_shade`, `draw_auto_outline`):** Per-span directional surface profiles (`cylinder_v`, `cylinder_h`, `dome`, `flat_bevel`, `drape`), inter-layer ambient occlusion, material shaders (`matte`, `metal`, `cloth`, `rough_cluster`), ordered dithering, selective outlining (`selout`), and articulation seams.
  - **Perception, Diagnostics & Linting (`canvas_perceive`, `canvas_diagnostic_snapshot`, `canvas_lint`, `canvas_autofix`):** Connected-component adjacency graphs, Zhang-Suen skeleton/constriction extraction, layer-fit overhang/gap audits, ruler-annotated zoom PNG snapshots with defect overlays, and automated cleanup for pinholes, exterior orphans, L-corner doubles, and palette leaks.
  - **OKLab Ramps & Surgical Edits (`palette_synthesize_ramp`, `edit_component_or_warp`):** Hue-shifted OKLab palette ramp synthesis, isolated component move/recolor/RotSprite-rotation, and palette-pure piecewise anchor warping.

See **[docs/MCP.md](docs/MCP.md)** for setup instructions and the full tool catalog.

---

## Download & Install

Prebuilt binaries are published on the **[GitHub Releases](https://github.com/KirbajiFidnan/Pyxross/releases)** page.

### Linux (`x86_64`)
Built on **Ubuntu 22.04 LTS (`GLIBC 2.35`)** for compatibility across Ubuntu 22.04+, Debian 12+, Linux Mint 21+, Pop!_OS, Fedora, openSUSE, SteamOS, and Arch Linux (native **Wayland** and **X11**).

- **AppImage (single file):**
  ```sh
  chmod +x pyxross-0.9.7-linux-x86_64.AppImage
  ./pyxross-0.9.7-linux-x86_64.AppImage
  ```
- **Portable Archive (`.tar.gz`):**
  ```sh
  tar -xzf pyxross-0.9.7-linux-x86_64.tar.gz
  cd pyxross-0.9.7-linux-x86_64
  ./pyxross
  ```
- **Verify Checksums (optional):**
  ```sh
  sha256sum -c SHA256SUMS
  ```

> **GNOME Wayland Note:** GNOME Mutter does not implement `wlr-data-control`. In-app copy/paste works normally; clipboard exchange with external applications on GNOME Wayland may fall back to the internal clipboard.

### Windows (`x86_64`, Windows 10 / 11)
1. Download `pyxross-0.9.7-windows-x86_64-portable.zip` from **[Releases](https://github.com/KirbajiFidnan/Pyxross/releases)**.
2. Extract it to any folder (keep `themes/` and `banners/` beside `pyxross.exe`).
3. Run `pyxross.exe` — no installer required.

---

## Documentation

Step-by-step guides live in **[docs/guide/](docs/guide/README.md)**:

1. [Getting Started & Core Concepts (Regions & Canvas)](docs/guide/01-getting-started.md)
2. [Toolbox, Tool Properties & All Tools](docs/guide/02-tools.md)
3. [Layers & Layer Groups](docs/guide/03-layers.md)
4. [Animation System (Multi-Animation, Frame Editor & Playback)](docs/guide/04-animations.md)
5. [Tile Palette & Linked Tiles](docs/guide/05-tiles.md)
6. [Colors, Palettes & Color Picker](docs/guide/06-color-and-palette.md)
7. [Files, Import & Export (.pyxross, Aseprite, Pyxel Edit, GIF, Image 2 Pixel)](docs/guide/07-files-import-export.md)
8. [Style & Interface Customization (Themes, Banners, Keybindings)](docs/guide/08-style-and-customization.md)
9. [Transforms (RotSprite/CleanEdge/Rotxel), Shortcuts & Troubleshooting](docs/guide/09-transforms-and-shortcuts.md)

Additional reference: [Embedded MCP Server Guide](docs/MCP.md) · [Changelog](CHANGELOG.md).

---

## Building from Source

Requires **Rust 1.95+** (`rust-version = "1.95"`).

```sh
git clone https://github.com/KirbajiFidnan/Pyxross.git
cd Pyxross
cargo build --release
./target/release/pyxross
```

<details>
<summary>Linux build dependencies (Debian / Ubuntu) & packaging scripts</summary>

```sh
sudo apt-get install -y build-essential pkg-config \
  libwayland-dev libx11-dev libxcb1-dev libxcb-render0-dev \
  libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev
```

- **Portable Linux (`GLIBC 2.35`, Docker):** `./scripts/package-linux-portable.sh`
- **Native Linux:** `SOURCE_DATE_EPOCH=$(date +%s) ./scripts/package-linux.sh`
- **Native Windows (PowerShell):** `$env:SOURCE_DATE_EPOCH = '1735689600'; .\scripts\package-windows.ps1`

</details>

---

## Contributing & Feedback

- Bug reports and crashes: [Open an Issue](https://github.com/KirbajiFidnan/Pyxross/issues/new?template=bug_report.yml) (include OS, distro/DE, Wayland/X11, GPU, and app version).
- Feature requests: [Submit a Proposal](https://github.com/KirbajiFidnan/Pyxross/issues/new?template=feature_request.yml).
- Contribution guidelines: [CONTRIBUTING.md](CONTRIBUTING.md).

---

## Credits

| Project / Author | License | Role in Pyxross |
|---|---|---|
| **[SLK_img2pixel](https://github.com/Captain4LK/SLK_img2pixel)** — Lukas Holzbeierlein (Captain4LK) | CC0-1.0 | Algorithmic foundation for the Image-to-Pixel pipeline (sampling, K-means palette extraction, dithering) |
| **Pyxel Edit** & **Aseprite** | — | Workflow references for region-based tilesets, sprite sheets, layers, and pixel-art rotation |
| **[egui](https://github.com/emilk/egui) & [egui_dock](https://github.com/Adanos020/egui_dock)** — Emil Ernerfeldt & contributors | MIT / Apache-2.0 | Immediate-mode GUI and dockable panel system |
| **[wgpu](https://github.com/gfx-rs/wgpu) & [winit](https://github.com/rust-windowing/winit)** — gfx-rs & rust-windowing | MIT / Apache-2.0 | Cross-platform GPU rendering and native Wayland/X11/Windows windowing |
| **[image](https://github.com/image-rs/image), [png](https://github.com/image-rs/image-png), [gif](https://github.com/image-rs/image-gif), [arboard](https://github.com/1Password/arboard), [serde](https://github.com/serde-rs/serde), [flate2](https://github.com/rust-lang/flate2), [ab_glyph](https://github.com/alexheretic/ab-glyph), [dirs](https://github.com/dirs-dev/dirs-rs)** | MIT / Apache-2.0 | Image codecs, clipboard, font rasterization, serialization, and compression |
| **[JetBrains Mono Nerd Font](https://www.nerdfonts.com/)** — JetBrains s.r.o. & Nerd Fonts | [SIL OFL 1.1](assets/fonts/OFL.txt) | Embedded UI and tool icon glyphs |

---

## License

Created by **Kuzg-Pixel (Hacı Can Güngör)** and released under the **[MIT License](LICENSE)**.
The embedded JetBrains Mono Nerd Font is licensed under the **[SIL Open Font License 1.1](assets/fonts/OFL.txt)**.
