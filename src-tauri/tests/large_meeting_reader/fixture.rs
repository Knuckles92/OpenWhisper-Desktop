//! Isolated Python schema-v24 recording for controller and browser reader checks.
use std::time::Instant;

use ow_db::{Database, apply_staged_restore};
use serde_json::{Map, Value, json};

use crate::common::{TestHarness, build_harness, make_test_paths, with_test_profile};

pub const ID: &str = "mtg-201";
pub const TURNS: usize = 7_200;
pub const TITLE: &str = "Quarterly planning review";

fn python_state() -> String {
    let participants: Map<String, Value> = (0..8)
        .map(|i| {
            let (key, name, kind) = if i == 0 {
                ("p_me".to_string(), "Me".to_string(), "me")
            } else {
                (format!("p_{i}"), format!("Speaker {i}"), "others_cluster")
            };
            (key.clone(), json!({"id":key,"display_name":name,"kind":kind,"name_source":"human","is_provisional":false}))
        }).collect();
    json!({
        "meeting_id": ID, "seq": 54, "status": "ended", "title": TITLE,
        "started_at":"2026-09-18T09:00:00Z", "ended_at":"2026-09-18T13:00:00Z",
        "participants":participants, "intent":{"text":"Confirm launch timing."},
        "topic":{"current":"Launch schedule","history":[{"text":"Risk review"},{"text":"Launch schedule"}]},
        "rolling_summary":"The launch review concluded on Friday.",
        "rolling_summary_evidence":["sg_0000","sg_7199"],
        "cards":{
            "decisions":[{"id":"dec_date","text":"Launch in June","confirmed":true,"evidence":["sg_0001"]}],
            "action_items":[{"id":"send","text":"Send the memo","status":"confirmed",
                "data":{"owner_participant_id":"p_2","deadline":"Friday"},"evidence":["sg_7199"]}],
            "user_notes":[{"id":"note","text":"Review the budget","data":{"start_s":92}},
                {"id":"rule","text":"Correct the name","author_type":"user",
                 "data":{"kind":"term_correction","selected_text":"Myra","replacement":"Maya"}}]
        },
        "custom_reports":[{"id":"report","status":"ready","request":"List milestones",
            "title":"Milestones","markdown":"Café opening in June.","sources":{"transcript_lines":7200}}],
        "finalization":{"status":"completed","message":"Document ready",
            "steps":[{"id":"finalize","name":"Save","status":"completed"}]},
    }).to_string()
}

/// Construct an independent Python-format SQLite file, stage the production
/// one-way import, then apply the pending restore at simulated startup.
pub fn fixture() -> TestHarness {
    let source = tempfile::tempdir().unwrap();
    let paths = make_test_paths(source.path());
    let file = paths.database_file();
    let spool = paths.meetings_dir.join(ID);
    std::fs::create_dir(&spool).unwrap();
    let state = python_state();
    Database::in_memory().unwrap().with_conn(|conn| {
        conn.execute("ATTACH DATABASE ?1 AS py", [file.to_str().unwrap()])?;
        conn.execute_batch(r#"
            CREATE TABLE py.schema_version(version INTEGER);
            INSERT INTO py.schema_version VALUES(24);
            CREATE TABLE py.transcription_history(
                id TEXT PRIMARY KEY, text TEXT, raw_text TEXT, timestamp TEXT, model TEXT, audio_file TEXT);
            CREATE TABLE py.meeting_sessions(
                id TEXT PRIMARY KEY, meeting_number INTEGER, title TEXT NOT NULL, status TEXT NOT NULL,
                started_at TEXT NOT NULL, ended_at TEXT, paused_total_s REAL NOT NULL,
                host_token TEXT NOT NULL, guest_token TEXT NOT NULL, cloud_enabled INTEGER NOT NULL,
                asr_model TEXT, asr_remote_json TEXT, agent_provider TEXT, agent_model TEXT,
                agent_endpoint_json TEXT, spool_dir TEXT NOT NULL, state_json TEXT, state_seq INTEGER NOT NULL,
                app_pid INTEGER, app_heartbeat_at TEXT, origin_device_id TEXT, origin_device_name TEXT);
            CREATE TABLE py.meeting_participants(
                id TEXT PRIMARY KEY, meeting_id TEXT REFERENCES meeting_sessions(id) ON DELETE CASCADE,
                display_name TEXT NOT NULL, kind TEXT NOT NULL, name_source TEXT NOT NULL,
                is_provisional INTEGER NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
            CREATE TABLE py.meeting_segments(
                id TEXT PRIMARY KEY, meeting_id TEXT REFERENCES meeting_sessions(id) ON DELETE CASCADE,
                chunk_id INTEGER, channel TEXT NOT NULL, start_s REAL NOT NULL, end_s REAL NOT NULL,
                text TEXT NOT NULL, speaker_participant_id TEXT, speaker_source TEXT NOT NULL,
                speaker_pinned INTEGER NOT NULL, embedding BLOB, created_at TEXT NOT NULL);
            CREATE INDEX py.idx_msegments_time ON meeting_segments(meeting_id,start_s);
        "#)?;
        conn.execute(r#"INSERT INTO py.meeting_sessions VALUES(
            ?1,201,?2,'ended','2026-09-18T09:00:00Z','2026-09-18T13:00:00Z',0.0,
            'test-host','test-guest',0,'small',NULL,'ollama','local',NULL,?3,?4,54,NULL,NULL,NULL,NULL)"#,
            [ID,TITLE,spool.to_str().unwrap(),&state])?;
        conn.execute(r#"INSERT INTO py.meeting_participants
            SELECT p.key,m.id,json_extract(p.value,'$.display_name'),json_extract(p.value,'$.kind'),
                   'human',0,m.started_at,m.ended_at
            FROM py.meeting_sessions m, json_each(m.state_json,'$.participants') p"#, [])?;
        conn.execute(r#"WITH RECURSIVE turns(n) AS (
                SELECT 0 UNION ALL SELECT n+1 FROM turns WHERE n+1 < ?1
            )
            INSERT INTO py.meeting_segments
            SELECT printf('sg_%04d',n),m.id,NULL,
                CASE WHEN n%8=0 THEN 'mic' ELSE 'loopback' END,n*2.0,n*2.0+2.0,
                printf('A brief synthetic phrase %d',n) || CASE WHEN n=3500 THEN ' Myra' ELSE '' END,
                CASE WHEN n%8=0 THEN 'p_me' ELSE printf('p_%d',n%8) END,
                CASE WHEN n%8=0 THEN 'channel' ELSE 'diarizer' END,0,NULL,m.started_at
            FROM turns, py.meeting_sessions m"#, [TURNS as i64])?;
        conn.execute_batch("DETACH DATABASE py")?;
        Ok(())
    }).unwrap();

    let before = std::fs::read(&file).unwrap();
    let h = build_harness(vec![]);
    let start = Instant::now();
    let import = h
        .controller
        .import_openwhisper_data(source.path(), Default::default())
        .unwrap();
    assert_eq!(import.imported_meetings, 1);
    let staged = start.elapsed();
    let root = h.controller.paths().data_dir.clone();
    h.controller.database().close().unwrap();
    drop(h.controller);
    let start = Instant::now();
    apply_staged_restore(root)
        .unwrap()
        .expect("pending Python import");
    let h = with_test_profile(h._temp, vec![], false, h.audio, None);
    let applied = start.elapsed();
    assert_eq!(
        std::fs::read(&file).unwrap(),
        before,
        "source changed during import"
    );
    eprintln!(
        "Python reader fixture: {} database bytes, {} state bytes, {TURNS} turns, stage {staged:?}, apply and open {applied:?}",
        before.len(),
        state.len()
    );
    h
}

/// Force the next read through a new SQLite connection and controller.
pub fn reopen(h: TestHarness) -> TestHarness {
    h.controller.database().close().unwrap();
    drop(h.controller);
    with_test_profile(h._temp, vec![], false, h.audio, None)
}
