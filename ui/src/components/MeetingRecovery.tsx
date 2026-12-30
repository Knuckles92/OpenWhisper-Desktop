import { useCallback, useEffect, useRef, useState } from "react";
import { formatBytes } from "../lib/format";
import {
  listRecoverableMeetings, resolveRecoverableMeeting, subscribeEvent,
  type MeetingDetail, type RecoverableMeeting,
} from "../lib/ipc";
import { Modal } from "./Modal";
import { StatusBanner } from "./StatusBanner";

type Action = "recover" | "discard";
type Pending = { id: string; action: Action };

export function useMeetingRecovery(enabled: boolean, inMeetingTab: boolean) {
  const [meetings, setMeetings] = useState<RecoverableMeeting[]>([]);
  const [failure, setFailure] = useState("");
  const [scanning, setScanning] = useState(false);
  const [open, setOpen] = useState(false);
  const [discardId, setDiscardId] = useState("");
  useEffect(() => { if (!open) setDiscardId(""); }, [open]);
  const [pending, setPending] = useState<Pending | null>(null);
  const revision = useRef(0);
  const meetingTab = useRef(inMeetingTab);
  useEffect(() => { meetingTab.current = inMeetingTab; }, [inMeetingTab]);

  const scan = useCallback(async () => {
    const request = ++revision.current;
    setScanning(true);
    try {
      const list = await listRecoverableMeetings();
      if (request !== revision.current) return;
      setFailure("");
      setMeetings(list);
      if (!list.length) setOpen(false);
    } catch (error) {
      if (request === revision.current) setFailure(String(error));
    } finally {
      if (request === revision.current) setScanning(false);
    }
  }, []);

  useEffect(() => {
    if (!enabled) return;
    let active = true;
    const stop = subscribeEvent("meeting:recoverable", event => {
      if (!active) return;
      revision.current++;
      setScanning(false);
      setFailure(event.error ?? "");
      if (event.error) return;
      setMeetings(event.meetings);
      // Never bring the app forward or interrupt another task at startup.
      if (!event.meetings.length) setOpen(false);
      else if (meetingTab.current && !document.hidden && document.hasFocus() &&
        !document.querySelector('[role="dialog"], dialog[open]')) setOpen(true);
    });
    void scan();
    return () => {
      active = false;
      revision.current++;
      void stop.then(unlisten => unlisten());
    };
  }, [enabled, scan]);

  const resolved = (id: string) => setMeetings(previous => previous.filter(item => item.id !== id));
  return { meetings, failure, scanning, scan, open, setOpen, pending, setPending, resolved, discardId, setDiscardId };
}

export type Recovery = ReturnType<typeof useMeetingRecovery>;

export function MeetingRecoveryBanner({ recovery }: { recovery: Recovery }) {
  const { failure, scanning, meetings, pending, scan, setOpen } = recovery;
  if (failure) return <StatusBanner tone="warning" title="Meeting recovery scan failed"
    message={failure} actions={<button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
      disabled={scanning} onClick={() => void scan()}>{scanning ? "Checking…" : "Retry"}</button>} />;
  if (!meetings.length) return null;
  return <StatusBanner tone="warning"
    title={meetings.length === 1 ? "One meeting did not finish" : meetings.length + " meetings did not finish"}
    message={pending ? (pending.action === "discard" ? "Discarding meeting…" : "Finalizing meeting…")
      : "Review interrupted recordings and keep the available audio in meeting history."}
    actions={<button type="button" className="ow-btn ow-btn--primary ow-btn--sm"
      onClick={() => setOpen(true)}>Recover ({meetings.length})</button>} />;
}

export function MeetingRecoveryDialog({ recovery, notify, onChanged }: {
  recovery: Recovery;
  notify: (kind: "success" | "warning" | "error", message: string) => void;
  onChanged: (detail?: MeetingDetail | null) => void;
}) {
  const { meetings, setOpen, pending, setPending, scan } = recovery;
  const { discardId, setDiscardId } = recovery;
  const attached = useRef(true);
  useEffect(() => {
    attached.current = true;
    return () => { attached.current = false; };
  }, []);
  const discard = meetings.find(item => item.id === discardId && !item.unavailable);
  const close = () => discard ? setDiscardId("") : setOpen(false);

  async function resolve(id: string, action: Action) {
    if (pending || (action === "discard" && discard?.id !== id)) return;
    setDiscardId("");
    setPending({ id, action });
    try {
      const result = await resolveRecoverableMeeting(id, action);
      if (result.detail?.finalizationStatus === "incomplete") {
        notify("warning", "Transcription finished, but some audio was not recorded. Review the partial meeting in History.");
      } else notify(result.ok ? "success" : "warning", result.message);
      if (result.ok) {
        recovery.resolved(id);
        onChanged(attached.current ? result.detail : undefined);
      }
      await scan();
    } catch (error) {
      notify("error", "Could not resolve meeting recovery. " + String(error));
      // The recording drive may have disappeared while the decoder worked.
      // Refresh the available actions before the user can retry.
      await scan();
    } finally {
      setPending(null);
    }
  }

  // React otherwise reuses the Close button, so autoFocus never runs.
  if (discard) return <Modal key={discard.id} open title="Discard interrupted meeting?" onClose={close}
    footer={<>
      <button type="button" autoFocus className="ow-btn ow-btn--neutral" onClick={close}>Keep meeting</button>
      <button type="button" className="ow-btn ow-btn--danger"
        onClick={() => void resolve(discard.id, "discard")}>Discard permanently</button>
    </>}>
    <p>Permanently delete this meeting and its captured audio?</p>
    <strong style={{ overflowWrap: "anywhere" }}>{discard.title || "Untitled meeting"}</strong>
  </Modal>;

  const disconnected = meetings.some(item => item.unavailable);
  return <Modal open wide title="Some meetings did not finish"
    subtitle={disconnected
      ? "Reconnect the drive with the unavailable recording, then choose Retry. Your saved transcript stays in History."
      : "Finalize a meeting to transcribe the available audio on this computer and keep it in history. Discard permanently deletes the meeting and its audio."}
    onClose={close} footer={<button type="button" className="ow-btn ow-btn--neutral" onClick={close}>Close</button>}>
    <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
      {meetings.map(rec => {
        const busy = pending?.id === rec.id ? pending.action : undefined;
        return <div key={rec.id} className="ow-mtg-recovery-row">
          <div className="ow-mtg-recovery-info">
            <strong>{rec.title || "Untitled meeting"}</strong>
            <div className="ow-muted">{new Date(rec.startedAt).toLocaleString(undefined, {
              dateStyle: "medium", timeStyle: "short",
            })} · {rec.unavailable ? "Recording folder unavailable" : formatBytes(rec.audioBytes)}</div>
            {rec.unavailable && <div className="ow-muted ow-selectable" style={{ overflowWrap: "anywhere" }}>{rec.spoolPath}</div>}
          </div>
          {rec.unavailable ? <button type="button" className="ow-btn ow-btn--neutral"
            disabled={recovery.scanning || !!pending} onClick={() => void scan()}>
            {recovery.scanning ? "Checking…" : "Retry"}
          </button> : <div className="ow-row" style={{ gap: "8px" }}>
            <button type="button" className="ow-btn ow-btn--primary" disabled={!!pending}
              onClick={() => void resolve(rec.id, "recover")}>{busy === "recover" ? "Finalizing…" : "Finalize"}</button>
            <button type="button" className="ow-btn ow-btn--danger-outline" disabled={!!pending}
              onClick={() => setDiscardId(rec.id)}>{busy === "discard" ? "Discarding…" : "Discard"}</button>
          </div>}
        </div>;
      })}
    </div>
  </Modal>;
}
