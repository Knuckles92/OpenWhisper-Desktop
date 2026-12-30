# Meeting audio checks

The comparison used Python 2.9.25 at `59407954`. The implementation follows `ui_qt/ui_controller.py`, `ui_qt/dialogs/meeting_setup.py`, the Linux and system audio dialogs, `meeting/capture/linux_audio.py`, `meeting/capture_session.py` and `services/runtime/meeting.py`. It covers the platform notice, setup, startup and failure paths in A03, A05, A24 and A25.

## What happens at startup

The [desktop controller](../../src-tauri/src/meeting_runtime.rs) checks the platform notice even when the request arrives from a shortcut, tray or call detection. The main window presents the Linux introduction or the unsupported-platform acknowledgements. A shortcut cannot silently acknowledge that notice or start recording through it.

For a real meeting with system audio enabled, the [audio preflight](../../crates/ow-audio/src/system_audio.rs) runs before opening capture. Linux distinguishes missing tools, an unreachable audio service and missing output or monitor sources. The dialog offers a guide and copyable diagnostic commands. OpenWhisper does not run installation commands or reconfigure the audio service. Each `pactl` call has a 1.8 second timeout and the desktop probe has an eight second deadline. The [Linux recorder](linux-loopback.md) pins capture to the selected monitor. The [sample clock](../../crates/ow-audio/src/monitor_clock.rs) measures elapsed time in frames to distinguish delayed delivery from loss. The setup tone separately checks for an audible signal.

On macOS a [Core Audio tap or ScreenCaptureKit stream](macos-loopback.md) can supply the system mix. The setup check describes the audio-only grant separately from the fallback Screen Recording grant. An explicit request for that fallback runs on the main thread. The Tauri bundle and DMG include microphone, audio capture, screen capture and Apple Events usage descriptions.

A failed probe or failed initial stream open returns to [the same decision](../../ui/src/components/ConsentPromptModal.tsx). Retrying rechecks the current output. Continuing without system audio affects one meeting and leaves the saved preference alone. Canceling releases the speech lease and prevents an empty recovery entry. Retry cannot answer a different consent request. Python can fall back automatically on a Mac. Rust asks first so the user knows when the transcript could omit the other participants. Windows and headless capture keep their existing optional output policy. Demo and mic-only sessions skip this preflight.

## Verification

The following checks used synthetic devices and child processes, temporary profiles and the browser preview. The timeout test uses the Rust test executable in listing mode to exercise the real pipes without opening a recording device. Clock tests use the schedules from Python’s `tests/test_meeting_linux_capture.py`. A separate direct Python check used one-second bursts, a 1.8 second stall and a four-second outage. The maximum step error and first timestamp after the outage agreed with Rust within ten nanoseconds on these synthetic inputs.

```powershell
cargo test -p ow-audio --lib -- pactl_runner monitor_clock pulse::tests linux_loopback macos_tap system_audio::tests
cargo test -p ow-platform --lib mac_access::tests
cargo test -p openwhisper-app --lib --test meetings -- system_audio_tests required_system_audio_open_failure
node tools/parity/studio_smoke.cjs --startup
```

The tests covered failed opens after successful detection, retry, refusal, microphone-only startup, unrelated approvals, output timeouts, missing tools, normal startup and platform acknowledgement. Native window management, physical output switching, permission prompts, PulseAudio and PipeWire streams and Apple audio hardware remain untested in this Windows run.
