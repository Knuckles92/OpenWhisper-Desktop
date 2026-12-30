//! Explicit local export of one day's raw retained records. No GUI or log writer.
use std::fs;
use std::io::Write;
use std::path::Path;

use chrono::{Local, NaiveDate};
use ow_core::{AppIdentity, AppPaths};
use ow_platform::logs::raw_day_records;

const USAGE: &str = "Usage: openwhisper-cli --export-log <YYYY-MM-DD|yesterday> <output.txt>

Copy a local day's unredacted retained application logs into a new file.
Review the contents before sharing. Nothing is uploaded.";

pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|s| matches!(s.as_str(), "-h" | "--help")) {
        println!("{USAGE}");
        return 0;
    }
    let [day, output] = args else {
        eprintln!("{USAGE}");
        return 2;
    };
    let day = if day == "yesterday" {
        Local::now().date_naive().pred_opt()
    } else {
        day.parse::<NaiveDate>()
            .ok()
            .filter(|d| d.to_string() == *day)
    };
    let Some(day) = day else {
        eprintln!("Use yesterday or a date in YYYY-MM-DD format.");
        return 2;
    };
    let paths = AppPaths::resolve_current();
    let log = paths.log_dir.join(AppIdentity::openwhisper().log_file);
    let records = raw_day_records(&log, &day.to_string());
    if records.is_empty() {
        eprintln!("No retained log entries for {day}.");
        return 2;
    }
    if let Err(err) = write_new(Path::new(output), &records) {
        eprintln!("Could not export the log to {output}. {err}");
        return 2;
    }
    0
}

fn write_new(path: &Path, records: &[Vec<u8>]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    for record in records {
        output.write_all(record)?;
    }
    output.persist_noclobber(path)?;
    Ok(())
}
