import { useRef, useState } from "react";
import { checkoutPairedMeeting, type MeetingDetail } from "../lib/ipc";
import "./reader.css";

interface PairedCheckoutProps {
  meeting: MeetingDetail;
  onOpen: (local: MeetingDetail) => void;
  disabled?: boolean;
  compact?: boolean;
}

export function PairedCheckout({ meeting, onOpen, disabled, compact }: PairedCheckoutProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [audio, setAudio] = useState(false);
  const [screenshots, setScreenshots] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const source = meeting.storedOn;
  if (!source) return null;
  const title = source.editableId ? "Open editable copy" : "Save editable copy";

  async function save() {
    if (!source || pending) return;
    setError("");
    setPending(true);
    try {
      const local = await checkoutPairedMeeting(source.scope, meeting.id, audio, screenshots);
      dialog.current?.close();
      onOpen(local);
    } catch (err) {
      setError(String(err));
    } finally {
      setPending(false);
    }
  }

  return <>
    <button type="button" className={compact ? "ow-viewer-tool-btn" : "ow-btn ow-btn--neutral ow-btn--sm"}
      disabled={disabled || pending}
      onClick={() => { setAudio(false); setScreenshots(false); setError(""); dialog.current?.showModal(); }}>{title}</button>
    <dialog ref={dialog} className="ow-reader-editor" aria-label={title} onKeyDown={e => e.stopPropagation()}
      onCancel={e => { if (pending) e.preventDefault(); }}>
      <h2>{title}</h2>
      {source.editableId ? <p>Open your saved version of “{meeting.title}” on this computer.
        Changes on {source.host} will not replace your edits.</p> : <>
        <p>Save the transcript and notes for “{meeting.title}” on this computer.
          The original stays on {source.host}.</p>
        <p>Edits stay here. To send a separate copy, choose the finished meeting in Remote Engine settings.</p>
        {source.hasAudio && <label style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <input type="checkbox" style={{ width: "auto" }} disabled={pending} checked={audio}
            onChange={e => setAudio(e.target.checked)} />Include playback audio
        </label>}
        {source.hasScreenshots && <label style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <input type="checkbox" style={{ width: "auto" }} disabled={pending} checked={screenshots}
            onChange={e => setScreenshots(e.target.checked)} />Include meeting screenshots
        </label>}
      </>}
      {error && <div role="alert">{error}</div>}
      <footer>
        <button type="button" className="ow-btn ow-btn--neutral" disabled={pending}
          onClick={() => dialog.current?.close()}>Cancel</button>
        <button type="button" className="ow-btn ow-btn--primary" disabled={pending} onClick={() => void save()}>
          {pending ? "Opening…" : source.editableId ? "Open copy" : "Save on this computer"}
        </button>
      </footer>
    </dialog>
  </>;
}

