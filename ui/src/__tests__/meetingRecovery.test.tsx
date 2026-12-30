import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { MeetingRecoveryBanner, MeetingRecoveryDialog, type Recovery } from "../components/MeetingRecovery";
import { FinishingMeeting, foregroundMeeting } from "../pages/MeetingFinalization";
import { formatMeetingClock } from "../lib/format";
import type { MeetingSummary } from "../lib/ipc";

const meeting = { id: "a", title: "Design sync", startedAt: "2025-01-01T00:00:00Z", spoolPath: "", audioBytes: 100 };
const recovery: Recovery = {
  meetings: [meeting], failure: "", scanning: false, scan: async () => {}, open: true, setOpen: vi.fn(),
  pending: null, setPending: vi.fn(), resolved: vi.fn(), discardId: "", setDiscardId: vi.fn(),
};

it("offers Skip only while waiting for external meeting insights", () => {
  const render = (status: string, can_skip?: boolean) => renderToStaticMarkup(<FinishingMeeting
    run={{
      id: meeting.id, title: meeting.title, backgroundAvailable: false,
      finalization: { status, can_skip, detail: "", headline: "", steps: [], updated_at: "" },
    }}
    onBackground={vi.fn()}
  />);
  expect(render("running", true)).toContain("Skip waiting for assistant");
  expect(render("running")).not.toContain("Skip waiting");
  expect(render("complete", true)).not.toContain("Skip waiting");
});

it("uses a stable recording clock on the mode rail and the meeting page", () => {
  expect(formatMeetingClock(7)).toBe("00:07");
  expect(formatMeetingClock(3599)).toBe("59:59");
  expect(formatMeetingClock(3601)).toBe("1:00:01");
});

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

it("keeps a disconnected recording visible and prevents stale discard confirmation", () => {
  const offline = { ...meeting, unavailable: true, spoolPath: "E:\\Archive\\meeting" };
  const render = (mixed: boolean) => renderToStaticMarkup(<MeetingRecoveryDialog
    recovery={{ ...recovery, discardId: offline.id, meetings: mixed ? [offline, { ...meeting, id: "other" }] : [offline] }}
    notify={vi.fn()} onChanged={vi.fn()} />);
  const html = render(false);
  expect(html).toContain("Reconnect the drive");
  expect(html).toContain(offline.spoolPath);
  expect(html).toContain("Retry");
  expect(html).not.toContain("Discard");
  expect(html).not.toContain("Finalize");
  expect(render(true)).toContain("Finalize");
  expect(render(true)).toContain(">Discard</button>");
});
