import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { MeetingRecoveryBanner, MeetingRecoveryDialog, type Recovery } from "../components/MeetingRecovery";
import { foregroundMeeting } from "../pages/MeetingFinalization";
import type { MeetingSummary } from "../lib/ipc";

const meeting = { id: "a", title: "Design sync", startedAt: "2025-01-01T00:00:00Z", spoolPath: "", audioBytes: 100 };
const recovery: Recovery = {
  meetings: [meeting], failure: "", scanning: false, scan: async () => {}, open: true, setOpen: vi.fn(),
  pending: null, setPending: vi.fn(), resolved: vi.fn(), discardId: "", setDiscardId: vi.fn(),
};

it("offers retry, keeps permanent deletion separate and identifies the interrupted meeting", () => {
  const failure = renderToStaticMarkup(<MeetingRecoveryBanner recovery={{ ...recovery, failure: "Drive unavailable" }} />);
  expect(failure).toContain("Drive unavailable");
  expect(failure).toContain("Retry");
  const render = (discardId: string) => renderToStaticMarkup(<MeetingRecoveryDialog
    recovery={{ ...recovery, discardId }} notify={vi.fn()} onChanged={vi.fn()} />);
  expect(render("")).not.toContain(">Discard permanently</button>");
  expect(render("other")).not.toContain(">Discard permanently</button>");
  const confirm = render("a");
  expect(confirm).toContain("Keep meeting");
  expect(confirm).toContain(">Discard permanently</button>");
  expect(confirm).toContain("Design sync");
  expect(confirm).toContain("captured audio");
});

it("leaves background meetings there on tab return and gives paused recordings priority", () => {
  const background = new Set(["a"]);
  const row = (id: string, status: MeetingSummary["status"]): MeetingSummary => ({
    id, status, title: "Sync", startedAt: meeting.startedAt, durationSec: 0,
    speakerCount: 0, wordCount: 0, hasNotes: false, hasInsights: false, engineLabel: "",
  });
  expect(foregroundMeeting([row("a", "processing")], background)).toBeUndefined();
  expect(foregroundMeeting([row("b", "processing"), row("c", "paused")], background)).toBeUndefined();
  expect(foregroundMeeting([row("a", "completed"), row("b", "processing")], background)?.id).toBe("b");
  expect(background.size).toBe(0);
});
