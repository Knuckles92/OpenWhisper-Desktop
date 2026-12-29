import { useEffect, useRef, useState } from "react";
import { annotateMeeting, getMeetingDetail, updateMeeting, type MeetingDetail, type ReaderLineEdit, type ReaderSpeaker } from "../lib/ipc";
import { formatDurationSec } from "../lib/format";
import { readerDraft, readerRoster, selectReaderTurns, TURNS_PER_PAGE } from "../lib/readerDraft";

type Props = {
  meeting: MeetingDetail;
  mode: "agent" | "edit";
  onClose: () => void;
  onSaved: (updated: MeetingDetail) => void;
};

export function MeetingReaderEditor({ meeting, mode, onClose, onSaved }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const agent = mode === "agent";
  const existing = meeting.agentAnnotation;
  const links = existing?.externalRefs ?? existing?.external_refs ?? [];
  const [summary, setSummary] = useState(existing?.summary ?? "");
  const [tags, setTags] = useState(existing?.tags.join(", ") ?? "");
  const [title, setTitle] = useState(meeting.title);
  const [notes, setNotes] = useState((agent ? existing?.notes : meeting.notesMarkdown) ?? "");
  const [roster, setRoster] = useState<ReaderSpeaker[]>(() => readerRoster(meeting));
  const [newSpeaker, setNewSpeaker] = useState("");
  const [rename, setRename] = useState("");
  const [lineId, setLineId] = useState("");
  const [page, setPage] = useState(0);
  const [turns, setTurns] = useState(new Map<string, ReaderLineEdit>());
  const [selection, setSelection] = useState<string[]>([]);
  const [confirmDiscard, setConfirmDiscard] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState(false);
  const pageCount = Math.ceil(meeting.segments.length / TURNS_PER_PAGE);
  const visible = meeting.segments.slice(page * TURNS_PER_PAGE, (page + 1) * TURNS_PER_PAGE);
  const line = visible.find(s => s.id === lineId);
  const current = turns.get(lineId);
  const people = newSpeaker.trim() ? [...roster, { name: newSpeaker.trim() }] : roster;
  const draft = readerDraft(meeting, title, notes, people, turns);
  const pending = !agent && (draft.speakers.length || draft.lines.length || draft.title !== undefined || draft.notes !== undefined);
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
    if (confirmClear) setConfirmClear(false);
    else if (confirmDiscard) setConfirmDiscard(false);
    else if (pending) setConfirmDiscard(true);
    else onClose();
  };
  const heading = agent ? "Agent Notes" : "Edit meeting";

  useEffect(() => {
    const node = dialog.current!;
    node.showModal();
    return () => node.close();
  }, []);

  async function save(clear = false) {
    if (saving) return;
    setSaving(true);
    setError("");
    try {
      if (agent) {
        const annotation = await annotateMeeting(meeting.id, clear ? { action: "clear" } : {
          action: "save", summary, notes, tags: tags.split(",").map(tag => tag.trim()).filter(Boolean),
        });
        const updated = await getMeetingDetail(meeting.id).catch(() => null);
        onSaved(updated ?? { ...meeting, agentAnnotation: annotation ?? undefined });
      } else {
        const updated = pending
          ? await updateMeeting(meeting.id, { readerEdit: draft }) : await getMeetingDetail(meeting.id);
        if (!updated) throw new Error("Meeting no longer available.");
        onSaved(updated);
      }
    } catch (err) {
      setError(String(err));
      setSaving(false);
    }
  }

  return <dialog ref={dialog} className="ow-reader-editor" aria-label={heading}
    onCancel={e => { e.preventDefault(); close(); }}>
    <form onSubmit={e => { e.preventDefault(); if (!confirmClear && !confirmDiscard) void save(); }}>
      <h2>{heading}</h2>
      <fieldset disabled={saving || confirmClear || confirmDiscard}>
        {agent ? <>
          <strong>{meeting.title}</strong>
          <div className="ow-reader-editor__meta">
            <span className="ow-selectable">{meeting.id}{existing?.author && " · By " + existing.author}
              {existing?.updatedAt && " · " + new Date(existing.updatedAt).toLocaleString()}</span>
            <button type="button" className="ow-btn ow-btn--ghost ow-btn--sm" onClick={async () => {
              try { await navigator.clipboard.writeText(meeting.id); setCopied(true); }
              catch { setError("Clipboard unavailable"); }
            }}>{copied ? "Copied" : "Copy ID"}</button>
          </div>
          <label>Summary<input className="ow-input" maxLength={500} value={summary} onChange={e => setSummary(e.target.value)} /></label>
          <label>Tags (comma-separated)<input className="ow-input" value={tags} onChange={e => setTags(e.target.value)} /></label>
        </> : <label>Meeting title<input className="ow-input" value={title} onChange={e => setTitle(e.target.value)} /></label>}

        <label>Notes<textarea className="ow-textarea" rows={agent ? 7 : 4} maxLength={agent ? 16000 : undefined}
          value={notes} onChange={e => setNotes(e.target.value)} /></label>

        {agent && links.length > 0 && <div className="ow-selectable">External links
          {links.map((ref, i) => <div key={i} className="ow-muted">{ref.label || ref.system} · {ref.url || ref.id}</div>)}
        </div>}
        {!agent && <div className="ow-reader-editor__meta">
          <input aria-label="New speaker" className="ow-input" maxLength={120} placeholder="New speaker name"
            value={newSpeaker} onChange={e => setNewSpeaker(e.target.value)} />
          <button type="button" className="ow-btn ow-btn--neutral" disabled={!newSpeaker.trim()} onClick={() => {
            setRoster(people); setNewSpeaker("");
          }}>Add speaker</button>
        </div>}
        {!agent && roster.length > 0 && <label>Rename speaker throughout meeting
          <select className="ow-input" value={rename} onChange={e => setRename(e.target.value)}>
            <option value="">Choose a speaker…</option>
            {roster.map((person, i) => <option key={i} value={i}>{person.name || "Unnamed"}</option>)}
          </select>
        </label>}
        {!agent && rename && <label>New speaker name<input className="ow-input" maxLength={120}
          value={roster[Number(rename)].name} onChange={e => {
            const name = e.target.value;
            const previous = roster[Number(rename)].name;
            setRoster(roster.map((p, i) => i === Number(rename) ? { ...p, name } : p));
            changeTurns(Array.from(turns.values()).filter(t => t.speaker === previous).map(t => t.id), { speaker: name });
          }} /></label>}
        {!agent && pageCount > 1 && <label>Transcript range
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
        {!agent && meeting.segments.length > 0 && <label>Transcript line
          <select className="ow-input" value={lineId} onChange={e => setLineId(e.target.value)}>
            <option value="">Choose a line…</option>
            {visible.map(s => <option key={s.id} value={s.id}>
              {turns.has(s.id) && "• "}{formatDurationSec(s.startSec)} · {turns.get(s.id)?.speaker ?? s.speaker} · {(turns.get(s.id)?.text ?? s.text).slice(0, 72)}
            </option>)}
          </select>
        </label>}
        {!agent && line && <>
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
        {!agent && meeting.segments.length > 1 && <details className="ow-reader-assign">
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
        {!agent && duplicateName && <span role="alert">Choose a distinct name for each speaker.</span>}
        {!agent && !!(draft.speakers.length || draft.lines.length) && <span className="ow-muted" role="status">
          {draft.lines.length} {draft.lines.length === 1 ? "line" : "lines"} changed · {draft.speakers.length} {draft.speakers.length === 1 ? "speaker" : "speakers"} changed
        </span>}
      </fieldset>
      {error && <div role="alert">{error}</div>}
      {confirmClear && <p role="alert">Remove the agent notes, tags and links from this meeting? The transcript will stay unchanged.</p>}
      {confirmDiscard && <p role="alert">Discard your unsaved meeting changes?</p>}
      <footer>
        {agent && existing && !confirmClear && <button type="button" className="ow-btn ow-btn--ghost" disabled={saving}
          onClick={() => setConfirmClear(true)}>Clear…</button>}
        <button type="button" className="ow-btn ow-btn--neutral" disabled={saving} onClick={close}>{confirmDiscard ? "Keep editing" : "Cancel"}</button>
        {confirmDiscard ? <button type="button" className="ow-btn ow-btn--danger" onClick={onClose}>Discard</button> : confirmClear
          ? <button type="button" className="ow-btn ow-btn--danger" disabled={saving} onClick={() => void save(true)}>Clear Agent Notes</button>
          : <button className="ow-btn ow-btn--primary" disabled={saving || (!agent && invalid)}>
            {saving ? "Saving…" : agent ? "Save" : "Save changes"}
          </button>}
      </footer>
    </form>
  </dialog>;
}
