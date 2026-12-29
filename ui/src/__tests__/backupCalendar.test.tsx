import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { CalendarMonthPicker, monthKey } from "../components/CalendarMonthPicker";
import { BackupCalendar, backupDates } from "../pages/settings/ModelsStoragePages";

describe("Backup calendar", () => {
  it("counts the saved backup as well as plans through the 366th day", () => {
    const start = new Date(2024, 0, 1, 19);
    const daily = backupDates(start, start, start, "daily");
    expect(daily.counts.get(monthKey(start))).toBe(32);
    expect(daily.counts.get(monthKey(new Date(2024, 1, 1)))).toBe(29);
    expect(daily.counts.get(monthKey(new Date(2025, 0, 1)))).toBe(1);
    expect(daily.planned(new Date(2025, 1, 22))).toBe(true);
    const off = backupDates(start, start, start, "off");
    expect(off.counts).toEqual(new Map([[monthKey(start), 1]]));
    expect(off.planned(start)).toBe(false);
    expect(backupDates(start, null, null, "weekly").counts.size).toBe(0);
  });

  it("keeps weekly dates in local calendar time across a change in clocks", () => {
    const due = new Date(2026, 2, 1, 23, 59);
    const week = backupDates(due, null, due, "weekly");
    expect(week.planned(new Date(2026, 1, 22))).toBe(false);
    expect(week.planned(new Date(2026, 2, 8))).toBe(true);
    expect(week.planned(new Date(2026, 2, 9))).toBe(false);
    expect(week.counts.get(monthKey(due))).toBe(5);
  });

  it("exposes month hints, keyboard controls and a single focusable day", () => {
    const today = new Date();
    const markup = renderToStaticMarkup(<BackupCalendar schedule="daily"
      lastBackupIso={today.toISOString()} nextBackupAt={today.getTime() / 1000} />);
    expect(markup).toContain("Choose a month or year (M)");
    expect(markup).toContain("Latest backup saved · Automatic backup planned");
    expect(markup.match(/aria-pressed="true"/g)).toHaveLength(1);
    const picker = renderToStaticMarkup(<CalendarMonthPicker year={2026} month={2}
      counts={new Map([[monthKey(new Date(2026, 2, 1)), 5]])} onChoose={() => {}} onClose={() => {}} />);
    expect(picker).toContain("Choose a year (Y)");
    expect(picker).toContain("ow-picker-count\">5");
    expect(picker).toContain("This month (T)");
  });
});
