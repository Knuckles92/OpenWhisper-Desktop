import { useEffect, useState } from "react";
import { PairingProgress, PairingRecovery, useRemotePairing } from "../components/RemotePairing";
import { useNearbyHosts } from "../components/useNearbyHosts";
import {
  getCoreSettings, getRemoteStatus, getServerStatuses, moveRemoteRoutes, patchCoreSettings,
  subscribeEvent, type AppSettings, type CoreSettings, type RemoteStatusInfo,
  type ServerStatuses, type SpeechModelInfo,
} from "../lib/ipc";
import { RemoteHostPanel } from "./settings/RemoteHostPanel";
import { RemoteRoutes } from "./settings/RemoteRoutes";
import { UseInviteTile } from "./settings/RemoteSharing";
import type { SettingsSharedContext } from "./settings/destinations";
import "./settings/remoteEngine.css";

type Notify = SettingsSharedContext["onNotify"];

export default function GuidedRemoteStep({ step, settings, models, onNotify, onNavigate, clientOnly }: {
  step: "connect" | "hostAI" | "share";
  clientOnly?: boolean;
  settings: AppSettings;
  models: SpeechModelInfo[];
  onNotify: Notify;
  onNavigate: SettingsSharedContext["onNavigate"];
}) {
  const [remoteStatus, setRemoteStatus] = useState<RemoteStatusInfo | null>(null);
  const [serverStatuses, setServerStatuses] = useState<ServerStatuses | null>(null);
  const [core, setCore] = useState<CoreSettings>();
  const [error, setError] = useState("");
  const [reload, setReload] = useState(0);

  useEffect(() => {
    let active = true;
    let updated = false;
    setError("");
    const stop = subscribeEvent("remote:status_changed", status => {
      if (active) {
        updated = true;
        setRemoteStatus(status);
      }
    });
    void Promise.all([getRemoteStatus(), getCoreSettings(), step === "share" ? getServerStatuses() : null])
      .then(([status, snapshot, servers]) => {
        if (!active) return;
        if (!updated) setRemoteStatus(status);
        setCore(snapshot);
        setServerStatuses(servers);
      })
      .catch(err => { if (active) setError(String(err)); });
    return () => { active = false; void stop.then(unsubscribe => unsubscribe()); };
  }, [step, reload]);

  if (error) return <div role="alert">
    Could not load connection settings. {error}
    <button className="ow-btn ow-btn--neutral" onClick={() => setReload(n => n + 1)}>Retry</button>
  </div>;
  if (!remoteStatus || !core) return <div role="status">Checking connection settings…</div>;
  const ctx = {
    core, settings, models, remoteStatus, setRemoteStatus, serverStatuses, setServerStatuses, clientOnly,
    runtime: null, onNotify, onNavigate, onOpenRemoteModal: () => onNavigate("remote_engine"),
    onPatchCore: async (patch: Partial<CoreSettings>) => {
      try { setCore(await patchCoreSettings(patch)); }
      catch (err) { onNotify("error", String(err)); }
    },
  };
  return <div className="ow-remote-stack">
    {step === "share" ? <>
      <h2>Share this computer</h2>
      <RemoteHostPanel guided ctx={ctx} target="" />
    </> : step === "connect" ? (
      <Connect status={remoteStatus} setStatus={setRemoteStatus} settings={settings} onNotify={onNotify} />
    ) : <>
      <h2>Choose what to send to your host</h2>
      {remoteStatus.pairedHostName ? <>
        <small>Choose the jobs your host will handle. Each choice saves immediately.
          Meeting audio and AI still need your approval for each meeting.</small>
        <RemoteRoutes ctx={ctx} host={remoteStatus.pairedHostName} key={remoteStatus.pairedFingerprint} />
      </> : <p>Go back to Connect and pair a computer to see its available services.</p>}
    </>}
  </div>;
}

function Connect({ status, setStatus, settings, onNotify }: {
  status: RemoteStatusInfo;
  setStatus: (status: RemoteStatusInfo) => void;
  settings: AppSettings;
  onNotify: Notify;
}) {
  const host = status.pairedHostName;
  const [address, setAddress] = useState(settings.remoteHostAddress || "");
  const [code, setCode] = useState("");
  const [routing, setRouting] = useState(false);
  const [error, setError] = useState("");
  const { hosts, scanning, scan, message } = useNearbyHosts(!host && !status.pendingPairingSave);
  const useHost = async (next: RemoteStatusInfo) => {
    setStatus(next);
    setCode("");
    setError("");
    setRouting(true);
    try {
      if (!next.pairedFingerprint) throw new Error("Check the host identity and try again.");
      // Only a successful pairing or the explicit button below can move audio.
      // Binding to the approved fingerprint protects against a host change.
      await moveRemoteRoutes({
        fingerprint: next.pairedFingerprint, toHost: true, dictation: true, meetings: false, ai: [],
      });
      onNotify("success", "Dictation now uses " + next.pairedHostName + ".");
    } catch (err) {
      setError("Could not switch dictation to the paired computer. " + String(err));
    } finally {
      setRouting(false);
    }
  };
  const pairing = useRemotePairing(true, useHost, setError);
  const busy = pairing.busy || routing;
  return <>
    <h2>Connect to a host</h2>
    <small>Pairing here sends your dictation audio to this computer. You can choose other jobs on the Host AI step.</small>
    {error && <div className="ow-route-error" role="alert">{error}</div>}
    {status.pendingPairingSave ? (
      <PairingRecovery key={status.pendingPairingSave.id} pending={status.pendingPairingSave}
        currentHost={host} disabled={busy} onResolved={(next, saved) => {
          if (saved) void useHost(next);
          else setStatus(next);
        }} />
    ) : host ? <section className="ow-gs-card">
      <strong>Paired with {host}</strong>
      <small>{status.pairedHostAddress} · Identity {status.pairedFingerprint?.slice(0, 16)}</small>
      {settings.selectedBackend === "remote" ? <div role="status">Dictation uses {host}.</div> :
        <button className="ow-btn ow-btn--primary" disabled={busy} onClick={() => void useHost(status)}>
          Use {host} for dictation
        </button>}
    </section> : <>
      {!busy && <UseInviteTile ctx={{onNotify}} onPaired={useHost} />}
      <section className="ow-gs-card">
        <div className="ow-row ow-row--between ow-row--wrap">
          <strong>Nearby computers</strong>
          <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={scanning || busy} onClick={() => void scan()}>
            {scanning ? "Searching…" : "Search again"}
          </button>
        </div>
        {message && <small role="status">{message}</small>}
        {hosts.map(h => <div className="ow-row ow-row--between ow-row--wrap" key={h.id}>
          <div><strong>{h.name}</strong><small>{h.address} · {h.engineLabel}</small></div>
          <button className="ow-btn ow-btn--neutral ow-btn--sm" disabled={!h.compatible || busy}
            onClick={() => {
              setError("");
              if (h.approval || h.canPairWithoutCode) void pairing.startPair(h.address, h.name, h.canPairWithoutCode);
              else { setAddress(h.address); setCode(""); }
            }}>
            {!h.compatible ? "Incompatible" : h.approval || h.canPairWithoutCode ? "Connect" : "Use a code"}
          </button>
        </div>)}
        <form className="ow-row ow-row--wrap" style={{ gap: 8 }} onSubmit={event => {
          event.preventDefault();
          setError("");
          void pairing.startPair(address.trim(), undefined, address.trim().startsWith("100."), code);
        }}>
          <input className="ow-input" style={{ flex: "2 1 200px" }} aria-label="Host address"
            placeholder="Host address" value={address} onChange={e => setAddress(e.target.value)} />
          <input className="ow-input" style={{ flex: "1 1 130px" }} aria-label="Pairing code" inputMode="numeric"
            placeholder="6-digit code (optional)" value={code} onChange={e => setCode(e.target.value)} />
          <button className="ow-btn ow-btn--primary" disabled={busy || !address.trim()}>Pair</button>
        </form>
        {pairing.busy && <PairingProgress challenge={pairing.challenge} cancel={pairing.cancel} />}
      </section>
    </>}
  </>;
}
