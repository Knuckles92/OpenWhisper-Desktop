import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { HostActivityTiles, computerActivity } from "../components/HostActivity";
import { getHostStats, type HostDay } from "../lib/ipc";

const today: HostDay = {
  day: "2026-01-05",
  transcriptions: 3,
  failed: 1,
  audio_seconds: 50,
  host_seconds: 2,
  bars: [2, 0, 1, 0, 0],
  speeds: [20, 30, 20],
  computers: { mac: { transcriptions: 2, audio_seconds: 20, last_at: "2026-01-05T17:40:00Z" } },
};

describe("Host activity", () => {
  it("shows the local day, weighted decode speed and the latest measurements", () => {
    const html = renderToStaticMarkup(<HostActivityTiles day={today} sharing connected={[{
      id: "mac", name: "Travel <Laptop>", address: "lan", online: true, connectedSince: "",
    }]} />);
    expect(html).toContain("Travel &lt;Laptop&gt;");
    expect(html).toContain("today · 1 failed");
    expect(html).toContain("about 17 s each");
    expect(html).toContain("25×");
    expect(html).toContain("667 ms per request");
    expect(html).toContain("Transcriptions per 15 minutes, oldest first · 2, 0, 1, 0, 0");
    expect(html).toContain("Recent transcription speeds, oldest first · 20×, 30×, 20×");
    expect(computerActivity(today, "mac")).toContain("2 transcriptions · 20 s of audio today");
    expect(computerActivity(today, "unknown")).toBe("Nothing transcribed today");
  });

  it("distinguishes an unavailable day, no work and incomplete timing data", () => {
    const render = (day?: HostDay) => renderToStaticMarkup(
      <HostActivityTiles sharing={false} connected={[]} day={day} />
    );
    expect(render()).not.toContain("no requests today");
    const idle = render({ ...today, transcriptions: 0, audio_seconds: 0, host_seconds: 0, speeds: [] });
    expect(idle).toContain("sharing is off");
    expect(idle).toContain("no requests today");
    expect(idle).not.toContain("<svg");
    const untimed = render({ ...today, host_seconds: 0, speeds: [] });
    expect(untimed).not.toMatch(/Infinity|NaN|[0-9]×/);
    const slow = render({ ...today, host_seconds: 100, speeds: [0.5] });
    expect(slow).toContain("0.5×");
    expect(slow).not.toMatch(/faster than|NaN/);
  });

  it("keeps mock dashboard totals separate from the weekly Stats tab", async () => {
    const { today: day, summary } = await getHostStats();
    expect(day.transcriptions).toBe(day.bars.reduce((total, n) => total + n, 0));
    expect(day.bars.length).toBeLessThanOrEqual(16);
    expect(day.speeds).toHaveLength(day.transcriptions);
    expect(summary.periods[0].key).toBe("week");
    expect(summary).not.toHaveProperty("computers");
  });
});
