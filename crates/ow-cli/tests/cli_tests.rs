#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use ow_audio::{TARGET_SAMPLE_RATE_HZ, write_wav_16k_mono_f32};
use ow_cli::transcribe::{OutputFormat, TranscribeArgs, transcribe_with_backend};
use ow_core::{AppIdentity, AppInfo, AppSettings};
use ow_db::{Database, HistoryRepository, NewHistoryEntry};
use ow_engine::backend::FakeSpeechBackend;
use ow_engine::{DevicePreference, Transcript, TranscriptSegment};
use ow_platform::updater::{APP_EXE_NAME, UPDATER_EXE_NAME};
use serde_json::Value;
use tempfile::TempDir;

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_openwhisper-cli")
}

fn run_bin(args: &[&str], data_dir: Option<&std::path::Path>) -> Output {
    let mut cmd = Command::new(cli_bin());
    cmd.args(args);
    // Clear potentially interfering inherited OpenWhisper env vars for test isolation.
    cmd.env_remove("OPENWHISPER_API_TOKEN");
    cmd.env_remove("OPENWHISPER_TOKEN");
    cmd.env_remove("OPENWHISPER_URL");
    cmd.env_remove("OPENWHISPER_CHANNEL_TOKEN");
    cmd.env_remove("OPENWHISPER_CHANNEL_URL");
    cmd.env_remove("OPENWHISPER_LIVE_API_URL");
    cmd.env_remove("OPENWHISPER_MCP_TOKEN");
    cmd.env_remove("OPENWHISPER_RUNTIME_DIR");
    cmd.env_remove("OPENWHISPER_MODEL");
    cmd.env_remove("OPENWHISPER_CLOUD_ENDPOINT");
    cmd.env_remove("OPENWHISPER_CLOUD_API_KEY");
    cmd.env_remove("OPENAI_API_KEY");
    cmd.env_remove("OPENWHISPER_INSTALL_DIR");
    cmd.env_remove("OPENWHISPER_APP_EXE_NAME");
    cmd.env_remove("SSL_CERT_FILE");
    if let Some(dir) = data_dir {
        cmd.env("OPENWHISPER_DATA_DIR", dir);
    }
    cmd.output().expect("spawn openwhisper-cli")
}

#[test]
fn version_and_help_print_product_and_platform() {
    let info = AppInfo::current();

    let ver = run_bin(&["--version"], None);
    assert_eq!(ver.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(
        stdout.starts_with(&format!("RustyWhisper {}", info.version)),
        "unexpected --version output: {stdout}"
    );
    assert!(
        stdout.contains(&info.platform),
        "--version missing platform '{}': {stdout}",
        info.platform
    );

    let help = run_bin(&["--help"], None);
    assert_eq!(help.status.code(), Some(0));
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(help_out.contains("--diagnostics"));
    assert!(help_out.contains("--self-test"));
    assert!(help_out.contains("--workflow-smoke"));
    assert!(help_out.contains("--api"));
    assert!(help_out.contains("--export-log"));
    assert!(help_out.contains("--mcp"));
    assert!(help_out.contains("--channel"));
    assert!(help_out.contains("transcribe"));
    assert!(help_out.contains("backup"));
    assert!(help_out.contains("import"));
    assert!(help_out.contains("updater"));
}

#[test]
fn unknown_arguments_return_exit_code_2() {
    let empty = run_bin(&[], None);
    assert_eq!(empty.status.code(), Some(2));

    let unknown = run_bin(&["--definitely-not-a-flag"], None);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(!unknown.stderr.is_empty());

    let extra_ver = run_bin(&["--version", "extra"], None);
    assert_eq!(extra_ver.status.code(), Some(2));

    let missing_diag = run_bin(&["--diagnostics"], None);
    assert_eq!(missing_diag.status.code(), Some(2));

    let bad_smoke = run_bin(&["--workflow-smoke", "0"], None);
    assert_eq!(bad_smoke.status.code(), Some(2));

    let bad_backup = run_bin(&["backup", "unknown-sub"], None);
    assert_eq!(bad_backup.status.code(), Some(2));
}

#[test]
fn diagnostics_writes_privacy_safe_report_refuses_overwrite_and_leaks_zero_secrets() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();

    let id = AppIdentity::openwhisper();
    let secret_api_key = "sk-SUPER_SECRET_KEY_NEVER_LEAK_987654321";
    let secret_token = "tok_PRIVATE_BEARER_SECRET_VALUE_ABCDEF";
    let secret_prompt = "CONFIDENTIAL_USER_CUSTOM_PROMPT_SENTINEL";
    let secret_snippet = "PRIVATE_SNIPPET_BODY_SENTINEL";
    let secret_dict_term = "PRIVATE_DICT_TERM_SENTINEL";
    let secret_transcript = "TOP_SECRET_SPOKEN_TRANSCRIPT_DO_NOT_LEAK";

    // Write settings containing secrets, custom prompts, snippets, dictionary terms, and extra keys.
    let settings_json = serde_json::json!({
        "selected_model": "parakeet",
        "ui_theme": "dark",
        "ui_font_scale": 115,
        "transcript_cleanup_enabled": true,
        "transcript_cleanup_prompt": secret_prompt,
        "dictation_dictionary": [{ "id": "d1", "term": secret_dict_term, "heard": [] }],
        "dictation_snippets": [{ "id": "s1", "trigger": "sig", "text": secret_snippet }],
        "automation_webhooks": [{ "url": "https://user:pass@hook.example.com", "secret": secret_token }],
        "custom_api_key": secret_api_key,
        "bearer_token": secret_token,
    });
    fs::write(
        data_dir.join(id.settings_file),
        serde_json::to_string_pretty(&settings_json).unwrap(),
    )
    .unwrap();

    // Also populate SQLite DB with a sensitive transcript that must NEVER appear in diagnostics.
    let db = Database::open(data_dir.join(id.database_file)).unwrap();
    HistoryRepository::new(db.clone())
        .insert(NewHistoryEntry {
            id: Some("secret-rec-1".to_owned()),
            raw_text: secret_transcript.to_owned(),
            cleaned_text: Some(secret_transcript.to_owned()),
            ..NewHistoryEntry::default()
        })
        .unwrap();
    db.close().unwrap();

    let out_file = tmp.path().join("diag.json");
    let out_str = out_file.to_string_lossy().into_owned();

    // 1. Initial write succeeds.
    let first = run_bin(&["--diagnostics", &out_str], Some(&data_dir));
    assert_eq!(
        first.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let raw = fs::read_to_string(&out_file).expect("read diagnostics json");
    let report: Value = serde_json::from_str(&raw).expect("parse diagnostics json");

    // Verify expected fields & `a01-packaged-registered-only` (build tree is NOT packaged).
    assert_eq!(report["app"]["name"], "RustyWhisper");
    assert_eq!(report["app"]["packaged"], false);
    assert_eq!(report["settings"]["redacted"], true);
    assert_eq!(report["settings"]["ai_cleanup"]["has_custom_prompt"], true);
    assert_eq!(
        report["settings"]["personalize_counts"]["dictionary_entries"],
        1
    );
    assert_eq!(report["settings"]["personalize_counts"]["snippets"], 1);
    assert_eq!(report["paths"]["database_exists"], true);

    // Zero secret or transcript leak check.
    for forbidden in [
        secret_api_key,
        secret_token,
        secret_prompt,
        secret_snippet,
        secret_dict_term,
        secret_transcript,
        "hook.example.com",
    ] {
        assert!(
            !raw.contains(forbidden),
            "diagnostics report leaked forbidden value '{forbidden}'"
        );
    }

    // 2. Second write without --force refuses overwrite and leaves file untouched.
    fs::write(&out_file, "SENTINEL_EXISTING_CONTENT").unwrap();
    let second = run_bin(&["--diagnostics", &out_str], Some(&data_dir));
    assert_eq!(second.status.code(), Some(1));
    assert_eq!(
        fs::read_to_string(&out_file).unwrap(),
        "SENTINEL_EXISTING_CONTENT"
    );

    // 3. With --force, overwrite succeeds.
    let forced = run_bin(&["--diagnostics", &out_str, "--force"], Some(&data_dir));
    assert_eq!(forced.status.code(), Some(0));
    let forced_json: Value =
        serde_json::from_str(&fs::read_to_string(&out_file).unwrap()).expect("valid json");
    assert_eq!(forced_json["app"]["name"], "RustyWhisper");
}

#[test]
fn self_test_and_installed_layout_check_work() {
    let tmp = TempDir::new().expect("tempdir");

    // Standard --self-test passes cleanly in isolation.
    let res = run_bin(&["--self-test"], Some(tmp.path()));
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );
    let out = String::from_utf8_lossy(&res.stdout);
    assert!(
        out.contains("RustyWhisper self-test passed"),
        "stdout: {out}"
    );

    // --self-test --installed against a staged release tree with a valid manifest passes.
    let staged = tmp.path().join("staged_install");
    fs::create_dir_all(staged.join("webui")).unwrap();
    fs::write(staged.join(APP_EXE_NAME), b"app-binary").unwrap();
    fs::write(staged.join(UPDATER_EXE_NAME), b"updater-binary").unwrap();
    fs::write(staged.join("webui/index.html"), b"<html>ok</html>").unwrap();

    let staged_str = staged.to_string_lossy().into_owned();
    let write_m = run_bin(
        &[
            "updater",
            "--write-manifest",
            &staged_str,
            "--version",
            "0.2.0",
        ],
        Some(tmp.path()),
    );
    assert_eq!(write_m.status.code(), Some(0));

    let installed_ok = run_bin(
        &["--self-test", "--installed", "--install-dir", &staged_str],
        Some(tmp.path()),
    );
    assert_eq!(
        installed_ok.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&installed_ok.stdout),
        String::from_utf8_lossy(&installed_ok.stderr)
    );
    assert!(
        String::from_utf8_lossy(&installed_ok.stdout)
            .contains("RustyWhisper installed self-test passed")
    );

    // Tamper with a manifest file -> --self-test --installed must fail with exit code 1.
    fs::write(staged.join("webui/index.html"), b"<html>tampered</html>").unwrap();
    let installed_bad = run_bin(
        &["--self-test", "--installed", "--install-dir", &staged_str],
        Some(tmp.path()),
    );
    assert_eq!(installed_bad.status.code(), Some(1));
}

#[test]
fn export_log_selects_a_local_day_without_truncation_or_overwriting() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let logs = root.join("logs");
    fs::create_dir(&logs).unwrap();
    let yesterday = chrono::Local::now().date_naive().pred_opt().unwrap();
    let one = format!(
        "{yesterday} 08:19:23,001 - INFO - app - {}",
        "x".repeat(530_000)
    );
    let old = format!("1999-10-01 08:19:23,001 - INFO - old - ignore\n{one}\r\n");
    let tail = format!("Traceback\r\n{yesterday} 18:19:23,001 - ERROR - app - failed\n");
    fs::write(logs.join("openwhisper.log.4"), old).unwrap();
    fs::write(logs.join("openwhisper.log"), &tail).unwrap();
    fs::write(logs.join("openwhisper.crash.log"), "unrelated").unwrap();
    let expected = format!("{one}\r\n{tail}");
    for day in ["yesterday", &yesterday.to_string()] {
        let out = root.join("reports").join(format!("{day}.txt"));
        let export = || run_bin(&["--export-log", day, out.to_str().unwrap()], Some(root));
        assert!(export().status.success());
        assert_eq!(fs::read(&out).unwrap(), expected.as_bytes());
        fs::write(&out, "keep").unwrap();
        assert_eq!(export().status.code(), Some(2));
        assert_eq!(fs::read(&out).unwrap(), b"keep");
    }
    let empty = root.join("empty.txt");
    for day in ["2026-02-29", "2000-03-02", "today"] {
        let result = run_bin(&["--export-log", day, empty.to_str().unwrap()], Some(root));
        assert_eq!(result.status.code(), Some(2));
        assert!(!empty.exists());
    }
}

#[test]
fn workflow_smoke_accepts_the_python_positional_report() {
    let args = ow_cli::workflow_smoke::parse_workflow_smoke_args(&["report.json".into()])
        .unwrap()
        .unwrap();
    assert_eq!(args.out_path, Some(PathBuf::from("report.json")));
}

#[test]
fn workflow_smoke_runs_two_cycles_and_emits_perf_json() {
    let tmp = TempDir::new().expect("tempdir");
    let report_path = tmp.path().join("smoke_report.json");
    let report_str = report_path.to_string_lossy().into_owned();

    let res = run_bin(
        &["--workflow-smoke", "2", "--out", &report_str],
        Some(tmp.path()),
    );
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );

    let report: Value =
        serde_json::from_slice(&res.stdout).expect("parse workflow-smoke stdout JSON");
    assert_eq!(report["passed"], true);
    assert_eq!(report["repeats"], 2);
    assert_eq!(report["checks"]["dictation_cycles"], 2);
    assert_eq!(report["checks"]["cancel_and_restart"], true);
    assert_eq!(report["checks"]["autopaste_and_clipboard_restore"], true);
    assert_eq!(report["checks"]["db_reopen_persistence"], true);
    assert_eq!(report["checks"]["recording_recovery"], true);
    assert_eq!(report["checks"]["backup_restore"], true);
    assert_eq!(report["checks"]["previous_data_preserved"], true);

    assert!(report["metrics"]["stop_to_result_p50_ms"].is_number());
    assert!(report["metrics"]["stop_to_result_p95_ms"].is_number());
    assert!(report["metrics"]["key_to_text_p95_ms"].is_number());
    assert!(report["metrics"]["cancel_ms"].is_number());
    assert!(report["metrics"]["restart_ms"].is_number());

    // Output file was also written and matches valid JSON.
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(&report_path).unwrap()).expect("saved report");
    assert_eq!(saved["passed"], true);
    assert_eq!(saved["repeats"], 2);
}

#[test]
fn backup_create_inspect_validate_stage_and_import_work() {
    let tmp = TempDir::new().expect("tempdir");
    let source_dir = tmp.path().join("source_data");
    let target_dir = tmp.path().join("target_data");
    let import_target = tmp.path().join("import_target");
    fs::create_dir_all(&source_dir).unwrap();
    fs::create_dir_all(&target_dir).unwrap();
    fs::create_dir_all(&import_target).unwrap();

    let id = AppIdentity::openwhisper();
    fs::write(
        source_dir.join(id.settings_file),
        AppSettings::default().to_json_string_pretty().unwrap(),
    )
    .unwrap();
    let db = Database::open(source_dir.join(id.database_file)).unwrap();
    HistoryRepository::new(db.clone())
        .insert(NewHistoryEntry {
            id: Some("cli-backup-entry-1".to_owned()),
            raw_text: "Backup CLI integration test entry".to_owned(),
            ..NewHistoryEntry::default()
        })
        .unwrap();
    db.close().unwrap();

    let archive = tmp.path().join("test.owbackup");
    let archive_str = archive.to_string_lossy().into_owned();
    let source_str = source_dir.to_string_lossy().into_owned();
    let target_str = target_dir.to_string_lossy().into_owned();
    let import_target_str = import_target.to_string_lossy().into_owned();

    // backup create
    let created = run_bin(
        &["backup", "create", &archive_str, "--data-dir", &source_str],
        Some(&source_dir),
    );
    assert_eq!(
        created.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&created.stderr)
    );
    let created_json: Value = serde_json::from_slice(&created.stdout).unwrap();
    assert_eq!(created_json["status"], "created");
    assert_eq!(created_json["entry_count"], 1);

    // backup inspect
    let inspected = run_bin(&["backup", "inspect", &archive_str], Some(&source_dir));
    assert_eq!(inspected.status.code(), Some(0));
    let inspected_json: Value = serde_json::from_slice(&inspected.stdout).unwrap();
    assert_eq!(inspected_json["status"], "inspected");
    assert_eq!(inspected_json["format"], "openwhisper-backup");
    assert_eq!(inspected_json["entry_count"], 1);

    // backup validate
    let validated = run_bin(&["backup", "validate", &archive_str], Some(&source_dir));
    assert_eq!(validated.status.code(), Some(0));
    let validated_json: Value = serde_json::from_slice(&validated.stdout).unwrap();
    assert_eq!(validated_json["status"], "valid");

    // backup stage
    let staged = run_bin(
        &["backup", "stage", &archive_str, "--data-dir", &target_str],
        Some(&target_dir),
    );
    assert_eq!(staged.status.code(), Some(0));
    let staged_json: Value = serde_json::from_slice(&staged.stdout).unwrap();
    assert_eq!(staged_json["status"], "staged");
    assert_eq!(staged_json["restart_exit_code"], 73);

    // import --apply
    let imported = run_bin(
        &[
            "import",
            &source_str,
            "--data-dir",
            &import_target_str,
            "--apply",
        ],
        Some(&import_target),
    );
    assert_eq!(
        imported.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&imported.stderr)
    );
    let imported_json: Value = serde_json::from_slice(&imported.stdout).unwrap();
    assert_eq!(imported_json["status"], "applied");
}

#[test]
fn updater_cli_help_manifest_pack_verify_and_unknown_args() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let log_file = data_dir.join("logs").join("updater.log");

    // --help prints usage, exits 0, opens NO updater.log (`a16-updater-log-and-unknown-command`).
    let help = run_bin(&["updater", "--help"], Some(&data_dir));
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help.stdout).contains("--write-manifest"));
    assert!(!log_file.exists(), "--help must not open updater.log");

    // Prepare a release tree and run --write-manifest, --pack-archive, --verify-archive.
    let tree = tmp.path().join("release_tree");
    fs::create_dir_all(tree.join("webui")).unwrap();
    fs::write(tree.join(APP_EXE_NAME), b"app-0.3.0").unwrap();
    fs::write(tree.join(UPDATER_EXE_NAME), b"updater-0.3.0").unwrap();
    fs::write(tree.join("webui/index.html"), b"<h1>0.3.0</h1>").unwrap();
    let tree_str = tree.to_string_lossy().into_owned();
    let zip_path = tmp.path().join("RustyWhisper-0.3.0-win64.zip");
    let zip_str = zip_path.to_string_lossy().into_owned();

    let wm = run_bin(
        &[
            "updater",
            "--write-manifest",
            &tree_str,
            "--version",
            "0.3.0",
        ],
        Some(&data_dir),
    );
    assert_eq!(wm.status.code(), Some(0));
    assert!(
        !log_file.exists(),
        "--write-manifest must not open updater.log"
    );

    let pack = run_bin(
        &[
            "updater",
            "--pack-archive",
            &tree_str,
            "--version",
            "0.3.0",
            "--out",
            &zip_str,
        ],
        Some(&data_dir),
    );
    assert_eq!(pack.status.code(), Some(0));
    assert!(
        !log_file.exists(),
        "--pack-archive must not open updater.log"
    );

    let verify = run_bin(
        &[
            "updater",
            "--verify-archive",
            &zip_str,
            "--version",
            "0.3.0",
        ],
        Some(&data_dir),
    );
    assert_eq!(verify.status.code(), Some(0));
    assert!(
        !log_file.exists(),
        "--verify-archive must not open updater.log"
    );

    // Unknown updater command opens updater.log, prints usage to stderr, exits 2.
    let unknown = run_bin(&["updater", "--bogus-flag"], Some(&data_dir));
    assert_eq!(unknown.status.code(), Some(2));
    assert!(!unknown.stderr.is_empty());
    assert!(
        log_file.is_file(),
        "unknown updater command should open updater.log"
    );
}

#[test]
fn mcp_read_only_refuses_a_missing_database_without_creating_it() {
    let tmp = TempDir::new().unwrap();
    let file = tmp.path().join("unused").join("history.db");
    let output = run_bin(
        &["--mcp", "--read-only", "--database", file.to_str().unwrap()],
        Some(tmp.path()),
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(!file.parent().unwrap().exists());
    assert!(!String::from_utf8_lossy(&output.stderr).contains(file.to_str().unwrap()));
}

#[test]
fn mcp_and_channel_stdio_round_trip() {
    let tmp = TempDir::new().expect("tempdir");
    let db_path = tmp.path().join("mcp.db");
    let db = Database::open(&db_path).unwrap();
    HistoryRepository::new(db.clone())
        .insert(NewHistoryEntry {
            id: Some("mcp-rec-1".to_owned()),
            raw_text: "Hello from MCP CLI test".to_owned(),
            ..NewHistoryEntry::default()
        })
        .unwrap();
    db.close().unwrap();

    // 1. Test `openwhisper-cli --mcp` over stdio pipes.
    let mut mcp_child = Command::new(cli_bin())
        .args(["--mcp", "--database", &db_path.to_string_lossy()])
        .env("OPENWHISPER_DATA_DIR", tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn --mcp");
    {
        let stdin = mcp_child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-11-25"}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"list_transcriptions","arguments":{{}}}}}}"#
        )
        .unwrap();
    }
    let mcp_out = mcp_child.wait_with_output().unwrap();
    assert_eq!(
        mcp_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&mcp_out.stderr)
    );
    let lines: Vec<&str> = std::str::from_utf8(&mcp_out.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(
        lines.len(),
        2,
        "expected 2 MCP JSON-RPC responses: {lines:?}"
    );
    let init_resp: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "openwhisper");
    let list_resp: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(list_resp["result"]["isError"], false);
    assert!(lines[1].contains("Hello from MCP CLI test"));

    // 2. Test `openwhisper-cli --channel` over stdio pipes.
    let mut ch_child = Command::new(cli_bin())
        .args(["--channel"])
        .env("OPENWHISPER_DATA_DIR", tmp.path())
        // Keep the handshake independent of local channel settings and keyring.
        .env("OPENWHISPER_LIVE_API_URL", "http://127.0.0.1:1")
        .env("OPENWHISPER_CHANNEL_TOKEN", "test-only-channel-token")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn --channel");
    {
        let stdin = ch_child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-11-25"}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"server/discover","params":{{}}}}"#
        )
        .unwrap();
    }
    let ch_out = ch_child.wait_with_output().unwrap();
    assert_eq!(ch_out.status.code(), Some(0));
    let ch_lines: Vec<&str> = std::str::from_utf8(&ch_out.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(ch_lines.len(), 3);
    let ch_init: Value = serde_json::from_str(ch_lines[0]).unwrap();
    assert!(ch_init["result"]["capabilities"]["experimental"]["claude/channel"].is_object());
    let ch_tools: Value = serde_json::from_str(ch_lines[1]).unwrap();
    assert_eq!(ch_tools["result"]["tools"][0]["name"], "reply");
    let ch_discover: Value = serde_json::from_str(ch_lines[2]).unwrap();
    assert_eq!(ch_discover["error"]["code"], -32601);
}

#[test]
fn client_cli_refuses_local_inference_before_model_discovery_and_preserves_help() {
    let folder = TempDir::new().unwrap();
    let request = |args: &[&str]| {
        Command::new(cli_bin())
            .env("OPENWHISPER_EDITION", "client")
            .env("OPENWHISPER_DATA_DIR", folder.path())
            .env_remove("OPENWHISPER_CLOUD_API_KEY")
            .env_remove("OPENAI_API_KEY")
            .args(args)
            .output()
            .unwrap()
    };
    let output = request(&[
        "transcribe",
        "missing.wav",
        "--runtime-dir",
        "missing",
        "--model",
        "missing.gguf",
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("local models require the full edition")
    );
    let help = request(&["transcribe", "--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--cloud"));
}

#[test]
fn api_validation_and_transcribe_formats_work() {
    let tmp = TempDir::new().expect("tempdir");

    // --api without OPENWHISPER_API_TOKEN exits 2.
    let no_tok = run_bin(&["--api"], Some(tmp.path()));
    assert_eq!(no_tok.status.code(), Some(2));

    // --api with non-loopback host exits 2.
    let bad_host = run_bin(&["--api", "--host", "0.0.0.0"], Some(tmp.path()));
    assert_eq!(bad_host.status.code(), Some(2));

    // transcribe without --runtime-dir / --model exits 2.
    let wav_path = tmp.path().join("sample.wav");
    write_wav_16k_mono_f32(
        &wav_path,
        &vec![0.1_f32; TARGET_SAMPLE_RATE_HZ as usize / 2],
    )
    .unwrap();
    let missing_rt = run_bin(
        &["transcribe", &wav_path.to_string_lossy()],
        Some(tmp.path()),
    );
    assert_eq!(missing_rt.status.code(), Some(2));

    // Verify all four transcribe output formats (txt, json, srt, vtt) through FakeSpeechBackend.
    let backend = FakeSpeechBackend::new();
    let sample_transcript = Transcript {
        text: "Hello world. Second line.".to_owned(),
        words: Vec::new(),
        segments: vec![
            TranscriptSegment {
                text: "Hello world.".to_owned(),
                start_s: 0.0,
                end_s: 1.25,
            },
            TranscriptSegment {
                text: "Second line.".to_owned(),
                start_s: 1.5,
                end_s: 2.75,
            },
        ],
        audio_processed_s: 2.75,
    };

    for (fmt, expected_snippet) in [
        (OutputFormat::Txt, "Hello world. Second line."),
        (OutputFormat::Json, "\"audio_processed_s\": 2.75"),
        (OutputFormat::Srt, "00:00:00,000 --> 00:00:01,250"),
        (OutputFormat::Vtt, "WEBVTT\n\n00:00:00.000 --> 00:00:01.250"),
    ] {
        backend.push_response(Ok(sample_transcript.clone()));
        let args = TranscribeArgs {
            wav_path: wav_path.clone(),
            format: fmt,
            runtime_dir: Some(PathBuf::from("fake-rt")),
            model_path: Some(PathBuf::from("fake-model.gguf")),
            language: Some("en".to_owned()),
            device: DevicePreference::Cpu,
            gpu_index: 0,
            cloud: false,
            cloud_endpoint: None,
            api_key: None,
        };
        let (out, summary) = transcribe_with_backend(
            &backend,
            &args,
            PathBuf::from("fake-rt"),
            PathBuf::from("fake-model.gguf"),
        )
        .expect("transcribe with fake backend");
        assert!(
            out.contains(expected_snippet),
            "format {fmt:?} missing '{expected_snippet}':\n{out}"
        );
        assert!(summary.contains("on cpu"));
    }
}

#[test]
fn diagnostics_golden_vectors_failure_journal_metrics_and_redaction() {
    use ow_cli::diagnostics::{
        ALLOWED_CATEGORIES, ALLOWED_COMPONENTS, DIAGNOSTICS_PRIVACY_NOTE, JOURNAL_NAME,
        METRIC_NAMES, METRICS_NAME, classify_failure_event, sanitize_failure_events,
        sanitize_metric_samples, summarize_metrics,
    };
    use serde_json::json;

    // 1. sanitize_failure_events vectors (`services.diagnostics.py:_failure_events`)
    let ev = |utc: &str, comp: &str, cat: &str, line: Value| json!({"utc": utc, "component": comp, "category": cat, "line": line});
    assert!(sanitize_failure_events(&json!(null)).is_empty());
    assert!(sanitize_failure_events(&json!("not a list")).is_empty());
    assert!(sanitize_failure_events(&json!({})).is_empty());
    assert!(sanitize_failure_events(&json!([1, "x", null, []])).is_empty());

    // Valid timestamps normalized; date-only / invalid dropped
    assert_eq!(
        sanitize_failure_events(&json!([
            ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(12)),
            ev("2026-11-14T10:00:00", "recorder", "OSError", json!(12)),
            ev(
                "2026-11-14 10:00:00+01:30",
                "recorder",
                "OSError",
                json!(12)
            ),
            ev("2026-11-14", "recorder", "OSError", json!(12)),
            ev("bad", "recorder", "OSError", json!(12)),
            ev("", "recorder", "OSError", json!(12)),
        ]))
        .len(),
        3
    );

    // Line bounds: 1..=99999 kept; 0, 100000, -5, bool, string, float -> null
    let line_cases = sanitize_failure_events(&json!([
        ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(1)),
        ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(99999)),
        ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(0)),
        ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(100000)),
        ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(-5)),
        ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(true)),
        ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!("3")),
        ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(3.0)),
    ]));
    assert_eq!(line_cases[0]["line"], json!(1));
    assert_eq!(line_cases[1]["line"], json!(99999));
    for item in &line_cases[2..] {
        assert_eq!(item["line"], Value::Null);
    }

    // Extra private fields (message, traceback) are stripped
    let stripped = sanitize_failure_events(&json!([{
        "utc": "2026-11-14T10:00:00+00:00",
        "component": "recorder",
        "category": "OSError",
        "line": 12,
        "message": "private text",
        "traceback": "private stack"
    }]));
    assert_eq!(stripped.len(), 1);
    assert!(stripped[0].get("message").is_none());
    assert!(stripped[0].get("traceback").is_none());

    // Only last 50 entries are inspected before filtering
    let mut sixty: Vec<Value> = (1..=60)
        .map(|n| ev("2026-11-14T10:00:00Z", "recorder", "OSError", json!(n)))
        .collect();
    let kept_sixty = sanitize_failure_events(&Value::Array(sixty.clone()));
    assert_eq!(kept_sixty.len(), 50);
    assert_eq!(kept_sixty[0]["line"], json!(11));
    assert_eq!(kept_sixty[49]["line"], json!(60));

    sixty.truncate(50);
    sixty.extend((0..5).map(|_| json!("junk")));
    let tail_junk = sanitize_failure_events(&Value::Array(sixty));
    assert_eq!(tail_junk.len(), 45);
    assert_eq!(tail_junk[0]["line"], json!(6));

    assert_eq!(ALLOWED_COMPONENTS.len(), 15);
    assert_eq!(ALLOWED_CATEGORIES.len(), 10);
    assert_eq!(METRIC_NAMES.len(), 16);

    // 2. sanitize_metric_samples & summarize_metrics (`services.diagnostics.py`)
    let samples = sanitize_metric_samples(&json!({
        "secret": [1],
        "stop_to_result_s": [0, -0.0, -1, 1e12, 1e13, true, false, "1", null, 2.5],
        "dropped_frames": [],
        "peak_rss_mb": [512.25]
    }));
    assert!(!samples.contains_key("secret"));
    assert!(!samples.contains_key("dropped_frames"));
    assert_eq!(samples["stop_to_result_s"], vec![0.0, 0.0, 1e12, 2.5]);
    assert_eq!(samples["peak_rss_mb"], vec![512.25]);

    // Last 100 samples before filtering
    let mut over_100: Vec<Value> = (0..150).map(|n| json!(n)).collect();
    let capped = sanitize_metric_samples(&json!({"shutdown_s": over_100}));
    assert_eq!(capped["shutdown_s"].len(), 100);
    assert_eq!(capped["shutdown_s"][0], 50.0);
    assert_eq!(capped["shutdown_s"][99], 149.0);
    over_100.clear();

    // Linear percentile interpolation & latest tracking
    let summary = summarize_metrics(&json!({
        "stop_to_result_s": [3, 1, 2],
        "cancel_s": [7, 3, 9, 1, 12, 5, 8, 2, 20, 4, 6, 11, 10, 15, 13, 14, 19, 17, 16, 18]
    }));
    assert_eq!(summary["stop_to_result_s"]["count"], 3);
    assert_eq!(summary["stop_to_result_s"]["p50"], 2.0);
    assert_eq!(summary["stop_to_result_s"]["maximum"], 3.0);
    assert_eq!(summary["stop_to_result_s"]["latest"], 2.0);
    // For 1..=20 (len 20): p50 at idx 9.5 -> 10.5, p95 at idx 18.05 -> 19.05
    assert!((summary["cancel_s"]["p50"].as_f64().unwrap() - 10.5).abs() < 1e-9);
    assert!((summary["cancel_s"]["p95"].as_f64().unwrap() - 19.05).abs() < 1e-9);
    assert_eq!(summary["cancel_s"]["latest"], 18.0);

    // 3. classify_failure_event (`services.diagnostics.py:FailureCapture`)
    assert_eq!(
        classify_failure_event("services.recorder", None, Some(44))["component"],
        "recorder"
    );
    assert_eq!(
        classify_failure_event("services.recorder.x", None, Some(44))["component"],
        "recorder"
    );
    assert_eq!(
        classify_failure_event("services.recorderx", None, Some(44))["component"],
        "application"
    );
    assert_eq!(
        classify_failure_event("services.runtime.transcription.job", None, Some(44))["component"],
        "runtime.transcription"
    );
    assert_eq!(
        classify_failure_event("transcriber.y", None, Some(44))["component"],
        "transcriber"
    );
    assert_eq!(
        classify_failure_event("ui_qt.z", None, Some(44))["component"],
        "ui"
    );
    assert_eq!(
        classify_failure_event("meeting.a", None, Some(44))["component"],
        "meeting"
    );
    assert_eq!(
        classify_failure_event("other", None, Some(44))["component"],
        "application"
    );

    assert_eq!(
        classify_failure_event("services.recorder", None, Some(44))["category"],
        "LoggedError"
    );
    assert_eq!(
        classify_failure_event("services.recorder", Some("ConnectionResetError"), Some(44))["category"],
        "ConnectionError"
    );
    assert_eq!(
        classify_failure_event("services.recorder", Some("BrokenPipeError"), Some(44))["category"],
        "ConnectionError"
    );
    assert_eq!(
        classify_failure_event("services.recorder", Some("UnicodeDecodeError"), Some(44))["category"],
        "ValueError"
    );
    assert_eq!(
        classify_failure_event("services.recorder", Some("NotImplementedError"), Some(44))["category"],
        "RuntimeError"
    );
    assert_eq!(
        classify_failure_event("services.recorder", Some("KeyError"), Some(44))["category"],
        "Error"
    );

    // 4. End-to-end `--diagnostics` includes sanitized failures/metrics, privacy note, and redacts endpoint credentials
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(data_dir.join("logs")).unwrap();
    let id = AppIdentity::openwhisper();
    let settings = json!({
        "api_transcription_endpoint": "https://alice:TOP_SECRET_PASS@speech.example.com/v1?api_key=sk-LEAK_ME",
        "selected_model":"local_whisper",
        "whisper_device":"cpu",
        "whisper_model":"CUSTOM_PRIVATE_VALUE",
        "local_asr_models":{"other":"CUSTOM_PRIVATE_VALUE","a":"parakeet-v3","b":"parakeet-v3"},
        "transcript_cleanup_provider":"CUSTOM_PRIVATE_VALUE",
        "local_asr_language":"CUSTOM_PRIVATE_VALUE",
        "meeting_language":"CUSTOM_PRIVATE_VALUE"
    });
    fs::write(data_dir.join(id.settings_file), settings.to_string()).unwrap();
    fs::write(
        data_dir.join("logs").join(JOURNAL_NAME),
        json!([{
            "utc": "2026-11-14T10:00:00Z",
            "component": "recorder",
            "category": "TimeoutError",
            "line": 77,
            "message": "SECRET_FAILURE_TEXT"
        }])
        .to_string(),
    )
    .unwrap();
    fs::write(
        data_dir.join("logs").join(METRICS_NAME),
        json!({
            "stop_to_result_s": [0.2, 0.4, 0.6],
            "private_metric": [999]
        })
        .to_string(),
    )
    .unwrap();

    let out_file = tmp.path().join("full-diag.json");
    let res = run_bin(
        &["--diagnostics", &out_file.to_string_lossy()],
        Some(&data_dir),
    );
    assert_eq!(res.status.code(), Some(0));
    let raw = fs::read_to_string(&out_file).unwrap();
    assert!(!raw.contains("TOP_SECRET_PASS"));
    assert!(!raw.contains("sk-LEAK_ME"));
    assert!(!raw.contains("SECRET_FAILURE_TEXT"));
    assert!(!raw.contains("private_metric"));
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed["privacy"], DIAGNOSTICS_PRIVACY_NOTE);
    assert!(!raw.contains("speech.example.com"));
    assert!(!raw.contains("CUSTOM_PRIVATE_VALUE"));
    assert!(!raw.contains(tmp.path().file_name().unwrap().to_str().unwrap()));
    assert_eq!(parsed["engine"]["selected_model"], "local_whisper");
    assert_eq!(parsed["engine"]["whisper_model"], "default_or_custom");
    assert_eq!(parsed["engine"]["whisper_device"], "cpu");
    assert_eq!(parsed["engine"]["local_models"], json!(["parakeet-v3"]));
    assert_eq!(parsed["recent_metrics"], parsed["metrics"]);
    assert_eq!(parsed["recent_failures"].as_array().unwrap().len(), 1);
    assert_eq!(parsed["recent_failures"][0]["category"], "TimeoutError");
    assert_eq!(parsed["metrics"]["stop_to_result_s"]["count"], 3);
    assert_eq!(parsed["metrics"]["stop_to_result_s"]["p50"], 0.4);
}

#[test]
fn transcribe_audio_format_handling_ffmpeg_fallback_and_errors() {
    use ow_cli::transcribe::load_audio_as_16k_mono_f32_with_ffmpeg;

    let tmp = TempDir::new().expect("tempdir");
    let missing_ffmpeg = tmp.path().join("no-such-ffmpeg-binary");

    // 1. Native WAV succeeds without needing ffmpeg
    let wav_path = tmp.path().join("clip.wav");
    write_wav_16k_mono_f32(&wav_path, &vec![0.25_f32; 1600]).unwrap();
    let wav_samples =
        load_audio_as_16k_mono_f32_with_ffmpeg(&wav_path, &missing_ffmpeg).expect("native WAV");
    assert_eq!(wav_samples.len(), 1600);

    // 2. Missing file & directory produce clear errors
    let missing_err =
        load_audio_as_16k_mono_f32_with_ffmpeg(&tmp.path().join("nope.wav"), &missing_ffmpeg)
            .unwrap_err();
    assert!(missing_err.contains("not found"));
    let dir_err = load_audio_as_16k_mono_f32_with_ffmpeg(tmp.path(), &missing_ffmpeg).unwrap_err();
    assert!(dir_err.contains("not a file"));

    // 3. Unsupported extension (.txt) rejected with supported format list
    let txt_path = tmp.path().join("notes.txt");
    fs::write(&txt_path, b"not audio").unwrap();
    let txt_err = load_audio_as_16k_mono_f32_with_ffmpeg(&txt_path, &missing_ffmpeg).unwrap_err();
    assert!(txt_err.contains("unsupported audio format"));
    assert!(txt_err.contains("wav"));
    assert!(txt_err.contains("mp3"));

    // 4. Non-WAV (.mp3) with missing ffmpeg returns clear actionable FFmpeg/WAV guidance
    let mp3_path = tmp.path().join("voice.mp3");
    fs::write(&mp3_path, b"ID3fake-mp3-data").unwrap();
    let no_ff_err = load_audio_as_16k_mono_f32_with_ffmpeg(&mp3_path, &missing_ffmpeg).unwrap_err();
    assert!(no_ff_err.contains("mp3"));
    assert!(no_ff_err.contains("FFmpeg") || no_ff_err.contains("ffmpeg"));
    assert!(no_ff_err.contains("WAV"));

    // 5. Corrupt WAV with missing ffmpeg returns clear WAV read error
    let bad_wav = tmp.path().join("corrupt.wav");
    fs::write(&bad_wav, b"NOT_A_RIFF_HEADER").unwrap();
    let bad_wav_err =
        load_audio_as_16k_mono_f32_with_ffmpeg(&bad_wav, &missing_ffmpeg).unwrap_err();
    assert!(bad_wav_err.contains("failed to read WAV"));

    // 6. Fake ffmpeg executable on Unix verifies full compressed-audio decode & error path
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let ok_ffmpeg = tmp.path().join("fake-ffmpeg-ok.sh");
        fs::write(
            &ok_ffmpeg,
            "#!/bin/sh\npython3 -c 'import struct, sys; sys.stdout.buffer.write(struct.pack(\"<4f\", 0.1, -0.2, 0.3, -0.4))'\n",
        )
        .unwrap();
        let mut perms = fs::metadata(&ok_ffmpeg).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&ok_ffmpeg, perms).unwrap();

        let decoded = load_audio_as_16k_mono_f32_with_ffmpeg(&mp3_path, &ok_ffmpeg)
            .expect("fake ffmpeg decode");
        assert_eq!(decoded.len(), 4);
        assert!((decoded[0] - 0.1).abs() < 1e-6);
        assert!((decoded[3] + 0.4).abs() < 1e-6);

        let err_ffmpeg = tmp.path().join("fake-ffmpeg-err.sh");
        fs::write(
            &err_ffmpeg,
            "#!/bin/sh\necho 'Invalid data found when processing input' >&2\nexit 1\n",
        )
        .unwrap();
        let mut perms2 = fs::metadata(&err_ffmpeg).unwrap().permissions();
        perms2.set_mode(0o755);
        fs::set_permissions(&err_ffmpeg, perms2).unwrap();

        let fail_err = load_audio_as_16k_mono_f32_with_ffmpeg(&mp3_path, &err_ffmpeg).unwrap_err();
        assert!(fail_err.contains("Invalid data found when processing input"));
    }
}

#[test]
fn workflow_smoke_reports_real_peak_rss_mb_and_parses_proc_status() {
    use ow_cli::workflow_smoke::{parse_proc_status_peak_rss_mb, sample_peak_rss_mb};

    // Unit-test `/proc/self/status` VmHWM & VmRSS parsing.
    let sample_hwm =
        "Name:\topenwhisper-cli\nVmPeak:\t123456 kB\nVmHWM:\t 49152 kB\nVmRSS:\t 32768 kB\n";
    assert_eq!(parse_proc_status_peak_rss_mb(sample_hwm), Some(48.0));

    let sample_rss_only = "Name:\topenwhisper-cli\nVmRSS:\t 24576 kB\n";
    assert_eq!(parse_proc_status_peak_rss_mb(sample_rss_only), Some(24.0));
    assert_eq!(
        parse_proc_status_peak_rss_mb("Name:\topenwhisper-cli\n"),
        None
    );

    // Live OS peak RSS sampling must return a positive number on Linux/macOS/Windows.
    let rss = sample_peak_rss_mb().expect("sample_peak_rss_mb should return Some on supported OS");
    assert!(rss > 0.0, "expected positive peak_rss_mb, got {rss}");

    // End-to-end `--workflow-smoke` must emit a non-null numeric `peak_rss_mb`.
    let tmp = TempDir::new().expect("tempdir");
    let res = run_bin(&["--workflow-smoke", "1"], Some(tmp.path()));
    assert_eq!(
        res.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&res.stderr)
    );
    let report: Value = serde_json::from_slice(&res.stdout).expect("parse workflow-smoke json");
    let peak = report["metrics"]["peak_rss_mb"]
        .as_f64()
        .expect("workflow-smoke metrics.peak_rss_mb must be a real number, not null");
    assert!(peak > 0.0, "expected peak_rss_mb > 0, got {peak}");
}

#[test]
fn perf_bench_emits_schema1_json_for_all_non_gui_metrics() {
    let tmp = TempDir::new().expect("tempdir");
    let out_dir = tmp.path().join("perf_out");
    let out_str = out_dir.to_string_lossy().into_owned();

    let res = run_bin(
        &["perf-bench", "--out-dir", &out_str, "--iterations", "2"],
        Some(tmp.path()),
    );
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );

    let stdout = String::from_utf8_lossy(&res.stdout);
    assert!(
        stdout.contains("METRIC"),
        "missing summary table header:\n{stdout}"
    );
    assert!(
        stdout.contains("history_refresh_100_ms"),
        "missing history metric:\n{stdout}"
    );
    assert!(
        stdout.contains("agent_pass_overhead_p95_ms"),
        "missing agent metric:\n{stdout}"
    );

    let expected_metrics = [
        ("history_refresh_100_ms", "ms"),
        ("meeting_state_runtime_write_ms", "ms"),
        ("meeting_state_summary_patch_ms", "ms"),
        ("meeting_state_card_edit_ms", "ms"),
        ("dictation_stop_overhead_ms", "ms"),
        ("dictation_stop_journal_ms", "ms"),
        ("dictation_stop_wav_save_ms", "ms"),
        ("dictation_stop_convert_ms", "ms"),
        ("remote_round_trip_ms", "ms"),
        ("remote_request_ms", "ms"),
        ("api_upload_ms", "ms"),
        ("api_upload_cold_ms", "ms"),
        ("agent_ttft_overhead_p95_ms", "ms"),
        ("agent_pass_overhead_p95_ms", "ms"),
        ("quit_transcribing_ms", "ms"),
        ("quit_installing_ms", "ms"),
        ("shutdown_s", "s"),
        ("stop_to_result_p50_ms", "ms"),
        ("stop_to_result_p95_ms", "ms"),
        ("key_to_text_p50_ms", "ms"),
        ("key_to_text_p95_ms", "ms"),
        ("cancel_ms", "ms"),
        ("restart_ms", "ms"),
        ("peak_rss_mb", "MB"),
    ];

    for (metric, expected_unit) in expected_metrics {
        let path = out_dir.join(format!("{metric}.json"));
        assert!(
            path.is_file(),
            "missing schema-1 metric file {}",
            path.display()
        );
        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).expect("valid metric JSON");
        assert_eq!(parsed["schema"], 1, "{metric} schema != 1");
        assert_eq!(parsed["metric"], metric);
        assert_eq!(parsed["unit"], expected_unit);
        let samples = parsed["samples"]
            .as_array()
            .expect("samples must be a JSON array");
        assert!(!samples.is_empty(), "{metric} samples must be non-empty");
        assert!(parsed["p50"].is_number(), "{metric} p50 missing");
        assert!(parsed["p95"].is_number(), "{metric} p95 missing");
        assert!(parsed["max"].is_number(), "{metric} max missing");
        assert!(parsed["machine"]["platform"].is_string());
    }
}

#[test]
fn backup_apply_executes_staged_restore_and_create_acquires_data_lease() {
    use ow_db::{DataLease, LeaseMode};

    let tmp = TempDir::new().expect("tempdir");
    let source_dir = tmp.path().join("source");
    let target_dir = tmp.path().join("target");
    fs::create_dir_all(&source_dir).unwrap();
    fs::create_dir_all(&target_dir).unwrap();

    let id = AppIdentity::openwhisper();
    fs::write(
        source_dir.join(id.settings_file),
        AppSettings::default().to_json_string_pretty().unwrap(),
    )
    .unwrap();
    let src_db = Database::open(source_dir.join(id.database_file)).unwrap();
    HistoryRepository::new(src_db.clone())
        .insert(NewHistoryEntry {
            id: Some("apply-restore-entry-1".to_owned()),
            raw_text: "Restored via backup apply".to_owned(),
            ..NewHistoryEntry::default()
        })
        .unwrap();
    src_db.close().unwrap();

    let archive = tmp.path().join("apply_test.owbackup");
    let archive_str = archive.to_string_lossy().into_owned();
    let source_str = source_dir.to_string_lossy().into_owned();
    let target_str = target_dir.to_string_lossy().into_owned();

    // 1. Holding an Exclusive DataLease on source_dir must cause `backup create` to fail cleanly.
    let exclusive = DataLease::acquire(&source_dir, id, LeaseMode::Exclusive).unwrap();
    let blocked = run_bin(
        &["backup", "create", &archive_str, "--data-dir", &source_str],
        Some(&source_dir),
    );
    assert_eq!(blocked.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&blocked.stderr).contains("data lease"),
        "expected data lease error, got: {}",
        String::from_utf8_lossy(&blocked.stderr)
    );
    exclusive.release();

    // 2. Once released, `backup create` succeeds.
    let created = run_bin(
        &["backup", "create", &archive_str, "--data-dir", &source_str],
        Some(&source_dir),
    );
    assert_eq!(
        created.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&created.stderr)
    );

    // 3. `backup apply` with nothing staged fails cleanly with exit 1.
    let nothing = run_bin(
        &["backup", "apply", "--data-dir", &target_str],
        Some(&target_dir),
    );
    assert_eq!(nothing.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&nothing.stderr).contains("no staged restore pending"),
        "stderr: {}",
        String::from_utf8_lossy(&nothing.stderr)
    );

    // 4. Write prior settings in target_dir, stage restore, then `backup apply`.
    let prior_settings = r#"{"prior_marker":"keep_in_previous"}"#;
    fs::write(target_dir.join(id.settings_file), prior_settings).unwrap();

    let staged = run_bin(
        &["backup", "stage", &archive_str, "--data-dir", &target_str],
        Some(&target_dir),
    );
    assert_eq!(staged.status.code(), Some(0));

    let applied = run_bin(
        &["backup", "apply", "--data-dir", &target_str],
        Some(&target_dir),
    );
    assert_eq!(
        applied.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let applied_json: Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(applied_json["status"], "applied");
    let prev_dir = PathBuf::from(applied_json["previous_dir"].as_str().unwrap());
    assert_eq!(
        fs::read_to_string(prev_dir.join(id.settings_file)).unwrap(),
        prior_settings
    );

    let restored_db = Database::open(target_dir.join(id.database_file)).unwrap();
    let entry = HistoryRepository::new(restored_db.clone())
        .get("apply-restore-entry-1")
        .unwrap()
        .expect("restored history entry should exist");
    assert_eq!(entry.raw_text, "Restored via backup apply");
    restored_db.close().unwrap();
}

#[test]
fn transcribe_cloud_against_loopback_http_and_local_auto_discovery() {
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    use ow_cli::transcribe::discover_local_runtime_and_model;
    use ow_core::{AppPaths, EnvLookup, TargetOs};

    let tmp = TempDir::new().expect("tempdir");
    let wav_path = tmp.path().join("cloud_clip.wav");
    write_wav_16k_mono_f32(
        &wav_path,
        &vec![0.15_f32; TARGET_SAMPLE_RATE_HZ as usize / 2],
    )
    .unwrap();

    // 1. Spin up a loopback mock OpenAI-compatible HTTP transcription server.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback cloud server");
    let addr = listener.local_addr().unwrap();
    let captured_req = Arc::new(Mutex::new(String::new()));
    let captured_srv = Arc::clone(&captured_req);

    let srv = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept cloud upload");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut header_end = None;
        let mut content_len = 0usize;
        loop {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if header_end.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                header_end = Some(pos + 4);
                let headers = String::from_utf8_lossy(&raw[..pos]);
                for line in headers.lines() {
                    if let Some((k, v)) = line.split_once(':')
                        && k.trim().eq_ignore_ascii_case("content-length")
                    {
                        content_len = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            if let Some(hend) = header_end
                && raw.len() >= hend + content_len
            {
                break;
            }
        }
        let header_text =
            String::from_utf8_lossy(&raw[..header_end.unwrap_or(raw.len())]).into_owned();
        *captured_srv.lock().unwrap() = header_text;
        let body = r#"{"text":"Cloud loopback transcript ok."}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(resp.as_bytes()).unwrap();
    });

    let endpoint = format!("http://{addr}/v1");
    let out = run_bin(
        &[
            "transcribe",
            &wav_path.to_string_lossy(),
            "--cloud",
            "--cloud-endpoint",
            &endpoint,
            "--api-key",
            "sk-test-cloud-key",
            "--model",
            "gpt-transcribe",
            "--format",
            "json",
        ],
        Some(tmp.path()),
    );
    srv.join().unwrap();

    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("parse cloud json output");
    assert_eq!(parsed["text"], "Cloud loopback transcript ok.");
    let req_headers = captured_req.lock().unwrap().clone();
    assert!(
        req_headers.contains("POST /v1/audio/transcriptions"),
        "unexpected request line:\n{req_headers}"
    );
    assert!(
        req_headers
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-test-cloud-key"),
        "missing bearer auth header:\n{req_headers}"
    );

    // 2. Verify local AppPaths / settings auto-discovery for --runtime-dir and --model.
    let rt_dir = tmp.path().join("custom_runtime");
    let model_dir = tmp
        .path()
        .join("data")
        .join("speech-models")
        .join("parakeet-v3");
    fs::create_dir_all(&rt_dir).unwrap();
    fs::create_dir_all(&model_dir).unwrap();
    fs::write(model_dir.join("tokens.txt"), b"0 <blk>\n").unwrap();

    struct MapEnv(Vec<(&'static str, String)>);
    impl EnvLookup for MapEnv {
        fn get_var(&self, key: &str) -> Option<String> {
            self.0
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
        }
    }
    let env = MapEnv(vec![
        (
            "OPENWHISPER_DATA_DIR",
            tmp.path().join("data").to_string_lossy().into_owned(),
        ),
        (
            "XDG_DATA_HOME",
            tmp.path().join("xdg").to_string_lossy().into_owned(),
        ),
    ]);
    let paths = AppPaths::resolve(AppIdentity::openwhisper(), &env, TargetOs::Linux);

    let mut settings = AppSettings::default();
    settings.speech.runtime_dir = rt_dir.to_string_lossy().into_owned();
    settings
        .speech
        .local_asr_models
        .insert("parakeet".to_owned(), "parakeet-v3".to_owned());

    let (found_rt, found_model) = discover_local_runtime_and_model(&paths, &settings);
    assert_eq!(found_rt, Some(rt_dir));
    assert_eq!(found_model, Some(model_dir));
}

#[test]
fn self_test_verifies_tls_ca_roots_and_bundled_assets() {
    let tmp = TempDir::new().expect("tempdir");

    // 1. Standard --self-test prints PASS for both `tls_ca_roots` and `bundled_assets`.
    let ok = run_bin(&["--self-test"], Some(tmp.path()));
    assert_eq!(
        ok.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&ok.stdout),
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8_lossy(&ok.stdout);
    assert!(stdout.contains("[PASS] tls_ca_roots:"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("[PASS] bundled_assets:"),
        "stdout:\n{stdout}"
    );

    // 2. Invalid SSL_CERT_FILE fails the `tls_ca_roots` check cleanly.
    let bad_ca = Command::new(cli_bin())
        .args(["--self-test"])
        .env("OPENWHISPER_DATA_DIR", tmp.path())
        .env("SSL_CERT_FILE", tmp.path().join("does-not-exist-ca.pem"))
        .output()
        .expect("spawn --self-test with bad SSL_CERT_FILE");
    assert_eq!(bad_ca.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_ca.stdout).contains("[FAIL] tls_ca_roots:"),
        "stdout: {}",
        String::from_utf8_lossy(&bad_ca.stdout)
    );

    // 3. Staged install missing `webui/index.html` fails `--self-test --installed`.
    let incomplete = tmp.path().join("incomplete_install");
    fs::create_dir_all(&incomplete).unwrap();
    fs::write(incomplete.join(APP_EXE_NAME), b"app-binary").unwrap();
    fs::write(incomplete.join(UPDATER_EXE_NAME), b"updater-binary").unwrap();
    let incomplete_str = incomplete.to_string_lossy().into_owned();
    let wm = run_bin(
        &[
            "updater",
            "--write-manifest",
            &incomplete_str,
            "--version",
            "0.4.0",
        ],
        Some(tmp.path()),
    );
    assert_eq!(wm.status.code(), Some(0));

    let failed = run_bin(
        &[
            "--self-test",
            "--installed",
            "--install-dir",
            &incomplete_str,
        ],
        Some(tmp.path()),
    );
    assert_eq!(failed.status.code(), Some(1));
    let fail_out = String::from_utf8_lossy(&failed.stdout);
    assert!(
        fail_out.contains("[FAIL] bundled_assets:")
            || fail_out.contains("[FAIL] installed_layout:"),
        "expected bundled_assets or installed_layout failure:\n{fail_out}"
    );
}

#[test]
fn channel_accepts_python_overrides_and_protects_local_credentials() {
    use ow_cli::api_mcp_channel::resolve_channel_config_with;
    use ow_platform::credentials::{CredentialStore, MemoryCredentialStore};
    let tmp = TempDir::new().unwrap();
    let store = MemoryCredentialStore::new();
    let service = AppIdentity::openwhisper().credential_service;
    store
        .set(service, "OPENWHISPER_MCP_TOKEN", "legacy")
        .unwrap();
    store
        .set(service, "OPENWHISPER_API_TOKEN", "local")
        .unwrap();
    let config = |url: &str, token: Option<&str>| {
        resolve_channel_config_with(tmp.path(), &store, |key| match key {
            "OPENWHISPER_URL" => Some(url.into()),
            "OPENWHISPER_TOKEN" => token.map(str::to_owned),
            _ => None,
        })
    };
    assert_eq!(
        config("http://localhost", None).unwrap().token.as_deref(),
        Some("local")
    );
    store
        .set(service, "OPENWHISPER_RUST_MCP_TOKEN", "rust")
        .unwrap();
    for local in [
        "http://127.0.0.1:8767",
        "http://[::1]",
        "https://localhost/path",
        "http://[::ffff:127.0.0.1]",
    ] {
        assert_eq!(config(local, None).unwrap().token.as_deref(), Some("rust"));
    }
    let url = "https://example.invalid/mcp";
    assert!(config(url, None).is_err());
    let explicit = config(url, Some("other")).unwrap();
    assert_eq!(explicit.base_url, url);
    assert_eq!(explicit.token.as_deref(), Some("other"));
    for invalid in [
        "http://example.invalid",
        "file:///dev/null",
        "http://localhost.example.invalid",
        "https://user:secret@example.invalid",
        "https://example.invalid?token=secret",
        "bad url",
    ] {
        let err = config(invalid, Some("other")).unwrap_err();
        assert!(!err.contains("secret"));
    }
    assert!(
        resolve_channel_config_with(tmp.path(), &store, |key| match key {
            "OPENWHISPER_LIVE_API_URL" => Some(url.to_owned()),
            "OPENWHISPER_API_TOKEN" => Some("local".to_owned()),
            _ => None,
        })
        .is_err()
    );
}

#[test]
fn channel_auto_discovers_settings_port_keyring_token_and_forwards_live_sse() {
    use ow_cli::api_mcp_channel::{
        ChannelBridgeConfig, resolve_channel_config_with, run_channel_bridge,
    };
    use ow_platform::credentials::{CredentialStore, MemoryCredentialStore};

    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("channel_data");
    fs::create_dir_all(&data_dir).unwrap();
    let id = AppIdentity::openwhisper();

    // 1. Auto-discover `mcp_port` from settings and `OPENWHISPER_MCP_TOKEN` from OS keyring.
    fs::write(data_dir.join(id.settings_file), r#"{"mcp_port": 9123}"#).unwrap();
    let creds = MemoryCredentialStore::new();
    creds
        .set(
            id.credential_service,
            "OPENWHISPER_MCP_TOKEN",
            "tok_from_keyring_0123456789abcdef",
        )
        .unwrap();

    let cfg_mcp = resolve_channel_config_with(&data_dir, &creds, |_| None).unwrap();
    assert_eq!(cfg_mcp.base_url, "http://127.0.0.1:9123");
    assert_eq!(
        cfg_mcp.token.as_deref(),
        Some("tok_from_keyring_0123456789abcdef")
    );

    // 2. Explicit `live_api_port` in settings takes precedence over `mcp_port`.
    fs::write(
        data_dir.join(id.settings_file),
        r#"{"mcp_port": 9123, "live_api_port": 9456}"#,
    )
    .unwrap();
    let cfg_live = resolve_channel_config_with(&data_dir, &creds, |_| None).unwrap();
    assert_eq!(cfg_live.base_url, "http://127.0.0.1:9456");

    // 3. Env vars (`OPENWHISPER_LIVE_API_URL`, `OPENWHISPER_API_TOKEN`) override settings & keyring.
    let cfg_env = resolve_channel_config_with(&data_dir, &creds, |k| match k {
        "OPENWHISPER_LIVE_API_URL" => Some("http://127.0.0.1:9999".to_owned()),
        "OPENWHISPER_API_TOKEN" => Some("tok_from_env_override_0123456789ab".to_owned()),
        _ => None,
    })
    .unwrap();
    assert_eq!(cfg_env.base_url, "http://127.0.0.1:9999");
    assert_eq!(
        cfg_env.token.as_deref(),
        Some("tok_from_env_override_0123456789ab")
    );

    // 4. End-to-end live SSE forwarding via `ChannelBridgeServer::with_live_sse`:
    //    Loopback Axum server streams a `channel.message` frame -> bridge emits
    //    `notifications/claude/channel` to stdout!
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        use axum::Router;
        use axum::http::{HeaderMap, StatusCode, header};
        use axum::response::IntoResponse;
        use axum::routing::get;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let expected_tok = "tok_live_sse_channel_test_0123456789";
        let app = Router::new().route(
            "/v1/events",
            get(move |headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth != format!("Bearer {expected_tok}") {
                    return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                }
                let sse = concat!(
                    "id: 42\n",
                    "event: channel.message\n",
                    "data: {\"id\":42,\"type\":\"channel.message\",\"timestamp\":\"2026-12-27T00:00:00Z\",\"data\":{\"text\":\"Hello from live SSE\",\"origin\":\"dictated\"}}\n\n"
                );
                (
                    [(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")],
                    sse,
                )
                    .into_response()
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(8192);
        let cfg = ChannelBridgeConfig {
            base_url: format!("http://{addr}"),
            token: Some(expected_tok.to_owned()),
        };

        let bridge_task = tokio::spawn(async move {
            run_channel_bridge(&cfg, BufReader::new(stdin_rx), stdout_tx)
                .await
                .unwrap();
        });

        // Send initialize + notifications/initialized to trigger live SSE task.
        stdin_tx
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-11-25\"}}\n\
                  {\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\",\"params\":{}}\n",
            )
            .await
            .unwrap();
        stdin_tx.flush().await.unwrap();

        let mut out_lines = BufReader::new(stdout_rx).lines();
        let init_line = tokio::time::timeout(std::time::Duration::from_secs(3), out_lines.next_line())
            .await
            .expect("init response timeout")
            .unwrap()
            .expect("init response line");
        let init_json: Value = serde_json::from_str(&init_line).unwrap();
        assert_eq!(init_json["id"], 1);

        let notif_line =
            tokio::time::timeout(std::time::Duration::from_secs(5), out_lines.next_line())
                .await
                .expect("live SSE notification timeout")
                .unwrap()
                .expect("live SSE notification line");
        let notif_json: Value = serde_json::from_str(&notif_line).unwrap();
        assert_eq!(notif_json["method"], "notifications/claude/channel");
        assert_eq!(notif_json["params"]["content"], "Hello from live SSE");

        drop(stdin_tx);
        let _ = bridge_task.await;
        srv_task.abort();
    });
}

#[test]
fn updater_os_hooks_wait_for_launcher_and_db_verified_update_health() {
    use std::time::Duration;

    use ow_cli::updater::{
        normalize_updater_args, parse_wait_for_launcher_arg, wait_for_parent_exit,
    };

    // 1. `--wait-for-launcher <pid>:<creation_time>` normalization & parsing.
    let colon_args = vec![
        "--recover".to_owned(),
        "--transaction-id".to_owned(),
        "tx-123".to_owned(),
        "--wait-for-launcher".to_owned(),
        "4321:987654321".to_owned(),
    ];
    let normalized = normalize_updater_args(&colon_args);
    assert_eq!(
        normalized,
        vec![
            "--recover",
            "--transaction-id",
            "tx-123",
            "--wait-for-launcher",
            "4321",
            "987654321"
        ]
    );
    assert_eq!(
        parse_wait_for_launcher_arg(&colon_args),
        Some((4321, 987654321))
    );
    assert_eq!(
        parse_wait_for_launcher_arg(&normalized),
        Some((4321, 987654321))
    );

    // 2. `wait_for_parent_exit` returns true immediately for pid 0 or an already-exited PID,
    //    and returns false on timeout for our own live PID with matching creation token.
    assert!(wait_for_parent_exit(0, 0, Duration::from_millis(50)));
    let my_pid = std::process::id();
    let my_token = ow_platform::updater::process_start_token(my_pid)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    assert!(!wait_for_parent_exit(
        my_pid,
        my_token,
        Duration::from_millis(60)
    ));
    // Mismatched creation time token indicates PID reuse -> returns true immediately.
    if my_token > 0 {
        assert!(wait_for_parent_exit(
            my_pid,
            my_token.saturating_add(999_999),
            Duration::from_millis(50)
        ));
    }

    // 3. `--update-health <token> --update-health-file <ack_path>` verifies SQLite DB readiness (`a16-health-database`).
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(&data_dir).unwrap();
    let id = AppIdentity::openwhisper();
    let db_path = data_dir.join(id.database_file);
    let db = Database::open(&db_path).unwrap();
    db.close().unwrap();

    let ack_ok = tmp.path().join("health-ack.txt");
    let token = "valid_health_token_0123456789abcdef";
    let ok_res = run_bin(
        &[
            "--update-health",
            token,
            "--update-health-file",
            &ack_ok.to_string_lossy(),
        ],
        Some(&data_dir),
    );
    assert_eq!(
        ok_res.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&ok_res.stderr)
    );
    assert_eq!(fs::read_to_string(&ack_ok).unwrap(), token);

    // Corrupt database -> `--update-health` must fail (exit 1) and NOT write ack file.
    fs::write(
        &db_path,
        b"this is definitely not a valid sqlite database file",
    )
    .unwrap();
    let ack_bad = tmp.path().join("health-ack-corrupt.txt");
    let bad_res = run_bin(
        &[
            "--update-health",
            token,
            "--update-health-file",
            &ack_bad.to_string_lossy(),
        ],
        Some(&data_dir),
    );
    assert_eq!(bad_res.status.code(), Some(1));
    assert!(
        !ack_bad.exists(),
        "corrupt DB must never write health ack file"
    );

    // 4. End-to-end `CliUpdaterHost` + `OsTransactionHooks` apply_transaction spawning `--update-health`:
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        use ow_cli::updater::CliUpdaterHost;
        use ow_platform::process::CancelToken;
        use ow_platform::updater::{
            APP_EXE_NAME, DEFAULT_APP_ID, JournalContext, TransactionState, UPDATER_EXE_NAME,
            UpdaterCliHost, pack_archive, prepare_transaction,
        };

        let e2e_tmp = TempDir::new().expect("e2e tempdir");
        let e2e_data = e2e_tmp.path().join("data");
        let e2e_install = e2e_tmp.path().join("install");
        fs::create_dir_all(&e2e_data).unwrap();
        fs::create_dir_all(&e2e_install).unwrap();

        // Create a valid SQLite DB in e2e_data so DB readiness check passes.
        let valid_db = Database::open(e2e_data.join(id.database_file)).unwrap();
        valid_db.close().unwrap();

        fs::write(e2e_install.join(APP_EXE_NAME), b"0.1.0").unwrap();

        let tx_id = "tx-e2e-health-001";
        let ctx = JournalContext {
            data_root: e2e_data.clone(),
            install_dir: e2e_install.clone(),
            app_id: DEFAULT_APP_ID.to_owned(),
        };
        let paths = ctx.paths(tx_id).unwrap();
        let release = e2e_tmp.path().join("release");
        fs::create_dir(&release).unwrap();
        fs::write(release.join(UPDATER_EXE_NAME), b"0.2.0").unwrap();

        // Candidate executable invokes `openwhisper-cli --update-health <tok> --update-health-file <ack>`.
        let script = format!(
            "#!/bin/sh\nOPENWHISPER_DATA_DIR=\"{}\" exec \"{}\" \"$@\"\n",
            e2e_data.display(),
            cli_bin()
        );
        fs::write(release.join(APP_EXE_NAME), script).unwrap();
        let archive = e2e_tmp.path().join("release.zip");
        pack_archive(&release, "0.2.0", DEFAULT_APP_ID, &archive).unwrap();
        prepare_transaction(
            &ctx,
            tx_id,
            &archive,
            "0.1.0",
            "0.2.0",
            0,
            &CancelToken::new(),
        )
        .unwrap();
        let wrapper = paths.candidate_dir.join(APP_EXE_NAME);
        let mut perms = fs::metadata(&wrapper).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&wrapper, perms).unwrap();

        let mut host = CliUpdaterHost::with_paths(e2e_data, e2e_install.clone())
            .with_app_exe_name(APP_EXE_NAME)
            .with_timeouts(Duration::from_secs(2), Duration::from_secs(10));
        let outcome = host
            .apply_transaction(tx_id)
            .expect("OsTransactionHooks apply_transaction");
        assert_eq!(outcome.final_state, TransactionState::Healthy);
        assert_eq!(
            fs::read_to_string(e2e_install.join(UPDATER_EXE_NAME)).unwrap(),
            "0.2.0"
        );
    }
}

#[test]
#[ignore = "requires OW_QT_SOURCE and OW_QT_PYTHON"]
fn diagnostics_exchange_samples_with_python() {
    use ow_platform::diagnostics::{Diagnostics, METRIC_NAMES};
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    fs::write(
        root.join(AppIdentity::openwhisper().settings_file),
        r#"{
        "selected_model":"local_whisper", "whisper_model":"private/custom",
        "whisper_device":"cpu","whisper_compute_type":"int8","local_asr_models":{}
    }"#,
    )
    .unwrap();
    let capture = Diagnostics::start(root.to_owned());
    for i in 0..110 {
        capture.record(&[("stop_to_result_s", i as f64)]);
    }
    capture.record(&[("clipboard_stage_s", 0.125), ("private", 42.)]);
    capture.failure("ow_remote::transport", Some(88));
    assert!(capture.close());

    let output = Command::new(std::env::var_os("OW_QT_PYTHON").unwrap())
        .current_dir(root)
        .env("PYTHONPATH", std::env::var_os("OW_QT_SOURCE").unwrap())
        .env("OPENWHISPER_DATA_DIR", root)
        .args([
            "-B",
            "-c",
            r#"
import json
from pathlib import Path
from services.system import diagnostics as d, gpu_info
gpu_info.nvidia_gpu = lambda: None
root = Path.cwd()
capture = d.MetricsCapture(root / d.METRICS_NAME)
capture.record({'stop_to_result_s':110, 'stop_to_paste_s':0.5})
assert capture.close(2)
report = d.collect_report(root=root)
assert report['recent_metrics']['stop_to_result_s']['count'] == 100
assert report['recent_metrics']['clipboard_stage_s']['latest'] == .125
assert report['recent_failures'][0]['component'] == 'remote_engine'
report['names'] = sorted(d.METRIC_NAMES)
(root / 'qt.json').write_text(json.dumps(report), encoding='utf8')
"#,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reference: Value =
        serde_json::from_slice(&fs::read(root.join("qt.json")).unwrap()).unwrap();
    let mut names = METRIC_NAMES.to_vec();
    names.sort_unstable();
    assert_eq!(reference["names"], serde_json::json!(names));
    let report = root.join("rust.json");
    let output = run_bin(&["--diagnostics", report.to_str().unwrap()], Some(root));
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual: Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    // JSON has only one number type. Python may write 110 where Rust
    // writes 110.0. ISO timestamps likewise permit trailing fractional zeros.
    let normalize = |mut report: Value| {
        for summary in report["recent_metrics"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            for value in summary.as_object_mut().unwrap().values_mut() {
                *value = serde_json::json!(value.as_f64().unwrap());
            }
        }
        for item in report["recent_failures"].as_array_mut().unwrap() {
            let utc = chrono::DateTime::parse_from_rfc3339(item["utc"].as_str().unwrap()).unwrap();
            item["utc"] = Value::String(utc.to_rfc3339());
        }
        report
    };
    let actual = normalize(actual);
    let reference = normalize(reference);
    for section in ["recent_metrics", "recent_failures", "engine"] {
        assert_eq!(actual[section], reference[section], "{section}");
    }
}
