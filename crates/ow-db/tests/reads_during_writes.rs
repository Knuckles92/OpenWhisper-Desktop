//! A slow search must not hold up saving a dictation.

use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use ow_db::{Database, HistoryFilter, HistoryRepository, NewHistoryEntry, OriginFilter};

fn entry(n: usize) -> NewHistoryEntry {
    let words = [
        "plan", "budget", "review", "ship", "customer", "Friday", "notes", "draft",
    ];
    let raw_text = (0..220)
        .map(|i| words[(n * 7 + i * i) % 8])
        .collect::<Vec<_>>()
        .join(" ");
    NewHistoryEntry {
        raw_text,
        ..Default::default()
    }
}

#[test]
fn a_save_finishes_while_a_search_is_still_running() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("history.db")).unwrap();
    let repo = HistoryRepository::new(db.clone());
    repo.insert(entry(1)).unwrap();
    let count = |conn: &rusqlite::Connection| {
        Ok(
            conn.query_row("SELECT COUNT(*) FROM transcription_history", [], |row| {
                row.get::<_, i64>(0)
            })?,
        )
    };
    db.with_read(|reading| {
        assert_eq!(count(reading)?, 1);
        let (saved, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || saved.send(repo.insert(entry(2)).is_ok()));
        assert_eq!(wait.recv_timeout(Duration::from_secs(10)), Ok(true));
        // The search keeps the state it started from.
        assert_eq!(count(reading)?, 1);
        Ok(())
    })
    .unwrap();
    assert_eq!(db.with_read(count).unwrap(), 2);
}

#[test]
fn closing_leaves_one_complete_file_and_refuses_further_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let db = Database::open(&path).unwrap();
    HistoryRepository::new(db.clone()).insert(entry(1)).unwrap();
    db.with_read(|_| Ok(())).unwrap();
    db.close().unwrap();
    assert!(db.with_read(|_| Ok(())).is_err());
    assert!(!dir.path().join("history.db-wal").exists());
    std::fs::rename(&path, dir.path().join("moved.db")).unwrap();
}

/// Prints how long saves wait behind a search of a large library.
#[test]
#[ignore = "measurement"]
fn measure_save_latency_during_a_search() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path().join("history.db")).unwrap();
    let repo = HistoryRepository::new(db.clone());
    for n in 0..20_000 {
        repo.insert(entry(n)).unwrap();
    }
    let gate = Arc::new(Barrier::new(2));
    let (mut searches, mut saves) = (Vec::new(), Vec::new());
    for round in 0..15 {
        let (reader, ready) = (HistoryRepository::new(db.clone()), gate.clone());
        let search = std::thread::spawn(move || {
            ready.wait();
            let started = Instant::now();
            let filter = HistoryFilter {
                limit: 100,
                ..Default::default()
            };
            reader
                .list_matching(&filter, OriginFilter::All, "no such phrase")
                .unwrap();
            started.elapsed()
        });
        gate.wait();
        std::thread::sleep(Duration::from_millis(3));
        let started = Instant::now();
        repo.insert(entry(round)).unwrap();
        saves.push(started.elapsed());
        searches.push(search.join().unwrap());
    }
    searches.sort();
    saves.sort();
    println!(
        "search median {:?}, save during search median {:?} max {:?}",
        searches[7], saves[7], saves[14]
    );
}
