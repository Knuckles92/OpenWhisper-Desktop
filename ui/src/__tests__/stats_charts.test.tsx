import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";
import {
  BarChart,
  WeekGrid,
  changeText,
  hoursText,
  localDay,
} from "../components/StatsCharts";

describe("stats charts", () => {
  it("reads a day as that day wherever the user is", () => {
    const day = localDay("2026-03-01");
    expect([day.getFullYear(), day.getMonth(), day.getDate()]).toEqual([2026, 2, 1]);
  });

  it("says how a span compares, only when there is something to compare with", () => {
    expect(changeText(150, 100)).toBe("50% more than before");
    expect(changeText(50, 100)).toBe("50% less than before");
    expect(changeText(100, 100)).toBe("Same as before");
    expect(changeText(100, 0)).toBeNull();
    expect(changeText(100, null)).toBeNull();
  });

  it("writes lengths of time plainly", () => {
    expect(hoursText(0)).toBe("0 min");
    expect(hoursText(20)).toBe("20 s");
    expect(hoursText(3600)).toBe("1 h");
    expect(hoursText(5400)).toBe("1 h 30 min");
  });

  it("draws the counts it is given", () => {
    const html = renderToStaticMarkup(
      <BarChart
        period="week"
        unit="words"
        bars={[
          ["2026-03-01", 10],
          ["2026-03-02", 0],
          ["2026-03-03", 5],
        ]}
      />
    );
    expect(html).toContain("height:100%");
    expect(html).toContain("height:50%");
    expect(html).toContain("ow-stats-barchart__bar--zero");
    const grid = Array.from({ length: 7 }, () => new Array<number>(24).fill(0));
    grid[1][9] = 8;
    grid[2][9] = 1;
    const week = renderToStaticMarkup(<WeekGrid grid={grid} unit="words" />);
    expect(week.match(/ow-shade--4/g)).toHaveLength(1);
    expect(week.match(/ow-shade--1/g)).toHaveLength(1);
  });
});
