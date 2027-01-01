//! Tests for storage, manifest persistence, library review/search/retention/styles,
//! AI write-up versioning, and structural verification of Markdown, PDF, and OOXML DOCX exports.

use chrono::{FixedOffset, NaiveDate, TimeZone};
use ow_core::{WalkthroughPageSize, WalkthroughSettings};
use ow_walkthrough::{
    Color, DEFAULT_INSTRUCTIONS, DocumentFormat, FakeWalkthroughWriteUpPort, Look, MANIFEST_NAME,
    Note, ORIGINAL_MANIFEST_NAME, ReviewEdit, RgbaImage, Section, Walkthrough, WalkthroughSession,
    WriteUpOptions, build_documents, delete_entry, delete_style, earlier_write_ups,
    escape_block_markers, expired_entries, join_write_up, load_document, load_result, load_styles,
    local_file, new_capture_folder_naive, new_screenshot_path_naive, parse_document_text,
    parse_ref_number, prune, publish_files, read_json_value, render_docx_bytes, render_markdown,
    render_markdown_docx_bytes, render_markdown_pdf_bytes, render_pdf_bytes, resolve_folder,
    retention_days, retry_write_up, run_write_up, save_review, save_style, save_write_up,
    search_library, set_retention, split_look, starter_styles, style_for, style_named,
    write_manifest, write_up_parts, write_up_shot, write_up_versions,
};
use quick_xml::Reader as XmlReader;
use quick_xml::events::Event as XmlEvent;
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;
use tempfile::tempdir;
use zip::ZipArchive;

fn sample_time() -> chrono::DateTime<FixedOffset> {
    FixedOffset::east_opt(-5 * 3600)
        .unwrap()
        .with_ymd_and_hms(2026, 10, 20, 14, 32, 5)
        .unwrap()
}

fn make_png_file(path: &Path, w: u32, h: u32, color: Color) {
    RgbaImage::new_solid(w, h, color).save_png(path).unwrap();
}

/// Structurally verify a generated PDF byte buffer:
/// - `%PDF-1.4` header and `%%EOF` trailer
/// - `startxref` points to `xref`
/// - Every `n` entry in the xref table points to the exact `<obj_id> 0 obj` offset
/// - `/Count <expected_pages>` in the Pages dictionary
/// - `/Subtype /Image` XObject count matches `expected_images`
fn assert_valid_pdf_structure(bytes: &[u8], expected_pages: usize, expected_images: usize) {
    assert!(bytes.starts_with(b"%PDF-1.4\n"), "missing %PDF-1.4 header");
    let text = String::from_utf8_lossy(bytes);
    assert!(text.trim_end().ends_with("%%EOF"), "missing %%EOF trailer");

    // Extract startxref byte offset from the pure-ASCII tail of `bytes`
    let tail_start = bytes.len().saturating_sub(256);
    let tail = std::str::from_utf8(&bytes[tail_start..]).expect("PDF tail is valid UTF-8");
    let startxref_rel = tail.rfind("startxref\n").expect("missing startxref");
    let after_startxref = &tail[startxref_rel + "startxref\n".len()..];
    let xref_offset: usize = after_startxref
        .lines()
        .next()
        .expect("missing xref offset line")
        .trim()
        .parse()
        .expect("invalid xref offset integer");
    assert!(
        bytes[xref_offset..].starts_with(b"xref\n"),
        "startxref offset {xref_offset} does not point to xref"
    );

    // Validate every active xref entry offset points to `<id> 0 obj` in raw `bytes`
    let xref_section =
        std::str::from_utf8(&bytes[xref_offset..]).expect("PDF xref section is valid UTF-8");
    let mut lines = xref_section.lines();
    assert_eq!(lines.next(), Some("xref"));
    let range_line = lines.next().expect("missing xref count line");
    let count: usize = range_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut obj_id = 0usize;
    for line in lines {
        if line.starts_with("trailer") {
            break;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(parts.len(), 3, "malformed xref row: {line}");
        if parts[2] == "n" {
            let off: usize = parts[0].parse().unwrap();
            let expected_prefix = format!("{obj_id} 0 obj");
            assert!(
                bytes[off..].starts_with(expected_prefix.as_bytes()),
                "xref offset {off} for obj {obj_id} did not start with `{expected_prefix}`"
            );
        }
        obj_id += 1;
    }
    assert_eq!(obj_id, count);

    assert!(
        text.contains(&format!("/Count {expected_pages}")),
        "expected /Count {expected_pages} in Pages dict"
    );
    let image_objs = text.matches("/Subtype /Image").count();
    assert_eq!(
        image_objs, expected_images,
        "expected {expected_images} embedded PDF image XObjects"
    );
    assert!(text.contains("/Creator (RustyWhisper)"));
}

/// Structurally verify a generated `.docx` ZIP archive:
/// - All required OOXML parts exist
/// - Every XML entry parses cleanly with `quick-xml` (no unescaped `<`, `&`, etc.)
/// - Every `word/media/imageN.png` decodes as a valid PNG
fn assert_valid_docx_archive(bytes: &[u8], expected_images: usize) -> String {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).expect("valid ZIP archive");

    let required = [
        "[Content_Types].xml",
        "_rels/.rels",
        "docProps/core.xml",
        "docProps/app.xml",
        "word/styles.xml",
        "word/document.xml",
        "word/_rels/document.xml.rels",
    ];
    for name in required {
        let mut entry = archive
            .by_name(name)
            .unwrap_or_else(|_| panic!("missing required DOCX part: {name}"));
        let mut xml = String::new();
        entry.read_to_string(&mut xml).unwrap();
        assert_well_formed_xml(name, &xml);
    }

    for idx in 1..=expected_images {
        let media = format!("word/media/image{idx}.png");
        let mut entry = archive
            .by_name(&media)
            .unwrap_or_else(|_| panic!("missing embedded image {media}"));
        let mut png_data = Vec::new();
        entry.read_to_end(&mut png_data).unwrap();
        let img = RgbaImage::from_png_bytes(&png_data).expect("valid embedded PNG");
        assert!(img.width > 0 && img.height > 0);
    }

    let mut core_xml = String::new();
    archive
        .by_name("docProps/core.xml")
        .unwrap()
        .read_to_string(&mut core_xml)
        .unwrap();
    assert!(core_xml.contains("Made by RustyWhisper"));

    let mut doc_xml = String::new();
    archive
        .by_name("word/document.xml")
        .unwrap()
        .read_to_string(&mut doc_xml)
        .unwrap();
    doc_xml
}

fn assert_well_formed_xml(name: &str, xml: &str) {
    let mut reader = XmlReader::from_str(xml);
    reader.config_mut().check_end_names = true;
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(XmlEvent::Eof) => break,
            Ok(_) => {}
            Err(err) => panic!("malformed XML in {name}: {err}\n{xml}"),
        }
        buf.clear();
    }
}

#[test]
fn storage_folder_collisions_safety_checks_and_rollback() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("captures");
    let dt = NaiveDate::from_ymd_opt(2026, 10, 21)
        .unwrap()
        .and_hms_opt(14, 32, 5)
        .unwrap();

    let f1 = new_capture_folder_naive(&root, dt).unwrap();
    let f2 = new_capture_folder_naive(&root, dt).unwrap();
    let f3 = new_capture_folder_naive(&root, dt).unwrap();
    assert_eq!(f1.file_name().unwrap(), "2026-10-21_14-32-05");
    assert_eq!(f2.file_name().unwrap(), "2026-10-21_14-32-05-2");
    assert_eq!(f3.file_name().unwrap(), "2026-10-21_14-32-05-3");

    // Unsaved screenshot path is re-offered; once saved, next call gets -2.png
    let sp1 = new_screenshot_path_naive(&root, dt).unwrap();
    let sp1_again = new_screenshot_path_naive(&root, dt).unwrap();
    assert_eq!(sp1, sp1_again);
    fs::write(&sp1, b"png").unwrap();
    let sp2 = new_screenshot_path_naive(&root, dt).unwrap();
    assert_eq!(sp2.file_name().unwrap(), "2026-10-21_14-32-05-2.png");

    // Path traversal refused
    assert!(local_file(&f1, "../escape.json").is_err());
    assert!(local_file(&f1, "sub/file.json").is_err());

    // Oversized JSON (> 8 MiB) refused
    let big = f1.join("big.json");
    fs::write(&big, vec![b' '; 8 * 1024 * 1024 + 1]).unwrap();
    assert!(read_json_value(&big).is_err());

    // publish_files rolls back already-replaced files when a later file is missing in stage
    let target = f2.join("a.txt");
    fs::write(&target, "original").unwrap();
    let stage = f2.join(".stage");
    fs::create_dir_all(&stage).unwrap();
    fs::write(stage.join("a.txt"), "replaced").unwrap();
    // "missing.txt" does not exist in stage -> publish fails and restores "original"
    assert!(publish_files(&stage, &f2, &["a.txt", "missing.txt"], &[]).is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "original");
}

#[test]
fn multilingual_walkthrough_pdfs_preserve_searchable_text_on_each_page() {
    let folder = tempdir().unwrap();
    let title = "Настройки · 設定";
    let body = "Отправить отчёт и закрыть окно";
    let cjk = "選擇檔案並按下儲存";
    let arabic = "مرحبا بالعالم";
    let code = "echo Καλημέρα";
    let repeated = (1..=75)
        .map(|n| format!("Шаг {n}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let shot = folder.path().join("capture.png");
    make_png_file(&shot, 72, 32, Color::rgb(25, 140, 215));
    let mut first = Section::new(body, Some(shot), Some(2.0));
    first.caption = Some("Пример".into());
    let wt = Walkthrough {
        started_at: sample_time(),
        duration_s: 30.0,
        number: None,
        title: Some(title.into()),
        sections: vec![
            first,
            Section::new(format!("{cjk}\n\n{arabic}\n\n{repeated}"), None, None),
        ],
    };
    let format = DocumentFormat {
        step_numbers: true,
        ..DocumentFormat::default()
    };
    let raw = render_pdf_bytes(&wt, WalkthroughPageSize::Letter, &format).unwrap();
    let md = format!(
        "# {title}\n\n{body}\n\n{cjk}\n\n{arabic}\n\n![Пример](capture.png)\n\n```\n{code}\n```\n\n{repeated}"
    );
    let generated = render_markdown_pdf_bytes(
        &md,
        folder.path(),
        title,
        WalkthroughPageSize::A4,
        &Look::default(),
    )
    .unwrap();
    for (name, (pdf, report), extra) in [
        ("walkthrough.pdf", raw, "Step 1 — Пример"),
        ("write-up.pdf", generated, code),
    ] {
        assert_eq!(report.embedded_images, 1);
        assert!(report.page_count > 1);
        assert_valid_pdf_structure(&pdf, report.page_count, 1);
        let source = String::from_utf8_lossy(&pdf);
        assert!(source.contains("/Subtype /Type3"));
        assert!(source.contains("/ToUnicode "));
        assert!(source.contains("> <041E>")); // Cyrillic capital O
        assert!(source.contains("> <9078>")); // 選
        for line in [title, body, cjk, arabic, extra, "Шаг 1", "Шаг 75"] {
            let span = format!(
                "/ActualText {} >> BDC",
                ow_walkthrough::encode_pdf_metadata_string(line)
            );
            assert_eq!(source.matches(&span).count(), 1, "{name}: {line}");
        }
        // Repetition adds short references to shared outlines, never entire
        // system fonts or a bitmap of each line.
        assert!(pdf.len() < 250_000, "{name}: {} bytes", pdf.len());
        if let Some(path) = std::env::var_os("OW_WALKTHROUGH_PDF_FIXTURES") {
            fs::create_dir_all(&path).unwrap();
            fs::write(Path::new(&path).join(name), pdf).unwrap();
        }
    }
}

#[test]
fn multilingual_walkthrough_pdf_wraps_without_losing_unspaced_characters() {
    let folder = tempdir().unwrap();
    let mut characters: String = (0x4e00..0x4e80).filter_map(char::from_u32).collect();
    characters.push('🙂');
    let (pdf, report) = render_markdown_pdf_bytes(
        &characters,
        folder.path(),
        "Guide",
        WalkthroughPageSize::A4,
        &Look::default(),
    )
    .unwrap();
    assert_valid_pdf_structure(&pdf, report.page_count, 0);
    let source = String::from_utf8_lossy(&pdf);
    assert!(source.contains("/U1 ")); // second font after 100 distinct characters
    assert!(source.contains("> <D83DDE42>")); // supplementary character in ToUnicode
    let lines: Vec<_> = source
        .lines()
        .filter_map(|s| {
            s.strip_prefix("/Span << /ActualText <FEFF")?
                .strip_suffix("> >> BDC")
        })
        .collect();
    assert!(lines.len() > 1);
    assert_eq!(
        format!("<FEFF{}>", lines.concat()),
        ow_walkthrough::encode_pdf_metadata_string(&characters)
    );
}

#[test]
fn markdown_pdf_and_docx_export_with_special_xml_chars_and_pagination() {
    let tmp = tempdir().unwrap();
    let folder = tmp.path().join("2026-10-20_14-32-05");
    fs::create_dir_all(&folder).unwrap();

    let shot1 = folder.join("shot-1.png");
    let shot2 = folder.join("shot-2.png");
    let shot3 = folder.join("shot-3.png");
    make_png_file(&shot1, 640, 480, Color::rgb(60, 120, 200));
    make_png_file(&shot2, 640, 480, Color::rgb(200, 100, 50));
    make_png_file(&shot3, 640, 480, Color::rgb(50, 180, 100));

    let wt = Walkthrough {
        started_at: sample_time(),
        duration_s: 136.0,
        number: Some(1),
        title: Some("Deploy & Verify <Prod> \"v2\"".into()),
        sections: vec![
            Section {
                text: "# Not a heading\n1. First open the settings & check <API> keys.".into(),
                shot: Some(shot1.clone()),
                kept_at_s: Some(12.0),
                omitted: None,
                notes: vec!["Highlight the token field".into()],
                caption: Some("Settings & <Tokens>".into()),
            },
            Section {
                text: "Next, trigger the build pipeline and inspect the green checkmark.".into(),
                shot: Some(shot2.clone()),
                kept_at_s: Some(72.0),
                omitted: None,
                notes: vec![],
                caption: None,
            },
            Section {
                text: "Confirm the release banner appears on the dashboard.".into(),
                shot: Some(shot3.clone()),
                kept_at_s: Some(120.0),
                omitted: None,
                notes: vec![],
                caption: None,
            },
            Section::new("That's everything — all done!", None, None),
        ],
    };

    // Manifest round-trip
    write_manifest(&wt, &folder).unwrap();
    let loaded = load_document(&folder).unwrap();
    assert_eq!(loaded.number, Some(1));
    assert_eq!(
        loaded.title.as_deref(),
        Some("Deploy & Verify <Prod> \"v2\"")
    );
    assert_eq!(
        loaded.sections[0].caption.as_deref(),
        Some("Settings & <Tokens>")
    );
    assert_eq!(loaded.sections[0].notes, vec!["Highlight the token field"]);

    // Markdown export with relative links, block-marker escaping, and optional step numbers
    let format = DocumentFormat {
        step_numbers: true,
        ..DocumentFormat::default()
    };
    let md = render_markdown(&wt, &folder, false, &format);
    assert!(md.starts_with("# Deploy & Verify <Prod> \"v2\"\n"));
    assert!(md.contains("## Step 1"));
    assert!(md.contains("\\# Not a heading"));
    assert!(md.contains("1\\. First open the settings"));
    assert!(md.contains("![Settings & <Tokens> (0:12)](shot-1.png)"));
    assert!(md.contains("![Screenshot 2 (1:12)](shot-2.png)"));
    assert_eq!(
        escape_block_markers("- bullet\n> quote"),
        "\\- bullet\n\\> quote"
    );

    // Native PDF export — 3 tall screenshots paginate across >= 2 pages
    let (pdf_bytes, report) = render_pdf_bytes(&wt, WalkthroughPageSize::Letter, &format).unwrap();
    assert!(
        report.page_count >= 2,
        "expected multi-page PDF, got {}",
        report.page_count
    );
    assert_eq!(report.embedded_images, 3);
    assert_eq!((report.page_width_pt, report.page_height_pt), (612, 792));
    assert_valid_pdf_structure(&pdf_bytes, report.page_count, 3);
    assert!(!String::from_utf8_lossy(&pdf_bytes).contains("/Subtype /Type3"));

    // A4 page size check
    let (a4_bytes, a4_report) = render_pdf_bytes(&wt, WalkthroughPageSize::A4, &format).unwrap();
    assert_eq!(
        (a4_report.page_width_pt, a4_report.page_height_pt),
        (595, 842)
    );
    assert_valid_pdf_structure(&a4_bytes, a4_report.page_count, 3);

    // Native OOXML DOCX export — valid ZIP + well-formed XML despite `< > & "` chars + 3 PNGs
    let docx_bytes = render_docx_bytes(&wt, WalkthroughPageSize::Letter, &format).unwrap();
    let doc_xml = assert_valid_docx_archive(&docx_bytes, 3);
    assert!(doc_xml.contains("Deploy &amp; Verify &lt;Prod&gt; &quot;v2&quot;"));
    assert!(doc_xml.contains("w:keepNext"));
    assert!(doc_xml.contains("r:embed=\"rId2\""));
    assert!(doc_xml.contains("r:embed=\"rId3\""));
    assert!(doc_xml.contains("r:embed=\"rId4\""));

    // Arbitrary Markdown write-up -> PDF & DOCX
    let write_up_md = "# Release Checklist\n\n- Verify config\n- Deploy\n\n```sh\ncargo test\n```\n\n> Ship it!\n\n![Dashboard](shot-1.png)\n";
    let look = Look {
        text_color: "#222222".into(),
        heading_color: "purple".into(),
        font: "Georgia".into(),
    };
    let (wu_pdf, wu_report) = render_markdown_pdf_bytes(
        write_up_md,
        &folder,
        "Release Checklist",
        WalkthroughPageSize::Letter,
        &look,
    )
    .unwrap();
    assert_valid_pdf_structure(&wu_pdf, wu_report.page_count, 1);

    let wu_docx = render_markdown_docx_bytes(
        write_up_md,
        &folder,
        "Release Checklist",
        WalkthroughPageSize::Letter,
        &look,
    )
    .unwrap();
    let wu_doc_xml = assert_valid_docx_archive(&wu_docx, 1);
    assert!(wu_doc_xml.contains("Release Checklist"));
    assert!(wu_doc_xml.contains("cargo test"));
}

#[test]
fn writeup_rows_match_the_shared_storyboard_examples() {
    #[derive(serde::Deserialize)]
    struct Example {
        source: String,
        parts: Vec<(String, String)>,
        order: Vec<usize>,
        joined: String,
    }
    // Also exercised in ui/src/__tests__/writeupRows.test.ts. The Python
    // library cuts after each standalone image and preserves its exact line.
    let cases: Vec<Example> =
        serde_json::from_str(include_str!("fixtures/writeup_rows.json")).unwrap();
    for case in cases {
        let parts = write_up_parts(&case.source);
        assert_eq!(parts, case.parts);
        let moved: Vec<_> = case.order.into_iter().map(|i| parts[i].clone()).collect();
        assert_eq!(join_write_up(&moved), case.joined);
    }
}

#[test]
fn editing_an_archived_storyboard_keeps_original_image_lines_and_checks_their_targets() {
    use ow_walkthrough::desktop::UiWalkthroughDetail;
    let temp = tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let folder = new_capture_folder_naive(&root, sample_time().naive_local()).unwrap();
    for index in 1..=3 {
        make_png_file(
            &folder.join(format!("shot-{index}.png")),
            8,
            6,
            Color::rgb(index, 80, 120),
        );
    }
    let section = Section::new("Current", Some(folder.join("shot-1.png")), Some(1.0));
    write_manifest(
        &Walkthrough::new(sample_time(), 3.0, vec![section], None),
        &folder,
    )
    .unwrap();
    let old = "First\n\n   ![Prior markup](<shot-2.png> \"Details\")\n\nAfter.";
    let latest = "![Current](shot-1.png)";
    for (stem, words) in [
        ("walkthrough", "Spoken"),
        ("write-up-7", old),
        ("write-up", latest),
    ] {
        fs::write(folder.join(format!("{stem}.md")), words).unwrap();
        fs::write(folder.join(format!("{stem}.pdf")), []).unwrap();
    }
    let mut detail = UiWalkthroughDetail::load(&folder).unwrap();
    let prefs = WalkthroughSettings::default();
    let edit = |text: &str| {
        serde_json::json!({
            "activeWriteupVersion":2, "expectedMarkdown":old, "writeupMarkdown":text
        })
    };
    for invalid in [
        "![Unknown](shot-3.png)",
        "![Outside](../shot-1.png)",
        "![Unknown](<file:///image.png>)",
    ] {
        assert!(
            detail
                .edit_writeup(&folder, &edit(invalid), &prefs)
                .is_err()
        );
    }
    assert_eq!(
        fs::read_to_string(folder.join("write-up-7.md")).unwrap(),
        old
    );
    let revised = "After.\n\nUpdated\n\n   ![Prior markup](<shot-2.png> \"Details\")";
    detail
        .edit_writeup(&folder, &edit(revised), &prefs)
        .unwrap();
    assert_eq!(
        fs::read_to_string(folder.join("write-up-7.md")).unwrap(),
        format!("{revised}\n")
    );
    assert_valid_pdf_structure(&fs::read(folder.join("write-up-7.pdf")).unwrap(), 1, 1);
    assert_valid_docx_archive(&fs::read(folder.join("write-up-7.docx")).unwrap(), 1);
    assert_eq!(
        fs::read_to_string(folder.join("write-up.md")).unwrap(),
        latest
    );
    assert!(detail.edit_writeup(&folder, &edit(old), &prefs).is_err());
    let saved = fs::read(folder.join("shot-2.png")).unwrap();
    let full = detail
        .screenshot_data_url(&root, 2, "shot-2", |png| {
            assert_eq!(png, saved.as_slice());
            "encoded".into()
        })
        .unwrap();
    assert_eq!(full, "data:image/png;base64,encoded");
    assert!(
        detail
            .screenshot_data_url(&root, 3, "shot-2", |_| panic!("wrong version"))
            .is_err()
    );
}

#[test]
fn screenshot_copy_resolves_only_the_requested_storyboard_or_writeup_images() {
    use ow_walkthrough::desktop::UiWalkthroughDetail;
    let temp = tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let folder = new_capture_folder_naive(&root, sample_time().naive_local()).unwrap();
    for index in 1..=4 {
        make_png_file(
            &folder.join(format!("shot-{index}.png")),
            8,
            6,
            Color::rgb(index, 80, 120),
        );
    }
    let mut hidden = Section::new("Excluded", None, Some(1.0));
    hidden.omitted = Some(folder.join("shot-1.png"));
    let current = Section::new("Included", Some(folder.join("shot-2.png")), Some(2.0));
    write_manifest(
        &Walkthrough::new(sample_time(), 3.0, vec![hidden, current], None),
        &folder,
    )
    .unwrap();
    for (stem, words) in [
        ("walkthrough", "Spoken"),
        (
            "write-up-7",
            "![Prior markup](shot-3.png)\n![Outside](../shot-4.png)\n![Not a shot](other.png)",
        ),
        ("write-up", "![Current](shot-2.png)\n![Again](<shot-2.png>)"),
    ] {
        fs::write(folder.join(format!("{stem}.md")), words).unwrap();
        fs::write(folder.join(format!("{stem}.pdf")), []).unwrap();
    }
    let mut detail = UiWalkthroughDetail::load(&folder).unwrap();
    detail.shots[0].id = "stable-id".into();
    assert_eq!(
        detail.saved_screenshot(&root, 1, "stable-id").unwrap(),
        folder.join("shot-1.png")
    );
    assert!(detail.saved_screenshot(&root, 1, "shot-3").is_err());
    assert!(detail.saved_screenshot(&root, 2, "shot-2").is_err());
    assert!(detail.saved_screenshot(&root, 2, "shot-4").is_err());
    assert_eq!(
        detail.saved_screenshot(&root, 2, "shot-3").unwrap(),
        folder.join("shot-3.png")
    );
    let historical = detail
        .writeup_previews(&root, 2, |_| "encoded".into())
        .unwrap();
    assert_eq!(historical.len(), 1);
    assert!(historical[0].image_data_url.is_some());
    let latest = detail
        .writeup_previews(&root, 3, |_| panic!("reuse current preview"))
        .unwrap();
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].shot_id.as_deref(), Some("shot-2"));
    assert!(detail.saved_screenshot(&root, 3, "shot-3").is_err());
    detail.shots[0].image_path = Some(folder.join("shot-4.png").display().to_string());
    assert!(detail.saved_screenshot(&root, 1, "stable-id").is_err());
    fs::write(folder.join("write-up.md"), "Changed externally").unwrap();
    assert!(detail.saved_screenshot(&root, 3, "shot-2").is_err());
}

#[test]
fn opening_a_saved_walkthrough_resolves_only_the_displayed_version() {
    use ow_walkthrough::desktop::WalkthroughDocumentAction;
    use ow_walkthrough::desktop::WalkthroughDocumentAction::{
        OpenMarkdown, OpenPdf, OpenWord, Reveal,
    };
    use ow_walkthrough::desktop::{UiWalkthroughDetail, UiWalkthroughWriteupVersion};

    for (wire, action) in [
        ("open_pdf", OpenPdf),
        ("open_word", OpenWord),
        ("open_markdown", OpenMarkdown),
        ("reveal", Reveal),
    ] {
        assert_eq!(
            serde_json::from_value::<WalkthroughDocumentAction>(serde_json::json!(wire)).unwrap(),
            action
        );
    }
    assert!(serde_json::from_str::<WalkthroughDocumentAction>(r#""open_path""#).is_err());

    let captures = tempdir().unwrap();
    let root = dunce::canonicalize(captures.path()).unwrap();
    let mut detail = UiWalkthroughDetail {
        id: "2026-12-27_13-59-00".into(),
        status: "ready".into(),
        writeup_versions: ["Spoken", "Archived", "Latest"]
            .into_iter()
            .enumerate()
            .map(|(i, words)| UiWalkthroughWriteupVersion {
                version: i as u32 + 1,
                markdown: words.into(),
                style: String::new(),
                created_at: String::new(),
            })
            .collect(),
        ..Default::default()
    };
    let folder = root.join(&detail.id);
    fs::create_dir(&folder).unwrap();
    // Archive numbers may contain gaps. UI versions are always consecutive.
    for (stem, words) in [
        ("walkthrough", "Spoken"),
        ("write-up-7", "Archived"),
        ("write-up", "Latest"),
    ] {
        for ext in ["pdf", "docx", "md"] {
            fs::write(folder.join(format!("{stem}.{ext}")), words).unwrap();
        }
    }
    for (version, stem) in [(1, "walkthrough"), (2, "write-up-7"), (3, "write-up")] {
        for (action, ext) in [
            (OpenPdf, "pdf"),
            (OpenWord, "docx"),
            (OpenMarkdown, "md"),
            (Reveal, "pdf"),
        ] {
            assert_eq!(
                detail.saved_document(&root, version, action).unwrap(),
                folder.join(format!("{stem}.{ext}"))
            );
        }
    }
    assert!(detail.saved_document(&root, 0, OpenPdf).is_err());
    assert!(detail.saved_document(&root, 4, OpenPdf).is_err());
    let missing = folder.join("write-up-7.docx");
    fs::remove_file(&missing).unwrap();
    assert!(detail.saved_document(&root, 2, OpenWord).is_err());
    assert!(!missing.exists());
    assert!(detail.saved_document(&root, 2, OpenPdf).is_ok());
    fs::write(folder.join("write-up-7.md"), "Changed externally").unwrap();
    assert!(detail.saved_document(&root, 2, Reveal).is_err());
    let mut draft = detail.clone();
    draft.status = "interrupted".into();
    assert!(draft.saved_document(&root, 1, Reveal).is_err());
    let manifest = folder.join(ow_walkthrough::DRAFT_NAME);
    fs::write(&manifest, "{}").unwrap();
    assert_eq!(draft.saved_document(&root, 1, Reveal).unwrap(), manifest);
    assert!(draft.saved_document(&root, 2, Reveal).is_err());
    assert!(draft.saved_document(&root, 1, OpenPdf).is_err());
    draft.id = format!("../{}", draft.id);
    assert!(draft.saved_document(&root, 1, Reveal).is_err());
    #[cfg(unix)]
    {
        let pdf = folder.join("walkthrough.pdf");
        fs::remove_file(&pdf).unwrap();
        std::os::unix::fs::symlink(folder.join("write-up.pdf"), &pdf).unwrap();
        assert!(detail.saved_document(&root, 1, OpenPdf).is_err());
    }
    detail.id = format!("../{}", detail.id);
    assert!(detail.saved_document(&root, 1, Reveal).is_err());
}

#[test]
fn library_review_search_retention_delete_styles_and_versioned_write_ups() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("captures");

    // 1. Build two walkthroughs
    let mut s1 = WalkthroughSession::new(root.clone(), sample_time());
    s1.start().unwrap();
    let img = RgbaImage::new_solid(120, 80, Color::rgb(30, 140, 220));
    let shot_a = s1.add_shot(&img, 2.0).unwrap().unwrap();
    let shot_b = s1.add_shot(&img, 6.0).unwrap().unwrap();
    s1.close();
    let res1 = build_documents(
        &mut s1,
        &[shot_a, shot_b],
        &[
            "Configure the PostgreSQL connection pool".into(),
            "Verify TLS certificates on staging".into(),
            "All checks green".into(),
        ],
        &[
            "uh configure the PostgreSQL connection pool".into(),
            "verify TLS certificates on staging".into(),
            "all checks green".into(),
        ],
        10.0,
        &[Note {
            text: "Keep it brief".into(),
            section: 0,
        }],
        &DocumentFormat::default(),
        WalkthroughPageSize::Letter,
    )
    .unwrap();
    assert_eq!(res1.number, Some(1));
    assert_eq!(res1.formatted_ref(), "W-001");
    assert!(res1.history_raw.is_some());
    assert!(!res1.folder.join("draft.json").exists());

    // Second walkthrough 10 seconds later
    let mut s2 =
        WalkthroughSession::new(root.clone(), sample_time() + chrono::Duration::seconds(10));
    s2.start().unwrap();
    let shot_c = s2.add_shot(&img, 1.5).unwrap().unwrap();
    s2.close();
    let res2 = build_documents(
        &mut s2,
        &[shot_c],
        &["Fix sidebar contrast in dark mode".into(), String::new()],
        &["Fix sidebar contrast in dark mode".into(), String::new()],
        4.0,
        &[],
        &DocumentFormat::default(),
        WalkthroughPageSize::Letter,
    )
    .unwrap();
    assert_eq!(res2.number, Some(2));
    assert_eq!(parse_ref_number("W-002"), Some(2));
    assert_eq!(resolve_folder(&root, "W-001"), Some(res1.folder.clone()));
    assert_eq!(resolve_folder(&root, "latest"), Some(res2.folder.clone()));

    // 2. Storyboard Review: reorder, toggle shot 1 off, update caption & title
    let review_edit = ReviewEdit {
        texts: vec![
            "Verify TLS certificates first".into(),
            "Configure the PostgreSQL pool second".into(),
            "Done".into(),
        ],
        keep: vec![true, false, false],
        order: Some(vec![1, 0, 2]),
        captions: Some(vec![Some("TLS Panel".into()), None, None]),
        title: Some(Some("Staging Database Setup".into())),
    };
    let reviewed = save_review(
        &res1.folder,
        &review_edit,
        &DocumentFormat::default(),
        WalkthroughPageSize::Letter,
    )
    .unwrap();
    assert_eq!(reviewed.shots, 1); // 1 included, 1 omitted
    assert!(res1.folder.join(ORIGINAL_MANIFEST_NAME).is_file());
    // Omitted shot PNG still exists on disk for reversibility
    assert!(res1.folder.join("shot-1.png").is_file());
    let doc_after = load_document(&res1.folder).unwrap();
    assert_eq!(doc_after.sections[1].shot, None);
    assert!(doc_after.sections[1].omitted.is_some());

    // Stale review shape is rejected
    let stale_err = save_review(
        &res1.folder,
        &ReviewEdit {
            texts: vec!["only one".into()],
            keep: vec![true],
            ..Default::default()
        },
        &DocumentFormat::default(),
        WalkthroughPageSize::Letter,
    )
    .unwrap_err();
    assert_eq!(stale_err.to_string(), "The document changed; reopen Review");

    // 3. Library search across titles, captions, refs, and spoken words
    let hits_title = search_library(&root, "Staging Database");
    assert_eq!(hits_title.len(), 1);
    assert_eq!(hits_title[0].entry.reference, "W-001");

    let hits_caption = search_library(&root, "TLS Panel");
    assert_eq!(hits_caption.len(), 1);
    assert_eq!(hits_caption[0].entry.reference, "W-001");

    let hits_spoken = search_library(&root, "sidebar contrast");
    assert_eq!(hits_spoken.len(), 1);
    assert_eq!(hits_spoken[0].entry.reference, "W-002");

    // 4. AI Write-up orchestration + versioning (Version 1 of 2, Version 2 of 2)
    let reply_v1 = "```markdown\n---\ntext color: navy\nheading colour: #5b2a86\nfont: Georgia\n---\n\n# Staging Setup v1\n\nCheck TLS here:\n\n![TLS](shot-2.png)\n\n![Blocked](https://evil.example/x.png)\n```";
    let (sanitized, look) = parse_document_text(reply_v1, &["shot-2.png".into()]);
    assert_eq!(look.text_color, "navy");
    assert_eq!(look.heading_color, "#5b2a86");
    assert_eq!(look.font, "Georgia");
    assert!(sanitized.contains("![TLS](shot-2.png)"));
    assert!(!sanitized.contains("evil.example"));

    let (parsed_look, body_only) = split_look("---\nfont: \"Inter\"\n---\nHello");
    assert_eq!(parsed_look.font, "Inter");
    assert_eq!(body_only, "Hello");

    let mut port_v1 = FakeWalkthroughWriteUpPort::returning_markdown(reply_v1);
    let wu1 = run_write_up(
        &reviewed,
        &[res1.folder.join("shot-2.png")],
        &WriteUpOptions {
            agent: "claude_code".into(),
            instructions: String::new(),
            follow_notes: true,
            notes: vec![Note {
                text: "Keep it brief".into(),
                section: 0,
            }],
            page_size: WalkthroughPageSize::Letter,
        },
        &mut port_v1,
    )
    .unwrap();
    assert!(wu1.written_up);
    assert_eq!(port_v1.requests.len(), 1);
    assert!(port_v1.requests[0].user_prompt.contains("Keep it brief"));

    // Second write-up (retry) promotes v1 -> write-up-1.* and writes v2 -> write-up.*
    let mut port_v2 = FakeWalkthroughWriteUpPort::returning_markdown(
        "# Bug Report v2\n\nRepro steps:\n\n![TLS](shot-2.png)",
    );
    let wu2 = retry_write_up(
        &res1.folder,
        &WriteUpOptions {
            agent: "codex".into(),
            instructions: "Write as bug report".into(),
            follow_notes: false,
            notes: vec![],
            page_size: WalkthroughPageSize::Letter,
        },
        &mut port_v2,
    )
    .unwrap();
    assert!(wu2.written_up);
    assert_eq!(earlier_write_ups(&res1.folder), vec![1]);
    let versions = write_up_versions(&res1.folder);
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].label, "Version 1 of 2");
    assert_eq!(versions[0].version, Some(1));
    assert_eq!(versions[1].label, "Version 2 of 2");
    assert_eq!(versions[1].version, None);

    // Edit earlier version 1 in place using write_up_parts / join_write_up / save_write_up
    let v1_loaded = load_result(&res1.folder, false, Some(1)).unwrap();
    let v1_md = fs::read_to_string(&v1_loaded.markdown).unwrap();
    let mut parts = write_up_parts(&v1_md);
    assert!(write_up_shot(&res1.folder, &parts[0].1).is_some());
    parts[0].0.push_str("\n\nEdited in place.");
    let rejoined = join_write_up(&parts);
    save_write_up(
        &res1.folder,
        &rejoined,
        Some(1),
        WalkthroughPageSize::Letter,
    )
    .unwrap();
    assert!(
        fs::read_to_string(res1.folder.join("write-up-1.md"))
            .unwrap()
            .contains("Edited in place.")
    );

    // Verify write-up PDF & DOCX are structurally valid
    assert_valid_pdf_structure(&fs::read(res1.folder.join("write-up.pdf")).unwrap(), 1, 1);
    assert_valid_docx_archive(&fs::read(res1.folder.join("write-up.docx")).unwrap(), 1);

    // Gaps in the archive numbering must not redirect editing or sending.
    for ext in ["md", "docx", "pdf"] {
        fs::rename(
            res1.folder.join(format!("write-up-1.{ext}")),
            res1.folder.join(format!("write-up-7.{ext}")),
        )
        .unwrap();
    }
    let mut review = ow_walkthrough::desktop::UiWalkthroughDetail::load(&res1.folder).unwrap();
    let prefs = WalkthroughSettings::default();
    let edit = serde_json::json!({
        "activeWriteupVersion":2, "expectedMarkdown":review.writeup_versions[1].markdown,
        "writeupMarkdown":"# Revised archive\n\n![TLS](shot-2.png)"
    });
    review.edit_writeup(&res1.folder, &edit, &prefs).unwrap();
    let archived = review.result(&res1.folder, Some(2), &prefs).unwrap();
    assert_eq!(archived.pdf, res1.folder.join("write-up-7.pdf"));
    assert!(archived.agent_message().contains("Revised archive"));
    assert!(archived.agent_message().contains("shot-2.png"));
    assert!(!res1.folder.join("write-up-1.md").exists());
    assert!(
        fs::read_to_string(res1.folder.join("write-up.md"))
            .unwrap()
            .contains("Bug Report v2")
    );
    fs::write(&archived.markdown, "Edited outside Review").unwrap();
    assert!(review.result(&res1.folder, Some(2), &prefs).is_err());
    assert_eq!(
        fs::read_to_string(&archived.markdown).unwrap(),
        "Edited outside Review"
    );

    // 5. Write-up style presets
    let mut settings = WalkthroughSettings::default();
    assert_eq!(starter_styles().len(), 4);
    let all = load_styles(&settings);
    assert_eq!(all.len(), 5);
    assert_eq!(all[0].name, "Walkthrough");
    assert_eq!(style_for("", &all).unwrap().id, "walkthrough");
    assert_eq!(
        style_for(DEFAULT_INSTRUCTIONS, &all).unwrap().id,
        "walkthrough"
    );

    // Validation errors
    assert!(save_style(&mut settings, "  ", "Do stuff").is_err());
    assert!(save_style(&mut settings, "Walkthrough", "Override").is_err());
    assert!(save_style(&mut settings, &"a".repeat(61), "Too long").is_err());
    assert!(save_style(&mut settings, "My style", "   ").is_err());

    let custom = save_style(&mut settings, "Release notes", "Summarize changes cleanly.").unwrap();
    assert!(style_named("release notes", &load_styles(&settings)).is_some());
    delete_style(&mut settings, &custom.id);
    assert!(style_named("release notes", &load_styles(&settings)).is_none());

    // 6. Retention & safe deletion
    set_retention(&root, 7).unwrap();
    assert_eq!(retention_days(&root), 7);
    assert!(set_retention(&root, 4000).is_err());

    // Extra unknown file blocks safe deletion
    let extra = res2.folder.join("user-notes.txt");
    fs::write(&extra, "do not delete me").unwrap();
    assert!(delete_entry(&res2.folder).is_err());
    fs::remove_file(&extra).unwrap();

    // Far-future timestamp expires both finished walkthroughs and prunes them cleanly
    let future_now = 4_000_000_000.0;
    assert_eq!(expired_entries(&root, Some(future_now)).len(), 2);
    assert_eq!(prune(&root, Some(future_now)), 2);
    assert!(!res1.folder.join(MANIFEST_NAME).exists());
    assert!(!res2.folder.exists());
}

#[test]
fn restored_spoken_edits_cannot_overwrite_changes_to_omitted_or_reordered_rows() {
    use ow_walkthrough::desktop::{UiWalkthroughDetail, UiWalkthroughShot};
    use serde_json::json;
    let shot = |id: &str, included: bool| -> UiWalkthroughShot {
        serde_json::from_value(json!({
            "id":id,"title":id,"narration":id,"stepNumber":1,"timestampSec":0.0,
            "included":included, "windowTitle":"","annotationSummary":"","aspectColor":""
        }))
        .unwrap()
    };
    let guide = UiWalkthroughDetail {
        status: "ready".into(),
        trailing_narration: "End".into(),
        shots: vec![shot("first", true), shot("omitted", false)],
        ..Default::default()
    };
    let patch = json!({
       "expectedSpoken":{"shots":guide.shots,"trailingNarration":"End"},
       "shots":guide.shots, "trailingNarration":"Revised ending"
    });
    for change in 0..4 {
        let mut live = guide.clone();
        match change {
            0 => live.shots[1].narration = "My later edit".into(),
            1 => live.shots.reverse(),
            2 => live.shots[1].included = true,
            _ => live.trailing_narration = "My later ending".into(),
        }
        let before = live.clone();
        assert!(live.review(&patch).is_err());
        assert_eq!(live, before);
    }
    let mut live = guide;
    live.shots[1].annotation_summary = "New markup".into();
    assert!(live.review(&patch).unwrap());
    assert_eq!(live.trailing_narration, "Revised ending");
    assert_eq!(live.shots[1].annotation_summary, "New markup");
}

#[test]
fn step_headings_never_duplicate_default_step_titles_in_exports_or_review() {
    use ow_walkthrough::desktop::{UiWalkthroughDetail, UiWalkthroughShot};
    use ow_walkthrough::{
        RenderPart, format_label, format_step_heading, is_default_step_caption,
        is_placeholder_step_title,
    };
    use serde_json::json;

    let part_with = |number: usize, caption: Option<&str>| RenderPart {
        words: String::new(),
        shot: None,
        number,
        kept_at_s: Some(21.0),
        caption: caption.map(str::to_owned),
    };

    // Unit edge cases for heading + caption formatting
    assert_eq!(format_step_heading(&part_with(1, None)), "Step 1");
    assert_eq!(format_step_heading(&part_with(1, Some(""))), "Step 1");
    assert_eq!(format_step_heading(&part_with(1, Some("   "))), "Step 1");
    assert_eq!(format_step_heading(&part_with(1, Some("Step 1"))), "Step 1");
    assert_eq!(
        format_step_heading(&part_with(2, Some("  step 2  "))),
        "Step 2"
    );
    assert_eq!(
        format_step_heading(&part_with(1, Some("Step 1: Open Settings"))),
        "Step 1 — Open Settings"
    );
    assert_eq!(
        format_step_heading(&part_with(1, Some("Step 1 — Open Settings"))),
        "Step 1 — Open Settings"
    );
    assert_eq!(
        format_step_heading(&part_with(1, Some("Step 1 - Open Settings"))),
        "Step 1 — Open Settings"
    );
    assert_eq!(
        format_step_heading(&part_with(1, Some("Step 1 of 3"))),
        "Step 1 — Step 1 of 3"
    );
    assert_eq!(
        format_step_heading(&part_with(1, Some("Step 10"))),
        "Step 1 — Step 10"
    );
    assert_eq!(
        format_step_heading(&part_with(2, Some("Audio panel"))),
        "Step 2 — Audio panel"
    );
    assert_eq!(
        format_label(&part_with(2, Some("Step 2")), " · ", ""),
        "Screenshot 2 · 0:21"
    );
    assert_eq!(
        format_label(&part_with(2, Some("Audio panel")), " · ", ""),
        "Audio panel · 0:21"
    );
    assert!(is_default_step_caption("Step 2", 2));
    assert!(!is_default_step_caption("Step 20", 2));
    assert!(is_placeholder_step_title("Step 12"));
    assert!(!is_placeholder_step_title("Step 12 — Details"));

    // Desktop UiWalkthroughDetail::publish with default "Step N" titles + one custom title
    let tmp = tempdir().unwrap();
    let folder = tmp.path().join("2026-10-20_14-32-05");
    fs::create_dir_all(&folder).unwrap();
    let shot1 = folder.join("shot-1.png");
    let shot2 = folder.join("shot-2.png");
    let shot3 = folder.join("shot-3.png");
    make_png_file(&shot1, 64, 48, Color::rgb(60, 120, 200));
    make_png_file(&shot2, 64, 48, Color::rgb(200, 100, 50));
    make_png_file(&shot3, 64, 48, Color::rgb(50, 180, 100));

    let mut detail = UiWalkthroughDetail {
        id: "2026-10-20_14-32-05".into(),
        title: "Walkthrough".into(),
        created_at: sample_time().to_rfc3339(),
        duration_sec: 45,
        status: "ready".into(),
        export_format: "docx".into(),
        shot_count: 3,
        shots: vec![
            UiWalkthroughShot {
                id: "shot-1".into(),
                step_number: 1,
                timestamp_sec: 10.0,
                title: "Step 1".into(),
                narration: "First screen.".into(),
                agent_notes: vec![],
                window_title: "Desktop Capture".into(),
                annotation_summary: String::new(),
                aspect_color: String::new(),
                included: true,
                image_data_url: None,
                image_path: Some(shot1.display().to_string()),
            },
            UiWalkthroughShot {
                id: "shot-2".into(),
                step_number: 2,
                timestamp_sec: 21.0,
                title: "Step 2".into(),
                narration: "Second screen.".into(),
                agent_notes: vec![],
                window_title: "Desktop Capture".into(),
                annotation_summary: String::new(),
                aspect_color: String::new(),
                included: true,
                image_data_url: None,
                image_path: Some(shot2.display().to_string()),
            },
            UiWalkthroughShot {
                id: "shot-3".into(),
                step_number: 3,
                timestamp_sec: 35.0,
                title: "Custom panel".into(),
                narration: "Third screen.".into(),
                agent_notes: vec![],
                window_title: "Desktop Capture".into(),
                annotation_summary: String::new(),
                aspect_color: String::new(),
                included: true,
                image_data_url: None,
                image_path: Some(shot3.display().to_string()),
            },
        ],
        ..Default::default()
    };

    let prefs = WalkthroughSettings::default();
    let published = detail.publish(&folder, &prefs).unwrap();

    // Manifest omits placeholder captions and keeps custom captions.
    let loaded = load_document(&folder).unwrap();
    assert_eq!(loaded.sections[0].caption, None);
    assert_eq!(loaded.sections[1].caption, None);
    assert_eq!(loaded.sections[2].caption.as_deref(), Some("Custom panel"));

    // DOCX never repeats "Step N — Step N" and uses "Screenshot N · M:SS".
    let docx_bytes = fs::read(published.docx_path()).unwrap();
    let doc_xml = assert_valid_docx_archive(&docx_bytes, 3);
    assert!(!doc_xml.contains("Step 1 — Step 1"));
    assert!(!doc_xml.contains("Step 2 — Step 2"));
    assert!(doc_xml.contains(">Step 1<"));
    assert!(doc_xml.contains(">Step 2<"));
    assert!(doc_xml.contains(">Step 3 — Custom panel<"));
    assert!(doc_xml.contains("Screenshot 1 · 0:10"));
    assert!(doc_xml.contains("Screenshot 2 · 0:21"));
    assert!(doc_xml.contains("Custom panel · 0:35"));

    // PDF never repeats "Step N — Step N" (WinAnsi 0x97 = \227).
    let pdf_bytes = fs::read(&published.pdf).unwrap();
    let pdf_text = String::from_utf8_lossy(&pdf_bytes);
    assert!(!pdf_text.contains("Step 1 \\227 Step 1"));
    assert!(!pdf_text.contains("Step 2 \\227 Step 2"));
    assert!(pdf_text.contains("(Step 1)"));
    assert!(pdf_text.contains("(Step 2)"));
    assert!(pdf_text.contains("(Step 3 \\227 Custom panel)"));
    assert!(pdf_text.contains("(Screenshot 2 \\267 0:21)"));

    // Markdown uses "Screenshot N (M:SS)" for default shots.
    let md_text = fs::read_to_string(&published.markdown).unwrap();
    assert!(md_text.contains("![Screenshot 1 (0:10)](shot-1.png)"));
    assert!(md_text.contains("![Screenshot 2 (0:21)](shot-2.png)"));
    assert!(md_text.contains("![Custom panel (0:35)](shot-3.png)"));

    // Legacy Walkthrough with stored `"caption": "Step 1"` also avoids duplication.
    let legacy_wt = Walkthrough {
        started_at: sample_time(),
        duration_s: 30.0,
        number: None,
        title: Some("Legacy Guide".into()),
        sections: vec![Section {
            text: "Legacy narration.".into(),
            shot: Some(shot1.clone()),
            kept_at_s: Some(10.0),
            omitted: None,
            notes: vec![],
            caption: Some("Step 1".into()),
        }],
    };
    let legacy_docx = render_docx_bytes(
        &legacy_wt,
        WalkthroughPageSize::Letter,
        &DocumentFormat::default(),
    )
    .unwrap();
    let legacy_xml = assert_valid_docx_archive(&legacy_docx, 1);
    assert!(!legacy_xml.contains("Step 1 — Step 1"));
    assert!(legacy_xml.contains(">Step 1<"));
    assert!(legacy_xml.contains("Screenshot 1 · 0:10"));
    let (legacy_pdf, _) = render_pdf_bytes(
        &legacy_wt,
        WalkthroughPageSize::Letter,
        &DocumentFormat::default(),
    )
    .unwrap();
    assert!(!String::from_utf8_lossy(&legacy_pdf).contains("Step 1 \\227 Step 1"));

    // Review omitting Step 1 keeps default titles in sync with renumbered steps.
    let review_patch = json!({
        "shots": [
            { "id": "shot-1", "narration": "First screen.", "included": false },
            { "id": "shot-2", "narration": "Second screen.", "included": true },
            { "id": "shot-3", "narration": "Third screen.", "included": true }
        ]
    });
    assert!(detail.review(&review_patch).unwrap());
    assert_eq!(detail.shots[1].step_number, 1);
    assert_eq!(detail.shots[1].title, "Step 1");
    assert_eq!(detail.shots[2].step_number, 2);
    assert_eq!(detail.shots[2].title, "Custom panel");
}
