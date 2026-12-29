# Settings after a controller restart

Windows checks on the Rust working tree based on `1c11213e` compared with
OpenWhisper Python `59407954` (2.9.25). See A10, A11, A15 and A18.

[`settings_restart.rs`](../../src-tauri/tests/settings_restart.rs) saves
through the same controller methods as the four Settings pages. Each restart
drops the old controller and loads the profile from disk through
`bootstrap::load_settings_resilient`. A warning or fallback on malformed JSON
fails the test. A new controller reopens the separate backup preferences.
Checks read the UI settings, core keys, host status, model list and backup
status that the pages use when reopened.

| Page | Reference in Python | Checked after a restart |
| --- | --- | --- |
| Remote engine | `ui_qt/dialogs/settings_remote.py` lines 2056–2101 and 2591–2600, `services/remote_asr/service.py` lines 886–933, `ui_qt/dialogs/settings_host_mode.py` lines 2080–2116 | Custom port, pairing display name and address, Tailscale trust, record storage, model management, cleanup, speaker and meeting AI, Fast judgments, Agent Ask, Walkthrough write-ups, statistics privacy, host folder and both quotas. Revocations, zero quotas, resetting the folder and forgetting the host persist through a later edit on another page. |
| Downloads | `ui_qt/dialogs/settings_downloads.py` lines 2680–2698 and 3249 onward, `services/settings/core.py` lines 1521–1568 | Register a temporary GGUF fixture, select it, reopen Downloads data, select a built-in model and forget the custom model while keeping its source file. Verify Offline, Always and Ask across separate restarts. |
| Backup | `ui_qt/dialogs/settings_backup.py` lines 398–404 and 507–557, `services/storage/backup_manager.py` line 154 | Weekly schedule, retention, next run and destination. Turning scheduling off keeps the last folder for reuse and removes the next run. Explicitly clearing the folder at the controller also survives restart. The manual archive's include-recordings checkbox applies to that operation, as in Python. |
| Cleanup | `ui_qt/dialogs/settings_dialog.py` lines 4121–4163, `ui_qt/dialogs/settings_models.py` lines 1752–1921, `services/settings/core.py` lines 553–568 | Enabled state, preset under a custom prompt, reasoning, model sort, provider, installed agent and per-runner model choices. Disabling cleanup, removing a custom prompt, switching away from an agent, clearing the model and turning off reasoning all survive restart. |

## Failed writes

Two tests make the temporary settings path a directory to trigger a
repeatable save failure without changing OS permissions.

- Cleanup used to change the active runner and approval before the write.
  A later successful Downloads edit then persisted that failed selection.
  `AppController::apply_cleanup_runner` now publishes the change through
  `commit_core_settings` after the candidate settings have been saved.
- Forget Host used to remove the credential before writing the profile.
  A failed write could leave the old host on disk without its credential.
  `AppController::forget_remote_host` now saves removal before disconnecting
  and deleting the credential, following
  `services/remote_asr/settings.py` lines 269–278. The test checks the original
  host and memory credential after failure and their removal after retry.

## Scope

`cargo test -p openwhisper-app --test settings_restart` passed all six
tests after the two fixes. Both failure regressions failed against the
original implementations.

These are disk and controller restarts within one test process. Settings
and backup preferences use real files in temporary folders. Speech, audio,
credentials, shortcuts and clipboard use test doubles. The pairing display
fixture supplies no live host. These checks do not launch a desktop window,
open a connection, use OS credentials or prove a packaged application
relaunch on a user's computer.
