# macOS system audio

[A25-18](../port/map/a25-meeting-capture-asr-diarize.md) describes ScreenCaptureKit. The current Python checkout also tries Core Audio Process Taps first in `meeting/capture_session.py` and `services/audio/echo_cancellation.py`. The matching Python implementations are `meeting/capture/coreaudio_tap.py`, `meeting/capture/sck_stream.py`, `meeting/platform.py` and `services/ai/meeting_setup.py`.

## Device selection and consent

[Device discovery](../../crates/ow-audio/src/backend.rs) checks the OS version and available APIs without opening a stream. Only a deliberate request through `request_screen_audio_permission()` asks for Screen Recording access. Listing endpoints and preflighting an existing grant never request that access.

1. On macOS 14.2 or later, the [Core Audio bridge](../../crates/ow-audio/src/macos/tap.rs) looks up the tap API at runtime. A private mono tap feeds a private aggregate device. It leaves speaker playback enabled. This route works independently of the Screen Recording preflight. The first actual capture may prompt for System Audio Recording Only. The probe reports API availability, as a denied tap can still produce silent blocks. The setup tone distinguishes signal from silence.
2. On macOS 13 or later with Screen Recording already granted, the [ScreenCaptureKit bridge](../../crates/ow-audio/src/macos/sck.rs) attaches only an audio output. Its display filter targets the first available display at 2 × 2 pixels and one frame per second. No screen image reaches OpenWhisper. Discovery and start each have a five-second limit. Stop waits up to two seconds and a late successful start requests stop again.
3. If the native open fails, [meeting capture](../../crates/ow-audio/src/meeting.rs), the recorder and [dictation echo cancellation](../../crates/ow-audio/src/echo.rs) can try the next permitted source, including recognized Core Audio virtual inputs. The fallback never substitutes a microphone for system audio.

The [audio check](../../crates/ow-audio/src/meeting/setup.rs) includes OpenWhisper's own output so it can listen for its test tone. Normal capture excludes the app through the ScreenCaptureKit flag or the Core Audio process object when the PID translates successfully. The latter follows Python's best effort if translation is unavailable.

## Implementation choices

- The Rust [worker](../../crates/ow-audio/src/macos.rs) owns the native session. Native callbacks copy Float32 samples to a bounded channel. The pipeline keeps normalized floats until the existing resampler and PCM conversion to avoid an extra round of quantization. The tap uses the aggregate input's rate, then the tap's rate, then the Python fallback of 48 kHz. ScreenCaptureKit requests 48 kHz stereo.
- Core Audio retains a copied I/O block. This avoids passing a raw Rust owner pointer to the callback. Dropping the owner stops and unregisters the block, destroys the aggregate, then destroys the tap. The binding signatures were checked against the [Core Audio declarations](https://docs.rs/objc2-core-audio/latest/src/objc2_core_audio/generated/AudioHardware.rs.html), [ScreenCaptureKit stream declarations](https://docs.rs/objc2-screen-capture-kit/latest/src/objc2_screen_capture_kit/generated/SCStream.rs.html) and [Core Media time encoding](https://docs.rs/objc2-core-media/latest/src/objc2_core_media/generated/CMTime.rs.html).
- [Input timestamps](../../crates/ow-audio/src/macos/buffers.rs) and Core Media presentation times are converted to Rust `Instant` using the relative host-clock offset. Invalid or unrelated timestamps use callback arrival time. A queued block captured before a resume is rejected even if delivered afterwards. Three seconds without valid blocks marks the stream inactive. The timeout starts after native startup, so a pending permission prompt does not consume the first-block grace period.

## Evidence and remaining platform checks

Windows tests with simulated devices cover version boundaries, a tap without Screen Recording, explicit refusal and fallback ordering, setup-only playback, planar and interleaved Float32 samples, 44.1 kHz, invalid formats, host timestamps, late paused audio, opening failure, stream shutdown and one-time release. The non-macOS guidance test is platform-gated to avoid opening a real stream on a Mac.

`cargo test --locked --offline -p ow-audio` passed 87 tests with five opt-in tests skipped. `cargo clippy --locked --offline -p ow-audio --all-targets --no-deps -- -D warnings` passed. The subsequent [integrated suite](verification.md) included the echo reference fallback. The native modules passed separate `rustc` metadata and `clippy-driver` checks targeting `aarch64-apple-darwin` with actual Objective-C dependencies and a temporary harness providing the surrounding backend types.

The full Apple-target Cargo check on Windows stopped in CPAL's `coreaudio-sys` build script because libclang was unavailable. The Apple SDK and platform linker were unavailable as well. No native permission requests or hardware capture ran. A signed Mac build still needs to verify grant, revocation, silent denial, startup with Screen Recording denied but audio granted, sample-clock alignment against the microphone, the setup tone and teardown across output changes.
