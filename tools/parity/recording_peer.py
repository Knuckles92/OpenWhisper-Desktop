"""Exercise the original Python SpeechHost with a Rust dictation client on loopback."""
import json
import threading
import time

from services.remote_asr.host import DeviceRegistry, SpeechHost
from services.remote_asr.tls import ensure_host_identity
from tests.fakes.remote import FakeEngine, ListStore


def wait_for(predicate):
    deadline = time.monotonic() + 8
    while not predicate():
        assert time.monotonic() < deadline, host.update_status()
        time.sleep(0.01)


class DelayedEngine(FakeEngine):
    def transcribe(self, audio, language):
        reply = super().transcribe(audio, language)
        if len(self.calls) == 2:
            decoding.set()
            assert finish_decode.wait(4)
            return {"text": "canceled result"}
        return reply


class RecordingHost(SpeechHost):
    legacy = False
    reload_once = False

    def _dispatch_unpacked(self, header, *args, **kwargs):
        if self.reload_once and header.get("op") == "transcribe":
            # Trigger Python's real refusal after recording_begin, without
            # closing the socket or starting a decode on this connection.
            self.reload_once = False
            settled = self._engine_settled
            self._engine_settled = lambda: False
            try:
                reply = super()._dispatch_unpacked(header, *args, **kwargs)
                assert reply["code"] == "engine_reloading", reply
                return reply
            finally:
                self._engine_settled = settled
        return super()._dispatch_unpacked(header, *args, **kwargs)

    def _dispatch(self, *args, **kwargs):
        reply = super()._dispatch(*args, **kwargs)
        if self.legacy:
            reply.pop("host_ms", None)
        return reply

    def _ready_message(self, device, engine):
        ready = super()._ready_message(device, engine)
        if self.legacy:
            ready["capabilities"].pop("recording_activity")
        return ready

    def _recording_request(self, header, payload, connection_id):
        result = super()._recording_request(header, payload, connection_id)
        sockets.append(connection_id)
        events.append((header["op"], header["recording_id"]))
        if len(events) == 1:
            # The Rust client must be able to cancel and start the next
            # take while this first acknowledgement is still in flight.
            first.set()
            assert resume.wait(3)
        return result


first, resume = threading.Event(), threading.Event()
decoding, finish_decode = threading.Event(), threading.Event()
events, sockets = [], []
engine, store = DelayedEngine(), ListStore()
host = RecordingHost(engine_provider=lambda: engine, registry=DeviceRegistry(store.load, store.save),
                     identity=ensure_host_identity("host"), host_name="Python recorder")
try:
    port = host.start(port=0, bind="127.0.0.1", discovery_port=0)
    print(json.dumps({"port": port, "code": host.open_pairing()}), flush=True)
    assert input() == "started" and first.wait(3)
    assert host.update_status()["recordings"] == 1
    assert "reason" in host.prepare_update()
    print("pending", flush=True)
    assert input() == "restarted"
    resume.set()
    wait_for(lambda: len(events) == 3 and not host.update_status()["requests"])
    first_id, current_id = events[0][1], events[2][1]
    assert first_id != current_id
    assert events == [("recording_begin", first_id), ("recording_end", first_id),
                      ("recording_begin", current_id)], events
    assert not engine.calls
    engine.model = "replacement-python-model"
    assert host.engine_changed() >= 1
    wait_for(lambda: host.update_status()["reconnecting_recording"])
    assert "reason" in host.prepare_update()
    wait_for(lambda: len(events) == 4 and not host.update_status()["reconnecting_recording"])
    assert events[-1] == ("recording_begin", current_id)
    assert host.update_status()["recordings"] == 1 and not engine.calls
    acquire = host._work_admission.acquire
    refused = []

    def busy_twice(still_connected):
        if len(refused) < 2:
            refused.append(time.monotonic())
            return False
        return acquire(still_connected)

    host._work_admission.acquire = busy_twice
    print("reclaimed", flush=True)
    assert input() == "saved"
    wait_for(lambda: len(events) == 5 and not host.update_status()["requests"])
    assert events[-1] == ("recording_end", current_id)
    assert len(refused) == 2 and refused[1] - refused[0] >= 0.95
    assert len(engine.calls) == 1 and host.update_status()["recordings"] == 0
    assert host.cancel_update(host.prepare_update()["token"])
    print("ready", flush=True)
    assert input() == "stop" and decoding.wait(4)
    print("decoding", flush=True)
    assert input() == "canceled"
    finish_decode.set()
    wait_for(lambda: len(events) == 7 and not host.update_status()["requests"])
    print("released", flush=True)
    assert input() == "next"
    wait_for(lambda: len(events) == 9 and not host.update_status()["requests"])
    assert len(engine.calls) == 3 and len(set(sockets[3:])) == 1
    host.reload_once = True
    print("reload", flush=True)
    assert input() == "recovered"
    wait_for(lambda: len(events) >= 12 and not host.update_status()["requests"])
    assert not host.reload_once and len(engine.calls) == 4
    saved_id = events[9][1]
    assert events[9:] == [("recording_begin", saved_id), ("recording_begin", saved_id),
                          ("recording_end", saved_id)], events[9:]
    assert sockets[9] != sockets[10] == sockets[11]
    host.legacy = True
    engine.model = "legacy-python-model"
    assert host.engine_changed() >= 1
    print("legacy", flush=True)
    assert input() == "finished"
    assert len(events) == 12 and len(engine.calls) == 5
finally:
    finish_decode.set()
    resume.set()
    host.stop()
