import { afterEach, expect, it, vi } from "vitest";
import { exportSelection, initialDates } from "../components/ExportScope";
import { exportableMeetings, meetingLabel, meetingTargets } from "../lib/meetingArchive";
import { cancelMeetingExport, exportMeetingCollection, listMeetings, type MeetingSummary } from "../lib/ipc";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke, Channel: class {} }));
afterEach(() => { vi.unstubAllGlobals(); invoke.mockReset(); });

it("loads every local page, including saved partial meetings and excluding live and paired rows", async () => {
  const [base] = await listMeetings();
  const items: MeetingSummary[] = [
    ...Array.from({ length: 501 }, (_, i) => ({ ...base, id: String(i) })),
    { ...base, id: "paired", originDeviceId: "pc" },
    { ...base, id: "paused", status: "paused" },
    { ...base, id: "processing", status: "processing" },
    { ...base, id: "recording", status: "live" },
    { ...base, id: "saved", status: "needs_recovery" },
  ];
  const result = await exportableMeetings(async ({ limit = 0, offset = 0, localOnly } = {}) => {
    expect(localOnly).toBe(true);
    return items.slice(offset, offset + limit);
  });
  expect(result).toHaveLength(502);
  expect(result.at(-1)?.id).toBe("saved");
});

it("uses inclusive local dates, excludes invalid dates only when filtering and keeps explicit selections", async () => {
  const [base] = await listMeetings();
  const dates = initialDates(new Date(2024, 2, 31));
  expect(dates).toEqual({ from: "2024-02-29", to: "2024-03-31", filter: false });
  const rows = [
    { ...base, id: "first", startedAt: new Date(2024, 1, 29).toISOString() },
    { ...base, id: "last", startedAt: new Date(2024, 2, 31, 23, 59, 59).toISOString() },
    { ...base, id: "empty", startedAt: "2024-03-01T11:00:00", wordCount: 0 },
    { ...base, id: "outside", startedAt: "2024-04-01T00:00:00" },
    { ...base, id: "unknown", startedAt: "?" },
  ];
  expect(meetingTargets(rows, null, dates, false)).toEqual(rows);
  dates.filter = true;
  expect(meetingTargets(rows, null, dates, true)).toEqual(rows.slice(0, 2));
  expect(meetingTargets(rows, null, dates, false)).toEqual(rows.slice(0, 3));
  expect(meetingTargets(rows, new Set(["empty", "outside"]), dates, true)).toEqual(rows.slice(2, 4));
  expect(meetingLabel(rows[0])).toContain("2024-02-29 00:00");
  expect(meetingLabel(rows[4])).toContain("unknown date");
});

it("does not clear checked items outside search results", () => {
  const original = new Set(["hidden"]);
  const visible = [{ id: "found", label: "Budget" }];
  const checked = exportSelection(original, visible, true);
  expect([...checked]).toEqual(["hidden", "found"]);
  expect(exportSelection(checked, visible, false)).toEqual(original);
  expect([...original]).toEqual(["hidden"]);
});

it("sends the chosen mode, section flags, progress and cancellation for the same request", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  const progress = vi.fn();
  const update = { done: 1, total: 2, title: "Planning" };
  for (const mode of ["combined", "separate", "zip"] as const) {
    const options = { requestId: crypto.randomUUID(), mode, format: "md", ids: ["a", "b"],
      includeTranscript: false, includeIntelligence: true } as const;
    const payload = { ...options, ids: [...options.ids] };
    invoke.mockImplementationOnce((_, args) => { args.onProgress.onmessage(update); return null; });
    expect(await exportMeetingCollection(payload, progress)).toBeNull();
    expect(invoke).toHaveBeenLastCalledWith("export_meeting_collection", {
      ...payload, onProgress: expect.objectContaining({ onmessage: progress }),
    });
    expect(progress).toHaveBeenCalledWith(update);
    await cancelMeetingExport(payload.requestId);
    expect(invoke).toHaveBeenLastCalledWith("cancel_meeting_export", { requestId: payload.requestId });
  }
});
