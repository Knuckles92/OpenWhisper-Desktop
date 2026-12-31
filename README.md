# OpenWhisper (`openwhisper-rs`)

OpenWhisper is a desktop app for dictation, transcription, screenshot walkthroughs and meeting notes. The desktop app uses Rust and the native Rune UI.

This Rust port is under active development. It tracks the [Python version of OpenWhisper](https://github.com/Knuckles92/OpenWhisper). See [feature parity](docs/PARITY.md) for known gaps, deliberate differences and how to compare the two apps.

## Quick Start

On Windows the Rust app uses `%LOCALAPPDATA%\OpenWhisper-Rust` by default. Keep the Python app's profile separate. For a fresh local setup, open **Setup Wizard**, choose local recognition and select **Download and install**. To bring over existing history, [restore a Python backup](docs/RUST_PARITY_AUDIT.md#python-backup-compatibility) into the Rust profile.

### Headless commands

Both the desktop executable and `openwhisper-cli` accept Python's public command-line options. Use the console executable for terminal output on Windows. For example, `openwhisper-cli --workflow-smoke report.json` exercises the synthetic dictation pipeline. `openwhisper-cli --export-log yesterday copy.txt` writes raw log entries to a new file. Review that file for private information before sharing it. Use `--diagnostics report.json` for a sanitized report.

### Run from source

Install stable Rust with Cargo and the platform build tools. Windows needs the MSVC C++ build tools and Windows SDK. macOS needs Xcode Command Line Tools. On Linux, install the ALSA development files, pkg-config, Wayland, xkbcommon and a Vulkan driver.

```bash
# Start OpenWhisper with your usual Rust profile
cargo run --locked

# Explore the interface with sample data and no recording devices
cargo run --locked -- --demo

# Build the desktop, console CLI and updater in target/release
cargo build --locked --release -p openwhisper-rune -p ow-cli --bins
```

The default desktop executable is `openwhisper` (`openwhisper.exe` on Windows). `npm run dev` and `npm run build` also select Rune. You can use Cargo directly without Node.js or a WebView. For separate settings and history, pass `--data-dir <folder>` after `--`. Installed models and runtimes are shared across Rust profiles.

## Verification

```bash
cargo fmt --all -- --check
cargo test --locked -p openwhisper-rune
cargo run --locked -- --verify-bundled-ui
cargo run --locked -p ow-cli -- --self-test
```

The [Rune desktop review](docs/audit/rune.md) covers headless rendering, workflow tests and remaining manual checks.

### Legacy Tauri UI

The `archive/tauri-desktop` branch preserves the last Tauri-first revision. The optional `openwhisper-tauri` executable in this workspace shares the current Rust services and profile. Quit one desktop before starting the other on the same profile.

To work on Tauri or check the entire workspace, install Node.js 22 and the platform WebView development dependencies. Run `npm ci` and `npm --prefix ui ci`. Start the legacy desktop with `npm run tauri:dev` or build it with `npm run tauri:build`.

```bash
npm run ui:typecheck
npm --prefix ui test
npm run ui:build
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
- `crates/ow-app` — Shared application controller, startup and background services
- `crates/ow-rune` — Native desktop, windows and system tray (`openwhisper`)
- `crates/ow-cli` — Headless CLI (`openwhisper-cli`) and updater helper
- `src-tauri/` — Legacy Tauri v2 desktop host & IPC bridge
- `ui/` — Legacy React + TypeScript + Vite frontend
- [Port reference](docs/port/README.md) — Behavioral inventories and earlier design decisions
- `tools/` — Parity harnesses, golden vectors, performance budgets, and generators

## Contributing and security

See [Contributing](CONTRIBUTING.md) for development and bug reporting. Please [report vulnerabilities privately](SECURITY.md).

## License

OpenWhisper source is available under the [MIT License](LICENSE). Dependencies, speech runtimes and model weights have their own licenses. The [packaging script](packaging/licenses/generate-notices.ps1) generates notices for the dependencies of the packaged binaries.
