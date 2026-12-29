# Port reference

For today's Rust status and verification steps, see [Rust parity with OpenWhisper](../PARITY.md). The current Python working tree is the behavioral reference. The files in this directory capture earlier design work against Python 2.8.92. Use them to find behavior IDs, edge cases and relevant modules. Paths, feature lists and test counts can differ from today's source.

## Where to look

- [Differences](differences.md) records Rust decisions first, followed by the original C++ rationale. Keep the applicable behavioral contracts when changing implementations.
- [Architecture](ARCHITECTURE.md) explains the C++ design, including the origins of some performance budgets. The [Rust crate boundaries](../../AGENTS.md#crate-architecture--boundaries) describe this workspace.
- [Audit records](audit/README.md) and the [package specifications](packages/) preserve source evidence behind the maps. Several tools read this structure directly.
- The [design drafts](design/), [worker instructions](workflows/) and [review notes](open-items.md) belong to the earlier C++ project. Its build commands and branch instructions apply there only.

## Behavior maps

### App and recording

- [a01 App shell](map/a01-app-shell.md)
- [a02 UI foundation](map/a02-ui-foundation.md)
- [a03 Controller](map/a03-ui-controller.md)
- [a04 Runtime services](map/a04-runtime-services.md)
- [a05 Recording and audio](map/a05-recording-audio.md)
- [a06 Shortcuts, paste and focus](map/a06-hotkeys-paste-focus.md)
- [a07 Overlays](map/a07-overlays.md)
- [a08 Recording and uploads](map/a08-record-upload-tabs.md)
- [a09 History and stats](map/a09-history-stats.md)

### Settings and models

- [a10 Settings services](map/a10-settings-services.md)
- [a11 Settings UI](map/a11-settings-dialog-ui.md)
- [a12 AI cleanup and personalization](map/a12-text-ai-personalize-services.md)
- [a13 Personalization UI](map/a13-personalize-ui.md)
- [a14 Engine components](map/a14-models-components-services.md)
- [a15 Downloads](map/a15-models-downloads-ui.md)
- [a16 Updates and setup](map/a16-updater-setup-packaging.md)

### Remote and automation

- [a17 Remote services](map/a17-remote-engine-services.md)
- [a18 Remote UI](map/a18-remote-engine-ui.md)
- [a19 Actions and automation](map/a19-actions-automation-services.md)
- [a20 Agent API and MCP](map/a20-agent-api-mcp-services.md)
- [a21 Automation UI](map/a21-actions-automation-ui.md)

### Walkthrough

- [a22 Capture and Snap](map/a22-walkthrough-services-snap.md)
- [a23 Walkthrough UI](map/a23-walkthrough-ui.md)

### Meetings

- [a24 Engine](map/a24-meeting-engine.md)
- [a25 Capture, ASR and speakers](map/a25-meeting-capture-asr-diarize.md)
- [a26 Agent](map/a26-meeting-agent.md)
- [a27 Sidecars](map/a27-meeting-sidecars-ts.md)
- [a28 Storage and export](map/a28-meeting-state-persist-export.md)
- [a29 Intelligence](map/a29-meeting-intelligence.md)
- [a30 Browser dashboard](map/a30-meeting-web-server-and-dashboard-contract.md)
- [a31 Meeting UI](map/a31-meeting-qt-ui.md)

### Cross-cutting checks

- [a32 User workflows](map/a32-user-facing-features.md)
- [a33 Test harness](map/a33-tests-and-parity-harness.md)
- [a34 Packaging and CI](map/a34-packaging-ci-dependencies.md)

## Previous reports

[Repository history at 43fce6a](https://github.com/Knuckles92/openwhisper-rs/tree/43fce6ab23f68f2fd9cb4986ac9de8f9e8752523/docs) preserves the original Rust wave plans, matrix, test totals and version-specific catch-up notes. The [workflow checks](../WORKFLOW_CHECKS.md) carry forward the reproducible scenarios. The old totals describe those runs only. The [generated C++ test report](https://github.com/Knuckles92/openwhisper-rs/blob/43fce6ab23f68f2fd9cb4986ac9de8f9e8752523/docs/port/parity-report.md) is archived with them.
