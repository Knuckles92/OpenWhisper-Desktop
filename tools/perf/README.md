# Measuring OpenWhisper performance

Use the [current Python source](../../docs/PARITY.md#start-a-comparison) and the same hardware, engine, model and audio for comparisons. Record the two revisions and the machine details alongside results. Separate cold startup, steady-state transcription and delivery to another app.

## Local benchmark

Run from the repository root. Use a fresh output directory for each comparison.

```powershell
cargo run --locked --release -p ow-cli --bin openwhisper-cli -- perf-bench --iterations 9 --out-dir target/perf
python -B tools/perf/check_budgets.py --out target/perf --report --output target/perf/performance-report.md
```

The CLI benchmark uses a simulated decoder. Open the generated Markdown report and check which rows have measurements. A passing row applies only to that metric. Missing samples or missing Python baselines leave the comparison open. [budgets.json](budgets.json) includes historical targets and references from the earlier port.

For actual desktop timings, see [startup and first frame](../../docs/RUST_PARITY_AUDIT.md#windows-startup-and-first-frame) and [dictation delivery](../../docs/RUST_PARITY_AUDIT.md#dictation-delivery-and-timing). The [older performance recipes](https://github.com/Knuckles92/openwhisper-rs/blob/43fce6ab23f68f2fd9cb4986ac9de8f9e8752523/tools/perf/README.md) use the C++ project and its Catch2 tests.

## Comparing the Rust and Python speech workers on Windows

Use `compare_speech.py` for local file transcription with real models. The Rust runner
uses the release build of the desktop audio decoder, scheduler and speech backend.
Python runs the source checkout's `LocalSpeechBackend` and its normal worker subprocess.
Both use the same model files and native runtime directories. Run on a quiet machine.

Provide two mono PCM16 WAVs at 16 kHz, ideally one under 10 seconds and one over 30 seconds
to exercise window splitting. The Python checkout needs a working `.venv`. The parent script
requires Python 3.11 or later. Adjust these paths to the installed components.

```powershell
cargo build --release --locked -p ow-cli --example speech_bench
$profileRoot = Join-Path $env:LOCALAPPDATA 'OpenWhisper'
python tools/perf/compare_speech.py --source D:/coding/whisper_local `
    --models "$profileRoot/speech-models" `
    --transcribe "$env:LOCALAPPDATA/Programs/OpenWhisper/_internal/bundled_components/asr-transcribe" `
    --nemo "$profileRoot/components/asr-nvidia-cuda" `
    --short target/speech-bench/short.wav --long target/speech-bench/long.wav `
    --rounds 4 --warm 5 --out target/speech-bench/results.jsonl
```

The default matrix covers Parakeet Unified EN on Vulkan and CPU, plus Parakeet v3
and Nemotron 3.5 on CUDA and CPU. Narrow it with `--keys parakeet-v3 --devices gpu`,
for example. Each round starts two fresh processes in alternating order. After
worker and model loading, each process transcribes the short WAV once, repeats it
`--warm` times, then transcribes the long WAV twice. The displayed warm short time
is the median of the repeats. The displayed long time is the second pass.

Choose a new output file for each run. The first JSONL record contains file hashes
and the clip order. Every other record contains one session's load time and an
ordered list of timings, window lengths and transcript hashes. Check for any
window or text mismatches before interpreting the timings. This test excludes
GUI startup, live capture, clipboard transfer and text cleanup.
