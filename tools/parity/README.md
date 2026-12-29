# Parity tests

Start with [the comparison guide](../../docs/PARITY.md). Run these commands from the repository root. Each kind of test answers a different question.

| Check | What it exercises | What still needs a separate check |
| --- | --- | --- |
| Rust unit and integration tests | State, persistence, protocol handling and error paths with controlled inputs | Native windows and real hardware |
| Browser preview | The built React interface, simulated IPC, layout and interaction | The Tauri bridge and operating system |
| Python peer | The installed Python dependencies and code in the selected checkout against Rust | Other machines and networks |
| Native desktop | The window manager, WebView and platform behavior covered by that test | Physical input or devices when the test substitutes fakes |

## Focused regression tests

Run `python tools/parity/current_source.py` against `OW_QT_SOURCE` to index the
current checkout, including local changes and untracked source files. The JSON
under `target/parity` lists Python definitions, test files, other files, setting
references and Tauri commands. Inspect each candidate in context. A missing
literal may be a compatibility alias and an existing literal may have no effect.
The index is a starting point for functional comparisons. The command exits with
an error if a registered command has neither a frontend reference nor a checked
alias, or if an alias diverges from its primary signature or dispatch. Run
`python tools/parity/automation_contract.py` separately for MCP, HTTP, actions,
Stats fields, export options and the remote protocol.

The inventory ignores Rust test modules and full-line comments. It flags
settings mentioned only by the schema, diagnostics, backup or IPC. It also
checks both sides of the meeting language, re-transcription safeguard and
Fast Judgments selectors. See [the settings review](../../docs/audit/desktop.md#settings-and-commands).

After setting the Python peer paths, compare local and host Stats and meeting exports.
Exercise the command line against **current** stages. The last check requires binaries with
headless dispatch and uses a new temporary profile for each edition.

```powershell
cargo test --locked -p ow-db --test python_usage -- --ignored
cargo test --locked -p ow-meeting --test python_exports -- --ignored
python -B tools/parity/desktop_commands.py target\parity\win-current\full target\parity\win-current\client
```

```powershell
cargo test --locked -p ow-audio --lib meeting::setup
cargo test --locked -p openwhisper-app --test meetings
cargo test --locked -p openwhisper-app --test remote_ai
npm --prefix ui test
```

Check which cases actually ran. A filter can match zero tests. Review individual ignored tests before selecting them. Run tests that capture a live desktop, install hooks, inject input, write the clipboard or open hardware only when requested.

## Linux desktop controls

Run from a Linux shell with GTK development dependencies and `dbus-daemon` installed.
The second command starts a temporary private bus, uses a simulated compositor
and removes the bus after the test. The third requires `Xvfb`, `xvfb-run` and
`xauth`. It starts a fresh virtual display with a separate authorization file.
Only its child sends synthetic events to that server. Run the named outer
tests individually and check that each reports one test passed.

```sh
cargo test --locked -p ow-platform --features gtk-clipboard --lib -- hotkeys::
cargo test --locked -p ow-platform --features gtk-clipboard --lib private_session -- --ignored --test-threads=1
cargo test --locked -p ow-platform --lib private_xvfb_routes -- --ignored --test-threads=1
```

## Background programs and imported meetings

Run these against a checkout with Python 3.9 or later on PATH. The plugin tests
use a small example script and fake dictation. Check `--nocapture` output for
skipped Python probes. The hook timeout test runs its own test executable
as a program and a helper. A file lock verifies that the helper really stops.

```sh
cargo test --locked -p ow-automation -p openwhisper-app --test plugins -- --test-threads=1 --nocapture
cargo test --locked -p openwhisper-app --test hooks -- --test-threads=1
cargo test --locked -p openwhisper-app --test python_meeting_recovery -- --test-threads=1
```

The recovery tests use temporary SQLite profiles. On Unix they also create an
alias to the parent folder to exercise macOS path resolution and check that
a symlink inside a recording is refused. The [Python peer](#python-peers)
below exercises the original capture writer as a separate check.

## Walkthrough PDF text

```powershell
$env:OW_WALKTHROUGH_PDF_FIXTURES = Join-Path $PWD 'target/guide-pdf'
cargo test --locked -p ow-walkthrough --test storage_library_and_exports multilingual_walkthrough
cargo test --locked -p openwhisper-app --test parity_regression meeting_knowledge_reads_multilingual_walkthrough_and_write_up_pdfs
```

The fixture directory contains `walkthrough.pdf` and `write-up.pdf`. Open both
with a PDF reader. Compare the title, screenshot, first step and translated
lines with the source in the test. Check all 75 numbered steps and selection
order for right-to-left text. Use a machine with system fonts covering the
requested scripts for the visual check.

## Local network tests

Build desktop fixtures with `AppController::new_with_fakes`. It confines host TLS, UDP discovery replies, invitation pages and dashboards to loopback. Use loopback discovery targets and temporary ports. A random port alone can still expose a listener on every interface. These tests do not require a Windows Firewall exception or access from another computer. Keep real LAN discovery and two-machine tests separate.

## Python peers

Use the Python checkout's virtual environment with its test dependencies installed. Keep the Rust and Python profiles separate. These examples run against temporary data.

```powershell
$env:OW_QT_SOURCE = 'D:\coding\whisper_local'
$env:OW_QT_PYTHON = Join-Path $env:OW_QT_SOURCE '.venv\Scripts\python.exe'
git -C $env:OW_QT_SOURCE rev-parse HEAD
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact python_and_rust_agree_on_the_saved_pairing_slot
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact current_python_backup_is_readable original_app_can_write_after_rust_open python_editor_roundtrips_rust_actions python_and_rust_agree_on_dictation_languages_across_models python_and_rust_exchange_walkthrough_styles_and_retention --test-threads=1
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact rust_manages_an_original_python_model_catalog
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact python_reads_the_rust_desktop_model_catalog remote_recording_on_python_handles_late_reply_reclaim_and_legacy_host --test-threads=1
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact current_python_spool_survives_capture_rate_change_and_crash current_python_custom_spool_needs_approval_and_survives_crash --test-threads=1
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact long_python_spool_preserves_the_last_audio_after_a_rate_change
cargo test --locked -p ow-remote --test ai -- --ignored --exact python_host_receives_cancel_for_original_question_after_pairing_changes --test-threads=1
```

The recording tests exit a separate Python writer without finalizing its last
chunk. The writer uses synthetic samples at 16 and 48 kHz. One run uses the
default location. The other uses Python's storage resolver with a custom folder
and verifies that Rust requires approval before copying it. Each test imports
the temporary database into a separate Rust profile and checks the recovered
audio, timestamps, original PCM and a second scan for recoverable meetings. The remote tests use
loopback peers and simulated speech engines.

See [parity_regression.rs](../../src-tauri/tests/parity_regression.rs) for the peer setup and assertions. For new comparisons, isolate configuration, data, credentials and cache paths before importing the Python app. A plain import from a checkout can open the user's profile. Avoid writing bytecode or test artifacts into the reference tree.

## Speaker runtime

Set `OPENWHISPER_TEST_ORT_LIB` to the installed ONNX Runtime library and `OPENWHISPER_TEST_WESPEAKER_ONNX` to the WeSpeaker ONNX model. The first check runs synthetic features through the CPU runtime. The second uses the Python peer variables above and isolated meeting fixtures.

```powershell
cargo test --locked --offline -p ow-engine --lib -- --ignored --exact onnx::tests::live_onnx_wespeaker_smoke
cargo test --locked --offline -p ow-meeting -p openwhisper-app --test speaker_runtime --test meetings -- --ignored --exact desktop_discovers_speaker_install_and_obeys_off_on_live_and_saved_audio end_and_retry_label_system_audio_with_local_model_and_keep_human_pins native_we_speaker_matches_python_reference_vectors --test-threads=1
```

## Switching native engines

Use an installed NeMo component in `OPENWHISPER_RUNTIME_DIR`, the transcribe.cpp
component in `OW_TRANSCRIBE_DIR`, a Parakeet v3 file in `OW_PARAKEET_MODEL`, and
the Unified English file in `OW_UNIFIED_MODEL`. Set `OW_SPEECH_WAV` to a synthetic
spoken WAV and `OW_EXPECTED_PHRASE` to a distinctive phrase in it. The test uses
the actual desktop worker executable without launching a window. It decodes
with NeMo, Unified, then NeMo in the same parent process. The tests for a raw
library load have different binaries because the libraries register incompatible
versions of GGML for the lifetime of their process.

```powershell
cargo test --locked -p openwhisper-app --test local_dictation -- --ignored --exact switch_ggml_runtimes_without_restarting_the_app
cargo test --locked -p ow-engine --lib --test runtime_load -- --ignored --exact load_runtime_with_sibling_dlls runtime::transcribe::load_unified_cpu_runtime
```

The window fallback comparison requires at least eight seconds of actual speech.
The two-way Unified comparison accepts either the component or its
`transcribe-native` folder. Both need the checkout's Python environment and the
matching bindings. These tests do not read a microphone or write the clipboard.

To test the real CLI with all 16 supported media extensions, point
`OPENWHISPER_RUNTIME_DIR` at transcribe.cpp and `OW_PARAKEET_MODEL` at the
Unified English GGUF. Keep the synthetic WAV and phrase settings above.
With FFmpeg on the path, run `cargo test --locked -p ow-cli --test native_media -- --ignored --nocapture`.
The test rotates through text, JSON, SRT and WebVTT output and checks the recognized words.

## UI comparisons

For long runs during concurrent UI development, copy the contents of `ui/dist`
to a separate directory after a successful build and point `OW_UI_DIST` at that
copy. This prevents a second Vite build from deleting assets under test.

After `npm run ui:build`, the following browser scenarios use simulated data.
They exercise reopening, selection, progress, first-run eligibility and the
unsaved-edit prompt. The native tests cover profile I/O and shutdown separately.

```powershell
node tools/parity/studio_smoke.cjs --desktop-layout
node tools/parity/studio_smoke.cjs --desktop-preferences
node tools/parity/studio_smoke.cjs --busy-quit
node tools/parity/studio_smoke.cjs --mode-rail
```

[studio_smoke.cjs](studio_smoke.cjs) requires the Playwright Node module and its Chromium browser. The Python comparison also needs the peer paths above. Rebuild the UI after changes.

```powershell
npm run ui:build
node tools/parity/studio_smoke.cjs --screenshots
node tools/parity/studio_smoke.cjs --compare-python --screenshots
node tools/parity/studio_smoke.cjs --profile-import --screenshots
node tools/parity/studio_smoke.cjs --busy-quit --screenshots
node tools/parity/studio_smoke.cjs --record-once --screenshots
node tools/parity/studio_smoke.cjs --meeting-recovery --screenshots
node tools/parity/studio_smoke.cjs --meeting-finish --screenshots
node tools/parity/studio_smoke.cjs --recording-inputs
node tools/parity/studio_smoke.cjs --download-details
node tools/parity/studio_smoke.cjs --runtime-choice
node tools/parity/studio_smoke.cjs --text-endpoints
cargo test -p openwhisper-app --test large_meeting_reader -- --ignored --exact browser::browser_edits_imported_meeting_through_tauri_commands --nocapture
node tools/parity/reader_pdf.cjs --require-text
cargo test -p ow-meeting --test reader_pdf -- --ignored
node tools/parity/studio_smoke.cjs --walkthrough-ready --screenshots
node tools/parity/studio_smoke.cjs --walkthrough-writing --screenshots
node tools/parity/walkthrough_windows.cjs --screenshots
```

The `--profile-import` scenario reviews a simulated Python profile in both setup and Settings, clears the selected custom folder on a source change, checks staged counts and selects the paired computer for a Quick Answer. It uses mock data throughout. The `--busy-quit` scenario checks initial focus on **Keep working**, then uses Enter and Escape over the open Settings dialog.

The default run covers the settings pages, including editing profile, transform and action shortcuts and resetting standard shortcuts. It also saves and removes a custom cleanup prompt, cancels removal, checks retention input and simulates saving a manual backup. The `--compare-python` scenario checks the drop target with CUDA details and switches to CPU and then an empty hardware report. The `--record-once` scenario checks temporary formats, repeated previews, automatic saving, app chips, appearance, reduced motion and staged files. The `--meeting-finish` scenario checks mic policy, locked uploads, screenshots, wrap-up, speaker and line edits, private annotations, whole-meeting exports and an intercepted print document.

The [large reader test](large_reader.cjs) opens a synthetic four-hour Python meeting through Tauri's mock runtime, edits two of 7,200 turns and checks launch failure, retry, refresh, zoom, search, resizing and a dirty editor close request. With both Python peer paths set it also runs [the offscreen Qt reader](reader_peer.py) and compares source copy, plain copy and two save formats on six documents. The browser captures copy and save requests in memory. Allow Playwright to find its own Chromium and use an up-to-date production UI bundle.

Run `reader_pdf.cjs` before the Rust importer test. It loads the built reader in Chromium, writes synthetic PDFs to `target/ui-check` and uses `pypdf` from `OW_QT_PYTHON` to verify multilingual text and all 1,200 lines of the long transcript. The importer test reads those PDFs back as meeting knowledge. The native-window simulation covers a click versus a file drag, thumbnail reuse during write-up, and keeping and canceling meeting region selections. The browser tests use synthetic content and leave the system clipboard, printers and devices alone.

Inspect `target/ui-check/quick-record-comparison.png` for the offscreen Qt and React layouts. The comparison measures control geometry in logical pixels. Use the [Windows checks](../../docs/RUST_PARITY_AUDIT.md) for native DPI, focus and the minimized recording overlay. The [workflow guide](../../docs/WORKFLOW_CHECKS.md) lists further scenarios.

## Historical fixtures

[reference.json](reference.json) identifies the Python revision and Qt versions used to produce older fixtures. Keep that provenance when comparing old vectors. A new Python checkout can change behavior before the fixture changes. Check the source and record the reason for any new expectation.

Run the tooling tests in a separate PowerShell session. These check historical fixture provenance and performance tooling. They need a copy of the Python files from the pinned revision and the C++ evidence tree. The live audit and Python peer tests always use the current checkout.

```powershell
$env:OW_QT_SOURCE = 'D:\coding\whisper_local'
$env:OW_CPP_SOURCE = 'D:\coding\fiorivoce_cpp'
$commit = (Get-Content tools/parity/reference.json -Raw | ConvertFrom-Json).ow_commit
$env:FIORIVOCE_OW_ROOT = Join-Path $PWD "target\parity\legacy-$commit"
if (!(Test-Path -LiteralPath $env:FIORIVOCE_OW_ROOT)) {
    New-Item -ItemType Directory -Force -Path target\parity | Out-Null
    $archive = Join-Path $PWD 'target\parity\legacy-source.zip'
    git -C $env:OW_QT_SOURCE archive --format=zip --output=$archive $commit -- '*.py'
    if ($LASTEXITCODE) { throw 'Could not export the pinned Python revision' }
    [IO.Compression.ZipFile]::ExtractToDirectory($archive, $env:FIORIVOCE_OW_ROOT)
}
& (Join-Path $env:OW_QT_SOURCE '.venv\Scripts\python.exe') -B -m pytest -q -p no:cacheprovider tools/parity/tests tools/perf/tests
```

The [area maps and C++ audits](../../docs/port/README.md) describe an earlier port. The `feature_audit.py`, `parity_report.py` and `differences.py` utilities expect that project's evidence format. They cannot certify Rust coverage. The last two write under `docs/port` by default. Use an explicit `--out` in a scratch directory if inspecting historical output, since regenerating differences in place would overwrite Rust decisions.

The [original fixture and isolation instructions](https://github.com/Knuckles92/openwhisper-rs/blob/43fce6ab23f68f2fd9cb4986ac9de8f9e8752523/tools/parity/README.md) document the older environment variables, C++ replay tools and test classification.
