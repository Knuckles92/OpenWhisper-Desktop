//! Python cleanup profile import, validation and automatic focus matching.
use ow_ai::text::profiles::{
    CleanupProfile, automatic_profile, delete_cleanup_profile, find_cleanup_profile,
    load_cleanup_profiles, save_cleanup_profile, starter_profiles,
};
use serde_json::json;

/// Load a fixture the way the app loads its settings file.
fn settings_from(saved: serde_json::Value) -> ow_core::AppSettings {
    ow_core::AppSettings::from_json_str(&saved.to_string()).expect("settings fixture")
}

#[test]
fn editing_an_imported_library_keeps_profiles_beyond_fifty_and_long_instructions() {
    let rows: Vec<_> = (0..55).map(|n| json!({
        "id":format!("p{n}"), "name":format!("Profile {n}"), "instructions":"Earlier instructions"
    })).collect();
    let mut settings =
        settings_from(json!({"quick_record_profile":"p54", "transcript_cleanup_profiles":rows}));
    let mut tail = find_cleanup_profile(&settings, "p54").unwrap();
    tail.instructions = "Complete this paragraph. ".repeat(250).trim_end().into();
    tail.targets = vec!["Notepad".into()];
    tail.icon = "pen".into();
    save_cleanup_profile(&mut settings, &tail).unwrap();
    let mut next = starter_profiles().remove(0);
    next.targets = vec!["notepad.exe".into()];
    assert!(save_cleanup_profile(&mut settings, &next).is_err());
    next.targets.clear();
    save_cleanup_profile(&mut settings, &next).unwrap();
    assert_eq!(load_cleanup_profiles(&settings).len(), 56);
    delete_cleanup_profile(&mut settings, "p12");
    let profiles = load_cleanup_profiles(&settings);
    assert_eq!(profiles.len(), 55);
    assert_eq!(profiles[53], tail);
    assert_eq!(profiles[54], next);
    assert_eq!(settings.hotkeys.quick_record_profile, "p54");
}

#[test]
fn standard_cleanup_name_is_reserved_even_with_an_empty_library() {
    let mut settings = settings_from(json!({"transcript_cleanup_profiles":[]}));
    let mut draft = starter_profiles().remove(0);
    draft.name = "  sTANDARD cleanup  ".into();
    let err = save_cleanup_profile(&mut settings, &draft).unwrap_err();
    assert!(
        err.to_string()
            .contains("A profile with that name already exists.")
    );
    assert_eq!(settings.ai.transcript_cleanup_profiles, Some(json!([])));
}

#[test]
fn imported_profiles_keep_their_assignments_and_reject_new_conflicts() {
    let mut settings = settings_from(json!({"transcript_cleanup_profiles":[
        {"id":"old", "name":"Standard cleanup", "instructions":"Imported", "targets":["Code.exe"]},
        {"id":"other", "name":"Straße", "instructions":"Imported", "targets":["VS Code", "Gmail", "GMAIL"]}
    ]}));
    let profiles = load_cleanup_profiles(&settings);
    assert_eq!(profiles.len(), 2);
    assert_eq!(profiles[1].targets, ["VS Code", "Gmail"]);
    assert_eq!(
        automatic_profile(&profiles, "code.exe", "VS Code", None, false),
        Some(&profiles[0])
    );
    assert_eq!(
        automatic_profile(&profiles, "code.exe", "VS Code", Some("GMAIL"), false),
        Some(&profiles[1])
    );
    assert!(automatic_profile(&profiles, "code.exe", "VS Code", None, true).is_none());
    let mut draft = starter_profiles().remove(0);
    draft.name = "STRASSE".into();
    let before = settings.clone();
    assert!(save_cleanup_profile(&mut settings, &draft).is_err());
    assert_eq!(settings, before);
    draft.name = "A new profile".into();
    save_cleanup_profile(&mut settings, &draft).unwrap();
    assert_eq!(&load_cleanup_profiles(&settings)[..2], profiles.as_slice());
}

fn assign(profile: &mut CleanupProfile, target: &str) {
    profile.targets = vec![target.to_owned()];
}

#[test]
fn overlapping_targets_follow_the_actual_app_and_allow_editing_its_owner() {
    for (id, alias) in [
        ("NOTEPAD.EXE", "Notepad"),
        ("Code.exe", "VS Code"),
        ("com.microsoft.vscode", "VS Code"),
        ("jetbrains-idea-ce", "IntelliJ IDEA"),
        ("custom-tool.exe", "Custom Tool"),
        ("org.example.My_Editor.app", "My Editor"),
        ("custom-helper.bin", "Custom Helper"),
        ("Straße", "STRASSE"),
    ] {
        for (first, second) in [(alias, id), (id, alias)] {
            let mut settings = settings_from(json!({}));
            let mut profiles = starter_profiles();
            assign(&mut profiles[0], first);
            save_cleanup_profile(&mut settings, &profiles[0]).unwrap();
            assert_eq!(
                automatic_profile(&profiles, id, "", None, false),
                Some(&profiles[0])
            );
            let before = settings.clone();
            assign(&mut profiles[1], second);
            let err = save_cleanup_profile(&mut settings, &profiles[1]).unwrap_err();
            assert!(
                err.to_string()
                    .contains(&format!("{first} already uses Support ticket"))
            );
            assert_eq!(settings, before);
            assign(&mut profiles[0], second);
            save_cleanup_profile(&mut settings, &profiles[0]).unwrap();
        }
    }
}

#[test]
fn sparse_settings_reserve_default_and_action_shortcuts_in_both_editors() {
    use ow_ai::text::{profiles::profile_hotkey_conflict, transforms::transform_hotkey_conflict};
    let mut settings = settings_from(json!({"hotkeys":{"record_toggle":""},"actions":[
        {"name":"Draft","id":"a","enabled":false,"hotkey":"Ctrl+Shift+F10"}
    ]}));
    let defaults = ow_core::settings::default_hotkeys(ow_core::identity::TargetOs::current());
    for check in [profile_hotkey_conflict, transform_hotkey_conflict] {
        assert_eq!(check(&defaults["cancel"], &settings, ""), "cancel");
        assert_eq!(check(&defaults["record_toggle"], &settings, ""), "");
        assert_eq!(check("shift+ctrl+f10", &settings, "a"), "Action: Draft");
    }
    let saved = settings.hotkeys.hotkeys.as_mut().unwrap();
    saved.insert("cancel".to_owned(), "f13".to_owned());
    assert_eq!(
        profile_hotkey_conflict(&defaults["cancel"], &settings, ""),
        ""
    );
    assert_eq!(transform_hotkey_conflict("F13", &settings, ""), "cancel");
}
