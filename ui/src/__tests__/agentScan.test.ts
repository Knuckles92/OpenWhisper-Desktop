import { afterEach, beforeEach, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke, isTauri: () => true }));

beforeEach(() => {
  vi.resetModules();
  vi.useFakeTimers();
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  invoke.mockReset().mockResolvedValue([]);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it("shares one agent check between quick visits", async () => {
  const { listInstalledAgents } = await import("../lib/ipc");
  await Promise.all([listInstalledAgents(), listInstalledAgents()]);
  await listInstalledAgents();
  expect(invoke).toHaveBeenCalledTimes(1);

  await listInstalledAgents(true);
  expect(invoke).toHaveBeenCalledTimes(2);

  vi.advanceTimersByTime(61_000);
  await listInstalledAgents();
  expect(invoke).toHaveBeenCalledTimes(3);
});

it("tries again after a failed check", async () => {
  const { listInstalledAgents } = await import("../lib/ipc");
  invoke.mockRejectedValueOnce(new Error("busy"));
  await expect(listInstalledAgents()).rejects.toThrow("busy");
  await expect(listInstalledAgents()).resolves.toEqual([]);
});
