import { useEffect, useRef, useState } from "react";
import { ChevronRight, X } from "lucide-react";
import { formatLanguageLabel } from "../lib/dictationLanguages";
import {
  getHostStats,
  getPairedHostStats,
  getRemoteStatus,
  getUsage,
  resetHostStats,
  resetUsage,
  subscribeEvent,
  type HostPeriod,
  type HostTelemetry,
  type HostStatsSummary,
  type PeriodKey,
  type StatsDestination,
  type UsageFeature,
  type UsagePeriod,
  type UsageSummary,
} from "../lib/ipc";
import { SegmentedControl } from "./SegmentedControl";
import { SettingTile } from "./SettingTile";
import { HostClientStats, HostLiveStats, useHostTelemetry } from "./HostTelemetry";
import { BarChart, ShareRows, Trend, WeekGrid, YearMap, changeText, hoursText } from "./StatsCharts";

/** What was done here, what this computer did for others, or what the paired host did. */
export type StatsScope = "local" | "host" | "paired";
export type { StatsDestination } from "../lib/ipc";
type OpenFeature = (destination: StatsDestination) => void;

export interface StatsModalProps {
  open: boolean;
  standalone?: boolean;
  clientOnly?: boolean;
  hostMode?: boolean;
  onToggleHostMode?: () => void;
  onOpenFeature?: OpenFeature;
  initialScope?: StatsScope;
  onClose: () => void;
  onNotify?: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

const SPANS: Record<PeriodKey, string> = {
  week: "last 7 days",
  month: "last 30 days",
  all: "all time",
};

const FEATURES: Record<UsageFeature["key"], [one: string, many: string, destination: StatsDestination]> = {
  meetings: ["meeting", "meetings", "meeting"],
  files: ["audio file", "audio files", "quick_record"],
  walkthroughs: ["walkthrough", "walkthroughs", "walkthrough"],
  actions: ["action", "actions", "actions"],
  commands: ["voice command", "voice commands", "commands"],
  snippets: ["snippet", "snippets", "snippets"],
  dictionary: ["dictionary correction", "dictionary corrections", "dictionary"],
};

const DESTINATION_LABELS: Record<StatsDestination, string> = {
  meeting: "Open Past Meetings",
  quick_record: "Open History for uploaded files",
  walkthrough: "Open your walkthroughs",
  actions: "Open Actions in Settings",
  commands: "Open Commands in Settings",
  snippets: "Open Snippets in Settings",
  dictionary: "Open Dictionary in Settings",
  host_dashboard: "Open Host Mode dashboard",
  host_mode: "Open host storage and folders in Settings",
  remote_engine: "Open Remote engine in Settings",
};

export const HOST_SERVICES: Record<string, string> = {
  transcribe: "Transcription",
  text_cleanup: "Text cleanup",
  fast_judge: "Fast judgments",
  file_decode: "Audio files",
  meeting_ai: "Meeting notes",
  meeting: "Meetings",
  walkthrough: "Walkthrough write-ups",
  agent_ask: "Coding-agent answers",
  record_stored: "Records stored",
};

function count(value: number, one: string, many = `${one}s`): string {
  return `${value.toLocaleString()} ${value === 1 ? one : many}`;
}

export function StatsModal({
  open, standalone, clientOnly, hostMode, onToggleHostMode, onOpenFeature, initialScope = "local", onClose, onNotify,
}: StatsModalProps) {
  const start = clientOnly && initialScope === "host" ? "local" : initialScope;
  const [scope, setScope] = useState<StatsScope>(start);
  const [span, setSpan] = useState<PeriodKey>("week");
  const [usage, setUsage] = useState<UsageSummary | null>(null);
  const [host, setHost] = useState<HostStatsSummary | null>(null);
  const [paired, setPaired] = useState<HostStatsSummary | null>(null);
  const [pairedName, setPairedName] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);
  const [revision, setRevision] = useState(0);
  const [busy, setBusy] = useState(false);
  const picked = useRef(false);
  const body = useRef<HTMLDivElement>(null);
  const [sections, setSections] = useState<string[]>([]);
  const telemetry = useHostTelemetry(open && !clientOnly && scope === "host");

  useEffect(() => {
    if (!open) return;
    picked.current = false;
    setScope(start);
    setConfirmReset(false);
  }, [open, start]);

  useEffect(() => {
    if (!open || !standalone) return;
    let active = true;
    const listener = subscribeEvent("stats:reopen", host => {
      if (!active) return;
      if (host && !clientOnly) setScope("host");
      setRevision(value => value + 1);
    });
    return () => {
      active = false;
      void listener.then(stop => stop());
    };
  }, [open, standalone, clientOnly]);

  useEffect(() => {
    if (!open || scope !== "paired") return;
    let active = true;
    const listener = subscribeEvent("remote:status_changed", () => {
      if (active) setRevision(value => value + 1);
    });
    return () => {
      active = false;
      void listener.then(stop => stop());
    };
  }, [open, scope]);

  useEffect(() => {
    if (!open) return;
    let current = true;
    const show = <T,>(set: (value: T) => void) => (value: T) => {
      if (current) set(value);
    };
    setProblem(null);
    setConfirmReset(false);
    setBusy(true);
    setPaired(null);
    setPairedName(null);
    const loading =
      scope === "local"
        ? getUsage().then(async summary => {
            if (!current) return;
            setUsage(summary);
            if (!summary.entries && !clientOnly && !picked.current) {
              const hosting = await getHostStats().catch(() => null);
              if (current && !picked.current && hosting?.summary.entries) setScope("host");
            }
          })
        : scope === "host"
          ? getHostStats().then((stats) => show(setHost)(stats.summary))
          : getRemoteStatus().then(async status => {
              if (!current) return;
              if (!status.pairedHostName) {
                setProblem("Pair with a host in Settings → Remote engine to see its stats.");
                return;
              }
              setPairedName(status.pairedHostName);
              const summary = await getPairedHostStats();
              if (current) setPaired(summary);
            });
    loading.catch((err) => show(setProblem)(String(err))).finally(() => show(setBusy)(false));
    return () => {
      current = false;
    };
  }, [open, scope, revision, clientOnly]);

  useEffect(() => {
    if (!open || scope !== "host" || busy || confirmReset) return;
    let closed = false;
    let loading = false;
    const timer = window.setInterval(() => {
      if (loading || document.hidden) return;
      loading = true;
      void getHostStats().then(stats => {
        if (!closed) setHost(stats.summary);
      }).catch(() => undefined).finally(() => { loading = false; });
    }, 5000);
    return () => { closed = true; window.clearInterval(timer); };
  }, [open, scope, busy, confirmReset]);

  useEffect(() => {
    if (!open || !body.current) return;
    const next = Array.from(body.current.querySelectorAll("h3"), node => node.textContent ?? "");
    setSections(prev => next.length === prev.length && next.every((s, i) => s === prev[i]) ? prev : next);
  }, [open, scope, span, usage, host, paired, problem, telemetry]);

  useEffect(() => {
    if (!open || scope !== "local" || confirmReset) return;
    let closed = false;
    let timer = 0;
    const refresh = () => {
      if (closed) return;
      window.clearTimeout(timer);
      timer = window.setTimeout(() => setRevision(value => value + 1), 400);
    };
    const listeners = Promise.all([
      subscribeEvent("history:changed", refresh),
      subscribeEvent("meeting:updated", event => { if (event.status === "completed") refresh(); }),
      subscribeEvent("walkthrough:updated", event => { if (event.status === "ready") refresh(); }),
    ]);
    return () => {
      closed = true;
      window.clearTimeout(timer);
      void listeners.then(stops => stops.forEach(stop => stop()));
    };
  }, [open, scope, confirmReset]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      if (confirmReset) setConfirmReset(false);
      else onClose();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [open, onClose, confirmReset]);

  if (!open) return null;

  const reset = async () => {
    setConfirmReset(false);
    try {
      if (scope === "local") setUsage(await resetUsage());
      else setHost((await resetHostStats()).summary);
      onNotify?.("info", "Stats reset. History and recordings were kept.");
    } catch (err) {
      onNotify?.("error", `Could not reset stats: ${String(err)}`);
    }
  };

  const shown = scope === "host" ? host : paired;
  const hasEntries = scope === "local" ? !!usage?.entries : !!(shown?.entries ?? shown?.requests_all_time);
  const usagePeriod = usage?.periods.find((p) => p.key === span);
  const hostPeriod = shown?.periods.find((p) => p.key === span);
  const subtitle = {
    local: "What you do with OpenWhisper, counted and kept on this computer.",
    host: "What this computer did for the computers paired with it.",
    paired: `What ${pairedName ?? "the paired host"} did for the computers paired with it.`,
  }[scope];

  return (
    <div
      className={standalone ? "ow-stats-window" : "ow-modal-backdrop"}
      role="dialog"
      aria-modal={!standalone}
      aria-label="Stats"
      onClick={standalone ? undefined : onClose}
    >
      <div className="ow-stats-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="ow-stats-dialog__head">
          <div>
            <h2 className="ow-stats-dialog__title">Stats</h2>
            <p className="ow-stats-dialog__subtitle">{subtitle}</p>
          </div>
          {!standalone && <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--icon"
            onClick={onClose}
            aria-label="Close Stats"
          >
            <X size={16} />
          </button>}
        </div>

        <div className="ow-stats-dialog__controls">
          <SegmentedControl<StatsScope>
            compact
            ariaLabel="Stats source"
            value={scope}
            onChange={next => { picked.current = true; setScope(next); }}
            options={[
              { value: "local", label: "This computer" },
              { value: "paired", label: "Connected host" },
              ...(!clientOnly ? [{ value: "host" as const, label: "Hosting" }] : []),
            ]}
          />
          {hasEntries && <SegmentedControl<PeriodKey>
            compact
            ariaLabel="Stats period"
            value={span}
            onChange={setSpan}
            options={[
              { value: "week", label: "Week" },
              { value: "month", label: "Month" },
              { value: "all", label: "All time" },
            ]}
          />}
        </div>

        <div ref={body} className="ow-stats-dialog__body">
          {!clientOnly && scope === "host" && onToggleHostMode && (
            <SettingTile title="Primarily use this computer as a host"
              description="Open the Host Mode dashboard by default. Sharing is controlled separately in Remote engine."
              checked={!!hostMode} onCheckedChange={onToggleHostMode} />
          )}
          {telemetry && scope === "host" && <HostLiveStats telemetry={telemetry} />}
          {busy && <p role="status" className="ow-muted">Loading stats…</p>}
          {problem && <p className="ow-muted">{problem}</p>}
          {!problem && scope === "local" && usage && usagePeriod && (
            <LocalStats usage={usage} period={usagePeriod} onOpen={onOpenFeature} />
          )}
          {!problem && scope !== "local" && shown && hostPeriod && (
            <HostStatsView summary={shown} period={hostPeriod}
              telemetry={scope === "host" ? telemetry ?? undefined : undefined}
              onOpen={!clientOnly && scope === "host" ? onOpenFeature : undefined} />
          )}
        </div>

        <div className="ow-stats-dialog__foot">
          {scope !== "paired" && (confirmReset ? (
            <div className="ow-row" style={{ gap: "8px" }}>
              <span className="ow-muted" style={{ fontSize: "12px" }}>
                Set these counts back to zero? This cannot be undone.
              </span>
              <button
                type="button"
                className="ow-btn ow-btn--danger ow-btn--sm"
                onClick={() => void reset()}
              >
                Reset
              </button>
              <button
                type="button"
                autoFocus
                className="ow-btn ow-btn--neutral ow-btn--sm"
                onClick={() => setConfirmReset(false)}
              >
                Cancel
              </button>
            </div>
          ) : (
            <button
              type="button"
              className="ow-btn ow-btn--neutral"
              disabled={busy || !!problem || !hasEntries}
              onClick={() => setConfirmReset(true)}
            >
              {scope === "host" ? "Reset host stats…" : "Reset stats…"}
            </button>
          ))}
          <div className="ow-row" style={{ gap: "8px", marginLeft: "auto" }}>
            {!confirmReset && hasEntries && sections.length > 1 && (
              <select aria-label="Go to Stats section" className="ow-btn ow-btn--neutral" value=""
                style={{ maxWidth: "min(155px, 30vw)" }} onChange={event => {
                  const area = body.current;
                  if (!area) return;
                  if (event.target.value === "top") area.scrollTop = 0;
                  else area.querySelectorAll("h3")[Number(event.target.value)]?.scrollIntoView({ block: "start" });
                }}>
                <option disabled value="">Jump to…</option>
                <option value="top">Overview</option>
                {sections.map((title, i) => <option key={i} value={i}>{title}</option>)}
              </select>
            )}
            {scope === "paired" && <button type="button" className="ow-btn ow-btn--neutral"
              disabled={busy} onClick={() => setRevision(value => value + 1)}>
              Refresh
            </button>}
            <button type="button" autoFocus className="ow-btn ow-btn--primary" onClick={onClose}>
              Close
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}

function Fact({ label, value, note }: { label: string; value: string; note: string }) {
  return (
    <div className="ow-stats-kpi">
      <span className="ow-stats-kpi__label">{label}</span>
      <strong className="ow-stats-kpi__val">{value}</strong>
      <span className="ow-stats-kpi__sub">{note}</span>
    </div>
  );
}

function FeatureRow({ name, detail, trend, destination, onOpen }: {
  name: string;
  detail: string;
  trend: number[];
  destination: StatsDestination;
  onOpen?: OpenFeature;
}) {
  const content = <>
    <span>
      <span className="ow-stats-feature-row__name">{name}</span>
      <span className="ow-stats-feature-row__sub">{detail}</span>
    </span>
    <Trend values={trend} />
  </>;
  if (!onOpen) return <div className="ow-stats-feature-row">{content}</div>;
  const label = DESTINATION_LABELS[destination];
  return <button type="button" className="ow-stats-feature-row"
    title={label} aria-label={[name, detail, label].filter(Boolean).join(". ")}
    onClick={() => onOpen(destination)}>
    {content}
    <ChevronRight size={14} aria-hidden />
  </button>;
}

function WordShares({ title, values, total, label = name => name }: {
  title: string;
  values: [string, number][];
  total: number;
  label?: (name: string) => string;
}) {
  if (!values.length) return null;
  return <div className="ow-stats-section-card">
    <h3 className="ow-stats-section-card__title">{title}</h3>
    <ShareRows rows={values.map(([name, words]) => ({
      name: label(name),
      value: words,
      detail: count(words, "word") + (total ? " · " + Math.round(100 * words / total) + "%" : ""),
    }))} />
  </div>;
}

const categories: Record<string, string> = { email: "Email", work: "Work", personal: "Personal", other: "Other apps", "": "Unrecognized apps" };
const titleCase = (word: string) => word.charAt(0).toUpperCase() + word.slice(1).replaceAll("_", " ");

export function LocalStats({ usage, period, onOpen }: { usage: UsageSummary; period: UsagePeriod; onOpen?: OpenFeature }) {
  if (!usage.entries) return <div className="ow-stats-section-card">
    <h3 className="ow-stats-section-card__title">Nothing to count yet</h3>
    <p className="ow-muted">Dictate something, record a meeting or transcribe a file to see your activity here.</p>
  </div>;
  const change = changeText(period.words, period.previous_words);
  const pace = Math.round(period.average_wpm);
  const ever = usage.periods.find(p => p.key === "all")?.features;
  const features = period.features.filter(f => f.count || ever?.some(item => item.key === f.key && item.count));
  return (
    <>
      <div className="ow-stats-hero-card">
        <div className="ow-stats-hero-card__kicker">Dictated, {SPANS[period.key]}</div>
        <div className="ow-stats-hero-card__top">
          <strong className="ow-stats-hero-card__big">{count(period.words, "word")}</strong>
          {change && <span className="ow-stats-trend-pill">{change}</span>}
        </div>
        <BarChart bars={period.bars} unit="words" period={period.key} />
        <hr className="ow-divider" />
        <div className="ow-stats-kpi-grid">
          <Fact
            label="Time saved"
            value={hoursText(period.minutes_saved * 60)}
            note="against typing at 40 words a minute"
          />
          <Fact
            label="Speaking pace"
            value={pace ? `${pace} words a minute` : "Not known yet"}
            note={pace > 40 ? `${(pace / 40).toFixed(1)} times typing speed` : "Dictate to measure it"}
          />
          <Fact
            label="Dictations"
            value={period.dictations.toLocaleString()}
            note={[
              period.dictations ? `${Math.round(period.words / period.dictations)} words each` : "",
              period.rewrites ? count(period.rewrites, "rewrite") : "",
            ].filter(Boolean).join(" · ") || "None yet"}
          />
          <Fact
            label="Day streak"
            value={count(usage.day_streak, "day")}
            note={`Longest ${count(usage.longest_streak, "day")}`}
          />
          <Fact
            label="Cleaned up"
            value={count(period.words_cleaned_up, "word")}
            note="changed by your rules and AI cleanup"
          />
          <Fact
            label="Next milestone"
            value={count(usage.next_milestone, "word")}
            note={`${(usage.next_milestone - usage.words_all_time).toLocaleString()} to go`}
          />
        </div>
      </div>

      {features.length > 0 && (
        <div className="ow-stats-section-card">
          <h3 className="ow-stats-section-card__title">Across OpenWhisper</h3>
          {features.map(feature => {
            const [one, many, destination] = FEATURES[feature.key];
            return <FeatureRow key={feature.key} destination={destination} onOpen={onOpen}
              name={count(feature.count, one, many)} trend={feature.trend}
              detail={!feature.count ? "None in this span" : [
                feature.seconds > 0 && `${hoursText(feature.seconds)} of audio`,
                feature.words > 0 && count(feature.words, "word"),
                feature.shots > 0 && count(feature.shots, "screenshot"),
                ...(feature.top ?? []).slice(0, 3).map(([name, times]) => `${name} ${times.toLocaleString()}`),
              ].filter(Boolean).join(", ")} />;
          })}
        </div>
      )}

      {period.words > 0 && (
        <div className="ow-stats-section-card">
          <h3 className="ow-stats-section-card__title">When you dictate</h3>
          <WeekGrid grid={period.grid} unit="words" />
        </div>
      )}

      <WordShares title="Where you dictate" values={period.top_apps} total={period.words} />
      <WordShares title="By kind of app" values={period.categories} total={period.words}
        label={name => categories[name] ?? titleCase(name)} />
      <WordShares title="AI cleanup" values={period.cleanup_levels} total={period.words}
        label={name => name ? titleCase(name) : "Off"} />
      {period.languages.length > 1 && <WordShares title="Languages" values={period.languages}
        total={period.words} label={name => name ? formatLanguageLabel(name) : "Unknown"} />}

      {usage.words_all_time > 0 && (
        <div className="ow-stats-section-card">
          <h3 className="ow-stats-section-card__title">The last year</h3>
          <YearMap days={usage.activity} unit="words" />
        </div>
      )}
    </>
  );
}

function RequestShares({ title, values, label }: {
  title: string;
  values: [string, number][];
  label: (name: string) => string;
}) {
  const total = values.reduce((sum, [, value]) => sum + value, 0);
  if (!total) return null;
  return <div className="ow-stats-section-card">
    <h3 className="ow-stats-section-card__title">{title}</h3>
    <ShareRows rows={values.map(([key, value]) => ({
      name: label(key), value, detail: count(value, "request") + " · " + Math.round(100 * value / total) + "%",
    }))} />
  </div>;
}

export function HostStatsView({ summary, period, onOpen, telemetry }: {
  summary: HostStatsSummary;
  period: HostPeriod;
  onOpen?: OpenFeature;
  telemetry?: HostTelemetry;
}) {
  if (!(summary.entries ?? summary.requests_all_time)) {
    return (
      <div className="ow-stats-section-card">
        <h3 className="ow-stats-section-card__title">{onOpen ? "No host activity counted yet" : "No requests yet"}</h3>
        <p className="ow-muted">Requests from paired computers will appear here.</p>
        {onOpen && <button type="button" className="ow-btn ow-btn--neutral"
          onClick={() => onOpen("host_dashboard")}>Open Host Mode</button>}
      </div>
    );
  }
  const speech = period.bars_unit === "words";
  const change = speech
    ? changeText(period.words, period.previous_words)
    : changeText(period.requests, period.previous_requests);
  const speed =
    period.decode_host_seconds > 0 ? period.decode_audio_seconds / period.decode_host_seconds : 0;
  const ever = summary.periods.find(p => p.key === "all")?.services;
  const services = period.services.filter(s => s.count + s.failed || ever?.some(item => item.key === s.key && (item.count || item.failed)));
  return (
    <>
      <div className="ow-stats-hero-card">
        <div className="ow-stats-hero-card__kicker">
          {speech ? "Transcribed" : "Answered"}, {SPANS[period.key]}
        </div>
        <div className="ow-stats-hero-card__top">
          <strong className="ow-stats-hero-card__big">
            {speech ? count(period.words, "word") : count(period.requests, "request")}
          </strong>
          {change && <span className="ow-stats-trend-pill">{change}</span>}
        </div>
        <BarChart bars={period.bars} unit={period.bars_unit} period={period.key} />
        <hr className="ow-divider" />
        <div className="ow-stats-kpi-grid">
          <Fact
            label="Requests"
            value={period.requests.toLocaleString()}
            note={period.failed_requests ? `${period.failed_requests.toLocaleString()} failed` : "None failed"}
          />
          <Fact
            label="Audio transcribed"
            value={hoursText(period.audio_seconds)}
            note={count(period.transcriptions, "transcription")}
          />
          <Fact
            label="Speed"
            value={speed ? `${speed.toFixed(speed < 10 ? 1 : 0)} times real time` : "Not known yet"}
            note={
              period.decode_count
                ? `${(period.decode_host_seconds / period.decode_count).toFixed(1)} s each`
                : "No audio in this span"
            }
          />
          <Fact
            label="AI requests"
            value={period.ai_requests.toLocaleString()}
            note={`${count(summary.client_count, "computer")} served in all`}
          />
          <Fact label="Host compute" value={hoursText(period.host_seconds)}
            note={`${hoursText(summary.host_seconds_all_time)} in all`} />
          <Fact label="Day streak" value={count(summary.day_streak, "day")}
            note={`Longest ${count(summary.longest_streak, "day")}`} />
        </div>
      </div>

      <div className="ow-stats-section-card">
        <h3 className="ow-stats-section-card__title">By service</h3>
        {services.map(service => (
          <FeatureRow key={service.key} name={HOST_SERVICES[service.key] ?? service.key}
            onOpen={onOpen} trend={service.trend}
            destination={["transcribe", "file_decode"].includes(service.key) ? "host_dashboard" :
              ["meeting", "record_stored"].includes(service.key) ? "host_mode" : "remote_engine"}
            detail={!service.count && !service.failed ? "None in this span" : [
              count(service.count, "request"),
              service.audio_seconds > 0 && `${hoursText(service.audio_seconds)} of audio`,
              service.failed > 0 && `${service.failed} failed`,
            ].filter(Boolean).join(", ")} />
        ))}
      </div>

      {period.top_clients.length > 0 && (
        <div className="ow-stats-section-card">
          <h3 className="ow-stats-section-card__title">By computer</h3>
          <ShareRows
            rows={period.top_clients.map((client) => ({
              name: client.name,
              value: period.words > 0 ? client.words : client.requests,
              detail: [
                client.words > 0 && count(client.words, "word"),
                count(client.requests, "request"),
              ]
                .filter(Boolean)
                .join(", "),
            }))}
          />
        </div>
      )}

      <HostClientStats clients={period.top_clients} telemetry={telemetry} onOpen={onOpen} />
      <div className="ow-stats-section-card">
        <h3 className="ow-stats-section-card__title">When it was busy</h3>
        <WeekGrid grid={period.grid} unit={period.bars_unit} />
      </div>
      {period.service_shares.length > 1 && <RequestShares title="Requests by service"
        values={period.service_shares} label={key => HOST_SERVICES[key] ?? titleCase(key)} />}
      <RequestShares title="Speech engines" values={period.engine_shares} label={name => name || "Unknown engine"} />
      {period.language_shares.length > 1 && <RequestShares title="Languages"
        values={period.language_shares} label={key => key ? formatLanguageLabel(key) : "Unknown"} />}
      <div className="ow-stats-section-card">
        <h3 className="ow-stats-section-card__title">The last year</h3>
        <YearMap days={summary.activity} unit={summary.activity_unit} />
      </div>
    </>
  );
}
