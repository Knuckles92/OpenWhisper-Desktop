"""Loopback peer for the ignored desktop tests. Run only in a disposable profile."""
import json
import os
import sys
from pathlib import Path

from services.remote_asr import discovery
from services.remote_asr.client import RemoteConnection, pair_with_host
from services.remote_asr.host import DeviceRegistry, SpeechHost
from services.remote_asr.tls import ensure_host_identity
from services.remote_records.host_store import HostRecordStore
from services.remote_records.kinds import DictationRecords, MeetingRecords
from services.remote_records.sync import RecordSync
from services.remote_records.walkthrough_kind import WalkthroughRecords
from services.storage.database import DatabaseManager
from tests.fakes.remote import FakeEngine, ListStore

# A failed loopback handshake must not start a LAN search from the test process.
discovery.find_host = lambda *args, **kwargs: None


def chunked_recording(repo, root, owner, stamp):
    """Two channels, a gap and a fractional negative mean across a 10 s boundary."""
    import struct
    import wave
    from meeting.audio_playback import build_playback

    spool = root / "chunk-only"
    spool.mkdir(parents=True)
    repo.create_meeting(id="chunk-only", title="Chunk timing", status="ended",
                        started_at=stamp, ended_at=stamp, origin_device_id=owner,
                        host_token="private", guest_token="private", spool_dir=str(spool))
    for seq, (channel, time, value) in enumerate([
        ("mic", 0.125, 4000), ("mic", 9.875, -401), ("loopback", 9.9375, 200),
    ]):
        path = spool / f"{channel}-{seq}.wav"
        with wave.open(str(path), "wb") as wav:
            wav.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
            wav.writeframes(struct.pack("<h", value) * 4000)
        repo.register_chunk(meeting_id="chunk-only", channel=channel, seq=seq,
                            file_path=str(path), start_s=time, duration_s=0.25,
                            sample_rate=16000, asr_status="done")
    reference = Path(build_playback(repo, "chunk-only"))
    Path("expected-mix.wav").write_bytes(reference.read_bytes())


def serve():
    from meeting.persist.repository import SqlMeetingRepository

    db = DatabaseManager(db_path=str(Path("peer.db").resolve()))
    repo = SqlMeetingRepository(db=db)
    guides = WalkthroughRecords(str(Path("captures").resolve()))
    kinds = {
        "walkthrough": guides,
        "dictation": DictationRecords(str(Path("recordings").resolve()), database=db),
        "meeting": MeetingRecords(str(Path("meetings").resolve()), repository=repo),
    }
    store = HostRecordStore(str(Path("records").resolve()), kinds)
    devices = ListStore()
    server = SpeechHost(
        engine_provider=lambda: FakeEngine(),
        registry=DeviceRegistry(devices.load, devices.save),
        identity=ensure_host_identity("identity"),
        host_name="Python record host",
        records_enabled=lambda: True,
        records=store.handle,
        records_summary=store.summary,
        record_kinds=lambda: tuple(kinds),
    )
    try:
        port = server.start(bind="127.0.0.1", port=0, discovery_port=0)
        print(json.dumps({"port": port, "code": server.open_pairing()}), flush=True)
        line = sys.stdin.readline()
        if not line:
            return
        expected = json.loads(line)
        owner = expected["owner"]
        entry = db.get_history_entry_by_id(expected["dictation"])
        assert entry.text == "A shared sentence" and entry.origin_device_id == owner
        assert entry.raw_text == entry.text and entry.cleaned_text == "A shared sentence."
        assert entry.app_name is None
        assert entry.source_name == "Quick Record · Notes"
        rows = repo.export_meeting_rows(expected["meeting"])
        assert rows["session"]["title"] == "Daily review"
        assert rows["session"]["origin_device_id"] == owner
        assert rows["segments"] and rows["segments"][0]["text"] == "A meeting segment"
        assert not kinds["meeting"].stored_files(owner, expected["meeting"])
        guide = guides.bundle(owner, expected["walkthrough"])
        assert guide.record["metadata"]["shot_count"] == 1
        assert "files/shot-1.png" in guide.files
        assert "files/walkthrough_meta.json" not in guide.files
        assert all(not key.endswith(".wav") for key in guide.files)

        # Seed Python-native rows with no Rust record folders. None of the
        # private fields or files for other devices should cross the wire.
        from datetime import datetime, timezone
        from services.storage.models import TranscriptionHistory
        from tests.test_remote_records import _wav

        stamp = datetime.now(timezone.utc).isoformat()
        folder = Path(kinds["dictation"]._device_folder(owner))
        folder.mkdir(parents=True, exist_ok=True)
        wav = _wav(folder / "voice.wav", seconds=0.25)
        for key, device in [("native", owner), ("private", "different-device")]:
            db.put_history_entry(TranscriptionHistory(
                id=key, text="Native copy", raw_text="native copy", timestamp=stamp,
                model="Python", title="Memo", app_name="Private application",
                origin_device_id=device, audio_file=wav if key == "native" else None,
            ))
        spool = Path(kinds["meeting"]._device_meetings_root(owner)) / "audio-only"
        spool.mkdir(parents=True)
        repo.create_meeting(id="audio-only", title="Recorded on laptop", status="ended",
                            started_at=stamp, ended_at=stamp, origin_device_id=owner,
                            host_token="private", guest_token="private", spool_dir=str(spool))
        if os.environ.get("OW_TEST_LARGE_RECORD") == "1":
            import wave
            with wave.open(str(spool / "mic_session.wav"), "wb") as handle:
                handle.setparams((1, 2, 16000, 0, "NONE", "not compressed"))
                silence = bytes(32000 * 60)
                for _ in range(150):
                    handle.writeframesraw(silence)
        else:
            _wav(spool / "mic_session.wav", seconds=0.5)
        chunked_recording(repo, spool.parent, owner, stamp)
        print("seeded", flush=True)
        assert sys.stdin.readline().strip() == "remove-chunk"
        (spool.parent / "chunk-only" / "mic-0.wav").unlink()
        print("removed", flush=True)
        assert sys.stdin.readline().strip() == "deleted"
        assert db.get_history_entry_by_id("native") is None
        assert not Path(wav).exists()
        assert db.get_history_entry_by_id("private") is not None
        assert repo.get_meeting(expected["meeting"]) is None
        assert repo.get_meeting("audio-only") is None
        assert repo.get_meeting("chunk-only") is None
        assert not (spool / "mic_session.wav").exists()
    finally:
        server.stop()
        db.close()


def upload(port, code):
    rid = "2026-12-26_08-12-55"
    folder = Path("captures") / rid
    folder.mkdir(parents=True)
    (folder / "walkthrough.json").write_text(json.dumps({
        "number": 7, "started_at": "2026-12-26T08:12:55",
        "sections": [{"text": "Press the button", "shot": "shot-1.png"}]
    }), encoding="utf-8")
    (folder / "shot-1.png").write_bytes(b"synthetic" * 150000)
    (folder / "walkthrough.md").write_text("# Test guide", encoding="utf-8")
    (folder / "audio.wav").write_bytes(b"local only")
    guides = WalkthroughRecords(str(folder.parent.resolve()))
    pair = pair_with_host("127.0.0.1", port, code, "Python record client")
    def connect():
        return RemoteConnection("127.0.0.1", port, pair.token, pair.fingerprint)
    from meeting.persist.repository import SqlMeetingRepository
    from services.storage.models import TranscriptionHistory
    from datetime import datetime, timezone
    from tests.test_remote_records import _wav

    db = DatabaseManager(db_path=str(Path("client.db").resolve()))
    stamp = datetime.now(timezone.utc).isoformat()
    db.put_history_entry(TranscriptionHistory(
        id="note-1", text="Check the room", raw_text="check the room", timestamp=stamp,
        model="Test ASR", language="en", title="Preparation", app_name="Private application",
        source_name="Quick Record · Email",
    ))
    meetings = Path("meetings").resolve()
    meeting_id = "meeting-001"
    spool = meetings / meeting_id
    spool.mkdir(parents=True)
    repo = SqlMeetingRepository(db=db)
    repo.create_meeting(id=meeting_id, title="Client meeting", status="ended", started_at=stamp,
                        ended_at=stamp, host_token="test-only", guest_token="test-only", spool_dir=str(spool))
    from meeting.interfaces import TranscriptSegment
    repo.add_segments([TranscriptSegment("seg-a", meeting_id, None, "mic", 0.0, 0.2,
                                         "Booking the room")])
    _wav(spool / "mic_session.wav", seconds=0.25)
    from PIL import Image
    snap = spool / ("snap-000000007-" + "a" * 32 + ".png")
    Image.new("RGB", (8, 6), "blue").save(snap)
    (spool / "private.png").write_bytes(snap.read_bytes())
    kinds = {"walkthrough": guides, "dictation": DictationRecords(str(Path("recordings").resolve()), database=db),
             "meeting": MeetingRecords(str(meetings), repository=repo)}
    sync = RecordSync(kinds, connect=connect, cache_dir=str(Path("cache").resolve()))
    conn = connect()
    try:
        ready = conn.connect()
        assert ready["capabilities"]["walkthrough_records"]
        sync.upload(conn, "dictation", "note-1")
        notes = conn.request("records_list", kind="dictation")["records"]
        assert len(notes) == 1 and notes[0]["text"] == "Check the room"
        assert notes[0]["language"] == "en" and "app_name" not in notes[0]
        # A second upload preserves the unchanged recording and screenshot.
        for _ in range(2):
            sync.upload(conn, "meeting", meeting_id)
            stored = conn.request("records_stat", kind="meeting", record_id=meeting_id)["stored"]
            assert stored == {
                "audio/mic_session.wav": (spool / "mic_session.wav").stat().st_size,
                f"audio/{snap.name}": snap.stat().st_size,
            }, stored
        sessions = conn.request("records_list", kind="meeting")["records"]
        assert len(sessions) == 1 and sessions[0]["title"] == "Client meeting"
        assert "host_token" not in sessions[0]
        sync.upload(conn, "walkthrough", rid)
        rows = conn.request("records_list", kind="walkthrough", query="BUTTON", limit=2)["records"]
        assert len(rows) == 1
        bundle = guides.bundle(None, rid)
        assert all(rows[0].get(k) == v for k, v in bundle.record["metadata"].items()), rows
        keys = dict(kind="walkthrough", record_id=rid)
        assert conn.request("records_stat", **keys)["stored"] == bundle.record["files"]
        export = conn.request("records_open", **keys)
        assert export["files"][0]["name"] == "record.json"
        import base64
        manifest = conn.request("records_fetch", name="record.json", offset=0, **keys)
        assert json.loads(base64.b64decode(manifest["data"])) == bundle.record
        print(json.dumps({"owner":pair.device_id,"id":rid}),flush=True)
        if "--wait-for-move" in sys.argv:
            assert sys.stdin.readline().strip() == "moved"
            # The same connection can still read all three records after the host
            # changes the storage location, including an incremental meeting update.
            for kind, item in (("walkthrough", rid), ("meeting", meeting_id), ("dictation", "note-1")):
                args = dict(kind=kind, record_id=item)
                assert conn.request("records_open", **args)["files"]
                exported = conn.request("records_fetch", name="record.json", offset=0, **args)
                assert json.loads(base64.b64decode(exported["data"]))["kind"] == kind
            sync.upload(conn, "meeting", meeting_id)
            assert conn.request("records_stat", kind="meeting", record_id=meeting_id)["stored"] == stored
    finally:
        conn.close()
        sync.stop()
        db.close()


def make_backup():
    """Write SQLite rows using the actual Python host schema and backup writer."""
    from datetime import datetime, timezone
    from meeting.interfaces import TranscriptSegment
    from meeting.persist.repository import SqlMeetingRepository
    from services.storage.backup import create_backup, inspect_backup
    from services.storage.models import TranscriptionHistory
    from tests.test_remote_records import _wav

    root = Path.cwd()
    owner = "old-device"
    origin = dict(origin_device_id=owner, origin_device_name="Python record client")
    stamp = datetime.now(timezone.utc).isoformat()
    db = DatabaseManager(db_path=str(root / "openwhisper.db"))
    try:
        folder = root / "recordings" / "devices" / owner
        folder.mkdir(parents=True)
        _wav(folder / "voice.wav", seconds=0.25)
        db.put_history_entry(TranscriptionHistory(
            id="note-1", text="Check the room", raw_text="check the room", timestamp=stamp,
            model="Test ASR", language="en", title="Preparation", app_name="Private application",
            audio_file="devices/old-device/voice.wav", **origin,
        ))
        db.add_history_entry("local", "Only here", stamp, "local")
        repo = SqlMeetingRepository(db=db)
        spool = root / "meetings" / "meeting-001"
        spool.mkdir(parents=True)
        repo.create_meeting(id="meeting-001", title="Client meeting", status="ended",
                            started_at=stamp, ended_at=stamp, host_token="secret-host",
                            guest_token="secret-guest", spool_dir=str(spool), **origin)
        chunk = _wav(spool / "mic-0001.wav", seconds=0.25)
        chunk_id = repo.register_chunk(meeting_id="meeting-001", channel="mic", seq=1,
                                       file_path=chunk, start_s=0.0, duration_s=0.25,
                                       sample_rate=16000, asr_status="done")
        repo.add_segments([TranscriptSegment("seg-a", "meeting-001", chunk_id,
                                             "mic", 0.0, 0.2, "Booking the room",
                                             speaker_pinned=True, embedding=b"binary")])
        _wav(spool / "mic_session.wav", seconds=0.25)
        (spool / "private.txt").write_text("only on the host")
    finally:
        db.close()
    for name, media in [("full", True), ("text", False)]:
        archive = root.parent / f"{name}.owbackup"
        create_backup(archive, data_dir=root, include_recordings=media)
        inspect_backup(archive)


def recover(port, code, owner):
    """Two newly paired clients with identical names and separate identities."""
    from services.remote_asr.client import RemoteRequestError
    from meeting.persist.repository import SqlMeetingRepository

    def pair_again(pair_code):
        pair = pair_with_host("127.0.0.1", port, pair_code, "Python record client")
        conn = RemoteConnection("127.0.0.1", port, pair.token, pair.fingerprint)
        conn.connect()
        print(pair.device_id, flush=True)
        return conn, pair

    def verify_private(conn):
        for kind in ("dictation", "meeting", "walkthrough"):
            result = conn.request("records_list", kind=kind, record_owner_ids=[owner])
            assert not result["records"]
        for op in ("records_open", "records_recover"):
            try:
                conn.request(op, kind="dictation", record_id="note-1",
                             owner_id=owner, record_owner_ids=[owner])
            except RemoteRequestError:
                continue
            raise AssertionError(f"{op} must not grant access")

    selected, pair = pair_again(code)
    other, _ = pair_again(sys.stdin.readline().strip())
    legacy = "--python-backup" in sys.argv
    try:
        verify_private(selected)
        verify_private(other)
        print("private", flush=True)
        assert sys.stdin.readline().strip() == "assigned"
        verify_private(other)
        for kind in ("dictation", "meeting", "walkthrough"):
            rows = selected.request("records_list", kind=kind)["records"]
            assert len(rows) == (0 if legacy and kind == "walkthrough" else 1), (kind, rows)
        # Make a revision on the same open connection, reusing the saved WAV.
        db = DatabaseManager(db_path=str(Path("client.db").resolve()))
        repo = SqlMeetingRepository(db=db)
        meetings = MeetingRecords(str(Path("meetings").resolve()), repository=repo)
        def connect():
            return RemoteConnection("127.0.0.1", port, pair.token, pair.fingerprint)

        sync = RecordSync({"meeting": meetings,
                           "dictation": DictationRecords(str(Path("recordings").resolve()), database=db)},
                          connect=connect, cache_dir=str(Path("recovered-cache").resolve()))
        try:
            if legacy:
                # A brand new client has no previous copy or cache to fall back on.
                assert Path(sync.audio_for("note-1")).read_bytes().startswith(b"RIFF")
                sync.check_out("dictation", "note-1")
                note = db.get_history_entry_by_id("note-1")
                assert note.text == "Check the room" and note.language == "en"
                assert not note.app_name and not note.origin_device_id
                sync.check_out("meeting", "meeting-001")
                rows = repo.export_meeting_rows("meeting-001")
                segment = rows["segments"][0]
                assert segment["text"] == "Booking the room"
                assert segment["speaker_pinned"] and segment["embedding"] == b"binary"
                assert Path(rows["chunks"][0]["file_path"]).is_file()
            repo.rename_meeting("meeting-001", "Recovered review")
            sync.upload(selected, "meeting", "meeting-001")
            sessions = selected.request("records_list", kind="meeting")["records"]
            assert len(sessions) == 1 and sessions[0]["title"] == "Recovered review"
        finally:
            sync.stop()
            db.close()
        verify_private(other)
    finally:
        selected.close()
        other.close()


if __name__ == "__main__":
    if sys.argv[1] == "serve":
        serve()
    elif sys.argv[1] == "upload":
        upload(int(sys.argv[2]), sys.argv[3])
    elif sys.argv[1] == "backup":
        make_backup()
    elif sys.argv[1] == "recover":
        recover(int(sys.argv[2]), sys.argv[3], sys.argv[4])
