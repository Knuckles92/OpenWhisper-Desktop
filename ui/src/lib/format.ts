import type { MeetingDetail, MeetingSummary } from "./ipc";

/** The editable document, timestamped notes and generated summary have separate lifetimes. */
export function meetingNotesText(meeting?: MeetingDetail | null): string {
  return [meeting?.notesMarkdown, meeting?.capturedNotesMarkdown, meeting?.summaryMarkdown]
    .filter(Boolean).join("\n\n");
}

export function meetingProcessingFailed(m: MeetingSummary): boolean {
  return m.status === "completed" && (m.finalizationStatus === "incomplete" || m.finalizationStatus === "failed");
}

export const meetingStatusLabel: Record<MeetingSummary["status"], string> = {
  completed: "Ready",
  live: "Live",
  paused: "Paused",
  processing: "Processing",
  needs_recovery: "Needs recovery",
};

export function screenshotTime(seconds: number): string {
  return [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
    .map(value => String(value).padStart(2, "0")).join(":");
}

export function formatDurationMs(ms: number): string {
  const totalSec = Math.max(0, Math.round(ms / 1000));
  return formatDurationSec(totalSec);
}

export function formatDurationSec(totalSec: number): string {
  const sec = Math.max(0, Math.floor(totalSec));
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  const s = sec % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${m}:${String(s).padStart(2, "0")}`;
}

/** Python's recording metadata keeps tenths of a second on short clips. */
export function formatAudioDuration(seconds: number): string {
  if (seconds < 60) return seconds.toFixed(1) + "s";
  const total = Math.round(seconds);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor(total % 3600 / 60);
  if (hours) return hours + "h" + (minutes ? " " + minutes + "m" : "");
  return minutes + "m " + total % 60 + "s";
}

export function formatShortDuration(ms: number): string {
  return ms < 1000 ? Math.round(ms) + " ms" : formatAudioDuration(ms / 1000);
}

export function formatRelativeTime(iso: string): string {
  const diffMs = Date.now() - new Date(iso).getTime();
  const diffMin = Math.floor(diffMs / 60_000);
  if (diffMin < 1) return "Just now";
  if (diffMin < 60) return `${diffMin}m ago`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h ago`;
  const diffDay = Math.floor(diffHr / 24);
  if (diffDay < 7) return `${diffDay}d ago`;
  return new Date(iso).toLocaleDateString();
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  return `${(mb / 1024).toFixed(2)} GB`;
}

/** Show keypad bindings using the same names as the shortcut editor. */
export function shortcutLabel(shortcut: string): string {
  return shortcut
    .replace(/(^|\+)kp[ _]/gi, "$1Num ")
    .replace(/(^|\+)(ctrl|shift|alt|cmd|win|f\d{1,2})(?=\+|$)/g,
      (_, separator, key) => separator + key[0].toUpperCase() + key.slice(1));
}
