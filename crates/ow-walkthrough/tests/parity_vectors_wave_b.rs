//! Wave B golden-vector parity tests for `ow-walkthrough`.
//!
//! Replays curated upstream cases from:
//! - `tools/parity/cases/services.walkthrough.styles.py`
//! - `tools/parity/cases/services.walkthrough.storage.py`
//! - `tools/parity/cases/services.walkthrough.session.py`
//! - `tools/parity/cases/services.walkthrough.finish.py`

use std::fs;
use std::path::PathBuf;

use chrono::{DateTime, NaiveDateTime};
use ow_core::{WalkthroughPageSize, WalkthroughSettings};
use ow_walkthrough::document::page_dimensions_pt;
use ow_walkthrough::library::{
    MAX_STYLE_NAME, MAX_STYLES, default_style, delete_style, load_styles, save_style, saved_styles,
    starter_styles, style_for, style_named,
};
use ow_walkthrough::sections::write_pcm16_wav;
use ow_walkthrough::session::{WalkthroughSession, read_draft, recover_session};
use ow_walkthrough::snap::{Color, RgbaImage};
use ow_walkthrough::storage::{
    DRAFT_NAME, DocumentFormat, is_valid_folder_name, is_valid_shot_name, local_file,
    new_capture_folder_naive, new_screenshot_path_naive, publish_files,
};
use serde_json::json;
use tempfile::tempdir;

fn started_fixed() -> DateTime<chrono::FixedOffset> {
    DateTime::parse_from_rfc3339("2026-10-21T14:32:05+00:00").expect("started_at")
}

fn started_naive(iso: &str) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S").expect("naive dt")
}

fn tiny_image() -> RgbaImage {
    RgbaImage::new_solid(4, 4, Color::rgb(32, 64, 96))
}

#[test]
fn walkthrough_styles_golden_vectors_parity() {
    // 1. Default & starter styles when settings are empty or missing.
    let empty = WalkthroughSettings::default();
    assert_eq!(saved_styles(&empty), starter_styles());
    let loaded_default = load_styles(&empty);
    assert_eq!(loaded_default[0].id, default_style().id);
    assert_eq!(loaded_default.len(), 1 + starter_styles().len());

    // Explicit empty list means the user deleted all starter styles (`KEY: []`).
    let explicitly_empty = WalkthroughSettings {
        walkthrough_write_up_styles: Some(Vec::new()),
        ..Default::default()
    };
    assert!(saved_styles(&explicitly_empty).is_empty());
    assert_eq!(load_styles(&explicitly_empty).len(), 1);
    assert_eq!(load_styles(&explicitly_empty)[0].id, "walkthrough");

    // 2. Broken / malformed / duplicate / reserved-id entries (`BROKEN` vector).
    let broken = WalkthroughSettings {
        walkthrough_write_up_styles: Some(vec![
            json!({"id": "a", "name": "Fine", "instructions": "Words."}),
            json!({"id": "a", "name": "Same id", "instructions": "Words."}),
            json!({"id": "walkthrough", "name": "Posing as the default", "instructions": "Words."}),
            json!({"id": "b", "name": "", "instructions": "Words."}),
            json!({"id": "c", "name": "  Spaced  ", "instructions": "  Trimmed words.  "}),
            json!({"id": "d", "name": "No words"}),
            json!({"id": 4, "name": "Number id", "instructions": "Words."}),
            json!({"id": "e", "name": "Blank words", "instructions": " \n "}),
            json!("not a style"),
            json!(null),
            json!(["e", "List", "Words."]),
            json!({"id": " f ", "name": "Spaced id", "instructions": "Words."}),
        ]),
        ..Default::default()
    };
    let cleaned = saved_styles(&broken);
    let ids: Vec<&str> = cleaned.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["a", "c", "f"]);
    assert_eq!(cleaned[1].name, "Spaced");
    assert_eq!(cleaned[1].instructions, "Trimmed words.");

    // 3. Overfull settings (> 30) are capped at `MAX_STYLES = 30`.
    let overfull = WalkthroughSettings {
        walkthrough_write_up_styles: Some(
            (0..35)
                .map(|n| json!({"id": format!("id{n}"), "name": format!("Style {n}"), "instructions": "Words."}))
                .collect(),
        ),
        ..Default::default()
    };
    assert_eq!(saved_styles(&overfull).len(), MAX_STYLES);

    // 4. `style_named` case/whitespace normalization & `style_for` trimmed exact match.
    let styles = load_styles(&empty);
    assert_eq!(
        style_named("Bug report", &styles).map(|s| s.id.as_str()),
        Some("bug-report")
    );
    assert_eq!(
        style_named("  bug REPORT ", &styles).map(|s| s.id.as_str()),
        Some("bug-report")
    );
    assert_eq!(
        style_named("walkthrough", &styles).map(|s| s.id.as_str()),
        Some("walkthrough")
    );
    assert_eq!(
        style_named("STEP-BY-STEP GUIDE", &styles).map(|s| s.id.as_str()),
        Some("step-by-step")
    );
    assert!(style_named("Nope", &styles).is_none());

    let mine = WalkthroughSettings {
        walkthrough_write_up_styles: Some(vec![json!({
            "id": "mine",
            "name": "Release notes",
            "instructions": "Bullets of what changed."
        })]),
        ..Default::default()
    };
    let mine_styles = load_styles(&mine);
    assert_eq!(
        style_for("  Bullets of what changed.  ", &mine_styles).map(|s| s.id.as_str()),
        Some("mine")
    );
    assert!(style_for("bullets of what changed.", &mine_styles).is_none());
    // Blank instructions resolve to the built-in default "walkthrough" style (`services.walkthrough.styles.py`).
    assert_eq!(
        style_for("", &mine_styles).map(|s| s.id.as_str()),
        Some("walkthrough")
    );
    assert_eq!(
        style_for("   ", &mine_styles).map(|s| s.id.as_str()),
        Some("walkthrough")
    );

    // 5. `save_style` validation rules (trimming, length in Unicode chars, reserved name, 30-item cap).
    let mut s = WalkthroughSettings::default();
    let created = save_style(&mut s, "  Release notes ", "  Bullets of what changed. ")
        .expect("save valid style");
    assert_eq!(created.name, "Release notes");
    assert_eq!(created.instructions, "Bullets of what changed.");

    // Replacing by case-insensitive name updates in place without duplicating.
    let updated = save_style(&mut s, "release NOTES", "Shorter bullets.").expect("update by name");
    assert_eq!(updated.id, created.id);
    assert_eq!(updated.instructions, "Shorter bullets.");

    // Reject empty/blank names, blank instructions, > 60 chars, and reserved "walkthrough".
    assert!(save_style(&mut s, "", "Words.").is_err());
    assert!(save_style(&mut s, "   ", "Words.").is_err());
    assert!(save_style(&mut s, &"x".repeat(MAX_STYLE_NAME + 1), "Words.").is_err());
    assert!(save_style(&mut s, "Checklist", "  ").is_err());
    assert!(save_style(&mut s, "walkthrough", "Words.").is_err());
    assert!(save_style(&mut s, " WALKTHROUGH ", "Words.").is_err());

    // Exactly 60 ASCII or 60 multi-byte Unicode codepoints succeeds.
    assert!(save_style(&mut s, &"x".repeat(MAX_STYLE_NAME), "Words.").is_ok());
    assert!(save_style(&mut s, &"é".repeat(MAX_STYLE_NAME), "Words.").is_ok());

    // Full (30 styles): adding a 31st fails, replacing an existing one succeeds.
    let mut full = WalkthroughSettings {
        walkthrough_write_up_styles: Some(
            (0..MAX_STYLES)
                .map(|n| json!({"id": format!("id{n}"), "name": format!("Style {n}"), "instructions": "Words."}))
                .collect(),
        ),
        ..Default::default()
    };
    assert!(save_style(&mut full, "One more", "Words.").is_err());
    let replaced =
        save_style(&mut full, "style 3", "Replacing one still works.").expect("replace while full");
    assert_eq!(replaced.id, "id3");

    // 6. `delete_style`: removes custom/starter styles, never deletes built-in "walkthrough".
    let mut del_s = WalkthroughSettings::default();
    delete_style(&mut del_s, "bug-report");
    assert!(!saved_styles(&del_s).iter().any(|st| st.id == "bug-report"));
    delete_style(&mut del_s, "walkthrough");
    assert_eq!(load_styles(&del_s)[0].id, "walkthrough");
}

#[test]
fn walkthrough_storage_collision_and_publish_golden_vectors_parity() {
    let ts = started_naive("2026-10-21T14:32:05");

    // 1. `new_capture_folder_naive` suffixes collisions (-2, -3, -4...) across both files and dirs.
    let tmp = tempdir().expect("tmp");
    let root = tmp.path().join("captures");
    let f1 = new_capture_folder_naive(&root, ts).expect("f1");
    let f2 = new_capture_folder_naive(&root, ts).expect("f2");
    let f3 = new_capture_folder_naive(&root, ts).expect("f3");
    assert_eq!(f1.file_name().unwrap(), "2026-10-21_14-32-05");
    assert_eq!(f2.file_name().unwrap(), "2026-10-21_14-32-05-2");
    assert_eq!(f3.file_name().unwrap(), "2026-10-21_14-32-05-3");

    // Pre-existing file at base name causes skip to `-2`.
    let root2 = tmp.path().join("captures2");
    fs::create_dir_all(&root2).expect("mkdir");
    fs::write(root2.join("2026-10-21_14-32-05"), "someone else's").expect("file");
    let next = new_capture_folder_naive(&root2, ts).expect("next");
    assert_eq!(next.file_name().unwrap(), "2026-10-21_14-32-05-2");

    // Pre-existing base dir, `-2` file, and `-4` dir yields `-3`, then `-5`, then `-6`.
    let root3 = tmp.path().join("captures3");
    fs::create_dir_all(root3.join("2026-10-21_14-32-05")).expect("d1");
    fs::write(root3.join("2026-10-21_14-32-05-2"), "f").expect("f2");
    fs::create_dir_all(root3.join("2026-10-21_14-32-05-4")).expect("d4");
    let names: Vec<String> = (0..3)
        .map(|_| {
            new_capture_folder_naive(&root3, ts)
                .expect("alloc")
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        names,
        vec![
            "2026-10-21_14-32-05-3",
            "2026-10-21_14-32-05-5",
            "2026-10-21_14-32-05-6"
        ]
    );

    // 2. `new_screenshot_path_naive` with `save_each` true vs false.
    let sroot = tmp.path().join("shots_root");
    let mut saved_names = Vec::new();
    for _ in 0..3 {
        let p = new_screenshot_path_naive(&sroot, ts).expect("shot path");
        fs::write(&p, b"png").expect("save");
        saved_names.push(p.file_name().unwrap().to_string_lossy().into_owned());
    }
    assert_eq!(
        saved_names,
        vec![
            "2026-10-21_14-32-05.png",
            "2026-10-21_14-32-05-2.png",
            "2026-10-21_14-32-05-3.png",
        ]
    );

    // Without saving, repeated calls return the same unclaimed base name.
    let sroot2 = tmp.path().join("shots_nosave");
    let p_a = new_screenshot_path_naive(&sroot2, ts).expect("p_a");
    let p_b = new_screenshot_path_naive(&sroot2, ts).expect("p_b");
    assert_eq!(p_a, p_b);

    // 3. Name validation & `local_file` traversal guards + atomic `publish_files`.
    assert!(is_valid_folder_name("2026-10-21_14-32-05"));
    assert!(is_valid_folder_name("2026-10-21_14-32-05-2"));
    assert!(!is_valid_folder_name("../escape"));
    assert!(is_valid_shot_name("shot-1.png"));
    assert!(!is_valid_shot_name("shot-01.png"));
    assert!(!is_valid_shot_name("shot.jpg"));
    assert!(local_file(&f1, "../escape.md").is_err());

    let stage = tmp.path().join("stage");
    fs::create_dir_all(&stage).expect("stage");
    fs::write(stage.join("walkthrough.md"), "# Published").expect("staged md");
    fs::write(f1.join("obsolete.md"), "old").expect("old");
    publish_files(&stage, &f1, &["walkthrough.md"], &["obsolete.md"]).expect("publish");
    assert!(local_file(&f1, "walkthrough.md").is_ok());
    assert_eq!(
        fs::read_to_string(f1.join("walkthrough.md")).expect("read"),
        "# Published"
    );
    assert!(!f1.join("obsolete.md").exists());
}

#[test]
fn walkthrough_session_storyboard_scripts_golden_vectors_parity() {
    let img = tiny_image();

    // Script 1: 3 shots -> section_at probes across cuts [2.0, 4.0, 6.0].
    {
        let tmp = tempdir().expect("tmp");
        let mut s = WalkthroughSession::with_folder(tmp.path().join("c1"), started_fixed());
        s.start().expect("start");
        assert_eq!(s.add_shot(&img, 2.0).unwrap().unwrap().number, 1);
        assert_eq!(s.add_shot(&img, 4.0).unwrap().unwrap().number, 2);
        assert_eq!(s.add_shot(&img, 6.0).unwrap().unwrap().number, 3);
        let board = s.storyboard();
        assert_eq!(board.cuts_s, vec![2.0, 4.0, 6.0]);
        // 3 shots create 4 storyboard buckets: shot 1, shot 2, shot 3, plus trailing spoken words (section 3).
        assert_eq!(board.sections, vec![vec![0], vec![1], vec![2], vec![3]]);
        assert_eq!(board.section_at(1.0), Some(0));
        assert_eq!(board.section_at(3.0), Some(1));
        assert_eq!(board.section_at(5.0), Some(2));
        assert_eq!(board.section_at(7.0), Some(3));
    }

    // Script 2: Move shot 3 twice backward reorders `sections` (`[3, 1, 2]` placement);
    // out-of-bounds moves return false while `board.shots` retains chronological numbering `[1, 2, 3]`.
    {
        let tmp = tempdir().expect("tmp");
        let mut s = WalkthroughSession::with_folder(tmp.path().join("c2"), started_fixed());
        s.start().expect("start");
        for t in [2.0, 4.0, 6.0] {
            s.add_shot(&img, t).unwrap();
        }
        assert!(s.move_shot(3, -1));
        assert!(s.move_shot(3, -1));
        assert!(!s.move_shot(3, -1)); // already at front
        assert!(!s.move_shot(2, 1)); // already at end
        assert!(!s.move_shot(9, 1)); // missing shot
        let board = s.storyboard();
        let nums: Vec<u32> = board.shots.iter().map(|sh| sh.number).collect();
        assert_eq!(nums, vec![1, 2, 3]);
        assert_eq!(board.sections[0], vec![2]);
    }

    // Script 3: Remove + double-remove + undo + new shot keeps monotonic numbering.
    {
        let tmp = tempdir().expect("tmp");
        let mut s = WalkthroughSession::with_folder(tmp.path().join("c3"), started_fixed());
        s.start().expect("start");
        for t in [2.0, 4.0, 6.0] {
            s.add_shot(&img, t).unwrap();
        }
        assert!(s.remove_shot(2));
        assert_eq!(s.shot_count(), 2);
        assert!(!s.remove_shot(2));
        assert_eq!(s.undo_last(), Some(3));
        assert_eq!(s.add_shot(&img, 8.0).unwrap().unwrap().number, 4);
        assert_eq!(s.shot_count(), 2);
    }

    // Script 4: Close freezes mutations; checkpoint persists `draft.json` & recovers cleanly.
    {
        let tmp = tempdir().expect("tmp");
        let folder: PathBuf = tmp.path().join("c4");
        let mut s = WalkthroughSession::with_folder(folder.clone(), started_fixed());
        s.start().expect("start");
        s.checkpoint_recording("0".repeat(32)).expect("checkpoint");
        s.add_shot(&img, 2.0).unwrap();
        s.hold_note(2.5);
        s.add_shot(&img, 3.0).unwrap();
        s.release_note(3.5);
        s.add_shot(&img, 4.0).unwrap();
        assert!(s.remove_shot(2));
        s.hold_note(5.0);
        s.close();

        // After close, mutations are ignored/rejected.
        assert!(!s.remove_shot(1));
        assert!(!s.move_shot(3, -1));
        assert_eq!(s.undo_last(), None);
        assert!(s.add_shot(&img, 9.0).unwrap().is_none());

        assert!(folder.join(DRAFT_NAME).is_file());
        let draft = read_draft(&folder).expect("read draft");
        assert_eq!(draft.journal_id, "0".repeat(32));
        assert_eq!(draft.shots.len(), 2);

        // Attach recovery audio file so `recover_session` validates and reloads the draft cleanly.
        write_pcm16_wav(&folder.join("audio.wav"), 16_000, 1, &vec![0i16; 16_000])
            .expect("write recovery audio");
        let recovered = recover_session(&folder, false).expect("recover");
        assert_eq!(recovered.shot_count(), 2);
        assert_eq!(recovered.storyboard().notes_s.len(), 2);
    }

    // Script 5: Negative / zero / identical timestamps clamp cleanly without panicking.
    {
        let tmp = tempdir().expect("tmp");
        let mut s = WalkthroughSession::with_folder(tmp.path().join("c5"), started_fixed());
        s.start().expect("start");
        s.add_shot(&img, -3.0).unwrap();
        s.add_shot(&img, 0.0).unwrap();
        s.add_shot(&img, 1.5).unwrap();
        let board = s.storyboard();
        assert_eq!(board.shots.len(), 3);
        assert!(board.shots.iter().all(|sh| sh.kept_at_s >= 0.0));
    }
}

#[test]
fn walkthrough_finish_document_format_and_page_size_parity() {
    // Default settings -> title "Walkthrough", details/about/captions all enabled.
    let defaults = WalkthroughSettings::default();
    let fmt = DocumentFormat::from_settings(&defaults);
    assert_eq!(fmt.title, "Walkthrough");
    assert!(fmt.details);
    assert!(fmt.about);
    assert!(fmt.captions);

    // Custom settings toggling flags & A4 / Letter dimensions (`services.walkthrough.finish.py`).
    let custom = WalkthroughSettings {
        walkthrough_title: "Café — notes".to_owned(),
        walkthrough_show_details: false,
        walkthrough_show_about: false,
        walkthrough_show_captions: false,
        walkthrough_page_size: WalkthroughPageSize::A4,
        ..WalkthroughSettings::default()
    };
    let custom_fmt = DocumentFormat::from_settings(&custom);
    assert_eq!(custom_fmt.title, "Café — notes");
    assert!(!custom_fmt.details);
    assert!(!custom_fmt.about);
    assert!(!custom_fmt.captions);

    // Letter (612x792 pt) vs A4 (595.28x841.89 pt) page dimensions.
    let (lw, lh) = page_dimensions_pt(WalkthroughPageSize::Letter);
    assert!((lw - 612.0).abs() < 0.01 && (lh - 792.0).abs() < 0.01);
    let (aw, ah) = page_dimensions_pt(WalkthroughPageSize::A4);
    assert!((aw - 595.28).abs() < 0.5 && (ah - 841.89).abs() < 0.5);
    let (auto_w, auto_h) = page_dimensions_pt(WalkthroughPageSize::Auto);
    assert!(auto_w > 500.0 && auto_h > 700.0);
}
