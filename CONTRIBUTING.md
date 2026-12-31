# Contributing to RustyWhisper

The Rust port changes frequently. Check existing issues and pull requests before starting a large change. For a bug, include the commit, OS, steps to reproduce, expected result and actual result. Use made-up examples and redact logs and screenshots. Keep recordings, history databases, profile backups and credentials out of issues and commits. [Report vulnerabilities privately](SECURITY.md).

## Development

Follow the [quick start](README.md#quick-start). The Python checkout is only needed for comparisons and Python-dependent tools. For those, set `OW_QT_SOURCE` and `OW_QT_PYTHON` to your own paths as described in the [parity guide](docs/PARITY.md).

Keep feature logic in the relevant Rust crate. Build the desktop interface in `crates/ow-rune` and connect it to shared services in `crates/ow-app`. For legacy Tauri changes, keep frontend commands and events typed in `ui/src/lib/ipc.ts`. See [AGENTS.md](AGENTS.md) for crate boundaries.

## Pull requests

- Describe the user-visible change and list the platforms and checks you ran. For a parity fix, describe the Python behavior and identify the reference revision.
- Add a regression test where possible. Start with the affected crate, for example `cargo test -p ow-core`, then run the [verification commands](README.md#verification).
- Use fakes for tests that touch live devices, global shortcuts, the clipboard or screen capture. Mark tests that require a real desktop with `#[ignore = "interactive"]` and run them only with explicit consent.
