import type { HostDay, RemoteConnectedClient } from "../lib/ipc";

function span(seconds: number) {
  if (seconds < 60) return seconds.toFixed(seconds < 10 ? 1 : 0) + " s";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return minutes + " min";
  return Math.floor(minutes / 60) + " h" + (minutes % 60 ? " " + (minutes % 60) + " min" : "");
}

function speed(ratio: number) {
  return ratio > 0 ? ratio.toFixed(ratio >= 10 ? 0 : 1) + "×" : "—";
}

export function computerActivity(day: HostDay | undefined, id: string) {
  const record = day?.computers[id];
  if (!record?.transcriptions) return day ? "Nothing transcribed today" : "";
  const noun = record.transcriptions === 1 ? "transcription" : "transcriptions";
  const last = new Date(record.last_at).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  return record.transcriptions + " " + noun + " · " + span(record.audio_seconds) +
    " of audio today · Last at " + last;
}

function QuarterHours({ values }: { values: number[] }) {
  if (!values.length) return null;
  const max = Math.max(1, ...values);
  const label = "Transcriptions per 15 minutes, oldest first";
  return <svg className="ow-host-sparkline" role="img" aria-label={label} viewBox="0 0 80 24">
    <title>{label + " · " + values.join(", ")}</title>
    {values.map((value, index) => {
      const height = value ? Math.max(3, value * 24 / max) : 1;
      return <rect key={index} x={(16 - values.length + index) * 5} y={24 - height}
        width={3.5} height={height} rx={1} fill={value ? "var(--ow-accent)" : "var(--ow-border-strong)"}/>;
    })}
  </svg>;
}

function SpeedLine({ values }: { values: number[] }) {
  if (!values.length) return null;
  const min = Math.min(...values);
  const max = Math.max(...values);
  const x = (index: number) => 2 + (index + 24 - values.length) * 60 / 23;
  const y = (value: number) => min === max ? 12 : 21 - (value - min) * 18 / (max - min);
  const last = values.length - 1;
  const label = "Recent transcription speeds, oldest first";
  return <svg className="ow-host-sparkline" role="img" aria-label={label} viewBox="0 0 64 24">
    <title>{label + " · " + values.map(speed).join(", ")}</title>
    <polyline points={values.map((v, i) => x(i) + "," + y(v)).join(" ")}
      fill="none" stroke="var(--ow-success)" strokeWidth="1.75" strokeLinejoin="round" />
    <circle cx={x(last)} cy={y(values[last])} r={2} fill="var(--ow-success)" />
  </svg>;
}

export function HostActivityTiles({ day, connected, sharing }: {
  day?: HostDay;
  connected: RemoteConnectedClient[];
  sharing: boolean;
}) {
  const names = connected.map((device) => device.name).join(", ");
  const count = day?.transcriptions ?? 0;
  const audio = day?.audio_seconds ?? 0;
  const host = day?.host_seconds ?? 0;
  const ratio = host > 0 ? audio / host : 0;
  const average = count ? host / count : 0;
  const perRequest = average < 1 ? Math.round(average * 1000) + " ms" : span(average);
  return <div className="ow-host-stats-grid">
    <div className="ow-host-tile">
      <span className="ow-host-tile__label">Connected</span>
      <strong className="ow-host-tile__value">{connected.length}</strong>
      <span className="ow-host-tile__sub" title={names}
        style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
        {names || (sharing ? "none right now" : "sharing is off")}
      </span>
    </div>
    <div className="ow-host-tile">
      <span className="ow-host-tile__label">Transcriptions</span>
      <div className="ow-host-tile__row">
        <strong className="ow-host-tile__value">{day ? count.toLocaleString() : "—"}</strong>
        {day && count > 0 && <QuarterHours values={day.bars} />}
      </div>
      <span className="ow-host-tile__sub">
        {day?.failed ? "today · " + day.failed + " failed" : "today"}
      </span>
    </div>
    <div className="ow-host-tile">
      <span className="ow-host-tile__label">Audio transcribed</span>
      <strong className="ow-host-tile__value">{day ? count ? span(audio) : "0 s" : "—"}</strong>
      <span className="ow-host-tile__sub">{count ? "about " + span(audio / count) + " each" : ""}</span>
    </div>
    <div className="ow-host-tile">
      <span className="ow-host-tile__label">Speed</span>
      <div className="ow-host-tile__row">
        <strong className="ow-host-tile__value" title={ratio ? "Seconds of audio per second of decoding" : undefined}>
          {speed(ratio)}
        </strong>
        {day && <SpeedLine values={day.speeds} />}
      </div>
      <span className="ow-host-tile__sub">
        {count ? perRequest + " per request" : day ? "no requests today" : ""}
      </span>
    </div>
  </div>;
}
