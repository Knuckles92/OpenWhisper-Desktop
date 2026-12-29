import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { HistoryPlaybackLine } from "../components/HistoryPlaybackLine";
import { HistoryCleanupChip, HistoryRecordingDetails } from "../components/HistoryDetails";
import { HostStatsView, LocalStats, StatsModal } from "../components/StatsModal";
import { getHostStats, getUsage, type UsageFeature } from "../lib/ipc";

describe("Saved recording metadata", () => {
  const details = { cleanupLevel: "medium", cleanupModel: "gpt-4o-mini", cleanupProvider: "openai" };
  it("uses saved cleanup settings, handles pre-level records and suppresses the model on Original", () => {
    const current = renderToStaticMarkup(<HistoryCleanupChip entry={{ cleanedUp:true, details }} />);
    expect(current).toContain("Medium · gpt-4o-mini");
    expect(current).toContain("Transcript cleaned with OpenAI · gpt-4o-mini (Medium)");
    const legacy = renderToStaticMarkup(<HistoryCleanupChip entry={{
      cleanedUp:true, details:{ ...details, cleanupLevel: undefined },
    }} />);
    expect(legacy).toContain(">OpenAI · gpt-4o-mini<");
    const original = renderToStaticMarkup(<HistoryCleanupChip entry={{ version:"original", cleanedUp:false, details }} />);
    expect(original).toContain(">Original<");
    expect(original).not.toContain("gpt-4o-mini");
  });

  it("keeps measured values including zero, and omits unavailable measurements", () => {
    const current = renderToStaticMarkup(<HistoryRecordingDetails entry={{
      durationMs: 4250, details:{ transcriptionMs:420, fileSizeBytes:2048 },
    }} />);
    expect(current).toContain("4.3s");
    expect(current).toContain("420 ms");
    expect(current).toContain("2.0 KB");
    const legacy = renderToStaticMarkup(<HistoryRecordingDetails entry={{durationMs: 50, details:{transcriptionMs:0}}}/>);
    expect(legacy).toContain("0 ms");
    expect(legacy).not.toContain("File size");
  });
});

describe("History playback", () => {
  const render = (positionMs: number, playing = true) => renderToStaticMarkup(
    <HistoryPlaybackLine initial={{ playing, path: "speech.wav", positionMs, durationMs: 130_000 }} onEnd={vi.fn()} />
  );

  it("shows elapsed and total time with a bounded progress value", () => {
    expect(render(65_000)).toContain("1:05 / 2:10");
    expect(render(65_000)).toContain('value="65000"');
    expect(render(131_000)).toContain("2:10 / 2:10");
    expect(render(0, false)).toBe("");
  });
});

describe("Stats feature navigation", () => {
  it("keeps native Stats independent of the studio and hides hosting for a client install", () => {
    const html = renderToStaticMarkup(<StatsModal open standalone clientOnly initialScope="host" onClose={vi.fn()} />);
    expect(html).toContain('aria-modal="false"');
    expect(html).not.toContain("ow-modal-backdrop");
    expect(html).not.toContain("Hosting");
    expect(html).toContain("This computer");
    expect(html).toContain("Connected host");
  });

  it("exposes all seven local destinations and keeps previously used rows visible", async () => {
    const usage = await getUsage();
    const week = usage.periods.find(p => p.key === "week")!;
    const all = usage.periods.find(p => p.key === "all")!;
    const keys: UsageFeature["key"][] = ["meetings", "files", "walkthroughs", "commands", "actions", "dictionary", "snippets"];
    all.features = keys.map(key => ({ key, count: 4, seconds: 0, words: 0, shots: 0, trend: [1, 3] }));
    week.features = all.features.map(row => ({ ...row }));
    week.features[0].count = 0;
    week.features[4].top = [["Ticket", 2], ["Summary", 1], ["Email", 1]];
    week.languages = [["de", 10], ["en", 90]];
    week.categories = [["work", 60], ["other", 40]];
    week.cleanup_levels = [["high", 10], ["", 90]];
    week.words = 100;
    const html = renderToStaticMarkup(<LocalStats usage={usage} period={week} onOpen={vi.fn()} />);
    expect(html.match(/<button/g)).toHaveLength(7);
    for (const name of ["Past Meetings", "History for uploaded files", "your walkthroughs",
      "Commands", "Actions", "Dictionary", "Snippets"]) {
      expect(html).toContain("Open " + name);
    }
    expect(html).toContain("None in this span");
    expect(html).toContain("Ticket 2, Summary 1, Email 1");
    expect(html).toContain("Other apps");
    expect(html).toContain("Off");
    expect(html).toContain("40 words · 40%");
    expect(html).toContain("Languages");
    expect(html).toContain("Most on ");
  });

  it("reserves host settings and dashboard navigation for this computer", async () => {
    const { summary } = await getHostStats();
    const period = summary.periods[0];
    period.services = ["transcribe", "file_decode", "text_cleanup", "meeting", "record_stored"]
      .map(key => ({ ...period.services[0], key }));
    const local = renderToStaticMarkup(<HostStatsView summary={summary} period={period} onOpen={vi.fn()} />);
    expect(local.match(/title="Open Host Mode dashboard"/g)).toHaveLength(2);
    expect(local.match(/title="Open host storage and folders in Settings"/g)).toHaveLength(2);
    expect(local).toContain("Open Remote engine in Settings");
    const paired = renderToStaticMarkup(<HostStatsView summary={summary} period={period} />);
    expect(paired).not.toContain("<button");
    expect(paired).toContain("Transcription");
    for (const text of ["Host compute", "Speech engines", "Requests by service", "Languages", "The last year", "24 requests · 100%"]) {
      expect(paired).toContain(text);
    }
  });

  it("shows instructions instead of empty charts and only offers navigation on the host", async () => {
    const usage = await getUsage();
    const local = renderToStaticMarkup(<LocalStats usage={{ ...usage, entries: 0 }} period={usage.periods[0]} />);
    expect(local).toContain("Nothing to count yet");
    expect(local).not.toContain("ow-stats-barchart");
    const { summary } = await getHostStats();
    const empty = { ...summary, entries: 0, requests_all_time: 0 };
    expect(renderToStaticMarkup(<HostStatsView summary={empty} period={summary.periods[0]} onOpen={vi.fn()} />)).toContain("Open Host Mode");
    expect(renderToStaticMarkup(<HostStatsView summary={empty} period={summary.periods[0]} />)).not.toContain("<button");
  });
});
