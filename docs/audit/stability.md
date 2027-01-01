# Stability checks against OpenWhisper 2.9.26

The Linux comparison used RustyWhisper 0.1.0-alpha.2 at `d8b6ab5d54bf7f2136cf0be4477120c4c656a7bf` plus the changes here and a clean [OpenWhisper checkout](https://github.com/Knuckles92/OpenWhisper/tree/fefdef76f94efbe6bde4d3196e68c0001513a7a6). The environment was Debian 13 x86-64 with Rust 1.100.1, Python 3.12.14 and Node 24.22.3. Tests used temporary profiles, synthetic recordings, loopback peers and offscreen Qt. Development dependencies were built without optimization. These results do not measure release performance.

## Reproduced failures

| Workflow | Before the change | Regression check |
| --- | --- | --- |
| Export all history | Python returned all 1,001 local rows. The desktop controller requested a page of 1,000, silently omitting the oldest row. | `history_archive_and_export_do_not_stop_at_the_sidebar_limit` checks tied timestamps, selected IDs and an empty selection. Full export includes archived local records. The Rune calendar and export picker show unarchived local and paired records, including annotations past the first 1,000. Each reads its history rows with one SELECT so concurrent inserts cannot shift page boundaries. |
| Recover an interrupted meeting | A nonempty partial PCM won over saved chunks. A 16 kHz example with a two-second gap yielded 56,000 samples in Rust versus 64,000 in Python. A short PCM could also overwrite a longer WAV. | `capture_asr_diarize` checks that the recovered track has all 64,000 samples. Capture and reconstruction use the same 120 ms tolerance for timestamp jitter. A missing or truncated chunk leaves recovery pending when there is no complete track. A separate intact channel can recover without its backup chunks. |
| Cancel during text filtering | Python stopped waiting during both cleanup stages. Rust could keep waiting and send the words to another filter. It also gave saved filters and leased filters separate time limits before cleanup. | `cancel_interrupts_a_filter_and_does_not_send_words_to_the_next_filter` exercises the controller. `saved_and_leased_filters_share_one_budget_per_stage` and `looking_for_python_cannot_outlive_the_filter_budget` check the shared time limit and interpreter discovery. Cancellation cannot recall a request already sent. |
| Import the progress preference | Python exposed `show_transcription_progress`, enabled by default. Rust had no corresponding control in the MCP catalog. | `imported_progress_choice_controls_dictation_and_upload_without_hiding_stages` and `decode_positions_only_update_a_live_transcription` cover the preference, split notifications and cancellation. Rune displays percentages when the engine reports a position. |

## Additional coverage

The Linux workspace passed 1,561 tests with zero failures and 79 ignored by default. Of those 79, 41 passed separately, bringing the total to 1,602 distinct Rust tests. The other 38 were not run. Formatting and Clippy passed across the workspace with warnings denied.

- Four walkthrough timing tests failed under load while encoding synthetic full-screen images. Six audio and writer tests now use a 64 × 48 region. They passed six consecutive runs with four test threads. Production timeouts are unchanged.
- Rune verified its bundled UI. Both desktop and CLI self-tests passed. The desktop command completed 100 synthetic dictation cycles, checked cancellation and restart, restored the fake clipboard, reopened the database, recovered an interrupted recording and restored a backup while preserving prior data. The restart covered services and storage within one process.
- The 26 Python comparisons passed across `parity_regression` (15), `remote_records_interop` (3), `python_usage` (2), `python_exports` (2), `transcript_replacement`, `log_sharing`, `ai` and `cli_tests`. These cover real Python writers and readers, a two-hour interrupted spool, remote uploads in both directions, backup and database exchange, model catalogs and cancellation after a pairing change. The record transfer fixture now injects a synthetic screen even when pairing settings are persisted. The previous test requested a real display while creating a walkthrough and failed on headless Linux.
- The real CPU worker transcribed the synthetic WAV through the desktop controller with simulated keys and clipboard. `native_media` decoded all 16 supported input formats and checked text, JSON, SRT and VTT output. Separate tests recovered two hours of dual-channel PCM, edited a four-hour imported meeting using the Tauri test runtime, and reimported mixed-language PDFs.
- Native checks used the verified Linux NeMo 0.1.0 and transcribe.cpp 0.6.0 packages, a private session bus, FFmpeg and a generated WAV larger than 256 MiB. The dashboard exercised late audio, equal-length replacement and guest edits on loopback. The history concurrency probe inserted 20,000 rows and completed 15 saves during searches. Median save time was 31 ms and the maximum was 693 ms while other checks ran.
- The legacy frontend passed 335 tests in 65 files and the production build. Headless Chromium exercised ten scenarios with synthetic IPC data. The checks now distinguish the initial render from the delayed Settings preload and hold simulated jobs pending while checking cancellation or background work. The browser fixture and PDF round trip use the current product name. The profile import still refers to OpenWhisper.
- All 68 Python parity and performance tooling tests passed. Both names for the C++ evidence field are accepted, and the current C++ differences report was reproduced byte for byte.

## How to repeat the comparison

Set `OW_QT_SOURCE` and `OW_QT_PYTHON` to the Python checkout and its interpreter as in the [parity test guide](../../tools/parity/README.md). Use `QT_QPA_PLATFORM=offscreen` on a headless machine. Leave `HF_HUB_OFFLINE` unset for the consent test. With the offline override enabled the app correctly returned `offline` before it could reach `consent_required`. The historical tooling tests use OpenWhisper `768b559e` for fixture provenance and OpenWhisper_CPP `c5d91450` for the C++ evidence.

```sh
cargo test --locked --workspace --no-fail-fast
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
target/debug/openwhisper --verify-bundled-ui
target/debug/openwhisper --self-test
target/debug/openwhisper-cli --self-test
target/debug/openwhisper --workflow-smoke 100
npm --prefix ui test
npm run ui:build
python tools/parity/current_source.py
python tools/parity/automation_contract.py
python -m pytest -q tools/parity/tests tools/perf/tests
node tools/parity/reader_pdf.cjs --require-text
for scenario in profile-import busy-quit record-once meeting-recovery meeting-finish history-version hooks uploads startup text-endpoints
do
  node tools/parity/studio_smoke.cjs "--$scenario"
done
```

Run the 26 Python peer checks separately. The two-hour spool test needs approximately 3 GiB of temporary space.

```sh
cargo test --locked --workspace \
  --test parity_regression --test remote_records_interop --test python_usage \
  --test python_exports --test transcript_replacement --test log_sharing \
  --test ai --test cli_tests -- --ignored --test-threads=1
```

The Python reference passed 247 tests across `test_automation_hooks_filters`, `test_automation_hooks_pipeline`, `test_example_pause_paragraphs`, `test_example_drop_invented_endings`, `test_history_export`, `test_backup`, `test_meeting_spool`, `test_meeting_recovery`, `test_remote_routes`, `test_stats_features` and `test_transcription_position`. The seven PowerShell cases ran separately with `pwsh`. The source audit covered 232 settings. The automation comparison checked 63 preferences and 99 MCP tools, among other contracts.

For a controlled speech comparison, both Python's `services.local_asr.transcribe_engine.TranscribeRecognizer` and the Rust CLI used transcribe.cpp 0.6.0 on CPU with the same pinned `tiny.en` Q8_0 GGUF. FFmpeg's Flite `slt` voice produced a 94,880-sample mono PCM16 WAV at 16 kHz with 250 ms of leading and 450 ms of trailing silence. The two sentences were “The quick brown fox jumps over the lazy dog. We will meet at the office tomorrow morning.” Both decoders produced identical text with a comma between clauses and one segment from 0.00 to 5.32 seconds. This checks a single shared runtime and input. The Python recognizer was called directly, bypassing its model picker.

## Remaining differences

- The preference can be imported or set through authorized MCP writes. The [Windows Rune follow-up](rune.md#windows-follow-up) added a dedicated switch in Appearance. The legacy React shell retains its stage indicator and does not display the dictation percentage.
- Python's `services/automation/filters.py` can send `segments`, `words` and available recognition scores before cleanup. It keeps timings through whitespace edits and drops them after wording changes. Rust passes plain text and context. Filters that insert paragraphs from pauses or use Whisper scores still lack that input.
- This pass does not establish physical microphone or system audio behavior, global shortcuts, paste into another app, real tray shutdown, GPU inference, or Windows and macOS integration. See [outstanding checks](../PARITY.md#what-still-needs-evidence).
