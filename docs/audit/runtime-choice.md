# Model consent and speech runtime choice

Compared [A15-30 through A15-32](../port/map/a15-models-downloads-ui.md) with Python `59407954`, especially `ui_qt/dialogs/hf_consent_dialog.py`, `required_runtime_dialog.py`, `services/runtime/models.py:96–105,181–206,529–587` and `services/local_asr/catalog.py`.

## Behavior

- Guided Setup, Quick Record and Settings share the [download dialogs](../../ui/src/components/SpeechDownloadPrompt.tsx). A missing model shows its size, actual download host, repository, publisher, terms, release, checks, applicable restrictions, risks, local storage and separate runtime requirement. A short screen scrolls the notice. Enter initially selects Cancel, Close or Later. Approving a model grants no permission to install executable libraries.
- Under Ask, Download once authorizes only the requested transfer. Always allow saves the model policy. Choosing Always allow downloads in Settings also checks the selected local model. Never connect allows a deliberate Download once for the exact bundled model, preserving the saved policy. The native command requires both affirmative consent and the matching model ID for this exception. Custom repositories, batches, speaker setup, peer requests and MCP receive no exception. `HF_HUB_OFFLINE` still blocks model access even with consent.
- The [local catalog](../../crates/ow-core/src/catalog.rs) resolves the device per engine. Auto reuses usable installations. A new Parakeet or Nemotron setup can offer CPU and a compatible NVIDIA package, showing the card, API, download and disk sizes. CUDA requires a known supported compute capability. Older Linux cards need both a published Vulkan build and a loader in a standard system library directory. The desktop uses the existing cached NVIDIA driver query. Apple Silicon prefers Metal. The shared transcribe.cpp package covers its own CPU and GPU paths.
- The runtime prompt appears once on an explicit setup, fetch or changed selection. As in Python, another explicit request can re-open the choice after Later. Progress events never repeat it. Cancelling installation leaves an already approved model download alone. The [native worker completion bridge](../../src-tauri/src/ipc.rs) activates only a matching selected local model. It checks the current selection after transfer, uses the existing activity lock and skips staged changes. Fetching a different model never changes the selection.
- Diagnostics and runtime discovery use one installed component check. It includes usable external libraries and a compatible version with an available update. Broken and incompatible libraries are excluded. Staged installs and pending removals appear in the separate restart count. The inventory test exercises each transition with a temporary manifest and a fake library file.

## Differences and evidence

Rust offers setup through an explicit action when the saved local engine is unavailable. Opening a saved profile or Settings alone cannot start a model download. This keeps restarts and imports predictable. A batch has its own review and directs the user to Components for missing runtimes, avoiding repeated prompts across a background queue. System library checks on Linux deliberately avoid loading an unknown Vulkan library into the desktop process. A nonstandard loader path may require manual runtime installation.

The following focused checks passed with temporary data, synthetic browser profiles and a fake speech backend.

```powershell
cargo test --offline --locked -p ow-core --test runtime_choice
cargo test --offline --locked -p openwhisper-app --test runtime_activation
cargo test --offline --locked -p openwhisper-app --test download_profiles
npm --prefix ui test -- src/__tests__/runtimeChoice.test.ts src/__tests__/speechSetup.test.ts src/__tests__/modelDownloads.test.ts src/__tests__/clientEdition.test.tsx src/__tests__/ipc.test.ts
node tools/parity/studio_smoke.cjs --runtime-choice
```

The Playwright check used an isolated Vite build selected with `OW_UI_DIST`. It tested 1216 × 740 and 650 × 660 at 130% text scale on the smaller viewport, including approvals, dismissal, saved policy and a synthetic RTX 2060. The activation test covered both completion orders, unrelated packages and repeated notifications. Real transfers, hardware acceleration, third-party binaries and native windows were outside these checks.
