import { useCallback, useEffect, useRef, useState } from "react";
import {
  cancelWalkthroughWriteup, getWalkthroughWriting, subscribeEvent, type WalkthroughWriting,
} from "../lib/ipc";

export interface WritingState {
  job: WalkthroughWriting | null;
  stopping: boolean;
  cancel: () => void;
  error?: string;
}

/** The floating panel, Library, and tab can each mount during a write-up. */
export function useWalkthroughWriting(): WritingState {
  const [job, setJob] = useState<WalkthroughWriting | null>(null);
  const [requested, setRequested] = useState<string>();
  const [error, setError] = useState<string>();
  const pending = useRef<string | undefined>(undefined);
  const current = useRef<WalkthroughWriting | null>(null);

  useEffect(() => {
    let active = true;
    let received = false;
    let stop: (() => void) | undefined;
    const update = (next: WalkthroughWriting | null) => {
      if (!active) return;
      if (current.current?.operation !== next?.operation) {
        pending.current = undefined;
        setRequested(undefined);
        setError(undefined);
      }
      current.current = next;
      setJob(next);
    };
    void subscribeEvent("walkthrough:writing", next => {
      received = true;
      update(next);
    }).then(async unlisten => {
      if (!active) return unlisten();
      stop = unlisten;
      const snapshot = await getWalkthroughWriting();
      if (!received) update(snapshot);
    }).catch(console.warn);
    return () => { active = false; current.current = null; stop?.(); };
  }, []);

  const cancel = useCallback(() => {
    if (!job || job.stopping || current.current?.operation !== job.operation || pending.current) return;
    const { id, operation } = job;
    pending.current = operation;
    setRequested(operation);
    setError(undefined);
    void cancelWalkthroughWriteup(id, operation).then(accepted => {
      if (!accepted && current.current?.operation === operation) {
        setError(job.section ? "The transcript is already being saved." : "The writer is already finishing this version.");
      }
    }).catch(reason => {
      if (current.current?.operation !== operation) return;
      pending.current = undefined;
      setRequested(undefined);
      setError(String(reason));
    });
  }, [job]);

  return { job, stopping: !!job && (job.stopping || requested === job.operation), cancel, error };
}
