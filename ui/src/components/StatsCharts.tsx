import type { Bar, PeriodKey } from "../lib/ipc";

const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/** Days arrive as dates without a time. Reading them as UTC would show the day before. */
export function localDay(day: string): Date {
  const [year, month, date] = day.split("-").map(Number);
  return new Date(year, month - 1, date);
}

export function barLabel(day: string, period: PeriodKey): string {
  const date = localDay(day);
  if (period === "week") return date.toLocaleDateString([], { weekday: "short" });
  if (period === "month") return date.toLocaleDateString([], { month: "short", day: "numeric" });
  return date.toLocaleDateString([], { month: "short" });
}

/** "12% more" than the span before, or null when there is nothing to compare with. */
export function changeText(now: number, before: number | null): string | null {
  if (!before) return null;
  const change = Math.round(((now - before) / before) * 100);
  if (change === 0) return "Same as before";
  return `${Math.abs(change)}% ${change > 0 ? "more" : "less"} than before`;
}

export function hoursText(seconds: number): string {
  const minutes = Math.round(seconds / 60);
  if (seconds > 0 && minutes === 0) return `${Math.round(seconds)} s`;
  if (minutes < 60) return `${minutes} min`;
  const rest = minutes % 60;
  return rest ? `${Math.floor(minutes / 60)} h ${rest} min` : `${minutes / 60} h`;
}

export function BarChart({
  bars,
  unit,
  period,
}: {
  bars: Bar[];
  unit: string;
  period: PeriodKey;
}) {
  const top = Math.max(1, ...bars.map(([, value]) => value));
  // A month has too many days to name each one.
  const every = bars.length > 12 ? 7 : 1;
  const dates: Intl.DateTimeFormatOptions = period === "all"
    ? { month: "long", year: "numeric" } : { weekday: "short", month: "short", day: "numeric" };
  return (
    <div
      className="ow-stats-barchart"
      role="img"
      aria-label={`${unit === "words" ? "Words" : "Requests"} per ${period === "all" ? "month" : "day"}`}
      aria-description={bars.map(([day, value]) =>
        `${localDay(day).toLocaleDateString([], dates)}, ${value.toLocaleString()} ${unit}`).join(". ")}
      style={{
        gridTemplateColumns: `repeat(${bars.length}, minmax(0, 1fr))`,
        gap: bars.length > 12 ? "3px" : "12px",
      }}
    >
      {bars.map(([day, value], at) => (
        <div
          key={day}
          className="ow-stats-barchart__col"
          title={`${localDay(day).toLocaleDateString()}: ${value.toLocaleString()} ${unit}`}
        >
          <div className="ow-stats-barchart__track">
            <div
              className={`ow-stats-barchart__bar ${value === 0 ? "ow-stats-barchart__bar--zero" : ""}`}
              style={{ height: value === 0 ? "2px" : `${Math.max(3, (value / top) * 100)}%` }}
            />
          </div>
          <span className="ow-stats-barchart__label">
            {(bars.length - 1 - at) % every === 0 ? barLabel(day, period) : "\u00a0"}
          </span>
        </div>
      ))}
    </div>
  );
}

/** Rank only active periods so that a single unusually large day cannot flatten the map. */
function quartileScale(values: number[]) {
  const busy = values.filter(v => v > 0).sort((a, b) => a - b);
  const thresholds = [1, 2, 3].map(step => busy[Math.floor((busy.length - 1) * step / 4)]);
  return (value: number) => value <= 0 ? 0 : 1 + thresholds.filter(limit => value > limit).length;
}

/** When in the week the work happens. */
export function WeekGrid({ grid, unit }: { grid: number[][]; unit: string }) {
  const values = grid.flat();
  const shade = quartileScale(values);
  const top = Math.max(0, ...values);
  const peakDay = grid.findIndex(hours => hours.includes(top));
  const peakHour = grid[peakDay]?.indexOf(top);
  return (
    <div className="ow-week-grid" role="img"
      aria-label={unit === "words" ? "Words by weekday and hour" : "Activity by weekday and hour"}
      aria-description={top > 0 ? `Busiest on ${WEEKDAYS[peakDay]} around ${peakHour}:00 with ${top.toLocaleString()} ${unit}` : "No activity yet"}>
      {top > 0 && <span className="ow-muted">Most on {WEEKDAYS[peakDay]} around {peakHour}:00</span>}
      {grid.map((hours, day) => (
        <div key={WEEKDAYS[day]} className="ow-week-grid__row">
          <span className="ow-week-grid__day">{WEEKDAYS[day]}</span>
          {hours.map((value, hour) => (
            <span
              key={hour}
              className={`ow-shade ow-shade--${shade(value)}`}
              title={`${WEEKDAYS[day]} ${hour}:00, ${value.toLocaleString()} ${unit}`}
            />
          ))}
        </div>
      ))}
      <div className="ow-week-grid__row ow-week-grid__hours" aria-hidden="true">
        <span className="ow-week-grid__day" />
        {Array.from({ length: 24 }, (_, hour) => (
          <span key={hour}>{hour % 6 === 0 ? hour : ""}</span>
        ))}
      </div>
    </div>
  );
}

/** A square per day for the last year, a column per week. */
export function YearMap({ days, unit }: { days: Bar[]; unit: string }) {
  if (days.length === 0) return null;
  const shade = quartileScale(days.map(([, value]) => value));
  const active = days.filter(([, value]) => value > 0).length;
  const [peakDay, peak] = days.reduce((best, day) => day[1] >= best[1] ? day : best);
  const date = localDay(peakDay).toLocaleDateString([], { month: "long", day: "numeric" });
  // Start each column on a Monday.
  const lead = (localDay(days[0][0]).getDay() + 6) % 7;
  return (
    <div className="ow-year-map" role="img" aria-label="Activity, a square per day"
      aria-description={active ? `${active} active ${active === 1 ? "day" : "days"}. Busiest on ${date} with ${peak.toLocaleString()} ${unit}` : "No activity yet"}>
      {Array.from({ length: lead }, (_, at) => (
        <span key={`lead-${at}`} />
      ))}
      {days.map(([day, value]) => (
        <span
          key={day}
          className={`ow-shade ow-shade--${shade(value)}`}
          title={`${localDay(day).toLocaleDateString()}: ${value.toLocaleString()} ${unit}`}
        />
      ))}
    </div>
  );
}

export function Trend({ values }: { values: number[] }) {
  // A month is too many bars for this space, so neighbors are added together.
  const size = Math.ceil(values.length / 12);
  const shown: number[] = [];
  for (let end = values.length; end > 0; end -= size) {
    shown.unshift(values.slice(Math.max(0, end - size), end).reduce((a, b) => a + b, 0));
  }
  const top = Math.max(1, ...shown);
  return (
    <span className="ow-stats-mini-bars" aria-hidden="true">
      {shown.map((value, at) => (
        <span key={at} style={{ height: `${Math.max(2, Math.round((value / top) * 28))}px` }} />
      ))}
    </span>
  );
}

export interface ShareRow {
  name: string;
  value: number;
  detail: string;
}

export function ShareRows({ rows }: { rows: ShareRow[] }) {
  const top = Math.max(1, ...rows.map((row) => row.value));
  return (
    <div className="ow-bar-chart">
      {rows.map((row) => (
        <div key={row.name} className="ow-bar-row">
          <div className="ow-bar-row__meta">
            <span className="ow-bar-row__name">{row.name}</span>
            <span className="ow-bar-row__val">{row.detail}</span>
          </div>
          <div className="ow-bar-track">
            <div className="ow-bar-fill" style={{ width: `${(row.value / top) * 100}%` }} />
          </div>
        </div>
      ))}
    </div>
  );
}
