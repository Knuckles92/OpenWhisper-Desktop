import { LoaderCircle, X } from "lucide-react";
import type { WritingState } from "./useWalkthroughWriting";
import "./WalkthroughWritingStatus.css";

export function WalkthroughWritingStatus({ writing }: { writing: WritingState }) {
  const { job, stopping, cancel, error } = writing;
  if (!job) return null;
  const part = job.section;
  const activity = part
    ? `${part.cleaning ? "Cleaning up" : "Transcribing"} section ${part.index} of ${part.total}…`
    : "Writing your walkthrough…";
  const stopLabel = part ? "Stopping transcription…" : "Stopping the write-up…";
  return <div className="ow-wt-writing">
    <div role="status">
      <strong><LoaderCircle size={15} aria-hidden />
        {stopping ? stopLabel : activity}
      </strong>
      <span>{part ? "Stopping keeps your draft." : job.automatic ? "Your as-spoken walkthrough is saved." : "Your saved versions are safe."}</span>
    </div>
    <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={stopping} onClick={cancel}>
      <X size={14} />{part ? "Stop transcription" : "Cancel write-up"}
    </button>
    {error && <span role="alert">{error}</span>}
  </div>;
}
