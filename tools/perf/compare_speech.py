"""Paired Windows speech benchmarks. See --help. The parent saves hashes, never transcripts."""

import argparse
import hashlib
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import time
import wave
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
GPU = {"parakeet-unified-en": "vulkan", "parakeet-v3": "cuda", "nemotron-3.5": "cuda"}


def python_trial(trial):
    sys.path.insert(0, trial["source"])
    from services.local_asr import audio, cache
    from services.local_asr.catalog import MODELS
    from services.update import components
    from transcriber.optional_backend import LocalSpeechBackend

    # Pin discovery to exactly the files selected for Rust. In particular the CUDA
    # runtime also supports explicit CPU, without a separate CPU-only installation.
    key, device = trial["key"], trial["device"]
    cache.model_dir = lambda _: Path(trial["model"]).parent
    components.component_dir = lambda _: trial["runtime"]
    if Path(cache.load_path(key)).resolve() != Path(trial["model"]):
        raise RuntimeError("Python selected a different model")
    started = time.perf_counter()
    backend = LocalSpeechBackend(MODELS[key].backend, key, device)
    try:
        backend.reload_model()
        load_ms = (time.perf_counter() - started) * 1000
        if not backend.is_available() or backend.device != device or backend.cpu_fallback_note:
            raise RuntimeError(backend.last_error or backend.device_info)
        if Path(components.active_component_dir(backend.runtime_component)).resolve() != Path(
            trial["runtime"]
        ):
            raise RuntimeError("Python selected a different runtime")

        def windows(path, lengths):
            for offset, pcm in audio.windows(path):
                lengths.append(len(pcm))
                yield offset, pcm

        rows = []
        for path in trial["files"]:
            lengths = []
            started = time.perf_counter()
            text = backend.join_texts(backend.transcribe_windows(windows(path, lengths), "en"))
            ms = (time.perf_counter() - started) * 1000
            rows.append({"ms": ms, "text": text, "samples": lengths})
        return {"load_ms": load_ms, "device": backend.device, "rows": rows}
    finally:
        backend.cleanup()


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def wav_info(path):
    with wave.open(str(path)) as wav:
        if (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) != (
            1,
            2,
            16000,
        ):
            raise ValueError("Expected mono 16 kHz signed PCM16 WAV")
        return {"samples": wav.getnframes(), "sha256": digest(path)}


def run(command, trial, folder):
    # Reuse the same isolated local directory so the driver can cache shaders.
    local = folder / "local"
    local.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        env = dict(
            os.environ,
            OPENWHISPER_DATA_DIR=temp,
            LOCALAPPDATA=str(local),
            APPDATA=temp,
            TEMP=temp,
            TMP=temp,
            PYTHONUTF8="1",
            HF_HUB_OFFLINE="1",
            PYTHONDONTWRITEBYTECODE="1",
        )
        proc = subprocess.run(
            command,
            check=False,
            cwd=temp,
            env=env,
            input=json.dumps(trial),
            capture_output=True,
            encoding="utf-8",
            errors="replace",
            timeout=300,
        )
        if proc.returncode:
            raise RuntimeError(f"{command[0]} exited {proc.returncode}\n{proc.stderr[-3000:]}")
        result = json.loads(proc.stdout)
    if result["device"] != trial["device"]:
        raise RuntimeError("wrong device")
    for row in result["rows"]:
        text = row.pop("text").strip()
        if not text:
            raise RuntimeError("empty transcript")
        row["sha256"] = hashlib.sha256(text.encode()).hexdigest()
        row["words"] = len(text.split())
    return result


def run_pair(commands, block, trial, folder, marker):
    order = ("rust", "python") if block % 2 == 0 else ("python", "rust")
    if not marker:
        return {app: run(commands[app], trial, folder) for app in order}
    # A separate, lightweight observer touches the marker during competing builds.
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        stamp = marker.stat().st_mtime_ns
        if time.time_ns() - stamp < 4_000_000_000:
            time.sleep(1)
            continue
        pair = {}
        for app in order:
            pair[app] = run(commands[app], trial, folder)
            if marker.stat().st_mtime_ns != stamp:
                print(
                    f"Build activity during {trial['key']} {trial['device']}, retrying pair",
                    flush=True,
                )
                break
        else:
            return pair
    raise TimeoutError("No quiet interval for this pair in ten minutes")


def main():
    parser = argparse.ArgumentParser(
        description=__doc__,
        epilog=(
            "Build with cargo build --release -p ow-cli --example speech_bench. "
            "Use Python 3.11+ and two mono 16 kHz PCM16 WAVs. Runs serially, alternating "
            "the first app each round. The Python checkout needs its normal .venv."
        ),
    )
    for name in ("source", "models", "transcribe", "nemo", "short", "long", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--keys", nargs="+", choices=GPU, default=list(GPU))
    parser.add_argument("--devices", nargs="+", choices=["gpu", "cpu"], default=["gpu", "cpu"])
    parser.add_argument("--rounds", type=int, default=4)
    parser.add_argument("--warm", type=int, default=3)
    parser.add_argument(
        "--busy-marker",
        type=Path,
        help="Existing file touched by a build monitor while the machine is busy",
    )
    args = parser.parse_args()
    commands = {
        "rust": [ROOT / "target/release/examples/speech_bench.exe"],
        "python": [
            args.source.resolve() / ".venv/Scripts/python.exe",
            "-B",
            Path(__file__).resolve(),
            "--worker",
        ],
    }
    if args.rounds < 1 or args.warm < 1:
        parser.error("rounds and warm must be positive")
    clips = {"short": args.short.resolve(), "long": args.long.resolve()}
    meta = {k: wav_info(v) for k, v in clips.items()}
    files = ["short"] * (args.warm + 1) + ["long", "long"]
    specs = json.loads((args.source / "services/local_asr/models.json").read_text(encoding="utf-8"))
    cases = {}
    for key in args.keys:
        spec = next(f for f in specs[key]["files"] if f["name"].endswith(".gguf"))
        model = (args.models / key / spec["name"]).resolve()
        if digest(model) != spec["sha256"]:
            raise ValueError(f"{key} does not match the catalog")
        unified = key == "parakeet-unified-en"
        runtime = (args.transcribe if unified else args.nemo).resolve()
        dll = runtime / (
            "transcribe-native/transcribe.dll" if unified else "bin/nemo_speech_asr_c.dll"
        )
        cases[key] = (
            model,
            runtime,
            {
                "model_sha256": spec["sha256"],
                "dll_sha256": digest(dll),
                "runtime": json.loads((runtime / "manifest.json").read_text())["version"],
            },
        )
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open("x", encoding="utf-8") as output:

        def save(record):
            print(json.dumps(record), file=output, flush=True)

        save(
            {
                "clips": meta,
                "order": files,
                "models": {k: case[2] for k, case in cases.items()},
                "platform": platform.platform(),
                "rust_exe_sha256": digest(commands["rust"][0]),
            }
        )
        for block in range(args.rounds):
            for device in args.devices:
                for key, (model, runtime, _) in cases.items():
                    lane = GPU[key] if device == "gpu" else "cpu"
                    trial = {
                        "key": key,
                        "device": lane,
                        "model": str(model),
                        "runtime": str(runtime),
                        "source": str(args.source.resolve()),
                        "files": [str(clips[f]) for f in files],
                    }
                    pair = []
                    results = run_pair(
                        commands, block, trial, args.out.resolve().parent, args.busy_marker
                    )
                    for app, result in results.items():
                        rows = result["rows"]
                        for row, name in zip(rows, files, strict=True):
                            if sum(row["samples"]) != meta[name]["samples"]:
                                raise RuntimeError(f"{app} did not process all the audio")
                        save(dict(block=block, key=key, app=app, **result))
                        pair.append([(r["samples"], r["sha256"]) for r in rows])
                        warm = statistics.median(r["ms"] for r in rows[1:-2])
                        print(
                            f"{block + 1} {key} {lane} {app} load {result['load_ms']:.1f}, "
                            f"first {rows[0]['ms']:.1f}, warm {warm:.1f}, long {rows[-1]['ms']:.1f} ms",
                            flush=True,
                        )
                    if pair[0] != pair[1]:
                        print(
                            "WARNING: window lengths or transcripts differed",
                            flush=True,
                        )


if __name__ == "__main__":
    if sys.argv[1:] == ["--worker"]:
        print(json.dumps(python_trial(json.load(sys.stdin))))
    else:
        main()
