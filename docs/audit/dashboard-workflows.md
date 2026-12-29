# Meeting dashboard and live notes

I compared Python 2.9.25 at `59407954ab36bdc632de3250a27a9a54a12a5565` in `D:\coding\whisper_local` with the working tree based on `1c11213e90933dca41b0fa63320a2e29bb037e5e`. The checks ran on Windows using synthetic meetings and disposable profiles. This pass covers [agent scheduling](../port/map/a26-meeting-agent.md), [meeting intelligence](../port/map/a29-meeting-intelligence.md) and browser workflows. An earlier check found matching server routes while several browser controls and service calls were still missing.

## When the assistant runs

I traced the scheduler in `meeting/agent/scheduler.py`, `typesafe_signals.py` and `prompts.py` through the Rust engine, [checkpoint scheduler](../../crates/ow-meeting/src/agent/scheduler.rs) and [timing decisions](../../crates/ow-meeting/src/agent/scheduler/cadence.rs). The audio consumer used to wait for the agent. A short discussion could remain under the four-segment threshold indefinitely. The heartbeat now checks the recording clock once per second. A manual notes request can go ahead during the two-minute opening period.

| Operation | Behavior |
| --- | --- |
| Card update | With new speech, the usual intervals are 5, 15 and 20 seconds, according to how many segments are waiting. Installed agents use 30, 45 and 90 seconds. A failed pass retains its position and backs off. |
| Topic change | A local judge compares adjacent one-minute windows. Python uses a 0.5 probability threshold. The earlier Rust helper expected 0.72 and had no live caller. If no model answers, the scheduler checks word overlap. Short windows cannot trigger the early pass. |
| Notes | The first successful checkpoint can start a separate notes pass. Notes have a separate insertion-order cursor, a 300-turn page, a notes-only tool scope and an independent retry delay. A manual adjustment leaves both cursors intact. |
| Transcript cleanup | The newest bounded block is checked after six successful checkpoints or by time, with a 15-second initial delay. Installed agents use four checkpoints and longer intervals. A successful revision requests an updated review of the meeting. |
| Privacy | All three passes observe the point in the transcript and the capture time at which access was approved. This matters for a late microphone segment committed after consent that contains earlier speech. The agent and dashboard use the same three [featured insights](../../crates/ow-meeting/src/state/spotlight.rs). Pinned and human-edited claims take priority. Similar wording and repeated categories are deprioritized. |

The simulated-clock tests in `parity_vectors_wave_b` exercise sparse speech, rate limits for installed agents, topic changes, retries, late audio and separate cursors. The engine test uses a simulated audio port to confirm that citations appear during the meeting and an explicit live checkpoint remains possible.

## From speech to a corrected insight

The Python sources were `meeting/citation_verifier.py`, `meeting/insight_review.py`, `meeting/fast_state.py`, `meeting/export/markdown.py`, `meeting/web/api.py` and the matching components under `webui/src`. The [citation worker](../../crates/ow-meeting/src/intel/citations.rs) uses a bounded queue of IDs. It only sends the relevant claim, structured fields and corrected excerpts to an eligible local judge. Publication checks the claim revision and the cited evidence again under the store lock. This catches corrections or speaker changes while a request was outstanding.

The result distinguishes support, contradiction, insufficient evidence, missing excerpts, uncertain answers and unavailable checks. A confidence below 0.7 is uncertain. Invalidated verdicts cannot appear as current evidence in Markdown. The result is advisory and cannot change the claim. The worker stops when recording ends. A final sweep can check claims made in consolidation.

The [reviewer](../../crates/ow-meeting/src/intel/review.rs) asks about the actual decision, action or risk. The [answer operation](../../crates/ow-meeting/src/state/review.rs) checks the role, lifecycle and revision. It updates the item and its linked clarification in a single persisted patch. Clearing a deadline also removes the older due-date field. A stale or rejected correction leaves the draft available for the host. Skipped answers are omitted from the clarification list. Future reports receive the accepted clarifications before the longer summary.

## Browser verification

The [embedded dashboard](../../crates/ow-meeting/webui/index.html) uses the same Rust server in tests as in the desktop application. The [browser scenario](../../tools/parity/meeting_dashboard.cjs) joins a host and a guest over loopback. A synthetic transcript starts at 550 turns. The test appends late speech and replaces the transcript with another of the same length.

- The host can rename a participant, assign a turn to that participant and restore the channel label. Both browsers see each change. The restored turn remains pinned after reopening. A guest cannot operate these host controls. Editing drafts survive another participant’s changes.
- Mobile navigation changes between live and saved meetings. The test covers Live, Notes, Captured, People, Report and Transcript, category filtering and opening a highlighted action. The readiness panel reports available sources before speech, and the dashboard shows finalization progress.
- Ribbon, Brief, Signal, Editorial and Handoff use actual meeting data. The test checks the timeline, decisions, section navigation, grouped owners, email preparation, saved view, full and summary print layouts and the restored document title. Clipboard and print are replaced by test functions. No email was sent.
- The host skips a question, reopens it, sees a rejected change with its draft intact, corrects the wording and verifies the new deadline after a reload. An external report remains pending until a simulated assistant submits it. The browser then downloads and deletes it.
- Archive tests cover pagination, keyword search, semantic fallback, opening another meeting, canceling deletion and confirming deletion. [Desktop model changes and semantic search](action-workflows.md#saved-meeting-actions-from-the-browser) have separate loopback tests.

The seven Python test modules for the meeting scheduler, semantic topic shifts, insight review, custom reports, state, export features and copy-on-write state passed 253 tests. The Rust checks include `citation_verdicts`, `insight_answers`, `export_documents`, `parity_vectors`, `parity_vectors_wave_b` and the library tests. With Node, Playwright and its Chromium available, run the browser check separately.

```powershell
cargo test -p ow-meeting --test transcript_parity browser_follows_late_audio_and_equal_length_replacement -- --ignored --exact
```

These tests do not exercise a signed-in assistant, physical microphone, native print dialog or the user's clipboard. [Replay and selection](meeting-dashboard.md), [paired records](paired-records.md), [desktop meeting actions](meetings.md) and [the differences log](../port/differences.md#rust-decisions) describe adjacent checks and implementation decisions.
