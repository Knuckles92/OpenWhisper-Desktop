# Rust parity with OpenWhisper

Use the current Python checkout at `D:\coding\whisper_local` as the behavioral reference. Follow the user's path from a control or shortcut through the saved result. Match what the user can do, what happens on failure, and what other clients receive. Keep the Rust design where it works. A Qt widget, worker thread or Python library can have a different Rust implementation.

Use [Rune](audit/rune.md) for current desktop behavior. The browser harness and TypeScript command inventory cover the legacy Tauri shell. Run `cargo test --locked -p openwhisper-rune` for the native controls and event handling.

## Completion criteria

The goal is full feature parity with OpenWhisper while preserving the current desktop design wherever possible. Prefer idiomatic Rust for implementation details specific to Python or Qt. When behavior is ambiguous, follow the Python app.

Keep [the gap list](#known-gaps) and [outstanding checks](#what-still-needs-evidence) current as fixes land. Repeat functional tests and source audits throughout development. Close the parity goal only when all three conditions hold.

- A fresh review of the entire current Python working tree finds no missing features.
- All tests pass and outstanding functional checks have recorded results.
- Every intentional difference has a reason in [the differences log](port/differences.md).

## Start a comparison

Run these commands from the Rust repository root. They identify the actual source on disk, including local changes that a release tag or commit alone would miss.

```powershell
$env:OW_QT_SOURCE = 'D:\coding\whisper_local'
$env:OW_QT_PYTHON = Join-Path $env:OW_QT_SOURCE '.venv\Scripts\python.exe'
git --no-optional-locks -C $env:OW_QT_SOURCE status --short --branch
git -C $env:OW_QT_SOURCE rev-parse HEAD
Get-Content (Join-Path $env:OW_QT_SOURCE '_version.py') | Select-String '^__version__'
git --no-optional-locks status --short --branch
git rev-parse HEAD
```

1. Find the relevant [area maps](port/README.md) and [intentional differences](port/differences.md). Check today's Python UI, runtime, settings and tests for changes since those maps were written. Include new files and features outside the maps.
2. Trace the same path in Rust. Check that the UI calls the desktop command, the runtime uses the setting, and the result survives reopening. Include cancellation, failure, permissions and recovery where applicable.
3. Reproduce the gap with a focused test or a side-by-side check. Use separate profiles, temporary data and simulated devices by default. [The test guide](../tools/parity/README.md) distinguishes browser previews, native windows and real Python peers.
4. Record the two revisions, platform, relevant settings, command and observed result with the change. For a deliberate difference, document both behaviors and the reason in [differences.md](port/differences.md). Keep unverified cases open.

For a repeat audit, compare the Python revision from the previous check of that feature with the working tree. For example, `git -C $env:OW_QT_SOURCE diff --name-status <previous-python-commit> --` shows tracked changes. Include untracked files from the status output above. A change list helps prioritize checks. Completion still requires a fresh review of the whole current app.

## Known gaps

The [Linux stability pass against OpenWhisper 2.9.26](audit/stability.md) covers recovery, full history exports, text filters and transcription progress. Two differences remain in those workflows. Python exposes a progress switch in Settings and can supply timed text to filters before cleanup. See the report for the limits of each Rust workflow.

The [area review](RUST_PARITY_AUDIT.md#windows-source-review-against-python-2925) compares the Rust working tree based on `1c11213` with the clean Python checkout at `59407954` (2.9.25). Run `python tools/parity/current_source.py` and `python tools/parity/automation_contract.py` to repeat the source inventory and automation comparison. The first includes uncommitted files and checks legacy command aliases and the evidence for settings referenced only inside the schema. The second compares the live Python declarations for CLI flags, tools, preference controls, Stats fields, host services, export dialogs, endpoint examples, routes and wire operations. Neither can tell whether an entire workflow succeeds. The remaining checks include both known limits and cases that need a specific environment.

| User action | What remains | Where to check |
| --- | --- | --- |
| Use the native Rune desktop | Windows headless checks cover selected controls and controller events. Verify desktop integration, real recording and external destinations separately. The Tauri results below cover a different shell. | [Rune comparison and checks](audit/rune.md) |
| Use global shortcuts on Linux | Check physical keyboards, layout changes, side buttons and compositor restarts on X11 and Hyprland. Virtual X11 and private bus tests pass. Other Wayland sessions still rely on focused shortcuts. | [Keyboard checks](WORKFLOW_CHECKS.md#keyboard-shortcuts-and-actions) |
| Recover an interrupted Python recording | Recovery passes after a Python crash with a sample rate change in both default and approved external folders. An extended spool with two hours of silence, final speech and a torn last sample also passed. The [disconnected media test](audit/recovery-media.md) removed and restored a temporary directory between scans and after a restart. Verify physical drive unplug and reconnection. Recordings left outside the profile before Rust tracked individual folders may need the original location selected again. | [Recovery checks](WORKFLOW_CHECKS.md#interrupted-and-paused-meetings) and [Rust importer](../crates/ow-meeting/src/recovery/python.rs) |
| Edit profiles and shortcuts in two windows | Two-window edits and deletions pass with fake bindings. Verify physical keys during a recording while minimized and after resume. | Python `ui_qt/widgets/cleanup_profiles_panel.py` and [Rust Profiles](../ui/src/pages/settings/PersonalizePages.tsx) |
| Use the meeting reader on a large imported recording | A [four-hour import](audit/large-reader.md) passed through Chromium, the Tauri commands and SQLite. [Mixed-direction PDF checks](audit/reader-pdf.md) covered Arabic, Hebrew and Latin text. Verify native WebView timings, separate window close handling, installed fonts and system print dialogs. | Python `ui_qt/dialogs/transcript_viewer_dialog.py` and [Rust reader](../ui/src/components/TranscriptViewerModal.tsx) |
| Capture on a live desktop | Exercise Snap on monitors with different scales, including a region outside the primary monitor, pausing during annotation and reopening from History. Verify image-only clipboard behavior in native apps. | [Meeting screenshots and reader](WORKFLOW_CHECKS.md#meeting-screenshots-and-reader) |
| Stop an action outside Quick Record | A Python host received cancellation after a pairing change. Verify shutdown during a signed-in request, cancellation while another app owns a confirmation dialog and program handoff on macOS and Linux. Windows tests cover local program descendants. | Python `services/actions/runtime.py` and [Rust actions](../crates/ow-automation/src/actions/runtime.rs) |
| Use Auto Mode on macOS or drag a saved file outside Windows | Exercise the macOS observer with permission denied, granted and revoked. Verify native copy drops in Finder, Explorer and an X11 file manager. Check Retina capture and mixed-scale monitors. | [Walkthrough checks](WORKFLOW_CHECKS.md#walkthrough-review-documents-and-clipboard) |
| Quit with unsaved edits | Preview tests cover a dirty review and the combined busy prompt, including keyboard cancellation. Check native tray, close and restart behavior on each platform. | [Quit checks](WORKFLOW_CHECKS.md#quitting-while-work-is-running) |
| Reuse a third-party Whisper model | Rust can register a compatible local GGUF or download a selected file from a public repository with verifiable metadata. Python CTranslate2 and other incompatible model directories require a compatible release or conversion. | [Custom models](audit/dictation.md) |
| Receive release updates | Release builds check the RustyWhisper releases at launch and periodically, with retry timing. The Windows update test covers an installed upgrade and a rollback. | [Schedule](../crates/ow-platform/src/updater/schedule.rs) and [feed rationale](port/differences.md#a32-no-update-source) |

## What still needs evidence

The [Linux stability pass](audit/stability.md#additional-coverage) included the desktop crates and passed 1,561 default tests and 41 opt-in checks. The [earlier integrated verification](audit/verification.md) separates the 1,436 default Windows Rust tests from 61 opt-in checks and 19 interactive tests. Its [Linux run](audit/verification.md#linux-coverage) identified two more platform-specific interactive tests. The interactive tests were excluded under the repository instructions. A browser preview, an isolated command-line test or a staged installation does not exercise those desktop paths.

- **Desktop and audio.** The [recording inputs check](audit/recording-inputs.md) exercised saved microphone order and unavailable devices with fakes. The [meeting checks](audit/system-audio.md) covered detection and failed opens. Verify [macOS audio](audit/macos-loopback.md) with a signed build, and test Linux PulseAudio and PipeWire monitors on an active desktop. Check different monitor scales, physical device changes, simultaneous speech and playback, long live meetings, tray sounds, cursor reading and rich paste. [Windows checks](RUST_PARITY_AUDIT.md) describe the tests already exercised and the limits of those results.
- **Paired computers.** The Rust client read the active model and device from an existing Python host over Tailscale. A separate discovery probe found one compatible host. Verify the native Nearby list, invitations, playback, interrupted large transfers and live speech between two physical machines, including a model change during the connection.
- **Actions and external integrations.** Verify custom app links, macOS session handoff and saved agent shortcuts after a native restart. Check signed-in agents, image write-ups, cloud providers, webhooks and program replies.
- **Settings and Walkthrough.** Fresh controllers reopened disk-backed profiles for [Remote engine, Downloads, Backup and Cleanup](audit/settings-restart.md). The [runtime picker](audit/runtime-choice.md), [component inspector](audit/component-inspector.md) and [text endpoints](audit/text-endpoints.md) have focused checks. Check a packaged application relaunch on each desktop. Check [the completion card and Send to menu](RUST_PARITY_AUDIT.md#walkthrough-delivery-and-recording-safeguards) against signed-in T3 Code and installed agents. Verify focus, file drags and [screenshot clipboard formats](WORKFLOW_CHECKS.md#walkthrough-review-documents-and-clipboard) with native apps on each desktop.
- **Platforms and delivery.** Check native shortcuts, permissions, Walkthrough capture and clipboard formats on each supported desktop. The unpacked Debian and Arch builds passed launcher checks and CLI self-tests. The full and client Windows builds passed archive verification and the installed-mode CLI self-test in staging. Verify signed packages, actual installs, upgrades, rollback and invitation associations alongside Python.
- **Performance.** Measure startup, memory, transcription and delivery on comparable systems. Keep missing measurements visible in the [performance report](../tools/perf/README.md).

## Verification

For parallel work, divide changes by area and integrate from separate Git worktrees. A shared Cargo target directory locks during compilation. Run one combined workspace verification from the integrated branch. If the repository is on a slower disk and the user profile is on an SSD, this PowerShell setting puts build artifacts on the SSD for the current shell.

```powershell
$env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA 'openwhisper-rs-build\cargo-target'
```

Clear the variable before running scripts that assume the default `target` path.

Run the [workspace checks](../README.md#verification) and the relevant [workflow checks](WORKFLOW_CHECKS.md). Record skipped, failed and unavailable tests separately. A passing suite covers only the exercised paths. Full parity requires a fresh source comparison with no missing features, passing tests and a documented reason for each intentional difference.
