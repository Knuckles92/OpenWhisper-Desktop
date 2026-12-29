# Integrated verification

The comparison used Windows 11, the clean OpenWhisper 2.9.25 checkout at `D:\coding\whisper_local` (`59407954ab36bdc632de3250a27a9a54a12a5565`) and the local Rust worktree based on `1c11213e90933dca41b0fa63320a2e29bb037e5e`. The 0.1.0 application binaries include the local changes. A checkout of the base revision alone does not contain them.

[The area review](../RUST_PARITY_AUDIT.md#windows-source-review-against-python-2925) covers A01–A34. [Product decisions](../port/differences.md#rust-decisions) and [outstanding environment checks](../PARITY.md#what-still-needs-evidence) are separate. The tests below ran against temporary profiles, simulated devices, local test servers or explicitly selected speech assets. A few opt-in cases use public download endpoints or discover nearby hosts.

The source review identified no further missing workflow in the 34 areas after the fixes described in the area notes. All noninteractive tests in the Windows workspace passed. Native desktop checks, provider accounts, signed installations and a full macOS build still need separate verification.

## What passed

| Check | Result |
| --- | --- |
| Current source | Parsed 727 Python modules outside tests and 640 test modules. Indexed 554 other files and 231 settings. Fourteen settings needed evidence outside ordinary references. All have a reviewed consumer or replacement. Checked 343 registered desktop commands, including ten compatibility aliases. No open findings in these checks. |
| Automation and dashboard | The Python declarations matched 28 dashboard routes, seven Stats features in display order, nine host services, 84 Stats fields, three export formats, six scope or section controls, eight public command-line options, 11 Live API examples, 99 MCP tools and argument names, 62 writable preference controls, 49 HTTP routes, ten action presets, 18 wire constants and 18 remote operations. |
| Rust workspace | 1,436 passed, zero failed, 80 skipped by default. A separate comparison of test names accounts for every skip below. Formatting and workspace Clippy with all targets and warnings denied passed. Cargo reported a Windows hard-link fallback for incremental files. |
| Additional Rust runs | All 61 noninteractive opt-in tests passed across the focused runs. This brings the total to 1,497 distinct passing Rust test cases. The 19 interactive tests remain unrun. |
| UI | TypeScript, all 321 tests in 61 suites and the Vite production build passed. |
| Python tooling | All 67 parity and performance tooling tests passed. Historical fixture provenance uses the pinned sources. The functional comparisons use the current Python checkout. |
| Python reference | In the current checkout 319 tests and two subtests passed across nine modules for endpoint controls, server detection, model settings, thinking levels, meeting setup and Linux audio. Another 23 Python reader tests and six offscreen reader comparisons passed. Qt ran offscreen with synthetic data. |
| Linux | All eleven headless crates passed 1,123 default tests across 84 test executables under Ubuntu 24.04 in WSL. Twelve additional opt-in tests passed. Linux Clippy passed for those crates with all targets and warnings denied. These results overlap the Windows totals and are counted separately. |
| macOS | [Native capture](macos-loopback.md) passed isolated Apple-target type and lint checks. The full build needs libclang, the Apple SDK and linker. |
| Browser | 28 named scenarios and the scaled run passed. Each of the 30 settings pages passed at 1216 × 740, 650 × 660, 1024 × 640 and 900 × 610, including 130% text on the smallest display and device scales of 1.25 and 1.5. Separate checks covered reader PDF text, Walkthrough and Snap, paired routes, Host models and log handling. These runs used headless Chromium and simulated IPC. Qt ran offscreen for comparison. |
| Speech | All 24 pairs agreed on sample splits, transcript digests and word counts. The comparison used the same 65,019 and 542,765 sample mono 16 kHz clips twice per implementation and configuration. Parakeet Unified EN used CPU and Vulkan. Parakeet v3 and Nemotron 3.5 used CPU and CUDA. Concurrent builds make this unsuitable for latency claims. |
| Performance | A separate nine-iteration release CLI benchmark used a simulated recognizer. Seven budget checks passed. Four metrics lacked a reference and 14 had no measurement. The generated report retains these omissions. |
| Packaging | Full and client x64 installers compiled. Both ZIP archives passed native verification. Eight installed-mode checks passed for each staged edition, including embedded UI assets and SQLite schema 9. Both six-file manifests, seven-member archives, release metadata and checksums passed the packaging checks. Setup rollback inspection and inert Windows edition tests passed. The Unix edition and invitation checks passed under Git Bash and Ubuntu. The Ubuntu run built and unpacked inert Debian packages for both editions, checked desktop and invitation metadata and validated the generated PKGBUILDs. |

## Noninteractive opt-in tests

| Count | Exercise |
| ---: | --- |
| 26 | Direct Python peers, including profile and backup compatibility, catalogs, actions, styles, local and host Stats, combined and separate meeting documents, a Python snapshot edited by Rust and reopened in Python, transcript replacement, log diagnostics, pairing, transfers, cancellation and interrupted Python spools. One interrupted spool had two hours of synthetic audio and a torn final sample. |
| 1 | Importing a [four-hour meeting](large-reader.md) and finding, editing and saving turns through the production reader, Tauri test runtime and SQLite. |
| 7 | Compressed and WAV window agreement, seeking beyond 256 MiB, two native loader tests, two-hour dual-channel recovery, importing reader documents and a loopback dashboard session with simulated playback. |
| 13 | Real speech runtime and model checks with file or generated inputs, including streaming windows. |
| 1 | Switching between the two GGML runtime families and back without restarting the parent process. |
| 1 | CLI transcription across the sixteen supported media extensions and four export formats. |
| 2 | Rendering generated startup preview and waveform frames. |
| 4 | Local ONNX and WeSpeaker execution, reference features, saved audio and speaker labels. |
| 3 | Installing and checking component archives in isolated folders. |
| 3 | A public model range request, installing a real CPU model and dictating, and discovering an existing OpenWhisper host. |

## Linux coverage

The cross-build used the locked workspace with `--target x86_64-unknown-linux-gnu --workspace --exclude openwhisper-app --tests --no-run`. Windows Rust and LLD linked against the Ubuntu runtime. GCC and the archiver ran under WSL for C dependencies. The harness ran the test executables listed by Cargo with an isolated home, no desktop session and a nonexistent PulseAudio socket. A temporary PATH entry resolved Cargo’s Windows CLI filename to the cross-built Linux executable. Tauri, GTK clipboard integration, hardware and the system tray were outside this run.

Of the 41 tests skipped by default on Linux, 12 passed in separate runs. They covered the [audio backend](linux-loopback.md), seeking beyond 256 MiB, lossless audio windows, CPU loading of both speech libraries, ONNX speaker embeddings, speaker labels after a retry, three component installations, two-hour dual-channel recovery and the CLI media test. That test used a synthetic spoken recording and the real Parakeet Unified English CPU model with 16 file extensions and four output formats. The first attempt exposed a missing D-drive translation in the WSL helper for Windows FFmpeg. Translating both mounted drives fixed it. All 12 passed together on rerun.

The other 12 noninteractive opt-ins have matching passing Windows tests. Their Python, browser, file import and public download comparisons were not repeated on Linux. The remaining 17 Linux test entries are marked interactive, including two X11 entries specific to that target. Across the two compiled suites there are 21 distinct interactive names. Test counts overlap between targets.

## Limits and reproduction

The 19 interactive entries in the Windows workspace consist of 13 Windows cases and six Linux cases. They involve native desktop windows, host devices, playback, recording, system audio sessions, focus, key injection, clipboard contents, screen capture, global hooks or the live credential service. The repository requires an explicit request for interactive tests. No skipped case is counted as a pass.

The command harness verifies that a staged desktop contains the command dispatcher before invoking it. An early run against an obsolete stage timed out on `--version` and was terminated. That old executable could enter normal desktop initialization. The harness used a temporary profile. Both current editions then passed help, version, API, MCP and channel help, diagnostic export, date-filtered log export, five synthetic dictations and installed-mode self-test. The isolation check found no change to either stage or the original OpenWhisper profile during the desktop command checks. The installers remain unsigned and were never run. Package metadata leaves the separate hosted CI qualification unset.

One overlapping build failed to link an in-use test executable on Windows. Running the direct Python comparisons again after the conflicting binary exited passed all 26 tests. Two performance tests initially received HTTP 404 because their local server simulated Chat Completions while GPT-4o now follows the Python Responses route. The benchmark now selects a Chat Completions model and both tests passed on rerun. A stale preview bundle also missed new assertions on agent effort and model sorting. Both checks passed against the rebuilt client. All 28 browser scenarios and the four-size layout run passed again with the final UI bundle. [Meeting exports](meeting-export.md), [History export](history-export.md) and [host statistics](host-stats.md) describe the final corrections.

The [test guide](../../tools/parity/README.md) gives the prerequisites, peer filters and browser commands. The [performance guide](../../tools/perf/README.md) describes the speech matrix. Run from the Rust repository root after setting `OW_QT_SOURCE` and `OW_QT_PYTHON`.

```powershell
python -B tools/parity/current_source.py
python -B tools/parity/automation_contract.py
python -I -B tools/gen/text_model_catalog.py --check
cargo fmt --all -- --check
cargo test --workspace --locked --offline --no-fail-fast -- --test-threads=3
cargo clippy --locked --offline --workspace --all-targets -- -D warnings
npm run ui:typecheck
npm --prefix ui test
npm run ui:build
node tools/parity/studio_smoke.cjs --scaled
node tools/parity/studio_smoke.cjs --text-endpoints
node tools/parity/studio_smoke.cjs --recording-inputs
node tools/parity/studio_smoke.cjs --runtime-choice
node tools/parity/studio_smoke.cjs --download-details
node tools/parity/reader_pdf.cjs --require-rtl
```

Run targeted opt-in cases by name after reviewing their prerequisites. Running all ignored tests at once would include desktop interaction. The original C++ evidence files and the Python module inventory are reference material. Neither establishes that every workflow has run on every supported desktop.
