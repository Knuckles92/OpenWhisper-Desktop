import { calendarDay, meetingPages } from "./historyControls";
import { listMeetings, type MeetingSummary } from "./ipc";

export async function exportableMeetings(read = listMeetings) {
  const rows = await meetingPages(page => read({ ...page, localOnly: true }));
  return rows.filter(m => !m.originDeviceId && !m.originDeviceName && !m.storedOn &&
    (m.status === "completed" || m.status === "needs_recovery"));
}

export function meetingTargets(
  rows: MeetingSummary[], selected: Set<string> | null,
  dates: { filter: boolean; from: string; to: string }, transcriptOnly: boolean,
) {
  return rows.filter(m => {
    if (selected) return selected.has(m.id);
    // Desktop summaries count nonempty segment text, without loading the full transcript into the dialog.
    if (transcriptOnly && m.wordCount === 0) return false;
    if (!dates.filter) return true;
    const started = new Date(m.startedAt);
    if (!Number.isFinite(started.getTime())) return false;
    const day = calendarDay(started);
    return !!dates.from && !!dates.to && dates.from <= day && day <= dates.to;
  });
}

export function meetingLabel(m: MeetingSummary) {
  const date = new Date(m.startedAt);
  const time = Number.isFinite(date.getTime())
    ? calendarDay(date) + " " + date.toTimeString().slice(0, 5) : "unknown date";
  return (m.title.trim() || "Untitled meeting") + " — " + time;
}
