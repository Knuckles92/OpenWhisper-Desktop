import { useCallback, useEffect, useRef, useState } from "react";
import { Check, Circle, CircleAlert, LoaderCircle, Minus } from "lucide-react";
import {
  getMeetingDetail, skipMeetingFinalization, subscribeEvent,
  type MeetingFinalization, type MeetingSummary, type MeetingStep, type MeetingRerunStep,
} from "../lib/ipc";

interface Finishing {
  id: string;
  title: string;
  backgroundAvailable: boolean;
  finalization?: MeetingFinalization;
}

export function foregroundMeeting(list: MeetingSummary[], background: Set<string>) {
  for (const m of list) {
    if (m.status !== "processing") background.delete(m.id);
  }
  if (list.some(m => m.status === "live" || m.status === "paused")) return;
  return list.find(m => m.status === "processing" && !background.has(m.id));
}

// The tab can be closed and reopened while speech or notes are running.
// A completed background task must never replace a newer live meeting.
export function useMeetingFinish(backgroundMeetings?: Set<string>) {
  const [run, setRun] = useState<Finishing | null>(null);
  const current = useRef<Finishing | null>(null);
  const dismissed = useRef(backgroundMeetings ?? new Set<string>());

  const update = useCallback((next: Finishing | null) => {
    current.current = next;
    setRun(next);
  }, []);

  const leave = useCallback(() => {
    if (current.current) dismissed.current.add(current.current.id);
    update(null);
  }, [update]);

  const begin = useCallback((id: string, title: string, ready = false) => {
    const prev = current.current;
    if (prev?.id === id) {
      update({ ...prev, title: title || prev.title, backgroundAvailable: ready || prev.backgroundAvailable });
      return;
    }
    dismissed.current.delete(id);
    update({ id, title, backgroundAvailable: ready });
    void getMeetingDetail(id).then((detail) => {
      const active = current.current;
      if (active?.id === id && detail?.status === "processing" && !active.finalization) {
        update({ ...active, title: detail.title, finalization: detail.finalization });
      }
    }).catch(() => {});
  }, [update]);

  const restore = useCallback((list: MeetingSummary[]) => {
    const row = foregroundMeeting(list, dismissed.current);
    if (row && (!current.current || current.current.id === row.id)) {
      begin(row.id, row.title, row.backgroundAvailable);
    }
  }, [begin]);

  const finish = useCallback((id: string) => {
    dismissed.current.delete(id);
    if (current.current?.id !== id) return false;
    update(null);
    return true;
  }, [update]);

  useEffect(() => {
    const stop = subscribeEvent("meeting:progress", ({ meetingId, finalization }) => {
      const active = current.current;
      if (active?.id === meetingId) update({ ...active, finalization });
    });
    return () => { void stop.then(unlisten => unlisten()); };
  }, [update]);

  return { run, begin, leave, restore, finish, current };
}

const stepStatus = {
  running: ["In progress", LoaderCircle],
  failed: ["Failed", CircleAlert],
  done: ["Done", Check],
  skipped: ["Skipped", Minus],
  pending: ["Queued", Circle],
} as const;

interface Actions {
  busy: MeetingRerunStep | null;
  retry: (step: MeetingRerunStep) => void;
}

function actionFor(key: string): MeetingRerunStep | undefined {
  if (key === "redecode") return "retranscribe";
  if (key === "cleanup_report") return "insights";
  if (key === "speaker_id") return "openai_speakers";
}

export function MeetingSteps({ steps, actions }: { steps?: MeetingStep[]; actions?: Actions }) {
  // Older meetings have no saved checklist. Offer the same actions without
  // claiming that a particular pass ran.
  const rows: MeetingStep[] = steps?.length ? steps : actions ? [
    { key: "redecode", label: "Transcribe saved audio", detail: "", status: "pending" },
    { key: "cleanup_report", label: "Generate insights", detail: "", status: "pending" },
  ] : [];
  return (
    <div className="ow-mtg-checklist">
      {rows.map(step => {
        const action = actionFor(step.key);
        const status = action && actions?.busy === action ? "running" : step.status;
        const [label, Icon] = stepStatus[status] ?? stepStatus.pending;
        return (
          <div className="ow-mtg-step-row" key={step.key} data-status={status}>
            <div className="ow-mtg-step-left">
              <Icon size={16} aria-hidden="true"/>
              <div>{step.label}
                {status === "failed" && <small>{step.detail}</small>}
              </div>
            </div>
            <div className="ow-mtg-step-right">
              {(steps?.length || status === "running") ? <span>{label}</span> : null}
              {actions && action && action !== "openai_speakers" &&
                <button type="button" className="ow-studio-link" disabled={!!actions.busy}
                  onClick={() => actions.retry(action)}>
                  {status === "failed" ? "Retry" : action === "insights" ? "Regenerate Insights" :
                    status === "done" ? "Run again" : "Run"}
                </button>}
            </div>
          </div>
        );
      })}
    </div>
  );
}

export function FinishingMeeting({ run, onBackground }: { run: Finishing; onBackground: () => void }) {
  const doc = run.finalization;
  const [skipping, setSkipping] = useState(false);
  const [skipError, setSkipError] = useState("");
  const skip = async () => {
    setSkipError("");
    setSkipping(true);
    try {
      if (!await skipMeetingFinalization(run.id)) setSkipError("The assistant is no longer waiting.");
    } catch (err) {
      setSkipError(String(err));
    } finally {
      setSkipping(false);
    }
  };
  const steps = doc?.steps ?? [];
  const active = steps.findIndex(s => s.status === "running");
  const percent = active < 0 ? undefined : Math.max(5, Math.min(95, (active + 0.5) / steps.length * 100));
  return (
    <section className="ow-mtg-result-card ow-mtg-finishing" aria-label="Meeting progress">
      <div className="ow-mtg-result-head">
        <div>
          <h2 className="ow-stage-heading">Finalizing meeting</h2>
          <div className="ow-muted">{run.title}</div>
        </div>
        <span className="ow-pill">{active >= 0 ? `Step ${active + 1} of ${steps.length}` : "In progress"}</span>
      </div>
      <progress max={100} value={percent} aria-label="Processing meeting"/>
      <div role="status">{doc?.detail || steps[active]?.detail ||
        (doc ? "Saving meeting…" : "Finishing the recording and saving audio…")}</div>
      <MeetingSteps steps={steps}/>
      {doc?.status === "running" && doc.can_skip && <>
        <button className="ow-btn" type="button" disabled={skipping} onClick={() => void skip()}>
          Skip waiting for assistant
        </button>
        {skipError && <div role="alert">{skipError}</div>}
      </>}
      {run.backgroundAvailable && <button className="ow-btn ow-btn--primary" type="button" onClick={onBackground}>
        Continue in the background
      </button>}
    </section>
  );
}
