import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { TranscriptViewerModal } from "../components/TranscriptViewerModal";
import { meetingCardActions, meetingCardWarning } from "../components/MeetingSidebarCard";
import { annotateMeeting, getMeetingDetail, listMeetings, type MeetingDetail } from "../lib/ipc";
import { activeReaderPage, findOtherPage, readerSearchText } from "../lib/readerCommands";
import { MeetingReaderEditor } from "../components/MeetingReaderEditor";
import { previewReaderEdit, readerDraft, readerRoster } from "../lib/readerDraft";
import { meetingPages, readerLines, readerHtml, readerPlain, findText } from "../lib/meetingReader";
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
  it("offers the right actions for each local, hosted and remote meeting", () => {
    const actions = (item: MeetingDetail) => meetingCardActions(item).filter(a => !a.disabled).map(a => a.action);
    expect(actions({...meeting, hasRecordingFolder: true})).toEqual([
      "read", "web", "edit", "copy", "reference", "folder", "notes", "delete",
    ]);
    expect(actions({...meeting, originDeviceId: "client", ref: undefined})).toEqual(["read", "copy", "delete"]);
    expect(actions({...meeting, storedOn:{host:"Remote", scope:"scope", hasAudio:true}})).toEqual(["read", "delete"]);
    const empty = { ...meeting, hasAudio: false, hasRecordingFolder:false, wordCount: 0 };
    expect(actions(empty)).not.toContain("copy");
    expect(actions(empty)).not.toContain("folder");
    expect(meetingCardWarning(empty)).toContain("No audio or transcript");
    expect(meetingCardWarning({...empty, failedStart:true})).toContain("failed to start");
  });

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
    expect(html).toContain("Open meeting");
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
    const card = (await listMeetings()).find(m => m.id === id);
    expect(card?.agentBadge).toEqual({ summary: "Status", tags: ["team"], author: "User", linkCount: 0 });
    expect(JSON.stringify(card)).not.toContain("Ask Pat");
    expect(meetingPages(edited)).toEqual(meetingPages(original));
    const render = (mode: "agent" | "edit") => renderToStaticMarkup(<MeetingReaderEditor
      meeting={edited} mode={mode} onSaved={() => {}} onClose={() => {}} />);
    expect(render("agent")).toContain("Ask Pat");
    expect(render("agent")).toContain("Clear…");
    expect(render("agent")).toContain("Copy Notes");
    expect(render("edit")).not.toContain("Ask Pat");
    expect(render("edit")).toContain("Meeting title");
    await annotateMeeting(id, { action: "clear" });
    expect((await getMeetingDetail(id))?.agentAnnotation).toBeUndefined();
    expect((await listMeetings()).find(m => m.id === id)?.agentBadge).toBeUndefined();
    await expect(annotateMeeting("missing", { action: "clear" })).rejects.toThrow();
  });

  it("offers opening only web references while allowing copies of all external IDs", () => {
    const detail = {...meeting, agentAnnotation: {
      summary: null, notes: "Private", tags: [], author: "Assistant", external_refs: [
        {system: "Tracker", id: "1", url: "https://example.invalid/1"},
        {system: "Wiki", id: "2", url: "obsidian://open/2"},
        {system: "Tasks", id: "3"},
      ],
    }};
    const html = renderToStaticMarkup(<MeetingReaderEditor mode="agent" meeting={detail}
      onClose={() => {}} onSaved={() => {}} />);
    expect(html).toContain("By Assistant");
    expect(html).toContain("Tasks:3");
    expect(html.match(/Open link/g)).toHaveLength(1);
    expect(html.match(/Copy reference/g)).toHaveLength(3);
    expect(html).not.toContain('href="obsidian:');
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

  it("counts literal pipes in tables without counting the column borders", () => {
    const search = readerSearchText(readerLines("A | B\n--- | ---\nx\\|y | **done**"));
    expect(search).toBe("A\nB\nx|y\ndone");
    expect(findText(search, "|", false, false)).toEqual([[5, 6]]);
    expect(findText(search, "done", false, true)).toEqual([[8, 12]]);
  });

  it("matches the offscreen reader's list, plain-text copy, emphasis and paragraph examples", () => {
    expect(readerPlain(readerLines("## a.mp3\n\nHello **there**"))).toBe("a.mp3\nHello there");
    expect(readerPlain(readerLines("## Topics\n\n- [x] done\n- [ ] send"))).toBe("Topics\ndone\nsend");
    expect(readerPlain(readerLines("Hello\nworld\n\nhello **test**\n\none  \ntwo"))).toBe("Hello world\nhello test\none\ntwo");
    expect(readerPlain(readerLines("[01:11] First\n[01:12] Second"))).toBe("[01:11] First\n[01:12] Second");
    const rows = readerLines("Name | Status\n--- | ---\n*Sam* | ~~Late~~ [ready](https://example.org)");
    expect(readerPlain(rows)).toBe("Name\nStatus\nSam\nLate ready");
    const html = readerHtml("Tasks", rows);
    expect(html).toContain("<td><em>Sam</em></td><td><del>Late</del> ready</td>");
    expect(html).not.toContain("https://");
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
    expect(findText("abc ab abd", " ab ", false, false)).toEqual([[3, 7]]);
    expect(findText("C++ C++", "C++", false, false)).toEqual([[0, 3], [4, 7]]);
    expect(findText("Case case cases", "case", true, true)).toEqual([[5, 9]]);
    expect(findText("Café CAFÉ caféine", "café", false, true)).toEqual([[0, 4], [5, 9]]);
  });

  it("renders the chosen page and version in a new reader, with safe Markdown on standalone transcripts", () => {
    const pages = [{id: "first", label: "First", text: "Overview"},
      {id: "second", label: "Second", text: "Edited", rawText: "## Raw\n**word** <img src=x>"}];
    const html = renderToStaticMarkup(<TranscriptViewerModal open standalone title="Interview"
      text="" initialPageId="second" initialRaw pages={pages} onClose={() => {}} />);
    expect(html).toContain("<strong>word</strong>");
    expect(html).toContain("&lt;img src=x&gt;");
    expect(html).not.toContain("Overview");
    expect(html).not.toContain("Open in separate window");
    expect(html).toContain("Copy plain text");
    const single = renderToStaticMarkup(<TranscriptViewerModal open title="One"
      text="## Topic\n**Hello**" onClose={() => {}} />);
    expect(single).toContain("<strong>Hello</strong>");
    expect(single).not.toContain("## Topic");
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
