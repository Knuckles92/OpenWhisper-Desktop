# Transcription history export

Compared A09-21 and A09-32 against Python `59407954`. This review covers
the History and File menu actions and the export action on a single
transcription. Past Meetings has a separate exporter.

| Python reference | Rust desktop behavior |
| --- | --- |
| `ui_qt/dialogs/history_export_dialog.py` and `export_dialog_base.py` lines 241–296, 364–523 | `ExportModal.tsx` loads every History page, shows loading, empty and error states, and offers Retry. The menus start with all history. An entry's Export action starts with that entry checked. |
| `export_dialog_base.py` lines 561–644 and 786–801 | The shared `ExportScope.tsx` offers a date range, saved audio filter and a searchable list of individual transcriptions. Select all and Clear affect visible rows only. Checked entries stay selected across searches, their count remains visible and hidden date or audio filters never affect them. Empty results disable Copy and Save. |
| `services/storage/history_export.py` lines 108–188 and 272–345 | `ui/src/lib/historyExport.ts` applies local calendar boundaries. Markdown defaults to both sections and also supports either one or metadata alone. Plain text includes available transcripts regardless of the Markdown settings. Both formats include saved model, source, title and cleanup details. Markdown also includes available audio path, duration and file size. |
| `history_export.py` lines 139–245 and `export_dialog_base.py` lines 803–922 | Copy and combined save use the same document. JSON keeps the complete native record inside a versioned envelope. One file per entry writes a bare JSON object or a single document without the combined heading, even with one checked entry. Dated filenames preserve Unicode and use numbered suffixes on collisions. |
| `export_dialog_base.py` lines 865–1002 | Cancel or close during collection discards the batch. A canceled native picker writes nothing. Only after approval does `save_history_export` dispatch the disk work through `ow-platform/src/export.rs`. Combined replacement uses a temporary file. Per-entry files use exclusive publication. An I/O failure after publication begins can leave already completed files, as in Python. |

## Intentional differences

- The desktop asks for a file or folder through an OS picker when saving.
  It suggests `openwhisper_history.<extension>` beside the recordings folder.
  The path comes directly from that picker so renderer input cannot authorize
  a filesystem destination. One folder choice covers the entire batch.
  Browser previews use download links because they have no desktop bridge.
- Markdown uses the conventional `.md` extension in both modes. Excluded
  transcript sections also stay out of generated titles and filenames.
  A single unedited transcript appears once when both versions are requested.
  Rust always keeps original text, even in the absence of a cleanup step.
- The local date filter includes the last fractional second of the end day.
  This keeps entries from the entire selected calendar day. Labels include
  saved titles as well as transcript previews to make renamed entries searchable.
- Rust retains its camelCase record schema for existing consumers. Local
  JSON uses the saved database record. For device-owned rows, only the
  fields shared with this computer are available. This keeps colliding IDs
  separate. The paired entry shortcut can include that explicit entry
  without adding other remotely stored entries to All history.
- The existing Copy action, live preview, CSV, SubRip and WebVTT remain
  available. They support clipboard, spreadsheet and caption workflows.

## Verification

- `cargo test -p ow-platform --lib export::tests` passed three checks for
  exclusive names, validating a whole batch before writing, and replacement.
- The `historyExport`, `historyControls`, `ipc_tauri_contract` and `ssr_smoke`
  Vitest suites passed 38 tests. Cases cover date and audio scope,
  selections across device IDs, metadata-only documents, local filenames,
  cancellation, complete JSON and the native command contract.
- An isolated UI production build passed `studio_smoke.cjs --history-version`
  at 1216×740, 650×660, 1024×640 and 900×610. The browser checked filtering
  and retained selections, toggled Markdown sections, verified plain text,
  copied combined JSON to a mock clipboard and read back an individual
  JSON download to confirm it contained exactly the selected record.

The focused tests use temporary folders and synthetic History data. Native
chooser interaction, physical paired computers and real user records were
outside this run.

