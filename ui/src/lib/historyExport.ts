import { formatAudioDuration, formatBytes } from "./format";
import { calendarDay } from "./historyControls";
import { serializeHistoryEntries, type HistoryDocument, type HistoryEntry, type HistoryExportFormat } from "./ipc";

export type HistoryOutput = {
  format: HistoryExportFormat;
  cleaned: boolean;
  raw: boolean;
};

// Different computers may have the same database ID.
export function exportKey(e: HistoryEntry) {
  return JSON.stringify([e.id, e.storedOn?.scope, e.originDeviceId || e.originDeviceName]);
}

function dateOf(e: HistoryEntry) {
  const date = new Date(/^\d{4}-\d\d-\d\d$/.test(e.createdAt) ? e.createdAt + "T00:00" : e.createdAt);
  return Number.isFinite(date.getTime()) ? date : undefined;
}

export function exportTargets(
  entries: HistoryEntry[],
  checked: Set<string> | undefined,
  dates: { filter: boolean; from: string; to: string },
  audioOnly: boolean,
) {
  return entries.filter(e => {
    if (checked) return checked.has(exportKey(e));
    if (audioOnly && !(e.audioPath || e.storedOn?.hasAudio || e.alsoOn?.hasAudio)) return false;
    if (!dates.filter) return true;
    const date = dateOf(e);
    if (!date) return false;
    const day = calendarDay(date);
    return (!dates.from || day >= dates.from) && (!dates.to || day <= dates.to);
  });
}

function preview(text: string) {
  const chars = Array.from(text.trim().slice(0, 202));
  if (chars.length <= 100) return chars.join("") || "Empty transcript";
  const head = chars.slice(0, 100).join("");
  return head.replace(/ [^ ]*$/, "") + "...";
}

function stamp(e: HistoryEntry) {
  return dateOf(e)?.toLocaleString([], {
    year:"numeric", month:"short", day:"2-digit", hour:"2-digit", minute:"2-digit",
  }) || e.createdAt || "unknown date";
}

export function exportLabel(e: HistoryEntry) {
  const title = e.title && e.title !== preview(e.text) ? e.title + " — " : "";
  return stamp(e) + " — " + title + preview(e.text);
}

const pad = (n: number) => String(n).padStart(2, "0");

export function historyStem(e: HistoryEntry, output: HistoryOutput) {
  const date = dateOf(e);
  const prefix = date ? calendarDay(date).replaceAll("-", "") + "_" +
    [date.getHours(), date.getMinutes(), date.getSeconds()].map(pad).join("") : "unknown_date";
  // A disabled section must not leak into the file name.
  const source = output.format === "md" && !output.cleaned ? output.raw ? e.rawText : "" : e.text;
  if (!source.trim()) return prefix;
  const slug = Array.from(preview(source).replace(/\s+/g, "-").replace(/[^\p{L}\p{N}_.-]/gu, "")
    .replace(/^[-._]+/, "")).slice(0, 60);
  while (new TextEncoder().encode(slug.join("")).length > 220) slug.pop();
  return (prefix + "_" + slug.join("")).replace(/[-._]+$/, "");
}

function cleanup(e: HistoryEntry) {
  const details = e.details;
  if (!(details?.cleanupModel || e.version || e.cleanedUp || (e.rawText && e.rawText !== e.text))) return "";
  const label = details?.cleanupModel
    ? [details.cleanupProvider, details.cleanupModel].filter(Boolean).join(" · ") : "Cleaned";
  return label + (e.version === "original" ? " (original kept)" : "");
}

function historyText(e: HistoryEntry, output: HistoryOutput) {
  const md = output.format === "md";
  const lines = md ? ["## " + stamp(e), "", "- Model: " + (e.modelId || "unknown")] :
    ["[" + stamp(e) + "] " + (e.modelId || "")];
  const fact = (name: string, value?: string | null) => {
    if (value) lines.push((md ? "- " : "") + name + ": " + value);
  };
  // The History card populates title with the transcript preview when no title was supplied.
  if (e.title !== preview(e.text)) fact("Title", e.title);
  fact("Source", e.sourceName || e.source);
  fact("Cleanup", cleanup(e));
  fact("From", e.originDeviceName || e.storedOn?.host);
  fact("App", e.appContext);
  fact("Tags", e.tags.join(", "));
  if (md) {
    if (e.durationMs) fact("Duration", formatAudioDuration(e.durationMs / 1000));
    if (e.details?.fileSizeBytes != null) fact("File size", formatBytes(e.details.fileSizeBytes));
    fact("Audio", e.audioPath);
    lines.push("");
  }
  if (!md || output.cleaned) lines.push(e.text.trimEnd() || (md ? "_Empty transcript_" : ""));
  if ((!md || output.raw) && e.rawText && (e.text !== e.rawText || (md && !output.cleaned) || e.version)) {
    lines.push("", md ? "### Raw\n" : "Raw:", e.rawText.trimEnd());
  }
  return lines.join("\n").trimEnd() + "\n";
}

/** JSON comes from the saved record, never the abbreviated History card on this computer. */
export function historyContent(
  rows: HistoryEntry[], output: HistoryOutput, savedJson?: string, individual = false, now = new Date(),
): string {
  switch (output.format) {
    case "json":
      if (!savedJson) throw new Error("Reading saved records…");
      return savedJson;
    case "txt":
      return rows.map(e => historyText(e, output)).join("\n" + "-".repeat(60) + "\n\n");
    case "md": {
      const time = calendarDay(now) + " " + pad(now.getHours()) + ":" + pad(now.getMinutes());
      const intro = individual ? "" : "# Transcription History Export\n\n" +
        rows.length + " transcription(s) · exported " + time + "\n\n---\n\n";
      return intro + rows.map(e => historyText(e, output).trimEnd()).join("\n\n---\n\n") + "\n";
    }
    default:
      return serializeHistoryEntries(rows, output.format).content;
  }
}

/** Finish collecting the entire batch before opening a picker or writing any files. */
export async function prepareHistoryExport(
  rows: HistoryEntry[], output: HistoryOutput, content: string, separate: boolean,
  signal: AbortSignal, progress: (done: number, title: string) => void,
): Promise<HistoryDocument[]> {
  const docs: HistoryDocument[] = [];
  let records: unknown[] | undefined;
  if (separate && output.format === "json") {
    records = JSON.parse(content).entries;
    if (!Array.isArray(records) || records.length !== rows.length) throw new Error("Refresh History and export again.");
  }
  for (const [i, entry] of rows.entries()) {
    if (signal.aborted) return [];
    if (separate) {
      docs.push({
        stem: historyStem(entry, output),
        content: historyContent([entry], output, records && JSON.stringify(records[i], null, 2), true),
      });
    }
    if ((i + 1) % 25 === 0 || i === rows.length - 1) {
      progress(i + 1, preview(entry.text));
      await new Promise(resolve => setTimeout(resolve, 0));
    }
  }
  if (signal.aborted || !rows.length) return [];
  return separate ? docs : [{ stem: "openwhisper_history", content }];
}
