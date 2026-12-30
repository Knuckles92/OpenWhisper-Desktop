import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { HookHistory, LeasedFilters } from "../pages/settings/HooksPage";
import { getHooks, hookNeedsHttps, testHook, type HooksState } from "../lib/ipc";

describe("Hooks in Settings", () => {
  it("shows live filters with their stage and seconds remaining, and hides expired filters", () => {
    const lease = {
      url: "http://localhost:9000/dictation", id: "foo", modes: ["dictation"],
      timeout_ms: 1500, expires_at: 103.5, ttl_s: 60,
    };
    const leases: HooksState["leases"] = [
      { ...lease, stage: "before_cleanup" },
      { ...lease, stage: "after_cleanup", id: "other", url: "http://localhost:9001/save", expires_at: 102 },
    ];
    const render = (now: number) => renderToStaticMarkup(<LeasedFilters leases={leases} now={now} onOpen={vi.fn()} />);
    expect(render(100)).toContain("Before AI cleanup · ends in 4 s");
    expect(render(100)).toContain("After AI cleanup · ends in 2 s");
    expect(render(102)).not.toContain("localhost:9001");
    expect(render(104)).not.toContain("localhost");
    expect(render(104)).toContain("Open API &amp; MCP");
  });

  it("shows five recent results, the event name and program failures", async () => {
    for (let i = 0; i < 6; i++) await testHook("webhook", "wh-1");
    const hooks = await getHooks();
    const rows = hooks.recent["wh-1"];
    expect(rows).toHaveLength(5);
    rows[0].event_type = "history.saved";
    const html = renderToStaticMarkup(<HookHistory rows={rows} kind="webhook" />);
    expect(html).toContain("history.saved");
    expect(html.match(/>Test</g)).toHaveLength(4);
    const failed = renderToStaticMarkup(<HookHistory kind="program" rows={[
      { at:"2026-01-02T10:10:00Z", ok:false, message:"Timed out after 2 s" },
    ]} />);
    expect(failed).toContain("Failed");
    expect(failed).toContain("Timed out after 2 s");
  });

  it("warns on plain HTTP to an outside address in the browser preview", async () => {
    expect(await hookNeedsHttps("http://example.org/")).toBe(true);
    expect(await hookNeedsHttps("https://example.org/")).toBe(false);
    expect(await hookNeedsHttps("http://127.0.0.1:8000/")).toBe(false);
  });
});
