//! Stdio adapter for tools/parity/logs_windows.cjs. All paths, microphone
//! names and clipboard data are synthetic. No desktop services or network.
use ow_platform::logs::{KnownNames, LogFilter, LogReview, ReviewStore, read_logs, save_review};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead},
    path::Path,
};

fn fixture(log: &Path) {
    let mut raw = String::new();
    for day in 14..=22 {
        for n in 0..day - 11 {
            raw += &format!(
                "2026-12-{day} 15:59:{n:02},121 - INFO - ow_engine - Transcription complete. Length: 142 characters\n"
            );
        }
        if day != 22 {
            raw +=
                &format!("2026-12-{day} 16:04:00,312 - WARNING - ow_audio - Input level is low\n");
        }
    }
    for (i,(level,logger,msg)) in [
        ("INFO","ow_audio","Microphone device: Studio USB (index 3, 48000 Hz, 1 ch)"),
        ("INFO","ow_audio","Recording started – microphone ready"),
        ("INFO","ow_audio",r"Audio saved to C:\Users\dana\AppData\Local\OpenWhisper\recordings\recording_20261222_160651.wav at 2026-12-22 16:07:33 - 681060 sample frames"),
        ("ERROR","ow_engine","Transcription failed\nTraceback (most recent call last):\n  File \"/home/dana/services/audio/recorder.py\", line 12\n  RuntimeError: device lost"),
        ("ERROR","services.runtime.transcription","Transcription failed. Audio kept for retry"),
        ("WARN","ow_engine","GPU load failed. Falling back to CPU"),
        ("INFO","ow_remote","Pairing request from \"Desk PC\" at 192.168.1.20: accepted"),
        ("INFO","ow_engine","🎧 Acme ready on Desk PC with Studio USB"),
        ("INFO","ow_engine","Detected language: English (99%)"),
        ("INFO","ow_db","Added history entry"),
    ].into_iter().enumerate(){
        raw+=&format!("2026-12-22 16:07:{i:02},022 - {level} - {logger} - {msg}\n");
    }
    fs::write(log, raw).unwrap();
    fs::write(
        log.with_extension("crash.log"),
        "Fatal Python error: Aborted\n  File \"/home/dana/recorder.py\", line 12\n",
    )
    .unwrap();
}

fn handle(req: Value, log: &Path, store: &mut ReviewStore) -> Result<Value, String> {
    let args = &req["args"];
    let id = args["id"].as_u64().unwrap_or_default();
    let filter = || serde_json::from_value::<LogFilter>(args["filter"].clone()).unwrap();
    Ok(match req["cmd"].as_str().unwrap() {
        "read_logs" => json!(read_logs(log, &filter())),
        "begin_log_review" => json!(store.begin(LogReview::open(
            log,
            &filter(),
            args["includeCrash"].as_bool().unwrap(),
            KnownNames::default()
        )?)),
        "update_log_review" => {
            json!(store.update(id, serde_json::from_value(args["options"].clone()).unwrap())?)
        }
        "finish_log_review" => match args["action"].as_str().unwrap() {
            "close" => {
                store.close(id);
                Value::Null
            }
            "copy" => json!(String::from_utf8(store.reviewed(id)?.1).unwrap()),
            "save" => {
                let (name, data) = store.reviewed(id)?;
                let path = log.with_file_name(&name);
                save_review(log, &path, &data)?;
                store.close(id);
                json!({"name":name,"text":fs::read_to_string(path).unwrap()})
            }
            _ => return Err("Unknown review action".into()),
        },
        _ => return Err("Unknown log command".into()),
    })
}

fn main() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("openwhisper.log");
    fixture(&log);
    let mut store = ReviewStore::default();
    for line in io::stdin().lock().lines() {
        let result = handle(
            serde_json::from_str(&line.unwrap()).unwrap(),
            &log,
            &mut store,
        );
        println!("{}", serde_json::to_string(&result).unwrap());
    }
}
