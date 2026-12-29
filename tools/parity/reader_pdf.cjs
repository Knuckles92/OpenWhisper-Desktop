// Run after ui:build. These samples are synthetic and use no desktop resources.
const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("playwright");

async function exercise() {
  const root = path.resolve(__dirname, "../..");
  const dir = path.join(root, "ui", "dist", "assets");
  const out = path.join(root, "target", "ui-check");
  fs.mkdirSync(out, {recursive: true});
  const chunk = fs.readdirSync(dir).find(f => /^readerPdf-.*\.js$/.test(f));
  assert(chunk, "Build the UI first");
  const browser = await chromium.launch();
  try {
    const page = await browser.newPage();
    await page.route("**/*", route => route.abort());
    const docs = await page.evaluate(async source => {
      const {readerPdf} = await import(URL.createObjectURL(new Blob([source], {type:"text/javascript"})));
      const row = (text, kind="p") => ({kind, text, parts:[{text}]});
      const lines = [row("Product review", "h1"), row("Decisions", "h2"),
        row("• Update the café sign — price €4.50. Check parentheses () and backslashes \\."),
        row("One more point…"), row("if (ready) return true", "pre")];
      const transcript = Array.from({length:1200}, (_, i) =>
        row("Guest " + i + " said: We should check with the team on Friday afternoon."));
      return {
        small: await readerPdf(lines),
        unicode: await readerPdf([...lines,
          row("Multilingual notes", "h2"),
          row("Translation: 你好世界。日本語テスト。"),
          row("Русский текст и Ελληνικά"),
          row("A launch \u{1F680} with café and résumé"),
          row("x".repeat(240)), row("Last line")]),
        long: await readerPdf([...lines, ...transcript]),
      };
    }, fs.readFileSync(path.join(dir, chunk), "utf8"));
    for (const [name, data] of Object.entries(docs)) {
      const file = path.join(out, "reader-" + name + ".pdf");
      const pdf = Buffer.from(data, "base64");
      fs.writeFileSync(file, pdf);
      assert(pdf.subarray(0,5).equals(Buffer.from("%PDF-")));
      if (name !== "unicode") assert(!pdf.includes("/Subtype /Image"));
      console.log(name, pdf.length, "bytes");
      if (!process.argv.includes("--require-text")) continue;
      const text = spawnSync(process.env.OW_QT_PYTHON || "python",
        ["-I", "-B", "-X", "utf8", "-c", "import sys, pypdf; print('\\n'.join(p.extract_text() for p in pypdf.PdfReader(sys.argv[1]).pages))", file],
        {encoding:"utf8"});
      assert.equal(text.status, 0, text.stderr || text.error?.message);
      assert(text.stdout.includes("Product review"));
      assert(text.stdout.includes("café sign — price €4.50"));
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
