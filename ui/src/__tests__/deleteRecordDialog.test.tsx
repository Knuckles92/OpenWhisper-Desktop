import { renderToStaticMarkup } from "react-dom/server";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { confirmDeletion, DeleteRecordDialog } from "../components/DeleteRecordDialog";
import { DEFAULT_CORE_SETTINGS, getCoreSettings, type HistoryEntry, type MeetingSummary } from "../lib/ipc";

vi.mock("../lib/ipc", async importOriginal => ({
  ...await importOriginal<typeof import("../lib/ipc")>(),
  getCoreSettings: vi.fn(),
}));

const entry: HistoryEntry = {
  id: "d1", title: "Draft", text: "Draft", rawText: "Draft", source: "dictation",
  createdAt: "2026-12-28", durationMs: 1000, wordCount: 1, modelId: "local",
  tags: [], cleanedUp: false, starred: false, audioPath: "draft.wav",
};
const meeting: MeetingSummary = {
  id: "m1", title: "Planning", startedAt: "2026-12-28", status: "completed",
  durationSec: 120, speakerCount: 2, wordCount: 100, hasNotes: true,
  hasInsights: false, engineLabel: "Local",
};
const host = { host: "Studio", scope: "paired-device", hasAudio: true };
const dialog = (item: HistoryEntry | MeetingSummary) => renderToStaticMarkup(
  <DeleteRecordDialog item={item} onCancel={vi.fn()} onDelete={vi.fn()} onWarning={vi.fn()} />
);

describe("record deletion confirmation", () => {
  const prefs = vi.mocked(getCoreSettings);
  beforeEach(() => {
    prefs.mockReset().mockResolvedValue({
      ...DEFAULT_CORE_SETTINGS, confirm_history_entry_delete: false, confirm_meeting_delete: false,
    });
  });

  it("reads the matching local preference again on each click", async () => {
    prefs.mockResolvedValue({ ...DEFAULT_CORE_SETTINGS, confirm_history_entry_delete: false });
    expect(await confirmDeletion(entry)).toBe(false);
    expect(await confirmDeletion(meeting)).toBe(true);
    prefs.mockResolvedValue({ ...DEFAULT_CORE_SETTINGS, confirm_meeting_delete: false });
    expect(await confirmDeletion(entry)).toBe(true);
    expect(await confirmDeletion(meeting)).toBe(false);
    expect(dialog(entry)).toContain("local History entries");
    expect(dialog(meeting)).toContain("local meetings");
    expect(dialog(meeting)).not.toContain("checked=");
  });

  it("requires confirmation when settings cannot be read", async () => {
    prefs.mockRejectedValue(new Error("unavailable"));
    expect(await confirmDeletion(entry)).toBe(true);
    expect(await confirmDeletion(meeting)).toBe(true);
  });

  it("offers file removal for saved captures and hides it for a text-only meeting", () => {
    const textOnly = { ...meeting, hasAudio: false, hasRecordingFolder: false };
    expect(dialog(textOnly)).not.toContain("Also delete the saved meeting");
    expect(dialog({ ...textOnly, hasRecordingFolder: true })).toContain("Also delete the saved meeting");
  });

  for (const item of [entry, meeting]) {
    it("always confirms paired and remotely owned records for " + item.title, async () => {
      for (const location of [
        { storedOn: host }, { alsoOn: host }, { originDeviceId: "client" }, { originDeviceName: "Laptop" },
      ]) {
        const copy = { ...item, ...location };
        expect(await confirmDeletion(copy)).toBe(true);
        expect(dialog(copy)).not.toContain("ask me again");
      }
      expect(prefs).not.toHaveBeenCalled();
    });
  }

  it("warns about the only recording before discarding a pending retry", async () => {
    const retry: HistoryEntry = { ...entry, source: "failed_recording" };
    expect(await confirmDeletion(retry)).toBe(true);
    const html = dialog(retry);
    expect(html).toContain("only copy");
    expect(html).not.toContain("ask me again");
    expect(prefs).not.toHaveBeenCalled();
  });
});
