# Host statistics

Compared local hosting and paired computer statistics with OpenWhisper Python
`59407954`. The reference views are `ui_qt/dialogs/stats_dialog.py` lines
166–182 and 1759–1895. Data comes from `services/storage/host_stats.py`,
`services/remote_records/storage_inspector.py` and the shared fields in
`services/remote_asr/stats.py`.

## Stats window and navigation

I compared A32 with `ui_qt/dialogs/stats_dialog.py` lines 653–672 and
2185–2219. Stats opens independently so recording and editing can continue
in the main window. A second request restores the same window. Feature
links navigate the main app while Stats stays open. Switching to Host
mode still checks the edition and unsaved changes. Changing the paired
computer refreshes the shared statistics.

`src-tauri/src/stats_window.rs` restricts callers and accepts only named
destinations. `StatsWindow.tsx` reuses the existing Stats views. Closing
the native window releases its webview and polling timers. Python keeps
the closed dialog available for reuse. The Rust app uses its inline Stats
view if window creation fails or the desktop bridge is unavailable.

## Live host and clients

- `ow-remote` tracks speech successes and failures for the current sharing
  session. The desktop command `get_host_telemetry` returns the running state,
  engine, device, uptime, active work, connected devices, paired count, storage
  quota, usable disk space and optional per-device storage totals.
- `HostTelemetry.tsx` shows these values in Stats → Hosting. The quota bar
  warns at 85%. The low disk warning starts below 5 GiB after the same 1 GiB
  reserve used by uploads. The session refreshes every three seconds while
  this view is open. Folder scans run on a blocking worker and successful
  storage results are reused for 30 seconds to limit disk activity.
- `ow-db/src/host_stats.rs` records the latest successful activity per
  client in each period. Rows show requests, failures, decode speed and
  average duration or average request time, audio duration, stored records
  and bytes, and connection status or last activity. Local rows open host
  settings. Paired summaries show performance only. The wire payload omits
  device IDs and last activity even when client names are shared.

## Local days and periods

The Host dashboard reads today’s local totals, including failures, audio time, average decode time, fifteen-minute activity and the 24 most recent speed measurements. It shows each paired computer’s activity separately. The seven-day total in Stats continues to cover a full week. A single database read supplies the two views. Legacy timestamps without an offset are local wall time.

The Python peer in `crates/ow-db/tests/python_usage.rs` compares local and hosting totals, periods, grids and chart data. The contract check also reads the nine Python host services and compares 84 field names used by the desktop. The `hostActivity` tests check the daily display in addition to the telemetry tests below.

## Intentional differences

Both versions group historical usage by client name and keep the first
available device ID in each group. The Rust host uses that ID to match
storage and live connections. Name fallback is restricted to groups without
an ID to avoid substituting another computer after a name change.
A known zero bytes usable triggers a low disk warning.
An unavailable capacity reading shows a dash. Python displays a dash in
both cases, which can conceal a full disk.

## Verification

- The Tauri mock test checks repeated requests and rejects a secondary
  window as an opener. The 33 focused `historyStats` and
  `ipc_tauri_contract` tests passed. The two-page, headless
  [Stats scenario](../../tools/parity/stats_window.cjs) passed against the
  built UI with a simulated desktop bridge. It covers navigation, changes
  to paired settings, period selection, reopening and a failed open.
  OS-level minimize and focus behavior still requires a desktop session.
- Three `ow-db` host statistics unit tests passed, including latest activity
  after a failed request and removal of local-only fields from shared data.
- Two `ow-remote` tests passed for TLS speech over loopback and disk reserve
  on separate record volumes. The desktop `remote_ai` test
  `a_host_remembers_its_computers_and_what_it_did_for_them` passed for
  pairing, storage, session counters and privacy.
- The `hostTelemetry`, `historyStats`, `stats_charts` and
  `ipc_tauri_contract` UI suites passed all 34 tests. An isolated production
  UI build passed `studio_smoke.cjs --desktop-layout` at 1216×740 and at
  650×660 with 130% text. Checks include live status and client performance,
  Enter and NumpadEnter, cancelling Reset, and year chart navigation.

Tests used a fake speech engine, injected disk availability, temporary
storage and a browser preview. Physical devices, a second computer and
actual disk exhaustion were outside these checks.
