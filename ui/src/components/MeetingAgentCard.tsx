import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, Copy, Plug, ShieldCheck } from "lucide-react";
import { Modal } from "./Modal";
import {
  configureMeetingAgent, getMeetingAgentAccess, subscribeEvent,
  type MeetingAgentAccess, type MeetingAgentAction,
} from "../lib/ipc";

function summary(access?: MeetingAgentAccess) {
  if (!access) return "Checking local MCP access…";
  if (!access.running) return access.writes ? "Writes allowed · local MCP stopped" : "Connect your assistant over MCP.";
  if (!access.writes) return "MCP running · agent writes off";
  return access.liveEvents ? "MCP ready · agents can post notes" : "Writes on · live events off";
}

interface Props {
  selected?: boolean;
  onSelect?: () => void;
  onSettings: () => void;
  onNotify: (kind: "success" | "error", message: string) => void;
}

export function MeetingAgentCard({ selected, onSelect, onSettings, onNotify }: Props) {
  const [access, setAccess] = useState<MeetingAgentAccess>();
  const [setup, setSetup] = useState(false);
  const [include, setInclude] = useState(false);
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState("");
  const request = useRef(0);
  const timer = useRef<number | undefined>(undefined);
  const cancel = useRef<HTMLButtonElement>(null);
  const refresh = useCallback(async () => {
    const revision = ++request.current;
    try {
      const status = await getMeetingAgentAccess();
      if (revision === request.current) setAccess(status);
    } catch (err) {
      if (revision === request.current) setError(String(err));
    }
  }, []);
  useEffect(() => {
    const off = subscribeEvent("openwhisper://settings-updated", () => void refresh());
    void refresh();
    window.addEventListener("focus", refresh);
    return () => {
      ++request.current;
      clearTimeout(timer.current);
      window.removeEventListener("focus", refresh);
      void off.then((stop) => stop());
    };
  }, [refresh]);
  useEffect(() => { if (setup) cancel.current?.focus(); }, [setup]);

  const ready = access?.running && access.liveEvents && access.writes;
  const openSetup = () => {
    setInclude(!access?.running);
    setError("");
    setSetup(true);
  };
  const close = () => {
    if (busy) return;
    setError("");
    setSetup(false);
  };
  const run = async (action: MeetingAgentAction) => {
    if (busy) return;
    setBusy(true);
    setError("");
    clearTimeout(timer.current);
    setCopied(false);
    try {
      const next = await configureMeetingAgent(action);
      ++request.current;
      setAccess(next);
      setSetup(false);
      if (action.kind === "copy_prompt" || action.kind === "enable_and_copy") {
        setCopied(true);
        timer.current = window.setTimeout(() => setCopied(false), 2000);
        onNotify("success", action.kind === "enable_and_copy" && action.includeConnection
          ? "Copied the prompt and access token. Paste only into an assistant you trust."
          : "Copied the meeting prompt.");
      }
    } catch (err) {
      setError(String(err));
      void refresh();
    } finally {
      setBusy(false);
    }
  };
  const writes = !!access?.writes;
  const disabled = busy || !access;
  const toggle = () => {
    if (writes) void run({ kind: "disable_writes" });
    else if (access?.running && access.liveEvents) void run({ kind: "allow_writes" });
    else openSetup();
  };

  return <div className="ow-agent-card">
    {onSelect ? <label>
      <input type="radio" name="note-taker" checked={selected} onChange={onSelect}/>
      <span>My own agent<small>{summary(access)}</small></span>
    </label> : <div className="ow-agent-live"><strong>My own agent</strong><small>{summary(access)}</small></div>}
    <div className="ow-agent-actions">
      <button type="button" className="ow-studio-link" disabled={disabled} aria-label="Copy prompt for your own agent"
        onClick={() => ready ? void run({ kind: "copy_prompt" }) : openSetup()}>
        {copied ? <Check size={13}/> : <Copy size={13}/>}{copied ? "Copied" : "Copy prompt"}
      </button>
      <button type="button" className="ow-studio-link" disabled={disabled} aria-pressed={writes}
        title={writes ? "Stop agent writes. Live event access stays unchanged." : "Allow MCP assistants to post meeting notes"}
        onClick={toggle}><ShieldCheck size={13}/>{writes ? "Writes on" : "Allow writes"}</button>
      {ready && <button type="button" aria-label="Meeting agent connection details" className="ow-studio-link"
        title="Copy a prompt with connection details" disabled={busy} onClick={openSetup}><Plug size={14}/></button>}
    </div>
    {!setup && error && <div role="alert">{error} <button className="ow-studio-link" type="button"
      onClick={() => { setError(""); void refresh(); }}>Retry</button></div>}
    {!onSelect && <button type="button" className="ow-studio-link" onClick={onSettings}>MCP permissions</button>}
    {setup && access && createPortal(
      <Modal open title="Copy meeting agent prompt" subtitle="Connect an assistant on this computer" onClose={close}
        footer={<>
          <button ref={cancel} className="ow-btn ow-btn--neutral" disabled={busy} type="button" onClick={close}>Cancel</button>
          <button className="ow-btn ow-btn--primary" disabled={busy} type="button"
            onClick={() => void run({ kind: "enable_and_copy", confirmedUrl: access.url, includeConnection: include })}>
            {busy ? "Connecting…" : ready ? "Copy prompt" : "Enable MCP and copy prompt"}
          </button>
        </>}>
        <div className="ow-agent-setup">
          <div>{access.running ? "Local MCP is running at" : "Start local MCP for this session at"}
            <code>{access.url}</code>
          </div>
          <p>Assistants with the access token can read saved records, follow live events and transcripts, and post meeting notes, decisions and action items.</p>
          <p>Live event and meeting write permissions stay enabled until you turn them off in Settings → API &amp; MCP. Your note taker selection stays the same.</p>
          <label><input type="checkbox" checked={include} disabled={busy}
            onChange={(event) => setInclude(event.target.checked)}/> Include the MCP address and access token</label>
          <small>{include ? "The clipboard will contain a reusable credential. Only paste it into an assistant you trust."
            : "Use this option for an assistant already connected to RustyWhisper."}</small>
          {error && <div role="alert">{error}</div>}
        </div>
      </Modal>, document.body)}
  </div>;
}
