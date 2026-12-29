//! `backup create|inspect|validate|stage` and `import <source_dir>` commands
//! wired directly to `ow-db::backup` and `ow-db::import`.

use std::path::PathBuf;

use ow_core::{AppIdentity, AppInfo, AppPaths, AppSettings};
use ow_db::{
    BackupCreateOptions, BackupInspection, DataLease, ImportOptions, LeaseMode, RESTART_EXIT_CODE,
    apply_staged_restore, create_backup, import_and_apply, inspect_backup, inspect_import_source,
    stage_import, stage_restore, validate_backup,
};
use ow_remote::host_folders::HostFolders;
use serde_json::{Value, json};

const BACKUP_USAGE: &str = "\
Usage:
  openwhisper-cli backup create <dest.owbackup> [--data-dir <dir>] [--no-recordings]
  openwhisper-cli backup inspect <file>
  openwhisper-cli backup validate <file>
  openwhisper-cli backup stage <file> [--data-dir <dir>]
  openwhisper-cli backup apply [--data-dir <dir>]
";

const IMPORT_USAGE: &str = "\
Usage:
  openwhisper-cli import <source_dir> [--data-dir <dir>] [--apply] [--legacy-fiorivoce]
         [--recordings-dir <dir>] [--meetings-dir <dir>] [--captures-dir <dir>]
";

/// Execute the `backup` subcommand.
pub fn run_backup_command(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!("openwhisper-cli backup: missing subcommand.\n\n{BACKUP_USAGE}");
        return 2;
    };
    let rest = &args[1..];
    match sub {
        "-h" | "--help" => {
            print!("{BACKUP_USAGE}");
            0
        }
        "create" => run_backup_create(rest),
        "inspect" => run_backup_inspect_or_validate(rest, false),
        "validate" => run_backup_inspect_or_validate(rest, true),
        "stage" => run_backup_stage(rest),
        "apply" => run_backup_apply(rest),
        other => {
            eprintln!("openwhisper-cli backup: unknown subcommand '{other}'.\n\n{BACKUP_USAGE}");
            2
        }
    }
}

fn run_backup_create(args: &[String]) -> i32 {
    let mut dest: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut include_recordings = true;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{BACKUP_USAGE}");
                return 0;
            }
            "--data-dir" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("openwhisper-cli backup create: --data-dir requires a path.");
                    return 2;
                };
                data_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--no-recordings" => {
                include_recordings = false;
                i += 1;
            }
            other if other.starts_with('-') => {
                eprintln!(
                    "openwhisper-cli backup create: unknown option '{other}'.\n\n{BACKUP_USAGE}"
                );
                return 2;
            }
            other => {
                if dest.is_none() {
                    dest = Some(PathBuf::from(other));
                } else {
                    eprintln!("openwhisper-cli backup create: unexpected argument '{other}'.");
                    return 2;
                }
                i += 1;
            }
        }
    }

    let Some(dest) = dest else {
        eprintln!("openwhisper-cli backup create: missing <dest.owbackup>.\n\n{BACKUP_USAGE}");
        return 2;
    };

    let data_root = data_dir.unwrap_or_else(|| AppPaths::resolve_current().data_dir);
    let identity = AppIdentity::openwhisper();
    let _lease = match DataLease::acquire(&data_root, identity, LeaseMode::Shared) {
        Ok(lease) => lease,
        Err(err) => {
            eprintln!("openwhisper-cli backup create: could not acquire data lease: {err}");
            return 1;
        }
    };

    // Recordings and meetings the user moved elsewhere belong in the backup too.
    let paths =
        ow_db::storage::with_existing_captures(AppPaths::for_data_dir(&data_root, identity));
    let external = match std::fs::read_to_string(paths.settings_file()) {
        Ok(raw) => match AppSettings::from_json_str(&raw) {
            Ok(settings) => HostFolders::backup_folders(&paths, &settings, include_recordings),
            Err(err) => {
                eprintln!("openwhisper-cli backup create: could not read settings: {err}");
                return 1;
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            HostFolders::backup_folders(&paths, &AppSettings::default(), include_recordings)
        }
        Err(err) => {
            eprintln!("openwhisper-cli backup create: could not read settings: {err}");
            return 1;
        }
    };

    let options = BackupCreateOptions {
        data_root,
        external,
        include_recordings,
        app_version: AppInfo::current().version,
        database: None,
        cancel: None,
        identity,
    };

    match create_backup(&dest, &options) {
        Ok(inspection) => {
            print_json(&inspection_json(&inspection, "created"));
            0
        }
        Err(err) => {
            eprintln!("openwhisper-cli backup create: {err}");
            1
        }
    }
}

fn run_backup_inspect_or_validate(args: &[String], validate_only: bool) -> i32 {
    let label = if validate_only { "validate" } else { "inspect" };
    let mut file: Option<PathBuf> = None;

    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{BACKUP_USAGE}");
                return 0;
            }
            other if other.starts_with('-') => {
                eprintln!(
                    "openwhisper-cli backup {label}: unknown option '{other}'.\n\n{BACKUP_USAGE}"
                );
                return 2;
            }
            other => {
                if file.is_none() {
                    file = Some(PathBuf::from(other));
                } else {
                    eprintln!("openwhisper-cli backup {label}: unexpected argument '{other}'.");
                    return 2;
                }
            }
        }
    }

    let Some(file) = file else {
        eprintln!("openwhisper-cli backup {label}: missing <file>.\n\n{BACKUP_USAGE}");
        return 2;
    };

    let result = if validate_only {
        validate_backup(&file)
    } else {
        inspect_backup(&file)
    };

    match result {
        Ok(inspection) => {
            let status = if validate_only { "valid" } else { "inspected" };
            print_json(&inspection_json(&inspection, status));
            0
        }
        Err(err) => {
            eprintln!("openwhisper-cli backup {label}: {err}");
            1
        }
    }
}

fn run_backup_stage(args: &[String]) -> i32 {
    let mut file: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{BACKUP_USAGE}");
                return 0;
            }
            "--data-dir" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("openwhisper-cli backup stage: --data-dir requires a path.");
                    return 2;
                };
                data_dir = Some(PathBuf::from(val));
                i += 2;
            }
            other if other.starts_with('-') => {
                eprintln!(
                    "openwhisper-cli backup stage: unknown option '{other}'.\n\n{BACKUP_USAGE}"
                );
                return 2;
            }
            other => {
                if file.is_none() {
                    file = Some(PathBuf::from(other));
                } else {
                    eprintln!("openwhisper-cli backup stage: unexpected argument '{other}'.");
                    return 2;
                }
                i += 1;
            }
        }
    }

    let Some(file) = file else {
        eprintln!("openwhisper-cli backup stage: missing <file>.\n\n{BACKUP_USAGE}");
        return 2;
    };
    let data_root = data_dir.unwrap_or_else(|| AppPaths::resolve_current().data_dir);

    match stage_restore(&file, &data_root) {
        Ok(staged) => {
            print_json(&json!({
                "status": "staged",
                "stage_name": staged.stage_name,
                "stage_dir": staged.stage_dir.to_string_lossy(),
                "restart_exit_code": RESTART_EXIT_CODE,
                "backup": inspection_json(&staged.inspection, "valid"),
            }));
            0
        }
        Err(err) => {
            eprintln!("openwhisper-cli backup stage: {err}");
            1
        }
    }
}

fn run_backup_apply(args: &[String]) -> i32 {
    let mut data_dir: Option<PathBuf> = None;
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{BACKUP_USAGE}");
                return 0;
            }
            "--data-dir" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("openwhisper-cli backup apply: --data-dir requires a path.");
                    return 2;
                };
                data_dir = Some(PathBuf::from(val));
                i += 2;
            }
            other if other.starts_with('-') => {
                eprintln!(
                    "openwhisper-cli backup apply: unknown option '{other}'.\n\n{BACKUP_USAGE}"
                );
                return 2;
            }
            other => {
                eprintln!("openwhisper-cli backup apply: unexpected argument '{other}'.");
                return 2;
            }
        }
    }

    let data_root = data_dir.unwrap_or_else(|| AppPaths::resolve_current().data_dir);
    let _lease =
        match DataLease::acquire(&data_root, AppIdentity::openwhisper(), LeaseMode::Exclusive) {
            Ok(lease) => lease,
            Err(err) => {
                eprintln!(
                    "openwhisper-cli backup apply: could not acquire exclusive data lease: {err}"
                );
                return 1;
            }
        };

    match apply_staged_restore(&data_root) {
        Ok(Some(applied)) => {
            print_json(&json!({
                "status": "applied",
                "stage_name": applied.stage_name,
                "previous_dir": applied.previous_dir.to_string_lossy(),
            }));
            0
        }
        Ok(None) => {
            eprintln!(
                "openwhisper-cli backup apply: no staged restore pending in {}",
                data_root.display()
            );
            1
        }
        Err(err) => {
            eprintln!("openwhisper-cli backup apply: {err}");
            1
        }
    }
}

/// Execute the `import <source_dir>` command.
pub fn run_import_command(args: &[String]) -> i32 {
    let mut source_dir: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut apply = false;
    let mut force_legacy = false;
    let mut folders = ow_db::import::ImportFolders::default();
    let mut i = 0;

    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print!("{IMPORT_USAGE}");
                return 0;
            }
            "--data-dir" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!("openwhisper-cli import: --data-dir requires a path.");
                    return 2;
                };
                data_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--apply" => {
                apply = true;
                i += 1;
            }
            option @ ("--recordings-dir" | "--meetings-dir" | "--captures-dir") => {
                let Some(value) = args
                    .get(i + 1)
                    .filter(|v| !v.is_empty() && !v.starts_with('-'))
                else {
                    eprintln!("openwhisper-cli import: {option} requires a folder.");
                    return 2;
                };
                let slot = match option {
                    "--recordings-dir" => &mut folders.recordings,
                    "--meetings-dir" => &mut folders.meetings,
                    _ => &mut folders.captures,
                };
                if slot.replace(PathBuf::from(value)).is_some() {
                    eprintln!("openwhisper-cli import: supply {option} only once.");
                    return 2;
                }
                i += 2;
            }
            "--legacy-fiorivoce" => {
                force_legacy = true;
                i += 1;
            }
            other if other.starts_with('-') => {
                eprintln!("openwhisper-cli import: unknown option '{other}'.\n\n{IMPORT_USAGE}");
                return 2;
            }
            other => {
                if source_dir.is_none() {
                    source_dir = Some(PathBuf::from(other));
                } else {
                    eprintln!("openwhisper-cli import: unexpected argument '{other}'.");
                    return 2;
                }
                i += 1;
            }
        }
    }

    let Some(source_dir) = source_dir else {
        eprintln!("openwhisper-cli import: missing <source_dir>.\n\n{IMPORT_USAGE}");
        return 2;
    };

    let source_identity = if force_legacy {
        AppIdentity::fiorivoce_legacy()
    } else if inspect_import_source(&source_dir, AppIdentity::openwhisper()).is_some() {
        AppIdentity::openwhisper()
    } else if inspect_import_source(&source_dir, AppIdentity::fiorivoce_legacy()).is_some() {
        AppIdentity::fiorivoce_legacy()
    } else {
        AppIdentity::openwhisper()
    };

    let target_root = data_dir.unwrap_or_else(|| AppPaths::resolve_current().data_dir);
    let options = ImportOptions {
        source_identity,
        folders,
        target_identity: AppIdentity::openwhisper(),
        app_version: AppInfo::current().version,
        cancel: None,
        force_copy_fallback: false,
        pid_is_alive: ow_platform::process::pid_is_alive,
    };

    if apply {
        match import_and_apply(&source_dir, &target_root, &options) {
            Ok(done) => {
                print_json(&json!({
                    "status": "applied",
                    "source_product": source_identity.product,
                    "stage_name": done.report.stage_name,
                    "stage_dir": done.report.stage_dir.to_string_lossy(),
                    "previous_dir": done.applied.previous_dir.to_string_lossy(),
                    "hard_linked_files": done.report.hard_linked_files,
                    "copied_files": done.report.copied_files,
                    "legacy_history_merged": done.report.legacy_history_merged,
                    "history_entries": done.report.history_entries,
                    "meetings": done.report.meetings,
                    "dictionary_terms": done.report.dictionary_terms,
                    "warnings": done.report.warnings,
                }));
                0
            }
            Err(err) => {
                eprintln!("openwhisper-cli import: {err}");
                1
            }
        }
    } else {
        match stage_import(&source_dir, &target_root, &options) {
            Ok(report) => {
                print_json(&json!({
                    "status": "staged",
                    "source_product": source_identity.product,
                    "stage_name": report.stage_name,
                    "stage_dir": report.stage_dir.to_string_lossy(),
                    "hard_linked_files": report.hard_linked_files,
                    "copied_files": report.copied_files,
                    "legacy_history_merged": report.legacy_history_merged,
                    "history_entries": report.history_entries,
                    "meetings": report.meetings,
                    "dictionary_terms": report.dictionary_terms,
                    "warnings": report.warnings,
                }));
                0
            }
            Err(err) => {
                eprintln!("openwhisper-cli import: {err}");
                1
            }
        }
    }
}

fn inspection_json(inspection: &BackupInspection, status: &str) -> Value {
    json!({
        "status": status,
        "path": inspection.path.to_string_lossy(),
        "kind": inspection.kind,
        "format": inspection.format,
        "format_version": inspection.format_version,
        "created_at": inspection.created_at,
        "app_version": inspection.app_version,
        "schema_version": inspection.schema_version,
        "include_recordings": inspection.include_recordings,
        "entry_count": inspection.entry_count,
        "meeting_count": inspection.meeting_count,
        "file_count": inspection.file_count,
        "total_bytes": inspection.total_bytes,
        "archive_bytes": inspection.archive_bytes,
        "warnings": inspection.warnings,
    })
}

fn print_json(value: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned())
    );
}
