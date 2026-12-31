//! macOS auto-paste authorization. Probing never changes a permission. The only
//! repair target is the running app bundle, after checking its identifier.
use crate::command::{CommandOptions, CommandRunner, SystemCommandRunner};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct AccessStatus {
    pub trusted: bool,
    pub path: String,
    pub bundle: bool,
    pub developer_id: bool,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum AccessAction {
    Inspect,
    OpenSettings,
    OpenMicrophone,
    OpenScreenRecording,
    OpenKeychain,
    Reveal,
    Repair,
}

/// A subprocess would report its own trust. Probe the running app directly.
#[must_use]
#[allow(unsafe_code)]
pub fn trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            fn AXIsProcessTrusted() -> u8;
        }
        // SAFETY: ApplicationServices takes no arguments and returns Boolean.
        unsafe { AXIsProcessTrusted() != 0 }
    }
    #[cfg(not(target_os = "macos"))]
    false
}

fn bundle_path(exe: &Path) -> Option<&Path> {
    let bin = exe.parent()?;
    let contents = bin.parent()?;
    let bundle = contents.parent()?;
    (bin.ends_with("MacOS")
        && contents.ends_with("Contents")
        && bundle.extension().is_some_and(|ext| ext == "app"))
    .then_some(bundle)
}

pub fn perform(action: AccessAction, identifier: &str) -> Result<AccessStatus, String> {
    if !cfg!(target_os = "macos") {
        return Err("Accessibility setup is available on macOS.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    run(&SystemCommandRunner, &exe, identifier, trusted(), action)
}

fn run(
    runner: &dyn CommandRunner,
    exe: &Path,
    identifier: &str,
    granted: bool,
    action: AccessAction,
) -> Result<AccessStatus, String> {
    const PANE: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
    let bundle = bundle_path(exe);
    let path = bundle
        .unwrap_or(exe)
        .to_str()
        .ok_or("Could not read this app's path.")?;
    let mut status = AccessStatus {
        trusted: granted,
        path: path.into(),
        bundle: bundle.is_some(),
        developer_id: false,
    };
    let open = |args: &[&str]| {
        if runner
            .run("/usr/bin/open", args, None)
            .is_ok_and(|out| out.success())
        {
            Ok(())
        } else {
            Err("Could not open that location. Open System Settings → Privacy & Security → Accessibility manually.".to_string())
        }
    };
    match action {
        AccessAction::Inspect if bundle.is_some() => {
            status.developer_id = runner
                .run("/usr/bin/codesign", &["-dv", "--verbose=2", path], None)
                .is_ok_and(|out| {
                    out.success()
                        && out
                            .stderr_lossy()
                            .lines()
                            .any(|line| line.starts_with("Authority=Developer ID Application:"))
                });
        }
        AccessAction::Reveal => open(&["-R", path])?,
        AccessAction::OpenSettings => open(&[PANE])?,
        AccessAction::OpenMicrophone => {
            open(&["x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"])
                .map_err(|_| {
                    "Open System Settings → Privacy & Security → Microphone manually.".to_owned()
                })?
        }
        AccessAction::OpenScreenRecording => open(&[
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        ])
        .map_err(|_| {
            "Open System Settings → Privacy & Security → Screen & System Audio Recording manually."
                .to_owned()
        })?,
        AccessAction::OpenKeychain => open(&["-b", "com.apple.keychainaccess"]).map_err(|_| {
            "Open Keychain Access from Applications → Utilities, then retry here.".to_owned()
        })?,
        AccessAction::Repair if !granted => {
            if bundle.is_none()
                || identifier.is_empty()
                || !runner
                    .run(
                        "/usr/bin/plutil",
                        &[
                            "-extract",
                            "CFBundleIdentifier",
                            "raw",
                            "-o",
                            "-",
                            &format!("{path}/Contents/Info.plist"),
                        ],
                        None,
                    )
                    .is_ok_and(|out| out.success() && out.stdout_lossy().trim() == identifier)
            {
                return Err("Only the installed RustyWhisper app can remove its old entry.".into());
            }
            if !runner
                .run_with_options(
                    "/usr/bin/tccutil",
                    &["reset", "Accessibility", identifier],
                    None,
                    CommandOptions::with_timeout(Duration::from_secs(10)),
                )
                .is_ok_and(|out| out.success())
            {
                return Err("Remove the old RustyWhisper entry in Accessibility, then use + to add this copy.".into());
            }
            open(&[PANE])?;
        }
        _ => {}
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{CommandOutput, MockCommandRunner};

    const EXE: &str = "/Applications/OpenWhisper.app/Contents/MacOS/openwhisper";
    const ID: &str = "app.openwhisper.desktop";

    #[test]
    fn microphone_and_keychain_shortcuts_only_open_the_requested_system_tool() {
        let runner = MockCommandRunner::new();
        runner.push_ok("");
        runner.push_ok("");
        run(
            &runner,
            Path::new(EXE),
            ID,
            false,
            AccessAction::OpenMicrophone,
        )
        .unwrap();
        run(
            &runner,
            Path::new(EXE),
            ID,
            false,
            AccessAction::OpenKeychain,
        )
        .unwrap();
        let calls = runner.recorded();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|cmd| cmd.program == "/usr/bin/open"));
        assert_eq!(
            calls[0].args,
            ["x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"]
        );
        assert_eq!(calls[1].args, ["-b", "com.apple.keychainaccess"]);
    }

    #[test]
    fn checking_signing_and_opening_settings_never_resets_access() {
        let runner = MockCommandRunner::new();
        runner.push_result(Ok(CommandOutput {
            stderr: b"Authority=Developer ID Application: Test\n".to_vec(),
            ..CommandOutput::ok("")
        }));
        let status = run(&runner, Path::new(EXE), ID, false, AccessAction::Inspect).unwrap();
        assert!(status.developer_id);
        assert_eq!(status.path, "/Applications/OpenWhisper.app");
        runner.push_ok("");
        run(
            &runner,
            Path::new(EXE),
            ID,
            false,
            AccessAction::OpenSettings,
        )
        .unwrap();
        run(&runner, Path::new(EXE), ID, true, AccessAction::Repair).unwrap();
        assert_eq!(runner.recorded().len(), 2);
        assert_eq!(runner.recorded()[1].program, "/usr/bin/open");
    }

    #[test]
    fn repair_refuses_dev_launchers_and_another_bundle() {
        let runner = MockCommandRunner::new();
        assert!(
            run(
                &runner,
                Path::new("target/debug/app"),
                ID,
                false,
                AccessAction::Repair
            )
            .is_err()
        );
        assert!(runner.recorded().is_empty());
        runner.push_ok("another.app");
        assert!(run(&runner, Path::new(EXE), ID, false, AccessAction::Repair).is_err());
        assert_eq!(runner.recorded().len(), 1);
        runner.push_ok(ID);
        runner.push_ok("");
        runner.push_ok("");
        run(&runner, Path::new(EXE), ID, false, AccessAction::Repair).unwrap();
        let calls = runner.recorded();
        assert_eq!(calls[2].program, "/usr/bin/tccutil");
        assert_eq!(calls[2].args, ["reset", "Accessibility", ID]);
        assert_eq!(calls[3].program, "/usr/bin/open");
    }
}
