import { describe, expect, it } from "vitest";
import type { HistoryEntry, PairedRecordList } from "../lib/ipc";
import { locationLabel, mergeCopies, recordKey, removePairedCopy } from "../lib/pairedRecords";

const entry: HistoryEntry = {
  id: "d1", title: "Note", text: "An edit", rawText: "an edit", ref: "R-001",
  source: "dictation", createdAt: "2026-11-14T12:10:01Z", modelId: "Model",
  wordCount: 2, durationMs: 2200, cleanedUp: true, starred: false, tags: [],
};

const list: PairedRecordList = {
  host: "Desk", scope: "session", recordings: ["d1"], meetings: [],
  dictations: [{ ...entry, text: "Old copy", ref: undefined }],
};

describe("Paired record display", () => {
  it("keeps local edits and reference when both computers have a copy", () => {
    const rows = mergeCopies([entry], list.dictations, list);
    expect(rows).toHaveLength(1);
    expect(rows[0]).toMatchObject({ text: "An edit", ref: "R-001", alsoOn: { hasAudio: true } });
    expect(locationLabel(rows[0])).toBe("Also on Desk");
    expect(entry.alsoOn).toBeUndefined();
    expect(locationLabel(mergeCopies([], list.dictations, list)[0])).toBe("On Desk");
  });

  it("never merges an incoming record from a third computer with an outbound copy", () => {
    const other = { ...entry, originDeviceId: "another", originDeviceName: "Tablet", createdAt: "2026-10-01T00:00:00Z" };
    const rows = mergeCopies([other], list.dictations, list);
    expect(rows.map(locationLabel)).toEqual(["On Desk", "From Tablet"]);
    expect(recordKey(rows[0])).not.toBe(recordKey(rows[1]));
    expect(rows[0].ref).toBeUndefined();
  });

  it("does not route local deletions to a paired host", async () => {
    await expect(removePairedCopy(mergeCopies([entry], list.dictations, list)[0])).rejects.toThrow("No paired copy");
  });
});
