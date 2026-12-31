//! Desktop startup bootstrap sequence for OpenWhisper (`src-tauri`).
//!
//! Coordinates the ordered pre-window initialization steps using workspace crates:
//! 1. Data-root resolution (`ow_core::AppPaths`, honoring `OPENWHISPER_DATA_DIR`, never CWD).
//! 2. Cross-platform account-scoped single-instance guard (`ow_platform::single_instance`,
//!    `a01-single-instance-every-platform`).
//! 3. Pending staged backup restore application (`ow_db::backup::apply_staged_restore`).
//! 4. Updater crash recovery & `apply_error.txt` pickup (`ow_platform::updater`).
//! 5. Staged component settlement & orphan cleanup (`ow_platform::components`).
//! 6. Atomic settings load/save (`openwhisper_settings.json`).
//! 7. SQLite WAL + FTS5 database open (`openwhisper.db`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ow_core::{AppInfo, AppPaths, AppSettings};
use ow_db::backup::{AppliedRestore, apply_staged_restore};
use ow_db::{Database, DbError};
use ow_platform::PlatformError;
use ow_platform::components::{ComponentLeases, ComponentStore};
use ow_platform::single_instance::{
    SingleInstanceGuard, SingleInstanceOptions, WAKE_COMMAND, notify_existing_instance,
};
use ow_platform::updater::{
    DEFAULT_APP_ID, HealthRequest, InstallChannel, JournalContext, TransactionState,
    run_health_readiness_gate, take_apply_error,
};
#[cfg(not(windows))]
use ow_platform::updater::{OsTransactionHooks, probe_unix_install, recover_before_start};
#[cfg(windows)]
use ow_platform::updater::{WindowsRegistryReader, probe_install, windows_recovery};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tracing::{info, warn};

/// Errors raised during desktop startup bootstrap.
#[derive(Debug, Error)]
pub enum BootstrapError {
    #[error("Another RustyWhisper instance is already running ({0}).")]
    AlreadyRunning(String),

    #[error("The other RustyWhisper window is still starting. Open the invite again.")]
    InviteDeliveryTimeout,

    #[error("Platform initialization failed: {0}")]
    Platform(#[from] PlatformError),

    #[error("Database initialization failed: {0}")]
    Database(#[from] DbError),

    #[error("I/O error during bootstrap: {0}")]
    Io(#[from] std::io::Error),
}

/// Configuration knobs for [`run_bootstrap`].
#[derive(Debug, Clone)]
pub struct BootstrapOptions {
    /// Override resolved paths (primarily for isolated tests).
    pub paths_override: Option<AppPaths>,
    /// Whether to acquire the cross-platform single-instance lock.
    pub acquire_single_instance: bool,
    /// Options forwarded to [`SingleInstanceGuard::acquire`].
    pub single_instance_options: SingleInstanceOptions,
    /// Optional explicit install directory for updater crash recovery.
    pub install_dir: Option<PathBuf>,
    /// Open an in-memory SQLite database instead of `<data_dir>/openwhisper.db`.
    pub in_memory_db: bool,
}

impl Default for BootstrapOptions {
    fn default() -> Self {
        Self {
            paths_override: None,
            acquire_single_instance: true,
            single_instance_options: SingleInstanceOptions::default(),
            install_dir: None,
            in_memory_db: false,
        }
    }
}

/// Structured summary of actions taken during startup bootstrap.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootstrapReport {
    #[serde(default)]
    pub client_only: bool,
    pub data_dir: String,
    pub settings_path: String,
    pub database_path: String,
    pub applied_restore_stage: Option<String>,
    pub recovered_update_transactions: Vec<(String, String)>,
    pub pending_update_error: Option<String>,
    pub settled_components: Vec<String>,
    pub warnings: Vec<String>,
}

/// Live handles and loaded state produced by [`run_bootstrap`].
pub struct BootstrapContext {
    pub paths: AppPaths,
    pub settings: AppSettings,
    pub database: Database,
    pub component_leases: ComponentLeases,
    pub component_store: ComponentStore,
    pub single_instance_guard: Option<SingleInstanceGuard>,
    pub report: BootstrapReport,
}

/// The updater must wait for this process to exit before swapping the
/// installation. Forward only a validated invitation across the relaunch.
#[cfg(windows)]
pub fn dispatch_windows_recovery(
    invite: Option<&ow_remote::invite::InviteLink>,
) -> Result<bool, PlatformError> {
    let mut install_dir = std::env::current_exe()?;
    install_dir.pop();
    let probe = probe_install(&WindowsRegistryReader, DEFAULT_APP_ID, install_dir.clone());
    let ctx = JournalContext {
        data_root: AppPaths::resolve_current().data_dir,
        install_dir,
        app_id: DEFAULT_APP_ID.to_owned(),
    };
    let link = invite.map(ow_remote::invite::InviteLink::link);
    windows_recovery::dispatch(&ctx, &probe, link.as_deref())
}

/// Detect whether the running executable is a packaged installer build via
/// `ow_platform::updater::probe_install` (Windows) or `probe_unix_install` (Unix).
#[must_use]
pub fn is_packaged_install(install_dir: Option<PathBuf>) -> bool {
    let dir = install_dir.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_default()
    });
    if dir.as_os_str().is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        let reader = WindowsRegistryReader;
        probe_install(&reader, DEFAULT_APP_ID, dir).channel == InstallChannel::Installer
    }
    #[cfg(not(windows))]
    {
        probe_unix_install(dir).channel == InstallChannel::Installer
    }
}

/// Handle `--update-health` launches before normal desktop bootstrap (`a16-health-database`).
///
/// Supports both:
/// - `OsTransactionHooks::run_health_check`: `--update-health <token> --update-health-file <ack_path>`
/// - `HealthRequest::parse`: `--update-health --transaction-id <id> --health-token <token>`
///
/// Returns `None` if `--update-health` was not passed, or `Some(exit_code)` (`0` on verified DB +
/// health acknowledgement, `1` on failure).
#[must_use]
pub fn maybe_run_update_health(
    args: &[String],
    paths_override: Option<AppPaths>,
    install_dir: Option<PathBuf>,
    version_override: Option<&str>,
) -> Option<i32> {
    let health_idx = args.iter().position(|a| a == "--update-health")?;
    let paths = paths_override.unwrap_or_else(AppPaths::resolve_current);
    let db_path = paths.database_file();

    // Form 1: `--update-health <token> --update-health-file <ack_path>` (OsTransactionHooks)
    if let Some(file_idx) = args.iter().position(|a| a == "--update-health-file") {
        let Some(token) = args
            .get(health_idx + 1)
            .filter(|s| !s.starts_with("--") && !s.trim().is_empty())
        else {
            warn!("--update-health --update-health-file missing health token");
            return Some(1);
        };
        let Some(ack_path) = args
            .get(file_idx + 1)
            .filter(|s| !s.starts_with("--") && !s.trim().is_empty())
        else {
            warn!("--update-health-file missing path argument");
            return Some(1);
        };
        // Verify SQLite DB opens and closes cleanly before writing ack (`a16-health-database`).
        if let Some(parent) = db_path.parent()
            && let Err(err) = fs::create_dir_all(parent)
        {
            warn!("Update health DB dir creation failed: {err}");
            return Some(1);
        }
        let db = match Database::open(&db_path) {
            Ok(d) => d,
            Err(err) => {
                warn!("Update health DB open failed: {err}");
                return Some(1);
            }
        };
        if let Err(err) = db.schema_version() {
            warn!("Update health DB schema check failed: {err}");
            return Some(1);
        }
        if let Err(err) = db.close() {
            warn!("Update health DB close failed: {err}");
            return Some(1);
        }

        let ack = PathBuf::from(ack_path);
        if let Some(parent) = ack.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp = ack.with_extension("tmp");
        if let Err(err) = fs::write(&tmp, token.as_bytes()).and_then(|()| fs::rename(&tmp, &ack)) {
            warn!("Failed to write update health ack file: {err}");
            return Some(1);
        }
        info!(path = %ack.display(), "Update health ack written after DB verification");
        return Some(0);
    }

    // Form 2: `--update-health --transaction-id <id> --health-token <token>`
    let req = match HealthRequest::parse(args) {
        Ok(Some(req)) => req,
        Ok(None) => return None,
        Err(err) => {
            warn!("Invalid --update-health invocation: {err}");
            return Some(1);
        }
    };

    let resolved_install = install_dir.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| paths.local_app_dir.clone())
    });
    let ctx = JournalContext {
        data_root: paths.data_dir.clone(),
        install_dir: resolved_install,
        app_id: DEFAULT_APP_ID.to_owned(),
    };
    let running_version = version_override
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| AppInfo::current().version);

    match run_health_readiness_gate(&ctx, &req, &running_version, Duration::ZERO, || {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let db = Database::open(&db_path).map_err(|e| e.to_string())?;
        db.schema_version().map_err(|e| e.to_string())?;
        db.close().map_err(|e| e.to_string())
    }) {
        Ok(()) => {
            info!(
                transaction_id = %req.transaction_id,
                version = %running_version,
                "Update health readiness gate acknowledged"
            );
            Some(0)
        }
        Err(err) => {
            warn!(
                transaction_id = %req.transaction_id,
                "Update health readiness gate failed: {err}"
            );
            Some(1)
        }
    }
}

/// Execute the full OpenWhisper desktop startup sequence.
pub fn run_bootstrap(options: BootstrapOptions) -> Result<BootstrapContext, BootstrapError> {
    run_bootstrap_with_invite(options, None)
}

/// Pass only a validated invitation to another process, never its input path.
pub fn run_bootstrap_with_invite(
    options: BootstrapOptions,
    invite: Option<&ow_remote::invite::InviteLink>,
) -> Result<BootstrapContext, BootstrapError> {
    let mut paths = ow_db::storage::with_existing_captures(
        options
            .paths_override
            .unwrap_or_else(AppPaths::resolve_current),
    );

    let mut report = BootstrapReport {
        data_dir: paths.data_dir.display().to_string(),
        settings_path: paths.settings_file().display().to_string(),
        database_path: if options.in_memory_db {
            ":memory:".to_owned()
        } else {
            paths.database_file().display().to_string()
        },
        ..BootstrapReport::default()
    };

    if !options.in_memory_db {
        Database::check_profile(&paths.database_file())?;
    }
    ensure_data_directories(&paths)?;

    // 1. Cross-platform account-scoped single-instance guard.
    let single_instance_guard = if options.acquire_single_instance {
        let lock_dir = options
            .single_instance_options
            .lock_dir
            .clone()
            .unwrap_or_else(std::env::temp_dir);
        match SingleInstanceGuard::acquire(&paths.data_dir, options.single_instance_options) {
            Ok(guard) => {
                info!(name = %guard.instance_name(), "Acquired single-instance guard");
                Some(guard)
            }
            Err(PlatformError::AlreadyRunning(name)) => {
                let lock_path = lock_dir.join(format!("{name}.lock"));
                let woke = if let Some(invite) = invite {
                    ow_platform::single_instance::notify_when_ready(
                        &lock_path,
                        &invite.link(),
                        Duration::from_secs(5),
                    )?
                } else {
                    notify_existing_instance(&lock_path, WAKE_COMMAND, Duration::from_millis(500))
                        .unwrap_or(false)
                };
                if invite.is_some() && !woke {
                    return Err(BootstrapError::InviteDeliveryTimeout);
                }
                info!(
                    instance = %name,
                    woke,
                    "Notified existing RustyWhisper instance from secondary launch"
                );
                return Err(BootstrapError::AlreadyRunning(name));
            }
            Err(err) => return Err(BootstrapError::Platform(err)),
        }
    } else {
        None
    };

    // 2. Apply any staged backup restore before opening settings or SQLite.
    match apply_staged_restore(&paths.data_dir) {
        Ok(Some(AppliedRestore {
            stage_name,
            previous_dir,
        })) => {
            info!(
                stage = %stage_name,
                previous = %previous_dir.display(),
                "Applied staged backup restore"
            );
            // Restored Walkthroughs always use the archive's captures directory.
            paths.walkthroughs_dir = paths.data_dir.join("captures");
            std::fs::create_dir_all(&paths.walkthroughs_dir)?;
            report.applied_restore_stage = Some(stage_name);
        }
        Ok(None) => {}
        Err(err) => {
            let msg = format!("Failed to apply staged restore: {err}");
            warn!("{msg}");
            report.warnings.push(msg);
        }
    }

    // 3. Recover any interrupted updater transaction & consume apply_error.txt.
    let install_dir = options.install_dir.unwrap_or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| paths.local_app_dir.clone())
    });
    let journal_ctx = JournalContext {
        data_root: paths.data_dir.clone(),
        install_dir,
        app_id: DEFAULT_APP_ID.to_owned(),
    };
    #[cfg(windows)]
    let recovery = windows_recovery::retire_inactive(
        &journal_ctx,
        &probe_install(
            &WindowsRegistryReader,
            DEFAULT_APP_ID,
            journal_ctx.install_dir.clone(),
        ),
    );
    #[cfg(not(windows))]
    let recovery = recover_before_start(&journal_ctx, &mut OsTransactionHooks::new(DEFAULT_APP_ID));
    match recovery {
        Ok(recovered) => {
            for (tx_id, state) in recovered {
                let state_str = format_tx_state(state);
                info!(transaction_id = %tx_id, state = %state_str, "Recovered updater transaction");
                report
                    .recovered_update_transactions
                    .push((tx_id, state_str));
            }
        }
        Err(err) => {
            let msg = format!("Updater startup recovery reported an error: {err}");
            warn!("{msg}");
            report.warnings.push(msg);
        }
    }
    report.pending_update_error = take_apply_error(&paths.data_dir);
    report.client_only = ow_platform::edition::Edition::installed(&journal_ctx.install_dir)
        == ow_platform::edition::Edition::Client;

    // 4. Settle any staged runtime/component updates or removals before loading native DLLs.
    let component_leases = ComponentLeases::new();
    let component_store = ComponentStore::new(&paths.runtimes_dir, component_leases.clone());
    match component_store.settle_staged_changes() {
        Ok(settled) => {
            if !settled.is_empty() {
                info!(components = ?settled, "Settled staged component changes");
            }
            report.settled_components = settled;
        }
        Err(err) => {
            let msg = format!("Failed to settle staged component changes: {err}");
            warn!("{msg}");
            report.warnings.push(msg);
        }
    }
    if let Err(err) = component_store.prune_orphans() {
        let msg = format!("Failed to prune orphaned component staging directories: {err}");
        warn!("{msg}");
        report.warnings.push(msg);
    }

    // 5. Load settings atomically (falling back to defaults if missing or unreadable).
    let mut settings = load_settings_resilient(&paths.settings_file(), &mut report.warnings);
    if report.client_only {
        settings.use_client_edition();
    }
    if settings.general.guided_setup_state.is_empty() {
        settings.general.guided_setup_state = "existing".into();
        if !options.in_memory_db && ow_db::first_run::empty_profile(&paths).unwrap_or(false) {
            // Persist before opening the database so a crash before first paint
            // won't turn an unanswered invitation into an existing profile.
            settings.general.guided_setup_state = "pending".into();
            if let Err(err) = save_settings_atomic(&paths.settings_file(), &settings) {
                settings.general.guided_setup_state = "existing".into();
                report
                    .warnings
                    .push(format!("Could not initialize guided setup: {err}"));
            }
        }
    }

    // 6. Open SQLite database (WAL + FTS5 + migrations).
    let database = if options.in_memory_db {
        Database::in_memory()?
    } else {
        Database::open(paths.database_file())?
    };

    Ok(BootstrapContext {
        paths,
        settings,
        database,
        component_leases,
        component_store,
        single_instance_guard,
        report,
    })
}

fn ensure_data_directories(paths: &AppPaths) -> std::io::Result<()> {
    for dir in [
        &paths.data_dir,
        &paths.log_dir,
        &paths.backups_dir,
        &paths.recordings_dir,
        &paths.meetings_dir,
        &paths.walkthroughs_dir,
        &paths.runtimes_dir,
        &paths.models_dir,
    ] {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

pub(crate) fn desktop_defaults() -> AppSettings {
    let mut fresh = AppSettings::default();
    // Only new installations start with conversational messages. Missing keys
    // in existing settings preserve the previous all-formal writing style.
    fresh.personalize.app_style_tones = Some(
        [
            ("email", "formal"),
            ("work", "casual"),
            ("personal", "casual"),
            ("other", "formal"),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect(),
    );
    if ow_core::catalog::PlatformTag::current().is_some_and(|platform| {
        ow_core::catalog::component_is_published(
            ow_core::catalog::component_id::ASR_TRANSCRIBE,
            platform,
        )
    }) {
        fresh.speech.selected_model = "parakeet_unified".into();
    }
    fresh
}

/// Load `openwhisper_settings.json` with graceful fallback to defaults when missing or corrupt.
pub fn load_settings_resilient(path: &Path, warnings: &mut Vec<String>) -> AppSettings {
    if !path.exists() {
        return desktop_defaults();
    }
    match fs::read_to_string(path) {
        Ok(raw) => match AppSettings::from_json_str(&raw) {
            Ok(settings) => settings,
            Err(err) => {
                let msg = format!(
                    "Settings file {} could not be parsed ({err}); using defaults.",
                    path.display()
                );
                warn!("{msg}");
                warnings.push(msg);
                desktop_defaults()
            }
        },
        Err(err) => {
            let msg = format!(
                "Settings file {} could not be read ({err}); using defaults.",
                path.display()
            );
            warn!("{msg}");
            warnings.push(msg);
            desktop_defaults()
        }
    }
}

/// Atomically persist `settings` to `path` via temp file + sync + rename.
pub fn save_settings_atomic(path: &Path, settings: &AppSettings) -> std::io::Result<()> {
    // The Windows replacement fallback must never move a directory out of the way.
    if path.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::IsADirectory,
            "The settings path is a directory",
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = settings
        .to_json_string_pretty()
        .map_err(|err| std::io::Error::other(format!("serialize settings failed: {err}")))?;

    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("openwhisper_settings.json"),
        uuid::Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);

    {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(json.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
    }

    #[cfg(windows)]
    {
        if path.is_file() {
            // `fs::rename` on Windows may fail if destination exists; replace cleanly.
            if let Err(rename_err) = fs::rename(&tmp_path, path) {
                let backup_path = path.with_extension("json.bak.tmp");
                let _ = fs::remove_file(&backup_path);
                fs::rename(path, &backup_path).map_err(|_| rename_err)?;
                match fs::rename(&tmp_path, path) {
                    Ok(()) => {
                        let _ = fs::remove_file(&backup_path);
                    }
                    Err(err) => {
                        let _ = fs::rename(&backup_path, path);
                        let _ = fs::remove_file(&tmp_path);
                        return Err(err);
                    }
                }
            }
            return Ok(());
        }
    }

    fs::rename(&tmp_path, path)
}

fn format_tx_state(state: TransactionState) -> String {
    serde_json::to_string(&state)
        .unwrap_or_else(|_| format!("{state:?}"))
        .trim_matches('"')
        .to_owned()
}
