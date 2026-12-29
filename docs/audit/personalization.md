# Dictionary, snippets, cleanup profiles and app styles

Compared the clean Python 2.9.25 checkout at `59407954ab36bdc632de3250a27a9a54a12a5565` with the Rust working tree based on `1c11213e90933dca41b0fa63320a2e29bb037e5e` on Windows. The scope was saving and using these features in [A12](../port/map/a12-text-ai-personalize-services.md) and [A13](../port/map/a13-personalize-ui.md). The [existing decisions](../port/differences.md) about installed agents, their consent and recovery of profile edits still apply.

## Dictionary and correction review

Python's `services/cleanup/dictionary.py` and `ui_qt/dialogs/settings_dictionary.py` distinguish the spelling of a word from the ways it can sound. Rust's `ow-db/src/personalize.rs` and desktop controller now merge additional pronunciations when a word is added again. Two different words can share a pronunciation. Starring one changes which spelling wins on the next dictation. Search covers all 500 entries. An automatically learned word has no automatic replacement aliases.

The **New from your corrections** banner offers **Keep all**. A new word has an individual **Undo** button. Keeping or starring a correction clears the badge. Editing it makes it a personal word. The SQL operation checks that an undo target still awaits review so a stale window cannot erase a word that another window already kept, starred or edited. Relearning a forgotten spelling creates a new entry with a separate review.

Rust keeps pending reviews in a small SQLite table created on import or first learning. This allows older Rust profiles to open with their current schema version. An independent one-time import restores Python's New badges only on matching, untouched learned entries. Older local words without evidence of pending review stay as they were. Opening the page does not dismiss anything.

Python's `services/cleanup/settings.py` also stores instructions in `transcript_cleanup_rules`. The controller now imports those strings once, even when an earlier import already populated words and snippets. Each collection's import receipt commits with the corresponding rows. Reopening the same profile leaves locally edited and deleted rules alone.

**Move to dictionary** uses `ow-ai/src/text/dictionary.rs` to preview unconditional spelling rules. Applying recomputes against the current rows in one transaction. A saved spelling keeps existing variants, priority, protection and notes. A full dictionary or a word already at its variant limit keeps the rule if the new spelling cannot fit. Conditional, recasing-only, disabled and app-specific instructions remain rules. Rust checks the additional enable and scope fields because moving a scoped rule would silently make it global.

## Teach a new rule

The follow-up check covered [A03–20 and A03–23](../port/map/a03-ui-controller.md), A13–28 through A13–35, Python's `services/application_controller.py:1395–1427`, `ui_qt/dialogs/settings_cleanup_rules.py:347–618`, `ui_qt/dialogs/cleanup_rule_dialog.py` and `services/cleanup/transcript_cleanup.py:262–279`. The Rust service already supported polishing. The Settings page had saved typed text directly and lacked a dictation path.

With AI cleanup enabled, **Dictate** opens the ranked microphone and displays its name, level trace and remaining time. Stop or the native 60-second limit ends the take. Escape or leaving the page discards an active recording. The resulting transcript appends to any typed instruction. **Add rule** uses the same polishing step. A separate review lets the user choose the suggestion or original wording and edit it before saving. Declining review retains the original in this window's memory. An unavailable model returns the original for review without including a provider error body. A changed provider or model also falls back to the original so a pending instruction cannot silently switch destinations. Installed-agent consent is for dictation only, so rule polishing never invokes an installed agent.

The editor and SQLite repository check for duplicates and the 50-rule limit before polishing and again on save. Existing older rows remain editable. A stale editor cannot recreate a rule deleted elsewhere. A newly saved instruction is highlighted in the library. Explicit enable switches and editable rule names from the Rust editor remain available for existing profiles.

Python writes a temporary WAV. Rust runs the same resampling and metering pipeline in memory and sends only the clip to the selected speech engine. This avoids placing instructional audio in recovery, History, automatic paste or recordings folders. An active take blocks competing capture and backup, and appears in the Quit review. The desktop matches cancellation to the take ID. Settings discards any outstanding rule transcription on close to prevent late text or a background polishing request after leaving the page. The next session retains words already shown in the composer.

## Snippets

Reviewed `services/cleanup/snippets.py`, `ui_qt/widgets/snippets_panel.py` and `services/speech/dictation_pipeline.py`. The editor uses native trigger comparison and plain-text rendering from `ow-ai/src/text/snippets.rs`. The hints cover normalized duplicates, overlapping triggers, similar phrases and short single words. Formatted previews count the rendered text. Previewing never reads the clipboard. Duplicating a snippet requires separate approval for clipboard use because the new phrase may be spoken in a different context.

Settings saves a valid draft before New, Duplicate, changing selection, navigating away or closing. An invalid draft stays available for editing unless the user explicitly discards it. Whole-utterance and inline expansions keep their live dictation scope. The controller tests exercise the global switch and verify clipboard substitutions stay out of the cleanup request.

## Automatic profiles and styles

Compared `services/focus_context/catalog.py`, `services/cleanup/app_styles.py`, `services/cleanup/cleanup_profiles.py`, `services/runtime/transcription.py` and `ui_qt/dialogs/settings_styles.py`. Rust now uses the same app and site identities in `ow-ai/src/text/app_styles` and `ow-ai/src/text/profiles/targets.rs`. A recognized website gets its own category before any browser override. A title in a non-browser cannot select a website. A focused unknown app inherits Other. Terminal and code-editor formatting safeguards continue to apply. An explicit or matching automatic profile takes precedence over style instructions.

The editor distinguishes Work messages, Personal messages, Email and Other. **Follow style** uses the category tone, including Very casual, so category changes reach existing assignments. A saved category reaches the next eligible cleanup request and the corresponding local Stats category. The prompt describes the writing style without app names or window titles. Cursor text has its own permission. Installed agents retain the narrower dictation scope.

Simple assignments use Python's `app_style_overrides` preference, shared with MCP. Rust retains earlier direct tone choices, optional instructions and temporarily disabled rules in SQLite so updates preserve existing customization. The editor combines the two stores. Deleting an extended rule also removes a hidden earlier assignment for that name. MCP exposes the category without the private instruction.

Python suggests recent apps from the running session. The Rust picker offers the catalog and, with app awareness on, names already collected by local Stats. This reuses approved data without another live window scan. A name can also be typed directly.

## Verification

All 83 targeted Rust tests passed, including the following suites.

| Package | Test binaries | Passed |
| --- | --- | ---: |
| `openwhisper-app` | `personalization`, `routing_and_profiles`, `mcp_app_tools` | 36 |
| `ow-db` | `db_tests`, `legacy_python_db_compat` | 24 |
| `ow-ai` | `text_tests`, `parity_vectors_extended`, `cleanup_profiles` | 23 |

The controller tests use real disposable SQLite files for restart and migration, plus simulated focus, audio, speech and cleanup providers to inspect saved choices, transcription results and outgoing requests. The database tests also reproduce a profile imported before correction review existed. Focused Clippy with warnings denied passed.

The rule composer follow-up added two passing desktop controller tests to `personalization` and an `ow-audio` test using a shortened deadline. The checks exercise the selected microphone, cancellation, lost progress listener, competing recording, zero output files, polishing prompt, fallback, duplicate checks, rule limits, stale edit and application of approved wording to the next dictation. The audio and core library suites passed 156 tests, with five interactive tests excluded.

TypeScript and 49 tests across `personalization`, `ipc`, `ipc_tauri_contract` and `ipc_commands` passed. An isolated Vite production build passed the Dictionary, Learned rules, Snippets and Apps & styles sections of `tools/parity/studio_smoke.cjs` in headless Chromium at 1216 × 740 and at 650 × 660 with 130% text scaling. Those UI checks use the preview bridge. No real microphone, clipboard, window capture, global shortcut, installed agent or remote service was exercised here.
