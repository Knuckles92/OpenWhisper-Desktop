import { useEffect, useRef, useState } from "react";
import { IS_MAC } from "../lib/platform";
import {
  confirmRemotePair,
  getRemoteStatus,
  macAccess,
  requestRemotePair,
  resolvePairingSave,
  type RemotePairingSave,
  type RemotePairChallenge,
  type RemoteStatusInfo,
} from "../lib/ipc";

export function PairingRecovery({ pending, currentHost, disabled, onResolved }: {
  pending: RemotePairingSave; currentHost?: string | null; disabled?: boolean;
  onResolved: (status: RemoteStatusInfo, saved: boolean) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const resolve = async (retry: boolean) => {
    setBusy(true);
    setError("");
    try {
      onResolved(await resolvePairingSave(pending.id, retry), retry);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };
  return <div className="ow-remote-paired-card">
    <strong>Finish pairing with {pending.hostName}</strong>
    <p>{pending.address} · {pending.fingerprint}</p>
    <p>The host approved this computer. {IS_MAC
      ? "Retry Keychain access and allow RustyWhisper to save the connection key. If no prompt appears, unlock the login keychain and check Access Control for the RustyWhisper item in Keychain Access."
      : "Unlock your credential store and allow access if prompted."} You can retry here until you quit RustyWhisper.</p>
    {currentHost && <p>Saving this key will replace your pairing with {currentHost}.</p>}
    {error && <p role="alert">{error}</p>}
    <div className="ow-row ow-row--wrap">
      <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" disabled={busy || disabled}
        onClick={() => void resolve(true)}>{busy ? "Working…" : IS_MAC ? "Retry Keychain access" : "Retry saving key"}</button>
      {IS_MAC && <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy || disabled}
        onClick={() => void macAccess("open_keychain").catch(err => setError(String(err)))}>Open Keychain Access</button>}
      <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" disabled={busy || disabled}
        onClick={() => void resolve(false)}>Discard key</button>
    </div>
  </div>;
}

// Only the host can grant an approval request. The client shows the same
// comparison digits until that decision arrives or the user leaves the page.
export function useRemotePairing(
  active: boolean,
  onPaired: (status: RemoteStatusInfo) => void,
  onError: (message: string) => void,
) {
  const attempt = useRef<{ id?: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [challenge, setChallenge] = useState<RemotePairChallenge | null>(null);

  function cancel() {
    const id = attempt.current?.id;
    attempt.current = null;
    setBusy(false);
    setChallenge(null);
    if (id) void confirmRemotePair(id, false).catch(() => {});
  }

  useEffect(() => {
    if (active) return cancel;
  }, [active]);

  async function startPair(address: string, name?: string, trusted = false, code?: string) {
    if (attempt.current || !active) return;
    const current: { id?: string } = {};
    attempt.current = current;
    setBusy(true);
    try {
      const reply = await requestRemotePair(address, name, code?.trim() || undefined, trusted);
      if (attempt.current !== current) {
        if (reply.status === "awaiting_sas") await confirmRemotePair(reply.requestId, false);
        return;
      }
      let status: RemoteStatusInfo;
      if (reply.status === "awaiting_sas") {
        current.id = reply.requestId;
        setChallenge(reply);
        status = await confirmRemotePair(reply.requestId, true);
      } else {
        status = await getRemoteStatus();
      }
      if (attempt.current === current) onPaired(status);
    } catch (err) {
      if (attempt.current === current) onError(`Pairing failed. ${String(err)}`);
    } finally {
      if (attempt.current === current) {
        attempt.current = null;
        setChallenge(null);
        setBusy(false);
      }
    }
  }

  return { busy, challenge, startPair, cancel };
}

export function PairingProgress({
  challenge,
  cancel,
}: {
  challenge: RemotePairChallenge | null;
  cancel: () => void;
}) {
  if (!challenge) return <div role="status" className="ow-muted">Connecting…</div>;
  return (
    <div className="ow-sas-box" style={{ overflowWrap: "anywhere" }}>
      <strong role="status">Waiting for {challenge.hostName} to approve</strong>
      <div className="ow-sas-code ow-mono" aria-label="6-digit verification code">
        {challenge.sasCode}
      </div>
      <div>On {challenge.hostName}, choose Allow if the numbers match. If they differ, choose Deny.</div>
      <details className="ow-muted">
        <summary>Certificate fingerprint</summary>
        <span className="ow-mono">{challenge.fingerprint}</span>
      </details>
      <div>
        <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={cancel}>
          Cancel request
        </button>
      </div>
    </div>
  );
}
