# RustyWhisper Native Rune UI (`crates/ow-rune`)

The native RustyWhisper desktop uses [Rune](https://github.com/anomalyco/rune) and calls the shared `ow-app` controller directly. See [the Python comparison](../../docs/audit/rune.md) for verified workflows and remaining checks.

## Architecture

- **`crates/ow-app`**: UI-agnostic desktop backend (`AppController`, speech router, meetings, walkthrough capture/export, remote engine, MCP/HTTP servers, hotkeys, backups, call watch, logging). Shared by both `openwhisper-rune` and `src-tauri`.
- **`crates/ow-rune` (`openwhisper-rune`)** implements the desktop shell in safe Rust.
  - **Main Studio Window**: Quick Record (36-bar GPU mic meter, live preview, upload queue, AI Cleanup Profiles), Walkthrough (thumbnails, Auto Mode, Capture Delay, Snap Mode, Writer Agent, Send to Agent, MD/PDF/DOCX), Meeting Mode (interactive waveform scrubber, speaker transcript, screenshots strip, inline Notes editor, Insights & Q&A, Setup), Slide-over History (FTS5 search, Calendar filter, Export modal, Transcript Viewer with playback & notes), Stats, and categorized/searchable Settings (10 groups, Profiles Editor, Automation Actions CRUD + Test, interactive Hotkey Capture with conflict checking, Call Detection app rules, Runtime Components manager).
  - **Layout Modes**: Full Studio, **Compact Mode**, and **Remote Engine Host Dashboard**.
  - **Native Secondary Windows (`src/windows/`)**:
    - `overlay.rs`: Transparent always-on-top Recording Overlay with all **11 GPU-rendered looks** (`Bars`, `Ribbon`, `Mirror Wave`, `Aurora`, `Pulse`, `Dots`, `Bait Ball`, `School`, `Deep Glow`, `Fizz`, `Classic`), live preview bubble, and Walkthrough controls.
    - `windows/walkthrough_column.rs`: Edge-docked `324×640` live Walkthrough capture sidebar with scrolling voice-tick ribbon, agent-note hold toggle, live screenshot thumbnails, split Snap Mode selector, reorder/remove, and Cancel → Keep/Discard confirmation.
    - `windows/walkthrough_ready.rs`: Non-activating bottom-right result card with preview thumbnail, Reference copy chip, OS-draggable (`El::drag_out`) PDF/Word/Markdown chips, Send to Agent, and hover-aware auto-dismiss.
    - `windows/snap.rs`: Fullscreen frozen-frame Snap Picker (drag select, 8 resize grips, magnetic edge snapping) + GPU Screenshot Markup Canvas (all 8 tools: Arrow, Box, Ellipse, Pen, Highlight, Text, Step #, Redact with blackout/pixelate/blur, Undo/Redo, RGBA PNG compositing).
    - `windows/ink.rs`: Transparent fullscreen Live Ink Drawing overlay for live Walkthrough annotations.
    - `windows/call_card.rs`: Non-activating floating Call Detection card (`Offer`, `Started`, `Ending`, `CheckIn`).
    - `windows/scratchpad.rs`: Detached always-on-top Scratchpad window.
  - **System Tray (`src/tray.rs`)**: Native tray menu with Record, Quick Snap, Meeting, Walkthrough, Scratchpad, Compact Mode, Host Dashboard, Settings, and safe Quit check.

## Running

From the repository (or worktree) root:

```powershell
# Isolated data directory (safe alongside an existing RustyWhisper install)
cargo run -p openwhisper-rune -- --data-dir "$env:TEMP\openwhisper-rune-dev"

# Offline demo mode with populated sample data (no mic/models required)
cargo run -p openwhisper-rune -- --demo
```

The `--data-dir` option separates settings, history and recordings. Windows profiles share the downloads under `%LOCALAPPDATA%\OpenWhisper-Rust\speech-models` and `%LOCALAPPDATA%\OpenWhisper-Rust\components`. On Windows x64 the current Python and Rust catalogs both use the Qwen3-ASR GGUF for transcribe.cpp. An older Qwen Safetensors directory cannot be used as that model.

## Headless Visual Verification & Video Recording

Requires `--features snap-tooling` (guarded at startup so tooling flags never open a GUI window without the feature):

```powershell
# Single headless GPU snapshot (never opens a window)
cargo run -p openwhisper-rune --features snap-tooling -- --scene quick --snap out.png --size 1440x900

# Available scenes:
# quick, recording, aurora, fish, cleaning, result, history, reader, export, meeting, walkthrough,
# walkthrough-column, walkthrough-ready, snap, snap-markup, ink, call-card,
# compact, host, calendar, log-review, actions, settings, settings-home, settings-developer, stats, light

# 60 fps headless GPU video from a Rune input script
cargo run -p openwhisper-rune --features snap-tooling -- --scene quick --script script.json --video demo.mp4 --duration 15 --fps 60 --size 1440x900
```

## Verification

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p ow-app --lib
cargo test -p openwhisper-rune
cargo test -p openwhisper-rune --features snap-tooling
cargo test -p openwhisper-app --lib
```
