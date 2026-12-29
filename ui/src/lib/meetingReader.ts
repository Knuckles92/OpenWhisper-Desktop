import { formatDurationSec } from "./format";
import type { MeetingDetail } from "./ipc";

export interface ReaderPage {
  id: string;
  label: string;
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

export interface ReaderLine {
  kind: "h1" | "h2" | "h3" | "p" | "pre" | "blockquote";
  text: string;
  parts: Array<{ text: string; strong?: boolean; code?: boolean }>;
}

/** Keep markup inert. Only supported Markdown becomes formatting.
 * Links, images and arbitrary HTML never create active elements. */
export function readerLines(source: string, markdown = true): ReaderLine[] {
  let fenced = false;
  const lines: ReaderLine[] = [];
  for (const raw of source.split(/\r\n?|\n/)) {
    if (markdown && /^\s*```/.test(raw)) { fenced = !fenced; continue; }
    let kind: ReaderLine["kind"] = fenced ? "pre" : "p";
    let value = raw;
    const formatted = markdown && !fenced;
    if (formatted) {
      const heading = /^(#{1,6})\s+(.+)/.exec(raw);
      if (heading) {
        kind = heading[1].length === 1 ? "h1" : heading[1].length === 2 ? "h2" : "h3";
        value = heading[2];
      } else if (raw.startsWith("> ")) {
        kind = "blockquote";
        value = raw.slice(2);
      } else {
        value = raw.replace(/^(\s*)[-*+] +/, "$1• ");
      }
    }
    const parts = formatted ? value.trimEnd().split(/(\*\*[^*]+\*\*|`[^`]+`)/g).filter(Boolean).map(part =>
      part.startsWith("**") && part.endsWith("**") && part.length > 4 ? { text: part.slice(2, -2), strong: true }
        : part.startsWith("`") && part.endsWith("`") && part.length > 2 ? { text: part.slice(1, -1), code: true }
        : { text: part }) : [{ text: value }];
    lines.push({ kind, text: parts.map(part => part.text).join(""), parts });
  }
  return lines;
}

export function findText(text: string, query: string, exactCase: boolean, words: boolean): Array<[number, number]> {
  const literal = query.trim().replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  if (!literal) return [];
  const pattern = words ? "(?<![\\p{L}\\p{N}_])" + literal + "(?![\\p{L}\\p{N}_])" : literal;
  return Array.from(text.matchAll(new RegExp(pattern, exactCase ? "gu" : "giu")), m => [m.index, m.index + m[0].length]);
}

function escapeText(value: string): string {
  return value.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

export function readerHtml(title: string, lines: ReaderLine[]): string {
  const body = lines.map(line => {
    const content = line.parts.map(part => {
      const text = escapeText(part.text);
      return part.strong ? "<strong>" + text + "</strong>" : part.code ? "<code>" + text + "</code>" : text;
    }).join("");
    return "<" + line.kind + ">" + content + "</" + line.kind + ">";
  }).join("\n");
  return '<!doctype html><html><head><meta charset="utf-8"><title>' + escapeText(title) +
    '</title><style>body{max-width:780px;margin:36px auto;padding:0 24px;color:#1d1d1f;background:white;font:16px/1.6 system-ui,sans-serif;overflow-wrap:anywhere}p,pre{margin:.24em 0;white-space:pre-wrap}h1,h2,h3{line-height:1.25;break-after:avoid}h2{border-bottom:1px solid #ddd;padding-bottom:.28em}blockquote{border-left:3px solid #bbb;padding-left:1em}code{background:#f3f3f4}@media print{body{padding:0;margin:0;max-width:none;font-size:11pt}}</style></head><body>' +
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
