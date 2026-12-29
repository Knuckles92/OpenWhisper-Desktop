mod common;
use ow_core::catalog::{self, component_id::ONNXRUNTIME_CPU};
use ow_core::download_profiles::LinkKind;
use ow_platform::components::{COMPONENT_MANIFEST_FILE, ComponentManifest, INSTALLED_SENTINEL};
use std::fs;

#[test]
fn profiles_match_real_local_catalog_and_only_bundled_links_open() {
    let h = common::build_harness(vec![]);
    let ctrl = &h.controller;
    let profiles = ctrl.download_profiles();
    for item in ctrl.list_components() {
        let profile = profiles.iter().find(|p| p.id == item.id).unwrap();
        assert!(!profile.facts.is_empty());
        assert!(!profile.links.is_empty());
    }
    assert!(h.links.opened_urls().is_empty());
    assert!(
        ctrl.open_download_link("https://example.org", LinkKind::Origin)
            .is_err()
    );
    assert!(
        ctrl.open_download_link("custom-any", LinkKind::Repository)
            .is_err()
    );
    ctrl.open_download_link("qwen-1.7b", LinkKind::License)
        .unwrap();
    ctrl.open_download_link("base", LinkKind::Origin).unwrap();
    let opened = h.links.opened_urls();
    assert_eq!(opened.len(), 2);
    assert!(
        opened[0].starts_with("https://huggingface.co/handy-computer/Qwen3-ASR-1.7B-gguf/blob/")
    );
    assert!(opened[0].ends_with("/LICENSE"));
    assert_eq!(opened[1], "https://huggingface.co/openai/whisper-base");
    h.links.set_failure(Some(opened[0].clone()));
    assert!(
        ctrl.open_download_link("qwen-1.7b", LinkKind::License)
            .is_err()
    );
}

#[test]
fn runtime_inventory_tracks_manifest_compatibility_damage_update_and_staged_changes() {
    let h = common::build_harness(vec![]);
    let ctrl = &h.controller;
    let Some(entry) = catalog::PlatformTag::current()
        .and_then(|p| catalog::find_component_entry(ONNXRUNTIME_CPU, p))
    else {
        return;
    };
    let row = || {
        ctrl.list_components()
            .into_iter()
            .find(|c| c.id == ONNXRUNTIME_CPU)
            .unwrap()
    };
    let root = &ctrl.paths().runtimes_dir;
    let listed_in_diagnostics = || {
        ctrl.get_diagnostics()
            .installed_components
            .iter()
            .any(|id| id == ONNXRUNTIME_CPU)
    };
    let dir = root.join(ONNXRUNTIME_CPU);
    let library = dir.join(ow_engine::runtime::onnxruntime_library_name());
    let file = dir.join(COMPONENT_MANIFEST_FILE);
    let sentinel = dir.join(INSTALLED_SENTINEL);
    let mut manifest = ComponentManifest {
        component_id: entry.component_id.into(),
        version: entry.version.into(),
        platform: entry.platform.as_str().into(),
        component_api: entry.component_api,
        archive_sha256: None,
    };
    assert_eq!(row().status, "available");
    assert!(!listed_in_diagnostics());
    assert_eq!(row().size_bytes, entry.download_bytes());
    fs::create_dir_all(&dir).unwrap();
    fs::write(&library, b"fake runtime, never executed").unwrap();
    assert_eq!(row().status, "external");
    assert!(listed_in_diagnostics());
    assert!(!ctrl.remove_component(ONNXRUNTIME_CPU).removed);
    assert!(library.exists());
    fs::write(&sentinel, entry.version).unwrap();
    assert_eq!(row().status, "broken");
    assert!(!listed_in_diagnostics());
    fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert_eq!(row().status, "installed");
    assert!(listed_in_diagnostics());
    assert_eq!(row().size_bytes, entry.install_bytes);
    manifest.version = "previous release".into();
    fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert_eq!(row().status, "update_available");
    assert!(listed_in_diagnostics());
    manifest.component_api += 1;
    fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert_eq!(row().status, "incompatible");
    assert!(!listed_in_diagnostics());
    manifest.component_api -= 1;
    fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
    fs::remove_file(&library).unwrap();
    assert_eq!(row().status, "broken");
    let pending = root.join(".pending").join(ONNXRUNTIME_CPU);
    fs::create_dir_all(&pending).unwrap();
    fs::write(pending.join(INSTALLED_SENTINEL), entry.version).unwrap();
    assert_eq!(row().status, "staged");
    assert!(!listed_in_diagnostics());
    assert_eq!(ctrl.get_diagnostics().staged_restarts_pending, 1);
    assert!(row().restart_required);
    assert!(!ctrl.remove_component(ONNXRUNTIME_CPU).removed);
    assert!(file.exists());
    fs::write(
        root.join(".pending")
            .join(format!("{ONNXRUNTIME_CPU}.remove")),
        b"remove",
    )
    .unwrap();
    assert_eq!(row().status, "pending_removal");
    assert!(!listed_in_diagnostics());
    assert_eq!(ctrl.get_diagnostics().staged_restarts_pending, 1);
}
