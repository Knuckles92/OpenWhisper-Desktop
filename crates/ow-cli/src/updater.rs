//! `updater <args...>` delegating directly to `ow_platform::updater::run_updater_cli`,
//! plus `--update-health` DB-verified health readiness handling (`a16-health-database`).
//!
//! Preserves `docs/port/differences.md` `a16-updater-log-and-unknown-command`,
//! `a16-helper-without-transaction`, `a16-parent-exit`, and `a16-health-database`:
//! - `--help` and packaging commands (`--write-manifest`, `--pack-archive`, `--verify-archive`)
//!   never open `updater.log`.
//! - Unknown/empty arguments open `updater.log`, print usage to stderr, never show a modal box,
//!   and exit 2.
//! - Real `--apply` and `--recover` runs use [`OsTransactionHooks`] for OS parent-exit waiting,
//!   health-check subprocess spawning + acknowledgement polling, registry registration updates,
//!   and previous-version relaunch.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use ow_core::{AppInfo, AppPaths};
use ow_db::Database;
use ow_platform::error::{PlatformError, PlatformResult};
use ow_platform::updater::{
    ApplyOutcome, DEFAULT_APP_ID, HealthRequest, JournalContext, OsTransactionHooks,
    TransactionHooks, TransactionState, UpdateJournal, UpdaterCliHost, WindowsRegistryReader,
    apply_prepared, probe_install, process_identity_alive, process_start_token,
    recover_transaction, run_health_readiness_gate, run_updater_cli,
};

const UPDATE_HEALTH_USAGE: &str = "\
Usage:
  openwhisper-cli --update-health <token> --update-health-file <ack_path>
  openwhisper-cli --update-health --transaction-id <id> --health-token <token> [--delay-ms <ms>] [--version <ver>]

Verify that the OpenWhisper SQLite database opens cleanly (`a16-health-database`)
and write the update health acknowledgement token file.
";

/// Execute `openwhisper-cli updater <args...>` by delegating to [`run_updater_cli`].
pub fn run_updater_command(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("--update-health") {
        return run_update_health_command(&args[1..]);
    }
    let normalized = normalize_updater_args(args);
    let launcher = parse_wait_for_launcher_arg(&normalized);
    let mut host = CliUpdaterHost::from_env().with_launcher(launcher);
    run_updater_cli(&normalized, &mut host)
}

/// Normalize `--wait-for-launcher <pid>:<creation_time>` into
/// `--wait-for-launcher <pid> <creation_time>` so `ow_platform::updater::run_updater_cli`
/// parses both colon-delimited and space-delimited forms.
#[must_use]
pub fn normalize_updater_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len() + 1);
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--wait-for-launcher"
            && let Some(next) = args.get(i + 1)
            && let Some((pid, ctime)) = next.split_once(':')
            && !pid.is_empty()
            && !ctime.is_empty()
        {
            out.push(args[i].clone());
            out.push(pid.to_owned());
            out.push(ctime.to_owned());
            i += 2;
            continue;
        }
        out.push(args[i].clone());
        i += 1;
    }
    out
}

/// Parse `--wait-for-launcher <pid>:<creation_time>` or
/// `--wait-for-launcher <pid> <creation_time>` from `args`.
#[must_use]
pub fn parse_wait_for_launcher_arg(args: &[String]) -> Option<(u32, u64)> {
    let pos = args.iter().position(|a| a == "--wait-for-launcher")?;
    let first = args.get(pos + 1)?;
    if let Some((pid_s, ctime_s)) = first.split_once(':') {
        let pid: u32 = pid_s.parse().ok()?;
        let ctime: u64 = ctime_s.parse().ok()?;
        return Some((pid, ctime));
    }
    let pid: u32 = first.parse().ok()?;
    let ctime: u64 = args.get(pos + 2)?.parse().ok()?;
    Some((pid, ctime))
}

/// Wait up to `timeout` for process `(pid, creation_time)` to exit without ever killing it
/// (`a16-parent-exit`). Returns `true` once exited (or if `pid == 0` / PID was recycled),
/// `false` if the exact original process is still running when `timeout` elapses.
#[must_use]
pub fn wait_for_parent_exit(pid: u32, creation_time: u64, timeout: Duration) -> bool {
    if pid == 0 {
        return true;
    }
    let expected_token = if creation_time > 0 {
        Some(creation_time.to_string())
    } else {
        process_start_token(pid)
    };
    let deadline = Instant::now() + timeout;
    while process_identity_alive(pid, expected_token.as_deref()) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

/// Execute `openwhisper-cli --update-health ...` (`a16-health-database`).
///
/// Supports both:
/// - Spawned by [`OsTransactionHooks::run_health_check`]:
///   `--update-health <token> --update-health-file <ack_path>`
/// - Structured journal gate (`ow_platform::updater::HealthRequest`):
///   `--update-health --transaction-id <id> --health-token <token> [--delay-ms <ms>] [--version <ver>]`
pub fn run_update_health_command(args: &[String]) -> i32 {
    if args.len() == 1 && (args[0] == "-h" || args[0] == "--help") {
        print!("{UPDATE_HEALTH_USAGE}");
        return 0;
    }

    let paths = AppPaths::resolve_current();
    let db_path = paths.database_file();

    // Form B: `--transaction-id <id> --health-token <token>`
    if args.iter().any(|a| a == "--transaction-id") {
        let mut full = Vec::with_capacity(args.len() + 1);
        full.push("--update-health".to_owned());
        full.extend_from_slice(args);

        let request = match HealthRequest::parse(&full) {
            Ok(Some(req)) => req,
            Ok(None) => {
                eprintln!(
                    "openwhisper-cli --update-health: invalid health request.\n\n{UPDATE_HEALTH_USAGE}"
                );
                return 2;
            }
            Err(err) => {
                eprintln!("openwhisper-cli --update-health: {err}\n\n{UPDATE_HEALTH_USAGE}");
                return 2;
            }
        };

        let delay_ms = find_flag_value(args, "--delay-ms")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let version = find_flag_value(args, "--version")
            .map(str::to_owned)
            .unwrap_or_else(|| AppInfo::current().version);

        let host = CliUpdaterHost::from_env();
        let ctx = host.journal_context();
        return match run_health_readiness_gate(
            &ctx,
            &request,
            &version,
            Duration::from_millis(delay_ms),
            || verify_health_database(&db_path),
        ) {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("openwhisper-cli --update-health: {err}");
                1
            }
        };
    }

    // Form A: `<token> --update-health-file <ack_path>`
    let Some(token) = args.first().filter(|t| !t.starts_with('-')) else {
        eprintln!("openwhisper-cli --update-health: missing <token>.\n\n{UPDATE_HEALTH_USAGE}");
        return 2;
    };
    let Some(ack_file) = find_flag_value(args, "--update-health-file") else {
        eprintln!(
            "openwhisper-cli --update-health: missing --update-health-file <ack_path>.\n\n{UPDATE_HEALTH_USAGE}"
        );
        return 2;
    };

    match execute_update_health_ack(token, Path::new(ack_file), &db_path) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("openwhisper-cli --update-health: {err}");
            1
        }
    }
}

/// Verify the OpenWhisper SQLite database opens cleanly (`a16-health-database`) and atomically
/// write `token` to `ack_file`.
pub fn execute_update_health_ack(
    token: &str,
    ack_file: &Path,
    db_path: &Path,
) -> Result<(), String> {
    if token.len() < 16 || token.chars().any(|c| c.is_whitespace() || c == '\0') {
        return Err("invalid update health token".to_owned());
    }

    verify_health_database(db_path)?;

    if let Some(parent) = ack_file.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create health ack directory: {e}"))?;
    }

    let tmp_path = ack_file.with_extension("txt.tmp");
    {
        let mut f = File::create(&tmp_path)
            .map_err(|e| format!("failed to create temporary health ack file: {e}"))?;
        f.write_all(token.as_bytes())
            .map_err(|e| format!("failed to write health ack token: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("failed to sync health ack file: {e}"))?;
    }
    if fs::rename(&tmp_path, ack_file).is_err() {
        if ack_file.exists() {
            let _ = fs::remove_file(ack_file);
        }
        fs::rename(&tmp_path, ack_file)
            .map_err(|e| format!("failed to commit health ack file: {e}"))?;
    }
    Ok(())
}

/// Open and cleanly close the OpenWhisper SQLite database to verify schema/integrity readiness
/// (`a16-health-database`).
pub fn verify_health_database(db_path: &Path) -> Result<(), String> {
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Update readiness failed: could not prepare database dir: {e}"))?;
    }
    match Database::open(db_path) {
        Ok(db) => db
            .close()
            .map_err(|e| format!("Update readiness failed: database close error: {e}")),
        Err(err) => Err(format!("Update readiness failed: {err}")),
    }
}

fn find_flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

/// Headless CLI implementation of [`UpdaterCliHost`] wired to production [`OsTransactionHooks`].
pub struct CliUpdaterHost {
    data_root: PathBuf,
    install_dir: PathBuf,
    app_id: String,
    app_exe_name: Option<String>,
    parent_wait_timeout: Duration,
    health_timeout: Duration,
    launcher: Option<(u32, u64)>,
    log_opened: bool,
}

impl CliUpdaterHost {
    /// Construct a host from `AppPaths::resolve_current()` and `OPENWHISPER_INSTALL_DIR`
    /// (falling back to registered install folder or current executable directory).
    #[must_use]
    pub fn from_env() -> Self {
        let paths = AppPaths::resolve_current();
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        let install_dir = std::env::var("OPENWHISPER_INSTALL_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let probe = probe_install(&WindowsRegistryReader, DEFAULT_APP_ID, exe_dir.clone());
                probe
                    .registration
                    .map_or(exe_dir, |reg| reg.install_location)
            });
        let app_exe_name = std::env::var("OPENWHISPER_APP_EXE_NAME")
            .ok()
            .filter(|v| !v.trim().is_empty());
        Self {
            data_root: paths.data_dir,
            install_dir,
            app_id: DEFAULT_APP_ID.to_owned(),
            app_exe_name,
            parent_wait_timeout: Duration::from_secs(30),
            health_timeout: Duration::from_secs(20),
            launcher: None,
            log_opened: false,
        }
    }

    /// Construct a host with explicit `data_root` and `install_dir` paths.
    #[must_use]
    pub fn with_paths(data_root: PathBuf, install_dir: PathBuf) -> Self {
        Self {
            data_root,
            install_dir,
            app_id: DEFAULT_APP_ID.to_owned(),
            app_exe_name: None,
            parent_wait_timeout: Duration::from_secs(30),
            health_timeout: Duration::from_secs(20),
            launcher: None,
            log_opened: false,
        }
    }

    /// Attach an optional `--wait-for-launcher` `(pid, creation_time)` pair.
    #[must_use]
    pub fn with_launcher(mut self, launcher: Option<(u32, u64)>) -> Self {
        self.launcher = launcher;
        self
    }

    /// Override the application executable filename spawned for `--update-health`.
    #[must_use]
    pub fn with_app_exe_name(mut self, exe_name: impl Into<String>) -> Self {
        self.app_exe_name = Some(exe_name.into());
        self
    }

    /// Override parent-exit and health-check timeouts.
    #[must_use]
    pub fn with_timeouts(mut self, parent_wait: Duration, health: Duration) -> Self {
        self.parent_wait_timeout = parent_wait;
        self.health_timeout = health;
        self
    }

    fn journal_context(&self) -> JournalContext {
        JournalContext {
            data_root: self.data_root.clone(),
            install_dir: self.install_dir.clone(),
            app_id: self.app_id.clone(),
        }
    }

    fn build_os_hooks(&self, launcher: Option<(u32, u64)>) -> OsTransactionHooks {
        let mut hooks = OsTransactionHooks::new(&self.app_id)
            .with_timeouts(self.parent_wait_timeout, self.health_timeout);
        if let Some((_, ctime)) = launcher
            && ctime > 0
        {
            hooks = hooks.with_parent_start_token(Some(ctime.to_string()));
        }
        if let Some(ref exe_name) = self.app_exe_name {
            hooks = hooks.with_app_exe_name(exe_name.clone());
        }
        hooks
    }
}

impl UpdaterCliHost for CliUpdaterHost {
    fn open_log(&mut self) {
        if self.log_opened {
            return;
        }
        self.log_opened = true;
        let log_dir = self.data_root.join("logs");
        if fs::create_dir_all(&log_dir).is_ok() {
            let log_path = log_dir.join("updater.log");
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
                let _ = writeln!(
                    file,
                    "[{}] openwhisper-cli updater session started",
                    Utc::now().to_rfc3339()
                );
            }
        }
    }

    fn write_stdout(&mut self, text: &str) {
        println!("{text}");
    }

    fn write_stderr(&mut self, text: &str) {
        eprintln!("{text}");
    }

    fn show_message_box(&mut self, message: &str) {
        // Headless CLI never blocks on a GUI dialog; report once on stderr.
        eprintln!("openwhisper-updater: {message}");
    }

    fn apply_transaction(&mut self, transaction_id: &str) -> PlatformResult<ApplyOutcome> {
        if let Some((pid, ctime)) = self.launcher
            && !wait_for_parent_exit(pid, ctime, self.parent_wait_timeout)
        {
            return Err(PlatformError::Updater(
                "OpenWhisper did not close before applying the update.".to_owned(),
            ));
        }
        let ctx = self.journal_context();
        let mut hooks = self.build_os_hooks(self.launcher);
        apply_prepared(&ctx, transaction_id, &mut hooks)
    }

    fn recover_transaction(
        &mut self,
        transaction_id: &str,
        launcher: Option<(u32, u64)>,
    ) -> PlatformResult<TransactionState> {
        let effective_launcher = launcher.or(self.launcher);
        if let Some((pid, ctime)) = effective_launcher
            && !wait_for_parent_exit(pid, ctime, self.parent_wait_timeout)
        {
            return Err(PlatformError::Updater(
                "Launcher process did not exit before update recovery.".to_owned(),
            ));
        }
        let ctx = self.journal_context();
        let mut hooks = self.build_os_hooks(effective_launcher);
        // Ensure OsTransactionHooks trait usage is exercised if the launcher pid was given.
        if let Some((pid, _)) = effective_launcher {
            let synthetic = UpdateJournal {
                transaction_id: transaction_id.to_owned(),
                state: TransactionState::Prepared,
                app_id: self.app_id.clone(),
                old_version: String::new(),
                new_version: String::new(),
                install_dir: self.install_dir.clone(),
                data_root: self.data_root.clone(),
                archive_path: None,
                health_token: String::new(),
                parent_pid: pid,
                preserved_uninstallers: Vec::new(),
                cleanup_rollback: false,
            };
            if !hooks.wait_for_parent_exit(&synthetic) {
                return Err(PlatformError::Updater(
                    "Launcher process did not exit before update recovery.".to_owned(),
                ));
            }
        }
        recover_transaction(&ctx, transaction_id, &mut hooks)
    }

    fn app_id(&self) -> &str {
        &self.app_id
    }
}
