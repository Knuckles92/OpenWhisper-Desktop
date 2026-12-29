# Paired record actions and checkout

I traced A17 and A18 on Python 2.9.25 at `59407954`. The reference paths are `ui_qt/widgets/past_meetings_panel.py` lines 466–505, `ui_qt/dialogs/history_calendar_dialog.py` near line 1089, `services/remote_records/sync.py` lines 603–746, 859–875 and 1140–1273, and `services/remote_records/kinds.py` lines 678–804.

## From the host to an editable meeting

An earlier Rust reader could view a host meeting and play the recording, but it offered no way to keep an editable meeting here. Open the host meeting in the reader or in Meeting Mode and choose **Save editable copy**. The user can include playback audio and screenshots independently. Both start off. Canceling the dialog discards those choices.

The desktop checks the pairing that supplied the card and acquires the backup transfer guard. A single host export supplies the transcript, participants, notes, insights, questions and selected media. The download checks the meeting ID and file sizes. Only recognized screenshot names with a valid PNG header and bounded dimensions are staged. The viewer also validates the full image. Chunked audio uses the same timeline mix as playback. Failed transfers and database conflicts discard staged files.

The importer projects available transcript corrections before replacing the speaker and segment IDs. It never adopts host paths, runtime state, AI grants, endpoint selections or private Agent Notes. One transaction creates an ordinary local record and its children. Reopening the same host meeting offers **Open editable copy** when a local checkout still exists. It preserves local edits. Removing the local record permits another checkout.

## Transfer and retention choices

- [A17 retention](../port/differences.md#a17-retention) and [A18 manual transfers](../port/differences.md#a18-records-transfer-by-hand) remain intentional. Python can queue uploads, send a changed temporary checkout back and discard it on restart or after an hour. Rust keeps an explicitly saved editable copy until the user removes it. Neither reconnect nor a timer sends meeting content. Choose the saved meeting in Remote Engine settings to send a copy. **Bring back dictations** remains the bulk dictation operation.
- Each checkout gets a fresh local ID. A full same-ID upload can replace the host's recording folder in Python. A separate ID prevents a text-only edit from destroying source media and avoids collisions with unrelated local records. Playback is saved as a WAV track. The copy does not reconstitute the original capture session, raw channel files or recovery log.
- Sending selected records and bringing back dictations now require the identity of the pairing displayed when the user made the selection. Re-pairing the same address invalidates the selection. This check also protects preview, checkout, playback and explicit remote deletion. Typing in the sidebar still does not transmit search terms.

## Verification

- `src-tauri/tests/remote_ai.rs` uses two temporary Rust desktops on loopback TLS. It covers a stale selection, a backup in progress, host-only checkout, editing, opening the edited version again, an explicit send with audio omitted, retention of the original audio, a text-only checkout and a screenshots-only checkout.
- `src-tauri/tests/remote_records_interop.rs` uses a temporary Python host over loopback. The client saves and renames a Python-hosted meeting, reopens its local edits and checks the unchanged original. It compares saved playback from chunks with Python's mix after a source chunk has gone.
- The isolated Vite build, TypeScript check and 43 tests from `ipc.test.ts` and `ipc_tauri_contract.test.ts` passed. `node tools/parity/studio_smoke.cjs --paired-checkout` passed at 1216 × 740 and 650 × 660 with enlarged text. It covers calendar selection, cancel and reset, media choices, editing, reopening the host original and finding the edited copy again.

The tests used synthetic content and simulated desktop adapters. A physical two-computer session and OS credential prompts were outside this check.

