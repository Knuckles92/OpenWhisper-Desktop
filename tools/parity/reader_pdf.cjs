// Run after ui:build. These samples are synthetic and use no desktop resources.
const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");

// Put the speaker and inline code in their own runs, as the Markdown reader does.
const bidi = [
  [{text:"مرحبا بالعالم"}],
  [{text:"שלום לכולם"}],
  [{text:"التقرير عن RustyWhisper 2026 متاح الآن."}],
  [{text:"דוח RustyWhisper 2026 מוכן עכשיו."}],
  [{text:"Server: التقرير 42 test and שלום עולם."}],
  [{text:"[02:14] مريم: مراجعة ميزات RustyWhisper"}],
  [{text:"[02:14] "}, {text:"مريم:", strong:true}, {text:" مرحبا بك في RustyWhisper!"}],
  [{text:"הערות עבור "}, {text:"Project 17", code:true}, {text:" מוכנות."}],
  [{text:"تغيير "}, {text:"old", strike:true}, {text:" إلى "}, {text:"new", emphasis:true}],
  [{text:"العَرَبِيَّةُ 12:30 اجتماع — نُسخة"}],
  [{text:"مرحبا بكم في RustyWhisper 2026. ".repeat(8) + "نهاية"}],
];

// Read actual page placement as well as the text layer. A row image is padded
// by 2pt on each side. All RTL paragraphs must end at the same right margin,
// including a wrapped row that begins with Latin text.
const checkBidi = String.raw`
import json, sys
from pypdf import PdfReader
expected = json.load(sys.stdin)
reader = PdfReader(sys.argv[1])
page = reader.pages[0]
rows = [list(map(float, args)) for args, op in page.get_contents().operations if op == b'cm']
assert len(rows) > len(expected), rows
for i, (width, _, _, _, left, _) in enumerate(rows):
    if i < len(expected) and expected[i].startswith('Server:'):
        assert abs(left - 46) < 0.5, rows[i]
    else:
        assert abs(left + width - 549) < 0.5, rows[i]
def check(name, value):
    normalized = " ".join(value.split())
    assert " ".join(expected) in normalized, (name, normalized)
    print(name, 'preserved all RTL lines')
check('pypdf', page.extract_text())
if sys.argv[2] == 'extra':
    import pymupdf, pypdfium2
    with pymupdf.open(sys.argv[1]) as doc:
        check('PyMuPDF', doc[0].get_text())
        # A style change after the timestamp must leave the same visible
        # timestamp at the right edge. Compare the rendered ink, allowing
        # fractional positioning and differences in JPEG compression.
        stamps = []
        for i, line in enumerate(expected):
            if not line.startswith('[02:14]'):
                continue
            width, _, _, height, left, bottom = rows[i]
            clip = pymupdf.Rect(517, 842 - bottom - height, 549, 842 - bottom)
            pix = doc[0].get_pixmap(matrix=pymupdf.Matrix(4, 4), clip=clip, colorspace=pymupdf.csGRAY)
            stamps.append({(j % pix.width, j // pix.width) for j, gray in enumerate(pix.samples) if gray < 130})
        a, b = stamps
        overlap = max(len(a & {(x + dx, y + dy) for x, y in b}) for dx in range(-3, 4) for dy in range(-2, 3))
        assert len(a) > 100 and overlap > .70 * max(len(a), len(b)), (len(a), len(b), overlap)
        print('Plain and styled Arabic timestamps both on the right')
    doc = pypdfium2.PdfDocument(sys.argv[1])
    check('PDFium', doc[0].get_textpage().get_text_bounded())
`;

async function exercise() {
  const root = path.resolve(__dirname, "../..");
  const dir = path.join(process.env.OW_UI_DIST || path.join(root, "ui", "dist"), "assets");
  const out = path.join(root, "target", "ui-check");
  fs.mkdirSync(out, {recursive: true});
  const chunk = fs.readdirSync(dir).find(f => /^readerPdf-.*\.js$/.test(f));
  assert(chunk, "Build the UI first");
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();
    await page.route("**/*", route => route.abort());
    const docs = await page.evaluate(async ({source, bidi}) => {
      const {readerPdf} = await import(URL.createObjectURL(new Blob([source], {type:"text/javascript"})));
      const row = (text, kind="p") => ({kind, text, parts:[{text}]});
      const lines = [row("Product review", "h1"), row("Decisions", "h2"),
        row("• Update the café sign — price €4.50. Check parentheses () and backslashes \\."),
        row("One more point…"), row("if (ready) return true", "pre")];
      const transcript = Array.from({length:1200}, (_, i) =>
        row("Guest " + i + " said: We should check with the team on Friday afternoon."));
      const styled = [
        {text:"Replace "}, {text:"old", strike:true}, {text:" with "},
        {text:"new", emphasis:true}, {text:" and "}, {text:"bold", strong:true, emphasis:true},
        {text:" or "}, {text:"code", code:true, emphasis:true},
      ];
      return {
        small: await readerPdf([...lines, {...row(""), rule:true},
          {kind:"p", text:styled.map(r => r.text).join(""), parts:styled}]),
        rtl: await readerPdf([...lines, ...bidi.map(parts => ({
          kind:"p", text:parts.map(run => run.text).join(""), parts,
        }))]),
        unicode: await readerPdf([...lines,
          row("Multilingual notes", "h2"),
          row("Translation: 你好世界。日本語テスト。"),
          row("Русский текст и Ελληνικά"),
          row("A launch \u{1F680} with café and résumé"),
          row("x".repeat(240)), row("Last line")]),
        long: await readerPdf([...lines, ...transcript]),
      };
    }, {source: fs.readFileSync(path.join(dir, chunk), "utf8"), bidi});
    for (const [name, data] of Object.entries(docs)) {
      const file = path.join(out, "reader-" + name + ".pdf");
      const pdf = Buffer.from(data, "base64");
      fs.writeFileSync(file, pdf);
      assert(pdf.subarray(0,5).equals(Buffer.from("%PDF-")));
      assert.equal(pdf.includes("/Subtype /Image"), name === "unicode" || name === "rtl");
      if (name === "small") {
        const raw = pdf.toString("latin1");
        assert(raw.includes("/italic 11 Tf <6e6577>"));
        assert(raw.includes("/boldItalic 11 Tf <626f6c64>"));
        assert(raw.includes("/codeItalic 11 Tf <636f6465>"));
        assert.equal(raw.match(/ re f\b/g)?.length, 2, "One rule and one strike");
      }
      console.log(name, pdf.length, "bytes");
      const extra = process.argv.includes("--require-rtl");
      if (!(extra || process.argv.includes("--require-text"))) continue;
      if (name === "rtl") {
        const probe = spawnSync(process.env.OW_QT_PYTHON || "python",
          ["-I", "-B", "-X", "utf8", "-c", checkBidi, file, extra ? "extra" : "basic"],
          {encoding:"utf8", input:JSON.stringify(bidi.map(parts => parts.map(run => run.text).join("")))});
        assert.equal(probe.status, 0, probe.stderr || probe.error?.message);
        process.stdout.write(probe.stdout);
        continue;
      }
      const text = spawnSync(process.env.OW_QT_PYTHON || "python",
        ["-I", "-B", "-X", "utf8", "-c", "import sys, pypdf; print('\\n'.join(p.extract_text() for p in pypdf.PdfReader(sys.argv[1]).pages))", file],
        {encoding:"utf8"});
      assert.equal(text.status, 0, text.stderr || text.error?.message);
      assert(text.stdout.includes("Product review"));
      assert(text.stdout.includes("café sign — price €4.50"));
      if (name === "small") assert(text.stdout.includes("Replace old with new and bold or code"));
      if (name === "unicode") {
        for (const s of ["你好世界", "日本語", "Русский текст", "Ελληνικά", "A launch \u{1F680}", "Last line"]) {
          assert(text.stdout.includes(s), "Missing " + s + " in " + text.stdout);
        }
      }
      if (name === "long") {
        assert.equal((text.stdout.match(/Guest \d+ said/g) || []).length, 1200);
        assert(text.stdout.includes("Guest 1199 said"));
      }
    }
  } finally {
    await browser.close();
  }
}

exercise().catch(error => { console.error(error); process.exitCode = 1; });
