//! Round-trip the built webview exporter through the Rust knowledge importer.
use ow_meeting::intel::knowledge::extract_pdf_text_bytes;
use std::{fs, path::Path};

#[test]
#[ignore = "requires node tools/parity/reader_pdf.cjs after the UI build"]
fn import_reader_exports_as_meeting_knowledge() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-check");
    let read = |name: &str| {
        let bytes = fs::read(dir.join(format!("reader-{name}.pdf"))).unwrap();
        extract_pdf_text_bytes(&bytes).unwrap()
    };
    let notes = read("unicode");
    for phrase in [
        "Product review",
        "café sign — price €4.50",
        "你好世界",
        "日本語",
        "Русский текст",
        "Ελληνικά",
        "A launch \u{1f680}",
        "Last line",
    ] {
        assert_eq!(notes.matches(phrase).count(), 1, "{phrase} in {notes}");
    }
    let rtl = read("rtl");
    for phrase in [
        "التقرير عن RustyWhisper 2026 متاح الآن.",
        "דוח RustyWhisper 2026 מוכן עכשיו.",
        "Server: التقرير 42 test and שלום עולם.",
        "[02:14] مريم: مرحبا بك في RustyWhisper!",
        "הערות עבור Project 17 מוכנות.",
        "تغيير old إلى new",
        "العَرَبِيَّةُ 12:30 اجتماع — نُسخة",
    ] {
        assert_eq!(rtl.matches(phrase).count(), 1, "{phrase} in {rtl}");
    }
    let long = read("long");
    assert_eq!(long.matches("Guest ").count(), 1200);
    assert!(long.contains("Guest 1199 said"));
}
