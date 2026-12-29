# Interrupted meetings on a disconnected recording drive

Checked on Windows on 2026-12-29. The Rust working tree was based on
`1c11213e90933dca41b0fa63320a2e29bb037e5e`. The clean Python checkout at
`D:\coding\whisper_local` was `59407954ab36bdc632de3250a27a9a54a12a5565`.
The comparison covers A24-37 through A24-40 and A28-61.

## Discovery and retry

Python's `meeting/recovery.py` skips reconciliation when a recording folder is
absent. It still asks `meeting/persist/repository.py::find_interrupted_meetings`
for sessions requiring recovery, then excludes live owners and deferred cards.
I called `find_recoverable_meetings` from the Python checkout using a temporary
data directory and a repository stub returning one stale `needs_recovery` row.
It returned one meeting with its folder present, one after renaming the parent
out of reach and one after restoring the parent. The scan left the missing
location untouched.

Both new Rust desktop tests initially found zero meetings while the drive was
absent. The old folder move could also report success without moving any files.
Changing the destination while leaving existing recordings behind could lose
the individual assignments when the old folder could not be enumerated.

Rust now lists interrupted local meetings whose approved parent is missing.
Recovery shows the folder and a **Retry** button. Reconnecting and retrying
reruns ownership and audio checks. Other available meetings can still be
recovered. A move from a missing source with assigned recordings fails before
the settings change. Choosing to leave files in place retains only uniquely
owned, correctly named direct children of the approved folder. This permits
new recordings elsewhere without granting permission to scan unrelated files
on the old drive.

Python lists a missing recording through the usual recovery flow. Rust
withholds **Finalize** and **Discard** until a fresh scan finds the recording.
This prevents retiring a meeting as empty or deleting its database entry
when the audio is merely unreachable. An individual missing recording in an
accessible parent does not trigger a drive reconnect prompt. A meeting that
was explicitly discarded stays gone.

## Verification

All recordings, database copies and folder changes used disposable directories.
Renaming the selected folder or its parent simulated loss of access. The Rust
tests used scripted speech and no physical recording devices.

| Check | Observed result |
| --- | --- |
| `cargo test -p openwhisper-app --test python_meeting_recovery` | 12 passed. A paused Python fixture contained an existing corrected turn, a converted prefix, 48 kHz audio with a torn sample and an orphan loopback WAV. With the drive offline, recover and discard left the transcript, session state and assigned path unchanged. The retained assignment survived closing SQLite and reopening the profile. Reconnecting recovered four turns exactly once, including the original edit. Source and retained PCM bytes were unchanged. The native discard case stayed absent across another disconnect and reconnect. |
| `cargo test -p ow-meeting --test capture_asr_diarize recovery` | 3 passed. A drive disappearing after discovery blocked both the stale recovery and direct deletion calls. A placeholder remained unusable after reconnection until a new scan. Removing just the child folder produced no offline-drive prompt. |
| `cargo test -p ow-db --lib storage::` | 5 passed, including rollback after a failed settings write and moving only uniquely assigned local folders. |
| `npm --prefix ui run test -- src/__tests__/meetingRecovery.test.tsx` | 5 passed. The unavailable row showed the reconnect hint, path and retry button. It had no Finalize or Discard controls, including with an earlier discard confirmation selected. Other rows retained both actions. |
| `npm --prefix ui run typecheck` and `cargo clippy -p ow-meeting -p ow-db --lib --tests --no-deps -- -D warnings` | Passed. |

The simulation exercises an unavailable path at discovery, between discovery
and an action, and across a restart. It does not exercise a physical unplug
during a filesystem write, device-specific I/O errors, a change of drive letter
or an unmounted filesystem whose empty mount point remains accessible. An
older recording outside the profile without an approved folder assignment
still requires selection of its original folder.
