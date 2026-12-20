```markdown
# AGENTS.md

## Project Overview

We are building a new Rust audio player inside the `rump/` workspace, porting the functionality of `yaamp` (with reference/inspiration from `ramp/`).

Key requirements:
- **No Winamp skin compatibility**: Do not implement `.wsz` skin parsers or Winamp-era UI clones.
- **Minimalist interface**: Three focused views:
  1. Playback controls window (transport, progress, volume, current track metadata, provider actions).
  2. Playlist window (queue, search/browse, selection).
  3. Visualization window (audio-reactive spectrum/waveform/bars).
- **Decoupled architecture**: Strictly two main layers:
  1. **Core (headless)**: Audio playback, queue, decoding, provider integrations (e.g., Yandex Music / local files), caching, state/event bus, IPC/daemon API. Must compile and run **without any GUI dependencies or display server**.
  2. **Visual layer (UI)**: Consumes the core over an explicit API/IPC/event stream. Can be run standalone against an already-running headless core or spawn it.
- **Linux desktop ergonomics**: Designed to sit comfortably as a compact side panel across virtual workspaces (X11/Wayland).

## Workspace & Reference Paths

- `rump/` — Target Rust workspace (implement all new code here).
- `yaamp/` — Reference source code for features, auth/provider flows, and domain behavior (read-only reference; do not modify).
- `ramp/` — Secondary reference/existing codebase (read-only reference unless explicitly instructed otherwise).

## Architecture Rules

1. **Strict Headless Core Boundary**
   - `crates/core` (or equivalent core crates) MUST NOT depend on `eframe`, `egui`, `iced`, `winit`, `tao`, or any UI/windowing crate.
   - Expose a clean state snapshot + event model and a local control interface (e.g., Unix socket / IPC / RPC + optional CLI/daemon binary `rumpd`).
2. **Visualization Data Pipeline**
   - Feed PCM/FFT samples from the audio pipeline into a lock-free or bounded ring buffer / telemetry tap so the visualization window renders real audio data without blocking playback.
3. **Provider Abstraction**
   - Keep streaming service logic (such as Yandex Music features from `yaamp`) behind a `MusicProvider` trait alongside a local-files provider.
   - Never log or hardcode auth tokens; store secrets securely or outside versioned files.
4. **No Cross-Folder Side Effects**
   - Keep edits scoped to `rump/`. Treat `yaamp/` and `ramp/` as read-only inputs for feature parity checks.

## Suggested Workspace Layout

```text
rump/
  Cargo.toml
  crates/
    rump-core/       # Headless engine, decoder, queue, FFT tap, providers, IPC
    rump-cli/        # Headless daemon/CLI binary (no GUI)
    rump-ui/         # Minimal UI (controls, playlist, visualization windows)

```

## Development Workflow for Qoder

1. **Inspect before coding**: Audit `yaamp/` (and `ramp/` if relevant) for required features, endpoints, and edge cases; list parity items before writing code.
2. **Vertical slices**:
* Slice 1: Headless `rump-core` + `rump-cli` playing local files + IPC status/control.
* Slice 2: Minimal UI with playback controls + playlist connected to core.
* Slice 3: Visualization window driven by real audio samples/FFT from core.
* Slice 4: Port `yaamp` streaming provider features (search, wave/radio, likes, caching) + Linux MPRIS/workspace notes.


3. **Verification**:
* Run `cargo test --workspace`.
* Verify headless build independently: `cargo check -p rump-core -p rump-cli` (and test running without `DISPLAY`/`WAYLAND_DISPLAY`).
* Verify UI build: `cargo check -p rump-ui`.


## Coding Standards

* Prefer explicit error types (`thiserror`/`anyhow` appropriately) over `.unwrap()` in core and IPC paths.
* Keep UI state synchronized via core events/snapshots rather than duplicating playback truth in the GUI.
* Document any deviations from `yaamp` behavior briefly in code comments or PR/task notes.

```

```
