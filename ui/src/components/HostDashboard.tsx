import { useCallback, useEffect, useState } from "react";
import {
  Check,
  Copy,
  KeyRound,
  Laptop,
  Power,
  Radio,
  Server,
  ShieldCheck,
  Trash2,
  X,
} from "lucide-react";
import {
  copyMcpSetup,
  generateRemotePairCode,
  getRemoteStatus,
  getServerStatuses,
  getHostStats,
  getHostStorage,
  listSpeechModels,
  respondRemotePairApproval,
  revokeRemoteClient,
  setRemoteHostMode,
  setServerEnabled,
  type AppSettings,
  type RemoteConnectedClient,
  type RemoteStatusInfo,
  type RuntimeStatus,
  type ServerStatuses,
  type SpeechModelInfo,
  type HostStats,
  type HostStorage,
} from "../lib/ipc";
import { LocalMcpConfirmation } from "./LocalMcpConfirmation";
import { formatBytes } from "../lib/format";
import { SegmentedControl } from "./SegmentedControl";
import { hoursText } from "./StatsCharts";
import { HOST_SERVICES } from "./StatsModal";

export type HostViewMode = "flow" | "deck" | "map";

export interface HostDashboardProps {
  settings: AppSettings;
  settingsOpen: boolean;
  runtimeStatus: RuntimeStatus | null;
  hostView: HostViewMode;
  onChangeHostView: (view: HostViewMode) => void;
  onUpdateSettings: (patch: Partial<AppSettings>) => Promise<void>;
  onOpenSettings: (destination?: string) => void;
  onOpenHostStats: () => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

interface HostActivityEvent {
  id: string;
  at: number;
  tone: "success" | "danger" | "accent" | "muted" | "purple" | "warning";
  text: string;
  fresh?: boolean;
}

function clock(at: number): string {
  return new Date(at).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

function HostBeacon({ active }: { active: boolean }) {
  return (
    <div className={`ow-host-beacon ${active ? "ow-host-beacon--active" : ""}`} aria-hidden="true">
      <svg width="56" height="56" viewBox="0 0 56 56">
        {active && (
          <>
            <circle cx="28" cy="28" r="24" className="ow-host-beacon__ring ow-host-beacon__ring--outer" />
            <circle cx="28" cy="28" r="18" className="ow-host-beacon__ring ow-host-beacon__ring--inner" />
          </>
        )}
        <rect
          x="13"
          y="16"
          width="30"
          height="10"
          rx="3"
          fill="var(--ow-surface-elevated)"
          stroke={active ? "var(--ow-success)" : "var(--ow-border-strong)"}
          strokeWidth="1.4"
        />
        <rect
          x="13"
          y="30"
          width="30"
          height="10"
          rx="3"
          fill="var(--ow-surface-elevated)"
          stroke={active ? "var(--ow-success)" : "var(--ow-border-strong)"}
          strokeWidth="1.4"
        />
        <circle cx="19" cy="21" r="2" fill={active ? "var(--ow-success)" : "var(--ow-text-muted)"} />
        <circle cx="19" cy="35" r="2" fill={active ? "var(--ow-accent)" : "var(--ow-text-muted)"} />
        <line x1="25" y1="21" x2="37" y2="21" stroke="var(--ow-text-secondary)" strokeWidth="1.4" strokeLinecap="round" />
        <line x1="25" y1="35" x2="37" y2="35" stroke="var(--ow-text-secondary)" strokeWidth="1.4" strokeLinecap="round" />
      </svg>
    </div>
  );
}

function MiniBars({ values }: { values: number[] }) {
  const max = Math.max(1, ...values);
  return (
    <div className="ow-host-minibars" aria-hidden="true">
      {values.map((v, idx) => (
        <span
          key={idx}
          className="ow-host-minibars__bar"
          style={{ height: `${Math.max(14, Math.round((v / max) * 100))}%` }}
        />
      ))}
    </div>
  );
}

export function HostDashboard({
  settings,
  settingsOpen,
  runtimeStatus,
  hostView,
  onChangeHostView,
  onUpdateSettings,
  onOpenSettings,
  onOpenHostStats,
  onNotify,
}: HostDashboardProps) {
  const [remote, setRemote] = useState<RemoteStatusInfo | null>(null);
  const [servers, setServers] = useState<ServerStatuses | null>(null);
  const [models, setModels] = useState<SpeechModelInfo[]>([]);
  const [hostStats, setHostStats] = useState<HostStats | null>(null);
  const [stored, setStored] = useState<HostStorage[] | null>(null);
  const [storageError, setStorageError] = useState(false);
  const [pairCode, setPairCode] = useState<string | null>(null);
  const [pairExpiresAt, setPairExpiresAt] = useState<number | null>(null);
  const [pairCountdownSec, setPairCountdownSec] = useState<number>(0);
  const [busyToggle, setBusyToggle] = useState(false);
  const [busyMcp, setBusyMcp] = useState(false);
  const [confirmMcp, setConfirmMcp] = useState(false);
  const [events, setEvents] = useState<HostActivityEvent[]>([]);

  const pushEvent = useCallback(
    (tone: HostActivityEvent["tone"], text: string) => {
      setEvents((prev) => [
        { id: `ev-${Date.now()}-${Math.random()}`, at: Date.now(), tone, text, fresh: true },
        ...prev.slice(0, 11).map((e) => ({ ...e, fresh: false })),
      ]);
    },
    []
  );

  const loadData = useCallback(async () => {
    try {
      const [rem, srv, mods, st] = await Promise.all([
        getRemoteStatus(),
        getServerStatuses().catch(() => null),
        listSpeechModels().catch(() => []),
        getHostStats().catch(() => null),
      ]);
      setRemote(rem);
      setServers(srv);
      setModels(mods);
      setHostStats(st);
      if (rem.activePairingCode) {
        setPairCode(rem.activePairingCode);
        if (rem.activePairingCodeExpiresAt) {
          const ts = new Date(rem.activePairingCodeExpiresAt).getTime();
          if (!Number.isNaN(ts)) setPairExpiresAt(ts);
        }
      }
    } catch (err) {
      onNotify("error", `Failed to load Host Mode status: ${String(err)}`);
    }
  }, [onNotify]);

  useEffect(() => {
    void loadData();
    const timer = window.setInterval(() => {
      void loadData();
    }, 5000);
    return () => window.clearInterval(timer);
  }, [loadData]);

  // Counting recordings can involve slow external drives. Keep it independent
  // of the five-second connection and pairing updates.
  const showStorage = !settingsOpen && hostView !== "map";
  useEffect(() => {
    if (!showStorage) return;
    let active = true;
    let running = false;
    const refresh = async () => {
      if (document.hidden || running) return;
      running = true;
      try {
        const entries = await getHostStorage();
        if (active) {
          setStored(entries);
          setStorageError(false);
        }
      } catch {
        if (active) setStorageError(true);
      } finally {
        running = false;
      }
    };
    void refresh();
    const timer = window.setInterval(refresh, 60_000);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      active = false;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [showStorage]);

  useEffect(() => {
    if (!pairExpiresAt) {
      setPairCountdownSec(0);
      return;
    }
    const tick = () => {
      const rem = Math.max(0, Math.round((pairExpiresAt - Date.now()) / 1000));
      setPairCountdownSec(rem);
      if (rem === 0) {
        setPairCode(null);
        setPairExpiresAt(null);
      }
    };
    tick();
    const id = window.setInterval(tick, 1000);
    return () => window.clearInterval(id);
  }, [pairExpiresAt]);

  const sharingOn = Boolean(remote?.hostModeEnabled);
  const clients: RemoteConnectedClient[] = remote?.connectedClients ?? [];
  const onlineClients = clients.filter((c) => c.online);
  const mapClients = hostView === "map"
    ? [...clients].sort((a, b) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id)).slice(0, 6)
    : [];
  // The host reports the pairing route in address for saved computers.
  const hasTailnet = mapClients.some((client) => client.address === "tailscale");
  const localRadius = hasTailnet ? 92 : 126;
  const mcpRunning = Boolean(servers?.mcpServer.running);
  const mcpUrl = servers?.mcpServer.running ? `${servers.mcpServer.url}/mcp` : "";
  const activeModel =
    models.find((m) => m.id === settings.selectedModelId) ?? models[0] ?? null;

  const handleToggleSharing = async () => {
    if (busyToggle) return;
    setBusyToggle(true);
    try {
      const next = await setRemoteHostMode(!sharingOn);
      setRemote(next);
      pushEvent(
        next.hostModeEnabled ? "success" : "muted",
        next.hostModeEnabled
          ? `Started sharing ${activeModel?.name ?? settings.selectedModelId} on port ${next.hostBindPort}`
          : "Stopped sharing speech engine"
      );
      onNotify(
        "success",
        next.hostModeEnabled ? "Remote Host Mode started" : "Remote Host Mode stopped"
      );
    } catch (err) {
      pushEvent("danger", `Could not change sharing state: ${String(err)}`);
      onNotify("error", `Could not toggle Host sharing: ${String(err)}`);
    } finally {
      setBusyToggle(false);
    }
  };

  const handleGeneratePairCode = async () => {
    try {
      const res = await generateRemotePairCode();
      setPairCode(res.code);
      const parsedExpiry = new Date(res.expiresAt).getTime();
      setPairExpiresAt(Number.isNaN(parsedExpiry) ? Date.now() + 180_000 : parsedExpiry);
      pushEvent("purple", "Generated 6-digit pairing code");
      onNotify("info", `Pairing code ${res.code} active`);
    } catch (err) {
      onNotify("error", `Could not generate pairing code: ${String(err)}`);
    }
  };

  const handleRevokeClient = async (client: RemoteConnectedClient) => {
    try {
      const next = await revokeRemoteClient(client.id);
      setRemote(next);
      pushEvent("muted", `Revoked ${client.name}`);
      onNotify("info", `Removed paired computer ${client.name}`);
    } catch (err) {
      onNotify("error", `Could not remove client: ${String(err)}`);
    }
  };

  const handlePendingApproval = async (approve: boolean) => {
    if (!remote?.pendingApproval) return;
    try {
      const next = await respondRemotePairApproval(remote.pendingApproval.requestId, approve);
      setRemote(next);
      pushEvent(
        approve ? "purple" : "muted",
        approve
          ? `Paired ${remote.pendingApproval.clientName}`
          : `Declined pairing from ${remote.pendingApproval.clientName}`
      );
    } catch (err) {
      onNotify("error", `Pairing decision failed: ${String(err)}`);
    }
  };

  const handleToggleMcp = async (enabled: boolean) => {
    if (busyMcp) return;
    setBusyMcp(true);
    try {
      const res = await setServerEnabled("mcp_server", enabled);
      await onUpdateSettings({ mcpSessionActive: res.running });
      const fresh = await getServerStatuses().catch(() => null);
      if (fresh) setServers(fresh);
      pushEvent(
        res.running ? "success" : "muted",
        res.running ? `MCP server listening on ${res.url ?? "127.0.0.1:8767"}` : "MCP server stopped"
      );
    } catch (err) {
      onNotify("error", `MCP toggle failed: ${String(err)}`);
    } finally {
      setBusyMcp(false);
    }
  };

  const copyAgentPrompt = async () => {
    if (busyMcp || !mcpUrl) return;
    setBusyMcp(true);
    try {
      await copyMcpSetup("prompt", mcpUrl);
      onNotify("success", "Copied the prompt and access token. Paste only into a trusted local assistant.");
    } catch (err) {
      onNotify("error", String(err));
    } finally {
      setBusyMcp(false);
    }
  };

  const handleServeModelChange = async (modelId: string) => {
    await onUpdateSettings({ selectedModelId: modelId });
    const picked = models.find((m) => m.id === modelId);
    pushEvent("warning", `Switched served engine to ${picked?.name ?? modelId}`);
  };

  const today = hostStats?.summary.periods.find((p) => p.key === "week");
  const speech = today?.services.find((s) => s.key === "transcribe");
  const speed =
    today && today.decode_host_seconds > 0
      ? today.decode_audio_seconds / today.decode_host_seconds
      : 0;
  const storedBytes = stored?.reduce((sum, s) => sum + s.bytes, 0) ?? 0;

  const heroCard = (
    <div id="hostHero" className={`ow-host-hero ${sharingOn ? "ow-host-hero--on" : ""}`}>
      <div className="ow-host-hero__left">
        <HostBeacon active={sharingOn} />
        <div className="ow-host-hero__copy">
          <h2 className="ow-host-hero__title">
            {sharingOn
              ? `Sharing ${activeModel?.name ?? settings.selectedModelId}`
              : "Not sharing this computer yet"}
          </h2>
          <p className="ow-host-hero__detail">
            {sharingOn
              ? `${onlineClients.length} of ${clients.length} paired computer${clients.length === 1 ? "" : "s"} connected · Port ${remote?.hostBindPort ?? 47821}`
              : "Turn on sharing so your other computers can send audio here to transcribe."}
          </p>
          <div className="ow-host-hero__chips">
            <span className="ow-host-chip">
              <Radio size={11} />
              {servers?.remoteHost.url.replace("tls://", "") ?? `Port ${remote?.hostBindPort ?? 47821}`}
            </span>
            {remote?.hostFingerprint && (
              <span className="ow-host-chip ow-mono">
                <ShieldCheck size={11} />
                {remote.hostFingerprint}
              </span>
            )}
          </div>
        </div>
      </div>

      <div className="ow-host-hero__actions">
        <button
          id={sharingOn ? undefined : "primaryButton"}
          type="button"
          className={`ow-btn ${sharingOn ? "ow-btn--neutral" : "ow-btn--primary"} ow-host-hero__cta`}
          disabled={busyToggle}
          onClick={() => void handleToggleSharing()}
        >
          <Power size={15} />
          {sharingOn ? "Stop sharing" : "Start sharing"}
        </button>
      </div>
    </div>
  );

  const statTiles = (
    <div className="ow-host-stats-grid">
      <div className="ow-host-tile">
        <span className="ow-host-tile__label">Connected</span>
        <strong className="ow-host-tile__value">{onlineClients.length}</strong>
        <span className="ow-host-tile__sub">of {clients.length} paired</span>
      </div>
      <div className="ow-host-tile">
        <span className="ow-host-tile__label">Transcriptions</span>
        <div className="ow-host-tile__row">
          <strong className="ow-host-tile__value">
            {(today?.transcriptions ?? 0).toLocaleString()}
          </strong>
          {speech && <MiniBars values={speech.trend} />}
        </div>
        <span className="ow-host-tile__sub">last 7 days</span>
      </div>
      <div className="ow-host-tile">
        <span className="ow-host-tile__label">Audio transcribed</span>
        <strong className="ow-host-tile__value">
          {hoursText(today?.decode_audio_seconds ?? 0)}
        </strong>
        <span className="ow-host-tile__sub">last 7 days</span>
      </div>
      <div className="ow-host-tile">
        <span className="ow-host-tile__label">Speed</span>
        <strong className="ow-host-tile__value">
          {speed ? `${speed.toFixed(speed < 10 ? 1 : 0)}×` : "–"}
        </strong>
        <span className="ow-host-tile__sub">
          {speed ? "faster than real time" : "known after the first audio"}
        </span>
      </div>
    </div>
  );

  const engineCard = (
    <div className="ow-host-card">
      <div className="ow-host-card__head">
        <span className="ow-host-card__title">Engine</span>
        <span className={`ow-host-dot-pill ${runtimeStatus?.ready ? "ow-host-dot-pill--ready" : ""}`}>
          <span className="ow-host-status-dot" />
          {runtimeStatus?.ready ? "Ready" : "Loading"}
        </span>
      </div>
      <div className="ow-host-engine__name">{activeModel?.name ?? settings.selectedModelId}</div>
      <p className="ow-host-card__sub">
        {(runtimeStatus?.deviceActive ?? settings.computeDevice).toUpperCase()} &middot;{" "}
        {runtimeStatus?.runtimeName ?? "NeMo-Speech.cpp"} &middot;{" "}
        {settings.streamingEnabled ? "Live preview" : "Batch only"}
      </p>

      <div className="ow-host-field">
        <label className="ow-host-field__label" htmlFor="hostServeModelSelect">
          Serve
        </label>
        <select
          id="hostServeModelSelect"
          className="ow-select"
          value={settings.selectedModelId}
          onChange={(e) => void handleServeModelChange(e.target.value)}
        >
          {models.length === 0 ? (
            <option value={settings.selectedModelId}>{settings.selectedModelId}</option>
          ) : (
            models.map((m) => (
              <option key={m.id} value={m.id}>
                {m.name} {m.installed ? "" : "(Not downloaded)"}
              </option>
            ))
          )}
        </select>
      </div>

      <button
        type="button"
        className="ow-link-btn"
        onClick={() => onOpenSettings("downloads")}
      >
        Download models in Settings &rarr;
      </button>
    </div>
  );

  const connectedCard = (
    <div className="ow-host-card">
      <div className="ow-host-card__head">
        <span className="ow-host-card__title">Connected now</span>
        <span className="ow-host-card__count">{onlineClients.length}</span>
      </div>
      {onlineClients.length === 0 ? (
        <p className="ow-host-empty">No paired computers are connected right now.</p>
      ) : (
        <div className="ow-host-list">
          {onlineClients.map((client) => (
            <div key={client.id} className="ow-host-client-row">
              <div className="ow-host-client-row__icon">
                <Laptop size={15} />
              </div>
              <div className="ow-host-client-row__main">
                <strong>{client.name}</strong>
                <span className="ow-mono">{client.address}</span>
              </div>
              <span className="ow-host-client-row__status">Connected</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );

  const pairedCard = (
    <div className="ow-host-card">
      <div className="ow-host-card__head">
        <span className="ow-host-card__title">Paired computers</span>
        <button
          type="button"
          className="ow-btn ow-btn--primary ow-btn--sm"
          onClick={() => void handleGeneratePairCode()}
        >
          <KeyRound size={13} />
          Pair a computer
        </button>
      </div>

      {remote?.pendingApproval && (
        <div className="ow-host-approval-box">
          <div className="ow-host-approval-box__copy">
            <strong>{remote.pendingApproval.clientName}</strong> wants to pair ({remote.pendingApproval.clientAddress})
            <div className="ow-mono">SAS: {remote.pendingApproval.sasCode}</div>
          </div>
          <div className="ow-row">
            <button type="button" className="ow-btn ow-btn--primary ow-btn--sm" onClick={() => void handlePendingApproval(true)}>
              <Check size={13} /> Approve
            </button>
            <button type="button" className="ow-btn ow-btn--neutral ow-btn--sm" onClick={() => void handlePendingApproval(false)}>
              <X size={13} /> Decline
            </button>
          </div>
        </div>
      )}

      {pairCode && (
        <div id="hostPairingBox" className="ow-host-pairing-box">
          <div className="ow-host-pairing-box__code ow-mono">{pairCode}</div>
          <div className="ow-host-pairing-box__meta">
            <span>Enter this code on the other computer &middot; expires in {pairCountdownSec}s</span>
            <button
              type="button"
              className="ow-btn ow-btn--ghost ow-btn--sm"
              onClick={() => {
                setPairCode(null);
                setPairExpiresAt(null);
              }}
            >
              Cancel
            </button>
          </div>
        </div>
      )}

      {clients.length === 0 ? (
        <p className="ow-host-empty">No computers paired yet. Click Pair a computer to generate a one-time code.</p>
      ) : (
        <div className="ow-host-list">
          {clients.map((c) => (
            <div key={c.id} className="ow-host-client-row">
              <span className={`ow-host-dot ${c.online ? "ow-host-dot--on" : ""}`} />
              <div className="ow-host-client-row__main">
                <strong>{c.name}</strong>
                <span>{c.address} &middot; {c.online ? "Connected" : "Offline"}</span>
              </div>
              <button
                type="button"
                className="ow-btn ow-btn--ghost ow-btn--icon"
                title={`Remove ${c.name}`}
                onClick={() => void handleRevokeClient(c)}
              >
                <Trash2 size={13} />
              </button>
            </div>
          ))}
        </div>
      )}

      <div className="ow-host-links">
        <button type="button" className="ow-link-btn" onClick={() => onOpenSettings("remote")}>
          Manage sharing and paired computers in Settings
        </button>
        <button type="button" className="ow-link-btn" onClick={() => onOpenSettings("host_mode")}>
          Host storage
        </button>
      </div>
    </div>
  );

  const mcpCard = (
    <div className="ow-host-card ow-host-card--compact">
      <div className="ow-host-card__head">
        <div className="ow-row" style={{ gap: "8px" }}>
          <span className={`ow-host-dot ${mcpRunning ? "ow-host-dot--on" : ""}`} />
          <span className="ow-host-card__title">MCP</span>
          <span className="ow-host-card__sub">{mcpRunning ? "Running" : "Off"}</span>
        </div>
        <button
          type="button"
          className="ow-btn ow-btn--neutral ow-btn--sm"
          disabled={busyMcp || !servers}
          onClick={() => mcpRunning ? void handleToggleMcp(false) : setConfirmMcp(true)}
        >
          {mcpRunning ? "Turn off" : "Turn on"}
        </button>
      </div>
      {mcpRunning && (
        <code className="ow-host-card__sub ow-mono" style={{ overflowWrap: "anywhere", userSelect: "text" }}>
          {mcpUrl}
        </code>
      )}
      <div className="ow-row ow-row--wrap" style={{ gap: "10px", marginTop: "6px" }}>
        <button type="button" className="ow-link-btn" onClick={() => onOpenSettings("mcp")}>
          Connect an agent in Settings
        </button>
        <button
          type="button"
          className="ow-link-btn"
          disabled={busyMcp || !mcpRunning}
          title={mcpRunning ? "Includes your local access token" : "Start local MCP first"}
          onClick={() => void copyAgentPrompt()}
        >
          <Copy size={12} /> Copy prompt with access token
        </button>
      </div>
    </div>
  );

  const storageCard = (
    <div className="ow-host-card ow-host-card--compact">
      <div className="ow-host-card__head">
        <span className="ow-host-card__title">Records kept here</span>
        <span className="ow-host-card__sub">
          {storageError ? "Unavailable" : !stored ? "Checking…" : stored.length === 0
            ? "None"
            : `${formatBytes(storedBytes)} from ${stored.length} computer${stored.length === 1 ? "" : "s"}`}
        </span>
      </div>
      <button type="button" className="ow-link-btn" onClick={() => onOpenSettings("host_mode")}>
        Host save folders in Settings &rarr;
      </button>
    </div>
  );

  const recent = [
    ...events,
    ...(hostStats?.recent ?? []).map((work) => ({
      id: `${work.at}-${work.kind}`,
      at: new Date(work.at).getTime(),
      tone: work.success ? ("accent" as const) : ("danger" as const),
      text: `${HOST_SERVICES[work.kind] ?? work.kind} for ${work.client}${
        work.success
          ? work.audio_seconds > 0
            ? `, ${Math.round(work.audio_seconds)} s of audio in ${work.host_seconds.toFixed(1)} s`
            : ""
          : " failed"
      }`,
      fresh: false,
    })),
  ].sort((a, b) => b.at - a.at);

  const activityCard = (
    <div className="ow-host-card">
      <div className="ow-host-card__head">
        <span className="ow-host-card__title">Recent activity</span>
      </div>
      {recent.length === 0 ? (
        <p className="ow-host-empty">Nothing yet.</p>
      ) : (
        <div className="ow-host-activity-list">
          {recent.slice(0, 6).map((ev) => (
            <div
              key={ev.id}
              className={`ow-host-activity-row ${ev.fresh ? "ow-host-activity-row--fresh" : ""}`}
            >
              <span className="ow-host-activity-row__time">{clock(ev.at)}</span>
              <span className={`ow-host-activity-row__dot ow-host-activity-row__dot--${ev.tone}`} />
              <span className="ow-host-activity-row__text">{ev.text}</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );

  const historyStrip = (
    <div id="hostHistoryStrip" className="ow-host-history-strip">
      <span>Host totals stay saved across restarts.</span>
      <button type="button" className="ow-link-btn" onClick={onOpenHostStats}>
        View full host stats &rarr;
      </button>
    </div>
  );

  return (
    <section className="ow-host-dashboard" aria-label="OpenWhisper Host Dashboard">
      <LocalMcpConfirmation
        open={confirmMcp}
        port={settings.mcpPort}
        onClose={() => setConfirmMcp(false)}
        onStart={() => void handleToggleMcp(true)}
      />
      {/* Top view selector bar */}
      <div className="ow-host-topbar">
        <span className="ow-host-topbar__caption">
          Serving this computer&apos;s speech engine to paired devices
        </span>
        <SegmentedControl<HostViewMode>
          compact
          value={hostView}
          onChange={onChangeHostView}
          options={[
            { value: "flow", label: "Signal flow" },
            { value: "deck", label: "Bento deck" },
            { value: "map", label: "Constellation" },
          ]}
        />
      </div>

      {heroCard}

      {/* Signal flow view */}
      {hostView === "flow" && (
        <div className="ow-host-flow-stage">
          <div className="ow-host-flow-col">
            <div className="ow-host-col-kicker">PAIRED COMPUTERS</div>
            {pairedCard}
            {activityCard}
          </div>

          <div className="ow-host-flow-wire" aria-hidden="true">
            <div className={`ow-host-flow-wire__line ${sharingOn ? "ow-host-flow-wire__line--active" : ""}`} />
          </div>

          <div className="ow-host-flow-col">
            <div className="ow-host-col-kicker">THIS COMPUTER</div>
            {engineCard}
            {connectedCard}
          </div>

          <div className="ow-host-flow-wire" aria-hidden="true">
            <div className={`ow-host-flow-wire__line ${sharingOn ? "ow-host-flow-wire__line--active" : ""}`} />
          </div>

          <div className="ow-host-flow-col">
            <div className="ow-host-col-kicker">SENT BACK</div>
            {statTiles}
            {mcpCard}
            {storageCard}
            {historyStrip}
          </div>
        </div>
      )}

      {/* Bento deck view */}
      {hostView === "deck" && (
        <div className="ow-host-deck">
          {statTiles}
          <div className="ow-host-deck__grid">
            <div className="ow-host-deck__col">
              {connectedCard}
              {activityCard}
            </div>
            <div className="ow-host-deck__col">
              {engineCard}
              {pairedCard}
              {mcpCard}
              {storageCard}
            </div>
          </div>
          {historyStrip}
        </div>
      )}

      {/* Constellation radial map view */}
      {hostView === "map" && (
        <div className="ow-host-constellation-layout">
          <div className="ow-host-constellation-stage">
            <svg className="ow-host-constellation-svg" viewBox="0 0 460 360" aria-label="Host network constellation">
              {hasTailnet && (
                <>
                  <circle cx="230" cy="180" r="150" fill="none" stroke="var(--ow-border)" strokeDasharray="3 5" />
                  <text x="230" y="23" textAnchor="middle" fill="var(--ow-text-secondary)" fontSize="11" fontWeight="600">
                    TAILSCALE
                  </text>
                </>
              )}
              <circle cx="230" cy="180" r={localRadius} fill="none" stroke="var(--ow-border)" />
              <text x="230" y={172 - localRadius} textAnchor="middle" fill="var(--ow-text-secondary)" fontSize="11" fontWeight="600">
                YOUR NETWORK
              </text>

              {mapClients.map((client, idx, arr) => {
                // Leave the top of each ring clear for its label.
                const angle = (idx / arr.length) * Math.PI * 2 + (arr.length === 4 ? Math.PI / 4 : 0);
                const radius = client.address === "tailscale" ? 150 : localRadius;
                const nx = 230 + Math.cos(angle) * radius;
                const ny = 180 + Math.sin(angle) * radius;
                return (
                  <g key={client.id}>
                    <line
                      x1="230"
                      y1="180"
                      x2={nx}
                      y2={ny}
                      stroke={client.online && sharingOn ? "var(--ow-success)" : "var(--ow-border-strong)"}
                      strokeWidth={client.online ? 1.8 : 1}
                      strokeDasharray={client.online ? undefined : "4 4"}
                    />
                    <circle
                      cx={nx}
                      cy={ny}
                      r="14"
                      fill="var(--ow-surface)"
                      stroke={client.online ? "var(--ow-success)" : "var(--ow-border-strong)"}
                      strokeWidth="1.5"
                    />
                    <title>{client.name} · {client.address} · {client.online ? "Connected" : "Offline"}</title>
                    <Laptop x={nx - 8} y={ny - 8} width="16" height="16"
                      color={client.online ? "var(--ow-success)" : "var(--ow-text-secondary)"} />
                    <foreignObject x={nx - 53} y={ny - 180 > 120 ? ny - 37 : ny + 16} width="106" height="20">
                      <div className="ow-host-node-name" title={client.name}>{client.name}</div>
                    </foreignObject>
                  </g>
                );
              })}

              {/* Center host hub */}
              <circle
                cx="230"
                cy="180"
                r="28"
                fill="var(--ow-surface-elevated)"
                stroke={sharingOn ? "var(--ow-success)" : "var(--ow-border-strong)"}
                strokeWidth="2"
              />
              <Server x="220" y="170" width="20" height="20" color={sharingOn ? "#30d158" : "#8e8e93"} />
              <text x="230" y="224" textAnchor="middle" fill="var(--ow-text-heading)" fontSize="11" fontWeight="700">
                This computer
              </text>
            </svg>
            {clients.length > mapClients.length && (
              <div className="ow-host-card__sub">And {clients.length - mapClients.length} more in Paired computers</div>
            )}
            {pairedCard}
            {historyStrip}
          </div>

          <div className="ow-host-constellation-rail">
            {engineCard}
            {statTiles}
            {activityCard}
            {mcpCard}
          </div>
        </div>
      )}
    </section>
  );
}
