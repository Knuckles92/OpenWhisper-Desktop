import { describe, expect, it } from "vitest";
import { calendarHighlights, historyPages, meetingPages, retryPage, retryRecordings } from "../lib/historyControls";
import type { HistoryEntry, MeetingSummary } from "../lib/ipc";

const entries = (count: number): HistoryEntry[] => Array.from({length: count}, (_, index) => ({
  id: String(index), source: "failed_recording", title: "Recording", createdAt: "2026-12-30",
  text: "", rawText: "", durationMs: 13000, wordCount: 0, modelId: "", tags: [],
  starred: false, cleanedUp: false, audioPath: `recording_${index}.wav`,
}));

describe("History and retry controls", () => {
  it("keeps the largest milestone star per day and each agenda badge", () => {
    const rows = Array.from({length: 2001}, (_, i) => ({id: String(i + 1), dayKey: "2026-12-31"}));
    const { marks, days } = calendarHighlights(rows, new Date(2026, 11, 31));
    expect([...marks.keys()]).toEqual(["1", "10", "50", "100", "250", "500", "1000", "2000"]);
    expect(marks.get("1")).toBe("Your first recording");
    expect(days.get("2026-12-31")).toBe("Your 2000th recording");
  });

  it("keeps a streak through the first empty day including the year boundary", () => {
    const rows = ["2026-12-28", "2026-12-30", "2026-12-31"].map(dayKey => ({id: dayKey, dayKey}));
    expect(calendarHighlights(rows, new Date(2026, 11, 31)).streak).toBe(2);
    expect(calendarHighlights(rows, new Date(2027, 0, 1)).streak).toBe(2);
    expect(calendarHighlights(rows, new Date(2027, 0, 2)).streak).toBe(0);
  });

  it("loads every page for export and calendar without repeating entries", async () => {
    const all = entries(1128);
    all[500] = all[499];
    const rows = await historyPages(async ({offset = 0, limit = 0} = {}) =>
      all.slice(offset, offset + limit));
    expect(rows).toHaveLength(1127);
    expect(rows.at(-1)?.id).toBe("1127");
  });

  it("shows three failures at once and retries available local audio across every page", () => {
    const rows = entries(8);
    rows[1].audioPath = undefined;
    rows[3].originDeviceId = "host";
    const result = retryPage(rows, 3);
    expect(result.page).toBe(2);
    expect(result.shown).toEqual(rows.slice(6));
    expect(result.available).toEqual(["0", "2", "4", "5", "6", "7"]);
  });

  it("keeps older meetings in the calendar", async () => {
    const meetings = Array.from({length: 505}, (_, i) => ({id: String(i)} as MeetingSummary));
    const result = await meetingPages(async ({offset = 0, limit = 0} = {}) => meetings.slice(offset, offset + limit));
    expect(result).toEqual(meetings);
  });

  it("leaves untouched recordings queued after cancellation and reports earlier failures", async () => {
    const rows = entries(6);
    const cancel = new AbortController();
    const attempts: string[] = [];
    const result = await retryRecordings(retryPage(rows, 0).available, cancel.signal,
      id => attempts.push(id), async id => {
        if (id === "1") throw new Error("Unavailable");
        if (id === "2") cancel.abort();
        return rows[Number(id)];
      });
    expect(attempts).toEqual(["0", "1", "2"]);
    expect(result).toMatchObject({ saved: 2, failed: 1, remaining: 3 });
  });
});
