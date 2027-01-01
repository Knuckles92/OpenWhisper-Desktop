# Rune desktop comparison

The reference was the clean Python 2.9.25 checkout at `59407954ab36bdc632de3250a27a9a54a12a5565` in `D:\coding\whisper_local`. The Rust comparison used the working tree based on `e4911d54ea0c56f23905e212fa65c7cb5de6ed25`. Builds and renders ran in an isolated source directory on the Windows VM `windev`, with `CARGO_PROFILE_DEV_DEBUG=0`.

## Scope

| Workflow | Reference in the Python checkout | Rune behavior checked |
| --- | --- | --- |
| Start the desktop | `ui_qt/main_window.py`, `ui_qt/ui_controller.py` | The native worker and CLI run before desktop startup. A startup error hides recording controls. Keyboard shortcuts open Calendar and focus Settings search. |
| Choose a recording format | `ui_qt/widgets/quick_record_tab.py`, `ui_qt/widgets/compact_record_controller.py`, `docs/design/quick-record/after.png` | Plain dictation clears the named profile. Standard cleanup enables the default. Selecting a named format preserves the unprofiled upload setting. Compact uses the same selection and menus. |
| Finish a take | `ui_qt/ui_controller.py` | A device notice preserves the active recording. Cleanup, delivery and completion events update the overlay and the last result independently of the current History search. |
| Use Scratchpad | `ui_qt/widgets/scratchpad.py` | Tests cover replacing selected text and appending a reply as a separate paragraph. Draft revisions are staged before asynchronous saving. |
| Find and export recordings | `ui_qt/dialogs/history_calendar_dialog.py`, `ui_qt/dialogs/history_export_dialog.py`, `ui_qt/dialogs/export_dialog_base.py`, `services/storage/history_export.py` | The archive reads beyond the sidebar limit. Date bounds are inclusive local days. A failed page prevents a partial export. Search in the export picker preserves selections across pages. Saving and copying use the same selected rows. The reader keeps the summary and notes separate from abbreviated previews. |
| Retry or delete a recording | `ui_qt/widgets/history_sidebar.py` | Retry targets failed entries. Transcribe again creates a new entry. The controller receives the destination shown for review. Canceling Retry all leaves remaining entries in the queue. Deleting saved audio requires a separate choice for local history. |
| Follow a meeting or update | `ui_qt/ui_controller.py`, [meeting UI inventory](../port/map/a31-meeting-qt-ui.md), [updater inventory](../port/map/a16-updater-setup-packaging.md) | Simulated events exercise microphone fallback, the paused clock and transaction-specific download progress. |

## Windows evidence

Formatting, workspace Clippy and Rune Clippy across all targets passed. Cargo reported an existing unused `shlex` dependency in the Windows `ow-platform` manifest. Both the default and screenshot-enabled builds passed the same 44 library tests and seven integration tests, with zero ignored tests. The runtime tests cover the recording footer at 440 × 620, Host Dashboard controls at 440, 980 and 1220 pixels, and selecting recordings across searches.

The original debug executable crashed at the start of recording with Windows exception `0xc00000fd` on the main thread. A stack probe requested about 430 KiB with about 626 KiB already used, exceeding the executable's 1 MiB reserve. The Windows linker now reserves 16 MiB and retains the default initial commit. A regression test checks the actual executable header. Two other tests check F1 through F24 against the Windows hook names and confirm an isolated data directory keeps the per-user Rust model and runtime folders.

Reviewed 18 headless views in the Windows renderer, including both Quick Record themes, the narrow window, Compact, the recording and result views, History, Calendar, the reader, both export states, Meeting, Walkthrough, Settings home, Appearance, Stats and two Host Dashboard widths. The input script below selected one of two sample recordings. The Python visual reference came from the checkout's Quick Record design screenshot. This was a source comparison and Rune rendering pass, without a live Python session.

The Rune executable passed all seven `--self-test` checks, including settings, SQLite search, WAV resampling, scheduler exclusion and backup restoration. Ten `--workflow-smoke` cycles passed with simulated audio, speech, clipboard and keys. They covered recording recovery, cancel and restart, paste restoration, database reopen and backup restore. Those timings exclude real decoding and desktop delivery.

A scripted tap on `qr-record-btn` exposed Stop Recording at 0.38 s. A second tap returned the button to Start Recording at 0.98 s. This headless check skips the native overlay. The VM's SSH session could not open an interactive demo window. Confirm that starting and stopping a live recording with the native overlay works on the desktop.

## Windows follow-up

The follow-up started from Rust `9be525f` and the same Python `59407954` working tree. It ran locally on Windows with synthetic data. The progress switch follows the newer Python 2.9.26 preference described in the [stability report](stability.md).

| Area | What the follow-up checked |
| --- | --- |
| File, View, tray and keyboard commands | Hotkeys opens its own settings page. Export loads the archive. History opens over the intended workspace and only gives back the width it added. Stats loads the selected scope. |
| Guided setup and dialogs | Shortcut capture opens above the wizard. Closing setup ends the microphone and shortcut checks. Escape dismisses the active dialog or month picker before its parent and respects a pending meeting save. |
| Walkthrough | Changing guides or leaving the library protects unsaved narration. The markup editor reads the original PNG. A missing or damaged image does not substitute a sample capture. The ready card only accepts its own version's preview and paths. |
| Layout | Reviewed populated narrow views including the reader, export, calendar, setup, pairing, backup, logs and Scratchpad. The regression tests check button bounds at 420 × 520, usable scroll areas, enlarged text sizing and Snap controls at 720 × 600. |

The local layout scan used the Rune scene catalog with populated preview data at 420 × 520, 540 × 534, 720 × 620, 900 × 600 and 1167 × 710, plus 546 × 676 and 1024 × 600 at 130% text size. Compact used its shorter window. The scan checked element bounds and text overflow, allowing for scrollable content and intentional truncation. The tests in `workflow_tests.rs` retain specific checks for the regressions. To inspect the populated screenshots, set `$env:OPENWHISPER_PREVIEW_DATA = 'busy'` before the render commands below.

All 80 Rune library tests and eight integration tests passed locally, along with Rune formatting and workspace Clippy. The final bounds scan found no additional clipped actions. These checks use the renderer and simulated inputs. They do not exercise the live Windows desktop or external devices.

## Walkthrough on Windev

The next pass combined `5ee05d4` and `fde4729`. The Python reference for finishing with an open screenshot was `services/runtime/walkthrough.py` and `ui_qt/snap/session.py` at `59407954`.

I drove the Windows executable through Rune's live inspector with an isolated data directory, real application services, auto-paste off and AI write-up off. The SSH session could not capture the visible desktop. For the offscreen run a temporary test build supplied a 2440 × 1520 render of RustyWhisper at the screen capture boundary and allowed the auxiliary windows to open on Rune's virtual display. The test overrides are excluded from the application.

| Interaction | Result |
| --- | --- |
| Start, pause, resume, cancel and keep recording | Finishing an empty take returned to the page without creating an empty guide. Discard closed the recording's picker, column and drawing bar. |
| Capture twice, undo, capture again, finish and edit | After a restart the review had two screenshots and the edited narration. Markdown linked the first and third PNGs. The Word archive passed its integrity check and contained the edited text and two images. The PDF had two image objects. |
| Draw a box, undo and redo, save, finish from the column | The exported guide referenced the marked PNG. Review opened from the Ready card. Finishing directly with the editor open also kept the marked image. |
| Select a region, annotate and finish | The saved PNG measured 1098 × 619, matching the selection. The editor preserved the image aspect ratio. |
| Select 3s and cancel the countdown | The saved mode stayed `delayed`. No step or picker appeared when the timer expired. |
| Resize while recording | At 740 × 570 the screenshot button moved from y = 1156 to y = 514. At 420 × 520 the recording controls and the top of the finished review were visible without scrolling through settings. |

Windows tests passed for `openwhisper-rune` and `ow-walkthrough` (157 total), along with workspace Clippy. The tests simulate hotkey events, delayed callbacks, transcription progress and scaled work areas.

### Native Windows desktop

After Windev gained a signed-in desktop for the test account, I reran Walkthrough on Windows session 1 at 1024 × 768. This run used the source at `50b4034`, built with `snap-tooling` for live inspection. It used native windows, real screen capture and a separate profile. No screen fixture, demo data or virtual display overrides were enabled in this build.

- Started a guide, captured the screen, paused and resumed, then selected a region and marked it with a box. The saved PNGs measured 1024 × 768 and 530 × 332. Finish in the floating column produced the Ready card and opened the two-step storyboard through Review. Word passed the ZIP integrity check with two embedded images, and the PDF contained two image objects.
- Edited the first step, saved it and used File → Exit. The edit was present in Markdown and reappeared in Review after restarting the app.
- Sent Ctrl+Shift+F8 and Ctrl+Shift+F9 through Windows to start another guide and take a screenshot. Finishing by shortcut with the editor open saved the marked image. The second guide linked that image and the first guide retained its edited narration.
- With Minimize to tray enabled, the main window hid during capture. Discard from the floating column restored it, closed the drawing bar and left both saved guides intact.

The test app exited and the temporary profile, captures and test builds were removed from Windev. The VM had no compatible speech runtime. This run did not assess recognition accuracy, AI write-up, paste into another app or exclusion of overlays from captured pixels. One cold debug launch spent about 14 seconds initializing the window and GPU on the VM.

## Repeat the Windows checks

Run from the repository root. The [workflow tests](../../crates/ow-rune/src/workflow_tests.rs) use a Rune runtime with sample data and simulated controller events. [Process tests](../../crates/ow-rune/tests/rune_ui_unit.rs) use temporary profiles and closed input pipes.

```powershell
$env:CARGO_PROFILE_DEV_DEBUG = '0'
cargo fmt --all -- --check
cargo clippy --workspace --locked -- -D warnings
cargo clippy -p openwhisper-rune --all-targets --locked --no-deps -- -D warnings
cargo test --locked -p openwhisper-rune
cargo test --locked -p openwhisper-rune --features snap-tooling
cargo build --locked -p openwhisper-rune --features snap-tooling
New-Item -ItemType Directory -Force target/review | Out-Null
& .\target\debug\openwhisper.exe --self-test
& .\target\debug\openwhisper.exe --workflow-smoke 10 --out target/review/workflow-smoke.json
foreach ($scene in 'quick','light','recording','result','history','calendar','reader','export','meeting','walkthrough','settings','settings-home','stats','host') {
    & .\target\debug\openwhisper.exe --scene $scene --snap "target/review/$scene.png" --scale 1 --size 1220x760
}
& .\target\debug\openwhisper.exe --scene host --snap target/review/host-narrow.png --size 440x760
& .\target\debug\openwhisper.exe --scene quick --snap target/review/narrow.png --size 420x570
& .\target\debug\openwhisper.exe --scene compact --snap target/review/compact.png --size 440x620
'[{"t":0.10,"type":"tap","key":"exp-choose"},{"t":0.45,"type":"tap","key":"exp-row-sample-1"}]' | Set-Content -Encoding ASCII target/review/select.json
& .\target\debug\openwhisper.exe --scene export --script target/review/select.json --at 0.8 --snap target/review/selected.png --scale 1 --size 1220x800
```

## Coverage limits

These checks exercise selected flows with test data. The broad [parity criteria](../PARITY.md#completion-criteria) remain open. In particular, test a packaged desktop with a real speech runtime, microphone and loopback changes, playback, focus and paste, multiple display scales, tray wake and shutdown. Check live pairing with a Python peer, compare spoken walkthrough exports, exercise external providers with consent, and restart through a signed update. Confirm the same behaviors on macOS and Linux.

The calendar and export currently collect paged results in memory while in use. Measure latency and memory on a large real profile. Compare each output format against Python on the same recordings before claiming export fidelity.
