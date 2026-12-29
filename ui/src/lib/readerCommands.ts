import { findText, readerLines, type ReaderLine, type ReaderPage } from "./meetingReader";

// Table borders are layout. Searching for a literal "|" should only match
// pipes typed into cells, never the separators used for PDF export.
export function readerSearchText(lines: ReaderLine[]) {
  return lines.map(line => line.cells
    ? line.cells.map(cell => cell.map(part => part.text).join("")).join("\n")
    : line.text).join("\n");
}

// Notes can be added to a transcript-only meeting while the reader is open.
export function activeReaderPage(pages: ReaderPage[] | undefined, pageId?: string) {
  return pages?.find(p => p.id === pageId) ?? pages?.[0];
}

// Heading extraction and text formatting can be expensive on multi-hour
// transcripts. Keep each page's plain text only while the page is reachable.
const plainCache = new WeakMap<ReaderPage, { text: string; markdown: boolean; plain: string }>();

export function findOtherPage(pages: ReaderPage[] | undefined, page: ReaderPage | undefined,
  query: string, exact: boolean, words: boolean, markdown: boolean) {
  if (!query || !pages || pages.length < 2) return;
  for (const other of pages) {
    if (other === page) continue;
    let cache = plainCache.get(other);
    if (!cache || cache.text !== other.text || cache.markdown !== markdown) {
      cache = { text: other.text, markdown, plain: readerSearchText(readerLines(other.text, markdown)) };
      plainCache.set(other, cache);
    }
    const count = findText(cache.plain, query, exact, words).length;
    if (count) return { page: other, count };
  }
}
