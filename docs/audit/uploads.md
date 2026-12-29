# Upload queue and reader

I compared the Windows checkout of Python `59407954` with the Rust working tree based on `1c11213`. This covers the A08 upload paths in `ui_qt/widgets/upload_file_tab.py`, `ui_qt/dialogs/transcript_viewer_dialog.py` and `services/runtime/transcription.py`.

The desktop waits for the audio previews before enabling Transcribe. Native paths are checked for duplicates within and across drops. Stop keeps the engine and recording controls locked until the worker reports cancellation. Completed files remain readable. An active file becomes Stopped and untouched files return to the queue.

For two or more successful files the reader offers Overview and numbered source pages in queue order. Individual transcripts retain their original wording alongside the cleaned text. Combining files preserves their boundaries for the reader while saving one History entry. An AI Output page appears only after successful AI cleanup. A failed combined job exposes no partial text.

## Intentional differences

- The shared React reader opens in a dialog to retain the existing desktop layout. **Open in separate window** transfers the selected version and page to an independent [resizable reader](large-reader.md). The queue and reader keep the source pages in memory. Only the combined result and its original text belong to the saved combined entry.
- An unreadable file stays in the queue with its name and error so the user can remove it or explicitly choose decoding on the paired host. If FFprobe is unavailable, the worker can still try FFmpeg. A missing metadata tool alone does not establish that a file is unreadable.
- Native pickers provide absolute paths. The browser preview has only names and sizes, so it preserves same-named files that may have come from different folders.

## Checks

- `cargo test --locked --offline -p openwhisper-app --test parity_regression -- upload_` passed five tests with synthetic audio and fake providers.
- `npm --prefix ui test -- uploadQueue meetingReader quick_record_profiles ipc_tauri_contract ipc.test` passed 57 tests. Type checking and an isolated production UI build passed.
- `node tools/parity/studio_smoke.cjs --uploads --screenshots` passed at 1216 × 740 and 650 × 660 with 130% text at the smaller size. Chromium checked Stop, the locked state, retry, both batch modes, source text, navigation and AI Output.

The browser uses synthetic files. Real operating-system drops and the complete codec and network cancellation matrix remain unverified.
