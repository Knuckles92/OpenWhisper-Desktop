# Reader PDF export

The Python reference at `59407954` renders the current reader page to a light `QTextDocument` and prints it with a high-resolution `QPrinter` in `ui_qt/dialogs/transcript_viewer_dialog.py:78–90,1495–1516`. The [desktop PDF exporter](../../ui/src/lib/readerPdf.ts) uses the same reader parts as the screen and HTML views. It writes a PDF directly so offline exports work without Qt, a printer driver or a font download.

## What changed

Previously a Hebrew or Arabic line started at the left margin. Drawing a speaker label and the rest of the sentence independently could reorder the timestamp and words. Text extraction could reverse a phrase or drop everything before the last change in text direction.

The exporter now determines the first strong character of each paragraph and keeps that direction on wrapped lines. The browser shapes the full line, including styled text, using installed fonts. Mixed-direction lines have a single logical Unicode mapping per line and an explicit PDF `ActualText` value. A nonempty selection box makes the invisible text available to area-based extractors. Western text still uses standard PDF typefaces. Both paths retain emphasis and strikethrough, including nested bold and italic or code. Horizontal rules print as lines.

## Checks

After building the UI, run the [browser checks](../../tools/parity/reader_pdf.cjs) before the [Rust import test](../../crates/ow-meeting/tests/reader_pdf.rs). The script uses headless Playwright Chromium with network requests blocked. It writes synthetic files in `target/ui-check`. The Python interpreter defaults to `python` and can be selected with `OW_QT_PYTHON`.

```powershell
node tools/parity/reader_pdf.cjs --require-rtl
cargo test --locked --offline -p ow-meeting --test reader_pdf -- --ignored
pdftoppm -singlefile -f 1 -l 1 -r 150 -png target/ui-check/reader-rtl.pdf target/ui-check/reader-rtl
```

The production bundle passed on Windows with pypdf 6.18.1, PyMuPDF 1.28.2 and pypdfium2 5.13.0. The lighter `--require-text` variant needs just pypdf and also passed with 6.16.2 from the Python checkout.

- The sample combines Arabic and Hebrew with Latin names, numbers, timestamps, a bold speaker, emphasized and struck text, inline code, Arabic diacritics and a wrapped paragraph. All three engines extracted every sample line in order after whitespace normalization.
- The test checks image coordinates against both page margins. PyMuPDF rasterization confirms matching timestamp pixels at the right edge with and without a styled speaker. A separate Poppler render at 150 dpi showed the expected direction, punctuation, inline styles and wrapped continuations. The Western sample also showed a horizontal rule, strike, italics and bold italics.
- The Rust meeting knowledge importer recovered each tested mixed-language phrase once, including diacritics and punctuation. The existing multilingual sample and all 1,200 transcript lines passed.

## Differences and remaining checks

- Glyph coverage and metrics depend on installed fonts. A viewer may select a whole bidirectional line at once because a full line maps to one logical glyph. This keeps extractors from reversing the text twice. A separate Hebrew sample with `(42)` rendered correctly, but PDFium returned `)42(` when extracting the paired delimiters. The PDF retains the original punctuation for the knowledge importer, pypdf and PyMuPDF.
- The direct PDF lays tables out as lines with pipe separators. This permits wrapping long cells across pages. HTML and Print retain table structure.
- These checks cover direct PDF output. System print dialogs, native WebView behavior and machines with other font sets remain in the [desktop workflow checks](../WORKFLOW_CHECKS.md#meeting-screenshots-and-reader).
