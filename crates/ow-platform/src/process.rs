//! Child process environment sanitization and process-tree launching with Windows Job Objects.
//!
//! Mirrors `D:\coding\fiorivoce_cpp\src\process\` and `docs/port/differences.md`
//! (`a03-quit-aborts-http`):
//! - [`ProcessEnv`] builds clean child environments, safely forwarding non-secret
//!   `OPENWHISPER_*` variables while stripping internal tokens, `.env` secrets, and
//!   Python/virtualenv leaks.
//! - [`ProcessLauncher`] (`spawn_capture`, `run_once`) supports bounded timeouts,
//!   cooperative cancellation via [`CancelToken`], and reliable process-tree termination
//!   backed by Windows Job Objects (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::{PlatformError, PlatformResult};

/// Best-effort local PID check for a recent meeting heartbeat. A protected
/// process is live. An inconclusive query must not authorize recovery.
#[must_use]
#[allow(unsafe_code)]
pub fn pid_is_alive(pid: u32) -> Option<bool> {
    if pid == 0 {
        return Some(false);
    }
    #[cfg(unix)]
    {
        let pid = libc::pid_t::try_from(pid).ok()?;
        // SAFETY: A positive PID and signal zero check existence and permission
        // without sending a signal or targeting a process group.
        if unsafe { libc::kill(pid, 0) } == 0 {
            return Some(true);
        }
        match std::io::Error::last_os_error().raw_os_error()? {
            libc::ESRCH => Some(false),
            libc::EPERM => Some(true),
            _ => None,
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{
                CloseHandle, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, GetLastError,
                STILL_ACTIVE,
            },
            System::Threading::{
                GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        };
        // SAFETY: The handle permits read-only queries and is not inherited.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            // SAFETY: This is the calling thread's last Windows API error.
            return match unsafe { GetLastError() } {
                ERROR_INVALID_PARAMETER => Some(false),
                ERROR_ACCESS_DENIED => Some(true),
                _ => None,
            };
        }
        let mut code = 0;
        // SAFETY: The output is valid and we close exactly the handle opened above.
        let ok = unsafe { GetExitCodeProcess(handle, &raw mut code) };
        // SAFETY: We own this non-null handle and will not use it again.
        unsafe { CloseHandle(handle) };
        (ok != 0).then_some(code == STILL_ACTIVE as u32)
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// Cooperative cancellation token shared across process, download, adoption, and updater tasks.
#[derive(Debug, Clone, Default)]
pub struct CancelToken {
    canceled: Arc<AtomicBool>,
    parent: Option<Arc<Self>>,
}

impl CancelToken {
    /// Create a fresh, un-canceled token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Independently cancel one operation while still observing app shutdown.
    #[must_use]
    pub fn child(&self) -> Self {
        Self {
            parent: Some(Arc::new(self.clone())),
            ..Self::default()
        }
    }

    /// Signal cancellation to every holder of this token.
    pub fn cancel(&self) {
        self.canceled.store(true, Ordering::SeqCst);
    }

    /// Returns `true` if [`CancelToken::cancel`] has been called.
    #[must_use]
    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst)
            || self
                .parent
                .as_ref()
                .is_some_and(|parent| parent.is_canceled())
    }

    /// Reset the flag (useful in test harnesses).
    pub fn reset(&self) {
        self.canceled.store(false, Ordering::SeqCst);
    }
}

/// Internal OpenWhisper / legacy FioriVoce secret variables never leaked to child processes.
const INTERNAL_SECRET_VARS: &[&str] = &[
    "OPENWHISPER_SIDECAR_TOKEN",
    "OPENWHISPER_LLM_API_KEY",
    "OPENWHISPER_LLM_BASE_URL",
    "OPENWHISPER_API_TOKEN",
    "OPENWHISPER_TOKEN",
    "OPENWHISPER_CHANNEL_TOKEN",
    "OPENWHISPER_RUST_MCP_TOKEN",
    "OPENWHISPER_MCP_TOKEN",
    "FIORIVOCE_SIDECAR_TOKEN",
    "FIORIVOCE_LLM_API_KEY",
    "FIORIVOCE_LLM_BASE_URL",
    "FIORIVOCE_API_TOKEN",
    "FIORIVOCE_MCP_TOKEN",
];

/// Provider credentials stripped from sanitized child environments unless explicitly passed in `extra`.
const PROVIDER_SECRET_VARS: &[&str] = &[
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "OPENROUTER_API_KEY",
    "GROQ_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "COHERE_API_KEY",
    "ASSEMBLYAI_API_KEY",
    "HF_TOKEN",
    "HUGGING_FACE_HUB_TOKEN",
];

/// Python / virtualenv / frozen-bundle variables that leak into child probes or hooks.
const PYTHON_AND_VENV_LEAK_VARS: &[&str] = &[
    "VIRTUAL_ENV",
    "VIRTUAL_ENV_PROMPT",
    "PYTHONHOME",
    "PYTHONPATH",
    "PYTHONSTARTUP",
    "PYTHONNOUSERSITE",
    "PYTHONEXECUTABLE",
    "PYTHONUTF8",
    "PYTHONDONTWRITEBYTECODE",
    "CONDA_PREFIX",
    "CONDA_DEFAULT_ENV",
    "CONDA_SHLVL",
    "CONDA_PYTHON_EXE",
    "UV_PROJECT_ENVIRONMENT",
    "_MEIPASS",
    "_MEIPASS2",
    "QT_PLUGIN_PATH",
    "QML2_IMPORT_PATH",
];

/// Validate a single environment variable assignment before passing it to an OS process.
pub fn validate_env_assignment(name: &str, value: &str, is_windows: bool) -> PlatformResult<()> {
    let invalid_eq = if is_windows {
        name.get(1..).is_some_and(|rest| rest.contains('='))
    } else {
        name.contains('=')
    };
    if name.is_empty() || invalid_eq {
        return Err(PlatformError::InvalidInput(format!(
            "illegal environment variable name: '{name}'"
        )));
    }
    if name.contains('\0') || value.contains('\0') {
        return Err(PlatformError::InvalidInput(
            "environment variable contains an embedded NUL byte".to_owned(),
        ));
    }
    if is_windows {
        // Windows `_wputenv` limit: "name=value" must fit in 32,767 UTF-16 code units.
        let utf16_len = name.encode_utf16().count() + 1 + value.encode_utf16().count();
        if utf16_len > 32_767 {
            return Err(PlatformError::InvalidInput(
                "environment variable exceeds Windows 32767 UTF-16 character limit".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Process environment sanitizer tracking app-only overrides (such as `.env` secrets)
/// separately from the user's inherited external environment.
#[derive(Debug, Clone)]
pub struct ProcessEnv {
    current: BTreeMap<String, String>,
    /// Original values before app-local mutations (`None` means the variable did not exist).
    original: BTreeMap<String, Option<String>>,
    windows_semantics: bool,
}

impl ProcessEnv {
    /// Capture the current process environment with the compiled OS semantics.
    #[must_use]
    pub fn capture_current() -> Self {
        let map: BTreeMap<String, String> = std::env::vars().collect();
        Self::from_map(map, cfg!(windows))
    }

    /// Construct from an explicit environment map (ideal for deterministic tests).
    #[must_use]
    pub fn from_map(env: BTreeMap<String, String>, windows_semantics: bool) -> Self {
        Self {
            current: env,
            original: BTreeMap::new(),
            windows_semantics,
        }
    }

    fn canonical_key(&self, name: &str) -> String {
        if self.windows_semantics {
            name.to_ascii_uppercase()
        } else {
            name.to_owned()
        }
    }

    fn find_key_in(
        map: &BTreeMap<String, String>,
        name: &str,
        windows_semantics: bool,
    ) -> Option<String> {
        if !windows_semantics {
            return map.contains_key(name).then(|| name.to_owned());
        }
        let target = name.to_ascii_uppercase();
        map.keys()
            .find(|k| k.to_ascii_uppercase() == target)
            .cloned()
    }

    fn remember(&mut self, name: &str, original_value: Option<String>) {
        let key = self.canonical_key(name);
        self.original.entry(key).or_insert(original_value);
    }

    /// Set a variable for the running app while remembering its pre-existing value so
    /// child processes do not inherit app-only overrides.
    pub fn set_for_app(
        &mut self,
        name: &str,
        value: &str,
        keep_existing: bool,
    ) -> PlatformResult<()> {
        validate_env_assignment(name, value, self.windows_semantics)?;
        let existing_key = Self::find_key_in(&self.current, name, self.windows_semantics);
        let original_val = existing_key
            .as_ref()
            .and_then(|k| self.current.get(k).cloned());
        if keep_existing && original_val.is_some() {
            return Ok(());
        }
        if let Some(old_k) = existing_key {
            self.current.remove(&old_k);
        }
        self.current.insert(name.to_owned(), value.to_owned());
        self.remember(name, original_val);
        Ok(())
    }

    /// Load app-scoped variables (for example from `<data_dir>/.env`), skipping keys that
    /// already exist with a different value and recording newly introduced keys for stripping.
    pub fn load_for_app(&mut self, values: &[(String, String)]) -> Vec<String> {
        let mut refused = Vec::new();
        for (name, value) in values {
            if validate_env_assignment(name, value, self.windows_semantics).is_err() {
                refused.push(name.clone());
                continue;
            }
            let existing = Self::find_key_in(&self.current, name, self.windows_semantics)
                .and_then(|k| self.current.get(&k).cloned());
            match existing {
                None => {
                    self.current.insert(name.clone(), value.clone());
                    self.remember(name, None);
                }
                Some(ref cur) if cur == value => {
                    self.remember(name, None);
                }
                Some(_) => {}
            }
        }
        refused
    }

    /// Prepend `entries` to a `PATH`-like list variable for the running app only.
    pub fn prepend_for_app(&mut self, name: &str, entries: &[String]) -> PlatformResult<()> {
        let first: Vec<&str> = entries
            .iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        if first.is_empty() {
            return Ok(());
        }
        let sep = if self.windows_semantics { ';' } else { ':' };
        let existing_key = Self::find_key_in(&self.current, name, self.windows_semantics);
        let original = existing_key
            .as_ref()
            .and_then(|k| self.current.get(k).cloned());
        let mut joined: Vec<String> = first.iter().map(|s| (*s).to_owned()).collect();
        if let Some(ref orig) = original {
            for part in orig.split(sep).filter(|p| !p.is_empty()) {
                if !first.contains(&part) {
                    joined.push(part.to_owned());
                }
            }
        }
        let new_val = joined.join(&sep.to_string());
        self.set_for_app(name, &new_val, false)
    }

    /// Build the restored external environment (undoing app-only overrides) plus `extra`.
    #[must_use]
    pub fn external_env(&self, extra: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut out = self.current.clone();
        for (canon_name, orig_val) in &self.original {
            if let Some(existing_key) = Self::find_key_in(&out, canon_name, self.windows_semantics)
            {
                out.remove(&existing_key);
            }
            if let Some(val) = orig_val {
                out.insert(canon_name.clone(), val.clone());
            }
        }
        for (k, v) in extra {
            if let Some(existing_key) = Self::find_key_in(&out, k, self.windows_semantics) {
                out.remove(&existing_key);
            }
            out.insert(k.clone(), v.clone());
        }
        out
    }

    /// Build a sanitized child environment:
    /// - Reverts app-only `.env` injections.
    /// - Strips internal secrets, provider API keys, and Python/venv/Qt leaks.
    /// - Removes any active `VIRTUAL_ENV`'s `Scripts`/`bin` prefix from `PATH`.
    /// - Safely forwards non-secret `OPENWHISPER_*` variables and applies `extra` overrides.
    pub fn child_env(
        &self,
        extra: &BTreeMap<String, String>,
    ) -> PlatformResult<BTreeMap<String, String>> {
        for (k, v) in extra {
            validate_env_assignment(k, v, self.windows_semantics)?;
        }

        let mut env = self.external_env(&BTreeMap::new());

        // Capture any active VIRTUAL_ENV before stripping so we can also clean PATH entries.
        let venv_dir = Self::find_key_in(&env, "VIRTUAL_ENV", self.windows_semantics)
            .and_then(|k| env.get(&k).cloned());

        let mut drop_set: BTreeSet<String> = BTreeSet::new();
        for name in INTERNAL_SECRET_VARS
            .iter()
            .chain(PROVIDER_SECRET_VARS.iter())
            .chain(PYTHON_AND_VENV_LEAK_VARS.iter())
        {
            drop_set.insert(self.canonical_key(name));
        }

        env.retain(|k, _| {
            let ck = self.canonical_key(k);
            if drop_set.contains(&ck) {
                return false;
            }
            // Strip any `OPENWHISPER_*` or `FIORIVOCE_*` variable whose suffix names a secret/token/key.
            let upper = k.to_ascii_uppercase();
            !((upper.starts_with("OPENWHISPER_") || upper.starts_with("FIORIVOCE_"))
                && (upper.ends_with("_TOKEN")
                    || upper.ends_with("_SECRET")
                    || upper.ends_with("_API_KEY")
                    || upper.ends_with("_PASSWORD")))
        });

        // Clean virtualenv bin/Scripts entries from PATH when VIRTUAL_ENV was set.
        if let Some(venv) = venv_dir
            && let Some(path_key) = Self::find_key_in(&env, "PATH", self.windows_semantics)
            && let Some(path_val) = env.get(&path_key).cloned()
        {
            let cleaned = strip_venv_from_path(&path_val, &venv, self.windows_semantics);
            env.insert(path_key, cleaned);
        }

        // Apply explicit caller overrides (e.g. safe OPENWHISPER_* hook payloads).
        for (k, v) in extra {
            if let Some(existing_key) = Self::find_key_in(&env, k, self.windows_semantics) {
                env.remove(&existing_key);
            }
            env.insert(k.clone(), v.clone());
        }

        Ok(env)
    }
}

fn strip_venv_from_path(path_val: &str, venv: &str, is_windows: bool) -> String {
    let sep = if is_windows { ';' } else { ':' };
    let norm = |s: &str| -> String {
        let trimmed = s.trim().trim_end_matches(['/', '\\']);
        if is_windows {
            trimmed.replace('/', "\\").to_ascii_lowercase()
        } else {
            trimmed.to_owned()
        }
    };
    let venv_norm = norm(venv);
    let scripts_norm = if is_windows {
        format!("{venv_norm}\\scripts")
    } else {
        format!("{venv_norm}/bin")
    };
    let bin_norm = if is_windows {
        format!("{venv_norm}\\bin")
    } else {
        format!("{venv_norm}/bin")
    };

    path_val
        .split(sep)
        .filter(|entry| {
            let e = norm(entry);
            !e.is_empty() && e != scripts_norm && e != bin_norm && e != venv_norm
        })
        .collect::<Vec<_>>()
        .join(&sep.to_string())
}

/// Format an argument vector into a single Windows command line string following
/// Microsoft C runtime / Python `subprocess.list2cmdline` quoting rules.
#[must_use]
pub fn windows_command_line(argv: &[String]) -> String {
    let mut out = String::new();
    for (idx, arg) in argv.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        let need_quote = arg.is_empty() || arg.contains(' ') || arg.contains('\t');
        if need_quote {
            out.push('"');
        }
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else if ch == '"' {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            } else {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
        if need_quote {
            for _ in 0..(backslashes * 2) {
                out.push('\\');
            }
            out.push('"');
        } else {
            for _ in 0..backslashes {
                out.push('\\');
            }
        }
    }
    out
}

/// Specification for launching a child process.
#[derive(Debug, Clone)]
pub struct ProcessSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    /// Explicit environment. When `None`, [`ProcessEnv::capture_current`]'s sanitized
    /// [`ProcessEnv::child_env`] is used.
    pub env: Option<BTreeMap<String, String>>,
    /// Extra environment variables merged on top of the sanitized child env when `env` is `None`.
    pub extra_env: BTreeMap<String, String>,
    /// Optional bytes written to the child's stdin before closing stdin.
    pub stdin_data: Option<Vec<u8>>,
    /// Give the caller direct control of bounded stdin/stdout I/O via
    /// `take_pipes`. No background pipe readers are started and stderr is discarded.
    pub piped_stdio: bool,
    /// Assign the child to a kill-on-close process tree owner (Windows Job Object).
    pub own_tree: bool,
    /// When `true` and the child exits with status 0, disown its job so detached UI apps stay alive.
    pub disown_on_clean_exit: bool,
}

impl ProcessSpec {
    /// Create a default spec for `program` with `own_tree = true`.
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: None,
            extra_env: BTreeMap::new(),
            stdin_data: None,
            piped_stdio: false,
            own_tree: true,
            disown_on_clean_exit: false,
        }
    }

    #[must_use]
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    #[must_use]
    pub fn env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = Some(env);
        self
    }

    #[must_use]
    pub fn extra_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra_env.insert(key.into(), value.into());
        self
    }

    #[must_use]
    pub fn stdin_bytes(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin_data = Some(data.into());
        self
    }

    #[must_use]
    pub fn own_tree(mut self, own: bool) -> Self {
        self.own_tree = own;
        self
    }

    #[must_use]
    pub fn disown_on_clean_exit(mut self, disown: bool) -> Self {
        self.disown_on_clean_exit = disown;
        self
    }

    /// Validate paths, arguments, and environment entries before spawning.
    pub fn validate(&self) -> PlatformResult<()> {
        let prog = self.program.to_string_lossy();
        if prog.is_empty() || prog.contains('\0') {
            return Err(PlatformError::InvalidInput(
                "process program path is empty or contains NUL".to_owned(),
            ));
        }
        if let Some(ref cwd) = self.cwd
            && cwd.to_string_lossy().contains('\0')
        {
            return Err(PlatformError::InvalidInput(
                "process cwd contains NUL".to_owned(),
            ));
        }
        for arg in &self.args {
            if arg.contains('\0') {
                return Err(PlatformError::InvalidInput(
                    "process argument contains NUL".to_owned(),
                ));
            }
        }
        if let Some(ref env) = self.env {
            for (k, v) in env {
                validate_env_assignment(k, v, cfg!(windows))?;
            }
        }
        for (k, v) in &self.extra_env {
            validate_env_assignment(k, v, cfg!(windows))?;
        }
        Ok(())
    }
}

/// Captured stdout, stderr, and exit status from a completed child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ProcessOutput {
    /// Lossy UTF-8 view of stdout.
    #[must_use]
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Lossy UTF-8 view of stderr.
    #[must_use]
    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Outcome of [`ProcessLauncher::run_once`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOnceOutcome {
    /// Process exited cleanly within the timeout and without cancellation.
    Completed(ProcessOutput),
    /// Process exceeded `timeout`; its process tree was killed.
    TimedOut { stdout: Vec<u8>, stderr: Vec<u8> },
    /// Cooperative cancel fired; the process tree was killed.
    Canceled { stdout: Vec<u8>, stderr: Vec<u8> },
}

/// Handle to a running child process with captured pipes and tree-kill support.
pub trait ChildProcess: Send {
    /// Take ownership of the stdin/stdout pipes for a piped launch.
    fn take_pipes(
        &mut self,
    ) -> (
        Option<std::process::ChildStdin>,
        Option<std::process::ChildStdout>,
    ) {
        (None, None)
    }

    /// OS (or fake) process identifier.
    fn pid(&self) -> u32;

    /// Non-blocking check for exit status.
    fn try_wait(&mut self) -> PlatformResult<Option<i32>>;

    /// Terminate the process and every descendant owned by its Job Object / tree.
    fn kill_tree(&mut self) -> PlatformResult<()>;

    /// Detach the process tree so dropping this handle leaves its descendants alive.
    fn disown(&mut self) -> PlatformResult<()>;

    /// Block until exit and collect stdout, stderr, and exit code.
    fn wait_output(self: Box<Self>) -> PlatformResult<ProcessOutput>;

    /// Drain whatever output has been captured so far (typically after `kill_tree`).
    fn take_partial_output(&mut self) -> (Vec<u8>, Vec<u8>);
}

/// Abstraction over child process execution for agent probes, program hooks, and updater helpers.
pub trait ProcessLauncher: Send + Sync {
    /// Spawn a child process with captured stdout/stderr pipes.
    fn spawn_capture(&self, spec: &ProcessSpec) -> PlatformResult<Box<dyn ChildProcess>>;

    /// Run a process to completion with a hard timeout and cooperative cancellation.
    ///
    /// On timeout or cancellation, [`ChildProcess::kill_tree`] is invoked so hung agent
    /// probes or hooks never leave orphaned grandchildren behind (`a03-quit-aborts-http`).
    fn run_once(
        &self,
        spec: &ProcessSpec,
        timeout: Duration,
        cancel: &CancelToken,
    ) -> PlatformResult<RunOnceOutcome> {
        if cancel.is_canceled() {
            return Ok(RunOnceOutcome::Canceled {
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        }

        let mut child = self.spawn_capture(spec)?;
        let deadline = Instant::now() + timeout;

        loop {
            if cancel.is_canceled() {
                let _ = child.kill_tree();
                let (stdout, stderr) = child.take_partial_output();
                return Ok(RunOnceOutcome::Canceled { stdout, stderr });
            }

            if let Some(_code) = child.try_wait()? {
                let output = child.wait_output()?;
                return Ok(RunOnceOutcome::Completed(output));
            }

            let now = Instant::now();
            if now >= deadline {
                let _ = child.kill_tree();
                let (stdout, stderr) = child.take_partial_output();
                return Ok(RunOnceOutcome::TimedOut { stdout, stderr });
            }

            let remaining = deadline.saturating_duration_since(now);
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }
}

// ---------------------------------------------------------------------------
// OS Process Launcher (Windows Job Object + POSIX fallback)
// ---------------------------------------------------------------------------

/// Production [`ProcessLauncher`] backed by OS processes and Windows Job Objects.
#[derive(Debug, Default)]
pub struct OsProcessLauncher {
    env_override: Option<ProcessEnv>,
}

impl OsProcessLauncher {
    /// Create a launcher that sanitizes the live process environment on each spawn.
    #[must_use]
    pub fn new() -> Self {
        Self { env_override: None }
    }

    /// Create a launcher using a specific [`ProcessEnv`] snapshot for child sanitization.
    #[must_use]
    pub fn with_process_env(env: ProcessEnv) -> Self {
        Self {
            env_override: Some(env),
        }
    }

    fn resolve_env(&self, spec: &ProcessSpec) -> PlatformResult<BTreeMap<String, String>> {
        if let Some(ref explicit) = spec.env {
            return Ok(explicit.clone());
        }
        match &self.env_override {
            Some(env) => env.child_env(&spec.extra_env),
            None => ProcessEnv::capture_current().child_env(&spec.extra_env),
        }
    }
}

struct OsChildProcess {
    child: Child,
    pid: u32,
    disown_on_clean_exit: bool,
    exited_code: Option<i32>,
    stdout_thread: Option<JoinHandle<Vec<u8>>>,
    stderr_thread: Option<JoinHandle<Vec<u8>>>,
    stdout_buf: Vec<u8>,
    stderr_buf: Vec<u8>,
    #[cfg(windows)]
    job: Option<win32::JobObject>,
    #[cfg(unix)]
    owns_process_group: bool,
}

#[cfg(unix)]
#[allow(unsafe_code)]
mod unix_tree {
    const SIGKILL: i32 = 9;

    // SAFETY: Standard POSIX libc `kill(2)` declaration (`int kill(pid_t pid, int sig)`).
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

    /// Sends `SIGKILL` to the entire Unix process group `-pgid` created via `process_group(0)`.
    pub fn kill_process_group(pgid: u32) {
        if let Ok(signed) = i32::try_from(pgid)
            && signed > 1
        {
            // SAFETY: Calling POSIX `kill(-pgid, SIGKILL)` targets only the child process group
            // we spawned with `CommandExt::process_group(0)` (`signed > 1` guarantees we never
            // signal PID 0 or -1).
            unsafe {
                let _ = kill(-signed, SIGKILL);
            }
        }
    }
}

impl OsChildProcess {
    fn join_readers(&mut self) {
        if let Some(handle) = self.stdout_thread.take()
            && let Ok(bytes) = handle.join()
        {
            self.stdout_buf = bytes;
        }
        if let Some(handle) = self.stderr_thread.take()
            && let Ok(bytes) = handle.join()
        {
            self.stderr_buf = bytes;
        }
    }
}

impl Drop for OsChildProcess {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                if self.disown_on_clean_exit && self.exited_code == Some(0) {
                    let _ = job.clear_limits();
                }
                // Dropping `job` with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` terminates any
                // remaining processes in the job tree automatically.
                drop(job);
            }
        }
        #[cfg(unix)]
        {
            if self.owns_process_group
                && !(self.disown_on_clean_exit && self.exited_code == Some(0))
            {
                unix_tree::kill_process_group(self.pid);
            }
        }
        let _ = self.child.try_wait();
    }
}

impl ChildProcess for OsChildProcess {
    fn take_pipes(
        &mut self,
    ) -> (
        Option<std::process::ChildStdin>,
        Option<std::process::ChildStdout>,
    ) {
        (self.child.stdin.take(), self.child.stdout.take())
    }

    fn pid(&self) -> u32 {
        self.pid
    }

    fn try_wait(&mut self) -> PlatformResult<Option<i32>> {
        if let Some(code) = self.exited_code {
            return Ok(Some(code));
        }
        match self.child.try_wait()? {
            Some(status) => {
                let code = status.code().unwrap_or(-1);
                self.exited_code = Some(code);
                Ok(Some(code))
            }
            None => Ok(None),
        }
    }

    fn kill_tree(&mut self) -> PlatformResult<()> {
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                let _ = job.terminate(1);
                drop(job);
            }
        }
        #[cfg(unix)]
        {
            if self.owns_process_group {
                unix_tree::kill_process_group(self.pid);
                self.owns_process_group = false;
            }
        }
        let _ = self.child.kill();
        if let Ok(status) = self.child.wait() {
            self.exited_code = Some(status.code().unwrap_or(1));
        }
        self.join_readers();
        Ok(())
    }

    fn disown(&mut self) -> PlatformResult<()> {
        #[cfg(windows)]
        {
            if let Some(job) = self.job.take() {
                job.clear_limits()?;
                drop(job);
            }
        }
        #[cfg(unix)]
        {
            self.owns_process_group = false;
        }
        self.disown_on_clean_exit = true;
        Ok(())
    }

    fn wait_output(mut self: Box<Self>) -> PlatformResult<ProcessOutput> {
        let status = self.child.wait()?;
        let code = status.code().unwrap_or(-1);
        self.exited_code = Some(code);
        self.join_readers();
        Ok(ProcessOutput {
            exit_code: code,
            stdout: std::mem::take(&mut self.stdout_buf),
            stderr: std::mem::take(&mut self.stderr_buf),
        })
    }

    fn take_partial_output(&mut self) -> (Vec<u8>, Vec<u8>) {
        self.join_readers();
        (
            std::mem::take(&mut self.stdout_buf),
            std::mem::take(&mut self.stderr_buf),
        )
    }
}

impl ProcessLauncher for OsProcessLauncher {
    fn spawn_capture(&self, spec: &ProcessSpec) -> PlatformResult<Box<dyn ChildProcess>> {
        spec.validate()?;
        let env = self.resolve_env(spec)?;

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args);
        if let Some(ref cwd) = spec.cwd {
            cmd.current_dir(cwd);
        }
        cmd.env_clear();
        cmd.envs(&env);
        cmd.stdout(Stdio::piped());
        cmd.stderr(if spec.piped_stdio {
            Stdio::null()
        } else {
            Stdio::piped()
        });
        if spec.stdin_data.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{
                CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED,
            };
            let flags = if spec.piped_stdio && spec.own_tree {
                CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED
            } else {
                CREATE_NO_WINDOW
            };
            cmd.creation_flags(flags);
        }

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            if spec.own_tree {
                cmd.process_group(0);
            }
        }

        #[cfg(windows)]
        let job = if spec.own_tree {
            Some(win32::JobObject::create_kill_on_close()?)
        } else {
            None
        };

        let mut child = cmd.spawn().map_err(|err| {
            if spec.piped_stdio {
                return PlatformError::Io(err);
            }
            PlatformError::Process(format!(
                "failed to launch '{}': {err}",
                spec.program.display()
            ))
        })?;
        let pid = child.id();

        #[cfg(windows)]
        {
            if let Some(ref job) = job {
                use std::os::windows::io::AsRawHandle;
                let assigned = job.assign_process(child.as_raw_handle());
                if spec.piped_stdio {
                    // Do not let the program start helpers before we own its tree.
                    if let Err(err) = assigned.and_then(|()| win32::resume_initial_thread(pid)) {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(err);
                    }
                } else if let Err(err) = assigned {
                    // Best-effort cleanup if job assignment fails (e.g. nested incompatible job).
                    tracing::debug!(
                        pid,
                        error = %err,
                        "AssignProcessToJobObject failed; falling back to direct child control"
                    );
                }
            }
        }

        if !spec.piped_stdio
            && let Some(ref stdin_bytes) = spec.stdin_data
            && let Some(mut stdin) = child.stdin.take()
        {
            let data = stdin_bytes.clone();
            thread::spawn(move || {
                let _ = stdin.write_all(&data);
                let _ = stdin.flush();
            });
        }

        let stdout_thread = if spec.piped_stdio {
            None
        } else {
            child.stdout.take()
        }
        .map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });

        let stderr_thread = child.stderr.take().map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });

        Ok(Box::new(OsChildProcess {
            child,
            pid,
            disown_on_clean_exit: spec.disown_on_clean_exit,
            exited_code: None,
            stdout_thread,
            stderr_thread,
            stdout_buf: Vec::new(),
            stderr_buf: Vec::new(),
            #[cfg(windows)]
            job,
            #[cfg(unix)]
            owns_process_group: spec.own_tree,
        }))
    }
}

/// Checks whether a path looks like an executable that exists on disk.
#[must_use]
pub fn program_exists(path: &Path) -> bool {
    path.is_file()
}

// ---------------------------------------------------------------------------
// Fake Process Launcher (deterministic unit tests)
// ---------------------------------------------------------------------------

/// Scripted behavior for a [`FakeProcessLauncher`] invocation.
#[derive(Debug, Clone)]
pub enum FakeProcessBehavior {
    /// Exit immediately (or after `delay`) with the provided output.
    Exit {
        output: ProcessOutput,
        delay: Duration,
    },
    /// Stay alive until `kill_tree` is called, returning partial output on kill.
    HangUntilKilled {
        partial_stdout: Vec<u8>,
        partial_stderr: Vec<u8>,
    },
    /// Fail to spawn with an error message.
    SpawnError(String),
}

/// Recorded telemetry for a fake child process launch.
#[derive(Debug, Clone)]
pub struct FakeProcessRecord {
    pub pid: u32,
    pub spec: ProcessSpec,
    pub killed_tree: bool,
    pub disowned: bool,
}

/// Deterministic [`ProcessLauncher`] fake for testing timeouts, cancellation, and env passing.
#[derive(Debug, Default)]
pub struct FakeProcessLauncher {
    queue: Mutex<VecDeque<FakeProcessBehavior>>,
    records: Arc<Mutex<Vec<FakeProcessRecord>>>,
    next_pid: AtomicU32,
}

impl FakeProcessLauncher {
    #[must_use]
    pub fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            records: Arc::new(Mutex::new(Vec::new())),
            next_pid: AtomicU32::new(10_000),
        }
    }

    /// Push the next scripted behavior returned by `spawn_capture`.
    pub fn push_behavior(&self, behavior: FakeProcessBehavior) {
        self.queue
            .lock()
            .expect("fake launcher queue lock")
            .push_back(behavior);
    }

    /// Inspect all recorded launches (including whether `kill_tree` or `disown` ran).
    #[must_use]
    pub fn records(&self) -> Vec<FakeProcessRecord> {
        self.records
            .lock()
            .expect("fake launcher records lock")
            .clone()
    }
}

struct FakeChildProcess {
    pid: u32,
    record_idx: usize,
    records: Arc<Mutex<Vec<FakeProcessRecord>>>,
    behavior: FakeProcessBehavior,
    started_at: Instant,
    killed: bool,
}

impl ChildProcess for FakeChildProcess {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn try_wait(&mut self) -> PlatformResult<Option<i32>> {
        if self.killed {
            return Ok(Some(1));
        }
        match &self.behavior {
            FakeProcessBehavior::Exit { output, delay } => {
                if self.started_at.elapsed() >= *delay {
                    Ok(Some(output.exit_code))
                } else {
                    Ok(None)
                }
            }
            FakeProcessBehavior::HangUntilKilled { .. } => Ok(None),
            FakeProcessBehavior::SpawnError(_) => Ok(Some(1)),
        }
    }

    fn kill_tree(&mut self) -> PlatformResult<()> {
        self.killed = true;
        if let Ok(mut recs) = self.records.lock()
            && let Some(rec) = recs.get_mut(self.record_idx)
        {
            rec.killed_tree = true;
        }
        Ok(())
    }

    fn disown(&mut self) -> PlatformResult<()> {
        if let Ok(mut recs) = self.records.lock()
            && let Some(rec) = recs.get_mut(self.record_idx)
        {
            rec.disowned = true;
        }
        Ok(())
    }

    fn wait_output(self: Box<Self>) -> PlatformResult<ProcessOutput> {
        match self.behavior {
            FakeProcessBehavior::Exit { output, delay } => {
                if let Some(rem) = delay.checked_sub(self.started_at.elapsed()) {
                    thread::sleep(rem);
                }
                Ok(output)
            }
            FakeProcessBehavior::HangUntilKilled {
                partial_stdout,
                partial_stderr,
            } => Ok(ProcessOutput {
                exit_code: 1,
                stdout: partial_stdout,
                stderr: partial_stderr,
            }),
            FakeProcessBehavior::SpawnError(msg) => Err(PlatformError::Process(msg)),
        }
    }

    fn take_partial_output(&mut self) -> (Vec<u8>, Vec<u8>) {
        match &self.behavior {
            FakeProcessBehavior::HangUntilKilled {
                partial_stdout,
                partial_stderr,
            } => (partial_stdout.clone(), partial_stderr.clone()),
            FakeProcessBehavior::Exit { output, .. } => {
                (output.stdout.clone(), output.stderr.clone())
            }
            FakeProcessBehavior::SpawnError(_) => (Vec::new(), Vec::new()),
        }
    }
}

impl ProcessLauncher for FakeProcessLauncher {
    fn spawn_capture(&self, spec: &ProcessSpec) -> PlatformResult<Box<dyn ChildProcess>> {
        spec.validate()?;
        let behavior = self
            .queue
            .lock()
            .expect("fake launcher queue lock")
            .pop_front()
            .unwrap_or_else(|| FakeProcessBehavior::Exit {
                output: ProcessOutput {
                    exit_code: 0,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                },
                delay: Duration::ZERO,
            });

        if let FakeProcessBehavior::SpawnError(msg) = behavior {
            return Err(PlatformError::Process(msg));
        }

        let pid = self.next_pid.fetch_add(1, Ordering::Relaxed);
        let record_idx = {
            let mut recs = self.records.lock().expect("fake launcher records lock");
            let idx = recs.len();
            recs.push(FakeProcessRecord {
                pid,
                spec: spec.clone(),
                killed_tree: false,
                disowned: false,
            });
            idx
        };

        Ok(Box::new(FakeChildProcess {
            pid,
            record_idx,
            records: Arc::clone(&self.records),
            behavior,
            started_at: Instant::now(),
            killed: false,
        }))
    }
}

// ---------------------------------------------------------------------------
// Isolated Windows Job Object bindings
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[allow(unsafe_code)]
mod win32 {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };

    use crate::error::{PlatformError, PlatformResult};

    /// std::process::Command closes the primary thread handle. Retrieve it
    /// only for our still-suspended child, after assignment to a private job.
    pub(super) fn resume_initial_thread(pid: u32) -> PlatformResult<()> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        };
        use windows_sys::Win32::System::Threading::{
            GetProcessIdOfThread, OpenThread, ResumeThread, THREAD_QUERY_LIMITED_INFORMATION,
            THREAD_SUSPEND_RESUME,
        };

        // SAFETY: The snapshot call takes no borrowed handles. The returned
        // handle and each opened thread are checked before taking ownership.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error().into());
            }
            let snapshot = OwnedHandle::from_raw_handle(snapshot);
            let mut entry: THREADENTRY32 = zeroed();
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut valid = Thread32First(snapshot.as_raw_handle(), &mut entry);
            while valid != 0 {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                        0,
                        entry.th32ThreadID,
                    );
                    if thread.is_null() {
                        return Err(std::io::Error::last_os_error().into());
                    }
                    let thread = OwnedHandle::from_raw_handle(thread);
                    // Check again on the open handle in case a thread ID was reused.
                    if GetProcessIdOfThread(thread.as_raw_handle()) == pid
                        && ResumeThread(thread.as_raw_handle()) == 1
                    {
                        return Ok(());
                    }
                    break;
                }
                valid = Thread32Next(snapshot.as_raw_handle(), &mut entry);
            }
        }
        Err(PlatformError::Process(
            "Unable to resume the program.".into(),
        ))
    }

    /// RAII wrapper around a Windows Job Object configured with
    /// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    pub struct JobObject {
        handle: HANDLE,
    }

    // SAFETY: Windows Job Object HANDLEs are kernel objects safe to transfer across threads.
    unsafe impl Send for JobObject {}

    impl JobObject {
        pub fn create_kill_on_close() -> PlatformResult<Self> {
            // SAFETY: Creating an unnamed job object with default security attributes.
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() {
                // SAFETY: `GetLastError` reads thread-local Win32 error state.
                let code = unsafe { GetLastError() };
                return Err(PlatformError::OsError {
                    operation: "CreateJobObjectW",
                    code: Some(code as i32),
                    message: format!("failed to create Job Object (error {code})"),
                });
            }

            let job = Self { handle };
            // SAFETY: Zero-initialized `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is valid for Win32.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            // SAFETY: `job.handle` is a valid job handle and `info` matches the info class size.
            let ok = unsafe {
                SetInformationJobObject(
                    job.handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                // SAFETY: `GetLastError` reads thread-local Win32 error state.
                let code = unsafe { GetLastError() };
                return Err(PlatformError::OsError {
                    operation: "SetInformationJobObject",
                    code: Some(code as i32),
                    message: format!(
                        "failed to set JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (error {code})"
                    ),
                });
            }

            Ok(job)
        }

        pub fn assign_process(&self, process_handle: *mut c_void) -> PlatformResult<()> {
            // SAFETY: `self.handle` is a live job handle and `process_handle` is a live process handle.
            let ok = unsafe { AssignProcessToJobObject(self.handle, process_handle) };
            if ok == 0 {
                // SAFETY: `GetLastError` reads thread-local Win32 error state.
                let code = unsafe { GetLastError() };
                return Err(PlatformError::OsError {
                    operation: "AssignProcessToJobObject",
                    code: Some(code as i32),
                    message: format!("failed to assign process to Job Object (error {code})"),
                });
            }
            Ok(())
        }

        pub fn clear_limits(&self) -> PlatformResult<()> {
            // SAFETY: Zero-initialized `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` clears all limit flags.
            let info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
            // SAFETY: `self.handle` is valid and `info` matches `JobObjectExtendedLimitInformation`.
            let ok = unsafe {
                SetInformationJobObject(
                    self.handle,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast::<c_void>(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                // SAFETY: `GetLastError` reads thread-local Win32 error state.
                let code = unsafe { GetLastError() };
                return Err(PlatformError::OsError {
                    operation: "SetInformationJobObject(clear)",
                    code: Some(code as i32),
                    message: format!("failed to clear Job Object limits (error {code})"),
                });
            }
            Ok(())
        }

        pub fn terminate(&self, exit_code: u32) -> PlatformResult<()> {
            // SAFETY: `self.handle` is a live job handle.
            let ok = unsafe { TerminateJobObject(self.handle, exit_code) };
            if ok == 0 {
                // SAFETY: `GetLastError` reads thread-local Win32 error state.
                let code = unsafe { GetLastError() };
                return Err(PlatformError::OsError {
                    operation: "TerminateJobObject",
                    code: Some(code as i32),
                    message: format!("failed to terminate Job Object (error {code})"),
                });
            }
            Ok(())
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` is owned exclusively by this `JobObject` and closed once.
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = ptr::null_mut();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn pid_probe_recognizes_current_process_and_rejects_pid_zero() {
        assert_eq!(super::pid_is_alive(std::process::id()), Some(true));
        assert_eq!(super::pid_is_alive(0), Some(false));
        #[cfg(unix)]
        assert_eq!(super::pid_is_alive(u32::MAX), None);
    }
    use super::*;

    #[test]
    fn process_env_strips_secrets_and_python_leaks_while_forwarding_safe_openwhisper_vars() {
        let mut base = BTreeMap::new();
        base.insert(
            "PATH".to_owned(),
            r"C:\venv\Scripts;C:\Windows\System32".to_owned(),
        );
        base.insert("VIRTUAL_ENV".to_owned(), r"C:\venv".to_owned());
        base.insert("PYTHONPATH".to_owned(), r"C:\venv\Lib".to_owned());
        base.insert("PYTHONHOME".to_owned(), r"C:\Python312".to_owned());
        base.insert("_MEIPASS".to_owned(), r"C:\Temp\_MEI123".to_owned());
        base.insert(
            "OPENWHISPER_SIDECAR_TOKEN".to_owned(),
            "secret-sidecar".to_owned(),
        );
        base.insert("OPENWHISPER_LLM_API_KEY".to_owned(), "sk-secret".to_owned());
        base.insert(
            "OPENWHISPER_CUSTOM_SECRET".to_owned(),
            "top-secret".to_owned(),
        );
        base.insert("OPENAI_API_KEY".to_owned(), "sk-openai".to_owned());
        base.insert("OPENWHISPER_DATA_DIR".to_owned(), r"C:\Data\OW".to_owned());
        base.insert("OPENWHISPER_LOG_LEVEL".to_owned(), "debug".to_owned());
        for key in [
            "OPENWHISPER_TOKEN",
            "OPENWHISPER_CHANNEL_TOKEN",
            "OPENWHISPER_RUST_MCP_TOKEN",
        ] {
            base.insert(key.to_owned(), "session-secret".to_owned());
        }
        base.insert("USER_SAFE_VAR".to_owned(), "hello".to_owned());

        let mut env = ProcessEnv::from_map(base, true);
        // Simulate `.env` injecting an app-only variable.
        let refused = env.load_for_app(&[
            ("DOTENV_ONLY".to_owned(), "loaded-from-dotenv".to_owned()),
            ("BAD=NAME".to_owned(), "nope".to_owned()),
        ]);
        assert_eq!(refused, vec!["BAD=NAME"]);

        let mut extra = BTreeMap::new();
        extra.insert(
            "OPENWHISPER_EVENT".to_owned(),
            "dictation.completed".to_owned(),
        );

        let child = env.child_env(&extra).expect("build child env");
        assert!(!child.values().any(|v| v == "session-secret"));

        // Safe OPENWHISPER_* and external vars forwarded.
        assert_eq!(
            child.get("OPENWHISPER_DATA_DIR").map(String::as_str),
            Some(r"C:\Data\OW")
        );
        assert_eq!(
            child.get("OPENWHISPER_LOG_LEVEL").map(String::as_str),
            Some("debug")
        );
        assert_eq!(
            child.get("OPENWHISPER_EVENT").map(String::as_str),
            Some("dictation.completed")
        );
        assert_eq!(
            child.get("USER_SAFE_VAR").map(String::as_str),
            Some("hello")
        );

        // Secrets, dotenv loads, and Python/venv leaks stripped.
        assert!(!child.contains_key("OPENWHISPER_SIDECAR_TOKEN"));
        assert!(!child.contains_key("OPENWHISPER_LLM_API_KEY"));
        assert!(!child.contains_key("OPENWHISPER_CUSTOM_SECRET"));
        assert!(!child.contains_key("OPENAI_API_KEY"));
        assert!(!child.contains_key("DOTENV_ONLY"));
        assert!(!child.contains_key("VIRTUAL_ENV"));
        assert!(!child.contains_key("PYTHONPATH"));
        assert!(!child.contains_key("PYTHONHOME"));
        assert!(!child.contains_key("_MEIPASS"));

        // PATH had the venv Scripts directory stripped cleanly.
        assert_eq!(
            child.get("PATH").map(String::as_str),
            Some(r"C:\Windows\System32")
        );
    }

    #[test]
    fn windows_command_line_quotes_spaces_and_backslashes_correctly() {
        let cmd = windows_command_line(&[
            r"C:\Program Files\OpenWhisper\openwhisper.exe".to_owned(),
            "--text".to_owned(),
            r#"say "hello" world\"#.to_owned(),
            String::new(),
        ]);
        assert_eq!(
            cmd,
            r#""C:\Program Files\OpenWhisper\openwhisper.exe" --text "say \"hello\" world\\" """#
        );
    }

    #[test]
    fn fake_launcher_handles_completion_timeout_and_cooperative_cancel_with_tree_kill() {
        let launcher = FakeProcessLauncher::new();
        launcher.push_behavior(FakeProcessBehavior::Exit {
            output: ProcessOutput {
                exit_code: 0,
                stdout: b"ok\n".to_vec(),
                stderr: Vec::new(),
            },
            delay: Duration::ZERO,
        });
        launcher.push_behavior(FakeProcessBehavior::HangUntilKilled {
            partial_stdout: b"partial".to_vec(),
            partial_stderr: Vec::new(),
        });
        launcher.push_behavior(FakeProcessBehavior::HangUntilKilled {
            partial_stdout: Vec::new(),
            partial_stderr: b"err".to_vec(),
        });

        let spec = ProcessSpec::new("probe-tool").args(["--version"]);
        let cancel = CancelToken::new();

        // 1. Normal completion
        let outcome = launcher
            .run_once(&spec, Duration::from_millis(200), &cancel)
            .expect("run_once complete");
        assert!(matches!(
            outcome,
            RunOnceOutcome::Completed(ref out) if out.exit_code == 0 && out.stdout == b"ok\n"
        ));

        // 2. Timeout kills tree
        let outcome = launcher
            .run_once(&spec, Duration::from_millis(30), &cancel)
            .expect("run_once timeout");
        assert!(matches!(
            outcome,
            RunOnceOutcome::TimedOut { ref stdout, .. } if stdout == b"partial"
        ));

        // 3. Cooperative cancel kills tree promptly
        let cancel2 = CancelToken::new();
        let cancel2_clone = cancel2.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            cancel2_clone.cancel();
        });
        let start = Instant::now();
        let outcome = launcher
            .run_once(&spec, Duration::from_secs(5), &cancel2)
            .expect("run_once cancel");
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(matches!(outcome, RunOnceOutcome::Canceled { .. }));

        let records = launcher.records();
        assert_eq!(records.len(), 3);
        assert!(!records[0].killed_tree);
        assert!(records[1].killed_tree);
        assert!(records[2].killed_tree);
    }

    #[test]
    fn os_process_launcher_runs_child_captures_output_and_enforces_timeout() {
        let launcher = OsProcessLauncher::new();
        let cancel = CancelToken::new();

        #[cfg(windows)]
        let echo_spec = ProcessSpec::new("cmd.exe").args(["/C", "echo openwhisper-ok"]);
        #[cfg(not(windows))]
        let echo_spec = ProcessSpec::new("sh").args(["-c", "echo openwhisper-ok"]);

        let outcome = launcher
            .run_once(&echo_spec, Duration::from_secs(5), &cancel)
            .expect("run echo");
        match outcome {
            RunOnceOutcome::Completed(out) => {
                assert_eq!(out.exit_code, 0);
                assert!(out.stdout_lossy().contains("openwhisper-ok"));
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        // Timeout / tree-kill check on a real OS sleeping child (non-interactive).
        #[cfg(windows)]
        let hang_spec = ProcessSpec::new("powershell.exe").args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 10",
        ]);
        #[cfg(not(windows))]
        let hang_spec = ProcessSpec::new("sh").args(["-c", "sleep 10"]);

        let started = Instant::now();
        let outcome = launcher
            .run_once(&hang_spec, Duration::from_millis(120), &cancel)
            .expect("run timed out child");
        assert!(matches!(outcome, RunOnceOutcome::TimedOut { .. }));
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
