# Dashboard replay and shared context

This follows up the [meeting review](meetings.md), comparing Python revision `59407954` with the embedded Rust dashboard in `crates/ow-meeting/webui/index.html`.

## Replay

Python's `webui/src/App.tsx`, `components/RecordingPlayer.tsx` and `playback.ts` keep one recording element across the small and large players. The Rust dashboard now offers the same controls to the host. Pop out and Dock preserve position and playback. A transcript timestamp or highlight opens the floating player at the selected time. It displays the selected text, supports skipping ten seconds each way and retries an unavailable recording. Close and Escape stop playback and cancel a pending seek. Changing meetings resets the player. Guests do not receive these controls.

The floating player reuses the dock's playback speed and seek controls, keeping keyboard focus and the recording stream intact. It stays within the browser window so the same controls work at phone widths. The host can refresh a recording snapshot that is still growing.

## Selection and corrections

Python's `webui/src/components/SelectionInsight.tsx` accepts selected text outside the transcript. In Rust, selecting dashboard text in the meeting workspace, including a note, card or text field, now offers a shared note. A selection spanning multiple passages or outside the transcript requires an explicit whole-meeting choice to change spelling. One occurrence still requires a selection within a single transcript passage. The server validates the text and offset before accepting an edit. Rust scopes selection to the meeting workspace to keep pairing and access controls out of the note workflow.

## Checks

`cargo test -p ow-meeting --test transcript_parity browser_follows_late_audio_and_equal_length_replacement -- --ignored --exact` passed on Windows. `tools/parity/meeting_dashboard.cjs` exercises the embedded page with an isolated loopback host, a guest, synthetic speech and a 30-second silent WAV served by the test. The browser checks docking while playing, ten-second skips, retry after an unavailable source, Escape, narrow-screen layout, shared context selected from a summary, a correction chosen from a search field, passage correction, undo and archive navigation. No live capture or physical audio device was used.
