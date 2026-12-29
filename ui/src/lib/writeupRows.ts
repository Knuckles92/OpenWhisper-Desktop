// Mirrors ow_walkthrough::library::{write_up_parts, join_write_up}. An image
// line travels with its preceding words, including its exact list indentation,
// title and target. Repeated references are distinct rows.
export interface WriteupRow {
  key: number;
  words: string;
  line: string;
  target?: string;
}

export interface WriteupDraft {
  markdown: string;
  rows?: WriteupRow[];
}

const image = /^!\[[^\]\n]*\]\(\s*(<[^>\n]*>|[^\s)]+)(?:\s+"[^"\n]*")?\s*\)$/;
const trimLines = (s: string) => s.replace(/^\n+|\n+$/g, "");

export function splitWriteup(markdown: string): WriteupRow[] {
  const rows: WriteupRow[] = [];
  let words: string[] = [];
  for (const line of markdown.split(/\r\n?|\n/)) {
    const match = image.exec(line.trim());
    if (match) {
      rows.push({
        key: rows.length, words: trimLines(words.join("\n")), line,
        target: match[1].replace(/^<|>$/g, ""),
      });
      words = [];
    } else {
      words.push(line);
    }
  }
  const tail = trimLines(words.join("\n"));
  if (tail.trim() || !rows.length) rows.push({ key: rows.length, words: tail, line: "" });
  return rows;
}

export function joinWriteup(rows: WriteupRow[]): string {
  const blocks: string[] = [];
  for (const { words, line } of rows) {
    if (words.trim()) blocks.push(trimLines(words));
    if (line) blocks.push(line);
  }
  return blocks.join("\n\n");
}

export function moveWriteupRow(rows: WriteupRow[], from: number, to: number) {
  if (from === to || !rows[from] || !rows[to]) return rows;
  const next = [...rows];
  next.splice(to, 0, next.splice(from, 1)[0]);
  return next;
}
