import { useEffect, useState } from "react";
import { formatAudioDuration, formatBytes, formatShortDuration } from "../lib/format";
import { getHostTelemetry, type HostClientUsage, type HostTelemetry } from "../lib/ipc";
import { Badge } from "./Badge";

/** Refresh the live session frequently. Walking client record folders is much more expensive. */
export function useHostTelemetry(enabled: boolean) {
  const [snapshot, setSnapshot] = useState<HostTelemetry>();
  useEffect(() => {
    setSnapshot(undefined);
    if (!enabled) return;
    let closed = false;
    let timer: number;
    let storageDue = 0;
    let storage: HostTelemetry["storage"];
    async function refresh() {
      try {
        const next = await getHostTelemetry(Date.now() >= storageDue);
        if (closed) return;
        if (next.storage) {
          storage = next.storage;
          storageDue = Date.now() + 30_000;
        }
        setSnapshot({ ...next, storage });
      } catch {
        // Historical totals are still available even if the host is restarting.
        if (!closed) setSnapshot(undefined);
      } finally {
        if (!closed) timer = window.setTimeout(refresh, 3000);
      }
    }
    void refresh();
    return () => { closed = true; window.clearTimeout(timer); };
  }, [enabled]);
  return enabled ? snapshot : undefined;
}

function count(n: number, unit: string) {
  return n.toLocaleString() + " " + unit + (n === 1 ? "" : "s");
}

function activityLabel(iso?: string | null) {
  if (!iso) return "";
  const at = new Date(iso);
  if (!Number.isFinite(at.getTime())) return "";
  const seconds = (Date.now() - at.getTime()) / 1000;
  if (seconds < 90) return "Just now";
  if (seconds < 3600) return Math.round(seconds / 60) + " min ago";
  const clock = at.toLocaleTimeString([], {hour:"numeric", minute:"2-digit"});
  const today = new Date();
  if (at.toDateString() === today.toDateString()) return "Today · " + clock;
  const yesterday = new Date(today);
  yesterday.setDate(yesterday.getDate() - 1);
  if (at.toDateString() === yesterday.toDateString()) return "Yesterday";
  return at.toLocaleDateString([], {month:"short", day:"numeric"});
}

export function HostLiveStats({telemetry: t}: {telemetry: HostTelemetry}) {
  const running = t.sharingRunning && !t.sharingError;
  const records = t.storage?.reduce((total, item) => total + item.records, 0) ?? 0;
  const bytes = t.storage?.reduce((total, item) => total + item.bytes, 0) ?? 0;
  const ratio = t.hostQuotaBytes ? bytes / t.hostQuotaBytes : null;
  const limited = ratio !== null && t.storage;
  const low = t.usableFreeBytes !== null && t.usableFreeBytes < 5 * 1024 ** 3;
  const status = !running ? t.sharingError ? "Needs attention" : "Offline" :
    [t.uptimeSeconds > 0 && "Up " + formatAudioDuration(t.uptimeSeconds),
      t.busyCount ? "Transcribing…" : t.connected.length ? t.connected.length + " connected" : "Online",
    ].filter(Boolean).join(" · ");
  const devices = t.connected.map(([, name]) => name).join(", ");
  const session = !running ? "Sharing is off" : devices ||
    (t.pairedCount ? t.pairedCount + " paired · none connected" : "Waiting for clients");
  return <section className="ow-stats-section-card" aria-label="Live host status" style={{overflowWrap:"anywhere"}}>
    <div className="ow-row ow-row--between ow-row--wrap">
      <h3 className="ow-stats-section-card__title">
        {t.sharingError ? "Host sharing error" : running ?
          ["Sharing " + (t.engineLabel || "speech engine"), t.engineDevice?.toUpperCase()].filter(Boolean).join(" · ")
          : "Host sharing is off"}
      </h3>
      <Badge size="sm" dot tone={t.sharingError ? "danger" : running ? "success" : "neutral"}>{status}</Badge>
    </div>
    <div className="ow-stats-kpi-grid" style={{gridTemplateColumns:"repeat(auto-fit, minmax(min(100%, 9rem), 1fr))"}}>
      <div className="ow-stats-kpi" title="Transcriptions served since sharing started">
        <span className="ow-stats-kpi__label">Live session</span>
        <strong className="ow-stats-kpi__val">
          {t.sessionTranscriptions ? count(t.sessionTranscriptions, "transcription") : running ? "Online" : "Offline"}
        </strong>
        <span className="ow-stats-kpi__sub">{session}{t.sessionErrors ? " · " + t.sessionErrors + " failed" : ""}</span>
      </div>
      <div className="ow-stats-kpi">
        <span className="ow-stats-kpi__label">Client storage</span>
        <strong className="ow-stats-kpi__val">{t.storage ? formatBytes(bytes) : "—"}</strong>
        <span className="ow-stats-kpi__sub">
          {!t.storage ? "Storage unavailable" : records ? count(records, "record") : "No records stored"}
          {limited && " · " + Math.round(ratio * 100) + "% of " + formatBytes(t.hostQuotaBytes)}
        </span>
        {limited && <progress aria-label="Host storage limit used" max={1} value={Math.min(1, ratio)}
          title={formatBytes(bytes) + " of " + formatBytes(t.hostQuotaBytes)}
          style={{width:"100%", accentColor:ratio >= 0.85 ? "var(--ow-warning, #bc7600)" : "var(--ow-accent)"}} />}
      </div>
      <div className="ow-stats-kpi" title="Disk space available for paired records after the safety reserve">
        <span className="ow-stats-kpi__label">Free disk</span>
        <strong className="ow-stats-kpi__val">{t.usableFreeBytes === null ? "—" : formatBytes(t.usableFreeBytes)}</strong>
        <span className="ow-stats-kpi__sub" style={{color:low ? "var(--ow-warning, #bc7600)" : undefined}}>
          {low ? "Low disk space" : t.usableFreeBytes === null ? "Host drive capacity" : "Usable on host drive"}
        </span>
      </div>
    </div>
  </section>;
}

function clientPerformance(client: HostClientUsage) {
  const decode = client.decode_host_seconds ?? 0;
  const audio = client.decode_audio_seconds ?? 0;
  if (decode && audio && client.decode_count) {
    const speed = audio / decode;
    return speed.toFixed(speed >= 10 ? 0 : 1) + "× decode (" +
      formatShortDuration(1000 * decode / client.decode_count) + " avg)";
  }
  return client.host_seconds && client.requests
    ? "avg " + formatShortDuration(1000 * client.host_seconds / client.requests) : "";
}

export function HostClientStats({ clients, telemetry, onOpen }: {
  clients: HostClientUsage[];
  telemetry?: HostTelemetry;
  onOpen?: (destination: "host_mode") => void;
}) {
  if (!clients.length) return null;
  return <section className="ow-stats-section-card">
    <h3 className="ow-stats-section-card__title">Client performance{telemetry?.storage ? " & storage" : ""}</h3>
    {clients.map(client => {
      const matches = (id: string, name: string) => client.device_id ? client.device_id === id :
        name.toLowerCase() === client.name.toLowerCase();
      const stored = telemetry?.storage?.find(item => matches(item.deviceId, item.name));
      const connected = telemetry?.connected.some(([id, name]) => matches(id, name));
      const detail = [
        count(client.requests, "request"), clientPerformance(client),
        client.audio_seconds >= 0.5 && formatAudioDuration(client.audio_seconds) + " audio",
        stored && (stored.records > 0 || stored.bytes > 0) &&
          formatBytes(stored.bytes) + " stored (" + count(stored.records, "record") + ")",
        client.failed_requests > 0 && client.failed_requests.toLocaleString() + " failed",
      ].filter(Boolean).join(" · ");
      const content = <>
        <span>
          <span className="ow-stats-feature-row__name">{client.name}</span>
          <span className="ow-stats-feature-row__sub">{detail}</span>
        </span>
        {connected ? <Badge tone="success" size="sm" dot>Connected</Badge> :
          client.last_active && <span className="ow-stats-kpi__sub">{activityLabel(client.last_active)}</span>}
      </>;
      const key = client.device_id || client.name;
      return onOpen && telemetry ?
        <button key={key} type="button" className="ow-stats-feature-row ow-row--wrap"
          onClick={() => onOpen("host_mode")} title="Open host storage and folders in Settings">{content}</button> :
        <div className="ow-stats-feature-row ow-row--wrap" key={key}>{content}</div>;
    })}
  </section>;
}
