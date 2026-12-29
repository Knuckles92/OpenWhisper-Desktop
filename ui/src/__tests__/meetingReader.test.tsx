import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { TranscriptViewerModal } from "../components/TranscriptViewerModal";
import { annotateMeeting, getMeetingDetail, type MeetingDetail } from "../lib/ipc";
import { activeReaderPage, findOtherPage } from "../lib/readerCommands";
import { MeetingReaderEditor } from "../components/MeetingReaderEditor";
import { previewReaderEdit, readerDraft, readerRoster } from "../lib/readerDraft";
import { meetingPages, readerLines, readerHtml, findText } from "../lib/meetingReader";
import { readerPdf } from "../lib/readerPdf";

const meeting: MeetingDetail = {
  id: "m-1", ref: "M-001", title: "Project update", status: "completed",
  startedAt: "2026-11-05T18:00:00Z", durationSec: 3700, speakerCount: 2, wordCount: 6,
  hasNotes: true, hasInsights: true, engineLabel: "Local", summaryMarkdown: "Existing summary",
  readerReport: { brief: "Choose a date", markdown: "## Summary\n\nExisting summary\n\n## Notes\n\nHost note\n\n## Custom Reports\n\n### Budget\n\nReady." },
  insights: [{ id: "1", kind: "action_item", text: "Confirm dates", owner: "Pat", timestampSec: 19 }],
  segments: [
    { id: "s-1", speaker: "Pat", startSec: 5, endSec: 6, speakerColor: "", text: "Looks good" },
    { id: "s-2", speaker: "Ali", startSec: 3601, endSec: 3602, speakerColor: "", text: "Agreed" },
  ],
};

describe("meeting reader", () => {
  it("keeps a brief on all pages and emits each saved report and timestamped speaker turn once", () => {
    const pages = meetingPages(meeting);
    expect(pages.map(p => p.label)).toEqual(["Summary & Notes", "Transcript", "Full Document"]);
    for (const page of pages) expect(page.text).toContain("Choose a date");
    const [notes, transcript, full] = pages;
    expect(notes.text).toContain("### Budget");
    expect(notes.text).toContain("[00:19] Confirm dates — Pat");
    expect(notes.text).not.toContain("Looks good");
    expect(transcript.text).not.toContain("Existing summary");
    expect(transcript.rawText).toContain("[1:00:01] Ali: Agreed");
    expect(full.text.match(/Existing summary/g)).toHaveLength(1);
    expect(full.text.match(/Project update/g)).toHaveLength(1);
    expect(full.text).toContain("[00:05] **Pat:** Looks good");
  });

  it("uses a single page for notes only, transcript only and empty meetings", () => {
    expect(meetingPages({ ...meeting, segments: [] }).map(page => page.id)).toEqual(["notes"]);
    const bare = { ...meeting, readerReport: undefined, insights: [], summaryMarkdown: "" };
    expect(meetingPages(bare).map(page => page.id)).toEqual(["transcript"]);
    const [empty] = meetingPages({ ...bare, segments: [] });
    expect(empty.text).toContain("No transcript captured");
    expect(empty.rawText).toBeNull();
    const [legacy] = meetingPages({ ...bare, notesMarkdown: "Saved edit", capturedNotesMarkdown: "- [00:33] Quote" });
    expect(legacy.text).toContain("Saved edit");
    expect(legacy.text).toContain("[00:33] Quote");
    const [briefOnly] = meetingPages({ ...bare, readerReport: { brief: "Goals", markdown: "" },
      capturedNotesMarkdown: "### Meeting Brief\nGoals", segments: [] });
    expect(briefOnly.text.match(/Goals/g)).toHaveLength(1);
  });

  it("renders headings, names and a reference safely and shows local actions only on this device", () => {
    const render = (detail: MeetingDetail) => renderToStaticMarkup(<TranscriptViewerModal open title={detail.title}
      meeting={detail} text="" onReviewMeeting={() => {}} onClose={() => {}} />);
    const html = render(meeting);
    for (const label of ["Summary &amp; Notes", "Sections", "M-001", "Copy full meeting", "Open Web", ">Edit<", "Budget"]) {
      expect(html).toContain(label);
    }
    expect(html).not.toContain("## Summary");
    const paired = render({ ...meeting, originDeviceId: "host" });
    expect(paired).not.toContain("Open Web");
    expect(paired).not.toContain(">Edit<");
    for (const label of ["Agent Notes", "Show Recording Folder"]) {
      expect(html).toContain(label);
      expect(paired).not.toContain(label);
    }
    expect(paired).toContain("Refresh Meeting (F5)");
    expect(html).toContain("Find in document");
  });

  it("keeps the transcript selected when notes are added or the title changes, falling back for a removed page", () => {
    const old = meetingPages({ ...meeting, readerReport: undefined, summaryMarkdown: "", insights: [] });
    const updated = meetingPages({ ...meeting, title: "Renamed" });
    expect(activeReaderPage(updated, old[0].id)).toBe(updated[1]);
    expect(activeReaderPage(old, "notes")).toBe(old[0]);
    expect(activeReaderPage(undefined)).toBeUndefined();
    expect(findOtherPage(updated, updated[0], "agreed", false, true, true)).toEqual({ page: updated[1], count: 1 });
    expect(findOtherPage(updated, updated[0], "agreed", true, true, true)).toBeUndefined();
    expect(findOtherPage(updated, updated[1], "Budget", true, true, true)?.page.id).toBe("notes");
  });

  it("separates agent annotations from report text and meeting notes, including after clear", async () => {
    const id = "mtg-201";
    const original = (await getMeetingDetail(id))!;
    const saved = await annotateMeeting(id, { action: "save", summary: "Status", notes: "Ask Pat", tags: ["team"] });
    const edited = (await getMeetingDetail(id))!;
    expect(edited.agentAnnotation).toEqual(saved);
    expect(meetingPages(edited)).toEqual(meetingPages(original));
    const render = (mode: "agent" | "edit") => renderToStaticMarkup(<MeetingReaderEditor
      meeting={edited} mode={mode} onSaved={() => {}} onClose={() => {}} />);
    expect(render("agent")).toContain("Ask Pat");
    expect(render("agent")).toContain("Clear…");
    expect(render("edit")).not.toContain("Ask Pat");
    expect(render("edit")).toContain("Meeting title");
    await annotateMeeting(id, { action: "clear" });
    expect((await getMeetingDetail(id))?.agentAnnotation).toBeUndefined();
    await expect(annotateMeeting("missing", { action: "clear" })).rejects.toThrow();
  });

  it("escapes source text in printable HTML and keeps raw and plain text distinct", () => {
    const source = "## Notes\n\n**Pat:** <script>alert(1)</script>\n![](https://example.com/image)";
    const lines = readerLines(source);
    const html = readerHtml("</title><img>", lines);
    expect(html).toContain("<h2>Notes</h2>");
    expect(html).toContain("<strong>Pat:</strong> &lt;script&gt;");
    expect(html).not.toMatch(/<script|<img/);
    expect(readerLines(source, false).map(line => line.text).join("\n")).toBe(source);
    expect(lines[2].text).toBe("Pat: <script>alert(1)</script>");
  });

  it("stages edits by turn, retains unassigned speakers, and rejects stale or invalid batches", () => {
    const roster = [...readerRoster(meeting), { name: "Sam" }, { name: "Morgan" }];
    const turns = new Map([
      ["s-2", { id: "s-2", speaker: "Sam", text: "Second" }],
      ["s-1", { id: "s-1", speaker: "Sam", text: "First" }],
    ]);
    const edit = readerDraft(meeting, "Renamed", "Notes", roster, turns);
    expect(edit.lines.map(l => l.id)).toEqual(["s-1", "s-2"]);
    expect(edit.speakers).toEqual([{ name: "Sam" }, { name: "Morgan" }]);
    const next = previewReaderEdit(meeting, edit);
    expect(next.title).toBe("Renamed");
    expect(next.segments.map(l => l.speaker)).toEqual(["Sam", "Sam"]);
    expect(next.segments.map(l => l.text)).toEqual(["First", "Second"]);
    expect(next.speakers?.some(s => s.name === "Morgan")).toBe(true);
    expect(meetingPages(next)[0].text).toContain("Morgan");
    expect(() => previewReaderEdit(next, edit)).toThrow("Refresh");
    expect(() => previewReaderEdit(meeting, { ...edit, lines: [...edit.lines, { id: "missing" }] })).toThrow();
    expect(meeting.segments[0].text).toBe("Looks good");
    const assign = readerDraft(next, next.title, "Notes", readerRoster(next), new Map([
      ["s-1", { id: "s-1", useChannel: true }], ["s-2", { id: "s-2", speaker: "Morgan" }],
    ]));
    expect(previewReaderEdit(next, assign).segments.map(l => l.speaker)).toEqual(["Others", "Morgan"]);
    const html = renderToStaticMarkup(<MeetingReaderEditor meeting={next} mode="edit" onSaved={() => {}} onClose={() => {}} />);
    for (const label of ["Add speaker", "Morgan", "Assign several lines", "Transcript line"]) expect(html).toContain(label);
  });

  it("matches escaped queries, case and whole words against visible text", () => {
    expect(findText("C++ C++", "C++", false, false)).toEqual([[0, 3], [4, 7]]);
    expect(findText("Case case cases", "case", true, true)).toEqual([[5, 9]]);
    expect(findText("Café CAFÉ caféine", "café", false, true)).toEqual([[0, 4], [5, 9]]);
  });

  it("emits searchable vector text, paginates and indexes mixed Unicode rows by byte offset", async () => {
    const mock = {
      canvas: {}, measureText: (text: string) => ({width: text.length * 6}),
      scale: vi.fn(), fillRect: vi.fn(), fillText: vi.fn(),
    };
    Object.assign(mock.canvas, {
      toDataURL: () => "data:image/jpeg;base64," + btoa("\xff\xd8\0\xff\xd9"),
    });
    vi.stubGlobal("document", {createElement: () => ({getContext: () => mock})});
    try {
      const rows = readerLines("# Plan\n\n" + "A **test** (one) \\ / café\n".repeat(56));
      const plain = atob(await readerPdf(rows));
      expect(plain).toContain("/Count 2");
      expect(plain).toContain("/Filter /FlateDecode");
      const one = atob(await readerPdf(readerLines("A **test**")));
      expect(one).toContain("/bold 11 Tf <74657374> Tj");
      expect(plain).not.toContain("/Subtype /Image");
      expect(plain.length).toBeLessThan(10_000);
      const pdf = atob(await readerPdf([...rows, ...readerLines("Hello 世界 🚀")]));
      expect(pdf).toContain("<4e16>");
      expect(pdf).toContain("<d83dde80>");
      expect(pdf).toContain("/ToUnicode");
      expect(pdf.match(/\/Subtype \/Image/g)).toHaveLength(1);
      const index = Number(pdf.match(/startxref\n(\d+)/)?.[1]);
      expect(pdf.slice(index, index + 4)).toBe("xref");
      const offsets = pdf.slice(index).split("\n");
      const count = Number(offsets[1].split(" ")[1]);
      for (let i = 1; i < count; i++) {
        const start = Number(offsets[i + 2].slice(0, 10));
        expect(pdf.slice(start).startsWith(i + " 0 obj\n")).toBe(true);
      }
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
