import { describe, expect, it } from "vitest";
import { levelFilter, logScopes, totals } from "../lib/logFilters";
import type { LogFilter, LogPage } from "../lib/ipc";

const page: LogPage = {
  days: [
    { day: "2026-12-01", records: 2, warnings: 0, errors: 0, problems: 0, bytes: 112, problemBytes: 0 },
    { day: "2026-11-30", records: 3, warnings: 1, errors: 1, problems: 2, bytes: 280, problemBytes: 180 },
  ],
  matched: 1, records: [], bytes: 130, truncated: false,
  crashBytes: 70, crashCount: 1, crashText: null,
};
const filter: LogFilter = { days: ["2026-11-30"], level: "errors", search: "", crash: false };
describe("Logs window", () => {
  it("toggles each severity independently", () => {
    expect(levelFilter(false, false)).toBe("all");
    expect(levelFilter(true, false)).toBe("warnings_only");
    expect(levelFilter(false, true)).toBe("errors");
    expect(levelFilter(true, true)).toBe("warnings");
  });
  it("keeps the filtered, selected, problem and full exports distinct", () => {
    const options = logScopes(page, filter);
    expect(options.map(s => [s.count, s.bytes, s.filter.level])).toEqual([
      [1, 130, "errors"], [3, 280, "all"], [2, 180, "warnings"], [5, 392, "all"],
    ]);
    expect(options[0].filter.days).toEqual(["2026-11-30"]);
    expect(options.at(-1)?.filter.days).toEqual([]);
    expect(totals(page.days).warnings).toBe(1);
  });
  it("omits duplicates and empty choices, including the crash-only view", () => {
    expect(logScopes(page, { ...filter, crash: true })).toEqual([]);
    expect(logScopes(page, { ...filter, days: ["2026-12-01"], level: "all" })).toHaveLength(2);
    expect(logScopes(page, { ...filter, days: [], level: "warnings" })).toHaveLength(2);
    expect(logScopes(page, { ...filter, days: [], level: "warnings", search: "disk" })).toHaveLength(3);
  });
});
