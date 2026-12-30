# Large imported meeting reader

## Non-modal reader windows

The Python viewer in `ui_qt/dialogs/transcript_viewer_dialog.py` reuses a window and retains its geometry for the session. The [Tauri bridge](../../src-tauri/src/reader_window.rs) opens an independent, resizable 940 × 760 window with a 560 × 440 minimum each time. Each window starts at the default size so opening a second document leaves an existing reader and its unsaved edits intact. The active page and the raw or corrected text selection carry over when opening a reader.

Only the main window can call `open_reader_window`. A reader loads `index.html?window=reader` and calls `read_reader_window` without a target identifier. Tauri supplies the caller's window label. The bridge holds the document in memory for repeated reads and keeps transcript content out of files and URLs. Creation failure and destruction release the snapshot. Cancelling a close while editing leaves the snapshot available. Reader events bypass the main window's tray and geometry handlers.

The mock runtime tests exercise both commands, two simultaneous readers, forged labels, repeated reads, selection state, simulated destruction and a failed window build. They use no native windows. Physical window behavior and tray interaction still require a desktop check.

```powershell
cargo test --locked --offline -p openwhisper-app --lib -- reader_window::
```

## Controller and storage

Five independent runs passed on Windows x64 using the Rust debug test profile. The median first read, including JSON serialization, was **38.6 ms**. Changing every line and speaker assignment, then returning the complete saved meeting, took **328.3 ms**. A new controller and SQLite connection reopened the edited record in **48.7 ms**.

The [fixture](../../src-tauri/tests/large_meeting_reader/fixture.rs) creates a temporary SQLite file using the relevant Python v24 tables from `services/storage/models.py` at `59407954`. It contains four hours of synthetic speech, 7,200 two-second turns, eight speakers, a term correction, two topics, a decision, a deadline, a timestamped note and a custom report. The source file is 1,073,152 bytes, including the 2,107-byte Python state document. This tests a finished transcript without a recording or an external assistant.

The [controller test](../../src-tauri/tests/large_meeting_reader.rs) stages the profile with `AppController::import_openwhisper_data`, applies the pending restore and opens the migrated database with the desktop controller and simulated devices. It verifies the original database stayed byte-for-byte unchanged. It then reads the transcript and report, changes the title and notes, renames a speaker, adds another and sends all 7,200 corrected turns in a single `readerEdit` patch. Reusing the old revision must fail. The test closes the SQLite connection, creates another controller and compares the reopened turns, speakers, title, revision and notes with the saved response. Both reads check that the imported report, deadline and captured notes survived.

The reference paths are `services/runtime/meeting.py` (`read_meeting_document` and `save_meeting_editor`), `ui_qt/dialogs/transcript_viewer_dialog.py` and `ui_qt/dialogs/meeting_editor.py`. Rust uses `AppController::get_meeting_detail`, `AppController::update_meeting`, `ow-meeting/src/state/reader.rs` and the SQLite transaction in `ow-db/src/meetings.rs`.

### Measurements

| Operation | Median, ms | Range, ms |
| --- | ---: | ---: |
| Stage the one-way import | 241.9 | 198.3–441.2 |
| Apply the restore and open the profile | 49.2 | 46.4–69.4 |
| First controller read | 20.8 | 16.7–24.6 |
| First read including the 1,362,687-byte response | 38.6 | 34.3–44.9 |
| Decode the 432,200-byte edit payload | 3.2 | 3.0–4.3 |
| Update and reread the entire document | 301.0 | 280.1–364.0 |
| Save including request decoding and the 1,318,907-byte response | 328.3 | 299.9–394.6 |
| Close, restart and reread | 48.7 | 44.0–63.5 |

Each invocation used a fresh source and destination. Timing starts within the test using the monotonic clock. The process ran alongside other build work. The operating system could cache disk pages. Totals overlap their component measurements. The controller timings exclude UI rendering, transport and native window startup. There is no machine-dependent pass threshold.

Run the controller check from the repository root.

```powershell
cargo test --locked --offline -p openwhisper-app --test large_meeting_reader -- import_read_edit --nocapture
```

## End-to-end reader checks

The [headless production UI](../../tools/parity/large_reader.cjs) opens the imported report by selecting its History card, finds 7,200 matches, wraps to the last visible match, zooms without losing the reading position, searches across bold boundaries and edits the first and last turns. The [Rust test](../../src-tauri/tests/large_meeting_reader/browser.rs) runs real Tauri handlers with the mock runtime and confirms the database values. A second reader loads the raw page, checks the 940 × 760 and 560 × 440 layouts and tests a simulated native close with unsaved changes. Simulated window creation failure leaves the original document open for a retry.

One run with the production web bundle showed the summary after 414 ms and the transcript after another 400 ms. Highlighting all matches took 250 ms and moving to the last took 117 ms. Saving both edits and displaying the result took 526 ms. These measurements include browser automation, rendering and JSON transported over standard I/O. They exclude native window startup and real WebView transport. Repeated runs vary with concurrent build load.

The 23 tests in Python's `tests/test_transcript_viewer_dialog.py` passed offscreen. A separate [Qt comparison](../../tools/parity/reader_peer.py) captured six synthetic examples including headings, inline styles, task lists, a table and mixed-script paragraphs. React matched both Python copy actions and the Markdown and text file contents on all six. No system clipboard or file picker was used.

See [reader PDF extraction](reader-pdf.md) for mixed-direction text. System print dialogs, audio playback and a native WebView remain separate manual checks. See [reader workflow checks](../WORKFLOW_CHECKS.md#meeting-screenshots-and-reader).
