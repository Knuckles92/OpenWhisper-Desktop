//! Parity golden-vector tests for `ow-platform`.
//!
//! Mirrors `tools/parity/cases/services._hotkey_common.py`,
//! `tools/parity/cases/services.hotkey_conflicts.py`,
//! `tools/parity/cases/services.focus_context.catalog.py`,
//! `tools/parity/cases/services.ui_instance.py`,
//! Windows Credential Manager Amendment 11, and auto-paste / clipboard ownership restore.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use ow_platform::autopaste::{
    AutoPasteConfig, AutoPasteEngine, FakeSyntheticKeys, PasteMethod, RecordedKeyAction,
};
use ow_platform::clipboard::{ClipboardPort, FakeClipboard, RestoreOutcome};
use ow_platform::credentials::{
    CRED_PERSIST_ENTERPRISE, CredentialStore, KEYRING_COMMENT, RawWinCredApi, RawWinCredEntry,
    WinCredStore, decode_wincred_blob, encode_utf16le, wincred_compound_name,
};
use ow_platform::error::{PlatformError, PlatformResult};
use ow_platform::focus::{
    AppCategory, AppKind, AppSurface, CategoryOverride, FocusSnapshot, classify_app,
    copies_line_without_selection, is_browser, is_terminal, lookup_known_app, pretty_app_name,
    site_from_title,
};
use ow_platform::hotkeys::{
    ConflictBinding, ConflictKind, Debouncer, DoubleTapDetector, HoldHost, HoldMachine, HoldOutput,
    HoldState, SYNTHETIC_INPUT_TAG, Vocabulary, detect_conflict, is_mouse_key,
    is_own_synthetic_input, normalize_hotkey, parse_hotkey,
};
use ow_platform::single_instance::{
    SingleInstanceGuard, SingleInstanceOptions, account_hash, instance_key, instance_name,
};
use tempfile::TempDir;

#[derive(Default)]
struct FakeHoldHost {
    recording: bool,
    canceled: bool,
    latch_enabled: bool,
}

impl HoldHost for FakeHoldHost {
    fn is_recording(&self) -> bool {
        self.recording
    }
    fn capture_canceled(&self) -> bool {
        self.canceled
    }
    fn hands_free_latch(&self) -> bool {
        self.latch_enabled
    }
    fn wait_until_recording(&mut self, _timeout_secs: f64) -> bool {
        self.recording
    }
    fn perform(&mut self, output: &HoldOutput) -> bool {
        match output {
            HoldOutput::Start => {
                self.recording = true;
                true
            }
            HoldOutput::Stop | HoldOutput::Cancel => {
                self.recording = false;
                true
            }
            _ => true,
        }
    }
}

#[derive(Default)]
struct FakeRawWinCred {
    entries: Mutex<HashMap<String, (RawWinCredEntry, String)>>,
}

impl RawWinCredApi for FakeRawWinCred {
    fn read(&self, target: &str) -> PlatformResult<Option<RawWinCredEntry>> {
        Ok(self
            .entries
            .lock()
            .expect("lock wincred")
            .get(target)
            .map(|(entry, _)| entry.clone()))
    }

    fn write(
        &self,
        target: &str,
        user_name: Option<&str>,
        blob: &[u8],
        comment: &str,
        persist: u32,
    ) -> PlatformResult<()> {
        self.entries.lock().expect("lock wincred").insert(
            target.to_owned(),
            (
                RawWinCredEntry {
                    user_name: user_name.map(str::to_owned),
                    blob: blob.to_vec(),
                    persist,
                },
                comment.to_owned(),
            ),
        );
        Ok(())
    }

    fn delete(&self, target: &str) -> PlatformResult<bool> {
        Ok(self
            .entries
            .lock()
            .expect("lock wincred")
            .remove(target)
            .is_some())
    }
}

#[test]
fn hotkey_parser_canonicalizer_conflicts_and_hold_double_tap_parity() {
    // Golden vectors from tools/parity/cases/services._hotkey_common.py
    assert_eq!(
        normalize_hotkey("Ctrl+Alt+R", Vocabulary::Windows),
        "ctrl+alt+r"
    );
    assert_eq!(
        normalize_hotkey("alt+shift+ctrl+x", Vocabulary::Windows),
        "ctrl+alt+shift+x"
    );
    assert_eq!(
        normalize_hotkey("ctrl+alt+kp_*", Vocabulary::Windows),
        "ctrl+alt+kp *"
    );
    assert_eq!(
        normalize_hotkey("control+shift+a", Vocabulary::Windows),
        "ctrl+shift+a"
    );
    assert_eq!(normalize_hotkey("super+f9", Vocabulary::Windows), "win+f9");
    assert_eq!(normalize_hotkey("command+k", Vocabulary::Pynput), "cmd+k");
    assert_eq!(
        normalize_hotkey("option+escape", Vocabulary::Pynput),
        "alt+esc"
    );
    assert_eq!(normalize_hotkey("pgup", Vocabulary::Pynput), "page_up");
    assert!(is_mouse_key(Some("mouse4")));
    assert!(is_mouse_key(Some("mouse5")));
    assert!(!is_mouse_key(Some("mouse6")));
    assert!(parse_hotkey("ctrl+mouse4", Vocabulary::Windows).is_mouse());

    // Debouncer vectors from services._hotkey_common.py
    let mut deb = Debouncer::new(300);
    assert!(deb.should_trigger_at(100.0));
    assert!(!deb.should_trigger_at(100.05));
    assert!(!deb.should_trigger_at(100.3)); // strictly > 0.300s
    assert!(deb.should_trigger_at(100.4));

    // Conflict detection from tools/parity/cases/services.hotkey_conflicts.py
    let bindings = vec![
        ConflictBinding {
            kind: ConflictKind::Standard,
            id: "record_toggle".to_owned(),
            label: "Recording".to_owned(),
            hotkey: "kp *".to_owned(),
        },
        ConflictBinding {
            kind: ConflictKind::Profile,
            id: "notes".to_owned(),
            label: "Meeting notes".to_owned(),
            hotkey: "ctrl+shift+f9".to_owned(),
        },
        ConflictBinding {
            kind: ConflictKind::Transform,
            id: "polish".to_owned(),
            label: "Polish".to_owned(),
            hotkey: "ctrl+alt+p".to_owned(),
        },
    ];
    let hit = detect_conflict("shift+ctrl+f9", &bindings, None, Vocabulary::Windows)
        .expect("reordered modifiers conflict");
    assert_eq!(hit.kind, ConflictKind::Profile);
    assert_eq!(hit.id, "notes");
    assert!(
        detect_conflict(
            "ctrl+shift+f9",
            &bindings,
            Some((ConflictKind::Profile, "notes")),
            Vocabulary::Windows
        )
        .is_none()
    );
    assert!(detect_conflict("control+alt+p", &bindings, None, Vocabulary::Windows).is_some());
    assert!(detect_conflict("kp_*", &bindings, None, Vocabulary::Windows).is_some());

    // HoldMachine: long hold stops; short tap cancels without latch; double-tap latches with latch enabled
    let mut host = FakeHoldHost {
        latch_enabled: false,
        ..FakeHoldHost::default()
    };
    let mut hm = HoldMachine::default();
    assert_eq!(hm.press(&mut host, 10.0), vec![HoldOutput::Start]);
    assert_eq!(hm.state(), HoldState::Holding);
    assert_eq!(hm.release(&mut host, 10.40), vec![HoldOutput::Stop]);
    assert_eq!(hm.state(), HoldState::Idle);

    // Short tap without latch -> Cancel
    assert_eq!(hm.press(&mut host, 20.0), vec![HoldOutput::Start]);
    assert_eq!(hm.release(&mut host, 20.10), vec![HoldOutput::Cancel]);

    // Short tap with latch -> TapPending -> second tap latches -> third press stops & unlatches
    host.latch_enabled = true;
    assert_eq!(hm.press(&mut host, 30.0), vec![HoldOutput::Start]);
    let rel = hm.release(&mut host, 30.10);
    assert!(matches!(rel.as_slice(), [HoldOutput::ArmDeadline { .. }]));
    assert_eq!(hm.state(), HoldState::TapPending);

    let latch_out = hm.press(&mut host, 30.25);
    assert_eq!(
        latch_out,
        vec![HoldOutput::CancelDeadline, HoldOutput::Latch]
    );
    assert_eq!(hm.state(), HoldState::Latched);

    let stop_out = hm.press(&mut host, 35.0);
    assert_eq!(stop_out, vec![HoldOutput::Unlatch, HoldOutput::Stop]);
    assert_eq!(hm.state(), HoldState::Idle);

    // DoubleTapDetector
    let mut dt = DoubleTapDetector::default();
    assert!(!dt.on_target_press(1.0));
    dt.on_target_release(1.1);
    assert!(dt.on_target_press(1.25));
    dt.on_target_release(1.3);
    // Interrupted tap does not double-tap
    assert!(!dt.on_target_press(2.0));
    dt.on_target_release(2.1);
    dt.on_other_key();
    assert!(!dt.on_target_press(2.2));
}

#[test]
fn wincred_amendment_11_migration_and_utf16le_round_trip() {
    // UTF-16LE encoding + BOM/UTF-8 fallback decoding
    let secret = "sk-café-🔑-1234";
    let utf16 = encode_utf16le(secret);
    assert_eq!(decode_wincred_blob(&utf16).expect("utf16le"), secret);

    let mut with_le_bom = vec![0xFF, 0xFE];
    with_le_bom.extend_from_slice(&utf16);
    assert_eq!(
        decode_wincred_blob(&with_le_bom).expect("utf16le bom"),
        secret
    );

    // Odd-length UTF-8 fallback works (legacy storage compatibility)
    assert_eq!(
        decode_wincred_blob(b"sk-odd-len-key1").expect("utf8 fallback"),
        "sk-odd-len-key1"
    );
    // Invalid non-UTF8 odd bytes fail cleanly
    assert!(decode_wincred_blob(&[0xFF, 0xFE, 0xFD]).is_err());

    assert_eq!(
        wincred_compound_name(Some("OPENAI_API_KEY"), "OpenWhisper"),
        "OPENAI_API_KEY@OpenWhisper"
    );
    assert_eq!(
        wincred_compound_name(None, "OpenWhisper"),
        "None@OpenWhisper"
    );

    // Amendment 11 target migration: writing second key under same service migrates first to <old>@<service>
    let store = WinCredStore::new(FakeRawWinCred::default());
    store
        .set("OpenWhisper", "OPENAI_API_KEY", "sk-openai-1")
        .expect("set first");
    store
        .set("OpenWhisper", "OPENROUTER_API_KEY", "sk-or-2")
        .expect("set second");

    // Both keys remain readable
    assert_eq!(
        store
            .get("OpenWhisper", "OPENROUTER_API_KEY")
            .expect("get second")
            .as_deref(),
        Some("sk-or-2")
    );
    assert_eq!(
        store
            .get("OpenWhisper", "OPENAI_API_KEY")
            .expect("get migrated first")
            .as_deref(),
        Some("sk-openai-1")
    );

    // Verify raw WinCred entries use UTF-16LE, CRED_PERSIST_ENTERPRISE, and python-keyring comment
    {
        let raw = store.api().entries.lock().expect("lock");
        let (primary, comment) = raw.get("OpenWhisper").expect("primary slot");
        assert_eq!(primary.user_name.as_deref(), Some("OPENROUTER_API_KEY"));
        assert_eq!(primary.persist, CRED_PERSIST_ENTERPRISE);
        assert_eq!(comment, KEYRING_COMMENT);
        assert_eq!(primary.blob, encode_utf16le("sk-or-2"));

        let (migrated, _) = raw
            .get("OPENAI_API_KEY@OpenWhisper")
            .expect("migrated compound slot");
        assert_eq!(migrated.user_name.as_deref(), Some("OPENAI_API_KEY"));
        assert_eq!(migrated.blob, encode_utf16le("sk-openai-1"));
    }

    assert!(
        store
            .remove("OpenWhisper", "OPENAI_API_KEY")
            .expect("remove migrated")
    );
    assert_eq!(
        store.get("OpenWhisper", "OPENAI_API_KEY").expect("gone"),
        None
    );
    assert_eq!(
        store
            .get("OpenWhisper", "OPENROUTER_API_KEY")
            .expect("other intact")
            .as_deref(),
        Some("sk-or-2")
    );
}

#[test]
fn focus_app_catalog_and_browser_title_site_hints_parity() {
    // Golden vectors from tools/parity/cases/services.focus_context.catalog.py
    assert!(is_browser("chrome.exe"));
    assert!(is_browser("msedge.exe"));
    assert!(is_browser("firefox"));
    assert!(!is_browser("Code.exe"));
    assert_eq!(
        lookup_known_app("WindowsTerminal.exe").map(|a| a.surface),
        Some(AppSurface::Terminal)
    );
    assert_eq!(pretty_app_name("sumatra_pdf.exe"), "Sumatra Pdf");

    let site_cases = [
        (
            "Inbox (3) - dylan@example.com - Gmail - Google Chrome",
            Some("Gmail"),
        ),
        (
            "Inbox - Gmail and 3 more pages - Work - Microsoft\u{200b} Edge",
            Some("Gmail"),
        ),
        (
            "general (Channel) - Acme - Slack — Mozilla Firefox",
            Some("Slack"),
        ),
        (
            "Chat | Microsoft Teams - Google Chrome",
            Some("Microsoft Teams"),
        ),
        ("Discord | #general | Friends - Brave", Some("Discord")),
        ("(2) WhatsApp - Google Chrome", Some("WhatsApp")),
        (
            "Roadmap notes - Google Docs - Google Chrome",
            Some("Google Docs"),
        ),
        ("Notes about Slack - Google Docs", Some("Google Docs")),
        ("[ABC-12] Fix login - Jira - Google Chrome", Some("Jira")),
        ("Pull requests · acme/app · GitHub - Arc", Some("GitHub")),
        ("● (12) Gmail - Chrome", Some("Gmail")),
        ("\u{200e}WhatsApp\u{200f}", Some("WhatsApp")),
        ("\u{feff}Claude", Some("Claude")),
        ("a - b - c - Linear", Some("Linear")),
        ("Weather in Paris - Google Search - Google Chrome", None),
        ("", None),
    ];
    for (title, expected) in site_cases {
        assert_eq!(
            site_from_title(title).map(|s| s.name),
            expected,
            "site_from_title mismatch for {title:?}"
        );
    }

    // Browser title classification + user category override priority
    let gmail_class = classify_app(
        "chrome.exe",
        "Inbox (3) - Gmail - Google Chrome",
        &[CategoryOverride {
            match_key: "Gmail".to_owned(),
            category: AppCategory::Personal,
        }],
    );
    assert_eq!(gmail_class.app_kind, AppKind::Browser);
    assert_eq!(gmail_class.site_hint.as_deref(), Some("Gmail"));
    assert_eq!(gmail_class.category, AppCategory::Personal);

    // Terminal detection & copy-line editor detection
    let term_snap = FocusSnapshot {
        app_id: "windowsterminal.exe".to_owned(),
        surface: AppSurface::Terminal,
        ..FocusSnapshot::default()
    };
    assert!(is_terminal(&term_snap));

    let vscode_snap = FocusSnapshot {
        app_id: "Code.exe".to_owned(),
        surface: AppSurface::Code,
        ..FocusSnapshot::default()
    };
    assert!(copies_line_without_selection(&vscode_snap));
    assert!(is_own_synthetic_input(true, SYNTHETIC_INPUT_TAG));
    assert!(!is_own_synthetic_input(false, SYNTHETIC_INPUT_TAG));
}

#[test]
fn autopaste_terminal_ctrl_shift_v_and_clipboard_ownership_restore() {
    let terminal_focus = FocusSnapshot {
        app_id: "windowsterminal.exe".to_owned(),
        app_name: "Windows Terminal".to_owned(),
        surface: AppSurface::Terminal,
        ..FocusSnapshot::default()
    };
    let editor_focus = FocusSnapshot {
        app_id: "Code.exe".to_owned(),
        app_name: "Visual Studio Code".to_owned(),
        surface: AppSurface::Code,
        ..FocusSnapshot::default()
    };

    // 1. Terminal receives Ctrl+Shift+V, strips trailing newline, plain text only, restores prior clipboard
    let cb = FakeClipboard::with_text("user-prior-clip");
    let keys = FakeSyntheticKeys::new();
    let mut engine = AutoPasteEngine::new(cb, keys, AutoPasteConfig::default());

    let res = engine
        .paste_and_restore_with_delay(
            "git status\r\n",
            Some("<b>git status</b>"),
            Some(&terminal_focus),
            |_delay: Duration| {},
        )
        .expect("terminal paste");
    assert!(res.paste.pasted);
    assert_eq!(res.paste.method_used, PasteMethod::ClipboardCtrlShiftV);
    assert_eq!(res.paste.delivered_text, "git status");
    assert_eq!(engine.keys().actions(), vec![RecordedKeyAction::CtrlShiftV]);
    assert_eq!(res.restore, Some(RestoreOutcome::Restored));
    assert_eq!(
        engine
            .clipboard()
            .port()
            .read_text()
            .expect("read restored")
            .as_deref(),
        Some("user-prior-clip")
    );

    // 2. Editor receives Ctrl+V; external user copy during restore delay skips restore (ownership verified)
    let cb2 = FakeClipboard::with_text("old-clip");
    let keys2 = FakeSyntheticKeys::new();
    let mut engine2 = AutoPasteEngine::new(cb2, keys2, AutoPasteConfig::default());
    let paste_out = engine2
        .paste("Hello world", None, Some(&editor_focus))
        .expect("editor paste");
    assert_eq!(paste_out.method_used, PasteMethod::ClipboardCtrlV);
    assert_eq!(engine2.keys().actions(), vec![RecordedKeyAction::Paste]);

    // Simulate user copying something else before delayed restore fires
    engine2
        .clipboard()
        .port()
        .simulate_external_copy("user-new-copy");
    let lease = paste_out.clipboard_lease.expect("lease");
    assert_eq!(
        engine2.complete_restore(&lease),
        RestoreOutcome::SkippedChanged
    );
    assert_eq!(
        engine2
            .clipboard()
            .port()
            .read_text()
            .expect("read")
            .as_deref(),
        Some("user-new-copy")
    );
}

#[test]
fn single_instance_account_scoping_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let data_dir = tmp.path().join("data");
    let lock_dir = tmp.path().join("locks");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");

    // Account hash is 8 lowercase hex chars, case-insensitive
    assert_eq!(account_hash("Alice"), account_hash("alice"));
    assert_eq!(account_hash("Alice").len(), 8);
    assert_eq!(instance_key(&data_dir).len(), 16);

    let expected_name = instance_name("openwhisper-ui", &account_hash("alice"), &data_dir);
    assert!(expected_name.starts_with("openwhisper-ui-"));

    // Acquire for Alice
    let g_alice = SingleInstanceGuard::acquire(
        &data_dir,
        SingleInstanceOptions {
            prefix: "openwhisper-ui".to_owned(),
            lock_dir: Some(lock_dir.clone()),
            account_override: Some("Alice".to_owned()),
        },
    )
    .expect("alice acquires lock");
    assert_eq!(g_alice.instance_name(), expected_name);

    // Second launch for Alice (different casing) is blocked with AlreadyRunning
    let dup = SingleInstanceGuard::acquire(
        &data_dir,
        SingleInstanceOptions {
            prefix: "openwhisper-ui".to_owned(),
            lock_dir: Some(lock_dir.clone()),
            account_override: Some("alice".to_owned()),
        },
    );
    assert!(matches!(dup, Err(PlatformError::AlreadyRunning(_))));

    // Bob on the same data directory is NOT blocked (a01-single-instance-every-platform)
    let g_bob = SingleInstanceGuard::acquire(
        &data_dir,
        SingleInstanceOptions {
            prefix: "openwhisper-ui".to_owned(),
            lock_dir: Some(lock_dir.clone()),
            account_override: Some("Bob".to_owned()),
        },
    )
    .expect("bob acquires independent lock");
    assert_ne!(g_alice.instance_name(), g_bob.instance_name());

    g_alice.release().expect("release alice");
    g_bob.release().expect("release bob");
}
