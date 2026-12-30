import { useCallback, useEffect, useRef, useState } from "react";
import {
  Box, Ellipsis, FileText, Laptop, MessageSquareText, Mic, Server, Users, WandSparkles, Zap,
} from "lucide-react";
import { Modal, SegmentedControl, useConfirm } from "../../components";
import { RemoteLinkWire, useRemoteActivity } from "../../components/RemoteLinkWire";
import { RecordTransfer } from "../../components/RecordTransfer";
import {
  forgetRemoteHost, getRemoteJobs, getRemoteStatus, moveRemoteRoutes, renameRemoteComputer, openTailscaleDownload,
  type RemoteJobId, type RemoteJobs,
} from "../../lib/ipc";
import { jobWarning, meetingJobTitle, mergeRemoteJobs } from "../../lib/remoteJobs";
import type { SettingsSharedContext } from "./destinations";

const details = {
  text_cleanup: ["AI cleanup and rewrites", WandSparkles, "purple"],
  fast_judgments: ["Fast judgments", Zap, "green"],
  walkthrough_writeup: ["Walkthrough write-ups", FileText, "blue"],
  meeting_ai: ["Meeting AI and speaker ID", MessageSquareText, "purple"],
} as const;
type Job = RemoteJobId | "dictation" | "meetings";

export function ComputerName({ ctx, name, clientId, close }: {
  ctx: Pick<SettingsSharedContext, "setRemoteStatus">; name: string; clientId?: string; close: () => void;
}) {
  const [value, setValue] = useState(name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  return <Modal open title={`Rename ${name}`} onClose={() => { if (!busy) close(); }} footer={<>
    <button type="button" className="ow-btn ow-btn--neutral" onClick={close} disabled={busy}>Cancel</button>
    <button form="ow-computer-name" className="ow-btn ow-btn--primary" disabled={busy || (!!clientId && !value.trim())}>Save name</button>
  </>}>
    <form id="ow-computer-name" className="ow-remote-stack" onSubmit={async e => {
      e.preventDefault();
      if (busy) return;
      setBusy(true);
      try {
        ctx.setRemoteStatus(await renameRemoteComputer(clientId ?? null, value.trim()));
        close();
      } catch (err) { setError(String(err)); setBusy(false); }
    }}>
      <label className="ow-field">Computer name
        <input className="ow-input" autoFocus value={value} maxLength={80} onChange={e => setValue(e.target.value)} />
      </label>
      {!clientId && <small>Leave the name blank to restore the original.</small>}
      {error && <span role="alert">{error}</span>}
    </form>
  </Modal>;
}

export function RemoteRoutes({ ctx, host }: {
  ctx: Pick<SettingsSharedContext, "core" | "settings" | "remoteStatus" | "setRemoteStatus"
    | "models" | "runtime" | "onNotify" | "onOpenRemoteModal" | "onNavigate" | "clientOnly">;
  host: string;
}) {
  const { remoteStatus: status, settings, core, setRemoteStatus } = ctx;
  const { ask, confirmation } = useConfirm();
  const [state, setState] = useState<RemoteJobs>();
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  const [checking, setChecking] = useState(false);
  const [rename, setRename] = useState(false);
  const [error, setError] = useState("");
  const menu = useRef<HTMLDetailsElement>(null);
  const sequence = useRef(0);
  const fingerprint = status?.pairedFingerprint ?? "";
  const check = useCallback(async () => {
    const seq = ++sequence.current;
    setChecking(true);
    try {
      const next = await getRemoteJobs();
      if (seq !== sequence.current || next.fingerprint !== fingerprint) return;
      setProblem(next.problem ?? "");
      setState(old => mergeRemoteJobs(old, next));
    } catch (err) {
      if (seq === sequence.current) setProblem(String(err));
    } finally {
      if (seq === sequence.current) setChecking(false);
    }
  }, [fingerprint]);

  useEffect(() => {
    if (fingerprint) void check();
    return () => { sequence.current++; };
  }, [check, fingerprint]);

  const activity = useRemoteActivity(status);
  const clientOnly = ctx.clientOnly || state?.clientOnly;
  const dictating = settings.selectedBackend === "remote";
  const meeting = state?.meetingOnHost ?? (!clientOnly && core.meeting_speech_separate && core.meeting_asr_source === "remote");
  const live = dictating && status?.connected;
  const offline = dictating ? !live && !status?.reconnecting && (!!problem || status?.retryAfterMs != null) : !!problem;
  const connected = live || (!offline && !!state && !state.problem && !status?.reconnecting);
  const link = connected ? "Connected" : offline ? "Can't reach it" : status?.reconnecting ? "Reconnecting…" : checking ? "Checking…" : "Paired";
  const route = status?.viaTailscale ? "Tailscale" : "local network";
  // A prior services probe can be for a different engine. Keep the live
  // greeting together, including any fields the current engine omitted.
  const label = live ? status.linkEngine : state?.engine;
  const device = live ? status.linkDevice : state?.device;
  const precision = live ? status.linkComputeType : state?.computeType;
  const engine = label
    ? label + (device ? ` on ${device}` : "") + (precision ? ` (${precision})` : "")
    : `The engine selected on ${host}`;
  const own = ctx.models.find(m => m.id === settings.selectedModelId)?.name
    || (!dictating && ctx.runtime?.loadedModelName) || settings.selectedModelId || settings.selectedBackend;
  const same = !core.meeting_speech_separate && !dictating && settings.selectedBackend !== "openai_api";
  const meetingModel = (core.meeting_speech_separate && core.meeting_asr_model) || (!same && state?.localMeetingModel);
  const localMeeting = meetingModel ? ctx.models.find(m => m.id === meetingModel)?.name ?? meetingModel
    : same ? `${own} · same as dictation` : "Local speech model";
  const engineWarning = !live && !problem && state?.engineAvailable === false
    ? `Engine unavailable on ${host}${state.engineStatus ? " (" + state.engineStatus + ")" : ""}` : "";
  const rows = [
    { id: "dictation" as const, title: "Dictation", icon: Mic, color: "blue", moved: dictating, warning: engineWarning, detail: dictating ? engine : clientOnly ? "Speech API" : own },
    { id: "meetings" as const, title: "Meetings", icon: Users, color: "amber", moved: meeting, warning: engineWarning, detail: meeting ? `${engine} · asks before each meeting` : clientOnly ? "Choose the paired computer to transcribe meetings." : localMeeting },
    ...(state ? state.jobs.filter(j => j.offered || j.onHost).map(j => {
      const [name, icon, color] = details[j.id];
      const title = j.id === "meeting_ai" ? meetingJobTitle(state, j.onHost) : name;
      const warning = !problem ? jobWarning(j, state, host) : "";
      const voicesOnly = j.id === "meeting_ai" && !(j.onHost ? state.meetingRouted : state.meetingOffered).notes;
      const local = voicesOnly ? core.meeting_speaker_id_backend !== "off" : j.runsHere;
      const localDetail = !local ? "Off on this computer"
        : voicesOnly ? "Identifies speakers on this computer" : "Uses this computer’s own AI provider";
      const detail = !j.onHost ? localDetail : problem ? "Waiting for the host" : warning ? ""
        : voicesOnly ? `Identifies speakers on ${host}`
        : j.with ? `${j.with}, no API key needed here` : "No API key needed here";
      return { id: j.id, title, icon, color, moved: j.onHost, detail, warning };
    }) : []),
  ];
  const movable = rows.filter(row => !row.moved && !row.warning).map(row => row.id);
  const count = rows.filter(row => row.moved).length;
  const hasUnavailable = rows.some(row => !row.moved && row.warning);
  const missing: string[] = state?.jobs.filter(j => !j.offered).map(j => details[j.id][0]) ?? [];
  if (state && state.meetingOffered.notes !== state.meetingOffered.speakers) {
    missing.push(state.meetingOffered.notes ? "Speaker ID" : "Meeting notes");
  }
  if (state && !state.agentAsk) missing.push("Agent Ask");
  const askWarning = state?.agentAsk && state.agentAskAvailable === false ? "Agent Ask is shared but unavailable." : "";
  const offers = problem ? `${host} didn’t answer. The last list of services may be out of date.`
    : checking ? `Checking what else ${host} offers…`
    : missing.length ? `${host} isn’t offering ${new Intl.ListFormat("en",{type:"disjunction"}).format(missing)}. Turn ${missing.length === 1 ? "it" : "them"} on there to use ${missing.length === 1 ? "it" : "them"} here.`
    : state ? (askWarning || rows.some(row => row.warning) ? "" : `${host} offers every service.`) : "Check the connection to see available services.";

  async function move(ids: Job[], toHost: boolean) {
    if (busy || !fingerprint) return;
    setBusy(true);
    setError("");
    try {
      const saved = await moveRemoteRoutes({
        fingerprint, toHost, dictation: ids.includes("dictation"), meetings: ids.includes("meetings"),
        ai: ids.filter((id): id is RemoteJobId => id !== "dictation" && id !== "meetings"),
        meetingServices: toHost && ids.includes("meeting_ai") ? state?.meetingOffered : undefined,
      });
      // Ignore any probe started before this commit.
      sequence.current++;
      setChecking(false);
      if (saved.offersChecked) setProblem("");
      setState(old => mergeRemoteJobs(old, saved));
      setRemoteStatus(await getRemoteStatus());
    } catch (err) {
      setError(String(err).replace(/^Error: /, ""));
      void check();
    } finally { setBusy(false); }
  }

  async function forget() {
    if (!await ask({ title: `Forget ${host}?`, message: "To use it again, you’ll need to pair again. Saved records stay in place.",
      action: "Forget computer", danger: true })) return;
    setBusy(true);
    try {
      if (dictating) await moveRemoteRoutes({fingerprint, toHost:false, dictation:true, meetings:false, ai:[]});
      setRemoteStatus(await forgetRemoteHost());
    } catch (err) { setError(String(err)); }
    finally { setBusy(false); }
  }

  return <>
    {confirmation}
    <section className="ow-route-card ow-route-link" aria-label="Paired computer">
      <div className="ow-link-end"><Laptop size={25}/><div><strong>This computer</strong><small>{state?.localName}</small></div></div>
      <div className={`ow-route-wire ${connected ? "is-online" : ""}`}>
        <small>{count} {count === 1 ? "job" : "jobs"} sent over</small>
        <RemoteLinkWire connected={!!connected} connecting={status?.reconnecting || checking} activity={activity} beat={status?.linkBeat} />
        <small>{live && status.linkLatencyMs != null ? `${status.linkLatencyMs || "<1"} ms · ` : ""}{route}</small>
      </div>
      <div className="ow-link-end"><Server size={24} className="ow-ic-blue"/><div><strong>{host}</strong>
        <small className={connected ? "ow-link-good" : offline ? "ow-link-warning" : ""}>{link}</small></div></div>
      <details className="ow-connection-menu" ref={menu}>
        <summary aria-label="Paired computer options"><Ellipsis size={18}/></summary>
        <div onClick={() => { if (menu.current) menu.current.open = false; }}>
          <button disabled={checking} onClick={() => void check()}>Check connection and services</button>
          <button onClick={() => ctx.onNavigate("downloads", "Manage host models")}>Manage host models</button>
          <button onClick={() => setRename(true)}>Rename computer…</button>
          <button onClick={ctx.onOpenRemoteModal}>Pair another computer…</button>
          <button disabled={busy} onClick={() => void forget()}>Forget host…</button>
        </div>
      </details>
      <small className="ow-route-id">Paired with {host} at {status?.pairedHostAddress || settings.remoteHostAddress}.
        {status?.tailscaleFallback && ` Also available over Tailscale at ${status.tailscaleFallback}.`}
        {fingerprint && ` Its identity is ${fingerprint.slice(0,20).match(/.{1,4}/g)?.join("-")}.`}
      </small>
      {rename && <ComputerName ctx={ctx} name={host} close={() => setRename(false)} />}
    </section>
    <section className="ow-route-card" aria-label="Job routing">
      <header><strong>Which computer does each job?</strong>
        {!!movable.length && <button className="ow-route-action" disabled={busy || !state?.offersChecked || checking || !!problem}
          onClick={() => void move(movable, true)}>{hasUnavailable ? "Send ready jobs" : "Send all"} to {host}</button>}
        {engineWarning && <small className="ow-link-warning">{engineWarning}</small>}
      </header>
      {error && <div className="ow-route-error" role="alert">{error}</div>}
      {rows.map(({ id, title, moved, detail, warning, color, icon: Icon }) =>
        <div className="ow-job-row" key={id}>
          <Icon size={17} className={`ow-ic-${color}`}/>
          <div><strong>{title}</strong>{detail && <small>{detail}</small>}
            {warning && id !== "dictation" && id !== "meetings" && <small className="ow-link-warning">{warning}</small>}</div>
          {clientOnly && id === "meetings" ? (
            <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={moved || busy || !fingerprint || !state}
              onClick={() => void move(["meetings"], true)}>
              {moved ? `Using ${host}` : `Use ${host}`}
            </button>
          ) : <SegmentedControl compact ariaLabel={title} value={moved ? "host" : "here"}
            options={[
              {value:"here",label:id === "dictation" && clientOnly ? "Speech API" : "This computer",disabled:busy || !fingerprint},
              {value:"host",label:host,disabled:busy || !fingerprint},
            ]} onChange={v => { if ((v === "host") !== moved) void move([id], v === "host"); }}/>}
        </div>
      )}
      <div className="ow-job-row ow-job-records">
        <Box size={17} className="ow-ic-blue" />
        <div><strong>Records</strong><small>Kept here. Choose which records to copy to {host}.</small>
          <RecordTransfer key={status?.pairedScope} host={host} scope={status?.pairedScope}/>
        </div>
      </div>
      {(offers || askWarning) && <small className="ow-route-footer" role="status" title={problem}>
        {offers} {!problem && !checking && askWarning}
      </small>}
    </section>
    {!status?.viaTailscale && !status?.tailscaleFallback && <small className="ow-muted">To use {host} away from home, <button className="ow-route-action" onClick={() => void openTailscaleDownload().catch(e => ctx.onNotify("error", String(e)))}>get Tailscale</button> on both computers and sign in with the same account.</small>}
  </>;
}
