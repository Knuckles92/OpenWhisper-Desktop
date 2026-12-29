# Parity tests

Start with [the comparison guide](../../docs/PARITY.md). Run these commands from the repository root. Each kind of test answers a different question.

| Check | What it exercises | What still needs a separate check |
| --- | --- | --- |
| Rust unit and integration tests | State, persistence, protocol handling and error paths with controlled inputs | Native windows and real hardware |
| Browser preview | The built React interface, simulated IPC, layout and interaction | The Tauri bridge and operating system |
| Python peer | The installed Python dependencies and code in the selected checkout against Rust | Other machines and networks |
| Native desktop | The window manager, WebView and platform behavior covered by that test | Physical input or devices when the test substitutes fakes |

## Focused regression tests

```powershell
cargo test --locked -p ow-audio --lib meeting::setup
cargo test --locked -p openwhisper-app --test meetings
cargo test --locked -p openwhisper-app --test remote_ai
npm --prefix ui test
```

Check which cases actually ran. A filter can match zero tests. Review individual ignored tests before selecting them. Run tests that capture a live desktop, install hooks, inject input, write the clipboard or open hardware only when requested.

## Local network tests

Build desktop fixtures with `AppController::new_with_fakes`. It confines host TLS, UDP discovery replies, invitation pages and dashboards to loopback. Use loopback discovery targets and temporary ports. A random port alone can still expose a listener on every interface. These tests do not require a Windows Firewall exception or access from another computer. Keep real LAN discovery and two-machine tests separate.

## Python peers

Use the Python checkout's virtual environment with its test dependencies installed. Keep the Rust and Python profiles separate. These examples run against temporary data.

```powershell
$env:OW_QT_SOURCE = 'D:\coding\whisper_local'
$env:OW_QT_PYTHON = Join-Path $env:OW_QT_SOURCE '.venv\Scripts\python.exe'
git -C $env:OW_QT_SOURCE rev-parse HEAD
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact python_and_rust_agree_on_the_saved_pairing_slot
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact rust_manages_an_original_python_model_catalog
```

See [parity_regression.rs](../../src-tauri/tests/parity_regression.rs) for the peer setup and assertions. For new comparisons, isolate configuration, data, credentials and cache paths before importing the Python app. A plain import from a checkout can open the user's profile. Avoid writing bytecode or test artifacts into the reference tree.

## UI comparisons

[studio_smoke.cjs](studio_smoke.cjs) requires the Playwright Node module and its Chromium browser. The Python comparison also needs the peer paths above. Rebuild the UI after changes.

```powershell
npm run ui:build
node tools/parity/studio_smoke.cjs --screenshots
node tools/parity/studio_smoke.cjs --compare-python --screenshots
node tools/parity/studio_smoke.cjs --record-once --screenshots
node tools/parity/studio_smoke.cjs --meeting-finish --screenshots
node tools/parity/reader_pdf.cjs --require-text
cargo test -p ow-meeting --test reader_pdf -- --ignored
node tools/parity/studio_smoke.cjs --walkthrough-ready --screenshots
node tools/parity/studio_smoke.cjs --walkthrough-writing --screenshots
node tools/parity/walkthrough_windows.cjs --screenshots
```

The default run covers the settings pages, including editing profile, transform and action shortcuts and resetting standard shortcuts. It also saves and removes a custom cleanup prompt, cancels removal, checks retention input and simulates saving a manual backup. The `--compare-python` scenario checks the drop target with CUDA details and switches to CPU and then an empty hardware report. The `--record-once` scenario checks temporary formats, repeated previews, automatic saving, app chips, appearance, reduced motion and staged files. The `--meeting-finish` scenario checks mic policy, locked uploads, screenshots, wrap-up, speaker and line edits, private annotations, whole-meeting exports and an intercepted print document.

Run `reader_pdf.cjs` before the Rust importer test. It loads the built reader in Chromium, writes synthetic PDFs to `target/ui-check` and uses `pypdf` from `OW_QT_PYTHON` to verify multilingual text and all 1,200 lines of the long transcript. The importer test reads those PDFs back as meeting knowledge. The native-window simulation covers a click versus a file drag, thumbnail reuse during write-up, and keeping and canceling meeting region selections. The browser tests use synthetic content and leave the system clipboard, printers and devices alone.

Inspect `target/ui-check/quick-record-comparison.png` for the offscreen Qt and React layouts. The comparison measures control geometry in logical pixels. Use the [Windows checks](../../docs/RUST_PARITY_AUDIT.md) for native DPI, focus and the minimized recording overlay. The [workflow guide](../../docs/WORKFLOW_CHECKS.md) lists further scenarios.

## Historical fixtures

[reference.json](reference.json) identifies the Python revision and Qt versions used to produce older fixtures. Keep that provenance when comparing old vectors. A new Python checkout can change behavior before the fixture changes. Check the source and record the reason for any new expectation.

The [area maps and C++ audits](../../docs/port/README.md) describe an earlier port. The `feature_audit.py`, `parity_report.py` and `differences.py` utilities expect that project's evidence format. They cannot certify Rust coverage. The last two write under `docs/port` by default. Use an explicit `--out` in a scratch directory if inspecting historical output, since regenerating differences in place would overwrite Rust decisions.

The [original fixture and isolation instructions](https://github.com/Knuckles92/openwhisper-rs/blob/43fce6ab23f68f2fd9cb4986ac9de8f9e8752523/tools/parity/README.md) document the older environment variables, C++ replay tools and test classification.
