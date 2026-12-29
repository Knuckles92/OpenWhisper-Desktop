# Past Meetings, exported files and Python snapshots

Compared A28-45 and A31 against the clean Python 2.9.25 checkout at `59407954`. The review followed the Past Meetings action through the native file and folder choices, document generation, cancellation, and reading the saved content. [History export](history-export.md) uses the same selection controls. [Meeting lifecycle](meetings.md) covers the single-meeting and dashboard paths.

## Selection and delivery

- Python's `ui_qt/dialogs/export_dialog_base.py` and `meeting_export_dialog.py` distinguish criteria from an explicit list. The export action in `HistorySidebar.tsx` opens `MeetingArchive.tsx` independently of the sidebar search and most recent page. `meetingArchive.ts` fetches every page of local summaries, deduplicates IDs and excludes live or paired sessions. Nonempty segment text determines transcript presence.
- The default scope offers a local date range and **Only meetings with a transcript**. The end day includes its final fractional second so no entry on that date disappears. A malformed date cannot qualify for a bounded export. Explicit selection ignores the other scope's filters. Search limits which boxes Select all and Clear selection affect. Checked meetings outside the search stay selected.
- `ow-meeting/src/export/collection.rs` renders in selection order. Markdown includes either, both or neither of the transcript and intelligence sections. Plain text carries the transcript. JSON carries the saved record. The worker reads each selected meeting again. Deleted, live or unavailable rows are skipped, and an entirely unavailable selection cannot overwrite a document.
- `export_meeting_collection` and `cancel_meeting_export` use a request ID and progress channel. A canceled picker or interrupted collection leaves no published drafts. Separate documents use exclusive filenames with numbered suffixes. Once publication begins, cancel cannot interrupt that final series of renames. A disk failure during publication can leave previously completed files. ZIP export remains available for sharing multiple files together. The native picker is the authority for the destination.
- The shell passes only IDs for local meetings. Python dashboard tokens, process-liveness data, private agent annotations and machine paths stay outside meeting exports. The new JSON envelope retains existing Rust fields for compatibility. See [intentional differences](../port/differences.md#rust-decisions).

## Existing Python data

The original Python snapshot represents a topic as a record, participants as a dictionary and the standing brief as `intent.text`. Reading those fields directly as native Rust data previously discarded the report. `ow-meeting/src/state/python.rs` now translates recognized Python documents when the native decoder cannot read them. The reader maps the summary, topic, decisions, notes, custom reports and brief. When editing a speaker, the original participant map survives with its unedited entries and additional fields. The changed name receives human provenance. This preserves the original document for existing Python readers. The parser imports content independently of local permissions.

Imported cards keep supported review and citation details. Report source counts and model information become labels. A converted Rust document excludes connection settings, authorization decisions, internal worker identifiers and arbitrary nested provider data. The native schema also leaves out Python-only audit fields such as raw reviewer scores, question threads, source fingerprints and original run IDs. Keeping those fields in the original imported snapshot avoids giving them a new meaning in a Rust session. Reader changes preserve untouched fields in that snapshot.

## Functional checks

- The two tests in `crates/ow-meeting/tests/python_exports.rs` use the Python checkout specified by `OW_QT_SOURCE` and `OW_QT_PYTHON` and temporary data. The collection test checks the same two meetings in both implementations, with Unicode titles, same-second filenames, one empty transcript and utterances before and after one hour. Combined TXT matches exactly. The test compares filenames, selected JSON fields and segment order, plus the section markers and separators for all four Markdown option combinations. This is a content comparison. It does not require identical Markdown styling or JSON serialization.
- The snapshot test constructs a document using Python's own `MeetingState.to_dict()`, reads the report and captured notes in Rust, renames a participant in the Rust reader, then uses Python's `MeetingState.from_dict()` on the edited document. The first run failed to read the imported report. The corrected implementation retains the brief, decision, summary, notes, other participant and custom report across the edit.
- The collection unit tests exercise cancellation, skipped records, concurrent requests, file collisions, overwrite protection and ZIPs. Browser checks exercise search, section choices, date scope, empty results and ZIP selection. The end-to-end browser uses a simulated native bridge and private clipboard substitute. The native save dialog itself remains an interactive check.

```powershell
cargo test --locked -p ow-meeting --test python_exports -- --ignored
cargo test --locked -p ow-meeting --lib export::collection
npm --prefix ui test -- meetingArchive historyExport
node tools/parity/studio_smoke.cjs --meeting-finish
node tools/parity/studio_smoke.cjs --scaled
```
