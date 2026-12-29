import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { MeetingReaderEditor } from "../components/MeetingReaderEditor";
import type { MeetingDetail } from "../lib/ipc";
import { previewReaderEdit, readerDraft, readerRoster, selectReaderTurns, TURNS_PER_PAGE } from "../lib/readerDraft";
import { meetingPages } from "../lib/meetingReader";

it("keeps the transcript editor bounded while saving an entire four-hour transcript", () => {
  const segments = Array.from({ length: 7200 }, (_, i) => ({
    id: "turn-" + i, speaker: "Speaker " + (i % 8), speakerColor: "",
    startSec: i * 2, endSec: i * 2 + 2, text: "A brief synthetic phrase " + i,
  }));
  const meeting: MeetingDetail = {
    id: "fake", ref: "M-001", title: "Long meeting", status: "completed",
    startedAt: "2026-01-01T00:00:00Z", durationSec: 14400, speakerCount: 8,
    wordCount: 36000, hasNotes: false, hasInsights: false, engineLabel: "Local", summaryMarkdown: "", insights: [], segments,
  };
  const [transcript] = meetingPages(meeting);
  const html = renderToStaticMarkup(<MeetingReaderEditor meeting={meeting} mode="edit" onClose={() => {}} onSaved={() => {}} />);
  const turns = new Map(segments.map(s => [s.id, { id: s.id, speaker: "Pat", text: "Corrected " + s.id }]));
  const edit = readerDraft(meeting, meeting.title, "", readerRoster(meeting), turns);
  const next = previewReaderEdit(meeting, edit);
  const options = html.match(/value="turn-/g)?.length ?? 0;
  expect(transcript.text).toContain("A brief synthetic phrase 7199");
  expect(edit.lines).toHaveLength(segments.length);
  expect(next.segments.every(s => s.text === "Corrected " + s.id && s.speaker === "Pat")).toBe(true);
  expect(options).toBe(2 * TURNS_PER_PAGE);
  expect(html).toContain("Lines 7151–7200");
  expect(html).toContain("Select all lines");

  const first = segments.slice(0, TURNS_PER_PAGE);
  const last = segments.slice(-TURNS_PER_PAGE);
  const selected = selectReaderTurns(["turn-0", "turn-2"], last, ["turn-7199"]);
  expect(selectReaderTurns(selected, first, ["turn-2"])).toEqual(["turn-7199", "turn-2"]);
});
