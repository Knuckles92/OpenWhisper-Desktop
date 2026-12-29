//! A terminal can parse -e arguments again. Pass it only a temporary path.
use std::io::{self, Write};
use std::path::Path;
use std::time::Duration;
use tempfile::TempPath;

#[cfg(any(test, not(any(windows, target_os = "macos"))))]
mod linux;

#[cfg(not(windows))]
pub(super) fn open(argv: &[String], folder: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let script = mac_terminal(argv, folder, &crate::process::OsProcessLauncher::new())?;
    #[cfg(not(target_os = "macos"))]
    let script = linux::open(argv, folder)?;

    // Normally the shell unlinks its script immediately. If the terminal accepts
    // the request but never runs it, expire the private prompt after one minute.
    std::thread::Builder::new()
        .name("agent-script-cleanup".into())
        .spawn(move || expire(script, std::thread::sleep))
        .map_err(|_| "Couldn't keep the terminal request open.".to_owned())?;
    Ok(())
}

fn expire(mut script: TempPath, sleep: impl Fn(Duration)) {
    for _ in 0..60 {
        if !script.exists() {
            script.disable_cleanup(true);
            return;
        }
        sleep(Duration::from_secs(1));
    }
}

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

fn one_shot(argv: &[String], folder: &Path, shell: &str, suffix: &str) -> io::Result<TempPath> {
    let folder = folder.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("openwhisper-").suffix(suffix);
    // Some Linux terminals re-join -e arguments. Even TMPDIR must not inject
    // shell syntax into the absolute filename they receive.
    let dir = std::env::temp_dir();
    let mut script = if cfg!(unix)
        && (!dir.is_absolute()
            || !dir
                .as_os_str()
                .as_encoded_bytes()
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(b)))
    {
        builder.tempfile_in("/tmp")?
    } else {
        builder.tempfile_in(dir)?
    };
    writeln!(script, "#!{shell}")?;
    writeln!(script, "/bin/rm -f -- \"$0\" || exit 1")?;
    writeln!(script, "cd -- {} || exit 1", quoted(folder))?;
    write!(script, "exec")?;
    for arg in argv {
        write!(script, " {}", quoted(arg))?;
    }
    writeln!(script)?;
    script.flush()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        script
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(script.into_temp_path())
}

#[cfg(any(target_os = "macos", test))]
fn mac_terminal(
    argv: &[String],
    folder: &Path,
    launcher: &dyn crate::process::ProcessLauncher,
) -> Result<TempPath, String> {
    use crate::process::{CancelToken, ProcessSpec, RunOnceOutcome};
    const FAILED: &str = "Terminal couldn't be opened.";
    let script = one_shot(argv, folder, "/bin/zsh -l", ".command").map_err(|_| FAILED)?;
    let spec = ProcessSpec::new("/usr/bin/open")
        .args(["-a", "Terminal", script.to_str().ok_or(FAILED)?])
        .disown_on_clean_exit(true);
    match launcher.run_once(&spec, Duration::from_secs(10), &CancelToken::new()) {
        Ok(RunOnceOutcome::Completed(output)) if output.exit_code == 0 => Ok(script),
        _ => Err(FAILED.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{FakeProcessBehavior, FakeProcessLauncher, ProcessOutput};

    #[test]
    fn mac_terminal_receives_only_a_private_script_and_words_round_trip_literally() {
        let launcher = FakeProcessLauncher::new();
        let words = "say ‘hi’ ' \" $HOME $(bad) \n\\;\x60test\x60";
        let argv = vec![
            "/opt/my agent".into(),
            "--".into(),
            words.into(),
            String::new(),
        ];
        let folder = "/Users/it's here";
        let script = mac_terminal(&argv, Path::new(folder), &launcher).unwrap();
        let records = launcher.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].spec.program, Path::new("/usr/bin/open"));
        assert_eq!(
            records[0].spec.args,
            ["-a", "Terminal", script.to_str().unwrap()]
        );
        assert_eq!(script.extension().unwrap(), "command");
        let content = std::fs::read_to_string(&script).unwrap();
        let mut lines = content.splitn(4, '\n');
        assert_eq!(lines.next(), Some("#!/bin/zsh -l"));
        assert_eq!(lines.next(), Some("/bin/rm -f -- \"$0\" || exit 1"));
        assert_eq!(
            shlex::split(lines.next().unwrap()).unwrap(),
            ["cd", "--", folder, "||", "exit", "1"]
        );
        assert_eq!(
            shlex::split(lines.next().unwrap().strip_prefix("exec ").unwrap()).unwrap(),
            argv
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                script.metadata().unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let path = script.to_path_buf();
        expire(script, |_| {});
        assert!(!path.exists());
    }

    #[test]
    fn failed_mac_open_removes_private_words() {
        let launcher = FakeProcessLauncher::new();
        launcher.push_behavior(FakeProcessBehavior::Exit {
            output: ProcessOutput {
                exit_code: 1,
                stdout: vec![],
                stderr: vec![],
            },
            delay: Duration::ZERO,
        });
        assert!(mac_terminal(&["/bin/agent".into()], Path::new("/work"), &launcher).is_err());
        assert!(!Path::new(&launcher.records()[0].spec.args[2]).exists());
    }
}
