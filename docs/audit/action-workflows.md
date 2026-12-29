# Actions from Quick Record

I traced A19 and A21 through the current Python source, the Rust desktop controller and the React settings editor. The wider inventory is in [Remote Engine, Actions and agent access](remote-actions.md).

## Recording and delivery

| Python reference | Rust behavior checked |
| --- | --- |
| `services/actions/runtime.py` lines 288–317, 919–937 and `tests/test_automation_actions_runtime.py` lines 311–393 | The signed request and the approval dialog use the same payload. The version 1 body includes the action ID and name, job ID, text, pre-cleanup words when different, language and permitted app identity. It excludes the routing prefix, window title, selection and local HTML. The optional agent selection follows the spoken request in a separate escaped block. |
| `services/actions/runtime.py` lines 458–480, 564–580 and 825–917 | A channel test only counts listeners. Notice replies stay out of `action.ran`, which reports the actual destination. Empty responses show “nothing came back”. A failed approved user action can copy the original formatted input. The overlay and main window display the outcome. |
| `services/automation/app_control.py` lines 144–203 and `services/speech/dictation_pipeline.py` lines 132–140 | The desktop carries API and MCP recording sources through capture and delivery. The service checks agent permissions before capture and the action runtime checks again before dispatch. Program requests do not share a selection. Clipboard or paste replies go to Scratchpad for program-started actions. |
| `services/runtime/transcription.py` lines 2556–2621 | History identifies a direct or routed action by its own name and kind. Action recordings count toward retention, and a shortcut for the most recent ordinary dictation skips actions. |
| `ui_qt/widgets/action_editor.py`, `action_fields.py` and `action_copy.py` | The editor shows the reply destination on saved cards, distinguishes failed and canceled trials, limits previews to six lines and 500 characters, warns about public unencrypted addresses and links to the channel and app-awareness settings. |
| `tests/test_quick_record_remote_discovery.py` lines 157–304 | Opening the Remote computer controls while unpaired checks nearby computers. The list displays availability, address, network and model. Users can dismiss it, search again, request a wider LAN scan or open manual setup. Quick Record uses the same approval digits, trusted Tailscale checks, code pairing, cancellation and credential-save recovery as Settings. It leaves meeting and AI routes unchanged. |

## Intentional differences

- Rust names the destination and displays the material for each external action. Declining or canceling sends nothing. An unavailable paired destination cannot be approved, so the recording remains in History without replacing the clipboard. A user chooses a paired agent explicitly. A missing local program cannot silently redirect words to another computer.
- **Save & copy secret** creates a saved webhook before retrieving its key and keeps the editor open. If copying fails, the saved action is still there. A trial before saving uses a temporary key. This avoids leaving an abandoned draft's credential in the keyring. Replacing an existing secret still asks for confirmation.
- The desktop accepts web links and the supported Claude and Codex chat links. Other application protocols can run arbitrary local handlers, so launching a custom program uses the separate program action with an explicit executable and arguments. Program paths can also be typed. Python accepts more registered application protocols.
- The existing explicit routing opt-in and disabled unnamed script broadcast remain in effect for the reasons in the [remote actions audit](remote-actions.md).

## Verification

All 29 checks in `ow-automation`’s `actions_and_routing` and `parity_vectors` passed. All 24 desktop `routing_and_profiles` checks passed, including the app exclusion and declined webhook, per-source Scratchpad delivery and recording limit cases.

The isolated Vite build and TypeScript check passed. The 49 tests in `agentActions.test.ts`, `ipc.test.ts` and `ipc_tauri_contract.test.ts` passed. `node tools/parity/studio_smoke.cjs --quick-pairing` passed at 1216 × 740 and 650 × 660 with enlarged text. It exercises discovery, dismissal, cancellation on request and on closing, late host approval, trusted pairing, public and local webhook warnings, recovery after a failed copy, canceling rotation, a sample trial and saving the reply destination.

The focused checks use generated audio, temporary records, fake approvals and in-memory transports. They do not operate a real microphone, clipboard, keyring, remote host or webhook.

## Saved meeting actions from the browser

I traced Python `meeting/web/api.py` lines 786–853 and 938–944, `meeting/semantic_search.py` lines 11–125 and `meeting/persist/repository.py` lines 1675–1725. The desktop dashboard can serve an archive with no active recording. A long-lived listener previously kept the judgment model and context sources selected when it opened. Semantic search also lacked the separate history-search switch.

The desktop controls in `src-tauri/src/servers.rs` now resolve the local judge and meeting-specific sources on demand. `controller_phase8.rs` checks current Fast judgments preferences and the selected local destination together. Review requires versioned opt-in and the saved meeting's review settings. Search checks the semantic history switch before ranking and again between batches. Re-running insights still uses the note taker saved with the meeting and obtains current credentials from its factory. Past-meeting recall and knowledge-folder access follow the preferences at the time of the new run.

For A29-25 and A30-20, `ow-db/src/meetings/semantic.rs` combines broad word matches and recent passages, excludes host copies, projects corrections and reserves room for paraphrases. `ow-meeting/src/intel/recall.rs` ranks up to 48 passages in batches of eight with a shared 20-second deadline. It keeps scores of 0.5 or above and falls back to keyword results if a batch fails, returns incomplete scores or loses authorization. A question about one meeting scopes both queries to that meeting. Its lexical fallback does not run a separate model call per segment.

The existing [local judgment and fresh approval rules](../port/differences.md#a30-dashboard-local-judgments) still apply. Search and review can read saved transcripts across the archive, so a hosted or paired judge cannot receive them. The Rust browser uses its typed `hits` and `rank` fields for semantic results. Keyword fallback also includes local notes so a written decision stays findable without a model.

The `dashboard_intelligence` tests use an ephemeral loopback listener, temporary SQLite records and a fake model. They exercise archive review and search without a live meeting, changed permissions on the same listener, original model selection for re-insights, recall revocation and single-meeting questions. `semantic_history` exercises passage selection and clipping, corrections, score filtering, batching, host-origin exclusion, mid-search revocation and fallback. These passed alongside `external_finalization`, `agent_and_intel` and both desktop and meeting `parity_vectors` suites, for 49 checks in all. No external inference service was contacted.
