//! Direct OS dispatch for confirmed action links, saved documents and visible agent terminals.
mod agents;
#[cfg(any(windows, test))]
mod explorer;
mod handler;
mod media;
mod terminal;
#[cfg(windows)]
mod windows_links;

pub use agents::installed_agent_candidates;
pub use handler::handler_available;
pub use media::{MediaTools, media_tools};
use ow_core::error::LinkOpenError;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;
pub use terminal::open_terminal;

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

pub fn open_agent_link(uri: &str) -> Result<(), LinkOpenError> {
    validate_agent_link(uri).map_err(LinkOpenError::Failed)?;
    open_link(uri, handler_available, dispatch_link)
}

pub fn open_action_link(uri: &str) -> Result<(), String> {
    validate_action_link(uri)?;
    open_link(uri, handler_available, dispatch_link).map_err(|e| e.to_string())
}

fn open_link(
    uri: &str,
    available: impl FnOnce(&str) -> Option<bool>,
    dispatch: impl FnOnce(&str) -> Result<(), LinkOpenError>,
) -> Result<(), LinkOpenError> {
    if uri.chars().count() > 30_000 {
        return Err(LinkOpenError::Failed(
            "That's too long to send in a link. Try fewer words.".into(),
        ));
    }
    let scheme = uri
        .split_once(':')
        .map_or("", |(scheme, _)| scheme)
        .to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https") && available(&scheme) == Some(false) {
        let hint = match scheme.as_str() {
            "claude" => " Install the Claude app.",
            "claude-cli" => " Install Claude Code.",
            "codex" => " Install the ChatGPT app.",
            _ => "",
        };
        return Err(LinkOpenError::Failed(format!(
            "No app on this computer opens {scheme}: links.{hint}"
        )));
    }
    dispatch(uri)
}

#[cfg(windows)]
fn dispatch_link(uri: &str) -> Result<(), LinkOpenError> {
    let uri = uri.to_owned();
    explorer::open(move || windows_links::dispatch(&uri))
}

#[cfg(not(windows))]
fn dispatch_link(uri: &str) -> Result<(), LinkOpenError> {
    open_target(OsStr::new(uri), "No app on this computer opens that link.")
        .map_err(LinkOpenError::Failed)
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
        #[cfg(unix)]
        use std::os::unix::process::CommandExt;
        use std::process::Stdio;
        use std::time::Duration;
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        let mut command = external_command(opener);
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| failure.to_owned())?;
        if !opener_started(
            move || match child.wait() {
                Ok(status) => status.success(),
                Err(_) => true, // Its app may already be running.
            },
            Duration::from_secs(2),
        ) {
            return Err(failure.into());
        }
    }
    Ok(())
}

// xdg-open can run an application in the foreground. A running opener counts as
// a successful handoff. The waiting thread reaps it after our deadline.
#[cfg(any(not(windows), test))]
fn opener_started(
    wait: impl FnOnce() -> bool + Send + 'static,
    timeout: std::time::Duration,
) -> bool {
    use std::sync::mpsc;
    let (tx, rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("action-opener".into())
        .spawn(move || {
            let _ = tx.send(wait());
        });
    // Once spawned, inability to collect an exit code must not start another app.
    rx.recv_timeout(timeout).unwrap_or(true)
}

fn external_command(program: impl AsRef<OsStr>) -> Command {
    // Keep the user's own agent credentials. OpenWhisper reads its .env file
    // separately and never needs to pass its internal tokens to the opener.
    let mut command = Command::new(program);
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        if name.starts_with("OPENWHISPER_") || name.starts_with("FIORIVOCE_") {
            command.env_remove(key);
        }
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_link_preflight_rejects_absence_but_allows_unknown_handlers_and_web_links() {
        for (uri, app) in [
            ("claude://code/new?q=hi", "the Claude app"),
            ("claude-cli://open?q=hi", "Claude Code"),
            ("codex://new?prompt=hi", "the ChatGPT app"),
        ] {
            let err = open_link(uri, |_| Some(false), |_| panic!("missing handler")).unwrap_err();
            assert!(err.to_string().ends_with(&format!("Install {app}.")));
            open_link(uri, |_| None, |_| Ok(())).unwrap();
        }
        open_link("https://example.com", |_| panic!("browser"), |_| Ok(())).unwrap();
        assert!(
            open_link(
                &format!("https://example.com/{}", "a".repeat(30_000)),
                |_| panic!(),
                |_| panic!()
            )
            .is_err()
        );
    }

    #[test]
    fn a_foreground_opener_is_not_killed_or_retried() {
        use std::time::Duration;
        let (finish, wait) = std::sync::mpsc::channel();
        assert!(opener_started(move || wait.recv().is_ok(), Duration::ZERO));
        finish.send(()).unwrap();
        assert!(!opener_started(|| false, Duration::from_secs(1)));
    }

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
