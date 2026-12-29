import { LoaderCircle, X } from "lucide-react";
import type { WritingState } from "./useWalkthroughWriting";
import "./WalkthroughWritingStatus.css";

export function WalkthroughWritingStatus({ writing }: { writing: WritingState }) {
  const { job, stopping, cancel, error } = writing;
  if (!job) return null;
  return <div className="ow-wt-writing">
    <div role="status">
      <strong><LoaderCircle size={15} aria-hidden />
        {stopping ? "Stopping the write-up…" : "Writing your walkthrough…"}
      </strong>
      <span>{job.automatic ? "Your as-spoken walkthrough is saved." : "Your saved versions are safe."}</span>
    </div>
    <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={stopping} onClick={cancel}>
      <X size={14} />Cancel write-up
    </button>
    {error && <span role="alert">{error}</span>}
  </div>;
}
