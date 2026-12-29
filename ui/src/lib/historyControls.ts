import { listMeetings, queryHistory, type HistoryEntry, type MeetingSummary } from "./ipc";
import type { ReaderPage } from "./meetingReader";

/** Only local, saved transcripts can carry editable agent metadata. */
export function localNotesId(entry: HistoryEntry): string | undefined {
  if (entry.storedOn || entry.originDeviceId || entry.originDeviceName || entry.source === "failed_recording") return;
  return entry.id;
}

export type OpenTranscript = (
  title: string, text: string, rawText?: string | null, transcriptionId?: string, pages?: ReaderPage[]
) => void;

export function calendarDay(d: Date): string {
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

/** Use the entire chronological index. Narrowing a filter never changes a milestone or streak. */
export function calendarHighlights(items: ReadonlyArray<{id: string; dayKey: string}>, today: Date) {
  const marks = new Map<string, string>();
  const days = new Map<string, string>();
  const active = new Set<string>();
  items.forEach(({id, dayKey}, i) => {
    active.add(dayKey);
    const n = i + 1;
    if (![1, 10, 50, 100, 250, 500].includes(n) && n % 1000 !== 0) return;
    const label = n === 1 ? "Your first recording" : `Your ${n}th recording`;
    marks.set(id, label);
    days.set(dayKey, label);
  });

  const cursor = new Date(today.getFullYear(), today.getMonth(), today.getDate());
  if (!active.has(calendarDay(cursor))) cursor.setDate(cursor.getDate() - 1);
  let streak = 0;
  while (active.has(calendarDay(cursor))) {
    streak++;
    cursor.setDate(cursor.getDate() - 1);
  }
  return { marks, days, streak };
}

// History cards use a short page. Calendar and export need all saved entries.
export function historyPages(read: typeof queryHistory = queryHistory): Promise<HistoryEntry[]> {
  return allPages(read);
}

export function meetingPages(read: typeof listMeetings = listMeetings): Promise<MeetingSummary[]> {
  return allPages(read);
}

async function allPages<T extends {id: string}>(read: (page: {limit: number; offset: number}) => Promise<T[]>): Promise<T[]> {
  const rows = new Map<string, T>();
  const limit = 500;
  for (let offset = 0; ; offset += limit) {
    const page = await read({ offset, limit });
    const before = rows.size;
    for (const entry of page) rows.set(entry.id, entry);
    if (page.length < limit || rows.size === before) return Array.from(rows.values());
  }
}

export const RETRY_PAGE_SIZE = 3;

export function retryPage(entries: HistoryEntry[], index: number) {
  const pages = Math.ceil(entries.length / RETRY_PAGE_SIZE);
  const page = Math.max(0, Math.min(index, pages - 1));
  const start = page * RETRY_PAGE_SIZE;
  return {
    page, pages,
    shown: entries.slice(start, start + RETRY_PAGE_SIZE),
    available: entries.filter(row => row.audioPath && row.source === "failed_recording" &&
      !row.storedOn && !row.originDeviceId).map(row => row.id),
  };
}

export async function retryRecordings(
  ids: string[], cancel: AbortSignal, onStart: (id: string, position: number) => void,
  retry: (id: string) => Promise<HistoryEntry>
) {
  let saved = 0;
  let failed = 0;
  let error = "";
  for (const [index, id] of ids.entries()) {
    if (cancel.aborted) break;
    onStart(id, index + 1);
    try {
      await retry(id);
      saved++;
    } catch (err) {
      error = String(err);
      failed++;
    }
  }
  return { saved, failed, error, remaining: ids.length - saved - failed };
}
