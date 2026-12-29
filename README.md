# OpenWhisper (`openwhisper-rs`)

OpenWhisper is a desktop app for dictation, transcription, screenshot walkthroughs and meeting notes. This version uses Rust, Tauri v2 and React with TypeScript.

This Rust port is under active development. It tracks the [Python version of OpenWhisper](https://github.com/Knuckles92/OpenWhisper). See [feature parity](docs/PARITY.md) for known gaps, deliberate differences and how to compare the two apps.

## Quick Start

On Windows the Rust app uses `%LOCALAPPDATA%\OpenWhisper-Rust` by default. Keep the Python app's profile separate. For a fresh local setup, open **File → Guided setup**, choose local recognition and select **Download and install**. To bring over existing history, [restore a Python backup](docs/RUST_PARITY_AUDIT.md#python-backup-compatibility) into the Rust profile.

### Headless commands

Both the desktop executable and `openwhisper-cli` accept Python's public command-line options. Use the console executable for terminal output on Windows. For example, `openwhisper-cli --workflow-smoke report.json` exercises the synthetic dictation pipeline. `openwhisper-cli --export-log yesterday copy.txt` writes raw log entries to a new file. Review that file for private information before sharing it. Use `--diagnostics report.json` for a sanitized report.

### Prerequisites
- Rust toolchain (`rustc` + `cargo`, Edition 2024)
- Node.js and npm. CI uses Node.js 22.
- OS WebView runtime (WebView2 on Windows, WKWebView on macOS, WebKitGTK on Linux)

### Install & Run
```bash
npm ci
npm --prefix ui ci

# Run the desktop app in dev mode (Vite HMR + Tauri)
npm run dev

# Run the headless CLI
cargo run -p ow-cli
```

## Verification

Run from the repository root after installing dependencies.

```bash
npm run ui:typecheck
npm --prefix ui test
npm run ui:build
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --locked
```

## Guides

- [Compare Rust with the current Python app](docs/PARITY.md)
- [Windows setup, packaging and desktop checks](docs/RUST_PARITY_AUDIT.md)
- [Workflow checks for recordings, paired computers, walkthroughs and history](docs/WORKFLOW_CHECKS.md)
- [Python interoperability and screenshot tests](tools/parity/README.md)
- [Performance measurements](tools/perf/README.md)
- [Using and writing plugins](docs/plugins.md)

## Workspace Layout

- `crates/ow-core` — Domain types, settings schema, errors, and state machines
- `crates/ow-db` — SQLite + FTS5 persistence
- `crates/ow-audio` — Microphone & system-audio loopback capture, VAD, DSP, WAV I/O
- `crates/ow-engine` — Dynamic speech runtime integration (`NeMo-Speech.cpp`, `transcribe.cpp`, ONNX)
- `crates/ow-ai` — AI cleanup, installed-agent runners, personalization, Command Mode
- `crates/ow-meeting` — Meeting Mode capture, diarization, live notes, insights, export
- `crates/ow-walkthrough` — Walkthrough capture, markup state, PDF/DOCX/Markdown export
- `crates/ow-automation` — Local Agent API, MCP server, actions, webhooks
- `crates/ow-remote` — Remote Engine pairing, streaming, and record sync
- `crates/ow-platform` — OS integrations (hotkeys, auto-paste, focus, clipboard, keyring, capture)
- `crates/ow-cli` — Headless CLI binary (`openwhisper-cli`)
- `src-tauri/` — Tauri v2 desktop host & IPC bridge
- `ui/` — React + TypeScript + Vite frontend
- [Port reference](docs/port/README.md) — Behavioral inventories and earlier design decisions
- `tools/` — Parity harnesses, golden vectors, performance budgets, and generators

## Contributing and security

See [Contributing](CONTRIBUTING.md) for development and bug reporting. Please [report vulnerabilities privately](SECURITY.md).

## License

OpenWhisper source is available under the [MIT License](LICENSE). Dependencies, speech runtimes and model weights have their own licenses. The [packaging script](packaging/licenses/generate-notices.ps1) generates notices for Rust and frontend dependencies.
