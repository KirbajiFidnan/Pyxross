# Pyxross Workshop v0.9.8 Release Notes

## Downloads

Prebuilt portable binaries for **v0.9.8**:

- **Linux AppImage (x86_64, GLIBC 2.35+):** `pyxross-0.9.8-linux-x86_64.AppImage`
- **Linux Portable Archive (x86_64, GLIBC 2.35+):** `pyxross-0.9.8-linux-x86_64.tar.gz`
- **Windows Portable ZIP (x86_64, Windows 10/11):** `pyxross-0.9.8-windows-x86_64-portable.zip`

## What's New in 0.9.8

- **Spaced & Ruled ASCII Grid & Sheet-Wide Palette Symbols:**
  - `canvas_inspect_ascii` now supports `spaced`, `rulers`, `mode: "mask"`, and sheet-wide `use_project_symbols` managed via `palette_symbols_get` / `palette_symbols_set`.
  - `draw_ascii_grid` accepts spaced/ruled text grids, `patch_rows` row-range edits, `use_project_symbols`, and `strict_size` validation.
- **Vision, Onion-Skin Overlay & Single-Call Region Transforms:**
  - Added `canvas_silhouette_profile`, `canvas_overlay`, `canvas_compare`, `region_copy` (flip/shift/rotate/constraints), and `region_mirror`.
- **Constrained Drawing & Dry-Run Guardrails:**
  - All `draw_*` tools now support `clip_layer_name`, `max_expand_px`, `forbid_layer_name`, `alpha_lock`, `palette_lock`, `reject_on_clip`, and `dry_run` preview.
- **Verification Gates, Named Checkpoints, Landmarks & Voxel Proxy:**
  - Added `region_ready_check`, `anim_consistency_report` (including mirror-pair verification), `landmark_set/get/delete`, `style_guide_set/get`, `checkpoint_save/list/restore`, and 8-direction orthographic `render_voxel_guide`.
  - Optional assist metadata (`palette_symbols`, `landmarks`, `style_guide`, `progress`) persists in `.pyxross` files with full backward compatibility.
- **MCP `prompts` & Live Workflow `resources`:**
  - Added `prompts/list` and `prompts/get` (`dress_all_directions`, `sprite_direction_loop`) plus live `palette_symbols`, `style_guide`, and `progress` resources.

## Performance & Fixes

- Made all MCP layer operations (`layer_create`, `layer_delete`, `layer_rename`, `layer_set_props` including `locked`, `layer_reorder`, `layer_duplicate`) fully undoable and redoable via `UndoStack`.
- Aligned `region_ready_check` overhang checks with Chebyshev `ClipMask` dilation and ensured structural `checkpoint_restore` safely clears stale undo history.
- Hardened memory usage and OOM safety across the editor: tight changed-region stroke/delta undo snapshots with a 512 MiB / 256-step `UndoStack` budget, bounded MCP draw/snapshot/lint/checkpoint/transport limits, decompression-bomb and overlapping-entry guards for PNG/GIF/Aseprite/Pyxel/ZIP loaders, and zero per-frame import buffer cloning with full buffer/texture release on panel close.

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
