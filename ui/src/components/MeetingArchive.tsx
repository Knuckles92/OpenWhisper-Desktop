import { useEffect, useMemo, useRef, useState } from "react";
import {
  cancelMeetingExport, exportMeetingCollection, type ArchiveFormat, type MeetingCollectionMode,
  type MeetingCollectionProgress, type MeetingCollectionResult, type MeetingSummary,
} from "../lib/ipc";
import { exportableMeetings, meetingLabel, meetingTargets } from "../lib/meetingArchive";
import { ExportScope, initialDates } from "./ExportScope";
import { Modal } from "./Modal";

export function MeetingArchive({ onClose }: { onClose: () => void }) {
  const [meetings, setMeetings] = useState<MeetingSummary[]>();
  const [selected, setSelected] = useState(false);
  const [checked, setChecked] = useState(new Set<string>());
  const [dates, setDates] = useState(initialDates);
  const [only, setOnly] = useState(false);
  const [format, setFormat] = useState<ArchiveFormat>("md");
  const [mode, setMode] = useState<MeetingCollectionMode>("combined");
  const [transcript, setTranscript] = useState(true);
  const [intelligence, setIntelligence] = useState(true);
  const [progress, setProgress] = useState<MeetingCollectionProgress>();
  const [canceling, setCanceling] = useState(false);
  const [result, setResult] = useState<MeetingCollectionResult>();
  const [error, setError] = useState("");
  const active = useRef<string | null>(null);
  const items = useMemo(() => (meetings ?? []).map(m => ({ id: m.id, label: meetingLabel(m) })), [meetings]);
  const targets = useMemo(() => meetingTargets(meetings ?? [], selected ? checked : null, dates, only),
    [meetings, selected, checked, dates, only]);

  useEffect(() => {
    let mounted = true;
    exportableMeetings().then(rows => {
      if (mounted) setMeetings(rows);
    }, err => {
      if (mounted) setError("Could not load past meetings. " + String(err));
    });
    return () => {
      mounted = false;
      if (active.current) void cancelMeetingExport(active.current).catch(() => {});
      active.current = null;
    };
  }, []);

  const close = () => {
    if (!active.current) return onClose();
    if (canceling) return;
    setCanceling(true);
    const id = active.current;
    void cancelMeetingExport(id).catch(err => {
      if (active.current !== id) return;
      setError(String(err));
      setCanceling(false);
    });
  };

  const save = async () => {
    if (!targets.length || active.current) return;
    const requestId = crypto.randomUUID();
    active.current = requestId;
    setProgress({ done: 0, total: targets.length, title: "" });
    setError("");
    try {
      const saved = await exportMeetingCollection({
        requestId, ids: targets.map(m => m.id), format, mode,
        includeTranscript: format !== "md" || transcript,
        includeIntelligence: format !== "md" || intelligence,
      }, update => { if (active.current === requestId) setProgress(update); });
      if (active.current === requestId && saved) setResult(saved);
    } catch (err) {
      if (active.current === requestId) setError("Export failed. " + String(err));
    } finally {
      if (active.current === requestId) {
        active.current = null;
        setProgress(undefined);
        setCanceling(false);
      }
    }
  };

  return (
    <Modal open wide title={result ? "Meetings exported" : "Export past meetings"}
      subtitle={result ? undefined : "Choose local meetings and a destination. Audio stays on this computer."}
      onClose={close}
      footer={<>
        <button className="ow-btn ow-btn--neutral" disabled={canceling} onClick={close}>
          {result ? "Done" : canceling ? "Canceling…" : "Cancel"}
        </button>
        {!result && !!meetings?.length && <button className="ow-btn ow-btn--primary"
          disabled={!!progress || !targets.length} onClick={() => void save()}>
          {progress ? "Exporting…" : `Export ${targets.length}${mode === "zip" ? " to ZIP" : "…"}`}
        </button>}
      </>}>
      {result ? <>
        <p>Saved {result.exported} {result.exported === 1 ? "meeting" : "meetings"} in {
          mode === "combined" ? "one document" : mode === "zip" ? "a ZIP archive" : "separate files"}.</p>
        {result.skipped > 0 && <p role="status">Skipped {result.skipped} unavailable.</p>}
        <p className="ow-selectable" style={{overflowWrap:"anywhere"}}>{result.path}</p>
      </> : progress ? <div className="ow-meeting-export__progress" role="status">
        <progress aria-label="Export progress" value={progress.done} max={progress.total} />
        <span>{progress.done} of {progress.total} · {progress.title || "Preparing export…"}</span>
      </div> : !meetings ? !error && <p role="status">Loading past meetings…</p>
        : !meetings.length ? <p>No past meetings saved on this computer.</p> :
        <fieldset className="ow-meeting-export">
          <ExportScope noun="meetings" items={items} selected={selected} onScope={setSelected}
            checked={checked} onChecked={setChecked} from={dates.from} to={dates.to} dateFilter={dates.filter}
            onDates={(filter, from, to) => setDates({ filter, from, to })}
            onlyLabel="Only meetings with a transcript" only={only} onOnly={setOnly} />
          {!targets.length && <span role="status" className="ow-muted">
            {selected ? "Select at least one meeting." : "No past meetings match these filters."}
          </span>}
          <div className="ow-meeting-export__output">
            <label>Format
              <select className="ow-select" aria-label="Meeting export format" value={format}
                onChange={e => setFormat(e.target.value as ArchiveFormat)}>
                <option value="md">Markdown</option>
                <option value="txt">Plain text</option>
                <option value="json">JSON</option>
              </select>
            </label>
            <label>Save as
              <select className="ow-select" value={mode} onChange={e => setMode(e.target.value as MeetingCollectionMode)}>
                <option value="combined">One document</option>
                <option value="separate">One file per meeting</option>
                <option value="zip">ZIP archive</option>
              </select>
            </label>
          </div>
          <label><input disabled={format !== "md"} type="checkbox" checked={format !== "md" || transcript}
            onChange={e => setTranscript(e.target.checked)} />Include transcript</label>
          <label><input disabled={format !== "md"} type="checkbox" checked={format !== "md" || intelligence}
            onChange={e => setIntelligence(e.target.checked)} />Include meeting intelligence (notes, decisions, actions)</label>
          {format !== "md" && <small className="ow-muted">Section choices apply to Markdown only.</small>}
        </fieldset>}
      {error && <p role="alert">{error}</p>}
    </Modal>
  );
}
