import { useEffect, useState } from "react";
import { RecordTransfer } from "./RecordTransfer";
import { PairingProgress, PairingRecovery, useRemotePairing } from "./RemotePairing";
import { useNearbyHosts } from "./useNearbyHosts";
import {
  Check,
  Clock,
  Copy,
  Globe,
  History,
  KeyRound,
  Laptop,
  Network,
  RefreshCw,
  Server,
  Shield,
  Trash2,
  Wifi,
  X,
} from "lucide-react";
import { Badge } from "./Badge";
import { Modal } from "./Modal";
import { SegmentedControl } from "./SegmentedControl";
import { StatusBanner } from "./StatusBanner";
import { Switch } from "./Switch";
import {
  forgetRemoteHost,
  generateRemotePairCode,
  getRemoteStatus,
  grantRemoteSession,
  listPeerHistory,
  respondRemotePairApproval,
  revokeRemoteClient,
  revokeRemoteSession,
  setRemoteHostMode,
  subscribeEvent,
  type HistoryEntry,
  type RemotePairApprovalRequestEvent,
  type RemotePendingApproval,
  type RemoteStatusInfo,
} from "../lib/ipc";

export interface RemotePairModalProps {
  open: boolean;
  clientOnly?: boolean;
  onClose: () => void;
  onStatusChange?: (status: RemoteStatusInfo) => void;
  onUseForDictation?: (hostName: string) => void;
  onUseForMeetings?: () => void;
  onNotify: (message: string) => void;
}

export function normalizeRemoteApprovalEvent(
  req: RemotePairApprovalRequestEvent
): RemotePendingApproval {
  return {
    requestId: req.requestId,
    clientName: req.clientName || req.deviceName || "Remote Computer",
    clientAddress: req.clientAddress || req.host || "Unknown host",
    sasCode: req.sasCode,
    expiresAt: req.expiresAt || new Date(Date.now() + 90_000).toISOString(),
  };
}

function formatRemaining(expiresAt: string | null, nowMs: number): string {
  if (!expiresAt) return "Inactive";
  const diffSec = Math.max(0, Math.floor((new Date(expiresAt).getTime() - nowMs) / 1000));
  if (diffSec <= 0) return "Expired";
  const m = Math.floor(diffSec / 60);
  const s = diffSec % 60;
  return `${m}:${String(s).padStart(2, "0")} left`;
}

export function RemotePairModal({
  open,
  clientOnly,
  onClose,
  onStatusChange,
  onUseForDictation,
  onUseForMeetings,
  onNotify,
}: RemotePairModalProps) {
  const [roleTab, setRoleTab] = useState<"client" | "host">("client");
  const [status, setStatus] = useState<RemoteStatusInfo | null>(null);
  const { hosts, scanning, scan, message } = useNearbyHosts(open && roleTab === "client");
  const [manualAddress, setManualAddress] = useState("");
  const [manualCode, setManualCode] = useState("");
  const pairing = useRemotePairing(open && roleTab === "client", (status) => {
    setManualCode("");
    setStatus(status);
    onStatusChange?.(status);
    onNotify(`Paired with ${status.pairedHostName}`);
  }, onNotify);
  const [livePendingApproval, setLivePendingApproval] =
    useState<RemotePendingApproval | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());

  // Peer history viewer (15-min read-only session)
  const [peerHistory, setPeerHistory] = useState<HistoryEntry[]>([]);
  const [loadingPeerHistory, setLoadingPeerHistory] = useState(false);

  const [hostCodeBusy, setHostCodeBusy] = useState(false);

  useEffect(() => {
    if (!open) return;
    let activeRequest = true;
    void getRemoteStatus().then(async (st) => {
      if (!activeRequest) return;
      setStatus(st);
      setLivePendingApproval(st.pendingApproval);
      const items = st.historyGrant.active ? await listPeerHistory(20) : [];
      if (activeRequest) setPeerHistory(items);
    }).catch(() => { if (activeRequest) setStatus(null); });
    return () => {
      activeRequest = false;
    };
  }, [open]);

  // Live backend events while modal is open
  useEffect(() => {
    if (!open) return;
    let active = true;
    const unlisteners: Array<() => void> = [];
    void Promise.all([
      subscribeEvent("remote:status_changed", (next) => {
        if (!active) return;
        setStatus(next);
        setLivePendingApproval(next.pendingApproval);
        onStatusChange?.(next);
      }),
      subscribeEvent("remote:pair_approval_request", (req) => {
        if (!active || clientOnly) return;
        setLivePendingApproval(normalizeRemoteApprovalEvent(req));
        setRoleTab("host");
      }),
    ]).then((fns) => {
      if (!active) fns.forEach((fn) => fn());
      else unlisteners.push(...fns);
    });
    return () => {
      active = false;
      unlisteners.forEach((fn) => fn());
    };
  }, [open, onStatusChange, clientOnly]);

  // Live countdown ticker for 15-min read-only peer history & MCP session grants & host code
  useEffect(() => {
    if (!open) return;
    const timer = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [open]);

  const handleForget = async () => {
    try {
      const next = await forgetRemoteHost();
      setStatus(next);
      setPeerHistory([]);
      onStatusChange?.(next);
      onNotify("Forgot paired remote host");
    } catch (err) {
      onNotify(`Failed to forget host: ${String(err)}`);
    }
  };

  const handleToggleHostMode = async (enabled: boolean) => {
    try {
      const next = await setRemoteHostMode(enabled);
      setStatus(next);
      setLivePendingApproval(next.pendingApproval);
      onStatusChange?.(next);
      onNotify(
        enabled ? `Host Mode active on port ${next.hostBindPort}` : "Host Mode stopped"
      );
    } catch (err) {
      onNotify(`Failed to toggle Host Mode: ${String(err)}`);
    }
  };

  const handleGenerateHostCode = async () => {
    if (hostCodeBusy) return;
    setHostCodeBusy(true);
    try {
      const res = await generateRemotePairCode();
      const fresh = await getRemoteStatus();
      setStatus({
        ...fresh,
        activePairingCode: res.code,
        activePairingCodeExpiresAt: res.expiresAt,
      });
      onNotify(`Generated 6-digit pairing code: ${res.code}`);
    } catch (err) {
      onNotify(`Could not generate pairing code: ${String(err)}`);
    } finally {
      setHostCodeBusy(false);
    }
  };

  const handleRespondApproval = async (requestId: string, approve: boolean) => {
    try {
      const next = await respondRemotePairApproval(requestId, approve);
      setStatus(next);
      setLivePendingApproval(next.pendingApproval);
      onStatusChange?.(next);
      onNotify(approve ? "Approved incoming pairing request" : "Denied incoming pairing request");
    } catch (err) {
      onNotify(`Failed to respond to pairing request: ${String(err)}`);
    }
  };

  const handleRevokeClient = async (clientId: string, clientName: string) => {
    try {
      const next = await revokeRemoteClient(clientId);
      setStatus(next);
      onStatusChange?.(next);
      onNotify(`Revoked access for ${clientName}`);
    } catch (err) {
      onNotify(`Failed to revoke client: ${String(err)}`);
    }
  };

  const handleGrant = async (kind: "history" | "mcp") => {
    try {
      const next = await grantRemoteSession(kind, 15, status?.pairedHostName ?? undefined);
      setStatus(next);
      onStatusChange?.(next);
      if (kind === "history" && next.historyGrant.active) {
        setLoadingPeerHistory(true);
        try {
          setPeerHistory(await listPeerHistory(20));
        } finally {
          setLoadingPeerHistory(false);
        }
      }
      onNotify(
        kind === "history"
          ? "Granted 15-minute read-only peer history session"
          : "Granted 15-minute read-only peer MCP session"
      );
    } catch (err) {
      onNotify(`Failed to grant ${kind} session: ${String(err)}`);
    }
  };

  const handleRevoke = async (kind: "history" | "mcp") => {
    try {
      const next = await revokeRemoteSession(kind);
      setStatus(next);
      onStatusChange?.(next);
      if (kind === "history") setPeerHistory([]);
      onNotify(kind === "history" ? "Revoked peer history grant" : "Revoked peer MCP grant");
    } catch (err) {
      onNotify(`Failed to revoke ${kind} session: ${String(err)}`);
    }
  };

  const handleLoadPeerHistory = async () => {
    setLoadingPeerHistory(true);
    try {
      const items = await listPeerHistory(20);
      setPeerHistory(items);
    } catch (err) {
      onNotify(`Could not load peer history: ${String(err)}`);
    } finally {
      setLoadingPeerHistory(false);
    }
  };

  const copyText = async (value: string, label: string) => {
    try {
      await navigator.clipboard.writeText(value);
      onNotify(`Copied ${label}`);
    } catch {
      onNotify("Clipboard unavailable");
    }
  };

  const pendingApproval = livePendingApproval ?? status?.pendingApproval ?? null;

  return (
    <Modal
      open={open}
      title={clientOnly ? "Pair a remote computer" : "Remote Engine & Host Mode"}
      subtitle="Mutually authenticated TLS WebSocket (/openwhisper/v1/engine) on LAN or Tailscale"
      onClose={onClose}
      wide
      footer={
        <button type="button" className="ow-btn ow-btn--primary" onClick={onClose}>
          Done
        </button>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "1rem" }}>
        {!clientOnly && <SegmentedControl
          fullWidth
          value={roleTab}
          onChange={setRoleTab}
          options={[
            {
              value: "client",
              label: "Use a Remote Host",
              detail: status?.pairedHostName
                ? `Paired · ${status.pairedHostName}`
                : "Discover & pair via 6-digit SAS",
            },
            {
              value: "host",
              label: "Host Mode (Share This PC)",
              detail: status?.hostModeEnabled
                ? `Sharing on :${status.hostBindPort}`
                : "Share your GPU with another device",
            },
          ]}
        />}

        {roleTab === "client" && (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.9rem" }}>
            {/* Current paired host card */}
            {status?.pendingPairingSave && <PairingRecovery key={status.pendingPairingSave.id}
              pending={status.pendingPairingSave} currentHost={status.pairedHostName} disabled={pairing.busy}
              onResolved={(next, saved) => {
                setManualCode("");
                setStatus(next);
                onStatusChange?.(next);
                if (saved) onNotify(`Paired with ${next.pairedHostName}`);
              }} />}
            {status?.pairedHostName && (
              <div className="ow-remote-paired-card">
                <div className="ow-row ow-row--between ow-row--wrap">
                  <div>
                    <div className="ow-row" style={{ gap: "0.45rem" }}>
                      <Server
                        size={15}
                        style={{
                          color: status.connected ? "var(--ow-success)" : "var(--ow-warning)",
                        }}
                      />
                      <strong style={{ color: "var(--ow-text-heading)" }}>
                        {status.pairedHostName}
                      </strong>
                      <Badge size="sm" tone={status.connected ? "success" : "warning"} dot>
                        {status.connected ? "Connected" : "Paired (Offline)"}
                      </Badge>
                      {status.viaTailscale && (
                        <Badge size="sm" tone="accent">
                          Tailscale
                        </Badge>
                      )}
                    </div>
                    <p className="ow-muted ow-mono" style={{ fontSize: "0.78rem", marginTop: "0.2rem" }}>
                      wss://{status.pairedHostAddress}/openwhisper/v1/engine
                    </p>
                  </div>
                  <div className="ow-row ow-row--wrap" style={{ gap: "0.4rem" }}>
                    {onUseForDictation && (
                      <button
                        type="button"
                        className="ow-btn ow-btn--primary ow-btn--sm"
                        onClick={() => onUseForDictation(status.pairedHostName!)}
                      >
                        Use for Dictation
                      </button>
                    )}
                    {onUseForMeetings && (
                      <button
                        type="button"
                        className="ow-btn ow-btn--neutral ow-btn--sm"
                        title="Opens Settings → Meetings to configure and confirm remote meeting speech separately"
                        onClick={() => {
                          onClose();
                          onUseForMeetings();
                        }}
                      >
                        Use for Meetings…
                      </button>
                    )}
                    <button
                      type="button"
                      className="ow-btn ow-btn--danger-outline ow-btn--sm"
                      onClick={() => void handleForget()}
                    >
                      <Trash2 size={13} />
                      Forget Host
                    </button>
                  </div>
                </div>

                {/* 15-min read-only peer history & MCP session grant controls */}
                <div className="ow-remote-grants">
                  <div className="ow-remote-grant-row">
                    <div>
                      <div style={{ fontWeight: 600, fontSize: "0.84rem" }}>
                        Peer History Session (Read-Only · 15 min)
                      </div>
                      <div className="ow-muted" style={{ fontSize: "0.76rem" }}>
                        Temporarily browse up to 20 saved dictations from {status.pairedHostName}.
                        Record transfers remain manual.
                      </div>
                    </div>
                    <div className="ow-row">
                      <Badge
                        size="sm"
                        tone={status.historyGrant.active ? "success" : "neutral"}
                      >
                        <Clock size={11} />
                        {formatRemaining(status.historyGrant.expiresAt, nowMs)}
                      </Badge>
                      {status.historyGrant.active ? (
                        <button
                          type="button"
                          className="ow-btn ow-btn--neutral ow-btn--sm"
                          onClick={() => void handleRevoke("history")}
                        >
                          Revoke
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="ow-btn ow-btn--primary ow-btn--sm"
                          onClick={() => void handleGrant("history")}
                        >
                          Grant 15m
                        </button>
                      )}
                    </div>
                  </div>

                  {/* Live Peer History Viewer when 15-min grant is active */}
                  {status.historyGrant.active && (
                    <div
                      style={{
                        padding: "0.65rem 0.75rem",
                        borderRadius: "8px",
                        background: "var(--ow-surface-sunken)",
                        border: "1px solid var(--ow-border-subtle)",
                        display: "flex",
                        flexDirection: "column",
                        gap: "0.45rem",
                      }}
                    >
                      <div className="ow-row ow-row--between">
                        <span className="ow-row" style={{ gap: "0.35rem", fontSize: "0.8rem", fontWeight: 600 }}>
                          <History size={13} style={{ color: "var(--ow-accent)" }} />
                          Peer History ({peerHistory.length} items · read-only)
                        </span>
                        <button
                          type="button"
                          className="ow-btn ow-btn--ghost ow-btn--sm"
                          disabled={loadingPeerHistory}
                          onClick={() => void handleLoadPeerHistory()}
                        >
                          <RefreshCw size={12} />
                          {loadingPeerHistory ? "Loading…" : "Refresh"}
                        </button>
                      </div>
                      {peerHistory.length === 0 ? (
                        <span className="ow-muted" style={{ fontSize: "0.77rem" }}>
                          No peer dictations available in this 15-minute session.
                        </span>
                      ) : (
                        <div className="ow-list" style={{ maxHeight: "150px", overflowY: "auto" }}>
                          {peerHistory.map((item) => (
                            <div
                              key={item.id}
                              className="ow-row ow-row--between"
                              style={{ fontSize: "0.78rem", padding: "0.25rem 0" }}
                            >
                              <div style={{ minWidth: 0, flex: 1 }}>
                                <div style={{ fontWeight: 600 }}>{item.title}</div>
                                <div className="ow-muted" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                                  {item.text}
                                </div>
                              </div>
                              <button
                                type="button"
                                className="ow-btn ow-btn--ghost ow-btn--icon"
                                title="Copy transcript"
                                onClick={() => void copyText(item.text, "peer transcript")}
                              >
                                <Copy size={12} />
                              </button>
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  )}

                  <div className="ow-remote-grant-row">
                    <div>
                      <div style={{ fontWeight: 600, fontSize: "0.84rem" }}>
                        Peer MCP Session (Read-Only · 15 min · Port {status.mcpGrant.port})
                      </div>
                      <div className="ow-muted" style={{ fontSize: "0.76rem" }}>
                        Allows local assistants to query paired host records without write
                        permissions or live microphone access.
                      </div>
                      {status.mcpGrant.active && status.mcpGrant.hostToken && (
                        <div className="ow-row" style={{ gap: "0.4rem", marginTop: "0.25rem" }}>
                          <span className="ow-mono ow-muted" style={{ fontSize: "0.74rem" }}>
                            Token: {status.mcpGrant.hostToken}
                          </span>
                          <button
                            type="button"
                            className="ow-btn ow-btn--ghost ow-btn--sm"
                            onClick={() =>
                              void copyText(status.mcpGrant.hostToken!, "MCP host token")
                            }
                          >
                            <Copy size={11} />
                            Copy
                          </button>
                        </div>
                      )}
                    </div>
                    <div className="ow-row">
                      <Badge size="sm" tone={status.mcpGrant.active ? "success" : "neutral"}>
                        <Clock size={11} />
                        {formatRemaining(status.mcpGrant.expiresAt, nowMs)}
                      </Badge>
                      {status.mcpGrant.active ? (
                        <button
                          type="button"
                          className="ow-btn ow-btn--neutral ow-btn--sm"
                          onClick={() => void handleRevoke("mcp")}
                        >
                          Revoke
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="ow-btn ow-btn--primary ow-btn--sm"
                          onClick={() => void handleGrant("mcp")}
                        >
                          Grant 15m
                        </button>
                      )}
                    </div>
                  </div>
                </div>

                <div style={{ marginTop: 10, paddingTop: 10, borderTop: "1px solid var(--ow-border-subtle)" }}>
                  <RecordTransfer key={status.pairedScope} host={status.pairedHostName} scope={status.pairedScope} />
                </div>
              </div>
            )}

            {pairing.busy && <PairingProgress challenge={pairing.challenge} cancel={pairing.cancel} />}

            {/* Discovery list (LAN UDP OWHISPER?1 + Tailscale) */}
            <div style={{ display: "flex", flexDirection: "column", gap: "0.55rem" }}>
              <div className="ow-row ow-row--between ow-row--wrap">
                <span className="ow-field__label">Nearby computers</span>
                <div className="ow-row ow-row--wrap">
                  <button
                    type="button"
                    className="ow-btn ow-btn--ghost ow-btn--sm"
                    disabled={scanning}
                    onClick={() => void scan(true)}
                  >
                    Check Every Address
                  </button>
                  <button
                    type="button"
                    className="ow-btn ow-btn--neutral ow-btn--sm"
                    disabled={scanning}
                    onClick={() => void scan(false)}
                  >
                    <RefreshCw size={13} />
                    {scanning ? "Scanning…" : "Search Again"}
                  </button>
                </div>
              </div>

              {message && <div className="ow-muted" role="status">{message}</div>}
              <div className="ow-list">
                {hosts.map((host) => (
                  <div
                    key={host.id}
                    className="ow-row ow-row--between ow-row--wrap"
                    style={{
                      padding: "0.65rem 0.8rem",
                      borderRadius: "9px",
                      background: "var(--ow-field)",
                      border: "1px solid var(--ow-border-subtle)",
                    }}
                  >
                    <div style={{ minWidth: 0, flex: "1 1 230px", overflowWrap: "anywhere" }}>
                      <div className="ow-row ow-row--wrap" style={{ gap: "0.45rem" }}>
                        {host.viaTailscale ? (
                          <Globe size={14} style={{ color: "var(--ow-accent)" }} />
                        ) : (
                          <Wifi size={14} style={{ color: "var(--ow-success)" }} />
                        )}
                        <strong style={{ fontSize: "0.88rem", color: "var(--ow-text-heading)" }}>
                          {host.name}
                        </strong>
                        <Badge size="sm" tone={host.viaTailscale ? "accent" : "neutral"}>
                          {host.viaTailscale ? "Tailscale" : "LAN"} · {host.latencyMs}ms
                        </Badge>
                        {!host.compatible && (
                          <Badge size="sm" tone="danger">
                            Incompatible
                          </Badge>
                        )}
                      </div>
                      <div className="ow-muted" style={{ fontSize: "0.78rem", marginTop: "2px" }}>
                        <span className="ow-mono">{host.address}</span> &middot;{" "}
                        {host.engineLabel}
                      </div>
                    </div>

                    <button
                      type="button"
                      className="ow-btn ow-btn--primary ow-btn--sm"
                      disabled={!host.compatible || pairing.busy}
                      onClick={() => {
                        if (host.approval || host.canPairWithoutCode) void pairing.startPair(host.address, host.name, host.canPairWithoutCode);
                        else { setManualAddress(host.address); setManualCode(""); }
                      }}
                    >
                      {host.approval || host.canPairWithoutCode ? "Connect" : "Use a code"}
                    </button>
                  </div>
                ))}
              </div>
            </div>

            {/* Manual address + 6-digit code pairing */}
            {!pairing.busy && (
              <div className="ow-grid-2">
                <label className="ow-field">
                  <span className="ow-field__label">Enter an Address</span>
                  <input
                    className="ow-input ow-mono"
                    value={manualAddress}
                    onChange={(e) => setManualAddress(e.target.value)}
                    placeholder="192.168.1.42:47821"
                  />
                </label>
                <label className="ow-field">
                  <span className="ow-field__label">6-Digit Code (Optional)</span>
                  <div className="ow-row">
                    <input
                      className="ow-input ow-mono"
                      maxLength={12}
                      value={manualCode}
                      onChange={(e) => setManualCode(e.target.value)}
                      placeholder="123 456"
                    />
                    <button
                      type="button"
                      className="ow-btn ow-btn--primary"
                      disabled={!manualAddress.trim()}
                      onClick={() =>
                        void pairing.startPair(
                          manualAddress,
                          undefined,
                          manualAddress.startsWith("100.") || manualAddress.includes(".ts.net"),
                          manualCode
                        )
                      }
                    >
                      Pair
                    </button>
                  </div>
                </label>
              </div>
            )}
          </div>
        )}

        {roleTab === "host" && (
          <div style={{ display: "flex", flexDirection: "column", gap: "0.9rem" }}>
            <StatusBanner
              tone={status?.hostModeEnabled ? "success" : "info"}
              title={
                status?.hostModeEnabled
                  ? `Host Mode active on port ${status.hostBindPort}`
                  : "Share this computer's speech engine"
              }
              message={
                status?.hostFingerprint
                  ? `Other OpenWhisper devices on your LAN or Tailnet can stream 16 kHz PCM dictation audio over pinned TLS (${status.hostFingerprint}).`
                  : "Other OpenWhisper devices on your LAN or Tailnet can stream 16 kHz PCM dictation audio to this GPU over pinned TLS."
              }
            />

            <div
              className="ow-row ow-row--between"
              style={{
                padding: "0.85rem 1rem",
                borderRadius: "10px",
                background: "var(--ow-field)",
                border: "1px solid var(--ow-border)",
              }}
            >
              <div>
                <div className="ow-row" style={{ gap: "0.45rem" }}>
                  <Network size={15} style={{ color: "var(--ow-accent)" }} />
                  <strong style={{ color: "var(--ow-text-heading)" }}>
                    Enable Host Mode (Port {status?.hostBindPort ?? 47821})
                  </strong>
                </div>
                <p className="ow-muted" style={{ fontSize: "0.8rem", marginTop: "2px" }}>
                  Responds to UDP discovery (<span className="ow-mono">OWHISPER?1</span>) and
                  serves <span className="ow-mono">/openwhisper/v1/engine</span>.
                </p>
              </div>
              <Switch
                checked={Boolean(status?.hostModeEnabled)}
                onChange={(v) => void handleToggleHostMode(v)}
                label="Enable Remote Host Mode"
              />
            </div>

            {status?.hostModeEnabled && (
              <>
                {/* Host-side 6-digit single-use pairing code */}
                <div
                  className="ow-row ow-row--between ow-row--wrap"
                  style={{
                    padding: "0.75rem 0.95rem",
                    borderRadius: "10px",
                    background: "var(--ow-field)",
                    border: "1px solid var(--ow-border-subtle)",
                    gap: "0.6rem",
                  }}
                >
                  <div>
                    <div className="ow-row" style={{ gap: "0.4rem" }}>
                      <KeyRound size={14} style={{ color: "var(--ow-accent)" }} />
                      <strong style={{ fontSize: "0.86rem" }}>6-Digit Pairing Code</strong>
                      {status.activePairingCode && (
                        <Badge size="sm" tone="accent">
                          <Clock size={11} />
                          {formatRemaining(status.activePairingCodeExpiresAt, nowMs)}
                        </Badge>
                      )}
                    </div>
                    {status.activePairingCode ? (
                      <div className="ow-mono" style={{ fontSize: "1.15rem", fontWeight: 700, marginTop: "0.2rem" }}>
                        {status.activePairingCode}
                      </div>
                    ) : (
                      <p className="ow-muted" style={{ fontSize: "0.78rem", marginTop: "2px" }}>
                        Generate a single-use code for quick client pairing without SAS prompts.
                      </p>
                    )}
                  </div>
                  <div className="ow-row">
                    {status.activePairingCode && (
                      <button
                        type="button"
                        className="ow-btn ow-btn--neutral ow-btn--sm"
                        onClick={() =>
                          void copyText(status.activePairingCode!, "pairing code")
                        }
                      >
                        <Copy size={12} />
                        Copy Code
                      </button>
                    )}
                    <button
                      type="button"
                      className="ow-btn ow-btn--primary ow-btn--sm"
                      disabled={hostCodeBusy}
                      onClick={() => void handleGenerateHostCode()}
                    >
                      <KeyRound size={13} />
                      {hostCodeBusy ? "Generating…" : "Generate 6-Digit Code"}
                    </button>
                  </div>
                </div>

                {/* Incoming SAS pairing approval request */}
                {pendingApproval && (
                  <div className="ow-sas-box">
                    <div className="ow-row ow-row--between ow-row--wrap">
                      <div className="ow-row" style={{ gap: "0.45rem" }}>
                        <Shield size={16} style={{ color: "var(--ow-warning)" }} />
                        <strong style={{ color: "var(--ow-text-heading)" }}>
                          Incoming Pair Request from {pendingApproval.clientName}
                        </strong>
                      </div>
                      <Badge size="sm" tone="warning">
                        <Clock size={11} />
                        {formatRemaining(pendingApproval.expiresAt, nowMs)}
                      </Badge>
                    </div>
                    <div className="ow-sas-code ow-mono">{pendingApproval.sasCode}</div>
                    <p className="ow-muted" style={{ fontSize: "0.79rem", textAlign: "center" }}>
                      Address: <span className="ow-mono">{pendingApproval.clientAddress}</span>.
                      Approve only if this 6-digit SAS code matches the requesting computer.
                    </p>
                    <div className="ow-row" style={{ justifyContent: "center" }}>
                      <button
                        type="button"
                        className="ow-btn ow-btn--danger-outline"
                        onClick={() =>
                          void handleRespondApproval(pendingApproval.requestId, false)
                        }
                      >
                        <X size={14} />
                        Deny
                      </button>
                      <button
                        type="button"
                        className="ow-btn ow-btn--success"
                        onClick={() =>
                          void handleRespondApproval(pendingApproval.requestId, true)
                        }
                      >
                        <Check size={14} />
                        Approve Device
                      </button>
                    </div>
                  </div>
                )}

                {/* Paired Client Devices with Revoke */}
                <div style={{ display: "flex", flexDirection: "column", gap: "0.6rem" }}>
                  <span className="ow-field__label">
                    Paired Client Devices ({status.connectedClients.length})
                  </span>
                  {status.connectedClients.length === 0 ? (
                    <p className="ow-muted" style={{ fontSize: "0.82rem" }}>
                      No paired client devices yet.
                    </p>
                  ) : (
                    status.connectedClients.map((client) => (
                      <div
                        key={client.id}
                        className="ow-row ow-row--between ow-row--wrap"
                        style={{
                          padding: "0.65rem 0.85rem",
                          borderRadius: "9px",
                          background: "var(--ow-surface-sunken)",
                          border: "1px solid var(--ow-border)",
                        }}
                      >
                        <div className="ow-row" style={{ gap: "0.5rem" }}>
                          <Laptop size={15} style={{ color: "var(--ow-accent)" }} />
                          <div>
                            <div style={{ fontWeight: 600, fontSize: "0.88rem" }}>
                              {client.name}
                            </div>
                            <div className="ow-muted ow-mono" style={{ fontSize: "0.75rem" }}>
                              {client.address}
                            </div>
                          </div>
                        </div>
                        <div className="ow-row">
                          <Badge size="sm" tone={client.online ? "success" : "neutral"} dot={client.online}>
                            {client.online ? "Online" : "Offline"}
                          </Badge>
                          <button
                            type="button"
                            className="ow-btn ow-btn--danger-outline ow-btn--sm"
                            onClick={() => void handleRevokeClient(client.id, client.name)}
                          >
                            <Trash2 size={12} />
                            Revoke
                          </button>
                        </div>
                      </div>
                    ))
                  )}
                </div>
              </>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}
