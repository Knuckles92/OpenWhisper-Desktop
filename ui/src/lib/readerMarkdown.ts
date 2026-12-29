import { lexer, type MarkedToken, type Token } from "marked";

type ReaderPart = { text: string; strong?: boolean; code?: boolean; emphasis?: boolean; strike?: boolean };
type Style = Omit<ReaderPart, "text">;

export interface ReaderLine {
  kind: "h1" | "h2" | "h3" | "p" | "pre" | "blockquote";
  text: string;
  parts: ReaderPart[];
  marker?: string;
  rule?: boolean;
  soft?: boolean;
  cells?: ReaderPart[][];
  header?: boolean;
}

function row(kind: ReaderLine["kind"], parts: ReaderPart[], soft = false): ReaderLine {
  return { kind, text: parts.map(p => p.text).join(""), parts, soft };
}

function literal(text: string, kind: ReaderLine["kind"] = "p") {
  return text.split(/\r\n?|\n/).map(value => row(kind, [{ text: value }]));
}

// Use the built-in token set only. Never insert generated HTML or visit the
// destination of a link or an image, even in a printable document.
function inline(tokens: Token[], style: Style = {}, output: Array<ReaderPart | null> = []) {
  for (const token of tokens as MarkedToken[]) {
    switch (token.type) {
      case "strong": inline(token.tokens, { ...style, strong: true }, output); break;
      case "em": inline(token.tokens, { ...style, emphasis: true }, output); break;
      case "del": inline(token.tokens, { ...style, strike: true }, output); break;
      case "link": inline(token.tokens, style, output); break;
      case "image": output.push({ ...style, text: token.text || token.raw }); break;
      case "codespan": output.push({ ...style, code: true, text: token.text }); break;
      case "br": output.push(null); break;
      case "text":
        if (token.tokens) inline(token.tokens, style, output);
        else output.push({ ...style, text: token.text });
        break;
      case "escape": case "html": output.push({ ...style, text: token.text }); break;
      case "checkbox": break;
      default: output.push({ ...style, text: token.raw });
    }
  }
  return output;
}

function paragraph(tokens: Token[], kind: ReaderLine["kind"]) {
  const lines: ReaderLine[] = [];
  let parts: ReaderPart[] = [];
  let soft = false;
  function flush(continuation: boolean) {
    lines.push(row(kind, parts, soft));
    parts = [];
    soft = continuation;
  }
  for (const part of inline(tokens)) {
    if (!part) { flush(false); continue; }
    const pieces = part.text.split("\n");
    for (let i = 0; i < pieces.length; i++) {
      if (i) flush(true);
      if (pieces[i]) parts.push(pieces.length === 1 ? part : { ...part, text: pieces[i] });
    }
  }
  if (parts.length || !lines.length) flush(false);
  return lines;
}

function blocks(tokens: Token[], depth = 0): ReaderLine[] {
  const result: ReaderLine[] = [];
  for (const token of tokens as MarkedToken[]) {
    switch (token.type) {
      case "heading": result.push(...paragraph(token.tokens, token.depth === 1 ? "h1" : token.depth === 2 ? "h2" : "h3")); break;
      case "paragraph": result.push(...paragraph(token.tokens, "p")); break;
      case "text": result.push(...(token.tokens ? paragraph(token.tokens, "p") : literal(token.text))); break;
      case "code": result.push(...literal(token.text, "pre")); break;
      case "html": result.push(...literal(token.text.trimEnd())); break;
      case "hr": result.push({ ...row("p", []), rule: true }); break;
      case "space": if (token.raw.includes("\n\n")) result.push(row("p", [])); break;
      case "blockquote":
        for (const line of blocks(token.tokens, depth)) {
          if (line.kind === "p") line.kind = "blockquote";
          result.push(line);
        }
        break;
      case "list":
        token.items.forEach((item, i) => {
          const items = blocks(item.tokens, depth + 1);
          if (!items.length) items.push(row("p", []));
          const marker = "  ".repeat(depth) + (item.task ? item.checked ? "☑ " : "☐ "
            : token.ordered ? (Number(token.start) + i) + ". " : "• ");
          items[0].marker = marker;
          items[0].parts.unshift({ text: marker });
          items[0].text = marker + items[0].text;
          result.push(...items);
        });
        break;
      case "table":
        for (const cells of [token.header, ...token.rows]) {
          const header = cells === token.header;
          const columns = cells.map(cell => inline(cell.tokens, header ? { strong: true } : {}).map(p => p ?? { text: " " }));
          const parts = columns.flatMap((column, i) => i ? [{ text: " | " }, ...column] : column);
          result.push({ ...row("p", parts), header, cells: columns });
        }
        break;
      case "def": case "checkbox": break;
      default: result.push(...literal(token.raw));
    }
  }
  return result;
}

export function readerLines(source: string, markdown = true): ReaderLine[] {
  if (!markdown) return literal(source);
  try {
    return blocks(lexer(source, { gfm: true }));
  } catch {
    // A pathological or very deeply nested report is still readable verbatim.
    return literal(source);
  }
}

/** Match QTextDocument's plain text for paragraphs, lists and tables. Keep
 * timestamped speech on separate lines even if a raw page uses soft breaks. */
export function readerPlain(lines: ReaderLine[]): string {
  const text: string[] = [];
  for (const line of lines) {
    if (line.cells) {
      for (const parts of line.cells) text.push(parts.map(p => p.text).join(""));
    } else if (line.text || line.kind === "pre") {
      const value = line.text.slice(line.marker?.length ?? 0);
      if (line.soft && text.length && !/^\[\d+:\d+/.test(value)) text[text.length - 1] += " " + value;
      else text.push(value);
    }
  }
  return text.join("\n").trim();
}
