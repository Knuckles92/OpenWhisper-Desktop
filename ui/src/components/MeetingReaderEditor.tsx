import { useEffect, useRef, useState } from "react";
import { AgentNotesDialog } from "./AgentNotesDialog";
import { getMeetingDetail, updateMeeting, type MeetingDetail, type ReaderLineEdit, type ReaderSpeaker } from "../lib/ipc";
import { formatDurationSec } from "../lib/format";
import { readerDraft, readerRoster, selectReaderTurns, TURNS_PER_PAGE } from "../lib/readerDraft";

type Props = {
  meeting: MeetingDetail;
  mode: "agent" | "edit";
  onClose: () => void;
  onSaved: (updated: MeetingDetail) => void;
};

export function MeetingReaderEditor({ meeting, mode, onClose, onSaved }: Props) {
  if (mode === "agent") {
    return <AgentNotesDialog kind="meeting" id={meeting.id} title={meeting.title}
      initial={meeting.agentAnnotation ?? null} onClose={onClose} onSaved={async annotation => {
        const updated = await getMeetingDetail(meeting.id).catch(() => null);
        onSaved(updated ?? { ...meeting, agentAnnotation: annotation ?? undefined });
      }} />;
  }
  return <MeetingContentEditor meeting={meeting} onClose={onClose} onSaved={onSaved} />;
}

function MeetingContentEditor({ meeting, onClose, onSaved }: Omit<Props, "mode">) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [title, setTitle] = useState(meeting.title);
  const [notes, setNotes] = useState(meeting.notesMarkdown ?? "");
  const [roster, setRoster] = useState<ReaderSpeaker[]>(() => readerRoster(meeting));
  const [newSpeaker, setNewSpeaker] = useState("");
  const [rename, setRename] = useState("");
  const [lineId, setLineId] = useState("");
  const [page, setPage] = useState(0);
  const [turns, setTurns] = useState(new Map<string, ReaderLineEdit>());
  const [selection, setSelection] = useState<string[]>([]);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const pageCount = Math.ceil(meeting.segments.length / TURNS_PER_PAGE);
  const visible = meeting.segments.slice(page * TURNS_PER_PAGE, (page + 1) * TURNS_PER_PAGE);
  const line = visible.find(s => s.id === lineId);
  const current = turns.get(lineId);
  const people = newSpeaker.trim() ? [...roster, { name: newSpeaker.trim() }] : roster;
  const draft = readerDraft(meeting, title, notes, people, turns);
  const pending = (draft.speakers.length || draft.lines.length || draft.title !== undefined || draft.notes !== undefined);
  const names = people.map(s => s.name.trim().toLowerCase());
  const duplicateName = draft.speakers.length > 0 && new Set(names).size !== names.length;
  const invalid = duplicateName || !title.trim() || people.some(s => !s.name.trim()) ||
    draft.lines.some(l => l.text === "" || l.speaker === "");
  const changeTurns = (ids: string[], change: Partial<ReaderLineEdit>) => setTurns(old => {
    const next = new Map(old);
    for (const id of ids) next.set(id, { id, ...old.get(id), ...change });
    return next;
  });
  const close = () => {
    if (saving) return;
    if (confirmDiscard) setConfirmDiscard(false);
    else if (pending) setConfirmDiscard(true);
    else onClose();
  };
  const heading = "Edit meeting";

  useEffect(() => {
    const node = dialog.current!;
    node.showModal();
    return () => node.close();
  }, []);

  async function save() {
    if (saving) return;
    setSaving(true);
    setError("");
    try {
      const updated = pending
        ? await updateMeeting(meeting.id, { readerEdit: draft }) : await getMeetingDetail(meeting.id);
      if (!updated) throw new Error("Meeting no longer available.");
      onSaved(updated);
    } catch (err) {
      setError(String(err));
      setSaving(false);
    }
  }

  return <dialog ref={dialog} className="ow-reader-editor" aria-label={heading}
    onCancel={e => { e.preventDefault(); close(); }}>
    <form onSubmit={e => { e.preventDefault(); if (!confirmDiscard) void save(); }}>
      <h2>{heading}</h2>
      <fieldset disabled={saving || confirmDiscard}>
        <label>Meeting title<input className="ow-input" value={title} onChange={e => setTitle(e.target.value)} /></label>
        <label>Notes<textarea className="ow-textarea" rows={4}
          value={notes} onChange={e => setNotes(e.target.value)} /></label>

        <div className="ow-reader-editor__meta">
          <input aria-label="New speaker" className="ow-input" maxLength={120} placeholder="New speaker name"
            value={newSpeaker} onChange={e => setNewSpeaker(e.target.value)} />
          <button type="button" className="ow-btn ow-btn--neutral" disabled={!newSpeaker.trim()} onClick={() => {
            setRoster(people); setNewSpeaker("");
          }}>Add speaker</button>
        </div>
        {roster.length > 0 && <label>Rename speaker throughout meeting
          <select className="ow-input" value={rename} onChange={e => setRename(e.target.value)}>
            <option value="">Choose a speaker…</option>
            {roster.map((person, i) => <option key={i} value={i}>{person.name || "Unnamed"}</option>)}
          </select>
        </label>}
        {rename && <label>New speaker name<input className="ow-input" maxLength={120}
          value={roster[Number(rename)].name} onChange={e => {
            const name = e.target.value;
            const previous = roster[Number(rename)].name;
            setRoster(roster.map((p, i) => i === Number(rename) ? { ...p, name } : p));
            changeTurns(Array.from(turns.values()).filter(t => t.speaker === previous).map(t => t.id), { speaker: name });
          }} /></label>}
        {pageCount > 1 && <label>Transcript range
          <select className="ow-input" value={page} onChange={e => {
            setPage(Number(e.target.value));
            setLineId("");
          }}>
            {Array.from({ length: pageCount }, (_, i) => {
              const start = i * TURNS_PER_PAGE;
              const end = Math.min(start + TURNS_PER_PAGE, meeting.segments.length);
              return <option key={i} value={i}>
                Lines {start + 1}–{end} · {formatDurationSec(meeting.segments[start].startSec)}–{formatDurationSec(meeting.segments[end - 1].endSec)}
              </option>;
            })}
          </select>
        </label>}
        {meeting.segments.length > 0 && <label>Transcript line
          <select className="ow-input" value={lineId} onChange={e => setLineId(e.target.value)}>
            <option value="">Choose a line…</option>
            {visible.map(s => <option key={s.id} value={s.id}>
              {turns.has(s.id) && "• "}{formatDurationSec(s.startSec)} · {turns.get(s.id)?.speaker ?? s.speaker} · {(turns.get(s.id)?.text ?? s.text).slice(0, 72)}
            </option>)}
          </select>
        </label>}
        {line && <>
          <label>Who said it<input className="ow-input" maxLength={120} list="reader-speakers"
            value={current?.useChannel ? line.channelLabel ?? "Others" :
              current?.speaker ?? roster.find(p => p.key === (line.speakerKey ?? line.speaker))?.name ?? line.speaker}
            onChange={e => changeTurns([line.id], { speaker: e.target.value, useChannel: false })} /></label>
          <datalist id="reader-speakers">{people.map((p, i) => <option key={i} value={p.name} />)}</datalist>
          <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm"
            onClick={() => changeTurns([line.id], { speaker: undefined, useChannel: true })}>Use the audio channel label</button>
          <label>What was said<textarea className="ow-textarea" rows={3} maxLength={4000} value={current?.text ?? line.text}
            onChange={e => changeTurns([line.id], { text: e.target.value })} /></label>
        </>}
        {meeting.segments.length > 1 && <details className="ow-reader-assign">
          <summary>Assign several lines</summary>
          {pageCount > 1 && <div className="ow-reader-editor__meta">
            <span role="status">{selection.length} selected across all ranges</span>
            <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm"
              onClick={() => setSelection(meeting.segments.map(s => s.id))}>Select all lines</button>
            <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm" disabled={!selection.length}
              onClick={() => setSelection([])}>Clear selection</button>
          </div>}
          <label>Select lines (Ctrl or Shift to select more)
            <select multiple className="ow-input" value={selection}
              onChange={e => setSelection(selectReaderTurns(selection, visible, Array.from(e.target.selectedOptions, opt => opt.value)))}>
              {visible.map(s => <option key={s.id} value={s.id}>
                {formatDurationSec(s.startSec)} · {turns.get(s.id)?.speaker ?? s.speaker} · {(turns.get(s.id)?.text ?? s.text).slice(0, 72)}
              </option>)}
            </select>
          </label>
          <label>Assign speaker<select className="ow-input" value="" disabled={!selection.length} onChange={e => {
            const key = e.target.value;
            changeTurns(selection, key === "channel" ? { useChannel: true, speaker: undefined } :
              { speaker: people[Number(key)].name, useChannel: false });
            setSelection([]);
          }}>
            <option value="" disabled>Choose a speaker…</option>
            <option value="channel">Use the audio channel label</option>
            {people.map((p, i) => <option key={i} value={i}>{p.name}</option>)}
          </select></label>
        </details>}
        {duplicateName && <span role="alert">Choose a distinct name for each speaker.</span>}
        {!!(draft.speakers.length || draft.lines.length) && <span className="ow-muted" role="status">
          {draft.lines.length} {draft.lines.length === 1 ? "line" : "lines"} changed · {draft.speakers.length} {draft.speakers.length === 1 ? "speaker" : "speakers"} changed
        </span>}
      </fieldset>
      {error && <div role="alert">{error}</div>}
      {confirmDiscard && <p role="alert">Discard your unsaved meeting changes?</p>}
      <footer>
        <button type="button" className="ow-btn ow-btn--neutral" disabled={saving} onClick={close}>{confirmDiscard ? "Keep editing" : "Cancel"}</button>
        {confirmDiscard ? <button type="button" className="ow-btn ow-btn--danger" onClick={onClose}>Discard</button> :
          <button className="ow-btn ow-btn--primary" disabled={saving || invalid}>
            {saving ? "Saving…" : "Save changes"}
          </button>}
      </footer>
    </form>
  </dialog>;
}
