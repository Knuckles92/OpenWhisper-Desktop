import type { MeetingDetail, ReaderEdit, ReaderLineEdit, ReaderSpeaker } from "./ipc";

// Keep the native option lists small. Drafts and bulk selections span pages.
export const TURNS_PER_PAGE = 50;

export function selectReaderTurns(selection: string[], page: MeetingDetail["segments"], selected: string[]) {
  const visible = new Set(page.map(line => line.id));
  return [...selection.filter(id => !visible.has(id)), ...selected];
}

export function readerRoster(meeting: MeetingDetail) {
  if (meeting.speakers) return meeting.speakers;
  // Older preview data only contains names attached to transcript turns.
  return Array.from(new Set(meeting.segments.map(s => s.speaker).filter(Boolean)), name => ({ name, key: name }));
}

/** Keep changes keyed by the original segment ID when the user browses another turn. */
export function readerDraft(meeting: MeetingDetail, title: string, notes: string, roster: ReaderSpeaker[],
  turns: Map<string, ReaderLineEdit>): ReaderEdit {
  const original = readerRoster(meeting);
  const lines: ReaderLineEdit[] = [];
  for (const segment of meeting.segments) {
    const draft = turns.get(segment.id);
    if (!draft) continue;
    const change: ReaderLineEdit = { id: segment.id };
    if (draft.text !== undefined && draft.text !== segment.text) change.text = draft.text.trim();
    if (draft.useChannel) change.useChannel = true;
    else if (draft.speaker !== undefined && draft.speaker !== segment.speaker) change.speaker = draft.speaker.trim();
    if (change.text !== undefined || change.speaker !== undefined || change.useChannel) lines.push(change);
  }
  return {
    revision: meeting.readerRevision ?? "",
    ...(title.trim() !== meeting.title && { title: title.trim() }),
    ...(notes !== (meeting.notesMarkdown ?? "") && { notes }),
    speakers: roster.filter((s, i) => !s.key || original[i]?.name !== s.name).map(s => ({ ...s, name: s.name.trim() })),
    lines,
  };
}

/** Browser preview stages a new detail without mutating a partially saved meeting. */
export function previewReaderEdit(meeting: MeetingDetail, edit: ReaderEdit): MeetingDetail {
  if (meeting.status !== "completed" || (meeting.readerRevision ?? "") !== edit.revision)
    throw new Error("The meeting changed. Refresh it before editing.");
  const speakers = readerRoster(meeting).map(s => ({ ...s }));
  const resolve = (name: string) => {
    if (!name.trim() || name.length > 120) throw new Error("Enter a speaker name of 1 to 120 characters.");
    const existing = speakers.find(s => s.name.toLowerCase() === name.toLowerCase());
    if (existing) return existing;
    const added = { key: "preview-" + speakers.length, name };
    speakers.push(added);
    return added;
  };
  for (const change of edit.speakers) {
    if (!change.key) resolve(change.name);
    else {
      const speaker = speakers.find(s => s.key === change.key);
      if (!speaker) throw new Error("Speaker no longer available.");
      speaker.name = change.name;
    }
  }
  const pending = new Map(edit.lines.map(line => [line.id, line]));
  const segments = meeting.segments.map(line => {
    const change = pending.get(line.id);
    pending.delete(line.id);
    const assigned = change?.useChannel ? undefined : change?.speaker !== undefined ? resolve(change.speaker)
      : speakers.find(s => s.key === (line.speakerKey ?? line.speaker));
    if (change?.text !== undefined && !change.text.trim()) throw new Error("Enter transcript text.");
    return {
      ...line, text: change?.text ?? line.text, speakerKey: assigned?.key,
      speaker: change?.useChannel ? (line.channelLabel ?? "Others") : assigned?.name ?? line.speaker,
    };
  });
  if (pending.size || new Set(edit.lines.map(line => line.id)).size !== edit.lines.length)
    throw new Error("A transcript line changed. Refresh the meeting before editing.");
  const notesMarkdown = edit.notes ?? meeting.notesMarkdown;
  return {
    ...meeting, title: edit.title ?? meeting.title, notesMarkdown, speakers, segments,
    readerRevision: String(Number(meeting.readerRevision ?? "0") + 1),
    speakerCount: speakers.length || meeting.speakerCount,
    hasNotes: Boolean(notesMarkdown || meeting.capturedNotesMarkdown || meeting.summaryMarkdown),
  };
}
