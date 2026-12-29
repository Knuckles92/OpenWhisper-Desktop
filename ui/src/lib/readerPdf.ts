import type { ReaderLine } from "./meetingReader";

const WIDTH = 595, HEIGHT = 842, MARGIN = 48, MEASURE = WIDTH - 2 * MARGIN;
type Face = "normal" | "bold" | "code";
type Run = { text: string; face: Face; width: number };

const faces = { normal: "Helvetica", bold: "Helvetica-Bold", code: "Courier" };
const font = (face: Face, size: number) => face === "code" ? size + 'px "Courier New", monospace'
  : (face === "bold" ? "bold " : "") + size + "px Arial, sans-serif";
const num = (value: number) => Math.round(value * 1000) / 1000;
const hex = (n: number) => n.toString(16).padStart(2, "0");
const utf16 = (text: string) => text.split("").map(c => c.charCodeAt(0).toString(16).padStart(4, "0")).join("");

// PDF's built-in fonts have WinAnsi metrics. Hex strings also keep document text
// separate from the operators, even for pasted code containing parentheses.
const punctuation = "€\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\0‘’“”•–—˜™š›œ\0žŸ";
function winAnsi(text: string) {
  let result = "";
  for (const char of text) {
    const code = char.charCodeAt(0);
    if ((code >= 32 && code < 127) || (code >= 160 && code <= 255)) result += hex(code);
    else {
      const i = punctuation.indexOf(char);
      if (i < 0 || !code) return null;
      result += hex(128 + i);
    }
  }
  return result;
}

function stream(data: string, attrs = "") {
  return "<< " + attrs + " /Length " + data.length + " >>\nstream\n" + data + "\nendstream";
}

/** Objects contain byte strings only. Allocate links before writing the xref
 * so a font shared across pages can be finalized after the last line. */
class PdfFile {
  private advances = new Map<number, string>();
  objects: string[] = ["<< /Type /Catalog /Pages 2 0 R >>", ""];
  pages: string[] = [];
  fonts = Object.entries(faces).map(([key, name]) =>
    "/" + key + " " + this.add("<< /Type /Font /Subtype /Type1 /BaseFont /" + name + " /Encoding /WinAnsiEncoding >>"));

  add(data: string) {
    return this.objects.push(data) + " 0 R";
  }

  advance(width: number) {
    let ref = this.advances.get(width);
    if (!ref) {
      ref = this.add(stream(width + " 0 d0"));
      this.advances.set(width, ref);
    }
    return ref;
  }

  async page(content: string, images: string[]) {
    // Page commands contain ASCII only. Compress long transcripts one page at
    // a time, keeping small documents usable on older system webviews.
    let body: string;
    if (content.length > 2048 && typeof CompressionStream !== "undefined") {
      const compressed = new Blob([content]).stream().pipeThrough(new CompressionStream("deflate"));
      const bytes = new Uint8Array(await new Response(compressed).arrayBuffer());
      let packed = "";
      for (let offset = 0; offset < bytes.length; offset += 8192) {
        packed += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
      }
      body = this.add(stream(packed, "/Filter /FlateDecode"));
    } else {
      body = this.add(stream(content));
    }
    const resources = "/Font << " + this.fonts.join(" ") + " >> /XObject << " + images.join(" ") + " >>";
    // Reuse only the standard font resources on the next page. The text
    // layers for previous rows would otherwise grow the page tree quadratically.
    this.fonts.length = Object.keys(faces).length;
    this.pages.push(this.add("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 " + WIDTH + " " + HEIGHT +
      "] /Resources << " + resources + " >> /Contents " + body + " >>"));
  }

  finish() {
    this.objects[1] = "<< /Type /Pages /Kids [" + this.pages.join(" ") + "] /Count " + this.pages.length + " >>";
    let pdf = "%PDF-1.4\n%\xff\xff\xff\xff\n";
    const xref = ["0000000000 65535 f "];
    this.objects.forEach((object, idx) => {
      xref.push(String(pdf.length).padStart(10, "0") + " 00000 n ");
      pdf += (idx + 1) + " 0 obj\n" + object + "\nendobj\n";
    });
    const size = xref.length;
    return pdf + "xref\n0 " + size + "\n" + xref.join("\n") + "\ntrailer\n<< /Size " + size +
      " /Root 1 0 R >>\nstartxref\n" + pdf.length + "\n%%EOF\n";
  }
}

/** Complex scripts need the system's shaping and fallback fonts. Only those
 * rows use a canvas. Give every grapheme an advance and a Unicode mapping
 * over the painted row, so selection follows the words in a PDF reader. */
function shapedRow(doc: PdfFile, ctx: CanvasRenderingContext2D, row: Run[], size: number,
  x: number, y: number, images: string[], segmenter: Intl.Segmenter) {
  const scale = 4;
  const canvas = ctx.canvas;
  const width = row.reduce((sum, r) => sum + r.width, 0);
  canvas.width = Math.ceil((width + 4) * scale);
  canvas.height = Math.ceil(size * 1.6 * scale);
  ctx.scale(scale, scale);
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.fillStyle = "#1d1d1f";
  let left = 2;
  const chars: { text: string; width: number }[] = [];
  for (const run of row) {
    ctx.font = font(run.face, size);
    ctx.fillText(run.text, left, size * 1.15);
    let prefix = "", advance = 0;
    for (const {segment} of segmenter.segment(run.text)) {
      prefix += segment;
      const next = ctx.measureText(prefix).width;
      chars.push({text: segment, width: Math.round((next - advance) / size * 1000)});
      advance = next;
    }
    left += run.width;
  }
  const url = canvas.toDataURL("image/jpeg", 0.95);
  if (!url.startsWith("data:image/jpeg;base64,")) throw new Error("Could not render a PDF line.");
  const image = doc.add(stream(atob(url.split(",")[1]), "/Type /XObject /Subtype /Image /Width " +
    canvas.width + " /Height " + canvas.height + " /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode"));
  const name = "/Row" + images.length;
  images.push(name + " " + image);
  let draw = "q " + canvas.width / scale + " 0 0 " + canvas.height / scale + " " + (x - 2) + " " +
    num(y - canvas.height / scale + size * 1.15) + " cm " + name + " Do Q\n";
  draw += "BT 3 Tr " + x + " " + num(y) + " Td\n";
  for (let offset = 0; offset < chars.length; offset += 100) {
    const slice = chars.slice(offset, offset + 100);
    const widths = slice.map(c => c.width);
    const codes = slice.map((_, i) => hex(i + 1));
    const names = codes.map(c => "/c" + c);
    const mappings = slice.map((c, i) => "<" + codes[i] + "> <" + utf16(c.text) + ">");
    const unicode = doc.add(stream("/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n" +
      "/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /ReaderText def\n" +
      "/CMapType 2 def\n1 begincodespacerange\n<01> <ff>\nendcodespacerange\n" +
      slice.length + " beginbfchar\n" + mappings.join("\n") + "\nendbfchar\nendcmap\n" +
      "CMapName currentdict /CMap defineresource pop\nend end"));
    const glyphs = widths.map((w, i) => names[i] + " " + doc.advance(w));
    const face = doc.add("<< /Type /Font /Subtype /Type3 /FontBBox [0 -250 1000 1000] " +
      "/FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << " + glyphs.join(" ") + " >> /Resources << >> " +
      "/Encoding << /Type /Encoding /Differences [1 " + names.join(" ") + "] >> /FirstChar 1 /LastChar " +
      slice.length + " /Widths [" + widths.join(" ") + "] /ToUnicode " + unicode + " >>");
    const key = "/U" + doc.fonts.length;
    doc.fonts.push(key + " " + face);
    draw += key + " " + size + " Tf <" + codes.join("") + "> Tj\n";
  }
  return draw + "0 Tr ET\n";
}

function* wrap(ctx: CanvasRenderingContext2D, line: ReaderLine, size: number, segmenter: Intl.Segmenter) {
  let row: Run[] = [], used = 0;
  const append = (text: string, face: Face, width: number) => {
    const last = row.at(-1);
    if (last?.face === face) {
      last.text += text;
      last.width += width;
    } else row.push({text, face, width});
    used += width;
  };
  for (const part of line.parts) {
    const face = line.kind === "pre" || part.code ? "code" : line.kind.startsWith("h") || part.strong ? "bold" : "normal";
    ctx.font = font(face, size);
    for (const word of part.text.replace(/\t/g, "    ").split(/(\s+)/u)) {
      if (!word) continue;
      const width = ctx.measureText(word).width;
      if (row.length && used + width > MEASURE) {
        yield row;
        row = [];
        used = 0;
        if (!word.trim()) continue;
      }
      if (width <= MEASURE) {
        append(word, face, width);
        continue;
      }
      for (const { segment } of segmenter.segment(word)) {
        const advance = ctx.measureText(segment).width;
        if (used + advance > MEASURE && row.length) {
          yield row;
          row = [];
          used = 0;
        }
        append(segment, face, advance);
      }
    }
  }
  if (row.length) yield row;
}

export async function readerPdf(lines: ReaderLine[]): Promise<string> {
  const measure = document.createElement("canvas").getContext("2d");
  const paint = document.createElement("canvas").getContext("2d", { alpha: false });
  if (!measure || !paint) throw new Error("PDF rendering is unavailable. Try Print instead.");
  const doc = new PdfFile();
  const segmenter = new Intl.Segmenter();
  let top = MARGIN, page = "", images: string[] = [];
  const finish = async () => {
    page += "BT /normal 9 Tf " + (WIDTH - MARGIN) + " 30 Td (" + (doc.pages.length + 1) + ") Tj ET\n";
    await doc.page(page, images);
    images = [];
    page = "";
    top = MARGIN;
  };
  for (const line of lines) {
    if (!line.text.trim()) { if (page) top += 5; continue; }
    const heading = line.kind.startsWith("h");
    const size = line.kind === "h1" ? 20 : line.kind === "h2" ? 15 : heading ? 13 : 11;
    const height = size * 1.46;
    if (heading && page) top += 8;
    for (const row of wrap(measure, line, size, segmenter)) {
      if (page && top + height + (heading ? 18 : 0) > HEIGHT - MARGIN) {
        await finish();
        await new Promise(resolve => setTimeout(resolve, 0));
      }
      const y = HEIGHT - top - size;
      const encoded = row.map(r => winAnsi(r.text));
      const plain = row.map(r => r.text).join("");
      const needsUnicode = /[^\x20-\x7e]/.test(plain);
      // ActualText lets assistive tools and the meeting knowledge importer read
      // the original words even if they cannot interpret per-font glyph codes.
      if (needsUnicode) page += "/Span << /ActualText <feff" + utf16(plain) + "> >> BDC\n";
      if (encoded.includes(null)) page += shapedRow(doc, paint, row, size, MARGIN, y, images, segmenter);
      else {
        page += "BT " + MARGIN + " " + num(y) + " Td\n";
        row.forEach((r, i) => { page += "/" + r.face + " " + size + " Tf <" + encoded[i] + "> Tj\n"; });
        page += "ET\n";
      }
      if (needsUnicode) page += "EMC\n";
      top += height;
    }
    top += 2;
  }
  await finish();
  return btoa(doc.finish());
}
