import type { ReaderLine } from "./readerMarkdown";
export { readerLines, readerPlain, type ReaderLine } from "./readerMarkdown";
import { formatDurationSec } from "./format";
import type { MeetingDetail } from "./ipc";

export interface ReaderPage {
  id: string;
  label: string;
  tooltip?: string;
  text: string;
  rawText?: string | null;
}

const stamp = (s: number) => formatDurationSec(s).padStart(5, "0");
const join = (...items: Array<string | undefined>) => items.filter(Boolean).join("\n\n");

export function meetingMetadata(meeting: MeetingDetail): string {
  const date = new Date(meeting.startedAt);
  const speakers = meeting.speakerCount;
  return [
    Number.isNaN(date.getTime()) ? meeting.startedAt : date.toLocaleString(),
    stamp(meeting.durationSec),
    speakers ? String(speakers) + (speakers === 1 ? " speaker" : " speakers") : "",
  ].filter(Boolean).join(" · ");
}

/** Mirrors read_meeting_document. Saved card reports, speaker turns and
 * plain text stay distinct. A single available section needs no extra tabs. */
export function meetingPages(meeting: MeetingDetail): ReaderPage[] {
  const title = meeting.title.trim() || "Untitled meeting";
  const report = meeting.readerReport;
  const participants = Array.from(new Set([
    ...(meeting.speakers ?? []).map(person => person.name.trim()),
    ...meeting.segments.map(line => line.speaker.trim()),
  ].filter(Boolean)));
  const metadata = [meetingMetadata(meeting), participants.join(", ")].filter(Boolean).join(" · ");
  const header = join("# " + title, metadata, report?.brief ? "## Meeting Brief\n\n" + report.brief : "");
  const summary = meeting.summaryMarkdown.trim();
  const notes = report?.markdown.trim() ?? join(
    summary && !summary.startsWith("#") ? "## Summary\n\n" + summary : summary,
    meeting.notesMarkdown && "## Notes\n\n" + meeting.notesMarkdown,
    meeting.capturedNotesMarkdown && "## Your Notes\n\n" + meeting.capturedNotesMarkdown,
  );
  const extra: string[] = [];
  const sections = [
    ["topic", "Topic"], ["decision", "Decisions"], ["action_item", "Action Items"], ["question", "Questions"],
  ];
  for (const [kind, label] of sections) {
    const items = meeting.insights.filter(i => i.kind === kind && i.text.trim() && !notes.includes(i.text.trim()));
    if (!items.length) continue;
    extra.push("## " + label + "\n\n" + items.map(item => {
      const time = item.timestampSec == null ? "" : "[" + stamp(item.timestampSec) + "] ";
      return "- " + time + item.text.trim() + (item.owner ? " — " + item.owner : "");
    }).join("\n"));
  }
  const lines = meeting.segments.filter(line => line.text.trim());
  const turns = (plain: boolean) => lines.map(line => {
    const name = (line.speaker || "Speaker") + ":";
    return "[" + stamp(line.startSec) + "] " + (plain ? name : "**" + name + "**") + " " + line.text.trim();
  }).join(plain ? "\n" : "  \n");
  const transcript = "## Transcript\n\n" + (lines.length ? turns(false) : "No transcript captured for this meeting.");
  const pages: ReaderPage[] = [];
  const hasNotes = Boolean(report?.brief.trim() || notes || extra.length);
  const overview = join(header, notes, ...extra);
  if (hasNotes) pages.push({ id: "notes", label: "Summary & Notes", text: overview });
  if (lines.length || !hasNotes) {
    pages.push({ id: "transcript", label: "Transcript", text: join(header, transcript),
      rawText: lines.length ? join(title, metadata, turns(true)) : null });
  }
  if (hasNotes && lines.length) pages.push({ id: "full", label: "Full Document", text: join(overview, transcript) });
  return pages;
}

export function findText(text: string, query: string, exactCase: boolean, words: boolean): Array<[number, number]> {
  const literal = query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  if (!literal) return [];
  const pattern = words ? "(?<![\\p{L}\\p{N}_])" + literal + "(?![\\p{L}\\p{N}_])" : literal;
  return Array.from(text.matchAll(new RegExp(pattern, exactCase ? "gu" : "giu")), m => [m.index, m.index + m[0].length]);
}

function escapeText(value: string): string {
  return value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

export function readerHtml(title: string, lines: ReaderLine[]): string {
  function render(parts: ReaderLine["parts"]) {
    return parts.map(part => {
      let value = escapeText(part.text);
      if (part.code) value = "<code>" + value + "</code>";
      if (part.emphasis) value = "<em>" + value + "</em>";
      if (part.strike) value = "<del>" + value + "</del>";
      if (part.strong) value = "<strong>" + value + "</strong>";
      return value;
    }).join("");
  }
  const body = lines.map((line, i) => {
    if (line.rule) return "<hr>";
    if (line.cells) {
      const tag = line.header ? "th" : "td";
      const cells = line.cells.map(parts => "<" + tag + ">" + render(parts) + "</" + tag + ">").join("");
      return (line.header ? "<table>" : "") + "<tr>" + cells + "</tr>" +
        (lines[i + 1]?.cells && !lines[i + 1].header ? "" : "</table>");
    }
    return "<" + line.kind + ">" + render(line.parts) + "</" + line.kind + ">";
  }).join("\n");
  return '<!doctype html><html><head><meta charset="utf-8"><title>' + escapeText(title) +
    '</title><style>body{max-width:780px;margin:36px auto;padding:0 24px;color:#1d1d1f;background:white;font:16px/1.6 system-ui,sans-serif;overflow-wrap:anywhere}table{border-collapse:collapse;width:100%;table-layout:fixed}th,td{border:1px solid #bbb;padding:.3em;text-align:start}p,pre{margin:.24em 0;white-space:pre-wrap}h1,h2,h3{line-height:1.25;break-after:avoid}h2{border-bottom:1px solid #ddd;padding-bottom:.28em}blockquote{border-left:3px solid #bbb;padding-left:1em}code{background:#f3f3f4}@media print{body{padding:0;margin:0;max-width:none;font-size:11pt}}</style></head><body>' +
    body + "</body></html>";
}

export function printReader(title: string, lines: ReaderLine[]) {
  // An isolated print document excludes the underlying meeting list, dialogs and search results.
  const frame = document.createElement("iframe");
  frame.title = "Print preview";
  frame.style.cssText = "position:fixed;left:-200vw;top:0;border:0;width:800px;height:1100px";
  frame.onload = () => {
    const view = frame.contentWindow;
    if (!view) { frame.remove(); return; }
    view.addEventListener("afterprint", () => frame.remove(), { once: true });
    view.print();
    window.setTimeout(() => frame.remove(), 60_000);
  };
  frame.srcdoc = readerHtml(title, lines);
  document.body.append(frame);
}
