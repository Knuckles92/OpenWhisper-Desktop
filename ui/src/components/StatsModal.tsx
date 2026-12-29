import { useEffect, useState } from "react";
import { X } from "lucide-react";
import {
  getHostStats,
  getPairedHostStats,
  getRemoteStatus,
  getUsage,
  resetHostStats,
  resetUsage,
  type HostPeriod,
  type HostStatsSummary,
  type PeriodKey,
  type UsageFeature,
  type UsagePeriod,
  type UsageSummary,
} from "../lib/ipc";
import { SegmentedControl } from "./SegmentedControl";
import { BarChart, ShareRows, Trend, WeekGrid, YearMap, changeText, hoursText } from "./StatsCharts";

/** What was done here, what this computer did for others, or what the paired host did. */
export type StatsScope = "local" | "host" | "paired";

export interface StatsModalProps {
  clientOnly?: boolean;
  open: boolean;
  initialScope?: StatsScope;
  onClose: () => void;
  onNotify?: (kind: "info" | "success" | "warning" | "error", message: string) => void;
}

const SPANS: Record<PeriodKey, string> = {
  week: "last 7 days",
  month: "last 30 days",
  all: "all time",
};

const FEATURES: Record<UsageFeature["key"], [one: string, many: string]> = {
  meetings: ["meeting", "meetings"],
  files: ["audio file", "audio files"],
  walkthroughs: ["walkthrough", "walkthroughs"],
  commands: ["voice command", "voice commands"],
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

export function StatsModal({ open, initialScope = "local", clientOnly, onClose, onNotify }: StatsModalProps) {
  const [scope, setScope] = useState<StatsScope>(initialScope);
  const [span, setSpan] = useState<PeriodKey>("week");
  const [usage, setUsage] = useState<UsageSummary | null>(null);
  const [host, setHost] = useState<HostStatsSummary | null>(null);
  const [paired, setPaired] = useState<HostStatsSummary | null>(null);
  const [pairedName, setPairedName] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);

  useEffect(() => {
    if (!open) return;
    setScope(initialScope);
    setConfirmReset(false);
    getRemoteStatus()
      .then((status) => setPairedName(status.pairedHostName))
      .catch(() => setPairedName(null));
  }, [open, initialScope]);

  useEffect(() => {
    if (!open) return;
    let current = true;
    const show = <T,>(set: (value: T) => void) => (value: T) => {
      if (current) set(value);
    };
    setProblem(null);
    setConfirmReset(false);
    const loading =
      scope === "local"
        ? getUsage().then(show(setUsage))
        : scope === "host"
          ? getHostStats().then((stats) => show(setHost)(stats.summary))
          : getPairedHostStats().then(show(setPaired));
    loading.catch((err) => show(setProblem)(String(err)));
    return () => {
      current = false;
    };
  }, [open, scope]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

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
  const usagePeriod = usage?.periods.find((p) => p.key === span);
  const hostPeriod = shown?.periods.find((p) => p.key === span);
  const subtitle = {
    local: "What you do with OpenWhisper, counted and kept on this computer.",
    host: "What this computer did for the computers paired with it.",
    paired: `What ${pairedName ?? "the paired host"} did for the computers paired with it.`,
  }[scope];

  return (
    <div
      className="ow-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="Stats"
      onClick={onClose}
    >
      <div className="ow-stats-dialog" onClick={(e) => e.stopPropagation()}>
        <div className="ow-stats-dialog__head">
          <div>
            <h2 className="ow-stats-dialog__title">Stats</h2>
            <p className="ow-stats-dialog__subtitle">{subtitle}</p>
          </div>
          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--icon"
            onClick={onClose}
            aria-label="Close Stats"
          >
            <X size={16} />
          </button>
        </div>

        <div className="ow-stats-dialog__controls">
          <SegmentedControl<StatsScope>
            compact
            value={scope}
            onChange={setScope}
            options={[
              { value: "local", label: "This computer" },
              ...(!clientOnly ? [{ value: "host" as const, label: "As a host" }] : []),
              ...(pairedName ? [{ value: "paired" as const, label: pairedName }] : []),
            ]}
          />
          <SegmentedControl<PeriodKey>
            compact
            value={span}
            onChange={setSpan}
            options={[
              { value: "week", label: "Week" },
              { value: "month", label: "Month" },
              { value: "all", label: "All time" },
            ]}
          />
        </div>

        <div className="ow-stats-dialog__body">
          {problem && <p className="ow-muted">{problem}</p>}
          {!problem && scope === "local" && usage && usagePeriod && (
            <LocalStats usage={usage} period={usagePeriod} />
          )}
          {!problem && scope !== "local" && shown && hostPeriod && (
            <HostStatsView summary={shown} period={hostPeriod} />
          )}
        </div>

        <div className="ow-stats-dialog__foot">
          {scope === "paired" ? (
            <span />
          ) : confirmReset ? (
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
              onClick={() => setConfirmReset(true)}
            >
              Reset stats…
            </button>
          )}
          <button type="button" className="ow-btn ow-btn--primary" onClick={onClose}>
            Close
          </button>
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

function LocalStats({ usage, period }: { usage: UsageSummary; period: UsagePeriod }) {
  const change = changeText(period.words, period.previous_words);
  const pace = Math.round(period.average_wpm);
  const features = period.features.filter((f) => f.count > 0);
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
            note={
              period.dictations
                ? `${Math.round(period.words / period.dictations)} words each`
                : "None yet"
            }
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
          {features.map((feature) => (
            <div key={feature.key} className="ow-stats-feature-row">
              <div>
                <div className="ow-stats-feature-row__name">
                  {count(feature.count, ...FEATURES[feature.key])}
                </div>
                <div className="ow-stats-feature-row__sub">
                  {[
                    feature.seconds > 0 && `${hoursText(feature.seconds)} of audio`,
                    feature.words > 0 && count(feature.words, "word"),
                    feature.shots > 0 && count(feature.shots, "screenshot"),
                  ]
                    .filter(Boolean)
                    .join(", ")}
                </div>
              </div>
              <Trend values={feature.trend} />
            </div>
          ))}
        </div>
      )}

      {period.words > 0 && (
        <div className="ow-stats-section-card">
          <h3 className="ow-stats-section-card__title">When you dictate</h3>
          <WeekGrid grid={period.grid} unit="words" />
        </div>
      )}

      {period.top_apps.length > 0 && (
        <div className="ow-stats-section-card">
          <h3 className="ow-stats-section-card__title">Where you dictate</h3>
          <ShareRows
            rows={period.top_apps.map(([name, words]) => ({
              name,
              value: words,
              detail: count(words, "word"),
            }))}
          />
        </div>
      )}

      {usage.words_all_time > 0 && (
        <div className="ow-stats-section-card">
          <h3 className="ow-stats-section-card__title">The last year</h3>
          <YearMap days={usage.activity} unit="words" />
        </div>
      )}
    </>
  );
}

function HostStatsView({ summary, period }: { summary: HostStatsSummary; period: HostPeriod }) {
  if (summary.requests_all_time === 0) {
    return (
      <p className="ow-muted">
        Nothing yet. Counting starts when a paired computer sends its first request.
      </p>
    );
  }
  const speech = period.bars_unit === "words";
  const change = speech
    ? changeText(period.words, period.previous_words)
    : changeText(period.requests, period.previous_requests);
  const speed =
    period.decode_host_seconds > 0 ? period.decode_audio_seconds / period.decode_host_seconds : 0;
  const services = period.services.filter((s) => s.count + s.failed > 0);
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
            note={
              period.failed_requests ? `${count(period.failed_requests, "more")} failed` : "None failed"
            }
          />
          <Fact
            label="Audio transcribed"
            value={hoursText(period.decode_audio_seconds)}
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
        </div>
      </div>

      <div className="ow-stats-section-card">
        <h3 className="ow-stats-section-card__title">By service</h3>
        {services.map((service) => (
          <div key={service.key} className="ow-stats-feature-row">
            <div>
              <div className="ow-stats-feature-row__name">
                {HOST_SERVICES[service.key] ?? service.key}
              </div>
              <div className="ow-stats-feature-row__sub">
                {[
                  count(service.count, "request"),
                  service.audio_seconds > 0 && `${hoursText(service.audio_seconds)} of audio`,
                  service.failed > 0 && `${service.failed} failed`,
                ]
                  .filter(Boolean)
                  .join(", ")}
              </div>
            </div>
            <Trend values={service.trend} />
          </div>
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

      <div className="ow-stats-section-card">
        <h3 className="ow-stats-section-card__title">When it was busy</h3>
        <WeekGrid grid={period.grid} unit={period.bars_unit} />
      </div>
    </>
  );
}
