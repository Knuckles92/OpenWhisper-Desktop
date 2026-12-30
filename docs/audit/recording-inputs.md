# Recording inputs

Windows source comparison of Python 2.9.25 at `59407954ab36bdc632de3250a27a9a54a12a5565` (clean checkout) and the Rust working tree based on `1c11213e90933dca41b0fa63320a2e29bb037e5e`. This covers microphone and dictation language controls in [A05](../port/map/a05-recording-audio.md) and [A08](../port/map/a08-record-upload-tabs.md), plus speech service and meeting voice controls in [A15](../port/map/a15-models-downloads-ui.md).

## Remote speech host port

Python's `ui_qt/dialogs/settings_remote.py:965–975` allows ports 1024 through 65535 in Settings. Its schema in `services/settings/core.py:842–844` also accepts existing lower ports. The Rust Remote Host panel and native Settings patch now enforce the picker range while preserving older saved values on unrelated edits. The `ow-core` test `host_port_edits_follow_the_picker_while_previous_low_ports_still_load` checks both boundaries and a profile with port 443. Python's `services/remote_asr/service.py:1322–1327` restarts a running host after a port change. Rust requires stopping sharing first so a port edit cannot interrupt connected clients without warning.

## Microphone order

Python's `ui_qt/utils/microphones.py`, `ui_qt/widgets/recording_inputs.py`, `ui_qt/dialogs/settings_microphones.py` and `services/automation/app_control_ext.py` promote a chosen input to the front, keep the rest as ordered backups, and clear the whole list on System default. The original Rust UI could hide backups while capture continued to use them. It also filtered Python's structured entries out of the settings projection.

`ow-audio/src/input_preferences.rs` now reads Python's `{name, hostapi}` entries, earlier Rust string IDs and hostless names. It resolves each choice against the current inventory using the capture backend's name and host API matching. The desktop saves a single ordered list in Python's format when edited. The IPC projection separates the primary from the remaining choices for the existing controls. Promotion happens while applying the settings patch so an old menu cannot overwrite newer backups. The same choices reach dictation, meetings, walkthroughs, the level test and MCP.

Quick Record and Settings Home query inputs on menu open through the asynchronous desktop command. WebViews without `showPicker` also preload and refresh on focus so the native selector has entries when it opens. Recording settings load their own list and offer Refresh. Saved devices remain selectable while disconnected. Adding backups excludes disconnected inputs and already ranked choices. Setup and Meeting Mode use the same labels.

Python can retain a legacy PortAudio integer for downgrade and resolve it using PortAudio. Rust uses CPAL, whose indices can refer to entirely different inputs. When an old profile contains only the integer, Rust uses the system default until the user selects a microphone. It leaves the old setting alone on unrelated edits and removes it when saving a new order. This avoids selecting a different microphone based on a coincidental index.

## Dictation language

Python's `services/speech/dictation_language.py` and `ui_qt/widgets/recording_inputs.py` give the first choice the meaning “follow the engine”. Rust's `QuickLanguage` offers the engine language first, hides its duplicate, and clears only `activeLanguage` when the user returns to it. Switching dictation can add a language to the cycle list. It preserves `local_asr_language` for uploads and future engine changes. The engine language control in Settings remains separate.

Python's `services/local_asr/custom.py` uses the six short-list presets for a third-party multilingual model. Rust offers English, Russian, Spanish, French, Portuguese and Mandarin plus automatic detection for those models. Whisper uses its separate longer list. Incompatible language preferences stay saved so switching back restores them.

An explicit Live text opt-out on a custom model disables preview even during a model change. Quick Record and Settings show the reason while preserving the user's general preview preference. Python can use a parent model's native stream for a custom file. With live text enabled, Rust uses a sequence of short recognition windows for custom files and decodes the final recording separately. It reserves native streaming and reuse of a completed stream for catalog entries with known capabilities because a third-party file can differ from the parent model.

## Losing a microphone while recording

Python moves a live recording to the next ranked microphone, then the system default. `ow-audio/src/recorder/input.rs` does the same after a device error, three seconds without a first block or one second without another. It keeps one recovery journal and inserts a quarter second of silence at each switch. It never opens a microphone that is neither ranked nor the default. With no replacement left, the audio captured so far is saved for retry. The recorder and `recording_inputs` tests cover this with simulated devices. Unplugging a physical microphone still needs a check.

## Speech services and credentials

Python's `ui_qt/widgets/speech_server_controls.py` and `ui_qt/dialogs/settings_models.py` let users select the speech provider, choose its model and reach its credentials from Voice model. Quick Record and Settings now share `CloudSpeechFields` in both Rust editions. Each service retains its model. Users apply a custom server before requesting its model list. Settings Home distinguishes a loopback service from an upload destination, and API keys opens on the selected provider.

Python's `transcriber/openai_backend.py` and `services/audio/isolated_worker.py` require a Cohere language even when the choice is automatic. Rust's multipart builder sends a supported code or `auto`, requests clean text only for the clean style and omits unsupported vocabulary hints. It preserves the service's rejection without retrying a malformed request or quoting a rejected credential. This applies to the desktop and CLI.

The CLI uses the saved service and its own credential lookup. A URL override cannot carry an unrelated hosted service's saved key. An unknown saved destination without a usable explicit URL fails with instructions to choose a service. These checks keep audio and credentials from silently going to a default provider. Explicit CLI credentials and a configured environment variable for a custom server remain available.

Python's `ui_qt/dialogs/settings_api_keys.py` lists custom speech server key names. In both Rust editions, applying a speech server with a key variable adds it to API keys. A blank variable keeps a server keyless. Saving or removing a key refreshes the selected speech route immediately. A server with model discovery supports testing via its saved catalog URL. For a server without a catalog, the editor explains that transcription checks the key.

Python identifies credentials by variable name. Rust scopes saved speech server keys to the preset, normalized base URL including its path, and variable name. This prevents a changed URL from inheriting the old key. Switching models keeps the key. Returning to a previous exact configuration restores access to its OS credential, which can be removed from API keys. Both desktop and CLI accept a dedicated process variable as a fallback, but exclude reserved hosted provider names so imported settings cannot forward those credentials. As in the existing Rust text key editor, testing a typed key first saves it to the OS credential store so the verification request can use the same resolver as transcription.

Python's `services/ai/text_llm.py` verifies AssemblyAI with an empty POST and Cohere with a one-item model query. `ow-engine/src/cloud.rs` follows those provider-specific routes and authentication headers. It sends no audio. AssemblyAI checks authentication before validating the absent audio, so HTTP 400, 415 and 422 also indicate acceptance. The app reports only a status-derived result because providers may echo credentials in a response body.

## Meeting voice and paired readiness

Python's `ui_qt/widgets/local_model_picker.py` and `services/ai/settings.py` consult model meeting support. The Rust picker includes supported custom models, marks uninstalled models and links to Downloads for adding or importing local files. The local setup check and actual meeting start use the same plan. An unsupported dictation model falls back to the native local Whisper default. Rust refuses a saved separate model that is no longer compatible so the user can resolve that explicit choice. The model chosen for dictation stays unchanged.

Python's `ui_qt/dialogs/settings_models.py` and `meeting/asr/remote.py` check the paired host before a meeting without switching its engine. Test connection now runs the same short-lived pinned handshake as Meeting Setup. It verifies the selected host, active model family and availability, shows the device or an error, and releases the link. The check sends no audio and a real meeting still asks each time before sharing. Both editions expose the check when a meeting host is selected. The existing Rust choice to keep remote dictation and meeting consent separate is recorded in [the differences log](../port/differences.md).

Meeting links, unlike dictation links, do not publish a recording ID. Rust follows Python's `MeetingRemoteBackend.reports_recording = False` so an update cannot treat the host as idle between chunks. A reconnect must match both the approved model and its family.

## Verification

The Rust tests used fake audio backends and disposable profiles. The frontend tests used the in-memory IPC implementation and server-rendered controls. No actual input hardware, native picker popup or OS hotkeys were exercised.

- `cargo test -p openwhisper-app --test recording_inputs --test mcp_app_tools --test parity_regression -- recording_inputs explicit_null_clears_microphone` passed all five selected cases. They covered promotion, deduplication, system default, omission versus null, restarting with the mic unplugged, reconnecting with a changed index and label, fallback capture, MCP shape, and the engine language after clearing an override.
- `cargo clippy -p ow-audio -p openwhisper-app --lib --test recording_inputs --test mcp_app_tools -- -D warnings` passed.
- Five focused `ow-core` tests covered automatic fallback, custom support overrides, setup and pinned routes. The `ow-remote` meeting capability test and five `remote_ai` meeting integration tests passed using a loopback TLS host with fake speech. The checks covered refusal of unsupported models, a successful handshake without audio, host update refusal while recording, consent and reconnect.
- The `speech_engines` integration suite checked per-provider choices and local destinations. Two `ow-engine` Cohere tests used a fake HTTP transport. The `ow-cli` cloud settings tests used synthetic credentials and the CLI transcription test connected to a loopback HTTP server.
- A memory credential store exercised speech server save, removal, route readiness, path and key-name changes, stale operations, and restored destinations. The CLI tests checked precedence and reserved names. The hosted key probes exercised fourteen mock HTTP responses, checking route, method, authorization, absence of audio and redaction. The browser preview saved, tested and removed a synthetic custom key in both editions.
- `npm --prefix ui run test -- src/__tests__/recordingInputs.test.tsx src/__tests__/speechEndpoints.test.ts src/__tests__/clientEdition.test.tsx src/__tests__/ipc.test.ts src/__tests__/ipc_tauri_contract.test.ts src/__tests__/customSpeech.test.ts src/__tests__/speechSetup.test.ts` passed 63 tests. `npm run ui:typecheck` passed.
- `node tools/parity/studio_smoke.cjs --recording-inputs` passed on an isolated production Vite build at 1216 × 740 and 650 × 660 with 130% scale on the smaller window. The browser preview exercised device discovery, unplugged devices, adding, moving and removing backups, restart, language overrides, service and model memory, credential navigation, Cohere style, custom server discovery, ready and unavailable paired meetings, and returning to local speech. The test used synthetic data and a stubbed picker. It did not connect to live services, request real credentials or access the system clipboard.
