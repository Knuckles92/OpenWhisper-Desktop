//! A visible coding-agent session with no terminal parsing of the user's words.
use std::path::Path;

#[cfg(any(not(windows), test))]
mod posix;

/// The adapter resolves a native executable (or npm's node and script) first.
pub fn open_terminal(argv: &[String], folder: &Path) -> Result<(), String> {
    let Some(program) = argv.first().filter(|program| !program.is_empty()) else {
        return Err("There's no program to open.".into());
    };
    if argv.iter().any(|arg| arg.contains('\0')) {
        return Err("Those words can't be passed to a program.".into());
    }
    if !Path::new(program).is_absolute() {
        return Err("Choose an installed agent.".into());
    }
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("The working folder doesn't exist.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let name = windows_program(argv)?;
        super::external_command(program)
            .args(&argv[1..])
            .current_dir(folder)
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE)
            .spawn()
            .map_err(|_| format!("{name} couldn't be started in a terminal."))?;
        Ok(())
    }
    #[cfg(not(windows))]
    posix::open(argv, folder)
}

#[cfg(any(windows, test))]
fn windows_program(argv: &[String]) -> Result<&str, String> {
    let name = argv[0].rsplit(['/', '\\']).next().unwrap_or_default();
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("exe") => {}
        Some("cmd" | "bat" | "ps1") => {
            return Err(format!(
                "{name} is a script, and Windows would read your words as commands on the way in. Install the program's own .exe build, or open it through its app instead."
            ));
        }
        _ => {
            return Err(format!(
                "{name} isn't a program RustyWhisper can open in a terminal."
            ));
        }
    }
    if crate::process::windows_command_line(argv)
        .encode_utf16()
        .count()
        > 32_000
    {
        return Err("That's too long to open in a terminal. Try a shorter request.".into());
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_validation_refuses_scripts_and_overlong_quoted_arguments() {
        for name in ["claude.cmd", "codex.BAT", "opencode.ps1", "agent"] {
            assert!(windows_program(&[name.into()]).is_err());
        }
        assert_eq!(
            windows_program(&[
                r"C:\Program Files\Codex.EXE".into(),
                "--".into(),
                "Hi!".into()
            ])
            .unwrap(),
            "Codex.EXE"
        );
        assert!(windows_program(&["codex.exe".into(), "\"".repeat(16_000)]).is_err());
        assert!(windows_program(&["codex.exe".into(), "💬".repeat(16_000)]).is_err());
    }
}
