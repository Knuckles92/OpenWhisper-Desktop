# Downloads profiles and runtime controls

## Sources and behavior

A15-09–11, 17–19 and 23–29 were checked against Python `59407954`. The source paths are `ui_qt/dialogs/settings_downloads.py` (especially `_render_inspector`, `_models_in_use` and `_usage_for`), `component_details_dialog.py`, `component_row_widget.py`, `services/speech/model_catalog.py`, `services/update/component_catalog.py` and `services/update/components.py` (`describe`).

* [Profiles](../../crates/ow-core/src/download_profiles.rs) cover all 24 built-in models and every pinned platform runtime. They show sources, licenses, requirements, version, sizes, download checks, suggested uses and tradeoffs without network access. Fourier displays a noncommercial notice. A user-supplied GGUF shows its local path and trust warning. The app cannot infer a publisher or license for that file.
* [Downloads](../../ui/src/pages/settings/ModelsStoragePages.tsx) opens the selected model or runtime from Settings search, filters by engine, searches repository names and separates details from management controls. Dictation and Meetings labels appear in the row and inspector. Remote meeting assignments clear the local Meetings label. The link command accepts an item ID and link kind, then looks up the URL in the bundled catalog.
* [Runtime inventory](../../crates/ow-platform/src/components/inventory.rs) checks the managed install marker, manifest, platform, API, release and required native library. Stale releases offer Update, damaged installs offer Repair and incompatible builds offer Reinstall. Installed totals include existing external runtimes and usable previous releases. The Components tab reports available updates. A pending change waits for restart. The backend protects external folders and pending changes from replacement and removal.
* [Actions](../../ui/src/pages/settings/DownloadActions.tsx) allow cancellation of an individual runtime download, including verification and extraction. Shutdown cancels all outstanding downloads. A completed runtime install delays Remove for 600 ms to avoid a double click. Removing a component or deleting a model requires confirmation. Loaded models stay protected.

## Intentional differences

* The technical figures describe the actual native GGUF files and third-party libraries. A faster-whisper GPU memory estimate or a Python wheel list would misrepresent this installation. Version and download sizes come from the pinned Rust catalog. Model-specific performance comparisons are reference figures from the Python catalog.
* On wide layouts the inspector docks beside the list. In a narrow viewport it opens in a native HTML dialog for keyboard focus, Escape and unobstructed access to the facts. This replaces the floating PyQt pane. The existing Use model action stays available next to installed models to avoid another trip to Voice model settings.
* An unmarked directory with a recognizable runtime is treated as external. An occupied, unrecognized directory blocks installation to avoid replacing user files. The managed installer writes a manifest before its completion marker, so a missing marker with a manifest still offers Repair.

## Checks

The following tests use local fixtures, a fake URL opener, a simulated transfer and rendered React markup. They cover every catalog entry, usage changes, trusted links, damaged and staged installations, cancel isolation and retry, controls, search and navigation targets.

```powershell
cargo test --locked --offline -p ow-core --lib -- download_profiles::
cargo test --locked --offline -p ow-platform --lib -- cancel_runtime_download
cargo test --locked --offline -p openwhisper-app --test download_profiles
npm --prefix ui run test -- src/__tests__/downloadInspector.test.tsx src/__tests__/modelDownloads.test.ts src/__tests__/ipc.test.ts src/__tests__/clientEdition.test.tsx
npm run ui:typecheck
```

These checks do not launch a browser externally, fetch upstream files, install a runtime on the computer or measure the timing of a physical double click.
