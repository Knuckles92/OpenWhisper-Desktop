import { useEffect, useRef, useState } from "react";
import { ShieldAlert, ShieldCheck } from "lucide-react";
import {
  macAccess,
  respondConsent,
  subscribeEvent,
  type ConsentRequestEvent,
} from "../lib/ipc";
import { Badge } from "./Badge";
import { Modal } from "./Modal";
import { StatusBanner } from "./StatusBanner";

export interface ConsentPromptModalProps {
  onNotify?: (message: string) => void;
}

export function QuitConfirmation({ request, submitting, onDecision }: {
  request: ConsentRequestEvent;
  submitting: boolean;
  onDecision: (approved: boolean) => void;
}) {
  useEffect(() => {
    // Escape dismisses only the quit decision, keeping the underlying draft open.
    const cancel = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!submitting) onDecision(false);
    };
    window.addEventListener("keydown", cancel, true);
    return () => window.removeEventListener("keydown", cancel, true);
  }, [submitting, onDecision]);

  return (
    <Modal
      open
      title={request.title}
      onClose={() => onDecision(false)}
      footer={
        <>
          <button type="button" autoFocus className="ow-btn ow-btn--neutral"
            disabled={submitting} onClick={() => onDecision(false)}>
            {request.denyLabel}
          </button>
          <button type="button" className="ow-btn ow-btn--danger"
            disabled={submitting} onClick={() => onDecision(true)}>
            {request.allowLabel}
          </button>
        </>
      }
    >
      <div className="ow-quit-review">
        <StatusBanner
          tone="warning"
          title={`OpenWhisper is busy with ${request.destination}.`}
          message={request.detail}
        />
      </div>
    </Modal>
  );
}

export function SystemAudioPrompt({ request, submitting, onDecision }: {
  request: ConsentRequestEvent;
  submitting: boolean;
  onDecision: (approved: boolean, retry?: boolean) => void;
}) {
  const audio = request.systemAudio!;
  const [notice, setNotice] = useState("");
  const mac = audio.platform === "macos";
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(audio.commands);
      setNotice("Diagnostic commands copied.");
    } catch { setNotice("Select the commands above and copy them manually."); }
  };
  return <Modal open title={audio.title} onClose={() => onDecision(false)} footer={<>
    <button autoFocus type="button" className="ow-btn ow-btn--neutral" disabled={submitting}
      onClick={() => onDecision(false)}>{request.denyLabel}</button>
    <button type="button" className="ow-btn ow-btn--neutral" disabled={submitting}
      onClick={() => onDecision(false, true)}>Retry detection</button>
    <button type="button" className="ow-btn ow-btn--primary" disabled={submitting}
      onClick={() => onDecision(true)}>{request.allowLabel}</button>
  </>}>
    <div className="ow-meeting-setup">
      <p>{audio.detail}</p>
      <p>Recording with just your microphone may leave other participants out of the transcript.
        This choice applies to this meeting only.</p>
      {mac && <button type="button" className="ow-btn ow-btn--neutral"
        onClick={() => void macAccess("open_screen_recording").catch(error => setNotice(String(error)))}>
        Open System Settings and request Screen Recording for fallback
      </button>}
      <details><summary>Setup guide</summary><p>{audio.guide}</p></details>
      {audio.commands && <details open={!audio.collapsed}>
        <summary>Diagnostic commands</summary>
        <pre className="ow-selectable" style={{whiteSpace: "pre-wrap"}}>{audio.commands}</pre>
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm"
          onClick={() => void copy()}>Copy commands</button>
      </details>}
      {notice && <p role="status">{notice}</p>}
    </div>
  </Modal>;
}

function formatConsentKind(kind: string): string {
  const normalized = kind.trim().toLowerCase();
  if (normalized === "remote_meeting_audio") return "Live meeting audio";
  if (normalized === "meeting_backup") return "Backup note taker";
  if (normalized.includes("meeting")) return "Meeting AI Insights";
  if (normalized.includes("browser") || normalized.includes("cloud")) return "Browser Cloud Request";
  if (normalized.includes("speaker")) return "OpenAI Speaker Pass";
  if (normalized.includes("action")) return "Action Confirmation";
  return kind.replace(/[_-]+/g, " ");
}

export function ConsentPromptModal({ onNotify }: ConsentPromptModalProps) {
  const [queue, setQueue] = useState<ConsentRequestEvent[]>([]);
  const [submitting, setSubmitting] = useState(false);
  const denyButtonRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    let active = true;
    const requests = subscribeEvent("consent:request", (req) => {
      if (!active || !req?.requestId) return;
      setQueue((prev) =>
        prev.some((item) => item.requestId === req.requestId) ? prev : [...prev, req]
      );
    });
    const closed = subscribeEvent("consent:closed", ({ requestId }) => {
      if (active) setQueue((prev) => prev.filter((item) => item.requestId !== requestId));
    });
    return () => {
      active = false;
      void requests.then((stop) => stop());
      void closed.then((stop) => stop());
    };
  }, []);

  const current = queue[0] ?? null;
  const isSpeakerPass = current?.kind === "openai_speaker_pass";
  const sendsAudio = isSpeakerPass || current?.kind === "remote_meeting_audio";

  // Per docs/port/differences.md (a31-speaker-pass-explicit), OpenAI speaker pass defaults focus to Cancel.
  useEffect(() => {
    if (!current || !sendsAudio) return;
    const raf = window.requestAnimationFrame(() => {
      denyButtonRef.current?.focus();
    });
    return () => window.cancelAnimationFrame(raf);
  }, [current, sendsAudio]);

  const handleDecision = async (approved: boolean, retryAudio = false) => {
    if (!current || submitting) return;
    setSubmitting(true);
    try {
      const result = await respondConsent(current.requestId, approved, retryAudio);
      if (!result.ok) {
        onNotify?.("This confirmation is no longer active.");
      } else if (current.kind !== "quit_busy" && !current.systemAudio) onNotify?.(
        approved
          ? `Approved: ${current.title}`
          : `Declined: ${current.title}`
      );
    } catch (err) {
      onNotify?.(`Consent response error: ${String(err)}`);
      if (current.kind === "quit_busy" || current.systemAudio) return;
    } finally {
      setSubmitting(false);
    }
    setQueue((prev) => prev.filter((item) => item.requestId !== current.requestId));
  };

  if (current?.kind === "meeting_system_audio" && current.systemAudio) {
    return <SystemAudioPrompt key={current.requestId} request={current}
      submitting={submitting} onDecision={handleDecision} />;
  }
  if (current?.kind === "quit_busy") {
    return <QuitConfirmation key={current.requestId} request={current}
      submitting={submitting} onDecision={(approved) => void handleDecision(approved)} />;
  }

  return (
    <Modal
      open={Boolean(current)}
      title={current?.title || "Confirm External Request"}
      subtitle="Ephemeral one-time desktop approval — never saved silently for future sessions."
      onClose={() => void handleDecision(false)}
      footer={
        current ? (
          <>
            <button
              ref={denyButtonRef}
              type="button"
              className="ow-btn ow-btn--neutral"
              disabled={submitting}
              onClick={() => void handleDecision(false)}
            >
              {current.denyLabel || (isSpeakerPass ? "Cancel" : "Deny")}
            </button>
            <button
              type="button"
              className="ow-btn ow-btn--primary"
              disabled={submitting}
              onClick={() => void handleDecision(true)}
            >
              <ShieldCheck size={15} />
              {current.allowLabel || "Allow Once"}
            </button>
          </>
        ) : undefined
      }
    >
      {current && (
        <div className="ow-tile-stack">
          <div className="ow-row ow-row--between ow-row--wrap">
            <Badge tone="warning" size="sm">
              <ShieldAlert size={12} />
              {formatConsentKind(current.kind)}
            </Badge>
            {queue.length > 1 && (
              <span className="ow-muted" style={{ fontSize: "0.78rem" }}>
                +{queue.length - 1} more pending
              </span>
            )}
          </div>

          {current.kind.startsWith("action_") ? (
            <div style={{ minWidth: 0, overflowWrap: "anywhere" }}>
              <strong>{current.destination}</strong>
              <pre style={{ whiteSpace: "pre-wrap", maxHeight: "35vh", overflow: "auto", fontSize: "0.86rem" }}>
                {current.detail}
              </pre>
            </div>
          ) : (
          <StatusBanner
            tone={sendsAudio ? "warning" : "info"}
            title={`Destination: ${current.destination}`}
            message={current.detail}
          />
          )}
          {isSpeakerPass && (
            <p className="ow-muted" style={{ fontSize: "0.8rem" }}>
              What stays local: Your microphone track, transcript text, and participant names never
              leave this computer. Cancel is selected by default.
            </p>
          )}
        </div>
      )}
    </Modal>
  );
}
