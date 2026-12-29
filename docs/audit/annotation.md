# Walkthrough and Snap annotation audit

Compared the current `D:\coding\whisper_local` sources with the Rust desktop and browser handlers. This pass covers [A22](../port/map/a22-walkthrough-services-snap.md) and [A23](../port/map/a23-walkthrough-ui.md) editing, saving and interrupted sessions. See also [Walkthrough review and delivery](walkthrough.md) and [intentional differences](../port/differences.md).

## Findings and repairs

| Python behavior | Rust implementation and checks |
| --- | --- |
| `ui_qt/snap/annotations.py` lines 92, 176–222 and 242–567, `overlay.py` lines 142–212 and 455–505 | `SnapCanvas.tsx` now accepts a click as a pen or highlighter dot and follows the freehand highlighter path. Arrow direction, four shortcut colors, label contrast, drag thresholds and Shift constraints match the source. Text opens an inline editor. Enter commits the label, Escape or Undo cancels it and Tab stays in the field. Typing and modified letter chords leave the drawing tool alone. |
| `ui_qt/snap/overlay.py` lines 575–637 and 702–762, `geometry.py::snap_point`, `export.py::render` | `SnapPicker.tsx` and `snapMarkup.ts` keep the original frame separate from marks and translate the entire history when a crop moves. Both the preview and PNG use source dimensions and display scale. The editor snaps to the selection and actual window frames. `snap_to_edges`, `snap_box_infill` and redaction style use the same settings as the live toolbar. |
| `ui_qt/snap/live.py` lines 501–546, 776 and 900–989 | `LiveDrawingWindow.tsx`, `live.rs` and `snap.rs` retain one-point strokes from mouse-down through capture. Undo and redo restore step numbering on the right display. Captured arrows bow upward or left in either direction. Live labels now use the same installed font database as PDF export, preserving lowercase and accented letters. |
| `ui_qt/widgets/walkthrough_review.py` lines 802, 1879 and 1992–2078, `services/walkthrough/library.py::save_review` | The desktop waits for the image before enabling markup. Saving validates the PNG pixels and publishes the new Markdown, Word, PDF, manifest and desktop metadata together. A failed render or file replacement leaves the previous guide visible and removes the unused new frame. The controller test blocks the Word destination, checks both the cached guide and reopened folder, then retries successfully. Original and archived references still resolve to the previous image. |
| `services/walkthrough/library.py` lines 530–595, `ui_qt/widgets/walkthrough_review.py` lines 2132–2199 | Traced `controller.rs::recover_walkthrough_audio`, `prepare_walkthrough_audio`, attachment, resume and transcription through `session.rs` and `desktop.rs`. Existing tests cover journal identity, missing or damaged frames, private notes, cancellation, resuming without truncating earlier audio and reopening a Python draft. No change to the recovery format was needed. |

## Deliberate differences and limits

- The frozen picker separates selection from annotation to keep the full toolbar usable on narrow displays. Back to selection preserves marks and undo history. The image editor offers extra colors and widths, plus Alt to bypass edge snapping temporarily.
- The saved guide editor offers another markup pass. New images get a fresh filename so archived write-ups and the original manifest still reference the earlier pixels. Markup on a saved guide does **not** erase previous copies. The browser demo alone may use a sample backdrop.
- Native font coverage and antialiasing vary by system. The live renderer retains a basic bitmap fallback for machines with no fonts. It does not reproduce Qt shadows or claim pixel-identical glyphs.
- These checks used generated frames, simulated IPC, temporary files and offscreen Qt. No physical capture, system clipboard, native focus switching or monitor hot-plugging was exercised.

## Verification

- `cargo test --offline --locked -p ow-walkthrough` covers geometry, pixel composition, live state, review publication, exports and recovery. The focused `ow-core` settings patch test checks the persisted infill key.
- `cargo test --offline --locked -p openwhisper-app --test controller_e2e --test parity_regression -- walkthrough` passed 30 tests. Both opt-in Python peers passed separately with `--test parity_regression -- --ignored walkthrough` using the reference checkout and its `.venv`.
- `cargo clippy --offline --locked -p ow-core -p ow-walkthrough --all-targets --no-deps -- -D warnings` passed.
- Vitest passed 21 tests in `snapMarkup.test.ts`, `snapSelection.test.ts` and `deep_pages_smoke.test.ts`. A separate TypeScript and Vite build used `target/annotation-preview`.
- `tools/parity/walkthrough_windows.cjs` passed with the simulated bridge at 100%, 125%, 150% and 200%. The `--annotation` case draws on a 400 × 800 crop, changes back to 1920 × 1080, restores an undone label and samples saved PNG pixels inside and outside the highlight. `studio_smoke.cjs --walkthrough-library` passed at 1216 × 740 and 650 × 660, including the smaller layout at 130% text.

