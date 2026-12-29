import { useState } from "react";
import { FileAudio, FileText, Mic, X } from "lucide-react";
import { openWalkthroughDocument, walkthroughDraft, type WalkthroughDetail, type WalkthroughDraftAction } from "../lib/ipc";
import { formatDurationSec } from "../lib/format";

interface Props {
  detail: WalkthroughDetail;
  autoMode?: boolean;
  writeupStyle?: string;
  onChanged: (updated: WalkthroughDetail) => void;
  onClose?: () => void;
  onDelete: () => void;
  onBusy?: (busy: boolean) => void;
  previews?: Record<string, string>;
}

export function WalkthroughDraft({ detail, onChanged, autoMode, writeupStyle, onClose, onDelete, onBusy, previews }: Props) {
  const [busy, setBusy] = useState<WalkthroughDraftAction | null>(null);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState(false);
  const run = async (action: WalkthroughDraftAction) => {
    if (busy) return;
    setBusy(action);
    onBusy?.(true);
    setError("");
    setConfirm(false);
    try {
      const result = await walkthroughDraft(detail.id, action, autoMode, writeupStyle);
      if (result) onChanged(result);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(null);
      onBusy?.(false);
    }
  };
  const ready = detail.draftAudioReady;
  return (
    <section className="ow-wt-draft" aria-label="Interrupted walkthrough">
      <div className="ow-wt-review-top">
        <div>
          <h2 className="ow-wt-review-title">{detail.title}</h2>
          <div className="ow-wt-review-meta">
            <span>{detail.shotCount} screenshot{detail.shotCount === 1 ? "" : "s"}</span>
            {ready && <span>{formatDurationSec(detail.durationSec)}</span>}
            <span className="ow-pill ow-pill--warning">Interrupted</span>
          </div>
        </div>
        {onClose && <button type="button" disabled={!!busy} className="ow-btn ow-btn--ghost ow-btn--icon"
          aria-label="Close draft" onClick={onClose}><X size={16}/></button>}
      </div>
      <div className="ow-wt-draft__notice">
        <strong>This walkthrough was interrupted</strong>
        <p>{ready
          ? "Continue recording, or turn the saved audio and screenshots into a document."
          : "Your screenshots are saved. Recover draft will look for the recording again. You can also choose the saved WAV file."}</p>
        <div className="ow-row ow-row--wrap">
          <button type="button" disabled={!!busy} className="ow-btn ow-btn--primary" onClick={() => void run("resume")}>
            <Mic size={14}/>{busy === "resume" ? "Resuming…" : "Resume recording"}
          </button>
          {!ready && <button type="button" disabled={!!busy} className="ow-btn ow-btn--neutral" onClick={() => void run("attach")}>
            <FileAudio size={14}/>{busy === "attach" ? "Attaching…" : "Choose WAV…"}
          </button>}
          <button type="button" disabled={!!busy} className="ow-btn ow-btn--neutral" onClick={() => void run("recover")}>
            <FileText size={14}/>{busy === "recover" ? "Recovering…" : "Recover draft"}
          </button>
        </div>
        {error && <p role="alert">{error}</p>}
      </div>
      {previews && detail.shots.length > 0 && <div className="ow-wt-live-thumbs">
        {detail.shots.map((shot) => {
          const src = previews[shot.id] || shot.imageDataUrl;
          return <div key={shot.id} className="ow-wt-live-thumb" style={{
            background: src ? `url(${src}) center/cover no-repeat` : shot.aspectColor,
          }}><span className="ow-pill ow-pill--neutral">{shot.stepNumber}</span></div>;
        })}
      </div>}
      <div className="ow-row ow-row--wrap">
        {!confirm && <button type="button" disabled={!!busy} className="ow-btn ow-btn--neutral ow-btn--sm"
          onClick={() => void openWalkthroughDocument(detail.id, 1, "reveal").catch(err => setError(String(err)))}>
          Show in folder
        </button>}
        {confirm && <><span>Delete this draft and its recording?</span>
          <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => setConfirm(false)}>Keep draft</button></>}
        <button type="button" disabled={!!busy} className="ow-btn ow-btn--danger-outline ow-btn--sm"
          onClick={() => confirm ? onDelete() : setConfirm(true)}>{confirm ? "Delete permanently" : "Delete draft"}</button>
      </div>
    </section>
  );
}
