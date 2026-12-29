import type { LogDay, LogFilter, LogPage } from "./ipc";

export function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  return bytes < 1024 ** 2 ? `${(bytes / 1024).toFixed(1)} KB` : `${(bytes / 1024 ** 2).toFixed(1)} MB`;
}

export function daysLabel(days: string[]): string {
  if (!days.length) return "All days";
  if (days.length > 1) return `${days.length} days`;
  const date = new Date(days[0] + "T12:00:00");
  const now = new Date();
  now.setHours(12, 0, 0, 0);
  const diff = Math.round((now.valueOf() - date.valueOf()) / 86400000);
  if (diff === 0) return "Today";
  if (diff === 1) return "Yesterday";
  if (diff >= 2 && diff <= 6) return date.toLocaleDateString(undefined, { weekday: "long" });
  return shortDate(days[0]);
}

export function shortDate(day: string): string {
  const date = new Date(day + "T12:00:00");
  if (isNaN(date.valueOf())) return day;
  return date.toLocaleDateString(undefined, { month: "short", day: "numeric",
    year: date.getFullYear() === new Date().getFullYear() ? undefined : "numeric" });
}

export function totals(days: LogDay[]) {
  const total = { records: 0, warnings: 0, errors: 0, bytes: 0, problemBytes: 0, problems: 0 };
  for (const d of days) {
    for (const key of Object.keys(total) as (keyof typeof total)[]) total[key] += d[key];
  }
  return total;
}

export function levelFilter(warnings: boolean, errors: boolean): LogFilter["level"] {
  return warnings ? (errors ? "warnings" : "warnings_only") : (errors ? "errors" : "all");
}

export function logScopes(page: LogPage, filter: LogFilter) {
  const selected = page.days.filter(d => !filter.days.length || filter.days.includes(d.day));
  const group = totals(selected);
  const title = daysLabel(filter.days);
  const scopes: { label: string; count: number; bytes: number; filter: LogFilter }[] = [];
  const all: LogFilter = { days: filter.days, search: "", level: "all", crash: false };
  if (filter.crash) return scopes;
  if ((filter.search.trim() || filter.level !== "all") && page.matched) {
    scopes.push({ label: "What’s shown now", count: page.matched, bytes: page.bytes, filter });
  }
  if (group.records) {
    scopes.push({ label: filter.days.length ? title : "Everything kept", count: group.records,
      bytes: group.bytes, filter: all });
  }
  if (group.problems && (filter.level !== "warnings" || filter.search.trim())) {
    scopes.push({ label: `${title}, warnings and errors`, count: group.problems,
      bytes: group.problemBytes, filter: { ...all, level: "warnings" } });
  }
  if (selected.length < page.days.length) {
    const sum = totals(page.days);
    scopes.push({ label: `Everything kept (${page.days.length} days)`, count: sum.records,
      bytes: sum.bytes, filter: { ...all, days: [] } });
  }
  return scopes;
}
