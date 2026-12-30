# Release checks, downloads and handoff

I compared the Windows working tree based on Rust `1c11213` with OpenWhisper 2.9.25 at `D:\coding\whisper_local`, revision `59407954`. The A16 comparison used `services/update/app_update.py`, `app_update_apply.py`, `verified_download.py`, `ui_qt/dialogs/app_update_dialog.py` and the Python tests for rate limits, release tracks, download fallback and handoff. See [packaging](packaging.md) for the A34 edition and installer checks.

## What changed

The release client persists `update_api_retry_at` across checks and profile reloads. A GitHub rate limit on either channel triggers a check of the latest public stable tag on that same repository. The fallback requests the checksum list and package sizes without downloading the packages. A missing digest or unknown size allows notification only. Loopback feeds bypass the GitHub cooldown. The release page button opens the configured repository, never a link from release notes.

`ow-platform/src/updater/delivery.rs` selects only the installed edition and platform. A registered Windows installation can use a verified ZIP when eligible, otherwise verified Setup. A failed native download offers Setup separately when available. A packaged Apple Silicon app can open the verified DMG. Other installations get the notification and can use their package manager. The controller checks the channel, version, URL, digest and current installation again before starting.

The worker checks the byte count and SHA-256 before preparing files or opening an installer. Gateway failures can retry through the same release asset’s GitHub API endpoint. Stop applies only to the named transfer and removes unfinished work. Both Settings and Software Updates show actual progress. A failed launch leaves the app open. Only a confirmed handoff can invoke the normal guarded Quit path. The desktop checks active work and unsaved Walkthrough edits before starting and reviews any new work again before exiting.

## Interrupted updates

The A16 follow-up compared the two directory renames in `services/update/app_update_apply.py` with the transaction journal in `ow-platform/src/updater.rs`. A crash can interrupt either rename before the new state is durable. Recovery now checks the installed executable, manifest and rollback tree before deciding which installation is active. A legacy journal needs a verified matching manifest to move a tree. An unrelated repair or uncertain identity keeps the files available for diagnosis. A failed restore keeps recovery information for retry.

Windows startup dispatches eligible recovery to the verified helper before entering the application gate, so the desktop cannot hold its own executable open during a restore. The installed helper reports failures directly when no desktop can receive them. A rollback notice handed to the desktop remains visible in Compact mode. Health acknowledgement requires readable embedded UI assets and a successful database check. Tests use temporary installations, fake system integrations and a headless webview preview.

## Intentional differences and limits

- Release builds check `Knuckles92/OpenWhisper-Desktop`, never the Python release channel. A builder can set `OPENWHISPER_RUST_UPDATE_REPO` to another repository in `owner/name` form at compile time. Debug builds have no default and contact nothing. The local test feed uses `OPENWHISPER_UPDATE_FEED_URL`.
- Python marks betas only with GitHub’s prerelease flag. This app also publishes tags such as `v0.1.0-alpha.2`. They sort before `0.1.0` and count as prereleases even if the flag was missed. Only copies with “Get beta updates” on are offered them. While no stable release exists, the stable track reports that instead of an error.
- Rust packages use the existing verified ZIP and manifest format. The Windows fallback opens visible Setup and macOS opens the verified disk image. This preserves the system installer’s prompts for installation location, privileges and replacement. Automatic macOS bundle replacement and silent Windows Setup are outside this implementation.
- The installer refuses to begin while there is unsaved or active work. Python can ask whether to abandon it. The desktop also retains its normal Quit review when new work begins during a transfer. A user who declines to quit may need to retry after the helper times out.
- The worker retries gateway errors with a new verified transfer. It discards partial bytes on failure instead of retaining a resumable package. This avoids reusing bytes from an earlier attempt. Stop takes effect between reads and verification steps. A blocked network read can delay it.
- The release notes panel keeps the returned text inert. This prevents externally supplied markup from creating active links. The separate Releases action is available only for the compiled GitHub source.

## Checks

- `cargo test --locked --offline -p ow-platform --lib -- updater::` passed 27 tests in the focused recovery run. These include rate limits across restarts, rejected redirects, wrong repository tags, bad metadata, incompatible targets, changed offers, download failures, cancellation and transaction recovery. Clippy passed for all platform targets with warnings denied and dependency linting disabled.
- The focused `shell_parity_e2e` and `controller_e2e` run passed three tests covering a loopback ZIP with a fake launcher, progress, both health requests, the IPC result and invalid inputs. The desktop quit tests cover interrupted work and stale confirmation.
- `npm --prefix ui test -- appUpdates uploadQueue ipc.test ipc_tauri_contract ssr_smoke` passed 50 tests, including refusal to quit on missing, stale, canceled and unrelated progress events. Type checking and an isolated production UI build passed.
- `node tools/parity/studio_smoke.cjs --updates --screenshots` passed at 1216 × 740 and 650 × 660 with 130% text in the smaller view. It exercised notification-only behavior, progress events, Stop and retry through a browser fixture.

No macOS disk image, elevated Windows setup or signed release was launched.

`.github/workflows/update-test.yml` installs an older Windows build and updates it through its own window from a local feed. A broken release must roll back and say so, then a good one must install, restart and keep the settings.

## Publishing a release the updater can use

1. Set the version in the root `Cargo.toml`. The app compares this built-in version with release tags, and the release build refuses any other version.
2. Tag the release `v` plus that exact version, for example `v0.1.0-alpha.2`. Tick GitHub’s prerelease box for alphas and betas.
3. Attach the files from the `openwhisper-release-candidate` artifact without renaming them. Windows needs `OpenWhisper-<version>-win64.zip` for the in-app update, `OpenWhisper-Setup-<version>.exe` for new installs and as the fallback, and `SHA256SUMS`. With only Setup attached, the app downloads and opens Setup instead.
4. Copies older than `0.1.0-alpha.2` have no update source, so their users install that version by hand.
