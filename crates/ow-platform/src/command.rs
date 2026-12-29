//! Injectable OS command execution and desktop session detection seam for Linux and macOS
//! platform backends.
//!
//! All CLI-backed platform integrations (`secret-tool`, `security`, `wl-copy`/`wl-paste`,
//! `xclip`/`xsel`, `pbcopy`/`pbpaste`, `hyprctl`, `xdotool`/`xprop`, `osascript`,
//! `wtype`/`ydotool`, `grim`, `swaymsg`, `xrandr`, `import`, `scrot`, `screencapture`)
//! invoke external tools exclusively through [`CommandRunner`]. Unit tests inject
//! [`MockCommandRunner`] to exercise argument building, stdout/stderr parsing, session
//! fallback selection, and error paths deterministically without touching live OS services.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::PlatformError;

/// Default timeout for short-lived desktop utility commands (e.g. `xprop`, `hyprctl`, `pbpaste`).
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(5);

/// Result of executing an OS command.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandOutput {
    /// Exit status code (`Some(0)` indicates success; `None` if terminated by signal).
    pub status_code: Option<i32>,
    /// Captured standard output bytes.
    pub stdout: Vec<u8>,
    /// Captured standard error bytes.
    pub stderr: Vec<u8>,
}

impl CommandOutput {
    /// Constructs a successful output with the given UTF-8 stdout.
    #[must_use]
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            status_code: Some(0),
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    /// Constructs a failed output with exit code and stderr message.
    #[must_use]
    pub fn err(code: i32, stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            status_code: Some(code),
            stdout: Vec::new(),
            stderr: stderr.into(),
        }
    }

    /// Returns `true` when the process exited with status code `0`.
    #[must_use]
    pub const fn success(&self) -> bool {
        matches!(self.status_code, Some(0))
    }

    /// Returns `stdout` decoded lossily as UTF-8.
    #[must_use]
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// Returns `stderr` decoded lossily as UTF-8.
    #[must_use]
    pub fn stderr_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

/// Low-level failure launching or waiting for an OS command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandRunError {
    /// Executable was not found on `PATH` or at the specified path.
    NotFound(String),
    /// Child process did not exit within the configured timeout.
    TimedOut { program: String, timeout: Duration },
    /// Other I/O failure spawning or communicating with the child process.
    Io { program: String, message: String },
}

impl std::fmt::Display for CommandRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(prog) => write!(f, "command '{prog}' not found"),
            Self::TimedOut { program, timeout } => {
                write!(
                    f,
                    "command '{program}' timed out after {} ms",
                    timeout.as_millis()
                )
            }
            Self::Io { program, message } => write!(f, "command '{program}' I/O error: {message}"),
        }
    }
}

impl std::error::Error for CommandRunError {}

impl CommandRunError {
    /// Converts this runner error into a [`PlatformError`].
    #[must_use]
    pub fn into_platform_error(self, operation: &'static str) -> PlatformError {
        match self {
            Self::NotFound(prog) => PlatformError::Unavailable(format!("{prog} is not installed")),
            Self::TimedOut { program, timeout } => PlatformError::OsError {
                operation,
                code: None,
                message: format!("{program} timed out after {} ms", timeout.as_millis()),
            },
            Self::Io { program, message } => PlatformError::OsError {
                operation,
                code: None,
                message: format!("{program}: {message}"),
            },
        }
    }
}

/// Execution options for a single OS command invocation.
#[derive(Debug, Clone, Default)]
pub struct CommandOptions {
    /// Optional timeout bounding execution; `None` waits until exit.
    pub timeout: Option<Duration>,
    /// When `true`, stdout is connected to null and stderr is only drained if the parent exits
    /// non-zero. This prevents hangs with clipboard daemons (`wl-copy`, `xclip -in`, `xsel -ib`)
    /// that fork a background child holding inherited file descriptors open on success.
    pub detach_stdio: bool,
}

impl CommandOptions {
    /// Standard options with an explicit timeout.
    #[must_use]
    pub const fn with_timeout(timeout: Duration) -> Self {
        Self {
            timeout: Some(timeout),
            detach_stdio: false,
        }
    }

    /// Options suitable for clipboard writers that fork a background selection owner.
    #[must_use]
    pub const fn detached_writer(timeout: Duration) -> Self {
        Self {
            timeout: Some(timeout),
            detach_stdio: true,
        }
    }
}

/// Injectable seam for spawning OS utilities, probing `PATH`, and reading environment variables.
pub trait CommandRunner: Send + Sync {
    /// Executes `program` with `args`, optional `stdin` payload, and execution `options`.
    fn run_with_options(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
        options: CommandOptions,
    ) -> Result<CommandOutput, CommandRunError>;

    /// Convenience wrapper running `program` with [`DEFAULT_COMMAND_TIMEOUT`] and captured stdio.
    fn run(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> Result<CommandOutput, CommandRunError> {
        self.run_with_options(
            program,
            args,
            stdin,
            CommandOptions::with_timeout(DEFAULT_COMMAND_TIMEOUT),
        )
    }

    /// Returns `true` if `program` is available as an executable on `PATH` (or at its given path).
    fn which(&self, program: &str) -> bool;

    /// Reads an environment variable by name, returning `None` if unset.
    fn env_var(&self, key: &str) -> Option<String>;
}

/// Production [`CommandRunner`] backed by `std::process::Command` and `std::env`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl SystemCommandRunner {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

impl CommandRunner for SystemCommandRunner {
    fn run_with_options(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
        options: CommandOptions,
    ) -> Result<CommandOutput, CommandRunError> {
        let mut cmd = Command::new(program);
        cmd.args(args);
        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        if options.detach_stdio {
            cmd.stdout(Stdio::null());
            cmd.stderr(Stdio::piped());
        } else {
            cmd.stdout(Stdio::piped());
            cmd.stderr(Stdio::piped());
        }

        let mut child = cmd.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CommandRunError::NotFound(program.to_owned())
            } else {
                CommandRunError::Io {
                    program: program.to_owned(),
                    message: err.to_string(),
                }
            }
        })?;

        // Feed stdin on a background thread so large payloads never deadlock against pipe buffers.
        let stdin_writer = if let Some(input_bytes) = stdin {
            let owned = input_bytes.to_vec();
            child.stdin.take().map(|mut pipe| {
                thread::spawn(move || {
                    let _ = pipe.write_all(&owned);
                    let _ = pipe.flush();
                    // Dropping `pipe` closes child stdin so it sees EOF.
                })
            })
        } else {
            None
        };

        if options.detach_stdio {
            let status = wait_with_optional_timeout(&mut child, program, options.timeout)?;
            if let Some(handle) = stdin_writer {
                let _ = handle.join();
            }
            if status.success() {
                // Do not read stderr to EOF on success: forked daemon children may keep it open.
                drop(child.stderr.take());
                return Ok(CommandOutput {
                    status_code: status.code(),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            }
            let mut stderr = Vec::new();
            if let Some(mut err_pipe) = child.stderr.take() {
                let _ = err_pipe.read_to_end(&mut stderr);
            }
            return Ok(CommandOutput {
                status_code: status.code(),
                stdout: Vec::new(),
                stderr,
            });
        }

        let stdout_reader = child.stdout.take().map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });
        let stderr_reader = child.stderr.take().map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });

        let status = wait_with_optional_timeout(&mut child, program, options.timeout)?;
        if let Some(handle) = stdin_writer {
            let _ = handle.join();
        }
        let stdout = stdout_reader
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr = stderr_reader
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        Ok(CommandOutput {
            status_code: status.code(),
            stdout,
            stderr,
        })
    }

    fn which(&self, program: &str) -> bool {
        if program.is_empty() {
            return false;
        }
        let path = Path::new(program);
        if path.components().count() > 1 {
            return is_executable_file(path);
        }
        let Some(path_os) = std::env::var_os("PATH") else {
            return false;
        };
        for dir in std::env::split_paths(&path_os) {
            if is_executable_file(&dir.join(program)) {
                return true;
            }
        }
        false
    }

    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
}

fn wait_with_optional_timeout(
    child: &mut std::process::Child,
    program: &str,
    timeout: Option<Duration>,
) -> Result<std::process::ExitStatus, CommandRunError> {
    let Some(limit) = timeout else {
        return child.wait().map_err(|err| CommandRunError::Io {
            program: program.to_owned(),
            message: err.to_string(),
        });
    };

    let deadline = Instant::now() + limit;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CommandRunError::TimedOut {
                        program: program.to_owned(),
                        timeout: limit,
                    });
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => {
                return Err(CommandRunError::Io {
                    program: program.to_owned(),
                    message: err.to_string(),
                });
            }
        }
    }
}

/// Detected Linux desktop session class used to choose native tooling precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinuxSessionKind {
    /// Hyprland / Omarchy compositor (`HYPRLAND_INSTANCE_SIGNATURE` set).
    Hyprland,
    /// Wayland session (`WAYLAND_DISPLAY` set or `XDG_SESSION_TYPE=wayland`).
    Wayland,
    /// X11 session (`DISPLAY` set or `XDG_SESSION_TYPE=x11`).
    X11,
    /// No display server environment variables present.
    Headless,
}

/// Detects the active Linux desktop session from environment variables provided by `runner`.
///
/// Precedence matches OpenWhisper (`docs/port/map/a06-hotkeys-paste-focus.md` A06-78):
/// `HYPRLAND_INSTANCE_SIGNATURE` -> Wayland (`WAYLAND_DISPLAY` / `XDG_SESSION_TYPE=wayland`) ->
/// X11 (`DISPLAY` / `XDG_SESSION_TYPE=x11`) -> Headless.
#[must_use]
pub fn detect_linux_session(runner: &dyn CommandRunner) -> LinuxSessionKind {
    let non_empty = |key: &str| {
        runner
            .env_var(key)
            .is_some_and(|value| !value.trim().is_empty())
    };
    if non_empty("HYPRLAND_INSTANCE_SIGNATURE") {
        return LinuxSessionKind::Hyprland;
    }
    let session_type = runner
        .env_var("XDG_SESSION_TYPE")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if non_empty("WAYLAND_DISPLAY") || session_type == "wayland" {
        return LinuxSessionKind::Wayland;
    }
    if non_empty("DISPLAY") || session_type == "x11" {
        return LinuxSessionKind::X11;
    }
    LinuxSessionKind::Headless
}

/// Returns `true` when `DISPLAY` is set and non-empty (indicating X11 or XWayland availability).
#[must_use]
pub fn has_x11_display(runner: &dyn CommandRunner) -> bool {
    runner
        .env_var("DISPLAY")
        .is_some_and(|value| !value.trim().is_empty())
}

// ---------------------------------------------------------------------------
// Deterministic Mock Command Runner for Unit & Integration Tests
// ---------------------------------------------------------------------------

/// Recorded command invocation captured by [`MockCommandRunner`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCommand {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
    pub detach_stdio: bool,
}

type MockHandler = Arc<
    dyn Fn(&str, &[&str], Option<&[u8]>, &CommandOptions) -> Result<CommandOutput, CommandRunError>
        + Send
        + Sync,
>;

#[derive(Default)]
struct MockCommandState {
    available_tools: HashSet<String>,
    env: HashMap<String, String>,
    scripted: VecDeque<Result<CommandOutput, CommandRunError>>,
    handler: Option<MockHandler>,
    recorded: Vec<RecordedCommand>,
}

/// Thread-safe deterministic [`CommandRunner`] for testing Linux and macOS backends without
/// spawning real OS processes or reading host environment variables.
#[derive(Clone, Default)]
pub struct MockCommandRunner {
    state: Arc<Mutex<MockCommandState>>,
}

impl std::fmt::Debug for MockCommandRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let guard = self.state.lock().expect("lock mock command runner");
        f.debug_struct("MockCommandRunner")
            .field("available_tools", &guard.available_tools)
            .field("env", &guard.env)
            .field("recorded_count", &guard.recorded.len())
            .finish()
    }
}

impl MockCommandRunner {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `program` as installed (`which(program) == true`).
    #[must_use]
    pub fn with_tool(self, program: impl Into<String>) -> Self {
        self.add_tool(program);
        self
    }

    /// Marks multiple programs as installed.
    #[must_use]
    pub fn with_tools<I, S>(self, programs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for p in programs {
            self.add_tool(p);
        }
        self
    }

    /// Marks `program` as installed.
    pub fn add_tool(&self, program: impl Into<String>) {
        self.state
            .lock()
            .expect("lock mock command runner")
            .available_tools
            .insert(program.into());
    }

    /// Sets an environment variable returned by [`CommandRunner::env_var`].
    #[must_use]
    pub fn with_env(self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.set_env(key, value);
        self
    }

    /// Sets an environment variable returned by [`CommandRunner::env_var`].
    pub fn set_env(&self, key: impl Into<String>, value: impl Into<String>) {
        self.state
            .lock()
            .expect("lock mock command runner")
            .env
            .insert(key.into(), value.into());
    }

    /// Enqueues a scripted response returned by the next command invocation.
    pub fn push_result(&self, result: Result<CommandOutput, CommandRunError>) {
        self.state
            .lock()
            .expect("lock mock command runner")
            .scripted
            .push_back(result);
    }

    /// Enqueues a successful command output.
    pub fn push_ok(&self, stdout: impl Into<Vec<u8>>) {
        self.push_result(Ok(CommandOutput::ok(stdout)));
    }

    /// Enqueues a non-zero exit command output.
    pub fn push_err(&self, code: i32, stderr: impl Into<Vec<u8>>) {
        self.push_result(Ok(CommandOutput::err(code, stderr)));
    }

    /// Installs a dynamic handler invoked whenever no scripted response is queued.
    pub fn set_handler<F>(&self, handler: F)
    where
        F: Fn(
                &str,
                &[&str],
                Option<&[u8]>,
                &CommandOptions,
            ) -> Result<CommandOutput, CommandRunError>
            + Send
            + Sync
            + 'static,
    {
        self.state.lock().expect("lock mock command runner").handler = Some(Arc::new(handler));
    }

    /// Returns a snapshot of all recorded command invocations in chronological order.
    #[must_use]
    pub fn recorded(&self) -> Vec<RecordedCommand> {
        self.state
            .lock()
            .expect("lock mock command runner")
            .recorded
            .clone()
    }

    /// Clears recorded command history.
    pub fn clear_recorded(&self) {
        self.state
            .lock()
            .expect("lock mock command runner")
            .recorded
            .clear();
    }
}

impl CommandRunner for MockCommandRunner {
    fn run_with_options(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
        options: CommandOptions,
    ) -> Result<CommandOutput, CommandRunError> {
        let (scripted, handler) = {
            let mut guard = self.state.lock().expect("lock mock command runner");
            guard.recorded.push(RecordedCommand {
                program: program.to_owned(),
                args: args.iter().map(|s| (*s).to_owned()).collect(),
                stdin: stdin.map(<[u8]>::to_vec),
                timeout: options.timeout,
                detach_stdio: options.detach_stdio,
            });
            (guard.scripted.pop_front(), guard.handler.clone())
        };

        if let Some(res) = scripted {
            return res;
        }
        if let Some(cb) = handler {
            return cb(program, args, stdin, &options);
        }
        Err(CommandRunError::NotFound(program.to_owned()))
    }

    fn which(&self, program: &str) -> bool {
        self.state
            .lock()
            .expect("lock mock command runner")
            .available_tools
            .contains(program)
    }

    fn env_var(&self, key: &str) -> Option<String> {
        self.state
            .lock()
            .expect("lock mock command runner")
            .env
            .get(key)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_linux_session_follows_hyprland_wayland_x11_headless_precedence() {
        // Hyprland beats Wayland and X11 even when XWayland sets DISPLAY.
        let hypr = MockCommandRunner::new()
            .with_env("HYPRLAND_INSTANCE_SIGNATURE", "abc123")
            .with_env("WAYLAND_DISPLAY", "wayland-1")
            .with_env("DISPLAY", ":0");
        assert_eq!(detect_linux_session(&hypr), LinuxSessionKind::Hyprland);

        // Wayland beats X11 when XWayland sets DISPLAY.
        let wayland = MockCommandRunner::new()
            .with_env("WAYLAND_DISPLAY", "wayland-0")
            .with_env("DISPLAY", ":0");
        assert_eq!(detect_linux_session(&wayland), LinuxSessionKind::Wayland);
        assert!(has_x11_display(&wayland));

        // XDG_SESSION_TYPE=wayland also resolves to Wayland.
        let xdg_wayland = MockCommandRunner::new().with_env("XDG_SESSION_TYPE", "Wayland");
        assert_eq!(
            detect_linux_session(&xdg_wayland),
            LinuxSessionKind::Wayland
        );

        // X11 via DISPLAY.
        let x11 = MockCommandRunner::new().with_env("DISPLAY", ":1");
        assert_eq!(detect_linux_session(&x11), LinuxSessionKind::X11);

        // Headless when nothing is set.
        let headless = MockCommandRunner::new();
        assert_eq!(detect_linux_session(&headless), LinuxSessionKind::Headless);
        assert!(!has_x11_display(&headless));
    }

    #[test]
    fn mock_command_runner_records_invocations_and_supports_handlers() {
        let mock = MockCommandRunner::new().with_tool("wl-paste");
        assert!(mock.which("wl-paste"));
        assert!(!mock.which("xclip"));

        mock.push_ok("hello");
        let out = mock.run("wl-paste", &["--no-newline"], None).unwrap();
        assert!(out.success());
        assert_eq!(out.stdout_lossy(), "hello");

        mock.set_handler(|prog, args, stdin, _| {
            assert_eq!(prog, "echo");
            assert_eq!(args, &["-n"]);
            Ok(CommandOutput::ok(stdin.unwrap_or_default()))
        });
        let out2 = mock.run("echo", &["-n"], Some(b"payload")).unwrap();
        assert_eq!(out2.stdout_lossy(), "payload");

        let recorded = mock.recorded();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].program, "wl-paste");
        assert_eq!(recorded[1].stdin.as_deref(), Some(b"payload".as_slice()));
    }

    #[test]
    fn system_command_runner_reports_not_found_for_missing_binary() {
        let runner = SystemCommandRunner::new();
        let err = runner
            .run("__openwhisper_nonexistent_tool_xyz__", &[], None)
            .expect_err("missing tool must fail");
        assert!(matches!(err, CommandRunError::NotFound(_)));
        assert!(!runner.which("__openwhisper_nonexistent_tool_xyz__"));
    }
}
