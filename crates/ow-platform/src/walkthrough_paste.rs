//! File-then-text delivery shared by walkthrough completion and the global shortcut.
//! The desktop supplies a nonblocking timer between these two operations.
use crate::autopaste::SyntheticKeysPort;
use crate::clipboard::ClipboardPort;
use crate::context_capture::identity_only;
use crate::focus::{FocusContextPort, FocusSnapshot, same_target};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const SHORTCUT_RELEASE_TIMEOUT: Duration = Duration::from_millis(800);
pub const PDF_READ_DELAY: Duration = Duration::from_millis(800);

pub struct WalkthroughPaste {
    clipboard: Arc<dyn ClipboardPort>,
    keys: Arc<dyn SyntheticKeysPort>,
    focus: Arc<dyn FocusContextPort>,
    busy: AtomicBool,
    closed: AtomicBool,
}

/// The reservation covers modifier release, document loading and both pastes.
/// Dropping it on any error (including a canceled timer) releases the shortcut.
pub struct Destination {
    paste: Arc<WalkthroughPaste>,
    target: Option<FocusSnapshot>,
}

pub struct PendingInstructions {
    destination: Destination,
    file: PathBuf,
    marker: [u8; 16],
    prompt: String,
}

impl WalkthroughPaste {
    pub fn new(
        clipboard: Arc<dyn ClipboardPort>,
        keys: Arc<dyn SyntheticKeysPort>,
        focus: Arc<dyn FocusContextPort>,
    ) -> Self {
        Self {
            clipboard,
            keys,
            focus,
            busy: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        }
    }

    pub fn begin(self: &Arc<Self>) -> Option<Destination> {
        if self.closed.load(Ordering::Acquire) || self.busy.swap(true, Ordering::AcqRel) {
            return None;
        }
        Some(Destination {
            paste: self.clone(),
            target: self.identity(),
        })
    }

    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
    }

    fn identity(&self) -> Option<FocusSnapshot> {
        self.focus
            .capture_focus()
            .ok()
            .flatten()
            .filter(|target| !target.is_self)
            .map(identity_only)
    }
}

impl Drop for Destination {
    fn drop(&mut self) {
        self.paste.busy.store(false, Ordering::Release);
    }
}

impl Destination {
    pub fn wait_for_shortcut_release(&self) -> bool {
        self.paste
            .keys
            .wait_for_modifiers_released(SHORTCUT_RELEASE_TIMEOUT)
    }

    fn check(&self) -> Result<(), &'static str> {
        if self.paste.closed.load(Ordering::Acquire) {
            return Err("RustyWhisper is closing");
        }
        if !same_target(self.paste.identity().as_ref(), self.target.as_ref()) {
            return Err("focus changed or the destination is unavailable");
        }
        if self.paste.keys.modifiers_held() {
            return Err("modifier keys are held");
        }
        Ok(())
    }

    pub fn paste_pdf(
        self,
        file: PathBuf,
        prompt: String,
        marker: [u8; 16],
    ) -> Result<PendingInstructions, String> {
        if !self.paste.keys.can_send_paste() {
            return Err(
                "Walkthrough not pasted: enable Accessibility permission to auto-paste".into(),
            );
        }
        if !file.is_file() {
            return Err("Walkthrough not pasted: the PDF is missing".into());
        }
        let preflight = |reason| format!("Walkthrough not pasted: {reason}");
        self.check().map_err(preflight)?;
        let failed = |err| format!("Couldn't paste the walkthrough PDF: {err}");
        self.paste
            .clipboard
            .write_marked_file(&file, &marker)
            .map_err(failed)?;
        // Clipboard calls may have waited on another process.
        if !self.paste.clipboard.owns_marked_file(&file, &marker) {
            return Err(preflight("the clipboard changed"));
        }
        self.check().map_err(preflight)?;
        self.paste.keys.send_paste().map_err(failed)?;
        Ok(PendingInstructions {
            destination: self,
            file,
            marker,
            prompt,
        })
    }
}

impl PendingInstructions {
    pub fn paste(self) -> Result<(), String> {
        let paste = &self.destination.paste;
        let stopped = |reason| format!("PDF paste sent. Instructions stopped because {reason}.");
        self.destination.check().map_err(stopped)?;
        let failed = |err| format!("PDF paste sent. Couldn't paste instructions: {err}");
        if !paste
            .clipboard
            .replace_marked_file(&self.file, &self.marker, &self.prompt)
            .map_err(failed)?
        {
            return Err(stopped("the clipboard changed"));
        }
        self.destination.check().map_err(stopped)?;
        paste.keys.send_paste().map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autopaste::{FakeSyntheticKeys, MacOsSyntheticKeys, RecordedKeyAction::Paste};
    use crate::clipboard::FakeClipboard;
    use crate::command::MockCommandRunner;
    use crate::focus::FakeFocusContext;

    struct Case {
        _temp: tempfile::TempDir,
        file: PathBuf,
        focus: Arc<FakeFocusContext>,
        clipboard: Arc<FakeClipboard>,
        keys: Arc<FakeSyntheticKeys>,
        paste: Arc<WalkthroughPaste>,
    }

    fn target() -> FocusSnapshot {
        FocusSnapshot {
            app_id: "chat".into(),
            pid: 24,
            window_handle: Some("1".into()),
            ..Default::default()
        }
    }

    impl Case {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let file = temp.path().join("Write up.pdf");
            std::fs::write(&file, b"guide").unwrap();
            let focus = Arc::new(FakeFocusContext::new(Some(target())));
            let clipboard = Arc::new(FakeClipboard::with_text("initial"));
            let keys = Arc::new(FakeSyntheticKeys::new());
            let paste = Arc::new(WalkthroughPaste::new(
                clipboard.clone(),
                keys.clone(),
                focus.clone(),
            ));
            Self {
                _temp: temp,
                file,
                focus,
                clipboard,
                keys,
                paste,
            }
        }

        fn first(&self) -> PendingInstructions {
            self.paste
                .begin()
                .unwrap()
                .paste_pdf(self.file.clone(), "review".into(), [13; 16])
                .unwrap()
        }
    }

    #[test]
    fn attachment_and_instructions_never_submit_or_duplicate() {
        let c = Case::new();
        let pending = c.first();
        assert!(c.paste.begin().is_none());
        assert_eq!(c.keys.actions(), [Paste]);
        assert_eq!(c.clipboard.files(), [c.file]);
        assert!(c.clipboard.read_text().unwrap().is_none());
        assert_eq!(c.clipboard.read_marker().unwrap().unwrap(), [13; 16]);
        pending.paste().unwrap();
        assert_eq!(c.keys.actions(), [Paste, Paste]);
        assert!(c.clipboard.files().is_empty());
        assert_eq!(c.clipboard.read_text().unwrap().unwrap(), "review");
        assert!(c.clipboard.read_marker().unwrap().is_none());
        assert!(c.paste.begin().is_some());
    }

    #[test]
    fn refuse_preflight_failure_and_release_reservation() {
        for problem in [
            "missing", "unknown", "changed", "self", "modifier", "write", "send",
        ] {
            let c = Case::new();
            if problem == "self" {
                c.focus.set_current(Some(FocusSnapshot {
                    is_self: true,
                    ..target()
                }));
            }
            let job = c.paste.begin().unwrap();
            match problem {
                "missing" => std::fs::remove_file(&c.file).unwrap(),
                "unknown" => c.focus.set_current(None),
                "changed" => c.focus.set_current(Some(FocusSnapshot {
                    pid: 43,
                    ..target()
                })),
                "modifier" => c.keys.set_modifiers_stuck(true),
                "write" => c.clipboard.fail_next_write("read only"),
                "send" => c.keys.fail_next("unavailable"),
                _ => {}
            }
            assert!(
                job.paste_pdf(c.file.clone(), "review".into(), [13; 16])
                    .is_err(),
                "{problem}"
            );
            assert!(c.paste.begin().is_some());
            assert!(c.keys.actions().is_empty());
            if problem != "send" {
                assert_eq!(c.clipboard.read_text().unwrap().unwrap(), "initial");
            }
        }
    }

    #[test]
    fn accessibility_permission_is_checked_before_replacing_clipboard() {
        let c = Case::new();
        let runner = MockCommandRunner::new();
        runner.push_ok("false");
        let paste = Arc::new(WalkthroughPaste::new(
            c.clipboard.clone(),
            Arc::new(MacOsSyntheticKeys::new(runner)),
            c.focus,
        ));
        let result = paste
            .begin()
            .unwrap()
            .paste_pdf(c.file, "review".into(), [13; 16]);
        assert!(result.err().unwrap().contains("Accessibility"));
        assert_eq!(c.clipboard.read_text().unwrap().unwrap(), "initial");
    }

    #[test]
    fn interruptions_and_second_stage_failures_never_repeat_pdf() {
        for problem in [
            "window",
            "site",
            "clipboard",
            "same file",
            "modifiers",
            "cancel",
            "write",
            "send",
        ] {
            let c = Case::new();
            let pending = c.first();
            match problem {
                "window" => c.focus.set_current(Some(FocusSnapshot {
                    window_handle: Some("2".into()),
                    ..target()
                })),
                "site" => c.focus.set_current(Some(FocusSnapshot {
                    site_hint: Some("different".into()),
                    ..target()
                })),
                "clipboard" => c.clipboard.simulate_external_copy("new user copy"),
                "same file" => c.clipboard.write_marked_file(&c.file, &[14; 16]).unwrap(),
                "modifiers" => c.keys.set_modifiers_stuck(true),
                "cancel" => c.paste.shutdown(),
                "write" => c.clipboard.fail_next_write("busy"),
                "send" => c.keys.fail_next("blocked"),
                _ => unreachable!(),
            }
            assert!(pending.paste().is_err(), "{problem}");
            assert_eq!(c.keys.actions(), [Paste], "{problem}");
            assert_eq!(c.paste.begin().is_none(), problem == "cancel");
            if problem == "clipboard" {
                assert_eq!(c.clipboard.read_text().unwrap().unwrap(), "new user copy");
            } else if problem != "send" {
                assert_eq!(c.clipboard.files(), [c.file]);
            }
        }
    }
}
