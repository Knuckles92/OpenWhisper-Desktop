# Desktop parity checks

Use these instructions to compare the Rust desktop app with the [current Python checkout](PARITY.md#start-a-comparison). The [workflow guide](WORKFLOW_CHECKS.md) covers additional scenarios. The [parity guide](PARITY.md#known-gaps) tracks open issues across platforms.

Measurements below are observations from individual Windows runs. Record new measurements with both revisions, hardware, settings and display scale. Browser checks use simulated data. Run checks that access physical devices, global input or the clipboard only when requested.

## Windows source review against Python 2.9.25

The current review uses the clean Python working tree at `59407954` and the Rust working tree based on `1c11213`. Entries further down describe earlier revisions. The area notes distinguish code comparisons, tests with fakes, checks using real speech engines and outstanding platform checks.

| Inventories | Evidence |
| --- | --- |
| A01–A03, A10–A11, A16, A32–A34 | [Desktop, settings, first launch, updater and verification](audit/desktop.md), [edition detection](audit/edition.md), [full and client packaging](audit/packaging.md), [installer recovery](audit/setup.md), [calendar controls](audit/backup-calendar.md), [updates](audit/updates.md) and [settings persistence](audit/settings-restart.md) |
| A04–A09, A12–A15 | [Dictation, History, speech, cleanup and catalogs](audit/dictation.md), [multi-file uploads](audit/uploads.md), [recording inputs](audit/recording-inputs.md), [component details](audit/component-inspector.md), [runtime selection](audit/runtime-choice.md), [text endpoints](audit/text-endpoints.md), [reasoning levels](audit/thinking-levels.md), [native model switching](audit/desktop.md#native-speech), [history export](audit/history-export.md) and [host statistics](audit/host-stats.md), [cleanup rules, styles and learned words](audit/personalization.md) |
| A17–A21 | [Remote Engine, actions, API, MCP and setup roles](audit/remote-actions.md), [delivery and saved actions](audit/action-workflows.md) and [paired checkout](audit/paired-records.md) |
| A22–A23 | [Walkthrough capture, review and library](audit/walkthrough.md) and [annotation](audit/annotation.md) |
| A24–A31 | [Meeting lifecycle, agents, dashboard and desktop](audit/meetings.md), [dashboard replay and selection](audit/meeting-dashboard.md), [live notes, citations, review and reports](audit/dashboard-workflows.md) and [meeting exports](audit/meeting-export.md), [audio checks](audit/system-audio.md), [macOS capture](audit/macos-loopback.md), [disconnected storage](audit/recovery-media.md), [large imported documents](audit/large-reader.md) and [reader PDF extraction](audit/reader-pdf.md) |

### Integrated Windows results

The [verification record](audit/verification.md) combines the fresh Python inventory with the functional checks on the Rust worktree. All 34 areas have a source review. The inventory covers 231 settings and 343 desktop commands. The final run had no unresolved entries in the checked settings, command aliases or automation declarations. A follow-up trace through the live UI also recovered dictation for cleanup rules, paired editing, live note scheduling, citation checks, speaker corrections and the five browser report views. The comparison found and corrected missing behavior in meeting language selection, the developer meeting demo, Stats, Fast Judgments, Hooks, the two bulk export dialogs and imported Python meeting reports after an earlier declaration check had passed.

The [intentional differences](port/differences.md#rust-decisions) explain changes to storage, model formats, permissions, delivery and deployment. [Outstanding native checks](PARITY.md#what-still-needs-evidence) require specific operating systems, hardware, provider accounts or installation environments. A successful declaration check is insufficient evidence for those workflows.

## Run the app

Build the frontend before compiling the desktop host so Tauri embeds the current assets.

```powershell
npm run ui:build
cargo build --release --locked --features tauri/custom-protocol --bin openwhisper --bin openwhisper-cli --bin openwhisper-updater
```

The resulting executable is `target\release\openwhisper.exe`. It requires WebView2 on Windows. Speech engines and models install separately. In Guided Setup, choose local speech, review the package list and choose **Download and install**. Quick Record also offers setup if the engine is missing. The Windows default recording shortcut is **Num \*** on the numeric keypad. **Num -** cancels. Shortcuts can be changed in Settings.

The default Windows profile is `%LOCALAPPDATA%\OpenWhisper-Rust`. An explicit `OPENWHISPER_DATA_DIR` overrides the data location. Keep this separate from the Python installation. Restore a backup into the Rust profile to bring over existing history. The import checks below use temporary profiles.

### Check the Windows package

From the repository root, stage all three executables and check the resulting archive.
The installed self-test checks the manifest and asks the desktop executable to read
its embedded UI before it opens a profile, creates windows or registers shortcuts.

```powershell
.\packaging\windows\stage-windows.ps1 -CreateArchive
.\out\stage\win64\openwhisper-cli.exe --self-test --installed
$manifest = Get-Content -Raw .\out\stage\win64\.openwhisper-update.json | ConvertFrom-Json
$archive = ".\out\installer\OpenWhisper-$($manifest.version)-win64.zip"
.\out\stage\win64\openwhisper-updater.exe --verify-archive $archive --version $manifest.version
```

The default staging command replaces `out\stage\win64`. These checks do not install the app.

### Dictating while speakers are playing

Turn on **Echo cancel** in Quick Record or **Echo cancellation** in the microphone settings. Both write the original application's `audio_echo_cancellation` setting, off by default. Dictation captures the default output device as a temporary in-memory reference. After recording stops, it estimates the speaker delay and uses AEC3 to remove correlated playback from both the saved WAV and recognizer input. Live preview pauses until Echo cancel is switched off. The DC filter remains independent.

Quiet or unrelated playback leaves the microphone audio unchanged. If the output device is unavailable, the app warns and uses the original microphone audio. A crash recovery journal can contain unfiltered microphone samples. The feature applies to dictation. It does not separate other people in the room or audio from another device.

## Reproduce the checks

Start with the [workspace checks](../README.md#verification). For tests that run Python, set [the peer paths](../tools/parity/README.md#python-peers). The examples below target specific workflows. Check the number of tests run because Cargo accepts a filter that matches zero tests.

### Imported media, paired agents and safe Quit

Compared Rust `3e2f2fe` through `e5cf7a5` against the clean Python 2.9.25
checkout at `59407954`. Reviewed the current implementations in
`services/storage/storage_paths.py`, `meeting/capture/spool.py`,
`transcriber/remote_backend.py`, `services/actions/runtime.py`,
`services/walkthrough/document.py` and `ui_qt/ui_controller.py`.
The [workflow guide](WORKFLOW_CHECKS.md) and [test commands](../tools/parity/README.md)
cover the checks below. See [Rust decisions](port/differences.md#rust-decisions)
for the privacy and recovery choices.

- **Import and recovery.** The test stopped Python's original writer abruptly with synthetic 16 kHz
  and 48 kHz audio. The second run used a custom location chosen by Python's own
  storage resolver. Rust required approval, recovered both sections into a separate
  profile, verified 32,000 samples at 16 kHz and preserved the original raw audio.
  The desktop tests also moved a meeting into an occupied folder, kept it at the
  old location across restart and restored a backup into another profile. The
  restored database, recording and chunk paths agreed, including on macOS where
  `/var` and `/private/var` can name the same folder. An unrelated sibling and
  the old location permissions stayed out of the backup.
- **Saved hosts and transfers.** Fake credentials simulated a locked store at
  startup, later unlock, a replaced token and Forget. Reconnect retried the saved
  Python pairing without a restart. Separate tests checked the 1 GiB free-space
  reserve at staging and destination, partial upload accounting, resuming within
  the remaining quota and expiry of abandoned transfers. No system credential
  or disk quota was changed.
- **Paired actions.** A Python host received cancellation for the original
  question after a change of pairing. Tests also exercised duplicate request
  IDs, cancellation on drop and late replies. Quick Answer offers the paired
  computer explicitly. Agent handoff remains local.
- **Walkthrough PDF.** Both the guide and generated write-up produced three-page
  PDFs with 75 numbered lines. MuPDF and PDFium extracted the title, Cyrillic,
  Chinese and Arabic text, the Greek code sample in the write-up and all 75 steps
  on Windows, Linux and macOS exports. Visual checks used rendered pages.
  The meeting knowledge importer read both formats. The Python `pypdf` reader
  returned the Arabic line in reverse order. Check complex mixed-direction text
  in the target reader and verify the source machine has the needed fonts.
- **Quit.** Fake-device tests covered a declined confirmation, repeated attempts,
  replacement recordings, a failed prompt, idle shutdown, and a blocked save
  between Walkthrough recording and publication. The browser confirmed initial
  focus on **Keep working**, and Enter and Escape left Settings open at all
  four test sizes. The existing tray quit flow is separate.
- **Browser.** The production frontend built and passed 210 tests. The headless
  `--profile-import` test covered Guided Setup, Settings, folder approval, staged
  counts, a source change and selecting the paired host. Quick Record passed six
  layouts and the standalone waveform passed 100%, 125% and 150%. This does not
  establish live window behavior over a minimized app. At 1280 by 672 logical
  pixels (1080p with 150% Windows scaling), `--compare-python` compared the
  current PyQt widgets offscreen with the browser preview. The record button,
  upload area and profile panel matched in position and size. Differences in
  the model and options cards were at most two logical pixels.

The headless workspace runs at `e5cf7a5` used `cargo test --workspace --locked
--no-fail-fast -- --test-threads=2`. Linux passed 1,184 tests with 69 ignored.
Intel macOS passed 1,178 with 66 ignored. Both also passed workspace Clippy
with warnings denied, the additional all-targets check and the CLI self-test.
Windows passed workspace Clippy and targeted tests for recording recovery,
saved host credentials, remote storage, Quit, multilingual PDF generation,
meeting knowledge extraction and the automatic Walkthrough writer.

The separate Python checks exposed a Windows-only path in the Actions test.
`0fee835` switches that test to the temporary profile's native path. The
Actions round trip and both Python crash cases passed on Windows. On Linux,
the 12 explicitly selected Python checks passed, including the corrected
Actions test, backup and database interoperability, model management, paired
cancellation, speech recovery, styles, languages and credential names.
The [remaining checks](PARITY.md#known-gaps) still include real devices,
native desktop behavior and signed builds.

### Linux input, Python recordings and paired hosts

Compared Rust `d6cd0cd` through `3f98ae0` with clean Python `59407954` (2.9.25).
The source review included `services/input/_x11_key_grab.py`,
`services/input/_hotkey_pynput.py`, `meeting/capture/spool.py`, `meeting/recovery.py`,
`services/remote_asr/engines.py` and `services/actions/agents.py`.

- **Linux input.** A private X server exercised the real listener with keypad
  Record and Cancel, modifier release, competing grabs, rebinding and shortcut
  capture. The first run exposed a lost mouse release when a different window
  held the pointer. XInput 2.1 delivered both edges of Back and Forward while
  preserving the target application's clicks. The separate D-Bus test ran
  with an isolated bus. The disconnect regression checks that losing a listener
  releases a held action once and restores focused shortcuts.
- **Interrupted meetings.** Python's SQLite repository and capture writer saved
  synthetic microphone input at 16 kHz and then 48 kHz. The writer exited
  without finalizing. Rust imported a copy and recovered two seconds of audio
  starting at 500 ms. A fake recognizer verified the level change at 1,500 ms.
  The original PCM stayed unchanged and a repeat scan found no pending meeting.
  Other tests covered paused recordings, stale owners, missing chunk records,
  edited text, a failed transaction and discard.
- **Paired hosts.** Five [Python peer checks](../tools/parity/README.md#python-peers)
  passed, including the recording above, saved pairing credentials, host model
  catalogs in both directions and recording against current and legacy Python
  host behavior. The network tests used loopback and fake speech engines.
  Rust tests covered slow Tailscale responses, idle connections after language
  or style changes, and a second client requesting speech during model reload.
- **Actions.** Tests used fake installations, version and authentication probes
  and process launchers. They checked discovery with a limited PATH, minimum
  versions, prompt quoting, long commands and canceling before a late failure.
  No signed-in agent received a prompt. See the [terminal and shortcut
  decisions](port/differences.md#rust-decisions) for limits.

On Arch Linux the locked workspace suite passed 1,145 tests with 67 ignored.
The five peers and two [isolated desktop checks](../tools/parity/README.md#linux-desktop-controls)
ran separately. Default and all-target workspace Clippy with warnings denied,
the CLI self-test and workspace formatting passed. All 206 frontend tests
passed on Windows, along with 48 filtered platform tests. Two interactive
tests were ignored. On Intel macOS, 19 launch and process tests passed,
along with all-target Clippy for `ow-platform`.
The tests used no physical input devices, microphones or live desktops.

#### Imported paths and background programs

Follow-up through `fb0fedf` used the same Python revision. See
`services/automation/programs.py`, `services/plugins/runtime.py` and
`meeting/recovery.py`. The [test guide](../tools/parity/README.md#background-programs-and-imported-meetings)
covers the three regression suites.

- The original macOS run rejected recordings under `/var` when the import
  resolved the selected folder under `/private/var`. Windows could also miss
  a recording after expanding a short path. Import now accepts the selected
  profile and its resolved name. Recovery uses the same path handling as
  restore. The tests check shared folders, linked files and another profile
  containing a matching meeting ID.
- Python and Rust retain an old raw suffix if the preceding audio was already
  converted and the suffix has no reliable start time. Appending it could
  duplicate speech. The source file stays available for manual recovery.
- Hooks, filters and plugins use the same process launcher as desktop Actions.
  A saved hook started a helper that locked a temporary file. The lock was
  released on timeout. An approved Python plugin changed a simulated dictation
  from the expected working directory with a restricted environment.

On Windows, five hook tests, eight plugin tests and four recovery tests passed,
as did workspace Clippy with warnings denied. All four Windows packaging
scripts, the Linux and macOS build scripts and the Linux desktop entry passed
syntax checks. The macOS test copy matched all 43 source and build files
changed since `d6cd0cd`. The final locked workspace run on Intel macOS passed
1,142 tests with 64 ignored. Default and all-target workspace Clippy with
warnings denied and the CLI self-test passed there as well.

### Shortcuts, agent handoffs, pairing and interrupted meetings

Compared Rust `843ca54` through `af13899` with clean Python `59407954` (2.9.25).
The reference included `services/runtime/hotkeys.py`, `services/system/omarchy_controls.py`,
`services/actions/agents.py`, `ui_qt/widgets/action_agent_card.py`,
`tests/test_remote_pairing_ux.py`, `meeting/recovery.py` and `meeting/capture/spool.py`.

- **Linux shortcuts.** The desktop now receives Hyprland controls on the Python
  service name and path. The test opened a private D-Bus session, rejected a
  second owner, routed all six methods and checked that a long preview stayed
  out of status replies and disappeared from the private file at shutdown.
  A fake compositor exercised conflicts, reloads and failed release registration.
  Focused shortcuts keep working while the bus connects and after it disconnects.
- **Actions.** Agent setup saves the shortcut immediately. The browser test set
  a shortcut, ran a simulated trial, reopened the editor and removed the agent.
  The Rust tests checked app and terminal arguments, cached protocol detection,
  wait limits and handling of an ambiguous Windows launch. No prompt was sent
  to an installed agent.
- **Pairing and updates.** Saved Python hosts with blank names display their
  address. Stale approvals cannot replace a newer pairing or undo Forget.
  Local speech, backups and shared work respect the same update reservation.
  Tests exercised refusal while busy, invalid tokens, expiry and cancellation.
- **Meetings.** Recovery keeps the original stop time and preserves audio on
  save failure. The browser exposed an issue where React reused the Close
  button and skipped focus on **Keep meeting**. A distinct confirmation now
  receives focus. Fake audio and SQLite failures exercise both Pause and Resume.
  This run used Rust capture files. The [next review](#linux-input-python-recordings-and-paired-hosts)
  added an interrupted recording created by Python.

On Arch Linux, `cargo test --workspace --locked --no-fail-fast -- --test-threads=2`
passed 1,121 tests with 64 ignored. The [private bus test](../tools/parity/README.md#linux-desktop-controls)
passed separately. Both workspace Clippy commands with warnings denied (default
and `--all-targets`) passed, as did `openwhisper-cli --self-test` with a temporary
profile. The filtered `ow-platform` library tests (`hotkeys::` and `launch::`)
passed 39 cases on Windows and 37 on Intel macOS, with two ignored on each.
The macOS platform crate also passed Clippy for all targets.

The UI build and 206 frontend tests passed. The `--scaled`, `--meeting-recovery`
and `--meeting-finish` browser runs covered 1216×740, 650×660 at 130% text,
1024×640 at 110% text and 150% display scale, and 900×610 at 125% display scale.
Each scaled run checked 30 Settings pages. Quick Record also fit a simulated
1280×672 work area. These runs used simulated devices and headless windows.
No global shortcuts, real compositor, live audio or signed-in agent was exercised.

### Remote hardware, backups, profile shortcuts and Walkthrough

Compared Rust `d23f95d` through `b137bd7` with Python `59407954` (2.9.25, clean).
The sources included `services/remote_asr/service.py`, `ui_qt/widgets/quick_record_engine.py`,
`services/storage/backup_manager.py`, `services/cleanup/cleanup_profiles.py`,
`ui_qt/dialogs/settings_dialog.py`, `ui_qt/dialogs/transcript_viewer_dialog.py`,
`services/runtime/walkthrough.py` and `ui_qt/widgets/walkthrough_ready.py`.

- **Remote engine.** A temporary harness using `ow_remote::client::RemoteClient::probe_host`
  read the same existing Python host from Linux and Intel macOS over Tailscale. Both
  reported a compatible v1 host, Cohere Transcribe 2 Nano, Vulkan and available.
  No new pairing, recording or model switch was requested. In the separate Python
  test host, switching from CUDA to CPU removed the GPU and memory. An empty
  report cleared the remaining hardware data.
- **Quick Record.** The [1080p check](#quick-record-on-a-1080p-display) compared
  the control bounds at 1280 × 672 logical pixels. Start, Upload and the main
  panel matched the offscreen Python window. The engine and recording options
  differed by at most two pixels. The full upload target stayed in view with
  three CUDA rows at all six tested window sizes.
- **Profiles and backups.** With fake input, two windows changed a shortcut
  during recording, deleted its profile and tried a stale save. The old binding
  stayed removed. The browser saved a custom prompt, canceled its removal and
  switched back to a preset. Temporary archives covered chooser cancellation,
  replacement, automatic scheduling, retry and retention. The native file dialog
  still needs a desktop check.
- **Long meetings.** The synthetic four-hour reader test applied 7,200 edits
  while limiting each line picker to 50 options. A separate 2,400-line SQLite
  test verified that changing text and speaker together reindexed each turn
  once. These tests exclude the initial desktop load and IPC latency.
- **Walkthrough.** The simulated recording panel kept thumbnails when a saved
  guide began a write-up at 100%, 125%, 150% and 200%. The completion card
  distinguished opening a file from dragging it. Real drop targets, macOS
  Screen Recording permission and mixed-scale click locations still need
  [desktop verification](WORKFLOW_CHECKS.md#walkthrough-review-documents-and-clipboard).

The Windows workspace passed 1,107 tests and Ubuntu under WSL passed 1,098.
The default commands skipped 69 and 63 tests respectively. Both passed Clippy
including all targets and the CLI self-test. The Windows run also passed 12
Python peer tests and eight selected transfer, media and browser checks.
All 201 frontend tests passed. The UI build and 30-page Settings checks at
1216 × 740 and 650 × 660 passed. The PDF reader and Rust meeting knowledge
importer recovered multilingual text and all 1,200 transcript lines. Native
interaction tests stayed off. No firewall exceptions were added.

The same source and web assets ran with Rust 1.99 in isolated directories on
Arch Linux and Intel macOS 15.8.3. Arch passed 1,098 tests and macOS passed
1,097. Each skipped 63 by default. Both passed all-target Clippy, the CLI
self-test and a separate seek beyond 256 MiB in a synthetic WAV. The Mac also recovered
two hours of synthetic dual-channel audio. The tests did not launch a
desktop session, change an installed profile or use a physical microphone.

For the packaging follow-up `70be456`, the Python references were
`scripts/build_installer.sh` and `installer/linux/openwhisper.desktop`.
Ubuntu built a Debian package, a portable tarball and a PKGBUILD from test
binaries. Arch built the package from the generated tarball using `makepkg`.
The unpacked packages and portable archive had a working `ow` symlink to
`openwhisper`. The desktop file passed validation without the duplicate
category hint. The unpacked Debian and Arch CLIs passed `--self-test`.
These checks did not install packages or test signing, upgrades or rollback.

### Development listeners, shortcuts and meeting edits

Compared Rust `ebb602c` through `d3dd039` with the clean Python working tree at
`59407954` (2.9.25, one local commit ahead). The Windows review used the current
`services/remote_asr/service.py`, `services/runtime/transcription.py`,
`services/runtime/hotkeys.py`, `services/actions/runtime.py`,
`ui_qt/widgets/hotkey_bindings.py`, `ui_qt/widgets/cleanup_profiles_panel.py`
and `ui_qt/dialogs/transcript_viewer_dialog.py`.

Follow the [browser and peer instructions](../tools/parity/README.md) for the
Python interpreter, offscreen comparison, PDF fixtures and environment variables.

```powershell
cargo test --workspace --locked --no-fail-fast -- --test-threads=4
cargo clippy --workspace --locked -- -D warnings
cargo clippy --workspace --locked --all-targets -- -D warnings
npm --prefix ui test
npm run ui:build
node tools/parity/studio_smoke.cjs --screenshots
node tools/parity/studio_smoke.cjs --compare-python --screenshots
node tools/parity/studio_smoke.cjs --record-once --screenshots
node tools/parity/studio_smoke.cjs --meeting-finish --screenshots
node tools/parity/walkthrough_windows.cjs --screenshots
node tools/parity/reader_pdf.cjs --require-text
cargo test -p ow-meeting --test reader_pdf -- --ignored
```

- The workspace passed 1,094 tests with 69 opt-in cases skipped by default. Separately ran 25 of those cases successfully, including Python peer tests, transfers, media, long recordings, native waveform rendering and the reader PDF import. Both Clippy commands passed. All 196 frontend tests, the optimized Windows build and seven CLI self-checks passed.
- Observed TCP listeners and UDP sockets belonging to `controller_e2e`, `remote_ai`, `shell_parity_e2e`, `parity_regression` and `remote_records_interop` during test runs. The addresses sampled were all `127.0.0.1`. No new local firewall rule paths appeared. Tests use the real TLS and discovery protocols. The production host still accepts LAN connections when enabled. A fake credential store covered failed key reads and writes, retry, replacement and discard.
- At 1280 by 672 logical pixels, Start, Upload and the profile panel matched the Python reference rectangles. The engine and options cards differed vertically by two pixels. Checked the latched Stop hint and keypad labels at 420 by 250 in Compact mode. Separate tests exercise keypad press and release with Num Lock off, including simultaneous dedicated navigation keys. The simulated waveform recovered the privacy label after a delayed load and cleared it on the next recording.
- The browser visited 30 settings pages at 1216 by 740 and 650 by 660 with 130% text on the smaller window. Custom shortcuts survived a confirmed reset in Hold mode. A valid profile draft survived closing Settings. The tile transition respected reduced motion. A local Windows child process and its helper released a test lock on cancellation.
- The meeting reader kept the selected tab and separate agent annotation after F5. The database test rejected a bad second correction without changing the first, saved both together and preserved the report after clearing the notes. The compressed 30-page PDF was 23,160 bytes. All 1,200 numbered lines were extractable. The multilingual sample was checked with pypdf, PyMuPDF, PDFium and a Poppler render.

These runs did not install global hooks, record real devices, approve firewall prompts,
send to a live agent or print on a physical printer. The browser simulation cannot
establish native visibility above other applications on every display.

### Recording profiles, meeting screenshots and reader

On Windows, the Rust review covered `df05a02` through `d2c5305` against Python `59407954` (2.9.25, clean working tree). The Python checkout was one commit ahead of its tracking branch. The comparison used the files on disk, including `services/runtime/transcription.py`, `services/cleanup/cleanup_profiles.py`, `ui_qt/widgets/quick_record_stage.py`, `meeting/persist/screenshots.py`, `services/remote_records/kinds.py` and `ui_qt/dialogs/transcript_viewer_dialog.py`.

```powershell
cargo test -p ow-ai --test cleanup_profiles
cargo test -p openwhisper-app --test controller_e2e --test meetings --test remote_ai --test routing_and_profiles --test shell_parity_e2e
cargo test -p openwhisper-app --test remote_records_interop -- --ignored --test-threads=1
npm run ui:build
node tools/parity/studio_smoke.cjs --compare-python --screenshots
node tools/parity/studio_smoke.cjs --record-once --screenshots
node tools/parity/studio_smoke.cjs --meeting-finish --screenshots
node tools/parity/walkthrough_windows.cjs --screenshots
```

- The Windows workspace suite passed 1,075 tests and skipped 68 opt-in tests by default. Separate runs passed 24 of those opt-in tests, including Python peers, media fixtures, two-hour meeting recovery, large-file seeking and waveform rendering. All 179 frontend tests passed. Formatting, both workspace Clippy checks, the optimized desktop build and the release CLI self-test passed locally.
- With a simulated paired engine at 1280 by 672 logical pixels, the offscreen Qt and Chromium recording button, upload area and right panel had the same bounds. The engine card was two pixels shorter in Chromium. The options card started two pixels higher and ended at the same position. The upload area fit at 100%, 125% and 150% Windows scale on a simulated 1080p display.
- At 1216 by 740 and 650 by 660 with enlarged text, recording once with Email kept Plain dictation as the default. A second preview used the original speech. The earlier build kept the previous instructions on close. The newer profile workflow above saves valid drafts automatically. Reopening a waiting file queue kept the staged filename.
- The meeting flow ran at four sizes. Keeping and discarding synthetic screenshots, launching the gallery from a finished meeting and checking the exported notes exercised separate capture, persistence and UI tests. A sample whole-meeting PDF rendered with Poppler showed the notes and transcript. The print check intercepted the isolated HTML frame before any system dialog.
- A Python client sent a meeting with a timestamped PNG, an unrelated image and a WAV over loopback. The Rust host received only the meeting PNG and WAV and could decode the saved picture. A second upload preserved both. A separate Python host round trip retained the recorded profile name and both text versions. Rust peers verified that text-only copies omit pictures.
- Live region capture, production cleanup providers, system printer dialogs, simultaneous hosts on physical machines and other operating systems still need separate checks.

### Cancel a dictation after Stop

On Windows, **Num -** interrupts a recording, the capture tail after Stop, transcription, or cleanup. Cancel during capture discards the audio. Once transcription starts, the WAV stays in Recordings and the provisional History entry is removed. Canceled words never become a saved result, an unsaved preview, a clipboard update, or the last raw dictation. Once delivery begins, a late Cancel leaves the result alone.

```powershell
cargo test -p openwhisper-app --test parity_regression --test shell_parity_e2e cancel_after_stop
```

These tests simulate the Windows keypad event, interrupt a delayed decoder, and make a cleanup provider return text after cancellation. They use isolated profiles and fake audio, shortcuts, paste, and clipboard services.

### Paste the original after AI cleanup

Assign **Paste original of last dictation** in shortcut settings. It works with auto-paste off. After you release the keys, it pastes the original at the current caret and selects **Original** in History. If the latest live take was unchanged, it leaves earlier dictations alone. If the destination blocks the paste, a manual copy leaves History unchanged. The tray's **Copy original of last dictation** also leaves the selection alone.

On a History card, **Undo AI edit** and **Use AI version** change the saved text immediately. The Recent list follows the change. Inside the entry dialog, **Original** and **AI** preview the two versions. **Copy** uses the preview. **Use this version** changes the local entry, including its word count and the text used for exports and agent reads. You can switch back. A record held for another computer or viewed on the paired host is read-only.

```powershell
cargo test --locked -p ow-db --test transcript_version
cargo test --locked -p openwhisper-app --test parity_regression original_shortcut
node tools/parity/studio_smoke.cjs --history-version --screenshots
node tools/parity/studio_smoke.cjs --scaled --screenshots
```

The tests use temporary SQLite files, simulated global shortcuts and a fake clipboard. They cover held modifiers, blocked paste, clipboard restoration, busy recording, the newest unchanged take, Python database migration and paired record round trips. The browser test reopens the dialog after a preview and after a save, switches back to AI and checks the controls on a host-only record.

### Quick Record on a 1080p display

After a UI build, run `node tools/parity/studio_smoke.cjs --quick-record --screenshots` with Playwright and Chromium. The browser preview uses a paired host and reserves 48 logical pixels for the Windows taskbar at 100%, 125% and 150% scaling. It checks that the upload control fits without scrolling and the old Command Mode hint stays hidden, even with a shortcut saved. At 150% Windows scaling, the test compares the upload area against a 1280 × 672 PyQt6 window showing a connected host. The reference spans logical pixels 565 through 645, with a 320-pixel control column.

For a direct comparison with a Windows Python checkout, set `OW_QT_SOURCE` and `OW_QT_PYTHON` as shown below. The test opens the original PyQt6 main window offscreen with a temporary profile and the same simulated host as the browser preview. It saves `target/ui-check/quick-record-comparison.png` and checks the position and size of Start, the engine card, recording options, upload area and main panel to within five logical pixels. This checks layout independently of font rendering and sample history.

```powershell
$env:OW_QT_SOURCE = (Resolve-Path '..\whisper_local').Path
$env:OW_QT_PYTHON = Join-Path $env:OW_QT_SOURCE '.venv\Scripts\python.exe'
node tools/parity/studio_smoke.cjs --compare-python --screenshots
```

For the main window, `node tools/parity/studio_smoke.cjs --startup` lists the JavaScript files requested before Quick Record appears. It checks that Quick Record skips the other tabs, the walkthrough editor, Scratchpad and the settings dialogs. It opens Settings twice with `Ctrl+,`, follows Guided Setup back to Settings, visits each tab with the arrow keys and checks that a Scratchpad draft survives closing and reopening. The byte count uses uncompressed build files and measures how much code is requested, independent of the time WebView2 takes to start.

### Windows startup and first frame

The primary Windows launch displays a native loading card while WebView2 starts. The card uses the saved theme, accent and font scale. Drag it with the left mouse button. Command-line health checks, installer probes and secondary launches skip it. The studio applies saved settings, speech readiness and the dictation state together. Device enumeration, installed-model checks and history queries run off the window thread.

Local diagnostics keep two timings in seconds. `startup_to_window_s` ends at native visibility. `startup_to_ready_s` ends after the frontend applies the initial state and reports a visible frame. The extra frame timing stays in the local journal. Diagnostics exports retain the Python metric list. Neither timing includes waiting for a speech model to load. A startup error reveals the window without recording a successful frame. A 20-second fallback also releases the window if JavaScript fails to signal. Explicit hide or minimize actions take precedence.

Run these opt-in checks on a Windows desktop after building the UI. Use the Python paths from the Quick Record check above. The first check runs the embedded frontend with a fake speech engine, audio backend and temporary settings. It waits for a light theme, a saved F8 key on the enabled recording button and the upload area. It checks both timing samples, then hides the studio and simulates duplicate startup messages. Reuse the same WebView2 profile to measure repeat launches. Choose an unused folder to measure a fresh profile. The timer starts after fixture setup and excludes production database recovery and service startup.

```powershell
$env:OW_LOADING_FRAMES = Join-Path $PWD 'target\ui-check'
New-Item -ItemType Directory -Force -Path $env:OW_LOADING_FRAMES | Out-Null
$previousProfile = $env:WEBVIEW2_USER_DATA_FOLDER
try {
    $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $env:OW_LOADING_FRAMES 'launch-profile'
    cargo test --locked -p openwhisper-app --features tauri/custom-protocol --test startup_windows -- --ignored --nocapture
} finally {
    $env:WEBVIEW2_USER_DATA_FOLDER = $previousProfile
}
cargo test --locked -p ow-platform --lib render_loading_screens -- --ignored
& $env:OW_QT_PYTHON -I -B tools/parity/loading_screen_peer.py
```

The loading screen check uses the window's own pixel buffer. Open `target/ui-check/loading-comparison.png` to compare Qt on the left with Rust on the right, in dark and light themes at the same point in the pulse.

### Floating waveform on Windows

After building the UI, run the opt-in window test in an interactive Windows session.

```powershell
$oldProfile = $env:WEBVIEW2_USER_DATA_FOLDER
try {
    $env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $PWD 'target\ui-check\waveform-profile'
    cargo test -p openwhisper-app --features tauri/custom-protocol --test overlay_windows -- --ignored
} finally {
    $env:WEBVIEW2_USER_DATA_FOLDER = $oldProfile
}
```

This opens an isolated app with a fake audio backend. The test minimizes the main window, checks for changing canvas pixels and a visible preview, and repeats with the window hidden. It also checks that the waveform never takes focus and disappears after recording. No global shortcuts, microphone, or screen capture are needed.

If WebView2 has not drawn the waveform after 100 ms, Windows draws the selected animation in a separate click-through window. It uses the visible client area of the recording window, excluding invisible resize borders. All eleven looks respond to the meter. With Live preview enabled, the native window shows incoming words at the configured point size. It keeps the newest complete lines visible, with either a compact header above the words or a full waveform below. Only a new partial transcript requires measuring text. Interactive controls become available once WebView2 loads.

The canvas receives the elapsed time, rolling meter history, motion of the current look and latest words. For example, Deep-sea glow picks up the existing school and its trails. When Stop arrives before the canvas is ready, the native window clears the words and keeps the last meter history for the selected look's finish. Processing and Transcribing share a clock. Cleaning up continues from the previous label and Rewriting starts independently. Windows also draws cancellation, copy, language, shortcut and other short messages while waiting. The native window closes when the canvas acknowledges the current stage, when its timer expires or when the overlay is dismissed. A late acknowledgement from an earlier stage cannot dismiss the next one.

The test starts with Deep-sea glow, then records from the tray with Bars. It delays acknowledgement for each look to check that frames change without taking focus, rejects an acknowledgement from an earlier recording and checks the handoff. It exercises both preview layouts, shortening and clearing text, hands-free updates during startup, canceling before the first acknowledgement, restarting before a notice expires and the hidden overlay setting. It also runs a full take with the canvas acknowledgement delayed through Stop and transcription. Tests cover handing cleanup to the canvas, fading the native surface, canceling before handoff, ignoring late words and restarting during a fade. Add `--nocapture` to see separate timings for the native window and WebView2.

To inspect the native preview, render a synthetic sentence and meter at 100%, 125%, 150% and 200% scaling. The test reads only its own memory bitmap and checks that drawing the next animation frame leaves the text unchanged. The 100% and 125% examples also include a strip of seven labeled frames covering the finish and short notices. The test checks that moving labels leave no residual pixels along the bottom. Each file holds top-down RGB24 pixels with the dimensions in its name.

```powershell
$env:OW_PREVIEW_FRAMES = Join-Path $PWD 'target\ui-check\preview-frames'
cargo test -p ow-platform --lib render_native_preview -- --ignored
```

The following test checks that all eleven looks keep moving through the finish and reuse the same bitmap. To inspect the transitions, optionally set `OW_NATIVE_FINISH_FRAMES` to a file path first. The top-down 1440 × 539 BGRX image has one row per look. The columns show recording, processing, transcription, cleanup and cancellation. The fixture uses synthetic levels and exercises only the animated band.

```powershell
cargo test -p ow-platform --lib finish_keeps_moving_and_uses_the_recording_surface
```

To inspect rendering cost without opening a window, run this optional test in an optimized Windows build. It uses synthetic voice levels at 150% display scaling and measures drawing time only. The output file contains 120 groups of eleven 432 × 74 BGRX frames, about 169 MB in total.

```powershell
$env:OW_NATIVE_LOOK_FRAMES = Join-Path $PWD 'target\waveform-looks.raw'
cargo test --release -p ow-platform --lib render_native_waveform_looks -- --ignored --nocapture
```

Run `node tools/parity/studio_smoke.cjs --waveform --screenshots` to verify the standalone canvas at 100%, 125% and 150% scaling. The test resumes an existing recording at 1:21, adds the hands-free badge, and checks that the next recording starts at zero. It sends a late speech result during the fade and checks that it stays out of a new command recording.

For Settings, run `node tools/parity/studio_smoke.cjs --overlay --screenshots` with Playwright and Chromium. This checks all eleven looks at desktop width and exercises the independent dot, label and clock switches, saved look and simulated microphone preview at several widths down to 420 px.

The native test also checks that a shortcut change during capture leaves live words and the recording dot visible. When idle, enabling shortcuts, disabling them and switching languages each have a short animation. A language change during a different message leaves that message in place.

Plain dictation shows Processing and Transcribing. Cleaning up appears when a cleanup request starts, and Command Mode shows Rewriting. The last work stage fades for 250 ms without delaying delivery. Restarting during the fade restores full opacity. With Playwright installed, run `node tools/parity/studio_smoke.cjs --waveform --screenshots` to check the drawn labels and preview bounds at 100%, 125% and 150% display scaling.

The Windows desktop test starts a walkthrough with the main window hidden. It checks that the floating panel accepts microphone levels, stays unfocused and ignores updates from other guides. On finish it expects the panel to close and the main window to stay hidden. Only a main window hidden by recording itself should be restored automatically. Use Review on the completion card to open the saved guide.

### Walkthrough capture and Snap

The Python shortcut names are `walkthrough` for start and finish and `screenshot` for a single capture. Earlier Rust profiles can also have `walkthrough_capture`. That key still takes screenshots. With no active walkthrough, Snap opens a region picker and copies the result without starting the microphone or modifying an existing guide.

On a supported desktop, a live drawing toolbar appears at the top of the screen during recording. In manual mode, draw on the live desktop and choose **Snap** or press the screenshot shortcut. The active crop takes priority. Without a crop, Snap uses the last marked display, or the display under the pointer if there are no marks. Use **Undo** and **Redo** to revise marks before capturing. Hold Ctrl or Cmd while drawing to pin one mark across shots, or turn on **Keep marks**. Press Esc to return to the desktop. In Auto Mode, **Draw** arms the pen. The timer waits until a stroke or text label is complete before saving. Rust paints the marks onto the captured image before saving the PNG.

Select **Redact** or press R to choose **Blackout**, **Blur** or **Pixelate**. The setting `snap_redact_style` follows Python. Each mark keeps the style selected when it was drawn. Blackout covers the selected pixels with solid color and is the best choice for private details. Blur and Pixelate change the underlying pixels but can leave information recognizable. A live preview of those two styles uses a reduced image of the drawing display and falls back to an opaque cover if unavailable. The saved image is processed at source resolution.

With global shortcuts enabled, **F8** toggles Keep marks and **F9** clears marks. A key already assigned to another action stays with that action. Pausing, entering the frozen picker or ending the walkthrough releases the temporary shortcuts. With a canvas focused, K and C also work.

The menu next to **Snap** or **Draw** chooses a mode for the current shot and remembers it. **Region** freezes each display and lets you drag, resize, annotate or cancel before saving. Hold Alt to bypass edge snapping. **In 3 seconds** counts down to a live shot in manual mode or a region picker without live drawing. The panel can cancel the countdown. Repeat the screenshot shortcut to skip the wait or keep a frozen selection. **Whole screen** ignores the active crop. **Window under the pointer** uses the front eligible window on that display when invoked from the controls. If there is no eligible window, Rust warns and offers region selection. Python can fall back to a full display capture.

After building the UI, run the browser checks with Playwright and Chromium installed.

```powershell
node tools/parity/studio_smoke.cjs --scaled --screenshots
node tools/parity/walkthrough_windows.cjs --screenshots
```

These checks use synthetic images, audio levels and clipboard writes. The panel test uses the height available on a 1080p screen at 100%, 125%, 150% and 200% display scaling. It covers pause, resume, undo, thumbnail invalidation, the capture menu and standalone PNG dimensions. The picker checks cover dragging in either direction, moving and resizing a selection, cropping a 900 × 540 image and locating an annotation in the exported PNG. The WebView2 test above uses two synthetic displays of different sizes and checks the selected display, window crop, countdown, repeated shortcut and picker cleanup. The native tests in `shell_parity_e2e.rs` verify shortcut dispatch and a 540 × 304 live preview of a 1920 × 1080 original. The full image stays available for annotation and export. The tests in `parity_regression.rs` and `session_and_sections.rs` cover live edits and narration order, including private writer notes.

The floating recording panel keeps the 75 ms microphone peaks with each screenshot during the session. Moving a screenshot moves its marks. Removing one joins its marks to the following section. A held note has a separate purple row. The panel stores only the heights in memory and uses the recorder’s timing for note boundaries. The heights are discarded when the panel unmounts. The note time ranges remain in the draft.

The browser checks also exercise the eight drawing tools, snapping, pinning and inline text at 150% scaling. They check toolbar layouts from 396 to 955 logical pixels wide. The native WebView2 test checks the countdown and cancellation, draws on the second simulated display and reads back the PNG to verify the redaction and dimensions. It also checks pause, resume, Auto Mode and window cleanup.

The browser test checks saved redactions using fine stripes on a 1920 × 1080 image. Rust tests compare pixels with Qt reference samples at 150% scaling. The WebView2 test verifies a pinned pixelated mark, clearing it with a shortcut action and relocating the toolbar after disconnecting a simulated display. The tests in `shell_parity_e2e.rs` exercise registration, reassignment and stale events with a fake keyboard.

When a screenshot is saved, a preview travels from the captured area to the new card in the floating panel over 680 ms. This uses the saved thumbnail on the click-through drawing windows. The panel skips this animation when hidden or when the system requests reduced motion. Canceling a selection and copying with standalone Snap do not start the animation.

The browser checks measure the destination at 100%, 125%, 150% and 200% display scaling and cover reduced motion. On Windows with animations enabled, the WebView2 test checks thumbnail movement, focus, capture count and cleanup. The tests use simulated desktop input. Check mixed-DPI monitor selection and capture exclusion separately on hardware.

### Paste a walkthrough into a chat

Focus the message box and press **Ctrl+Shift+F12**. Choose **Paste latest walkthrough** in either **Settings → Hotkeys** or **Settings → Walkthroughs** to change or clear the shortcut. It uses the latest completed capture in the current save folder, including its latest write-up. It skips drafts. A broken export reports an error so an older guide cannot be pasted by mistake.

The shortcut works independently of Auto-paste and the default copy format. For automatic delivery at the end of an interactive recording, choose **Instructions for an agent** and enable **Auto-paste**. With Auto-paste off, the instructions go on the clipboard and the PDF can be attached manually. Copy from Review, draft recovery and automated finishes do not start a paste.

OpenWhisper pastes the PDF file, allows 800 ms for the destination to read it, then pastes the instructions. Review both before sending. The second paste stops if focus moves, another copy replaces the attachment, a modifier is held, or OpenWhisper closes. A repeated shortcut cannot start a second delivery while the first is active. A successful shortcut dispatch cannot confirm that an external app accepted the attachment.

```powershell
cargo test -p ow-platform --lib -- walkthrough_paste marked_attachments
cargo test -p openwhisper-app --test parity_regression -- walkthrough_agent walkthrough_paste
cargo test -p openwhisper-app --test parity_regression python_review_roundtrips_rust_walkthrough -- --exact --ignored
node tools/parity/studio_smoke.cjs --walkthrough-paste --screenshots
```

The opt-in Python check uses the environment variables from the Quick Record comparison. It reads a Rust guide, edits the guide in Python and compares both apps’ agent instructions byte for byte. The desktop checks use simulated focus, clipboard and shortcuts. Windows writes a file list and marker together and verifies the marker under the clipboard lock before replacing it. Linux checks a marked URI list and macOS checks a private pasteboard type. The command tests use simulated Linux and macOS backends.

### Native offline recognition

Use a spoken WAV with a known phrase. Supply absolute paths to the runtime directory containing the DLLs and the matching GGUF file. The opt-in tests in [local_dictation.rs](../src-tauri/tests/local_dictation.rs) use the real speech worker, WAV input, a temporary database and an in-memory clipboard. They check the requested device, transcript, saved audio samples, history and final idle state.

```powershell
$env:OW_SPEECH_WAV = 'D:\fixtures\speech.wav'
$env:OW_EXPECTED_PHRASE = 'words spoken in the fixture'
$env:OW_MODEL_KEY = 'parakeet-unified-en'
$env:OPENWHISPER_RUNTIME_DIR = 'D:\fixtures\transcribe-native-windows-x86_64-cpu-vulkan'
$env:OW_PARAKEET_MODEL = 'D:\fixtures\parakeet-unified-en-0.6b-Q8_0.gguf'
cargo test -p openwhisper-app --test local_dictation native_cpu_dictation_to_history_and_clipboard -- --exact --ignored
cargo test -p openwhisper-app --test local_dictation native_vulkan_dictation_to_history_and_clipboard -- --exact --ignored
```

The same CPU test works with `parakeet-v3`, its GGUF and the NeMo CPU runtime. For a fresh download test, retain the WAV and phrase variables. This command downloads the pinned runtime and model from GitHub and Hugging Face into a temporary profile.

```powershell
$env:OW_MODEL_KEY = 'parakeet-110m-en'
cargo test -p openwhisper-app --test local_dictation install_and_dictate_on_cpu -- --exact --ignored
```

### Long local dictations

On supported local models, Quick Record starts decoding completed windows while recording. It checks once per second for 30 seconds of new audio and cuts at the quietest 100 ms in the last six seconds, just as the file decoder does. The worker reads the same mono PCM16 samples as the journal. It uses the speech queue and keeps one window in flight. The words stay private to that take until Stop. Live preview can be on or off.

Stop checks the WAV format and compares its samples and padding with the capture. It checks each cut, the CRC of the 30 seconds used to choose it, and the SHA-256 digest of the decoded samples. The remaining windows come from the WAV, including the capture tail and end padding. Changes to the audio, model, destination, language or vocabulary invalidate early text. An early decoding error also triggers normal transcription. Cancel discards the work. Meetings, echo cancellation, active native streaming, cloud and remote engines use their existing paths.

Use the speech fixture above and set `OW_QT_SOURCE` and `OW_QT_PYTHON` as in [Python backup compatibility](#python-backup-compatibility). The CPU check feeds 61 seconds of recorded speech through a simulated microphone and waits for two early decodes. It checks the exact lengths submitted to the real decoder, compares the final text with both Rust and Python full-file recognition, and reports two timings. Stop to result includes saving and delivery. The full-file comparison times speech inference alone.

```powershell
cargo test -p ow-engine --lib incremental
cargo test -p openwhisper-app --test parity_regression incremental_dictation
$env:OPENWHISPER_RUNTIME_DIR = 'D:\fixtures\asr-nvidia-cpu'
$env:OW_PARAKEET_MODEL = 'D:\fixtures\parakeet-tdt-0.6b-v3.q8_0.gguf'
cargo test -p openwhisper-app --test local_dictation incremental_parakeet -- --ignored --nocapture
```

### Recovering a live preview after an empty transcript

When the final recognition returns no words, Quick Record can show the live preview until **Done** or the next recording. **Copy preview** is an explicit action. Recovered text stays out of History, automatic paste, the clipboard and subsequent recordings. Listeners receive `transcription.failed` with `no_speech`. The UI receives a separate `dictation:unsaved-preview` event so the last partial result can survive the transition to idle.

For engines with periodic previews, stopping sets aside any unfinished audio. A successful final result needs no additional preview work. An empty final result can recover a preempted window and the remaining audio with the same three-second windows, 750 ms overlap and phrase joining used during capture. A single repeated word is preserved. Dropped audio breaks the overlap. If a preview is still running, the fallback waits up to five seconds for it. A timed-out result cannot overwrite a later recording. Native streams already flush when recording ends.

The noninteractive regression uses a short simulated recording and an empty final result. The opt-in reference test uses the first eight seconds of a spoken WAV with words in the final two seconds, Parakeet v3, the NeMo CPU runtime, and the Python environment described below. It compares both live updates and the recovered text with Python's `StreamingTranscriber`. The browser check verifies that the preview survives idle, can be copied on request, scrolls and clears.

```powershell
cargo test -p ow-engine --lib streaming
cargo test -p openwhisper-app --test parity_regression empty_final
$env:OPENWHISPER_RUNTIME_DIR = 'D:\fixtures\asr-nvidia-cpu'
$env:OW_PARAKEET_MODEL = 'D:\fixtures\parakeet-tdt-0.6b-v3.q8_0.gguf'
cargo test -p openwhisper-app --test local_dictation parakeet_window_fallback -- --ignored --nocapture
npm run ui:build
node tools/parity/studio_smoke.cjs --quick-record --screenshots
```

### Python backup compatibility

Use the current Python checkout and its virtual environment. The tests create a disposable Python profile, save a recording and history row, and back them up. Rust must refuse in-place writes and restore into a separate profile. Python must still accept a new record in its original database.

The backup test currently asserts schema 24. If Python changes the schema, check the new archive layout, migration and restored data before updating that assertion. Keep a regression case for older backups.

```powershell
$env:OW_QT_SOURCE = (Resolve-Path ..\whisper_local).Path
$env:OW_QT_PYTHON = (Resolve-Path ..\whisper_local\.venv\Scripts\python.exe).Path
cargo test --locked -p openwhisper-app --test parity_regression -- --ignored --exact original_app_can_write_after_rust_open current_python_backup_is_readable
```

### Remote engine recovery

With the Python environment above, `rust_uploads_to_original_python_host` starts Python's speech service on loopback. It exercises discovery, pairing, a WAV upload, a meeting and an idle model change. It then restarts Python on a different TCP port and changes the advertised Tailscale address. Rust must reconnect without another audio request. Python reads the updated Rust settings to verify the new endpoint, the approval pairing and the local rename.

Dictation, meetings, AI and record transfers share the last working address within a desktop profile. The client tries known addresses first, allowing up to 2.5 seconds per nonfinal connection attempt and 6 seconds by default for the final one. If those addresses fail, it asks nearby OpenWhisper hosts for the paired certificate at most once every 30 seconds. The client verifies the certificate before sending the token, even when another device now owns the old address. A rejection after that check ends the attempt. Only an authenticated host can update its addresses.

While sharing, the Rust host refreshes its LAN address when a client pairs or reconnects. The integration suite simulates a change of Wi-Fi address while a VPN owns the default route. It also checks that a false discovery reply cannot receive a login.

Temporary connection failures schedule retries after 2, 5, 15, 30 and then 60 seconds. Meeting and upload activity defers retries. Quick Record can reconnect during a remote recording. An unresolved certificate mismatch or a rejected credential requires attention. Reconnecting never replays audio. The `remote_ai` suite covers forgetting a host during a retry.

```powershell
cargo test -p ow-remote
cargo test -p openwhisper-app --test parity_regression rust_uploads_to_original_python_host -- --ignored
```

### Remote recording reservations

Quick Record asks a paired speech host to reserve a take while the microphone opens, even when Live preview is off. Audio waits for the reply. Older hosts that omit `recording_activity` still accept dictation. If a host refuses the take, capture continues locally and Stop keeps the WAV for **Retry transcription** in History. Cancel releases the reservation, including when the reply arrives late.

During a disconnect, a Rust host defers updates for 15 seconds. The same paired device can resume the reservation with the same recording ID. If the link is still down when ordinary dictation stops, the client tries to reconnect up to three times within 12 seconds before sending the final request. A result recovered this way stays in History for copying. A lost reply, a decoder error or a connection change never causes Rust to replay a submitted request.

When a host explicitly replies `busy` before starting work, the client keeps the encoded audio and tries again on the same connection with a new request ID. The wait begins at one second and grows by a factor of 1.5, honoring a longer host hint up to five seconds per wait. The client waits for up to 90 seconds in total. This applies to both full recordings and live stream batches. Quick Record shows when the host is busy. You can cancel throughout transcription.

Quick Record and Settings show speech traffic on the connection line. The result from a button or hotkey includes the transcription time and host name. The network estimate excludes waits for a busy engine and appears only if the host timed every successful request in the final pass. Hover over the summary to see the recording size and AI cleanup time when available. These timings are transient.

Pressing **Num −** during a remote decode stops the client from waiting for that request. The host may still finish the work. The client ignores the late reply and keeps the connection for the next take.

The first command runs the desktop test against a Rust host. With the Python environment configured as above, `--include-ignored` adds a Python SpeechHost on loopback with a delayed first reply, an engine change during the next recording, two busy replies before one successful decode, a canceled decode and an older host capability set. The peer verifies that the next dictation uses the same connection as the canceled one. It then makes the Python host return `engine_reloading` before decoding. The Rust client reconnects to the same paired host, reclaims that recording and saves the result to History. The test enables both paste and copy, then checks that neither occurs on recovery. Both tests use scripted microphone input.

```powershell
cargo test -p openwhisper-app --test parity_regression remote_recording
cargo test -p openwhisper-app --test parity_regression remote_recording -- --include-ignored
cargo test -p ow-remote --test integration recording
```

### Live dictation on a paired engine

Quick Record uses the paired host’s native stream when the host advertises support and the selected model is Parakeet Unified or Nemotron. Rust sends 750 ms of audio at a time, then flushes the remaining audio on stop. Models that support only periodic previews keep using overlapping windows. The host runs its own local engine. A reconnect cannot resume a partially delivered recording on a new socket. The two-way Python test refuses the third batch once, then checks the number of accepted batches, text at every revision and any word timestamps.

Each authenticated connection owns up to eight open streams. Stop, cancel and disconnect release the decoder. Nemotron can handle separate inputs. Unified has a single active decoder, so a new stream or an offline job can interrupt its preview. The client uses a normal final transcription for Nemotron, short recordings and incomplete streams. For Unified it can save the confirmed final text directly when the same engine heard at least 30 seconds of recording with no lost samples and its reported duration agrees within 100 ms.

Run these checks with the WAV, expected phrase and Unified paths from [Native offline recognition](#native-offline-recognition). Use a clip longer than 30 seconds with the phrase near the beginning. The desktop test sends the WAV in real time to a paired Rust host on loopback and checks that history contains one result with no second decode.

```powershell
cargo test -p ow-remote --lib --test integration stream
cargo test -p openwhisper-app --test local_dictation remote_unified_cpu -- --ignored --nocapture
```

For the two-way tests, use the Python paths from [Python backup compatibility](#python-backup-compatibility). Run Unified first with the bundled `transcribe-native` directory and its sibling `transcribe_cpp` Python package, then switch to Nemotron. The Python client sends the same audio to Rust that the Rust client sends to Python. A second, silent Nemotron stream exercises isolation and cancellation. The check includes the final empty audio request because it can return all the word times.

```powershell
$env:OPENWHISPER_RUNTIME_DIR = 'D:\fixtures\asr-transcribe\transcribe-native'
cargo test -p openwhisper-app --test local_dictation remote_unified_matches_python -- --ignored --nocapture
$env:OPENWHISPER_RUNTIME_DIR = 'D:\fixtures\asr-nvidia-cpu'
$env:OW_PARAKEET_MODEL = 'D:\fixtures\nemotron-3.5-asr-streaming-0.6b.q8_0.gguf'
cargo test -p openwhisper-app --test local_dictation remote_nemotron -- --ignored --nocapture
cargo test -p openwhisper-app --test local_dictation nemotron_cpu_matches_python_stream_and_offline -- --ignored --nocapture
```

The last test also checks local recognition. It repeats the clip around 1.5 seconds of silence. For the final transcript, the Python reference uses `LocalSpeechBackend.decode_window` so both apps split long audio at quiet points and join the results. Calling the native recognizer on the entire recording in one go can change capitalization and punctuation.

The Windows CPU checks matched all 19 revisions for each model, including the final duration for Unified and all 33 timed words for Nemotron. Unified saved a 33.9-second recording without repeating the full decode. These checks used temporary profiles and loopback TLS. They do not measure a physical microphone or network latency between computers.

### Pair over Tailscale

With an existing OpenWhisper host sharing on the network, the optional check below runs the regular Nearby search over LAN and Tailscale. It reads a live Tailscale status snapshot for this test only. It prints counts and connection state, skips the deeper LAN search and never pairs or sends audio.

```powershell
cargo test -p openwhisper-app --test discover_existing -- --ignored --nocapture
```

Under **Settings → Remote engine → Share this computer → Connection**, a computer signed in to a personal Tailscale account offers **Pair my Tailscale computers without a code**. This follows Python’s saved `remote_host_tailscale_trust` setting, on by default. Sharing itself must also be on. Turning trust off cancels pending ownership checks. Existing pairings continue to work until removed.

The host asks the local Tailscale CLI for status and ownership. It checks both socket addresses, rejects tagged identities and requires the same account. A LAN address alone cannot authorize a device. Other computers can still request approval or enter a pairing code. Settings only receives local Tailscale details. The public host probe advertises a yes/no pairing flag.

The TLS tests use simulated Tailscale addresses and ownership. The Python tests verify that each app can read the other’s pairing offer and fallback address, and that a Python client on loopback still needs a code or approval. Pairing and network changes between physical Tailscale devices remain to be verified.

```powershell
cargo test -p ow-remote tailscale
cargo test -p openwhisper-app --test remote_ai tailscale
```

### Choose where each job runs

Settings → Remote engine groups dictation, meetings and the AI jobs offered by the paired host. **Send all** moves only the listed jobs. Each change checks the paired computer’s identity. The engine picker and Quick Record remember the last dictation backend. Switching an AI job back restores its previous provider and whether it was on. If a service disappears after a successful check, a job that still uses it stays visible until you move it back. A failed connection check preserves the last list for that computer.

Python hosts report sharing and readiness separately. An enabled service with an unavailable provider stays visible for manual selection. **Send ready jobs** skips it and any speech engine explicitly marked unavailable. Older hosts without availability metadata still work. Speaker ID and meeting notes have independent offers. When the host offers only one, the row names it. If the offer changes during a move, review the refreshed list before trying again. The client checks the specific capability before sending voice samples or notes.

Renewing a pairing with the same host preserves its jobs. Forgetting the host, switching to a different host identity or restoring a backup clears the old meeting destination and restores the previous AI choices. This includes disabled features that still have a remote provider selected. Returning an AI job works offline. A batch updates the individual settings and their saved providers together, without converting the whole settings document for every job.

Three behaviors follow [the port contracts](port/differences.md) in areas a10, a17, a18 and a25.

- Dictation and meeting speech have independent destinations. Selecting a computer for meetings pins that choice. A separate prompt names the host and model before each live meeting, including starts from a shortcut or the tray. A reconnect checks the model again. Canceling the prompt leaves capture off.
- Choose the individual records to copy. Sending all jobs leaves existing and future record storage alone.
- The host can grant a named computer a 15-minute read-only MCP session. It keeps its access token and configuration.

The sharing tab lists paired computers and shows their connection state. Closing a pairing code ends the active invite too. Search for **Connection port** to open the port editor. Stop sharing before changing the listening port. Storage folders, quotas and recovery are available under Host Mode.

The integration tests use temporary profiles, loopback TLS, simulated audio and an in-memory credential store. The Python host check uses its original AI service metadata, including a shared cleanup provider that cannot run and a host offering speaker ID alone. The browser exercise uses preview data and checks the client, host, invite, grants and search at five widths from 420 to 1315 pixels. It verifies which jobs move when only some services are ready.

```powershell
cargo test -p ow-core host_jobs
cargo test -p openwhisper-app --test remote_ai
npm run ui:build
node tools/parity/remote_routes.cjs --screenshots
```

### Manage speech models on a paired computer

In **Quick Record → Change → Remote computer** or **Settings → Voice model**, a paired client can select a model already available on the host. Use the host controls to change device or language, or to switch between **Clean** and **Verbatim** on supported Cohere hosts. These defaults affect everyone using the host. The client’s own dictation language stays separate. The device preference can be Auto while the engine runs on CPU. Python Whisper hosts may also offer precision choices. A Rust host manages precision itself.

For downloads and runtime installation, enable **Manage models** on the host under **Remote engine → Share this computer**. On a paired client, open the paired computer’s menu and choose **Manage host models**. The same page is under **Models & engines**. Use the computer buttons at the top to switch between local and host files.

- **By Model** groups the host’s speech models by family. **By Engine** shows which models share a runtime. Expand a row to check CPU or GPU availability and install or update the matching runtime. Some changes require restarting the host.
- A model download uses the host’s network, disk and download policy. With **Ask before downloading**, download the model directly on the host. Closing the client page leaves accepted transfers running. Reopening it reads the latest progress.
- **Use on host** changes the shared speech engine for everyone using that computer. The client asks before making the change. After a lost reply, refresh to check the result. Rust never automatically resends a model change.
- A Rust host advertises its published runtimes for that platform. The GPU choice uses Vulkan for transcribe.cpp. NeMo follows the card, platform and available runtime. On Windows and Linux the app checks NVIDIA’s driver once per process. A Python host supplies its own runtime choices.

Opening the controls reads the paired host’s current choices. The client checks the pairing, engine and options again before each change. Changing language or style on the same device updates the loaded decoder on its speech thread. A device change may reload the model. If a response is lost, use **Refresh** to check the result.

The tests use temporary profiles and loopback TLS. The original Python host test runs its real catalog with simulated hardware and transfers. The Python client test pairs with a Rust desktop host, reads the catalog and checks that an uncached model cannot bypass the host’s download policy. Both directions of the Python interop test include engine changes with model management disabled. The browser test exercises model, device and language selection, both directions of the computer switch, confirmation, cancellation and progress with synthetic data. It does not install a runtime on a physical second computer.

```powershell
cargo test -p ow-engine worker_applies_defaults
cargo test -p ow-remote --lib controls::tests
cargo test -p openwhisper-app --test remote_ai paired_controls
cargo test -p ow-remote --lib models::tests
cargo test -p openwhisper-app --test remote_ai model_catalog
# Set OW_QT_SOURCE and OW_QT_PYTHON as in the Python backup checks.
cargo test -p openwhisper-app --test parity_regression model_catalog -- --ignored
npm run ui:build
node tools/parity/host_models.cjs --screenshots
```

### Settings at smaller window sizes

Below 800 logical pixels at normal text size, the sidebar becomes a page selector in the header. The threshold follows the text size. Models & engines also uses that menu below 940 pixels to leave room for the catalog. Ctrl+F opens search when the sidebar is hidden. Escape closes search first.

The browser exercise above checks the active page and an unfinished address across width and text size changes. Run `node tools/parity/studio_smoke.cjs --scaled` for the full Settings page traversal.

### First meeting setup

The first Start Meeting request from the studio, tray or meeting shortcut opens **Set up Meeting Mode**. Choose **Meeting setup** in the studio to repeat the checks. Setup inspects the selected meeting engine, including a pinned paired host, and checks the speaker identification files. Downloads start only after you choose **Download missing files**. Closing setup during a download lets the current file finish in the background.

Choose **Check audio** and speak into the microphone. The app keeps that microphone open while it checks the default output, which helps Bluetooth headsets stay in call mode. It starts playback in silence, opens system capture and then plays a short tone. Each check allows six seconds. Only the meter readings and results reach the window. The checks discard test audio. Turning system capture off skips the tone and checks just the microphone. Only successful checks for both inputs and the required files mark setup complete. Sending live audio to a paired host and turning on AI insights still require separate approval for each meeting.

If local speech files are missing, **Start without live transcription** saves the audio locally. Install the files and use **Recover** to create a transcript. The app requires the selected paired engine to be available when meetings use remote transcription.

The following checks use fake devices, temporary profiles and a local test host. The browser exercise checks the introduction, dismissing setup mid-check, microphone-only mode, the two meters, first-start consent and meeting completion at four sizes.

```powershell
cargo test -p ow-audio --lib meeting::setup
cargo test -p openwhisper-app --test meetings meeting_setup
cargo test -p openwhisper-app --test meetings record_without_live_transcription
cargo test -p openwhisper-app --test remote_ai meetings_use_a_separate_host
node tools/parity/studio_smoke.cjs --meeting-finish --screenshots
```

### Walkthrough delivery and recording safeguards

This comparison started at Rust `499a051` against the clean Python working tree at `59407954` (2.9.25). See Python `ui_qt/widgets/walkthrough_ready.py`, `walkthrough_send.py`, `walkthrough_panel.py` and `services/runtime/walkthrough.py`.

- Review and Library offer screenshot copy and direct handoff. Check a selected older version and unsaved changes. T3 Code lists up to eight recent threads with a 15-second cache. Open the list, select a project or installed agent and check the saved version. Tests simulate command replies, agent dispatch and clipboard targets.
- Finish from the floating panel while another app has focus. A card should show the current guide and paste status. Watch for late responses after a new guide replaces it. Hover holds the card open. Leaving shortens the timeout from 14 seconds to four. Select the reference to copy it, then open the saved file, choose another format, or use Review. Check copy-only file drags from the completion card on Windows, macOS and X11. Wayland suppresses the floating card.
- The browser checks cover normal and enlarged text, failed copy and write-up, menu resizing, delayed responses, and restoring a resumed draft after Discard. The simulated desktop bridge also checks the current capture mode and the four panel scales from 100% to 200%. Real focus, drag targets, clipboard formats and signed-in agent sessions require separate desktop checks.

```powershell
cargo test -p ow-automation --lib actions::t3_code
cargo test -p ow-platform --lib -- clipboard::image file_drag
cargo test -p openwhisper-app --test controller_e2e unavailable_walkthrough_auto_mode
cargo test -p openwhisper-app --test parity_regression -- walkthrough_card walkthrough_agent_mode
npm run ui:build
node tools/parity/studio_smoke.cjs --walkthrough-ready --screenshots
node tools/parity/walkthrough_windows.cjs --screenshots
node tools/parity/studio_smoke.cjs --screenshots
```

### Walkthrough writing and generated guides

The Windows comparison started at Rust `076ffbb` against the clean Python working tree at `59407954` (2.9.25). The integrated Rust checks include `18a0973`. Reference paths include `services/runtime/transcription.py`, `services/runtime/walkthrough.py`, `services/walkthrough/library.py` and `ui_qt/widgets/walkthrough_review.py`.

- Stop automatic writing after saving the spoken guide. The controller keeps the spoken version and finishes normal delivery. Retry from Review and Library. A stop for an old request cannot cancel the new one. The shortcut test presses a simulated keypad minus twice while dictation and an automatic writer are active. Dictation stops first.
- The paired-host tests stop a staged upload or a running writer. A pairing change must send cleanup to the original host. No signed-in agent or physical network is needed for these tests.
- Review the generated guide, move an image with its words using the pointer and keyboard, open the full-size preview, switch to Markdown and back, and reopen the saved version. The browser checks use 1216 and 650 logical pixels with 100% and 130% text. Rust and TypeScript share the Markdown examples in `crates/ow-walkthrough/tests/fixtures/writeup_rows.json`.

```powershell
cargo test -p openwhisper-app --test parity_regression walkthrough_writing
cargo test -p ow-remote --test ai
cargo test -p ow-walkthrough --test storage_library_and_exports
npm run ui:build
node tools/parity/studio_smoke.cjs --walkthrough-writing --screenshots
node tools/parity/walkthrough_windows.cjs --screenshots
node tools/parity/studio_smoke.cjs --screenshots
```

### Dictation privacy, actions, live notes and remote recovery

The same comparison checked Python `services/application_controller.py`, `services/runtime/hotkeys.py`, `services/actions/routing.py`, `services/actions/runtime.py`, `services/audio/recorder.py`, `meeting/engine.py` and `services/remote_asr/host.py`.

- A simulated microphone remains private while starting, recording and capturing the final frames of a private dictation. It resumes for the meeting after stop, cancel and capture failure. Plain dictation in a matching app makes no cleanup request. An explicit profile still runs.
- An imported profile, transform or action cannot override a standard key. Route by voice checks its setup before opening capture. Cancel dismisses an action approval and interrupts a waiting Quick answer without copying a fallback. Test process trees, remote agents and late webhook replies separately with controlled external applications.
- The meeting test adds three notes, changes the host title and refreshes the summary. It verifies saved edits after reopening. Browser checks enter three notes and verify all three appear once at four display sizes. The compact layout leaves the Add button unobstructed.
- A loopback server waits 550 ms before responding to the secure handshake. Direct discovery retains a 400 ms TCP cutoff within its two-second probe budget. The saved-dictation test limits retry to an explicit refusal before decoding, excludes commands and actions, and rejects a changed pairing. See the Python peer check above for the end-to-end delivery assertions.
- At 1280 by 672 logical pixels the side-by-side comparison placed the record button, upload area and right pane at the same bounds as Python. The engine and device panels differed by at most two logical pixels. The comparison uses a simulated host, offscreen Qt and Chromium. Native scaling and real network discovery still require separate checks.

```powershell
cargo test -p openwhisper-app --test meetings --test routing_and_profiles --test shell_parity_e2e
cargo test -p ow-automation --test actions_and_routing
cargo test -p ow-remote --lib nearby
cargo test -p ow-remote --test integration streams
cargo test -p openwhisper-app --test parity_regression remote_recording_on_python -- --ignored
node tools/parity/studio_smoke.cjs --meeting-finish --screenshots
node tools/parity/studio_smoke.cjs --compare-python --screenshots
```

### Checking saved documents, paired engines and updates

On Windows, compare Rust `481118c` and later with Python `59407954` using temporary profiles. The reference paths include `ui_qt/widgets/walkthrough_send.py`, `services/remote_asr/host.py` and `services/update/app_update.py`.

- In Review, edit a guide or an older write-up. Copy and Redo save first. A failed save keeps the changes in the editor. Open PDF, Open Word document and Show in folder act on the selected saved version. Verify the toolbar in the browser at 1216 and 650 pixels. The Rust tests resolve the file without starting a viewer.
- Check the paired host statistics capability with and without an available statistics service. Change the engine during setup and verify the stale connection closes. Fill the queue and disconnect a waiting client. Its reservation should be released before the next request.
- With a configured update feed, allow eight seconds for the first automatic check. Check again after four hours on success and wait at least one hour after failure. Restarting bypasses the success interval and preserves the failure interval. A build without a feed starts no timer.

```powershell
cargo test -p ow-walkthrough --test storage_library_and_exports opening_a_saved_walkthrough
cargo test -p ow-remote --test integration
cargo test -p ow-remote --lib admission_tests
cargo test -p ow-platform --lib updater::schedule
cargo test -p openwhisper-app --test parity_regression -- --ignored --test-threads=1
node tools/parity/studio_smoke.cjs --screenshots
```

The Python comparisons require both peer paths in [the test guide](../tools/parity/README.md#python-peers), the reference dependencies and FFmpeg. The Windows run passed all 12 peer tests including discovery after a port change and uploads in both directions on loopback. A physical network and native document viewers need separate checks.

### Meeting agents, reports and startup

On Windows, compare the changes from Rust `7f0596c` with Python `59407954` (2.9.25). The reference paths are `meeting/engine.py`, `meeting/agent/installed/core.py`, `meeting/custom_report.py`, `meeting/web/api.py` and `ui_qt/widgets/tabbed_content.py`.

- In **Settings → Meeting AI & insights**, choose a coding agent and a different backup. Select separate reasoning levels for the meeting and final report. The automated check uses a missing primary and a simulated Codex model that supports up to High. It checks the actual requests, including the fallback from Extra high to High.
- With simulated speech, decline the backup and check that transcription continues. Approve it in a separate meeting and check that three consecutive failures prompt only one switch. For a late opt-in, inspect both the live and final requests for earlier speech. Closing the meeting while a prompt is pending must invalidate the request.
- Request a custom report after changing the default agent. Verify the saved meeting's agent and model in a fresh approval. Check the heading, body and status after reopening. Empty and failed replies must leave a failed record. A long transcript test reads omitted lines through search and time windows, rejects edits and verifies that access ends when the request finishes.
- With an external assistant, request a report through MCP. The pending ID in the reply must match the `meeting.custom_report_requested` event. Complete it after the meeting ends, reopen the record and reject a duplicate submission.
- Enable notes while audio is still waiting for transcription. Check that a late segment or one spanning approval stays out of both live and final requests. Past-meeting tools must exclude this meeting by ID and by keyword.
- Replace the pairing before starting an approved notes job or while waiting for results. Neither the text nor status and cancellation requests can move to the replacement. A change to the same host's name or address is allowed.
- Open two stores for one saved meeting. Request a report in the first. The second must reject a competing request. Edit the topic and complete the meeting before the writer responds. The topic and end time must survive. Delete another pending request and check that a late result or failure cannot recreate it.
- Reopen after choosing Walkthrough or Meeting Mode. The saved identifiers are 3 and 2. Quick Record uses 0 and handles old Upload selections. The browser test also simulates the Linux preview notice. An explicit navigation command should open its requested mode.

```powershell
cargo test -p openwhisper-app --test meetings --test controller_e2e --test parity_vectors
cargo test -p ow-meeting --lib intel::reports
cargo test -p ow-meeting --test parity_vectors archived_report_writers
cargo test -p ow-meeting --test agent_and_intel shared_recall
cargo test -p ow-remote --test ai meeting_
npm run ui:build
node tools/parity/studio_smoke.cjs --meeting-agent --scaled --screenshots
node tools/parity/studio_smoke.cjs --startup
```

The desktop tests use fake speech, credentials and agent replies. Browser checks cover the layout at 1216 × 740, 650 × 660, 1024 × 640 and 900 × 610. Real provider accounts, the OpenCode subprocess handshake on Unix and physical devices require separate checks.

### Live meeting audio and device changes

During a meeting, the desktop checks each enabled input once a second. If a microphone stops delivering blocks, the app tries the next microphone in the saved order, then the system default and other available inputs. A microphone gets four seconds to send its first block and three seconds between subsequent blocks. Silent microphone blocks count as delivery. A quiet Windows output can stop sending packets while the device is healthy. The desktop follows the default output and follows the default microphone when no preference is set. Microphone-only meetings keep system capture off.

The desktop and the browser display capture warnings as they change. The browser host can open **Audio check** and choose **Check microphone** or **Check system audio**. Speak or play meeting audio for five seconds. The check allows two additional seconds for status updates. It uses the current meeting streams and can detect a fresh signal. The host still needs to confirm which device produced it. Changing devices clears the previous result. Guests receive status without device names or raw levels.

A simulated microphone disconnect verifies fallback to another device and checks that private dictation stays silent. Another test inserts a two-second gap and an overlapping callback. It checks the resulting WAV samples and transcript timestamps. A full queue reports the dropped count during recording and leaves the remaining audio for recovery. The browser test covers host and guest views, unavailable inputs, device changes, silence, pause and recovery. These tests use simulated devices. Unplugging a physical USB device during a live meeting remains a separate check.

```powershell
cargo test -p ow-audio --lib meeting::tests
cargo test -p openwhisper-app --test parity_regression live_meeting_replaces
cargo test -p openwhisper-app --test meetings meeting_capture_warning
cargo test -p ow-meeting --test transcript_parity browser_follows_late -- --ignored
```

### Long meetings and local recovery

The desktop writes both microphone and system audio before waiting for the recognizer. When recognition falls behind, it reads earlier chunks from disk in order. The long meeting test holds the recognizer on its first request and checks that all 12 chunks reach disk before it is released.

The final pass follows the Python window boundaries. It looks for 700 ms of quiet after 15 seconds and cuts at 25 seconds at the latest. Sample offsets and segment IDs are stable across retries. The tests compare the quiet threshold, split points and IDs with Python, including the time offset of a track that starts late.

An open recording is excluded from recovery and discard. If capture ends with pending chunks or a failed WAV save, the original files stay available for local recovery. A missing track can be rebuilt from its own chunk files with silence between registered timestamps. If only an optional final step fails, the saved meeting remains available for export and the UI marks processing as incomplete. The paired-host test selects remote dictation and checks that saved-audio recovery and retry make zero requests to that host.

### Finishing a meeting

End stops the meeting clock and drains the remaining audio. The transcript receives each new batch after SQLite commits it. A local worker handles the saved recording even when the user approved a remote engine for live speech. **Continue in the background** becomes available when the speech engine is free. The next recording has its own activity log and remains on screen when the previous report finishes.

**Settings → After the meeting** offers the same optional word-count check as Python. It is off by default. With it enabled, a final pass or retry containing fewer than 80% of the original words keeps the original transcript and shows both counts. An empty result never replaces existing speech.

Reopening the meeting shows which steps ran, failed or were skipped. Retrying a step updates that entry. The optional OpenAI speaker pass requires separate confirmation and accepts only the system audio track. The desktop test uses a fake uploader and checks the saved labels after reopening. The store tests cover undo after new speech arrives and rollback when a human pins a speaker during a retry.

The browser checks use simulated meetings at four window sizes. They cover leaving and reopening Meeting Mode, continuing in the background and starting another recording.

```powershell
cargo test -p ow-meeting --test long_meetings --test capture_asr_diarize
cargo test -p openwhisper-app --test meetings --test remote_ai --test shell_parity_e2e
node tools/parity/studio_smoke.cjs --meeting-finish --screenshots
node tools/parity/studio_smoke.cjs --meeting-recovery --screenshots
cargo test --release --locked -p ow-meeting --test long_meetings recover_two_hours_of_dual_channel_pcm -- --ignored
```

The opt-in test creates about 880 MiB of temporary PCM and WAV files. It recovers two simultaneous two-hour tracks at 16 kHz, checks all 576 windows and verifies the last timestamp. The Windows test process peaked at about 11 MiB of working memory using a simulated recognizer. This excludes model memory and does not measure live transcription speed. The browser test uses a simulated recovery event and checks both actions and long titles at four window sizes.

### What survives re-transcription

End, retry and recovery match draft lines to the final recording separately for microphone and system audio. The strongest overlaps win first. Each match needs at least 25% overlap, measured as the intersection divided by the union of the time intervals. A manual speaker assignment follows at most one new line. An unmatched line with a manual assignment stays in the transcript. An unpinned speaker label fills a gap when the new pass could not identify anyone.

The same matching pass updates links in decisions, notes, questions, the rolling summary and highlights. If two draft lines merge, a second citation can still follow the merged passage when there is only one possible match. An ambiguous link is dropped. The app clears stale citation checks and removes unsupported proposals while preserving edited, pinned, confirmed and voice-command items, user notes and live notes.

SQLite commits the new transcript, people, cards and saved state together. If the draft changed during the retry, the save fails and the current transcript stays in place. The dashboard receives new lines over the meeting WebSocket. A final batch includes the IDs of removed lines so a revision with the same number of rows still appears. Older speech loads in pages ordered by start time and line ID. A decision's timestamp jumps to the corresponding sentence.

The comparison test runs the Python matching and evidence functions on 100 deterministic cases and compares their output with the Rust meeting store. Set `OW_QT_SOURCE` and `OW_QT_PYTHON` as described below. The optional browser test uses Playwright and Chromium, a temporary database, a fake capture device and a loopback server. Set `OW_DASHBOARD_SCREENSHOTS` to an existing absolute directory to keep screenshots of the live meeting, saved meeting and History.

```powershell
cargo test --locked -p ow-meeting --test transcript_replacement -- --include-ignored
cargo test --locked -p ow-meeting --test transcript_parity
cargo test --locked -p ow-meeting --test transcript_parity browser_follows_late -- --ignored
```

### Live meeting captions

During local capture with a supported Parakeet model, the desktop and browser show unfinished speech separately for **Me** and **Others**. The host can review the latest 50 assistant activities in Notes & Insights. Guests receive neither the activity history nor its updates. Browser speech filters apply to both saved and unfinished lines.

The preview worker checks each channel after a second of new audio and keeps at most eight seconds of context per channel. It favors the input waiting longest, skips silence and gives saved transcription priority. After an attempt it waits at least 100 ms or three times the decode duration, whichever is longer. A full preview queue drops the extra copy of the audio. The original recording still goes to disk. When a paired computer handles meeting transcription, the desktop skips these extra preview requests.

A new browser connection receives the latest draft for each channel. Saving a line clears the matching draft. A late result cannot replace a saved line. Pausing, starting private dictation or ending a meeting cancels outstanding previews. Only committed lines enter the transcript and notes.

The first two tests below use simulated speech and audio. The third runs a local model on a WAV paced in 100 ms blocks, with the environment variables from **Native offline recognition**. Use a WAV longer than three seconds with speech at the start and an expected phrase within the first three seconds. The desktop browser check covers four window sizes and rejects late events from a different meeting.

```powershell
cargo test --locked -p ow-meeting --test transcript_parity live_captions
cargo test --locked -p openwhisper-app --test meetings speculative_local
cargo test --locked -p openwhisper-app --test local_dictation native_meeting_preview_then_commit -- --exact --ignored --nocapture
node tools/parity/studio_smoke.cjs --meeting-finish --screenshots
```

### Browser controls and meeting history

The host can pause, resume or end a live meeting in the browser. The desktop receives the same capture and progress events as it does when the host uses the desktop buttons. Closing the tab during End lets the save continue. If the capture needs recovery, the dashboard directs the host to the desktop.

The guest link expires when capture hands off to finalization. An already connected guest can see the end of that meeting. Custom reports and agent activity stay private to the host. Each WebSocket belongs to one meeting. The desktop keeps the last host link usable for History until another meeting starts or the dashboard server stops.

Opening a saved meeting from the desktop selects it in the browser. History loads 50 meetings at a time, ordered by start time and ID. Search includes transcript text and treats % and _ literally. The optional browser check above opens two separate browser contexts, pauses and resumes, ends a meeting, reloads 552 saved lines and searches a 56-meeting archive. The larger test below inserts a meeting between pages and follows ten empty pages to the only matching decision.

```powershell
cargo test --locked -p openwhisper-app --test meetings dashboard_capture_controls
cargo test --locked -p ow-meeting --test transcript_parity dashboard_pages
```

### Local speaker identification

In **Settings → Voice & speakers**, select **On this computer** and choose **Install locally**. The installer lists missing components and the total download size. With Hugging Face access set to **Ask**, confirming authorizes one model download. **Never connect** and `HF_HUB_OFFLINE` block model downloads. A recording, recovery or retry never starts a download.

The installer verifies the WeSpeaker model and the ONNX Runtime 1.29.0 CPU archive before activation. The runtime catalog covers Windows x64, Linux x64 and ARM64, and macOS ARM64. The model and runtime are separate from the desktop installer. To reuse a local model, set `OPENWHISPER_SPEAKER_MODEL` to an ONNX file or its directory before launch. The Rust profile also recognizes `models/speaker-id/voxceleb_resnet34_LM.onnx` and older named WeSpeaker files.

The microphone remains **Me**. The model groups voices in system audio within each meeting. A paired host can handle live speaker requests if selected. Saved audio uses only the local model, even with a paired host. If unavailable, overlapping labels and manual corrections are retained on re-transcription. **Off** disables model inference. Clustering uses up to 400 recent turns, prioritizes human corrections within a 600-turn limit and summarizes older voices by speaker. This bounds the distance matrix for a long meeting. Undo also restores the affected voice anchors.

The following opt-in tests use synthetic audio and temporary profiles. Set `OPENWHISPER_TEST_ORT_LIB` to the native CPU library and `OPENWHISPER_TEST_WESPEAKER_ONNX` to the model. Leave `OPENWHISPER_SPEAKER_MODEL` unset for the desktop discovery test. Set `OW_QT_SOURCE` and `OW_QT_PYTHON` to the Python checkout and its Python executable. Point `OW_SPEAKER_FIXTURES` at a directory containing the model and the four official archives under their original filenames.

```powershell
cargo test --locked -p ow-platform --lib speaker::tests -- --include-ignored --test-threads=1
cargo test --locked -p ow-engine --lib live_onnx_wespeaker_smoke -- --ignored
cargo test --locked -p ow-meeting --test speaker_runtime -- --include-ignored --nocapture
cargo test --locked -p openwhisper-app --test meetings desktop_discovers_speaker_install -- --ignored
node tools/parity/studio_smoke.cjs --scaled --screenshots
```

On Windows x64, the four synthetic embeddings had cosine similarity above 0.99999 against Python with the same model. The package checks extract each verified archive using a local transfer fixture. These checks do not measure recognition accuracy on a real multi-speaker call or execute the Unix libraries.

## Evidence and remaining checks

On Windows, the same spoken fixture produced the expected sentence on Unified CPU, Unified Vulkan on an RTX 2060, NeMo V3 CPU and a fresh 110M CPU install. A headless browser at 680 × 680 exercised Guided Setup, package selection, recording and cancellation with simulated Tauri events.

The Windows release was also exercised in WebView2 with its own profile. The microphone meter responded. Num * and Num - reached the global hook with Notepad in focus. Cancellation left the document empty. A completed microphone recording produced a history row and an automatic paste of the same length, and the temporary clipboard marker was restored. The microphone captured background speech, so that check only establishes delivery. A separate native capture test read a 16 × 16 desktop region in memory.

An opt-in six-second microphone and default-output test measured a 52.25 ms delay and a 12.5 dB reduction in overall microphone signal during playback on this machine. The measurement includes all sounds in that sample and will vary by room and device. The test starts no playback and reports only frame counts and DSP statistics. Use it only with permission to capture microphone and system audio.

```powershell
cargo test -p ow-audio --lib echo::tests::windows_speaker_bleed_measurement -- --exact --ignored --nocapture
```

On Windows at 150% display scaling, the offscreen 1280 × 672 Quick Record comparison matched Start, upload and the main panel exactly. The engine card was two logical pixels shorter in Rust and the recording options card began two pixels higher. The Windows test also verified all eleven startup animations and the handoff to WebView2 while minimized or hidden. Nearby found one compatible engine on Tailscale in an ordinary search. That check did not pair with it or send audio.

### Dictation delivery and timing

Quick Record keeps a recoverable WAV and provisional row before transcription. It sends the final words before committing the completed History row and updating statistics. A clipboard error still leaves the transcript in History. If the paste shortcut fails while OpenWhisper owns the clipboard, the words stay available for manual paste, including HTML when supported. A later copy takes precedence.

With automatic paste and clipboard restoration enabled, a plain recording can prepare a snapshot after 100 ms. Delivery reuses it only if the clipboard change counter still matches. The 250 ms restore timer checks the marker for that specific paste and runs independently of the next recording. Shutdown also tries to restore a pending clipboard.

The desktop keeps up to 100 numeric samples per metric in `diagnostic-metrics.json` and 50 failure records in `diagnostic-failures.json` under the log directory. The CLI also reads journals from the profile root for compatibility with Python. The writer runs separately and shutdown waits at most 100 ms for it. A forced exit or disk error can lose the most recent samples. Failure records contain only the time, component, category and source line.

- `startup_to_window_s` measures time to native studio visibility. `startup_to_ready_s` includes the first visible React frame. See [Windows startup and first frame](#windows-startup-and-first-frame).
- `stop_to_result_s` measures processing through the final text. The Quick Record transcription duration covers the final speech pass alone.
- `stop_to_paste_s` starts at the Stop request. `result_to_paste_s` starts when text is ready. Both end at successful shortcut dispatch. `clipboard_stage_s` measures clipboard preparation during delivery. Copy-only, failed and canceled jobs contribute no paste samples.
- Other desktop samples cover cancellation, shutdown, context capture, and captured and dropped frames. The reader accepts Python's additional resource and hook measurements. Missing measurements stay absent.

Run the following checks with `OW_QT_PYTHON` and `OW_QT_SOURCE` set as above. They use temporary profiles, simulated audio and an in-memory clipboard. The CLI benchmark also uses a simulated decoder. These checks measure delivery overhead independently of real speech inference or the target application's response.

```powershell
cargo test -p openwhisper-app --test parity_regression -- clipboard final_history_failure diagnostic_timings --nocapture
cargo test -p ow-cli --test cli_tests diagnostics -- --include-ignored
openwhisper-cli --diagnostics report.json
```

Remaining checks include simultaneous speech intelligibility with different speakers and headsets, multi-device playback, long real-time meetings with a loaded model, cloud services and remote pairing across physical computers.

### Review logs before sharing

Help → View Logs opens the most recent day with entries. Ctrl or Cmd selects multiple days and Shift selects a range. Warnings and Errors can be toggled independently. Ctrl+F searches the selected records, F5 or Ctrl+R refreshes, and Ctrl+S opens the export options. The viewer keeps up to 2,000 records and 512 KiB of recent text. A selected row includes its traceback. **Ctrl+C on selected rows copies the original lines without masking.**

Help → Export Logs opens the same export options. Choose the current results, selected days, problems or all retained days. A crash log, when present, can be included or reviewed separately. **Check, then copy or save** freezes the full selection. It excludes entries written after review started. Copy and Save use the same revision, even when the preview is shortened or only marked entries are visible.

The local scan looks for credentials, account names, files, computers, microphones, speakers, email and network addresses. It hides detected details by default. Add project names or other words to the review as needed. The scanner can miss private details. Check the result in **Whole file** before sharing. **Show all** preserves the original bytes when saving, including Windows line endings and invalid UTF-8. The native file dialog refuses to replace the source logs.

The reference test compares synthetic records with `services/system/log_privacy.py` in Python. The browser test uses the Rust reader and a temporary directory. The opt-in WebView2 test exercises the native commands through a hidden window with a fake clipboard and file chooser.

```powershell
$env:OW_QT_SOURCE = (Resolve-Path ..\whisper_local).Path
$env:OW_QT_PYTHON = (Resolve-Path ..\whisper_local\.venv\Scripts\python.exe).Path
cargo test -p ow-platform --test log_sharing -- --include-ignored
cargo build -p ow-platform --example log_review_fixture
npm run ui:build
node tools/parity/logs_windows.cjs --screenshots
$env:WEBVIEW2_USER_DATA_FOLDER = Join-Path $PWD 'target\ui-check\isolated-logs'
cargo test -p openwhisper-app --features tauri/custom-protocol --test logs_windows -- --ignored
```

## Connecting a meeting assistant

In Meeting Mode, **My own agent** offers **Copy prompt** and **Allow writes** before and during recording. Choosing a note taker is independent of granting access. Starting a local session requires confirmation. The dialog lists the address, permissions and whether the prompt will include the access token. Later copies omit connection details unless requested. Turning off writes leaves live event access unchanged. Permissions persist, but the listener stops when OpenWhisper exits. Paired MCP sessions remain read-only.

Settings → API & MCP uses the running local listener for the setup prompt, Claude Code command, Cursor JSON and ChatGPT configuration. Previews mask the token. The native app copies the credential directly to the clipboard when requested. Host Mode uses the same local setup prompt.

```powershell
cargo test -p openwhisper-app --test meetings
node tools/parity/studio_smoke.cjs --meeting-agent --scaled --screenshots
```

The native tests run a local MCP listener and use a fake clipboard and meeting. They verify authentication and immediate write revocation, stale addresses, port conflicts, failed saves and clipboard failures. The focused browser test exercises the confirmation dialog, note taker selection, masked previews, copy actions and port changes. The full studio test also checks Host Mode and dashboard sharing.
