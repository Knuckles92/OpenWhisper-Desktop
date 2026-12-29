import { useState } from "react";
import { exportPastMeetings, type ArchiveFormat, type MeetingSummary } from "../lib/ipc";
import { Modal } from "./Modal";

interface Props {
  meetings: MeetingSummary[];
  onClose: () => void;
}

export function MeetingArchive({ meetings, onClose }: Props) {
  const [selected, setSelected] = useState(() => new Set(meetings.map(m => m.id)));
  const [format, setFormat] = useState<ArchiveFormat>("md");
  const [busy, setBusy] = useState(false);
  const [path, setPath] = useState("");
  const [error, setError] = useState("");
  const save = async () => {
    setBusy(true);
    setError("");
    try {
      setPath(await exportPastMeetings(meetings.filter(m => selected.has(m.id)).map(m => m.id), format));
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal open title={path ? "Meetings exported" : "Export past meetings"}
      subtitle={path ? "Saved one file per meeting in this ZIP archive." : "Choose from the finished meetings in this list saved on this computer. Recordings stay out of the ZIP file."}
      onClose={() => { if (!busy) onClose(); }}
      footer={<div className="ow-row" style={{ gap: 8 }}>
        <button className="ow-btn ow-btn--neutral" disabled={busy} onClick={onClose}>{path ? "Done" : "Cancel"}</button>
        {!path && meetings.length > 0 && <button className="ow-btn ow-btn--primary" disabled={busy || !selected.size}
          onClick={() => void save()}>{busy ? "Exporting…" : `Export ${selected.size} to ZIP`}</button>}
      </div>}>
      {path ? <p className="ow-selectable" style={{overflowWrap:"anywhere"}}>{path}</p>
        : !meetings.length ? <p>No finished meetings saved on this computer match this list.</p> : <>
          <div className="ow-row ow-row--between ow-row--wrap" style={{gap: 10, marginBottom: 12}}>
            <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy} onClick={() =>
              setSelected(selected.size === meetings.length ? new Set() : new Set(meetings.map(m => m.id)))}>
              {selected.size === meetings.length ? "Clear selection" : "Select all"}
            </button>
            <select className="ow-select" style={{width:"auto"}} aria-label="Meeting export format" disabled={busy}
              value={format} onChange={e => setFormat(e.target.value as ArchiveFormat)}>
              <option value="md">Markdown</option>
              <option value="txt">Plain text</option>
              <option value="json">JSON</option>
            </select>
          </div>
          {meetings.map(m => <label key={m.id} className="ow-row" style={{gap: 10, paddingBlock: 7}}>
            <input type="checkbox" checked={selected.has(m.id)} disabled={busy} onChange={() => {
              const next = new Set(selected);
              if (next.has(m.id)) next.delete(m.id);
              else next.add(m.id);
              setSelected(next);
            }} />
            <span style={{overflowWrap:"anywhere"}}>{m.title}<br />
              <small className="ow-muted">{new Date(m.startedAt).toLocaleString()}</small>
            </span>
          </label>)}
          {error && <p role="alert">{error}</p>}
        </>}
    </Modal>
  );
}
