import { useState } from "react";
import { PairingProgress, PairingRecovery, useRemotePairing } from "./RemotePairing";
import type { useNearbyHosts } from "./useNearbyHosts";
import type { RemoteDiscoveredHost, RemoteStatusInfo } from "../lib/ipc";

/** Quick Record has already selected Remote. Pairing here leaves AI and meeting routes alone. */
export function QuickPairing({ discovery, status, enabled, onStatus, onManual }: {
  discovery: ReturnType<typeof useNearbyHosts>;
  status: RemoteStatusInfo | null;
  enabled: boolean;
  onStatus: (status: RemoteStatusInfo) => void;
  onManual: () => void;
}) {
  const { hosts, scanning, scan, message } = discovery;
  const [dismissed, setDismissed] = useState(false);
  const [swept, setSwept] = useState(false);
  const [error, setError] = useState("");
  const [codeHost, setCodeHost] = useState<RemoteDiscoveredHost>();
  const [code, setCode] = useState("");
  const pairing = useRemotePairing(enabled, onStatus, setError);
  const normal = "ow-btn ow-btn--neutral ow-btn--sm";
  const primary = "ow-btn ow-btn--primary ow-btn--sm";

  const search = (sweep: boolean) => {
    setError("");
    setDismissed(false);
    setSwept(sweep);
    void scan(sweep);
  };
  const useHost = (host: RemoteDiscoveredHost) => {
    setError("");
    setCode("");
    if (host.approval || host.canPairWithoutCode) {
      void pairing.startPair(host.address, host.name, host.viaTailscale && host.canPairWithoutCode);
    } else {
      setCodeHost(host);
    }
  };

  if (status?.pendingPairingSave) return <PairingRecovery key={status.pendingPairingSave.id}
    pending={status.pendingPairingSave} disabled={!enabled} onResolved={onStatus} />;
  if (pairing.busy) return <PairingProgress challenge={pairing.challenge} cancel={pairing.cancel} />;
  return <div className="ow-qr-pair">
    {error && <small role="alert">{error}</small>}
    {codeHost ? <form className="ow-row ow-row--wrap" onSubmit={event => {
      event.preventDefault();
      setError("");
      void pairing.startPair(codeHost.address, codeHost.name, false, code);
    }}>
      <label>Pairing code from {codeHost.name}
        <input className="ow-input" value={code} inputMode="numeric" placeholder="6 digits"
          onChange={event => setCode(event.target.value.replace(/\D/g, "").slice(0, 6))} />
      </label>
      <button className={primary} disabled={!enabled || code.length !== 6}>Pair</button>
      <button type="button" className={normal} onClick={() => {
        setCodeHost(undefined); setCode(""); setError("");
      }}>Cancel</button>
    </form> : <>
      <div className="ow-row ow-row--between ow-row--wrap">
        <strong>{dismissed ? "Not paired" : scanning ? "Looking for computers…" :
          hosts.length === 1 ? "Found " + hosts[0].name :
            hosts.length ? hosts.length + " remote engines available" : "No RustyWhisper hosts found"}</strong>
        <button className={normal} disabled={!enabled || scanning} onClick={() => search(false)}>Search again</button>
      </div>
      {!dismissed && message && <small role="status">{message}</small>}
      {!dismissed && hosts.length > 0 && <small>Choose a computer to transcribe your dictation audio.</small>}
      {!dismissed && hosts.map(host => <div className="ow-row ow-row--between ow-row--wrap" key={host.id}>
        <div>
          {hosts.length > 1 && <strong>{host.name}</strong>}
          <small>{host.viaTailscale ? "Tailscale" : "On this network"} · {host.address}</small>
          {host.engineLabel && <small>{host.engineLabel}</small>}
        </div>
        <button className={primary} disabled={!enabled || scanning || !host.compatible} onClick={() => useHost(host)}>
          {!host.compatible ? "Incompatible" : host.approval || host.canPairWithoutCode ? "Use " + host.name : "Use a code"}
        </button>
      </div>)}
      <div className="ow-row ow-row--wrap">
        {hosts.length > 0 && !dismissed && !scanning &&
          <button className={normal} onClick={() => { setDismissed(true); setError(""); }}>Not now</button>}
        {!hosts.length && !scanning && !swept &&
          <button className={normal} disabled={!enabled} onClick={() => search(true)}>Check every address</button>}
        <button className="ow-studio-link" onClick={onManual}>Manual setup</button>
      </div>
    </>}
  </div>;
}
