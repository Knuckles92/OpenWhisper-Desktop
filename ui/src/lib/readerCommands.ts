import { findText, readerLines, type ReaderPage } from "./meetingReader";

// Notes can be added to a transcript-only meeting while the reader is open.
export function activeReaderPage(pages: ReaderPage[] | undefined, pageId?: string) {
  return pages?.find(p => p.id === pageId) ?? pages?.[0];
}

export function findOtherPage(pages: ReaderPage[] | undefined, page: ReaderPage | undefined,
  query: string, exact: boolean, words: boolean, markdown: boolean) {
  if (!query.trim() || !pages || pages.length < 2) return;
  for (const other of pages) {
    if (other === page) continue;
    const plain = readerLines(other.text, markdown).map(line => line.text).join("\n");
    const count = findText(plain, query, exact, words).length;
    if (count) return { page: other, count };
  }
}
