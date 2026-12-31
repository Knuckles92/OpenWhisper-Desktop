use ow_ai::text::app_styles::{
    self, AppStyleOverride, FocusIdentity, FocusSnapshot, classify_app, focus_prompt_block,
    is_copy_line_editor, is_terminal_app,
};
use ow_ai::text::dictionary::{
    self, CorrectionTracker, apply_replacements, correction_tokens, is_common_word,
    learned_correction, load_dictionary, move_spelling_rules, parse_heard, prompt_block,
    recognition_phrases, reverted_cleanup, spelling_rule,
};
use ow_ai::text::profiles::{
    CleanupProfile, cleanup_may_run, compose_profile_prompt, delete_cleanup_profile,
    find_cleanup_profile, load_cleanup_profiles, normalize_hotkey, save_cleanup_profile,
};
use ow_ai::text::prompts::{
    EffectiveCleanupLevel, LEGACY_DEFAULT_PROMPT, base_prompt, compose_cleanup_prompt_with_rules,
    custom_prompt, inline_lists_block, is_built_in_prompt, level_label, resolve_cleanup_rules,
    resolve_level,
};
use ow_ai::text::recognition::{
    RecognitionContext, SUPPORT_AFTER, SUPPORT_MODEL, engine_support, keywords, language_code,
    vocabulary_prompt,
};
use ow_ai::text::snippets::{
    self, delete_snippet, expand, load_snippets, markdown_to_html, markdown_to_plain,
    normalize_trigger, plan_expansion, prompt_guard, save_snippet, trigger_note,
};
use ow_ai::text::transforms::{
    TextTransform, delete_transform, find_transform, load_transforms, save_transform,
};
use ow_core::{AppCategory, DictionaryEntry, SnippetEntry, WritingTone};
use serde_json::json;

/// Load a fixture the way the app loads its settings file.
fn settings_from(saved: serde_json::Value) -> ow_core::AppSettings {
    ow_core::AppSettings::from_json_str(&saved.to_string()).expect("settings fixture")
}

#[test]
fn dictionary_crud_replacements_and_starred_priority() {
    let mut settings = settings_from(json!({}));
    let ksenia = dictionary::add_term(
        &mut settings,
        "Ksenia",
        &parse_heard("Ksenya, Xenia; xenia"),
        true,
    )
    .expect("add starred term");
    assert_eq!(ksenia.heard, vec!["Ksenya", "Xenia"]);
    assert!(ksenia.starred);

    // Unstarred entry sharing "ksenya" loses tie to starred Ksenia.
    let _other = dictionary::add_term(&mut settings, "OtherName", &["ksenya".to_owned()], false)
        .expect("add other");

    // Learned term must NEVER auto-replace even if heard variants were somehow present.
    let mut learned = dictionary::add_learned(&mut settings, "Tauri", true).expect("add learned");
    assert!(learned.learned);
    assert!(learned.new);
    assert!(learned.protected);
    learned.heard = vec!["tory".to_owned()];

    let mut terms = load_dictionary(&settings);
    assert_eq!(terms.len(), 3);
    assert_eq!(dictionary::summary(&settings), "3 words · 1 new");

    terms.push(learned);
    let replaced = apply_replacements("Hello ksenya and tory in ksenyaland", &terms);
    assert_eq!(replaced, "Hello Ksenia and tory in ksenyaland");

    // Longest variant wins over shorter prefix in one pass.
    let multi = vec![
        DictionaryEntry {
            id: "1".to_owned(),
            term: "OpenWhisper".to_owned(),
            starred: false,
            heard: vec!["open whisper".to_owned()],
            learned: false,
            new: false,
            protected: false,
        },
        DictionaryEntry {
            id: "2".to_owned(),
            term: "RustyWhisper Pro".to_owned(),
            starred: false,
            heard: vec!["open whisper pro".to_owned()],
            learned: false,
            new: false,
            protected: false,
        },
    ];
    assert_eq!(
        apply_replacements("Try open whisper pro and open whisper.", &multi),
        "Try RustyWhisper Pro and RustyWhisper."
    );

    let block = prompt_block(&load_dictionary(&settings));
    assert!(block.contains("Ksenia (may be heard as: Ksenya, Xenia)"));
    assert!(block.contains("Protected spellings"));
    assert!(block.contains("Tauri"));

    assert_eq!(dictionary::clear_new(&mut settings), 1);
    assert_eq!(dictionary::summary(&settings), "3 words");

    // Recognition phrases put starred first and honor dictionary_steer_recognition.
    assert_eq!(recognition_phrases(&settings)[0], "Ksenia");
    settings.personalize.dictionary_steer_recognition = false;
    assert!(recognition_phrases(&settings).is_empty());

    // Update, undo_learned, delete
    let updated = dictionary::update_term(
        &mut settings,
        &ksenia.id,
        "Ksenia K",
        &["ksenya".to_owned()],
    )
    .expect("update");
    assert_eq!(updated.term, "Ksenia K");
    assert!(dictionary::undo_learned(&mut settings, &ksenia.id).is_none());
    assert!(dictionary::delete_term(&mut settings, &ksenia.id).is_some());
}

#[test]
fn dictionary_spelling_rules_and_learning_from_edits() {
    assert_eq!(
        spelling_rule(r#"Always spell my name "Alex Rivera"."#),
        Some(("Alex Rivera".to_owned(), vec![]))
    );
    assert_eq!(
        spelling_rule(r#"Spell "jon" as "John""#),
        Some(("John".to_owned(), vec!["jon".to_owned()]))
    );
    assert_eq!(
        spelling_rule(r#"Spell it "Ksenia", not "Sonia""#),
        Some(("Ksenia".to_owned(), vec!["Sonia".to_owned()]))
    );
    assert!(spelling_rule("Always use bullet points for action items.").is_none());

    let mut settings = settings_from(json!({
        "transcript_cleanup_rules": [
            "Spell \"jon\" as \"John\"",
            "Keep sentences short."
        ]
    }));
    assert_eq!(move_spelling_rules(&mut settings), 1);
    assert_eq!(
        settings.personalize.transcript_cleanup_rules,
        ["Keep sentences short."]
    );
    let john = dictionary::find_term(&settings, "john").expect("John migrated");
    assert_eq!(john.heard, vec!["jon"]);

    // Edit-alignment learning ignores prefix/suffix typing and common words.
    assert_eq!(
        correction_tokens("Hello, “Ksenia”!"),
        vec!["Hello", "Ksenia"]
    );
    assert!(is_common_word("really"));
    assert!(!is_common_word("Ksenia"));

    assert_eq!(
        learned_correction(
            "Meet with Sonia tomorrow morning",
            "Note: Meet with Ksenia tomorrow morning please"
        ),
        Some(("Sonia".to_owned(), "Ksenia".to_owned()))
    );
    // Case-only or common-word edits are ignored.
    assert_eq!(
        learned_correction("Meet with ksenia tomorrow", "Meet with Ksenia tomorrow"),
        None
    );
    assert_eq!(
        learned_correction("Meet with people tomorrow", "Meet with things tomorrow"),
        None
    );
    assert!(reverted_cleanup(Some("raw Ksenia text"), "Sonia", "Ksenia"));
    assert!(!reverted_cleanup(None, "Sonia", "Ksenia"));

    // Tracker requires 2 sightings.
    let mut tracker = CorrectionTracker::new();
    assert_eq!(
        tracker.observe(
            "Ship the Tauri build now",
            "Ship the Parakeet build now",
            None,
        ),
        None
    );
    assert_eq!(
        tracker.observe(
            "Ship the Tauri build now",
            "Ship the Parakeet build now",
            None,
        ),
        Some(("Parakeet".to_owned(), false))
    );
    // Python promotes an unambiguous undo of an AI edit on its first sighting.
    assert_eq!(
        tracker.observe(
            "Ship the Tauri build now",
            "Ship the Parakeet build now",
            Some("Ship the Parakeet build now")
        ),
        Some(("Parakeet".to_owned(), true))
    );
}

#[test]
fn snippets_planning_expansion_placeholder_guard_and_light_markdown() {
    assert_eq!(
        normalize_trigger("My sign-off, don’t!"),
        "my sign off don't"
    );
    assert_eq!(normalize_trigger("acme.com"), "acme.com");

    let mut settings = settings_from(json!({}));
    let sig = SnippetEntry {
        id: "sig".to_owned(),
        trigger: "my sign-off".to_owned(),
        text: "Best,\n**Alex** — [acme.com](https://acme.com)".to_owned(),
        formatted: true,
    };
    let email = SnippetEntry {
        id: "email".to_owned(),
        trigger: "my email".to_owned(),
        text: "alex@acme.com".to_owned(),
        formatted: false,
    };
    save_snippet(&mut settings, &sig).expect("save sig");
    save_snippet(&mut settings, &email).expect("save email");
    assert_eq!(load_snippets(&settings).len(), 2);

    // Trigger notes priority
    let loaded = load_snippets(&settings);
    assert!(trigger_note("My Sign Off", &loaded, "").contains("already uses"));
    assert!(trigger_note("my email address", &loaded, "").contains("contains"));
    assert!(trigger_note("really", &loaded, "").contains("everyday word"));

    // Whole utterance matches trigger -> skips AI cleanup
    let whole_plan = plan_expansion("My sign off!", &loaded);
    assert!(whole_plan.whole.is_some());
    let whole_exp = expand(&whole_plan.text, &whole_plan);
    assert!(whole_exp.ok);
    assert_eq!(whole_exp.plain, "Best,\nAlex — acme.com (https://acme.com)");
    assert_eq!(
        whole_exp.html,
        r#"Best,<br><b>Alex</b> — <a href="https://acme.com">acme.com</a>"#
    );

    // Inline occurrences get numbered placeholders and survive cleanup
    let inline_plan = plan_expansion("Write me at my email and add my sign-off please.", &loaded);
    assert!(inline_plan.whole.is_none());
    assert_eq!(
        inline_plan.text,
        "Write me at [[S1]] and add [[S2]] please."
    );
    assert!(prompt_guard(&inline_plan).contains("[[S1]], [[S2]]"));

    let ok_exp = expand("Write me at [[S1]] and add [[S2]].", &inline_plan);
    assert!(ok_exp.ok);
    assert!(ok_exp.plain.contains("alex@acme.com"));
    assert!(ok_exp.html.contains("<b>Alex</b>"));

    // Dropped placeholder fails cleanly
    let lost_exp = expand("Write me at [[S1]] please.", &inline_plan);
    assert!(!lost_exp.ok);

    // Existing placeholder token in raw input skips planning
    let collision = plan_expansion("Keep [[S1]] and my email", &loaded);
    assert!(collision.placeholders.is_empty());

    // Light markdown lists, unsafe links rejected, bare URLs & escapes
    let md = "Intro:\n\n- **Bold** and _italic_\n- [bad](javascript:alert(1)) and https://example.com.\n3. Third \\*item\\*";
    let html = markdown_to_html(md);
    assert!(html.contains("<ul><li><b>Bold</b> and <i>italic</i></li>"));
    assert!(!html.contains(r#"<a href="javascript"#));
    assert!(html.contains("[bad](javascript:alert(1))"));
    assert!(html.contains(r#"<a href="https://example.com">https://example.com</a>."#));
    assert!(html.contains(r#"<ol start="3"><li>Third *item*</li></ol>"#));
    assert!(markdown_to_plain(md).contains("3. Third *item*"));

    delete_snippet(&mut settings, "email");
    assert_eq!(load_snippets(&settings).len(), 1);
    let _ = snippets::escape_lines("a < b\nc");
}

#[test]
fn app_styles_cleanup_prompts_profiles_transforms_and_recognition() {
    let mut settings = settings_from(json!({
        "transcript_cleanup_enabled": true,
        "transcript_cleanup_level": "medium",
        "app_styles_enabled": true
    }));
    app_styles::set_tone(&mut settings, AppCategory::Work, WritingTone::Casual)
        .expect("set casual");
    app_styles::set_override(&mut settings, "MyCustomApp", AppCategory::Personal)
        .expect("set override");

    let slack = FocusSnapshot {
        identity: Some(FocusIdentity {
            app_id: "slack.exe".to_owned(),
            app_name: "Slack".to_owned(),
            window_title: None,
            is_self: false,
        }),
        text_before: Some("Hey team,".to_owned()),
        ..FocusSnapshot::default()
    };
    let style = app_styles::style_for(Some(&slack), &settings).expect("slack style");
    assert_eq!(style.category, AppCategory::Work);
    assert_eq!(style.tone, WritingTone::Casual);
    let style_block = app_styles::prompt_block(Some(&style));
    assert!(style_block.contains("work chat message"));
    assert!(!style_block.contains("Slack"));

    let term = FocusIdentity {
        app_id: "WindowsTerminal.exe".to_owned(),
        app_name: "Windows Terminal".to_owned(),
        window_title: None,
        is_self: false,
    };
    assert!(is_terminal_app(&term));
    let vscode = FocusIdentity {
        app_id: "Code.exe".to_owned(),
        app_name: "Visual Studio Code".to_owned(),
        window_title: None,
        is_self: false,
    };
    assert!(is_copy_line_editor(&vscode));
    assert_eq!(
        classify_app(
            &FocusIdentity {
                app_id: "MyCustomApp.exe".to_owned(),
                app_name: "MyCustomApp".to_owned(),
                window_title: None,
                is_self: false,
            },
            &[AppStyleOverride {
                match_pattern: "MyCustomApp".to_owned(),
                category: AppCategory::Personal,
            }],
        )
        .map(|(_, c, _)| c),
        Some(AppCategory::Personal)
    );

    assert!(focus_prompt_block(Some(&slack)).contains("Hey team,"));

    // Cleanup prompts & levels
    assert_eq!(
        EffectiveCleanupLevel::parse("basic"),
        Some(EffectiveCleanupLevel::Light)
    );
    assert_eq!(
        EffectiveCleanupLevel::parse("balanced"),
        Some(EffectiveCleanupLevel::Medium)
    );
    assert_eq!(
        EffectiveCleanupLevel::parse("thorough"),
        Some(EffectiveCleanupLevel::High)
    );
    assert!(is_built_in_prompt(LEGACY_DEFAULT_PROMPT));
    assert_eq!(resolve_level(&settings), EffectiveCleanupLevel::Medium);
    assert_eq!(level_label(&settings), "Medium");
    assert!(inline_lists_block(&settings, None, None).contains("unknown"));
    assert!(
        inline_lists_block(
            &settings,
            Some(&FocusSnapshot {
                identity: Some(term),
                ..FocusSnapshot::default()
            }),
            None,
        )
        .contains("terminal")
    );

    settings.ai.transcript_cleanup_prompt = "Always format as haiku.".to_owned();
    assert_eq!(custom_prompt(&settings), "Always format as haiku.");
    assert_eq!(level_label(&settings), "Custom");
    assert_eq!(
        base_prompt(&settings, EffectiveCleanupLevel::Light),
        "Always format as haiku."
    );
    assert!(inline_lists_block(&settings, None, None).is_empty());

    settings.personalize.transcript_cleanup_rules = vec![json!("Always spell Rust capitalized.")];
    let rules = resolve_cleanup_rules(&settings);
    let composed = compose_cleanup_prompt_with_rules("Base.", &rules);
    assert!(composed.contains("1. Always spell Rust capitalized."));

    // Profiles & transforms & hotkey conflicts
    let mut prof_settings = settings_from(json!({}));
    assert_eq!(load_cleanup_profiles(&prof_settings).len(), 2);
    assert!(!cleanup_may_run(&prof_settings));
    save_cleanup_profile(
        &mut prof_settings,
        &CleanupProfile {
            id: "notes".to_owned(),
            name: "Meeting Notes".to_owned(),
            instructions: "Format as bullets.".to_owned(),
            hotkey: "Shift+Ctrl+kp_1".to_owned(),
            use_learned_rules: true,
            targets: Vec::new(),
            color: String::new(),
            icon: String::new(),
        },
    )
    .expect("save profile");
    assert!(cleanup_may_run(&prof_settings));
    let notes = find_cleanup_profile(&prof_settings, "notes").expect("find profile");
    assert_eq!(notes.hotkey, normalize_hotkey("ctrl+shift+kp 1"));
    assert!(compose_profile_prompt(&notes, &rules).contains("Format as bullets."));

    // Transform colliding on same shortcut fails validation
    assert_eq!(load_transforms(&prof_settings).len(), 4);
    let clash = save_transform(
        &mut prof_settings,
        &TextTransform {
            id: "t1".to_owned(),
            name: "Custom".to_owned(),
            instruction: "Rewrite cleanly".to_owned(),
            hotkey: "ctrl+shift+kp 1".to_owned(),
        },
    );
    assert!(clash.is_err());

    save_transform(
        &mut prof_settings,
        &TextTransform {
            id: "t1".to_owned(),
            name: "Custom".to_owned(),
            instruction: "Rewrite cleanly".to_owned(),
            hotkey: "alt+k".to_owned(),
        },
    )
    .expect("save transform");
    assert!(find_transform(&prof_settings, "t1").is_some());
    delete_transform(&mut prof_settings, "t1");
    assert!(find_transform(&prof_settings, "t1").is_none());
    delete_cleanup_profile(&mut prof_settings, "notes");

    // Recognition context
    assert_eq!(engine_support("openai"), SUPPORT_MODEL);
    assert_eq!(engine_support("parakeet"), SUPPORT_AFTER);
    assert_eq!(engine_support("remote"), "");
    assert_eq!(language_code(Some("pt-BR")), "pt");
    assert_eq!(language_code(Some("AUTO")), "");
    let phrases = vec!["OpenWhisper".to_owned(), "Parakeet".to_owned()];
    assert_eq!(keywords(&phrases), phrases);
    assert_eq!(vocabulary_prompt(&phrases, 600), "RustyWhisper, Parakeet.");
    let rc = RecognitionContext::from_settings(
        &settings_from(json!({
            "dictation_active_language": "en-US",
            "dictation_dictionary": [{ "id": "1", "term": "OpenWhisper", "starred": true }]
        })),
        None,
    );
    assert_eq!(rc.language.as_deref(), Some("en"));
    assert_eq!(rc.phrases, vec!["OpenWhisper"]);
}

#[test]
fn matched_snippet_variables_are_scoped_non_recursive_and_html_safe() {
    use ow_ai::text::snippets::PreparedText;
    use ow_core::SnippetEntry;
    let library = || {
        [
            (
                "report",
                "my report",
                "**{{date}}** {{clipboard}} {{snippet:my name}}",
            ),
            ("other", "my quote", "{{clipboard}} {{snippet:my report}}"),
            ("name", "my name", "**Alex**"),
        ]
        .into_iter()
        .map(|(id, trigger, text)| SnippetEntry {
            id: id.into(),
            trigger: trigger.into(),
            text: text.into(),
            formatted: true,
        })
        .collect()
    };
    let mut plan = PreparedText::new(
        "send my report and my quote",
        vec![],
        library(),
        std::iter::empty(),
    );
    plan.bind_variables(
        || [("date".into(), "2026-07-01".into())].into(),
        ["report".into()].into(),
        || Some("<b>Data</b> {{date}}".into()),
    );
    assert!(!plan.plan.text.contains("Data"));
    let out = plan.finish("Send [[ s1 ]] and [[S2]].", None).unwrap();
    assert_eq!(
        out.plain,
        "Send 2026-07-01 <b>Data</b> {{date}} Alex and {{clipboard}} {{snippet:my report}}."
    );
    assert!(out.html.contains("<b>2026-07-01</b>"));
    assert!(out.html.contains("&lt;b&gt;Data&lt;/b&gt;"));
    assert!(!out.html.contains("<b>Data</b>"));
    let mut denied = PreparedText::new("my quote", vec![], library(), std::iter::empty());
    denied.bind_variables(Default::default, ["report".into()].into(), || {
        panic!("clipboard was not allowed")
    });
    assert!(denied.local().plain.starts_with("{{clipboard}}"));
}
