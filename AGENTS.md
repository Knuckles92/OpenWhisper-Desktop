# RustyWhisper (Rust + Rune)

Agent instructions for developing RustyWhisper, a cross-platform Rust desktop app with a native Rune UI. Tauri and React remain available for legacy comparisons.

## Repository

Always use Knuckles92/RustyWhisper for RustyWhisper development. Verify the repository and push destination before committing or pushing.

## Name

The app was called OpenWhisper before 0.1.0-alpha.2. Text people read says RustyWhisper (`AppIdentity::DISPLAY_NAME`). Identifiers keep `openwhisper`: program and package names, the data folder, settings and database files, stored credentials, `OPENWHISPER_*` variables, `openwhisper://` invites, the installer AppId, mutexes and the update manifest. Existing profiles, installations and paired computers depend on them. "OpenWhisper" in text means the separate Python app.

## Reference Sources

- **Behavioral reference (Python + PyQt6):** the current working tree at `D:\coding\whisper_local`. See [the parity guide](docs/PARITY.md) for comparing revisions and recording evidence.
- **Typed C++23 port & architecture reference:** `D:\coding\fiorivoce_cpp`
- **Copied specs & harnesses in this repo:**
  - `docs/port/ARCHITECTURE.md` — C++ architecture reference and shared invariants. Rust crate boundaries are listed below.
  - `docs/port/differences.md` — deliberate differences from upstream Python OpenWhisper
  - [Area index](docs/port/README.md) — the original 34 behavior inventories and historical C++ evidence. Check the current Python source for additions and changes.
  - [Parity tests](tools/parity/README.md) — Rust regression tests, Python peers, golden vectors and UI comparisons
  - `tools/perf/` — OpenWhisper performance baselines and budgets
  - `tools/gen/` — schema/catalog/table generators (adapt to emit Rust/TS as needed)

Read the relevant area spec in `docs/port/` before porting a feature, and preserve intentional contracts documented in `docs/port/differences.md`.

## Commands

### Fast inner loop (prefer targeted crate commands!)
- Check one crate: `cargo check -p ow-core`
- Test one crate: `cargo test -p ow-core`
- Clippy on one crate: `cargo clippy -p ow-core --all-targets -- -D warnings`
- Format Rust: `cargo fmt --all`

### Workspace & UI
- Check entire Rust workspace: `cargo check --workspace`
- Test entire Rust workspace: `cargo test --workspace`
- Legacy frontend typecheck: `npm run ui:typecheck`
- Legacy frontend build: `npm run ui:build`
- Run the default Rune desktop with `cargo run --locked` or `npm run dev`
- Verify the bundled UI without a display with `cargo run --locked -- --verify-bundled-ui`
- Run legacy Tauri with `npm run tauri:dev`
- Update the UI's command types after changing a command: `npm run bindings`
- Run headless CLI: `cargo run -p ow-cli`
- Run the CI checks on your own Windows, macOS and Linux machines before pushing: `python tools/remote_check/remote_check.py` ([setup](tools/remote_check/README.md))

## Crate Architecture & Boundaries

Keep crates small and strictly layered so `cargo check -p <crate>` stays fast:

| Crate | Responsibility | Allowed Internal Dependencies |
| :--- | :--- | :--- |
| `ow-core` | Domain types, settings schema, errors, state machines, events | None (zero OS, UI, DB, or network deps) |
| `ow-db` | SQLite + FTS5 persistence (history, meetings, stats, dictionary) | `ow-core` |
| `ow-audio` | Mic capture, system audio loopback, VAD, resampling/DSP, WAV I/O | `ow-core` |
| `ow-engine` | Speech inference runtimes (`NeMo-Speech.cpp`, `transcribe.cpp`, ONNX) | `ow-core` |
| `ow-ai` | Text cleanup, LLM/CLI runners, personalization rules, Command Mode | `ow-core` |
| `ow-meeting` | Meeting orchestration, diarization, notes, insights, export | `ow-core`, `ow-db`, `ow-engine`, `ow-ai` |
| `ow-walkthrough` | Walkthrough sessions, screenshot markup state, PDF/DOCX/MD export | `ow-core` |
| `ow-automation` | Local HTTP/SSE Agent API, MCP server, actions, webhooks | `ow-core`, `ow-db` |
| `ow-remote` | Remote Engine pairing, TLS transport, audio streaming, record sync | `ow-core`, `ow-engine` |
| `ow-platform` | OS hooks (hotkeys, mouse buttons, auto-paste, focus, clipboard, keyring, capture) | `ow-core` |
| `ow-app` | UI-framework-agnostic desktop composition root (`AppController`, bootstrap, hotkeys runtime, background servers) | All `ow-*` domain/platform crates |
| `ow-rune` | Primary native desktop UI (`openwhisper`) built with Rune directly over `ow-app` | `ow-app` and `ow-*` crates |
| `ow-cli` | Headless CLI (`openwhisper-cli`) | Core/service crates (no Tauri/UI) |
| `src-tauri` | Legacy Tauri v2 desktop shell wiring crates to `ui/` over typed IPC | All crates |
| `ui/` | Legacy React + TypeScript + Vite desktop UI | Talks to Rust exclusively via `ui/src/lib/ipc.ts` |

## Rust Style & Agent Rules

1. **Write boring, obvious Rust.** Prefer owned types (`String`, `Vec`, `Arc`), simple structs, and `tokio` channels over clever lifetimes, self-referential types, or heavy proc-macro magic.
2. **Never put business logic in `src-tauri`.** Keep `src-tauri/src/` as thin IPC handlers, window/tray wiring, and state bridges; put testable logic in `crates/*`.
3. **Keep `unsafe` strictly isolated.** Only use `unsafe` in `ow-engine` (C ABI FFI) and `ow-platform` / `ow-audio` (OS APIs), wrapped in small safe abstractions with safety comments.
4. **Never link speech runtimes statically.** Load `NeMo-Speech.cpp` / `transcribe.cpp` / `onnxruntime` dynamically by path at runtime so users can switch CPU/CUDA/Vulkan builds without reinstalling. Note: never `FreeLibrary` `NeMo-Speech.cpp` 0.1.0 before process exit, and keep recognizer calls serialized on a dedicated speech worker thread.
5. **Never run interactive desktop tests unasked.** Tests that install global hooks, inject keystrokes, overwrite clipboard, capture live screens, or open real audio devices must be marked `#[ignore = "interactive"]` and covered with fakes in normal unit tests.
6. **Keep Rust ↔ TypeScript contracts typed.** Add a command to `src-tauri/src/commands.rs`, then run `npm run bindings` to update `ui/src/lib/bindings.ts`. The UI type check compares every call in `ui/src/lib/ipc.ts` with it. Event payloads are not generated: keep `AppEventMap` in `ipc.ts` in step by hand.
7. **Always verify before reporting done:** run `cargo test -p <crate>` (or `--workspace`), `cargo clippy --workspace -- -D warnings`, and `npm run ui:build` when touching `ui/`.
