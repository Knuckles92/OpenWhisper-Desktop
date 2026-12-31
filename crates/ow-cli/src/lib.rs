//! Headless CLI library and command dispatcher for `openwhisper-cli`.
//!
//! Strictly zero `unsafe` code and zero Tauri/UI dependencies.

#![forbid(unsafe_code)]

pub mod api_mcp_channel;
pub mod backup_import;
pub mod diagnostics;
mod log_export;
pub mod perf_bench;
pub mod self_test;
pub mod transcribe;
pub mod updater;
pub mod workflow_smoke;

use ow_core::AppInfo;

/// Top-level CLI help and usage summary.
pub const USAGE: &str = "\
Usage: openwhisper-cli <command> [options]

Commands & flags:
  -h, --help
      Show this help message and exit.
  --version
      Print RustyWhisper version and platform and exit.
  --export-log <YYYY-MM-DD|yesterday> <output.txt>
      Copy a local day's unredacted retained log entries to a new file.
  --diagnostics <out.json> [--force]
      Write a privacy-safe diagnostics JSON report (refuses overwrite unless --force).
  --self-test [--installed] [--install-dir <dir>]
      Verify settings, SQLite/FTS5, audio resampling/WAV, speech scheduler, backups,
      TLS/CA roots, and bundled assets. With --installed, also validate staged install manifest.
  --workflow-smoke [N] [--out <report.json>]
  --workflow-smoke <report.json>
      Run N synthetic end-to-end dictation cycles (default: 5) and emit JSON metrics.
  perf-bench [--out-dir <dir>] [--iterations <N>]
      Run deterministic non-GUI performance benchmarks and emit schema-1 JSON files
      compatible with tools/perf/check_budgets.py.
  --api [--host 127.0.0.1] [--port 8766] [--database <path>]
      Serve the standalone loopback History REST API using OPENWHISPER_API_TOKEN.
  --mcp [--database <path>] [--read-only]
      Run the stdio JSON-RPC 2.0 MCP server backed by RustyWhisper's SQLite database.
  --channel
      Run the stdio Claude Code channel bridge with live SSE forwarding.
  --update-health <token> --update-health-file <ack_path>
      Verify database readiness and write the update health acknowledgement file.
  transcribe <audio_path> [--format txt|json|srt|vtt] [--runtime-dir <dir>]
             [--model <path|name>] [--language <lang>] [--device auto|cpu|cuda|vulkan|metal]
             [--gpu <index>] [--cloud] [--cloud-endpoint <url>] [--api-key <key>]
      Transcribe an audio file locally or via a cloud OpenAI-compatible speech endpoint.
  backup create <dest.owbackup> [--data-dir <dir>] [--no-recordings]
  backup inspect <file>
  backup validate <file>
  backup stage <file> [--data-dir <dir>]
  backup apply [--data-dir <dir>]
      Create, inspect, validate, stage, or apply portable .owbackup/.fvbackup archives.
  import <source_dir> [--data-dir <dir>] [--apply] [--legacy-fiorivoce]
         [--recordings-dir <dir>] [--meetings-dir <dir>] [--captures-dir <dir>]
      Stage or apply a one-way data import from an OpenWhisper/FioriVoce data directory.
  updater <args...>
      Run native updater helper commands (--write-manifest, --pack-archive,
      --verify-archive, --apply, --recover, --help).
";

/// Format the `--version` output line (`OpenWhisper <version> (<platform>)`).
#[must_use]
pub fn format_version_line() -> String {
    let info = AppInfo::current();
    format!("{} {} ({})", info.name, info.version, info.platform)
}

/// Dispatch CLI arguments (excluding `argv[0]`) and return a process exit code (`0`, `1`, or `2`).
pub fn run_cli(args: &[String]) -> i32 {
    let Some(first) = args.first().map(String::as_str) else {
        eprintln!("openwhisper-cli: no command given.\n\n{USAGE}");
        return 2;
    };

    let rest = &args[1..];

    match first {
        "-h" | "--help" => {
            print!("{USAGE}");
            0
        }
        "--version" => {
            if !rest.is_empty() {
                eprintln!(
                    "openwhisper-cli: unexpected arguments for --version: {}\n\n{USAGE}",
                    rest.join(" ")
                );
                return 2;
            }
            println!("{}", format_version_line());
            0
        }
        "--diagnostics" => diagnostics::run_diagnostics_command(rest),
        "--export-log" => log_export::run(rest),
        "--self-test" => self_test::run_self_test_command(rest),
        "--workflow-smoke" => workflow_smoke::run_workflow_smoke_command(rest),
        "perf-bench" | "--perf-bench" => perf_bench::run_perf_bench_command(rest),
        "--api" => api_mcp_channel::run_api_command(rest),
        "--mcp" => api_mcp_channel::run_mcp_command(rest),
        "--channel" => api_mcp_channel::run_channel_command(rest),
        "--update-health" => updater::run_update_health_command(rest),
        "transcribe" => transcribe::run_transcribe_command(rest),
        "backup" => backup_import::run_backup_command(rest),
        "import" => backup_import::run_import_command(rest),
        "updater" => updater::run_updater_command(rest),
        other => {
            eprintln!("openwhisper-cli: unknown command '{other}'.\n\n{USAGE}");
            2
        }
    }
}
