//! Direct OS dispatch for confirmed action links, saved documents and visible agent terminals.
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// Never pass a path or shell fragment to the OS opener.
fn parse_link(uri: &str) -> Result<url::Url, String> {
    if uri.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '"' | '<' | '>' | '\x60' | '\\')
    }) {
        return Err("The link contains invalid characters.".into());
    }
    url::Url::parse(uri).map_err(|_| "Enter a valid link.".into())
}

pub fn validate_action_link(uri: &str) -> Result<(), String> {
    let url = parse_link(uri)?;
    match (url.scheme(), url.host_str()) {
        ("https" | "http", Some(_)) => Ok(()),
        ("claude", Some("claude.ai")) if url.path() == "/new" => Ok(()),
        ("codex", Some("new")) if url.path().is_empty() || url.path() == "/" => Ok(()),
        _ => Err("Choose a web address, a Claude chat or a Codex chat.".into()),
    }
}

// Only the agent handoff builder may request a working folder or launch a CLI.
fn validate_agent_link(uri: &str) -> Result<(), String> {
    let url = parse_link(uri)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.fragment().is_some()
        || !matches!(
            (url.scheme(), url.host_str(), url.path()),
            ("claude", Some("code"), "/new")
                | ("claude-cli", Some("open"), "")
                | ("codex", Some("new"), "")
        )
    {
        return Err("Unsupported coding agent link.".into());
    }
    Ok(())
}

pub fn open_agent_link(uri: &str) -> Result<(), String> {
    validate_agent_link(uri)?;
    open_target(
        OsStr::new(uri),
        "Couldn't open the agent app. Try Terminal.",
    )
}

pub fn open_action_link(uri: &str) -> Result<(), String> {
    validate_action_link(uri)?;
    open_target(OsStr::new(uri), "No app could open the link.")
}

/// The caller resolves the file within a known guide. This separate path
/// keeps ordinary action links restricted to their supported URL schemes.
pub fn open_document(path: &Path) -> Result<(), String> {
    if !is_document(path) {
        return Err("Choose an existing PDF, Markdown or Word document.".into());
    }
    open_target(path.as_os_str(), "No app could open this document.")
}

fn is_document(path: &Path) -> bool {
    path.is_absolute()
        && matches!(
            path.extension().and_then(OsStr::to_str),
            Some("pdf" | "docx" | "md")
        )
        && path.symlink_metadata().is_ok_and(|meta| meta.is_file())
}

#[cfg_attr(windows, allow(unsafe_code))] // Isolated ShellExecuteW call.
fn open_target(target: &OsStr, failure: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let wide: Vec<u16> = target.encode_wide().chain([0]).collect();
        // SAFETY: The validated target is a live, NUL-terminated string. Optional pointers
        // are null. The return value is a status code, not an owned handle.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                null(),
                wide.as_ptr(),
                null(),
                null(),
                1,
            )
        };
        if result as isize <= 32 {
            return Err(failure.into());
        }
    }
    #[cfg(not(windows))]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if !Command::new(opener)
            .arg(target)
            .status()
            .map_err(|e| e.to_string())?
            .success()
        {
            return Err(failure.into());
        }
    }
    Ok(())
}

pub fn open_terminal(argv: &[String], folder: &Path) -> Result<(), String> {
    let (exe, args) = argv.split_first().ok_or("Choose an installed agent.")?;
    if !Path::new(exe).is_absolute() || !folder.is_dir() {
        return Err("Check the agent and its working folder.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if !exe.to_ascii_lowercase().ends_with(".exe") {
            return Err("Choose a native agent executable.".into());
        }
        Command::new(exe)
            .args(args)
            .current_dir(folder)
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(windows))]
    {
        let mut terminal = Command::new("x-terminal-emulator");
        terminal
            .arg("-e")
            .arg(exe)
            .args(args)
            .current_dir(folder)
            .spawn()
            .map_err(|_| "Couldn't open a terminal. Try the agent app.")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_regular_walkthrough_documents_are_openable() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "Guide 1.pdf",
            "Guide 1.docx",
            "Guide.pdf.exe",
            "Guide 1.md",
            "Guide.ps1",
        ] {
            let file = dir.path().join(name);
            std::fs::write(&file, []).unwrap();
            assert_eq!(is_document(&file), name.starts_with("Guide 1."));
        }
        let directory = dir.path().join("folder.pdf");
        std::fs::create_dir(&directory).unwrap();
        assert!(!is_document(&directory));
        assert!(!is_document(&dir.path().join("missing.pdf")));
        assert!(!is_document(Path::new("relative.pdf")));
    }

    #[test]
    fn coding_agent_links_have_separate_destinations() {
        for uri in [
            "claude://code/new?q=a%20b&folder=%2Ftmp",
            "claude-cli://open?q=t&cwd=%2Ftmp",
        ] {
            validate_agent_link(uri).unwrap();
            assert!(validate_action_link(uri).is_err());
        }
        validate_agent_link("codex://new?prompt=hello&path=%2Ftmp").unwrap();
        for uri in [
            "claude://claude.ai/new?q=t",
            "claude-cli://open/else",
            "claude://foo@code/new",
            "codex://new\n",
            "https://example.com",
        ] {
            assert!(validate_agent_link(uri).is_err());
        }
    }

    #[test]
    fn accepts_only_supported_action_destinations() {
        for uri in [
            "codex://new?prompt=a%20b",
            "claude://claude.ai/new?q=Hello",
            "https://example.com",
        ] {
            validate_action_link(uri).unwrap();
        }
        for uri in [
            "file:///C:/Temp/a",
            "javascript:alert(1)",
            "codex://open/path",
            "https://example.com\n",
            "C:\\Windows\\a.exe",
        ] {
            assert!(validate_action_link(uri).is_err());
        }
    }
}
