//! Golden-vector parity tests for `ow-walkthrough`.
//!
//! Mirrors upstream case modules in `tools/parity/cases/`:
//! - `services.walkthrough.sections.py` (quiet-pause WAV splitting, gap excision, storyboard alignment)
//! - `ui_qt.snap.geometry.py` & `ui_qt.snap.pointed` (Snap geometry, monitor/window z-order occlusion)
//! - `ui_qt.snap.annotations.py` (annotation undo/redo, step numbering, meaningful/ink checks, PNG compositing)
//! - `services.walkthrough.document_pdf.py` & `services.walkthrough.word.py` (PDF & DOCX structural invariants)
//! - `services.walkthrough.library.py` & `services.walkthrough.write_up.py` (versioned write-ups `Version N of M`, retention)

use std::fs;
use std::io::Cursor;

use chrono::{NaiveDateTime, TimeZone, Utc};
use ow_core::settings::{WalkthroughPageSize, WalkthroughSettings};
use ow_walkthrough::document::{
    encode_pdf_metadata_string, encode_pdf_text_winansi, page_dimensions_pt, render_pdf_bytes,
};
use ow_walkthrough::library::{
    MAX_STYLES, delete_style, expired_entries, join_write_up, load_result, load_styles,
    retention_days, save_style, saved_styles, style_for, style_named, write_up_parts,
    write_up_shot, write_up_versions,
};
use ow_walkthrough::markdown::write_markdown;
use ow_walkthrough::sections::{
    TranscriptSegment, TranscriptWord, clip_stretches, cut_frames, read_pcm16_wav, split_recording,
    split_transcript_by_storyboard, without_gaps, write_pcm16_wav,
};
use ow_walkthrough::session::WalkthroughSession;
use ow_walkthrough::snap::{
    Annotation, AnnotationStack, Color, Grab, MonitorInfo, Point, PointF, REDACTION_COLOR, Rect,
    RectF, RgbaImage, SNAP_GRIM_REASON, SNAP_MAC_REASON, SNAP_OTHER_REASON, SNAP_WAYLAND_REASON,
    Size, SnapDesktop, SnapTool, WindowInfo, badge_rect, composite_annotations, crop_and_composite,
    device_rect, extend_draft, grab_at, ink_for, meaningful, monitor_at, new_draft, place_toolbar,
    resized, settle_ms, snap_point, snap_support, span, uses_grim, virtual_bounds,
    window_under_pointer,
};
use ow_walkthrough::storage::{
    DOCX_NAME, DocumentFormat, Look, PDF_NAME, Section, Walkthrough, document_settings,
    new_capture_folder_naive, new_screenshot_path_naive, write_manifest,
};
use ow_walkthrough::word::{render_docx_bytes, xml_escape};
use ow_walkthrough::write_up::{earlier_write_ups, publish_write_up};
use serde_json::json;
use tempfile::TempDir;
use zip::ZipArchive;

fn square_wave(frames: usize, amplitude: i16, half: usize) -> Vec<i16> {
    (0..frames)
        .map(|i| {
            if (i / half).is_multiple_of(2) {
                amplitude
            } else {
                -amplitude
            }
        })
        .collect()
}

#[test]
fn quiet_pause_wav_section_splitting_and_storyboard_alignment_parity() {
    // 1. SPEECH_PAUSE from tools/parity/cases/services.walkthrough.sections.py:
    //    1.5 s tone (24000 frames), 0.3 s quiet (4800 frames: [24000, 28800)), 1.5 s tone (24000 frames)
    let mut speech_pause = square_wave(24_000, 8_000, 18);
    speech_pause.extend(vec![0_i16; 4_800]);
    speech_pause.extend(square_wave(24_000, 8_000, 18));

    // Mark at 1.4 s (22400) slides forward into the quiet pause [24000, 28800)
    let cuts_before = cut_frames(&speech_pause, 1, 16_000, &[1.4]);
    assert_eq!(cuts_before.len(), 1);
    assert!(
        (24_000..=28_800).contains(&cuts_before[0]),
        "cut at 1.4s should slide into quiet pause: {}",
        cuts_before[0]
    );

    // Mark at 1.8 s (28800) slides inside the quiet pause too
    let cuts_after = cut_frames(&speech_pause, 1, 16_000, &[1.8]);
    assert!((24_000..=28_800).contains(&cuts_after[0]));

    // Mark at 0.5 s (8000) is > 0.75 s (REACH_S) away from the pause -> stays at exact mark (8000)
    assert_eq!(cut_frames(&speech_pause, 1, 16_000, &[0.5]), vec![8_000]);

    // Steady signal has no quiet window <= 0.5x target energy -> cut stays at exact mark
    let steady = square_wave(64_000, 8_000, 18);
    assert_eq!(cut_frames(&steady, 1, 16_000, &[1.5]), vec![24_000]);

    // Out-of-order and duplicate marks remain monotonically non-decreasing
    let mono_cuts = cut_frames(&steady, 1, 16_000, &[3.4, 1.0, 1.0]);
    assert!(mono_cuts[0] <= mono_cuts[1] && mono_cuts[1] <= mono_cuts[2]);

    // without_gaps golden vectors from services.walkthrough.sections.py
    assert_eq!(without_gaps(0, 100, &[]), vec![(0, 100)]);
    assert_eq!(without_gaps(0, 100, &[(10, 20)]), vec![(0, 10), (20, 100)]);
    assert_eq!(without_gaps(0, 100, &[(0, 20), (80, 100)]), vec![(20, 80)]);
    assert_eq!(
        without_gaps(30, 60, &[(10, 20), (25, 35), (40, 45), (55, 70), (90, 95)]),
        vec![(35, 40), (45, 55)]
    );
    assert!(without_gaps(30, 60, &[(20, 70)]).is_empty());

    // split_recording & clip_stretches on WAV file with held-note gap excision
    let tmp = TempDir::new().expect("tempdir");
    let src_wav = tmp.path().join("recording.wav");
    write_pcm16_wav(&src_wav, 16_000, 1, &steady).expect("write wav");
    let clips_dir = tmp.path().join("clips");
    fs::create_dir_all(&clips_dir).expect("mkdir clips");

    // 4.0s steady wav, mark at 2.0s, leave out [0.5, 1.0] and [1.5, 2.5] and [3.0, INF]
    let clips = split_recording(
        &src_wav,
        &[2.0],
        &clips_dir,
        &[(0.5, 1.0), (1.5, 2.5), (3.0, f64::INFINITY)],
    )
    .expect("split recording");
    assert_eq!(clips.len(), 2);
    // Clip 0 keeps [0.0, 0.5] + [1.0, 1.5] = 1.0 s; Clip 1 keeps [2.5, 3.0] = 0.5 s
    assert!((clips[0].duration_s - 1.0).abs() < 0.02);
    assert!((clips[1].duration_s - 0.5).abs() < 0.02);
    let c0_wav = read_pcm16_wav(clips[0].path.as_ref().expect("clip 0 path")).expect("read c0");
    assert_eq!(c0_wav.frame_count(), 16_000);

    // Clip shorter than MIN_CLIP_S (0.25s) produces path = None
    let short_dir = tmp.path().join("short_clips");
    fs::create_dir_all(&short_dir).expect("mkdir short");
    let short_clips =
        clip_stretches(&src_wav, &[(1.0, 1.125), (2.0, 3.0)], &short_dir).expect("clip stretches");
    assert_eq!(short_clips.len(), 2);
    assert!(short_clips[0].path.is_none());
    assert!(short_clips[1].path.is_some());

    // Storyboard transcript alignment splits words across cuts & extracts held note stretch
    let segments = vec![TranscriptSegment {
        start_s: 0.0,
        end_s: 6.0,
        text: "Open settings click audio note keep quiet click save".to_owned(),
        words: vec![
            TranscriptWord {
                start_s: 0.1,
                end_s: 0.5,
                word: "Open".to_owned(),
            },
            TranscriptWord {
                start_s: 0.5,
                end_s: 1.0,
                word: "settings".to_owned(),
            },
            TranscriptWord {
                start_s: 1.2,
                end_s: 1.6,
                word: "click".to_owned(),
            },
            TranscriptWord {
                start_s: 1.6,
                end_s: 2.0,
                word: "audio".to_owned(),
            },
            TranscriptWord {
                start_s: 2.2,
                end_s: 2.8,
                word: "keep".to_owned(),
            },
            TranscriptWord {
                start_s: 2.8,
                end_s: 3.4,
                word: "quiet".to_owned(),
            },
            TranscriptWord {
                start_s: 4.1,
                end_s: 4.6,
                word: "click".to_owned(),
            },
            TranscriptWord {
                start_s: 4.6,
                end_s: 5.2,
                word: "save".to_owned(),
            },
        ],
    }];
    let aligned = split_transcript_by_storyboard(
        &segments,
        &[1.1, 4.0],
        &[vec![0], vec![1], vec![2]],
        &[(2.1, 3.5)],
    );
    assert_eq!(aligned.section_texts.len(), 3);
    assert!(aligned.section_texts[0].contains("Open"));
    assert!(aligned.section_texts[1].contains("audio"));
    assert!(!aligned.section_texts[1].contains("quiet"));
    assert!(aligned.section_texts[2].contains("save"));
    assert_eq!(aligned.notes.len(), 1);
    assert!(aligned.notes[0].1.contains("quiet"));
}

#[test]
fn snap_geometry_monitor_and_window_z_order_occlusion_parity() {
    // Golden span vectors from tools/parity/cases/ui_qt.snap.geometry.py
    assert_eq!(
        span(Point::new(110, 60), Point::new(10, 10)),
        Rect::new(10, 10, 100, 50)
    );
    assert_eq!(
        span(Point::new(-20, 30), Point::new(40, -10)),
        Rect::new(-20, -10, 60, 40)
    );

    // Magnetic snap_point to window edges within SNAP_DISTANCE (10 px)
    let targets = vec![Rect::new(0, 0, 1920, 1080), Rect::new(100, 100, 400, 300)];
    let snapped = snap_point(PointF::new(95.0, 103.0), &targets);
    assert_eq!(snapped, PointF::new(100.0, 100.0));
    // Far from any edge -> unchanged
    assert_eq!(
        snap_point(PointF::new(250.0, 250.0), &targets),
        PointF::new(250.0, 250.0)
    );

    // grab_at corners, edges, outside, and resized enforcing MIN_SELECTION
    let sel = Rect::new(100, 100, 200, 100);
    assert_eq!(grab_at(sel, Point::new(100, 100)), Some(Grab::new(-1, -1)));
    assert_eq!(grab_at(sel, Point::new(300, 150)), Some(Grab::new(1, 0)));
    assert_eq!(grab_at(sel, Point::new(200, 150)), None);
    assert_eq!(grab_at(sel, Point::new(80, 80)), None);

    let shrunk = resized(sel, Grab::new(1, 1), Point::new(40, 30));
    assert!(shrunk.width >= 6 && shrunk.height >= 6);

    // HiDPI device_rect scaling & image bounds clamping
    assert_eq!(
        device_rect(Rect::new(10, 20, 100, 50), 1.5, Rect::new(0, 0, 1200, 900)),
        Rect::new(15, 30, 150, 75)
    );
    let clamped_dev = device_rect(Rect::new(390, 290, 50, 50), 2.0, Rect::new(0, 0, 800, 600));
    assert_eq!(clamped_dev, Rect::new(780, 580, 20, 20));

    // place_toolbar and badge_rect clamp cleanly inside negative secondary monitor bounds
    let neg_bounds = Rect::new(-1280, -200, 1280, 1024);
    let tb = place_toolbar(
        Size::new(400, 46),
        Rect::new(-1200, -100, 300, 200),
        neg_bounds,
        10,
        8,
    );
    assert!(tb.x >= neg_bounds.left() && tb.x + 400 <= neg_bounds.right());
    assert!(tb.y >= neg_bounds.top() && tb.y + 46 <= neg_bounds.bottom());

    let badge = badge_rect(
        Size::new(80, 22),
        Rect::new(100, 2, 300, 100),
        Rect::new(0, 0, 1000, 800),
        6,
    );
    assert!(badge.top() >= 0 && badge.bottom() <= 800);

    // Multi-monitor virtual bounds & front-to-back window z-order occlusion hit-testing
    let monitors = vec![
        MonitorInfo {
            id: "left".to_owned(),
            name: "Left".to_owned(),
            bounds: Rect::new(-1920, 0, 1920, 1080),
            device_pixel_ratio: 1.0,
            primary: false,
        },
        MonitorInfo {
            id: "main".to_owned(),
            name: "Main".to_owned(),
            bounds: Rect::new(0, 0, 1920, 1080),
            device_pixel_ratio: 1.5,
            primary: true,
        },
    ];
    assert_eq!(virtual_bounds(&monitors), Rect::new(-1920, 0, 3840, 1080));
    assert_eq!(
        monitor_at(&monitors, Point::new(-500, 500)).map(|m| m.id.as_str()),
        Some("left")
    );

    let windows = vec![
        WindowInfo {
            id: 1,
            title: "OpenWhisper".to_owned(),
            frame: Rect::new(100, 100, 400, 300),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: true,
        },
        WindowInfo {
            id: 2,
            title: "Hidden".to_owned(),
            frame: Rect::new(100, 100, 500, 400),
            visible: true,
            minimized: false,
            cloaked: true,
            is_own_window: false,
        },
        WindowInfo {
            id: 3,
            title: "Front Browser".to_owned(),
            frame: Rect::new(150, 150, 400, 300),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: false,
        },
        WindowInfo {
            id: 4,
            title: "Back Editor".to_owned(),
            frame: Rect::new(100, 100, 700, 500),
            visible: true,
            minimized: false,
            cloaked: false,
            is_own_window: false,
        },
    ];

    // Pointer inside Front Browser picks id 3's frame (occluding Back Editor id 4; cloaked id 2 & own id 1 skipped)
    let hit_front =
        window_under_pointer(&monitors, &windows, Point::new(200, 200), false).expect("hit front");
    assert_eq!(hit_front, Rect::new(150, 150, 400, 300));

    // Pointer inside Back Editor outside Front Browser picks id 4's frame
    let hit_back =
        window_under_pointer(&monitors, &windows, Point::new(650, 500), false).expect("hit back");
    assert_eq!(hit_back, Rect::new(100, 100, 700, 500));
}

#[test]
fn annotation_undo_redo_ink_and_png_compositing_parity() {
    let coral = Color::from_hex("#FF4F3A").expect("coral");

    // Golden next_step_number sequence from tools/parity/cases/ui_qt.snap.annotations.py
    let mut stack = AnnotationStack::new();
    assert_eq!(stack.next_step_number(), 1);
    stack.add(Annotation::step_number(
        PointF::new(10.0, 10.0),
        stack.next_step_number(),
        coral,
    ));
    assert_eq!(stack.next_step_number(), 2);
    stack.add(Annotation::arrow(
        PointF::new(0.0, 0.0),
        PointF::new(50.0, 0.0),
        coral,
    ));
    assert_eq!(stack.next_step_number(), 2);
    stack.add(Annotation::step_number(
        PointF::new(30.0, 30.0),
        stack.next_step_number(),
        coral,
    ));
    assert_eq!(stack.next_step_number(), 3);
    assert!(stack.undo().is_some());
    assert_eq!(stack.next_step_number(), 2);
    assert!(stack.redo().is_some());
    assert_eq!(stack.next_step_number(), 3);
    // Adding after undo truncates redo history
    assert!(stack.undo().is_some());
    stack.add(Annotation::rect_box(
        PointF::new(5.0, 5.0),
        PointF::new(40.0, 40.0),
        coral,
        false,
    ));
    assert!(stack.redo().is_none());

    // meaningful() checks & ink_for() contrast threshold
    assert!(!meaningful(&Annotation::arrow(
        PointF::new(0.0, 0.0),
        PointF::new(3.0, 2.0),
        coral
    )));
    assert!(meaningful(&Annotation::arrow(
        PointF::new(0.0, 0.0),
        PointF::new(10.0, 0.0),
        coral
    )));
    assert!(!meaningful(&Annotation::text_label(
        PointF::new(0.0, 0.0),
        "   ",
        coral
    )));
    assert!(meaningful(&Annotation::text_label(
        PointF::new(0.0, 0.0),
        "Click here",
        coral
    )));
    assert_eq!(
        ink_for(Color::from_hex("#FFFFFF").unwrap()),
        Color::rgb(42, 26, 6)
    );
    assert_eq!(
        ink_for(Color::from_hex("#000000").unwrap()),
        Color::rgb(255, 255, 255)
    );

    // extend_draft constrained square & bounds clamping
    let mut box_draft = new_draft(SnapTool::Box, PointF::new(100.0, 100.0), coral, false).unwrap();
    extend_draft(
        &mut box_draft,
        PointF::new(160.0, 125.0),
        true,
        Some(RectF::new(0.0, 0.0, 200.0, 200.0)),
    );
    if let Annotation::Box { start, end, .. } = box_draft {
        assert!(((end.x - start.x).abs() - (end.y - start.y).abs()).abs() < 1e-6);
    } else {
        panic!("expected Box annotation");
    }

    // PNG compositing: redaction paints REDACTION_COLOR; crop_and_composite encodes valid PNG
    let base = RgbaImage::new_solid(120, 80, Color::rgb(240, 240, 240));
    let marks = vec![
        Annotation::redact(PointF::new(10.0, 10.0), PointF::new(50.0, 40.0)),
        Annotation::arrow(PointF::new(60.0, 20.0), PointF::new(100.0, 60.0), coral),
        Annotation::step_number(PointF::new(80.0, 20.0), 1, coral),
    ];
    let composited = composite_annotations(&base, &marks, 1.0, PointF::new(0.0, 0.0));
    assert_eq!(composited.get_pixel(25, 25), Some(REDACTION_COLOR));
    assert_eq!(composited.get_pixel(5, 5), Some(Color::rgb(240, 240, 240)));

    let cropped = crop_and_composite(&base, Rect::new(0, 0, 100, 60), 1.0, &marks);
    let png = cropped.to_png_bytes().expect("encode png");
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
}

#[test]
fn pdf_docx_structural_invariants_and_versioned_write_ups_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let folder = tmp.path().join("2026-10-21_14-32-05");
    fs::create_dir_all(&folder).expect("mkdir folder");

    // Write a real valid 32x24 PNG shot inside the folder
    let shot_path = folder.join("shot-1.png");
    let img = RgbaImage::new_solid(32, 24, Color::rgb(58, 123, 253));
    fs::write(&shot_path, img.to_png_bytes().expect("png")).expect("write shot-1");

    let wt = Walkthrough {
        title: Some("Audio Setup".to_owned()),
        number: Some(1),
        sections: vec![
            Section {
                text: "Open Settings & check <Audio> \"input\".".to_owned(),
                shot: Some(shot_path.clone()),
                kept_at_s: Some(1.5),
                omitted: None,
                caption: Some("Audio settings panel".to_owned()),
                notes: vec!["Keep brief".to_owned()],
            },
            Section {
                text: "Click Save to apply changes.".to_owned(),
                shot: None,
                kept_at_s: None,
                omitted: None,
                caption: None,
                notes: vec![],
            },
        ],
        started_at: Utc
            .with_ymd_and_hms(2026, 10, 21, 14, 32, 5)
            .unwrap()
            .into(),
        duration_s: 12.5,
    };
    write_manifest(&wt, &folder).expect("write manifest");

    // 1. PDF structural invariants across Letter and A4 page sizes
    let (w_letter, h_letter) = page_dimensions_pt(WalkthroughPageSize::Letter);
    let (w_a4, h_a4) = page_dimensions_pt(WalkthroughPageSize::A4);
    assert!((w_letter - 612.0).abs() < 1.0 && (h_letter - 792.0).abs() < 1.0);
    assert!((w_a4 - 595.28).abs() < 1.0 && (h_a4 - 841.89).abs() < 1.0);

    let (pdf_bytes, report) =
        render_pdf_bytes(&wt, WalkthroughPageSize::Letter, &DocumentFormat::default())
            .expect("render pdf");
    assert!(pdf_bytes.starts_with(b"%PDF-1."));
    assert!(pdf_bytes.ends_with(b"%%EOF\n") || pdf_bytes.ends_with(b"%%EOF"));
    assert!(report.page_count >= 1);

    // 2. DOCX structural invariants (valid OOXML ZIP + XML escaping)
    assert_eq!(
        xml_escape("a & b <c> \"d\" 'e'"),
        "a &amp; b &lt;c&gt; &quot;d&quot; &apos;e&apos;"
    );
    let docx_bytes = render_docx_bytes(&wt, WalkthroughPageSize::A4, &DocumentFormat::default())
        .expect("render docx");
    let mut zip = ZipArchive::new(Cursor::new(&docx_bytes)).expect("valid zip docx");
    for required in [
        "[Content_Types].xml",
        "_rels/.rels",
        "word/document.xml",
        "word/_rels/document.xml.rels",
    ] {
        assert!(
            zip.by_name(required).is_ok(),
            "DOCX missing required OOXML member {required}"
        );
    }
    let mut doc_xml = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("word/document.xml").unwrap(), &mut doc_xml)
        .expect("read document.xml");
    assert!(doc_xml.contains("Settings &amp; check &lt;Audio&gt;"));

    // 3. write_up_parts / join_write_up & write_up_shot golden vectors from services.walkthrough.library.py
    let sample_md = "# Two slow spots\n\n1. Billing stalls.\n\n   ![Billing](shot-1.png)\n\nBoth happen after sign-in.";
    let parts = write_up_parts(sample_md);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].1, "   ![Billing](shot-1.png)");
    let rejoined = join_write_up(&parts);
    assert!(rejoined.contains("![Billing](shot-1.png)"));
    assert!(rejoined.contains("Both happen after sign-in."));

    assert_eq!(
        write_up_shot(&folder, "  ![x](shot-1.png)  ").as_deref(),
        Some(shot_path.as_path())
    );
    assert!(write_up_shot(&folder, "![x](../outside.png)").is_none());
    assert!(write_up_shot(&folder, "![x](shot-99.png)").is_none());
    assert!(write_up_shot(&folder, "words ![x](shot-1.png)").is_none());

    // 4. Versioned write-ups (`Version N of M`) & atomic archiving of earlier versions
    write_markdown(&wt, &folder, &DocumentFormat::default()).expect("write walkthrough.md");
    fs::write(folder.join(PDF_NAME), &pdf_bytes).expect("write walkthrough.pdf");
    fs::write(folder.join(DOCX_NAME), &docx_bytes).expect("write walkthrough.docx");
    let base_res = load_result(&folder, true, None).expect("load base result");
    let look = Look::default();
    assert!(write_up_versions(&folder).is_empty());
    publish_write_up(
        &base_res,
        "# V1\n\nFirst draft.",
        &look,
        WalkthroughPageSize::Letter,
        None,
        true,
    )
    .expect("publish v1");
    assert_eq!(write_up_versions(&folder).len(), 1);
    assert_eq!(write_up_versions(&folder)[0].label, "Version 1 of 1");

    publish_write_up(
        &base_res,
        "# V2\n\nSecond draft.",
        &look,
        WalkthroughPageSize::Letter,
        None,
        true,
    )
    .expect("publish v2");
    publish_write_up(
        &base_res,
        "# V3\n\nThird draft.",
        &look,
        WalkthroughPageSize::Letter,
        None,
        true,
    )
    .expect("publish v3");

    let versions = write_up_versions(&folder);
    assert_eq!(versions.len(), 3);
    assert_eq!(versions[0].version, Some(1));
    assert_eq!(versions[0].label, "Version 1 of 3");
    assert_eq!(versions[1].version, Some(2));
    assert_eq!(versions[1].label, "Version 2 of 3");
    assert_eq!(versions[2].version, None);
    assert_eq!(versions[2].label, "Version 3 of 3");
    assert_eq!(earlier_write_ups(&folder), vec![1, 2]);

    // 5. Retention days parsing & expired_entries safety (0 = keep forever, drafts skipped)
    let lib_root = tmp.path().join("captures");
    fs::create_dir_all(&lib_root).expect("mkdir captures");
    assert_eq!(retention_days(&lib_root), 0);
    fs::write(lib_root.join("retention.json"), r#"{"days": 30}"#).expect("write retention");
    assert_eq!(retention_days(&lib_root), 30);
    // Out-of-bounds or invalid JSON falls back cleanly to 0
    fs::write(lib_root.join("retention.json"), r#"{"days": 3651}"#).expect("write bad retention");
    assert_eq!(retention_days(&lib_root), 0);
    assert!(expired_entries(&lib_root, Some(1_800_000_000.0)).is_empty());
}

#[test]
fn walkthrough_finish_document_settings_parity() {
    type FinishCase<'a> = (
        serde_json::Value,
        &'a str,
        bool,
        bool,
        bool,
        Option<WalkthroughPageSize>,
    );
    // Replays every case from tools/parity/cases/services.walkthrough.finish.py
    let cases: Vec<FinishCase<'_>> = vec![
        (json!({}), "Walkthrough", true, true, true, None),
        (
            json!({
                "walkthrough_title": "  Notes  ",
                "walkthrough_show_details": false,
                "walkthrough_show_about": false,
                "walkthrough_show_captions": false,
                "walkthrough_page_size": "a4"
            }),
            "Notes",
            false,
            false,
            false,
            Some(WalkthroughPageSize::A4),
        ),
        (
            json!({"walkthrough_page_size": "letter"}),
            "Walkthrough",
            true,
            true,
            true,
            Some(WalkthroughPageSize::Letter),
        ),
        (
            json!({"walkthrough_page_size": "legal"}),
            "Walkthrough",
            true,
            true,
            true,
            None,
        ),
        (
            json!({"walkthrough_page_size": "LETTER"}),
            "Walkthrough",
            true,
            true,
            true,
            None,
        ),
        (
            json!({"walkthrough_page_size": null}),
            "Walkthrough",
            true,
            true,
            true,
            None,
        ),
        (json!({"walkthrough_title": ""}), "", true, true, true, None),
        (
            json!({"walkthrough_title": "   "}),
            "",
            true,
            true,
            true,
            None,
        ),
        (
            json!({"walkthrough_title": 7}),
            "Walkthrough",
            true,
            true,
            true,
            None,
        ),
        (
            json!({"walkthrough_title": null}),
            "Walkthrough",
            true,
            true,
            true,
            None,
        ),
        (
            json!({
                "walkthrough_show_details": "false",
                "walkthrough_show_about": 0,
                "walkthrough_show_captions": 1
            }),
            "Walkthrough",
            true,
            true,
            true,
            None,
        ),
        (
            json!({
                "walkthrough_show_details": null,
                "walkthrough_show_about": "no",
                "walkthrough_show_captions": "off"
            }),
            "Walkthrough",
            true,
            true,
            true,
            None,
        ),
        (
            json!({"walkthrough_title": "Café — notes", "walkthrough_page_size": "auto"}),
            "Café — notes",
            true,
            true,
            true,
            None,
        ),
    ];

    for (raw, expected_title, details, about, captions, page_size) in cases {
        let (fmt, paper) = document_settings(&raw);
        assert_eq!(fmt.title, expected_title, "raw={raw}");
        assert_eq!(fmt.details, details, "raw={raw}");
        assert_eq!(fmt.about, about, "raw={raw}");
        assert_eq!(fmt.captions, captions, "raw={raw}");
        assert_eq!(paper, page_size, "raw={raw}");
    }
}

#[test]
fn walkthrough_storage_capture_folder_and_screenshot_path_parity() {
    type ExistingEntry<'a> = (&'a str, bool);
    type FolderCase<'a> = (NaiveDateTime, Vec<ExistingEntry<'a>>, usize, Vec<&'a str>);
    type ShotCase<'a> = (
        NaiveDateTime,
        Vec<ExistingEntry<'a>>,
        usize,
        bool,
        Vec<&'a str>,
    );

    // Replays every case from tools/parity/cases/services.walkthrough.storage.py
    let started =
        NaiveDateTime::parse_from_str("2026-10-21T14:32:05", "%Y-%m-%dT%H:%M:%S").unwrap();
    let other_dt =
        NaiveDateTime::parse_from_str("2027-01-02T03:04:05", "%Y-%m-%dT%H:%M:%S").unwrap();

    // new_capture_folder cases
    let folder_cases: Vec<FolderCase<'_>> = vec![
        (started, vec![], 1, vec!["2026-10-21_14-32-05"]),
        (
            started,
            vec![],
            3,
            vec![
                "2026-10-21_14-32-05",
                "2026-10-21_14-32-05-2",
                "2026-10-21_14-32-05-3",
            ],
        ),
        (
            started,
            vec![("2026-10-21_14-32-05", false)],
            1,
            vec!["2026-10-21_14-32-05-2"],
        ),
        (
            started,
            vec![
                ("2026-10-21_14-32-05", true),
                ("2026-10-21_14-32-05-2", false),
                ("2026-10-21_14-32-05-4", true),
            ],
            3,
            vec![
                "2026-10-21_14-32-05-3",
                "2026-10-21_14-32-05-5",
                "2026-10-21_14-32-05-6",
            ],
        ),
        (
            started,
            vec![("2026-10-21_14-32-05-2", true)],
            2,
            vec!["2026-10-21_14-32-05", "2026-10-21_14-32-05-3"],
        ),
        (
            other_dt,
            vec![],
            2,
            vec!["2027-01-02_03-04-05", "2027-01-02_03-04-05-2"],
        ),
    ];

    for (when, existing, count, expected) in folder_cases {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("captures");
        for (rel, is_dir) in existing {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            if is_dir {
                fs::create_dir(&p).unwrap();
            } else {
                fs::write(&p, "someone else's").unwrap();
            }
        }
        let mut names = Vec::new();
        for _ in 0..count {
            let folder = new_capture_folder_naive(&root, when).unwrap();
            names.push(folder.file_name().unwrap().to_string_lossy().into_owned());
        }
        assert_eq!(names, expected);
    }

    // new_screenshot_path cases
    let shot_cases: Vec<ShotCase<'_>> = vec![
        (
            started,
            vec![],
            3,
            true,
            vec![
                "2026-10-21_14-32-05.png",
                "2026-10-21_14-32-05-2.png",
                "2026-10-21_14-32-05-3.png",
            ],
        ),
        (
            started,
            vec![],
            2,
            false,
            vec!["2026-10-21_14-32-05.png", "2026-10-21_14-32-05.png"],
        ),
        (
            started,
            vec![
                ("screenshots/2026-10-21_14-32-05.png", false),
                ("screenshots/2026-10-21_14-32-05-2.png", true),
            ],
            2,
            true,
            vec!["2026-10-21_14-32-05-3.png", "2026-10-21_14-32-05-4.png"],
        ),
        (
            started,
            vec![("screenshots/2026-10-21_14-32-05-2.png", false)],
            3,
            true,
            vec![
                "2026-10-21_14-32-05.png",
                "2026-10-21_14-32-05-3.png",
                "2026-10-21_14-32-05-4.png",
            ],
        ),
        (other_dt, vec![], 1, false, vec!["2027-01-02_03-04-05.png"]),
    ];

    for (when, existing, count, save_each, expected) in shot_cases {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("captures");
        for (rel, is_dir) in existing {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            if is_dir {
                fs::create_dir(&p).unwrap();
            } else {
                fs::write(&p, "someone else's").unwrap();
            }
        }
        let mut names = Vec::new();
        for _ in 0..count {
            let p = new_screenshot_path_naive(&root, when).unwrap();
            if save_each {
                fs::write(&p, b"png").unwrap();
            }
            names.push(p.file_name().unwrap().to_string_lossy().into_owned());
        }
        assert_eq!(names, expected);
    }
}

#[test]
fn walkthrough_styles_crud_and_casefold_parity() {
    // Replays cases from tools/parity/cases/services.walkthrough.styles.py
    let default_settings = WalkthroughSettings::default();
    assert_eq!(saved_styles(&default_settings).len(), 4);
    assert_eq!(load_styles(&default_settings).len(), 5);
    assert_eq!(load_styles(&default_settings)[0].id, "walkthrough");

    let mut empty_list = WalkthroughSettings {
        walkthrough_write_up_styles: Some(vec![]),
        ..Default::default()
    };
    assert!(saved_styles(&empty_list).is_empty());
    assert_eq!(load_styles(&empty_list).len(), 1);

    // BROKEN list skips duplicate ids, default id, blanks, wrong types, trims valid entries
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
    let broken_saved = saved_styles(&broken);
    let ids: Vec<&str> = broken_saved.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["a", "c", "f"]);
    assert_eq!(broken_saved[1].name, "Spaced");
    assert_eq!(broken_saved[1].instructions, "Trimmed words.");

    // OVERFULL (35 items) caps at MAX_STYLES (30)
    let overfull = WalkthroughSettings {
        walkthrough_write_up_styles: Some(
            (0..35)
                .map(|n| json!({"id": format!("id{n}"), "name": format!("Style {n}"), "instructions": "Words."}))
                .collect(),
        ),
        ..Default::default()
    };
    assert_eq!(saved_styles(&overfull).len(), MAX_STYLES);

    // style_named including Unicode casefold ("Straße" == "STRASSE")
    let defaults = load_styles(&default_settings);
    assert_eq!(
        style_named("  bug REPORT ", &defaults).map(|s| s.id.as_str()),
        Some("bug-report")
    );
    assert_eq!(
        style_named("walkthrough", &defaults).map(|s| s.id.as_str()),
        Some("walkthrough")
    );
    assert_eq!(
        style_named("STEP-BY-STEP GUIDE", &defaults).map(|s| s.id.as_str()),
        Some("step-by-step")
    );
    assert!(style_named("Nope", &defaults).is_none());

    let german = WalkthroughSettings {
        walkthrough_write_up_styles: Some(vec![
            json!({"id": "s", "name": "Straße", "instructions": "Words."}),
        ]),
        ..Default::default()
    };
    let german_all = load_styles(&german);
    assert_eq!(
        style_named("STRASSE", &german_all).map(|s| s.id.as_str()),
        Some("s")
    );

    // style_for exact match + blank -> default
    assert_eq!(
        style_for("   ", &defaults).map(|s| s.id.as_str()),
        Some("walkthrough")
    );
    let bug_instructions = &defaults
        .iter()
        .find(|s| s.id == "bug-report")
        .unwrap()
        .instructions;
    assert_eq!(
        style_for(&format!("{bug_instructions}\n"), &defaults).map(|s| s.id.as_str()),
        Some("bug-report")
    );

    // save_style validations and replacement
    let mut s = WalkthroughSettings::default();
    let created = save_style(&mut s, "  Release notes ", "  Bullets of what changed. ").unwrap();
    assert_eq!(created.name, "Release notes");
    assert_eq!(created.instructions, "Bullets of what changed.");
    assert_eq!(created.id.len(), 12);

    // Case-insensitive replace keeps original id
    let replaced = save_style(&mut s, "release NOTES", "Shorter bullets.").unwrap();
    assert_eq!(replaced.id, created.id);
    assert_eq!(replaced.instructions, "Shorter bullets.");

    // Exact error messages
    assert_eq!(
        save_style(&mut s, "   ", "Words.").unwrap_err().to_string(),
        "Give the style a name."
    );
    assert_eq!(
        save_style(&mut s, &"x".repeat(61), "Words.")
            .unwrap_err()
            .to_string(),
        "Use a name with 60 characters or fewer."
    );
    // 60 multi-byte codepoints allowed
    assert!(save_style(&mut s, &"é".repeat(60), "Words.").is_ok());
    assert_eq!(
        save_style(&mut s, "Checklist", "  ")
            .unwrap_err()
            .to_string(),
        "Add the instructions for the write-up you want."
    );
    assert_eq!(
        save_style(&mut s, " WALKTHROUGH ", "Words.")
            .unwrap_err()
            .to_string(),
        "\"Walkthrough\" is the built-in style. Choose another name."
    );

    // Full (30 styles): adding a 31st fails, replacing an existing succeeds
    let mut full = WalkthroughSettings {
        walkthrough_write_up_styles: Some(
            (0..30)
                .map(|n| json!({"id": format!("id{n}"), "name": format!("Style {n}"), "instructions": "Words."}))
                .collect(),
        ),
        ..Default::default()
    };
    assert_eq!(
        save_style(&mut full, "One more", "Words.")
            .unwrap_err()
            .to_string(),
        "You can keep up to 30 styles. Delete one first."
    );
    let updated = save_style(&mut full, "style 3", "Replacing one still works.").unwrap();
    assert_eq!(updated.id, "id3");

    // delete_style materializes remaining starters and never deletes default
    let mut del_s = WalkthroughSettings::default();
    delete_style(&mut del_s, "bug-report");
    assert_eq!(saved_styles(&del_s).len(), 3);
    delete_style(&mut del_s, "walkthrough");
    assert_eq!(saved_styles(&del_s).len(), 3);
    delete_style(&mut empty_list, "step-by-step");
    assert!(saved_styles(&empty_list).is_empty());
}

#[test]
fn walkthrough_session_storyboard_scripts_parity() {
    // Replays key storyboard scripts from tools/parity/cases/services.walkthrough.session.py
    let started = Utc
        .with_ymd_and_hms(2026, 10, 21, 14, 32, 5)
        .unwrap()
        .into();
    let img = RgbaImage::new_solid(4, 4, Color::rgb(10, 20, 30));

    // Script 1: 3 shots + move(3, -1) twice -> [3, 1, 2], sections [[1], [0], [2]]
    {
        let tmp = TempDir::new().unwrap();
        let mut s = WalkthroughSession::with_folder(tmp.path().join("cap"), started);
        s.start().unwrap();
        assert_eq!(s.add_shot(&img, 2.0).unwrap().unwrap().number, 1);
        assert_eq!(s.add_shot(&img, 4.0).unwrap().unwrap().number, 2);
        assert_eq!(s.add_shot(&img, 6.0).unwrap().unwrap().number, 3);
        assert!(s.move_shot(3, -1));
        assert!(s.move_shot(3, -1));
        assert!(!s.move_shot(3, -1));
        let board = s.storyboard();
        let shot_names: Vec<(u32, String, f64)> = board
            .shots
            .iter()
            .map(|sh| {
                (
                    sh.number,
                    sh.path.file_name().unwrap().to_string_lossy().into_owned(),
                    sh.kept_at_s,
                )
            })
            .collect();
        assert_eq!(
            shot_names,
            vec![
                (1, "shot-3.png".to_owned(), 6.0),
                (2, "shot-1.png".to_owned(), 2.0),
                (3, "shot-2.png".to_owned(), 4.0),
            ]
        );
        assert_eq!(board.cuts_s, vec![2.0, 4.0, 6.0]);
        assert_eq!(board.section_at(5.0), Some(0)); // shot 3's speech moved to section 0
        assert_eq!(board.section_at(1.0), Some(1)); // shot 1's speech is now section 1
        assert_eq!(board.section_at(3.0), Some(2)); // shot 2's speech is now section 2
        assert_eq!(board.section_at(7.0), Some(3)); // trailing speech stays last
    }

    // Script 2: multi-step moves: [1,2,3] -> move(2,1) -> move(1,2) -> add 4,5 -> move(5,-4)
    {
        let tmp = TempDir::new().unwrap();
        let mut s = WalkthroughSession::with_folder(tmp.path().join("cap"), started);
        s.start().unwrap();
        s.add_shot(&img, 2.0).unwrap();
        s.add_shot(&img, 4.0).unwrap();
        s.add_shot(&img, 6.0).unwrap();
        assert!(s.move_shot(2, 1)); // [1, 3, 2]
        assert!(s.move_shot(1, 2)); // [3, 2, 1]
        s.add_shot(&img, 8.0).unwrap(); // [3, 2, 1, 4]
        s.add_shot(&img, 10.0).unwrap(); // [3, 2, 1, 4, 5]
        assert!(s.move_shot(5, -4)); // [5, 3, 2, 1, 4]
        let board = s.storyboard();
        let files: Vec<String> = board
            .shots
            .iter()
            .map(|sh| sh.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            files,
            vec![
                "shot-5.png",
                "shot-3.png",
                "shot-2.png",
                "shot-1.png",
                "shot-4.png"
            ]
        );
    }

    // Script 3: remove merges pieces & drops redundant cut; undo removes highest numbered shot
    {
        let tmp = TempDir::new().unwrap();
        let mut s = WalkthroughSession::with_folder(tmp.path().join("cap"), started);
        s.start().unwrap();
        s.add_shot(&img, 2.0).unwrap();
        s.add_shot(&img, 4.0).unwrap();
        s.add_shot(&img, 6.0).unwrap();
        assert!(s.remove_shot(2));
        assert!(!s.remove_shot(2));
        assert_eq!(s.shot_count(), 2);
        let board = s.storyboard();
        // Cut at 4.0 dropped because piece 1 and piece 2 are adjacent inside shot 3's section!
        assert_eq!(board.cuts_s, vec![2.0, 6.0]);
        assert_eq!(board.sections, vec![vec![0], vec![1], vec![2]]);
        assert_eq!(s.undo_last(), Some(3));
        assert_eq!(s.undo_last(), Some(1));
        assert_eq!(s.undo_last(), None);
    }

    // Script 4: held notes clamping, zero/negative-length drop, open note extends to infinity on close,
    // and checkpoint_recording creates draft.json
    {
        let tmp = TempDir::new().unwrap();
        let cap = tmp.path().join("cap");
        let mut s = WalkthroughSession::with_folder(cap.clone(), started);
        s.start().unwrap();
        s.checkpoint_recording("a".repeat(32)).unwrap();
        s.hold_note(-4.0);
        s.release_note(0.0); // 0.0 == 0.0 -> dropped
        s.hold_note(2.0);
        s.release_note(2.0); // zero length -> dropped
        s.hold_note(5.0);
        s.release_note(4.0); // negative length -> dropped
        s.hold_note(2.5);
        s.release_note(3.5);
        s.release_note(3.9); // extra release ignored
        s.hold_note(7.0);
        s.close();
        s.hold_note(8.0); // ignored after close
        assert_eq!(s.add_shot(&img, 9.0).unwrap(), None);
        let board = s.storyboard();
        assert_eq!(board.notes_s.len(), 2);
        assert_eq!(board.notes_s[0], (2.5, 3.5));
        assert_eq!(board.notes_s[1].0, 7.0);
        assert!(board.notes_s[1].1.is_infinite());
        assert!(cap.join("draft.json").is_file());
    }
}

#[test]
fn snap_capture_settle_ms_golden_table_parity() {
    // Replays all 68 combinations from tools/parity/cases/ui_qt.snap.capture.py
    let rates: &[(Option<f64>, u32)] = &[
        (None, 34),
        (Some(0.0), 34),
        (Some(23.9), 34),
        (Some(24.0), 84),
        (Some(29.97), 67),
        (Some(30.0), 67),
        (Some(50.0), 40),
        (Some(58.82), 35),
        (Some(59.94), 34),
        (Some(60.0), 34),
        (Some(75.0), 34),
        (Some(90.0), 34),
        (Some(120.0), 34),
        (Some(144.0), 34),
        (Some(165.0), 34),
        (Some(240.0), 34),
        (Some(360.0), 34),
    ];

    for &(rate, expected_base) in rates {
        for grim in [false, true] {
            for cocoa in [false, true] {
                let got = settle_ms(rate, grim, cocoa);
                let expected = if cocoa {
                    300
                } else if grim {
                    200
                } else {
                    expected_base
                };
                assert_eq!(
                    got, expected,
                    "settle_ms(rate={rate:?}, grim={grim}, cocoa={cocoa})"
                );
            }
        }
    }
}

#[test]
fn snap_support_and_uses_grim_golden_table_parity() {
    // Replays all 80 desktop combinations from tools/parity/cases/ui_qt.snap.support.py
    for platform in ["win32", "darwin", "linux", "freebsd14", "cygwin"] {
        for hyprland in [false, true] {
            for grim in [false, true] {
                for wayland in [false, true] {
                    for granted in [false, true] {
                        let desktop = SnapDesktop::new(platform, hyprland, grim, wayland, granted);
                        let got_grim = uses_grim(&desktop);
                        let expected_grim = platform == "linux" && hyprland && grim;
                        assert_eq!(got_grim, expected_grim, "uses_grim({desktop:?})");

                        let sup = snap_support(&desktop);
                        match platform {
                            "win32" => {
                                assert!(sup.supported);
                                assert!(sup.reason.is_empty());
                            }
                            "darwin" => {
                                assert_eq!(sup.supported, granted);
                                if granted {
                                    assert!(sup.reason.is_empty());
                                } else {
                                    assert_eq!(sup.reason, SNAP_MAC_REASON);
                                    assert!(sup.reason.contains("RustyWhisper"));
                                }
                            }
                            "linux" => {
                                if hyprland {
                                    assert_eq!(sup.supported, grim);
                                    assert_eq!(
                                        sup.reason,
                                        if grim { "" } else { SNAP_GRIM_REASON }
                                    );
                                } else if wayland {
                                    assert!(!sup.supported);
                                    assert_eq!(sup.reason, SNAP_WAYLAND_REASON);
                                } else {
                                    assert!(sup.supported);
                                    assert!(sup.reason.is_empty());
                                }
                            }
                            _ => {
                                assert!(!sup.supported);
                                assert_eq!(sup.reason, SNAP_OTHER_REASON);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn pdf_winansi_octal_typography_and_utf16be_metadata_encoding() {
    // WinAnsi octal encoding preserves typography & accented Latin-1 instead of turning them into '?'
    let encoded = encode_pdf_text_winansi("Café — “smart” ‘quotes’ • item… 1–2 · naïve €100 → ok");
    assert!(
        !encoded.contains('?'),
        "common typography & accents must not become '?': {encoded}"
    );
    assert!(encoded.contains("Caf\\351")); // é = 0xE9 = 0o351
    assert!(encoded.contains("\\227")); // — = 0x97 = 0o227
    assert!(encoded.contains("\\223smart\\224")); // “ ” = 0x93 / 0x94
    assert!(encoded.contains("\\221quotes\\222")); // ‘ ’ = 0x91 / 0x92
    assert!(encoded.contains("\\225")); // • = 0x95 = 0o225
    assert!(encoded.contains("\\205")); // … = 0x85 = 0o205
    assert!(encoded.contains("1\\2262")); // – = 0x96 = 0o226
    assert!(encoded.contains("\\267")); // · = 0xB7 = 0o267
    assert!(encoded.contains("na\\357ve")); // ï = 0xEF = 0o357
    assert!(encoded.contains("\\200100")); // € = 0x80 = 0o200
    assert!(encoded.contains("-> ok"));

    // Metadata string encoding: ASCII uses literal (...), non-ASCII uses UTF-16BE <FEFF...>
    assert_eq!(encode_pdf_metadata_string("Plain Title"), "(Plain Title)");
    let meta = encode_pdf_metadata_string("Café — notes");
    assert!(meta.starts_with("<FEFF"));
    assert!(meta.ends_with('>'));
    // 'é' is U+00E9, '—' is U+2014
    assert!(meta.contains("00E9"));
    assert!(meta.contains("2014"));

    // End-to-end PDF render with Unicode title & typography emits UTF-16BE /Title and WinAnsi body
    let wt = Walkthrough {
        title: Some("Café — Setup".to_owned()),
        number: Some(1),
        sections: vec![Section {
            text: "Choose “Audio” — it’s naïve… €50 • done.".to_owned(),
            shot: None,
            kept_at_s: None,
            omitted: None,
            caption: None,
            notes: vec![],
        }],
        started_at: Utc
            .with_ymd_and_hms(2026, 10, 21, 14, 32, 5)
            .unwrap()
            .into(),
        duration_s: 5.0,
    };
    let (pdf_bytes, _) =
        render_pdf_bytes(&wt, WalkthroughPageSize::Letter, &DocumentFormat::default()).unwrap();
    let pdf_text = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_text.contains("/Title <FEFF"));
    assert!(pdf_text.contains("\\223Audio\\224"));
    assert!(pdf_text.contains("na\\357ve\\205"));
}
