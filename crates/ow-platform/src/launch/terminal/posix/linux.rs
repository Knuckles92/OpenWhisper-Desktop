use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempPath;

const DEFAULTS: &[&str] = &[
    "x-terminal-emulator",
    "xdg-terminal-exec",
    "gnome-terminal",
    "konsole",
    "alacritty",
    "ghostty",
    "foot",
    "xterm",
    "kitty",
];

struct Terminal {
    program: PathBuf,
    args: Vec<String>,
}

fn candidates(preferred: &str, which: impl Fn(&str) -> Option<PathBuf>) -> Vec<Terminal> {
    let mut terminals = Vec::new();
    let mut add = |name: &str, options: &[String]| {
        let Some(program) = which(name) else { return };
        let flags: &[&str] = match name.rsplit('/').next().unwrap_or_default() {
            "gnome-terminal" | "ptyxis" | "kgx" | "foot" => &["--"],
            "wezterm" => &["start", "--"],
            "kitty" | "xdg-terminal-exec" => &[],
            "xfce4-terminal" | "mate-terminal" | "terminator" => &["-x"],
            _ => &["-e"],
        };
        let mut args = options.to_vec();
        args.extend(flags.iter().map(|s| (*s).to_owned()));
        // A noexec temp directory can still supply a script to /bin/sh.
        args.push("/bin/sh".into());
        terminals.push(Terminal { program, args });
    };
    if let Some(words) = shlex::split(preferred.trim())
        && let Some((program, args)) = words.split_first()
    {
        add(program, args);
    }
    for name in DEFAULTS {
        add(name, &[]);
    }
    terminals
}

fn try_terminals(
    argv: &[String],
    folder: &Path,
    terminals: &[Terminal],
    mut start: impl FnMut(&Terminal, &Path, &Path, Duration) -> bool,
) -> Result<TempPath, String> {
    const FAILED: &str = "No terminal app could be started.";
    if terminals.is_empty() {
        return Err("No terminal app was found. Set $TERMINAL to the one you use.".into());
    }
    let script = super::one_shot(argv, folder, "/bin/sh", ".sh").map_err(|_| FAILED)?;
    for terminal in terminals {
        // A shell which already consumed its script may return the agent's
        // own exit code. It must never cause a second launch.
        if start(terminal, &script, folder, Duration::from_millis(500)) || !script.exists() {
            return Ok(script);
        }
    }
    Err(FAILED.into())
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(super) fn open(argv: &[String], folder: &Path) -> Result<TempPath, String> {
    use crate::launch::{external_command, opener_started};
    use std::os::unix::{fs::PermissionsExt, process::CommandExt};
    use std::process::Stdio;
    let preferred = std::env::var("TERMINAL").unwrap_or_default();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let terminals = candidates(&preferred, |name| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|file| {
                file.is_absolute()
                    && file
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
    });
    try_terminals(
        argv,
        folder,
        &terminals,
        |terminal, script, cwd, timeout| {
            let mut command = external_command(&terminal.program);
            command
                .args(&terminal.args)
                .arg(script)
                .current_dir(cwd)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // Start a separate foreground session so closing OpenWhisper won't
            // interrupt an ongoing conversation with the user's agent.
            #[allow(unsafe_code)]
            // SAFETY: setsid is async-signal-safe, reads no buffers and runs only in
            // the forked child before exec. No allocation or locks in this callback.
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() == -1 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
            let Ok(mut child) = command.spawn() else {
                return false;
            };
            opener_started(
                move || match child.wait() {
                    Ok(status) => status.success(),
                    Err(_) => true,
                },
                timeout,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_terminal_options_are_parsed_once_and_flags_match_the_launcher() {
        for (name, flags) in [
            ("gnome-terminal", vec!["--"]),
            ("foot", vec!["--"]),
            ("kitty", vec![]),
            ("xdg-terminal-exec", vec![]),
            ("wezterm", vec!["start", "--"]),
            ("mate-terminal", vec!["-x"]),
            ("xterm", vec!["-e"]),
        ] {
            let commands = candidates(&format!("/bin/{name} --title 'Agent session'"), |value| {
                Some(value.into())
            });
            let mut expected = vec!["--title", "Agent session"];
            expected.extend(flags);
            expected.push("/bin/sh");
            assert_eq!(commands[0].args, expected);
            assert_eq!(commands[1].program, Path::new("x-terminal-emulator"));
        }
        assert!(candidates("'invalid", |_| None).is_empty());
    }

    #[test]
    fn early_exit_retries_with_only_the_private_path_and_cleans_up_on_failure() {
        let commands = candidates("", |name| {
            matches!(name, "gnome-terminal" | "xterm").then(|| name.into())
        });
        let mut attempts = Vec::new();
        let folder = Path::new("/work dir");
        let argv = ["/usr/bin/agent".into(), "my private words".into()];
        let result = try_terminals(&argv, folder, &commands, |terminal, script, cwd, wait| {
            assert_eq!(cwd, folder);
            assert_eq!(wait, Duration::from_millis(500));
            assert_eq!(script.extension().unwrap(), "sh");
            assert!(script.is_file());
            assert_eq!(
                terminal.args,
                [if attempts.is_empty() { "--" } else { "-e" }, "/bin/sh"]
            );
            attempts.push(script.to_owned());
            false
        });
        assert!(result.is_err());
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0], attempts[1]);
        assert!(!attempts[0].exists());
        let result = try_terminals(&argv, folder, &[], |_, _, _, _| panic!("no terminal"));
        assert!(result.unwrap_err().contains("$TERMINAL"));
    }

    #[test]
    fn a_consumed_script_is_never_launched_twice() {
        let commands = candidates("kitty", |name| Some(name.into()));
        let mut count = 0;
        let script = try_terminals(
            &["/bin/app".into()],
            Path::new("/work"),
            &commands,
            |_, path, _, _| {
                std::fs::remove_file(path).unwrap();
                count += 1;
                false
            },
        )
        .unwrap();
        assert_eq!(count, 1);
        assert!(!script.exists());
    }
}
