import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { HostClientStats, HostLiveStats } from "../components/HostTelemetry";
import type { HostClientUsage, HostTelemetry } from "../lib/ipc";

const live: HostTelemetry = {
  sharingRunning: true, sharingError: false, engineLabel: "Parakeet", engineDevice: "cuda",
  sessionTranscriptions: 12, sessionErrors: 2, uptimeSeconds: 125, busyCount: 1, pairedCount: 2,
  connected: [["a", "Laptop"]], usableFreeBytes: 4 * 1024 ** 3, hostQuotaBytes: 10240,
  storage: [{ deviceId: "a", name: "Travel PC", bytes: 9216, records: 3 }],
};
const client: HostClientUsage = {
  device_id: "a", name: "Laptop", requests: 5, words: 60, failed_requests: 1,
  audio_seconds: 30, host_seconds: 4, decode_audio_seconds: 30, decode_host_seconds: 1, decode_count: 4,
};

describe("Live host statistics", () => {
  it("shows server status, successful and failed speech, quota and disk reserve warnings", () => {
    const html = renderToStaticMarkup(<HostLiveStats telemetry={live} />);
    for (const text of ["Sharing Parakeet · CUDA", "Transcribing…", "12 transcriptions",
      "Laptop · 2 failed", "3 records · 90% of 10.0 KB", "Low disk space"]) {
      expect(html).toContain(text);
    }
    expect(html).toContain('aria-label="Host storage limit used"');
    expect(html).toContain('value="0.9"');
  });

  it("distinguishes offline, unavailable and connected with no limit", () => {
    const render = (changes: Partial<HostTelemetry>) => renderToStaticMarkup(
      <HostLiveStats telemetry={{ ...live, hostQuotaBytes: 0, busyCount: 0, ...changes }} />
    );
    expect(render({})).toContain("1 connected");
    expect(render({})).not.toContain("<progress");
    expect(render({sharingRunning:false})).toContain("Host sharing is off");
    expect(render({sharingError:true})).toContain("Needs attention");
    expect(render({storage:undefined})).toContain("Storage unavailable");
    expect(render({usableFreeBytes:0})).toContain("Low disk space");
    expect(render({usableFreeBytes:null})).not.toContain("Low disk space");
  });

  it("uses device identity before names, attributes decode time and links only local storage", () => {
    const render = (changes: Partial<HostClientUsage>) => renderToStaticMarkup(
      <HostClientStats clients={[{...client, ...changes}]} telemetry={live} onOpen={vi.fn()} />
    );
    expect(render({})).toContain("30× decode (250 ms avg)");
    expect(render({})).toContain("9.0 KB stored (3 records)");
    expect(render({})).toContain("1 failed");
    expect(render({})).toContain("Connected");
    expect(render({})).toContain("<button");
    expect(render({device_id:"other"})).not.toContain("Connected");
    expect(render({device_id:"other", name:"Travel PC"})).not.toContain("9.0 KB stored");
    expect(render({device_id:undefined, name:"TRAVEL PC"})).toContain("9.0 KB stored");
    expect(render({device_id:"other", last_active:new Date().toISOString()})).toContain("Just now");
    const yesterday = new Date();
    yesterday.setDate(yesterday.getDate() - 1);
    yesterday.setHours(12, 0, 0, 0);
    expect(render({device_id:"other", last_active:yesterday.toISOString()})).toContain("Yesterday");
    const shared = renderToStaticMarkup(<HostClientStats clients={[{...client, decode_count:0}]} />);
    expect(shared).toContain("avg 800 ms");
    expect(shared).not.toContain("storage");
    expect(shared).not.toContain("<button");
  });
});
