"""Two-way Nemotron and Parakeet Unified streaming check. Launched in a temporary profile by local_dictation.rs."""
import array
import json
import os
from pathlib import Path
import sys
import time

import numpy as np

from services.local_asr.nvidia import NvidiaRecognizer
from services.remote_asr import discovery
from services.remote_asr.client import RemoteConnection, pair_with_host
from services.remote_asr.engines import SpeechWorkerEngine
from services.remote_asr.host import DeviceRegistry, SpeechHost
from services.remote_asr.tls import ensure_host_identity
from services.speech.streaming_transcriber import NativePreviewLedger
from tests.fakes.remote import ListStore

# A failed loopback handshake must not start a LAN search from the test process.
discovery.find_host = lambda *args, **kwargs: None


def receive(port, unified):
    pair = pair_with_host("127.0.0.1", port, "246810", "Python test client")
    conn = RemoteConnection("127.0.0.1", port, pair.token, pair.fingerprint)
    ledger = NativePreviewLedger()
    clips = np.fromfile("clip.f32", dtype="<f4")
    lines = []
    timings = []
    try:
        assert conn.connect()["engine"]["streaming"]

        def push(session, audio, finish=False):
            return conn.request("stream", session=session, audio=audio,
                                language="auto", finish=finish)["events"]

        def check(audio, finish=False):
            events = push("main", audio, finish)
            if unified:
                assert len(events) == 1 and events[0]["id"] == "stream"
                assert events[0]["final"] == finish
                if finish:
                    assert round(events[0]["end"] * 1000) == len(clips) // 16
            else:
                timings.extend(word for event in events for word in event["words"])
            lines.append(ledger.apply(events))

        for i in range(0, len(clips), 12000):
            batch = clips[i:i+12000]
            check(batch)
            # Only Nemotron can handle simultaneous streams.
            if not unified:
                if i < 36000:
                    assert all(not e["text"].strip() for e in push("quiet", np.zeros_like(batch)))
                elif i == 36000:
                    conn.request("cancel_stream", session="quiet")
        check(np.empty(0, np.float32), finish=True)
        if not unified:
            assert timings and all(word["start"] <= word["end"] for word in timings), timings
            print(f"Received {len(timings)} words with timestamps", file=sys.stderr)
        Path("words.json").write_text(json.dumps(timings), encoding="utf8")
        Path("lines.json").write_text(json.dumps(lines), encoding="utf8")
    finally:
        conn.close()


class CpuBackend:
    device = device_info = "cpu"

    def __init__(self, key):
        self.words = []
        self.batches = 0
        self.model_name = key
        runtime = Path(os.environ["OPENWHISPER_RUNTIME_DIR"])
        model = os.environ["OW_PARAKEET_MODEL"]
        if key == "parakeet-unified-en":
            from services.local_asr.transcribe_engine import TranscribeRecognizer
            self.backend_id = "parakeet_unified"
            # The Python runtime ships its binding alongside transcribe-native.
            component = runtime.parent if runtime.name == "transcribe-native" else runtime
            sys.path.append(str(component))
            self.model = TranscribeRecognizer(str(component), model, "cpu")
        else:
            self.backend_id = "nemotron"
            self.model = NvidiaRecognizer(str(runtime), model, "cpu")

    def is_available(self):
        return True

    def stream_audio(self, session, audio, language, finish=False):
        events = self.model.stream(session, array.array("f", audio), language, finish=finish)
        self.batches += 1
        self.words.extend(word for event in events for word in event.get("words", ()))
        return events

    def cancel_stream(self, session):
        self.model.cancel_stream(session)


def serve(key):
    backend, store = CpuBackend(key), ListStore()
    engine = SpeechWorkerEngine(backend)
    host = SpeechHost(engine_provider=lambda: engine, registry=DeviceRegistry(store.load, store.save),
                      identity=ensure_host_identity("host"), host_name="Python test host")
    # Refuse a middle batch before the decoder sees it. The Rust client
    # must retry on the same stream without losing or duplicating audio.
    acquire = host._work_admission.acquire
    refused_at = None

    def refuse_once(still_connected):
        nonlocal refused_at
        if backend.batches == 2:
            if refused_at is None:
                refused_at = time.monotonic()
                return False
            assert time.monotonic() - refused_at >= 0.95
        return acquire(still_connected)

    host._work_admission.acquire = refuse_once
    try:
        port = host.start(port=0, bind="127.0.0.1", discovery_port=0)
        print(json.dumps({"port": port, "code": host.open_pairing()}), flush=True)
        sys.stdin.readline()
    finally:
        host.stop()
        backend.model.close()
    assert refused_at is not None
    assert backend.batches == len(json.loads(Path("lines.json").read_text(encoding="utf8")))
    assert backend.words == json.loads(Path("words.json").read_text(encoding="utf8"))


if __name__ == "__main__":
    receive(int(sys.argv[1]), sys.argv[2] == "parakeet-unified-en")
    serve(sys.argv[2])
