# OpenWhisper Rune UI (`openwhisper-rune`)

Native GPU-rendered desktop UI for OpenWhisper built with [Rune](https://github.com/anomalyco/rune), wired directly to the shared pure-Rust `ow-app` composition root (`AppController` + all 10 `ow-*` crates) with zero WebView2, Tauri, or Node runtime overhead.

## Architecture

- **`crates/ow-app`** — UI-framework-agnostic desktop application controller, bootstrap, hotkeys runtime, background servers (MCP, History HTTP/SSE, Meeting Dashboard, Remote Engine), speech routing, and diagnostics. Shared by both `openwhisper-rune` and `src-tauri`.
- **`crates/ow-rune`** — Native GPU UI shell:
  - Direct Rust bridge (`src/bridge.rs`) invoking `AppController` off the UI thread on a Tokio runtime and forwarding live `EventEmitter` events straight onto Rune's `AppHandle<AppState>`.
  - Native desktop system tray (`src/tray.rs`) and transparent always-on-top Recording Overlay window (`src/overlay.rs`) with all 11 GPU voice looks (`src/looks.rs`).
  - Full screen suite (`src/pages/`): Quick Record, History & Transcript Viewer, Meeting Mode & Archive Reader, Walkthrough Capture & Storyboard, Categorized Searchable Settings (all 9 groups + Personalization CRUD), Stats Dashboard, Scratchpad, Logs Viewer, Consent & Safe Quit dialogs.

## Running

```powershell
# Run with an isolated data directory (recommended during development so your daily OpenWhisper profile stays untouched)
cargo run -p openwhisper-rune -- --data-dir "$env:TEMP\openwhisper-rune-dev"

# Run in release mode (fast startup & low RAM)
cargo run --release -p openwhisper-rune -- --data-dir "$env:TEMP\openwhisper-rune-dev"

# Run in offline preview / demo mode (sample data, no microphone/database locks)
cargo run -p openwhisper-rune -- --demo

# Render any UI screen headlessly to PNG without opening a window
cargo run -p openwhisper-rune --features snap-tooling -- --snap out.png --scene quick --size 1220x760
# Scenes: quick, recording, aurora, fish, cleaning, history, meeting, walkthrough, settings, stats, light
```

## Verification

```powershell
cargo test -p ow-app
cargo test -p openwhisper-rune
cargo clippy -p ow-app -p openwhisper-rune --all-targets -- -D warnings
```
